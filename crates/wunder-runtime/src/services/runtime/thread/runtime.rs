use crate::config_store::ConfigStore;
use crate::core::long_task;
use crate::core::{blocking, retry::database_retry_delay, runtime_metrics};
use crate::i18n;
use crate::monitor::MonitorState;
use crate::orchestrator::{Orchestrator, OrchestratorError};
use crate::schemas::WunderRequest;
use crate::services::goal;
use crate::services::tools::command_sessions::CommandSessionBroker;
use crate::storage::{
    AgentTaskRecord, ChatSessionRecord, SessionLockRecord, UpdateAgentTaskStatusParams,
};
use crate::user_store::UserStore;
use anyhow::{anyhow, Result};
use chrono::Utc;
use futures::future::BoxFuture;
use futures::StreamExt;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex as StdMutex, Weak};
use tokio::sync::{mpsc, Mutex, OwnedSemaphorePermit, Semaphore};
use tracing::warn;
use uuid::Uuid;

#[path = "agent_messages.rs"]
mod agent_messages;
#[path = "force_control.rs"]
mod force_control;
#[path = "queue_admin.rs"]
mod queue_admin;
#[path = "queue_tasks.rs"]
mod queue_tasks;

const DEFAULT_SESSION_TITLE: &str = "新会话";

const TASK_STATUS_PENDING: &str = "pending";
const TASK_STATUS_RUNNING: &str = "running";
const TASK_STATUS_SUCCESS: &str = "success";
const TASK_STATUS_FAILED: &str = "failed";
const TASK_STATUS_RETRY: &str = "retry";
const TASK_STATUS_CANCELLED: &str = "cancelled";
const TASK_STATUS_DEAD: &str = "dead";
/// PostgreSQL replicas need a recovery backstop for another process's queue
/// writes. Local SQLite dispatchers wait only on events when the queue is empty.
const CROSS_PROCESS_QUEUE_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60);

/// 队列领取与执行器接管之间的交接窗口：任务行刚被领取时还没有会话锁，
/// 这段时间内的 `running` 行仍算在途。超过它既没有本地执行也没有存活锁，
/// 就只能是没有执行器的孤儿。
const TASK_EXECUTOR_GRACE_S: f64 = 15.0;

/// 孤儿 running 行的终态说明。写到 `last_error`，便于事后区分「用户停止」
/// 与「进程半路消失」。
const ORPHAN_TASK_INTERRUPTED: &str = "executor exited before settlement";

/// 会话锁行是否还代表「有执行器持有这一轮」。
///
/// 只看到期时间，不看心跳：执行器每 5s 续期，但一次续期失败（本地 SQLite
/// 写争用、进程被系统短暂挂起）并不等于执行结束；拿心跳当活性依据会让正在
/// 跑的线程被判定空闲，归档门禁随即放行并杀掉这一轮。到期时间是执行器自己
/// 许下的承诺（TTL 120s），到期前一律按在途处理；崩溃残留最多让这一行多显示
/// 两分钟忙碌，远好过误杀。
fn session_lock_is_live(lock: &SessionLockRecord, now: f64) -> bool {
    !lock.session_id.trim().is_empty() && lock.expires_at > now
}

/// 一条任务行是否还代表队列/执行器真的要完成的工作。
///
/// `pending`/`retry` 是等执行的排队项；`running` 只有在刚领取的交接窗口内
/// 才算数——过了窗口还没有会话锁，就说明领取它的执行器已经不在了。
fn task_owes_work(task: &AgentTaskRecord, now: f64) -> bool {
    match task.status.trim() {
        TASK_STATUS_PENDING | TASK_STATUS_RETRY => true,
        TASK_STATUS_RUNNING => now - task.updated_at <= TASK_EXECUTOR_GRACE_S,
        _ => false,
    }
}

fn queue_scan_delay(
    cross_process: bool,
    next_due: Option<f64>,
    now: f64,
    poll_interval_ms: u64,
) -> Option<std::time::Duration> {
    let due = next_due.map(|deadline| {
        std::time::Duration::from_secs_f64((deadline - now).max(0.0))
            .max(std::time::Duration::from_millis(poll_interval_ms))
    });
    if cross_process {
        Some(
            due.unwrap_or(CROSS_PROCESS_QUEUE_POLL_INTERVAL)
                .min(CROSS_PROCESS_QUEUE_POLL_INTERVAL),
        )
    } else {
        due
    }
}

#[derive(Debug, Clone)]
pub struct QueueInfo {
    pub task_id: String,
    pub thread_id: String,
    pub session_id: String,
    pub queue_ahead: usize,
    pub queue_total: usize,
    pub active_ahead: usize,
    pub wait_ahead: usize,
    /// Why this task is waiting. `input`/`scheduler` keep the session running;
    /// only `capacity` represents a global concurrency wait.
    pub wait_reason: String,
    /// Durable ThreadLog change cursor for this queue Item.
    pub queue_change_seq: i64,
    pub queue_after_change_seq: i64,
}

#[derive(Debug, Clone, Default)]
pub struct ThreadCancelSettlement {
    pub monitor_cancelled: bool,
    pub child_sessions_cancelled: usize,
    pub queued_tasks_cancelled: usize,
    pub running_tasks_marked_cancelled: usize,
    pub thread_status_reset: bool,
    pub settlement_event_id: i64,
    pub turns_cancelled: usize,
}

#[derive(Debug)]
pub enum ThreadSubmitOutcome {
    Run(Box<WunderRequest>, Option<SessionLease>),
    Queued(QueueInfo),
}

#[derive(Debug)]
pub struct SessionLease {
    session_id: String,
    pending_sessions: Arc<StdMutex<HashSet<String>>>,
    active_runtime_sessions: Arc<StdMutex<HashSet<String>>>,
    queue_wake: Option<mpsc::Sender<()>>,
    executions: Option<Arc<StdMutex<HashMap<String, LeaseExecution>>>>,
    goal_wake: Option<GoalLeaseWake>,
}

/// Re-evaluates a deferred goal drive once the session fence is released.
struct GoalLeaseWake {
    service: Weak<goal::GoalService>,
    user_id: String,
    session_id: String,
}

impl std::fmt::Debug for GoalLeaseWake {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GoalLeaseWake")
            .field("session_id", &self.session_id)
            .finish_non_exhaustive()
    }
}

impl GoalLeaseWake {
    fn wake(&self) {
        if let Some(service) = self.service.upgrade() {
            service
                .driver()
                .notify_lease_released(&self.user_id, &self.session_id);
        }
    }
}

#[derive(Debug, Default)]
struct LeaseExecution {
    turn_id: String,
    interrupted: bool,
}

impl SessionLease {
    fn new(
        session_id: String,
        pending_sessions: Arc<StdMutex<HashSet<String>>>,
        active_runtime_sessions: Arc<StdMutex<HashSet<String>>>,
    ) -> Self {
        Self {
            session_id,
            pending_sessions,
            active_runtime_sessions,
            queue_wake: None,
            executions: None,
            goal_wake: None,
        }
    }

    /// Bind the goal driver so releasing the fence re-evaluates a deferred
    /// drive (a goal change during a running turn is otherwise stranded).
    fn bind_goal_wake(
        &mut self,
        service: &Arc<goal::GoalService>,
        user_id: &str,
        session_id: &str,
    ) {
        self.goal_wake = Some(GoalLeaseWake {
            service: Arc::downgrade(service),
            user_id: user_id.trim().to_string(),
            session_id: session_id.trim().to_string(),
        });
    }
}

impl Drop for SessionLease {
    fn drop(&mut self) {
        if self.session_id.trim().is_empty() {
            return;
        }
        if let Ok(mut guard) = self.pending_sessions.lock() {
            guard.remove(self.session_id.as_str());
        }
        if let Ok(mut active) = self.active_runtime_sessions.lock() {
            if let Some(executions) = &self.executions {
                if let Ok(mut guard) = executions.lock() {
                    guard.remove(&self.session_id);
                }
            }
            active.remove(self.session_id.as_str());
        }
        if let Some(wake) = &self.queue_wake {
            let _ = wake.try_send(());
        }
        if let Some(wake) = self.goal_wake.take() {
            wake.wake();
        }
    }
}

#[derive(Clone)]
pub struct ThreadRuntime {
    config_store: ConfigStore,
    user_store: Arc<UserStore>,
    monitor: Arc<MonitorState>,
    orchestrator: Arc<Orchestrator>,
    command_sessions: Arc<CommandSessionBroker>,
    queue_tx: mpsc::Sender<()>,
    queue_rx: Arc<Mutex<Option<mpsc::Receiver<()>>>>,
    running_threads: Arc<Mutex<HashSet<String>>>,
    pending_sessions: Arc<StdMutex<HashSet<String>>>,
    active_runtime_sessions: Arc<StdMutex<HashSet<String>>>,
    started: Arc<std::sync::atomic::AtomicBool>,
    transitions: Arc<StdMutex<HashMap<String, Weak<Mutex<()>>>>>,
    executions: Arc<StdMutex<HashMap<String, LeaseExecution>>>,
    admission_slots: Arc<Semaphore>,
}

impl ThreadRuntime {
    pub fn new(
        config_store: ConfigStore,
        user_store: Arc<UserStore>,
        monitor: Arc<MonitorState>,
        orchestrator: Arc<Orchestrator>,
        command_sessions: Arc<CommandSessionBroker>,
    ) -> Arc<Self> {
        let (queue_tx, queue_rx) = mpsc::channel(64);
        let runtime = Arc::new(Self {
            config_store,
            user_store,
            monitor,
            orchestrator,
            command_sessions,
            queue_tx,
            queue_rx: Arc::new(Mutex::new(Some(queue_rx))),
            running_threads: Arc::new(Mutex::new(HashSet::new())),
            pending_sessions: Arc::new(StdMutex::new(HashSet::new())),
            active_runtime_sessions: Arc::new(StdMutex::new(HashSet::new())),
            started: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            transitions: Arc::new(StdMutex::new(HashMap::new())),
            executions: Arc::default(),
            admission_slots: Arc::new(Semaphore::new(8)),
        });
        *runtime.orchestrator.task_runtime.write() = Arc::downgrade(&runtime);
        runtime
            .orchestrator
            .goal_handle()
            .driver()
            .set_host(runtime.clone());
        runtime
    }

    pub fn queue_waker(&self) -> mpsc::Sender<()> {
        self.queue_tx.clone()
    }

    pub fn start(self: Arc<Self>) {
        if self.started.swap(true, std::sync::atomic::Ordering::AcqRel) {
            return;
        }
        let runtime = self.clone();
        long_task::spawn("runtime.thread.queue_loop", async move {
            runtime.run_loop().await;
        });
    }

    pub async fn wake(&self) {
        let _ = self.queue_tx.try_send(());
    }

    pub async fn submit_user_request(&self, request: WunderRequest) -> Result<ThreadSubmitOutcome> {
        self.submit_request(request, false).await
    }

    pub(crate) async fn request_preparation_slot(&self) -> Result<OwnedSemaphorePermit> {
        Ok(self.admission_slots.clone().acquire_owned().await?)
    }

    /// Trusted background deliveries must always get a durable queue entry.
    /// This prevents a timed message from racing an active thread's lock after
    /// its own user turn has already been accepted.
    pub(crate) async fn submit_scheduled_request(
        &self,
        request: WunderRequest,
    ) -> Result<ThreadSubmitOutcome> {
        self.submit_request(request, true).await
    }

    async fn submit_request(
        &self,
        mut request: WunderRequest,
        force_runtime_queue: bool,
    ) -> Result<ThreadSubmitOutcome> {
        let admission_wait = long_task::scope("chat.admit.wait");
        let _admission = self.admission_slots.acquire().await?;
        drop(admission_wait);
        let _admission_scope = long_task::scope("chat.admit");
        let user_id = request.user_id.trim().to_string();
        if user_id.is_empty() {
            return Err(anyhow!(i18n::t("error.user_id_required")));
        }
        request.client_message_id =
            normalize_client_message_id(request.client_message_id.as_deref());
        // An inquiry answer is a normal new user turn. The private id only
        // tells the durable transcript which waiting turn to settle after the
        // new admission succeeds; it must never become the new turn's root.
        let inquiry_turn_id = crate::storage::thread_admission::inquiry_turn_id(&json!({
            "inquiry_turn_id": request.config_overrides.as_ref().and_then(|value| value.get("__inquiry_turn_id"))
        }))?;
        // Local interactive input means "send now". Read it before the internal
        // markers are stripped: the flag itself must never reach the durable
        // task payload, but stripping it first silently turned every answer
        // typed while a question panel was open into a queued turn.
        let interactive_reply = request
            .config_overrides
            .as_ref()
            .and_then(|value| value.get("__interactive_chat"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if let Some(overrides) = request
            .config_overrides
            .as_mut()
            .and_then(Value::as_object_mut)
        {
            // Scheduler authority is internal; request payloads cannot grant priority or claim ownership.
            overrides.remove("__queue_task_id");
            overrides.remove("__queue_priority");
            overrides.remove("__thread_log_turn_id");
            overrides.remove("__thread_log_user_round");
            overrides.remove("__inquiry_turn_id");
            overrides.remove("__root_user_round");
            overrides.remove("__interactive_chat");
        }
        request.enforce_runtime_queue = true;
        let agent_id = normalize_agent_id(request.agent_id.as_deref());
        // The request owns its task thread. Agent identity never selects or locks a conversation.
        let session_id = match request
            .session_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
        {
            Some(id) => id.to_string(),
            None => {
                let store = self.user_store.clone();
                let owner_id = user_id.clone();
                let agent_for_session = agent_id.clone();
                blocking::run_db("runtime.thread.create_task_session_id", move || {
                    create_task_session_id_with(&store, &owner_id, &agent_for_session)
                })
                .await?
            }
        };
        {
            let store = self.user_store.clone();
            let owner_id = user_id.clone();
            let session_for_record = session_id.clone();
            let agent_for_record = agent_id.clone();
            blocking::run_db("runtime.thread.ensure_session_record", move || {
                ensure_session_record_with(
                    &store,
                    &owner_id,
                    &session_for_record,
                    &agent_for_record,
                )
            })
            .await?;
        }
        let goal_round_tag = goal::read_goal_round_tag(request.config_overrides.as_ref());
        if goal_round_tag.is_none() {
            // Competing input withdraws queued goal rounds; the driver settles
            // the withdrawal into a pause at the next idle point.
            let withdrawn = self.cancel_queued_goal_rounds(&session_id).await?;
            if !withdrawn.is_empty() {
                self.orchestrator
                    .goal_handle()
                    .driver()
                    .notify_rounds_withdrawn(&user_id, &session_id, &withdrawn);
            }
        }
        request.session_id = Some(session_id.clone());
        request.agent_id = (!agent_id.is_empty()).then_some(agent_id.clone());
        let goal_meta = goal_round_tag.as_ref().map(|tag| {
            json!({"type": "goal_round", "goal_id": tag.goal_id, "revision": tag.revision, "round": tag.round})
        });
        // A scheduled delivery is tagged by the scheduler itself; the marker
        // keeps the durable transcript honest about who produced the turn.
        let scheduled_meta =
            crate::services::cron::scheduled_turn_meta(request.config_overrides.as_ref());
        let root_user_round = if goal_round_tag.is_some() {
            let storage = self.user_store.storage_backend();
            let session = session_id.clone();
            blocking::run_db("goal.root_user_round", move || {
                let round = storage.latest_thread_user_round_by_session(&session)?;
                Ok((round > 0).then_some(round))
            })
            .await?
        } else {
            None
        };
        // An inquiry answer releases the thread from its waiting state. The
        // monitor still reports `waiting` for the unanswered panel, but that is
        // not a busy thread: no session lock is held, and queueing the answer
        // would delay the very turn the user just supplied.
        let inquiry_answer = inquiry_turn_id.is_some();
        // 本地交互形态（桌面版 / 安卓版）在输入框里敲出的下一句，语义上永远是
        // 「现在就说」：线程停在问询面板上时它不该被排进队列——那个面板正是
        // 这句话要回答的东西，排队只会让它一直等到面板被点掉才发出去。
        // 后台投递、定时任务与云端请求不带这个标记，排队语义不变。
        let input = json!({
            "role": "user", "content": request.question,
            "client_message_id": request.client_message_id, "attachments": request.attachments,
            "meta": goal_meta.or(scheduled_meta),
            "root_user_round": root_user_round,
            "inquiry_turn_id": inquiry_turn_id,
            "local_open_lease": request.config_overrides.as_ref().and_then(|v| v.get("__local_open_lease")),
        });
        let storage = self.user_store.storage_backend().clone();
        let resume_from_seq = self
            .orchestrator
            .committer
            .latest_position(&session_id)
            .await?;
        let accepted = self
            .orchestrator
            .committer
            .accept_turn(&user_id, &session_id, &input)
            .await?;
        let thread_turn_id = accepted["turn_id"].as_str().unwrap_or_default().to_string();
        let user_round = accepted["user_turn_index"].as_i64().unwrap_or(1);
        if accepted["created"] == false {
            return Err(anyhow!("client_message_id already accepted"));
        }
        if let Some(tag) = goal_round_tag.as_ref() {
            // Goal-round admission: the transcript fact that consumes one
            // round of the cap. No revision bump, no goal-change event.
            let admitted = self
                .orchestrator
                .goal_handle()
                .admit_round_while_controlled(&storage, &user_id, &session_id, tag)
                .await
                .unwrap_or(false);
            if !admitted {
                return Err(anyhow!("goal round admission failed"));
            }
        }
        let overrides = request.config_overrides.get_or_insert_with(|| json!({}));
        if let Some(map) = overrides.as_object_mut() {
            map.insert(
                "__thread_log_turn_id".into(),
                json!(thread_turn_id.to_string()),
            );
            map.insert("__thread_log_user_round".into(), json!(user_round));
            map.insert(
                "__thread_log_resume_from_seq".into(),
                json!(resume_from_seq),
            );
        }
        let session_id = Some(session_id);
        let mut lease = None;
        let config = self.config_store.get().await;
        // Autonomous execution also needs the cancellation fence during the
        // gap between transcript admission and monitor registration.
        if config.agent_queue.enabled || force_runtime_queue || goal_round_tag.is_some() {
            if let Some(session_id) = session_id.as_deref() {
                // A background scheduled message always enters the durable
                // queue. This makes acceptance atomic from the chat page's
                // point of view: it owns a fresh turn before any execution
                // may start, and can never be attached to the active turn.
                if force_runtime_queue
                    || self
                        .should_queue(
                            &user_id,
                            Some(session_id),
                            inquiry_answer || interactive_reply,
                        )
                        .await
                {
                    let info = self
                        .enqueue_task(&request, &agent_id, Some(session_id))
                        .await?;
                    return Ok(ThreadSubmitOutcome::Queued(info));
                }
                lease = self
                    .try_acquire_start_lease(session_id, &thread_turn_id)
                    .await;
                if lease.is_none() {
                    let info = self
                        .enqueue_task(&request, &agent_id, Some(session_id))
                        .await?;
                    return Ok(ThreadSubmitOutcome::Queued(info));
                }
                if let Some(active) = lease.as_mut() {
                    active.bind_goal_wake(&self.orchestrator.goal_handle(), &user_id, session_id);
                }
            }
        }

        Ok(ThreadSubmitOutcome::Run(Box::new(request), lease))
    }

    /// Admit and run one goal round (driver host). The round is validated
    /// against the exact armed revision, executed with the session's own tool
    /// surface, and drained in the background like any queued turn.
    async fn submit_goal_round(
        &self,
        user_id: &str,
        session_id: &str,
        tag: goal::GoalRoundTag,
    ) -> Result<()> {
        let service = self.orchestrator.goal_handle();
        let _control = service.control_guard(session_id).await;
        let session = self
            .user_store
            .get_chat_session(user_id, session_id)?
            .ok_or_else(|| anyhow!(i18n::t("error.session_not_found")))?;
        let user = self
            .user_store
            .get_user_by_id(user_id)?
            .ok_or_else(|| anyhow!(i18n::t("error.permission_denied")))?;
        let storage = self.user_store.storage_backend().clone();
        let Some(view) = self
            .orchestrator
            .goal_handle()
            .get_view(&storage, user_id, session_id)
            .await?
            .filter(|view| view.record.goal_id == tag.goal_id)
        else {
            service.driver().notify_turn_ended(
                user_id,
                session_id,
                Some(&tag),
                goal::TurnEndOutcome::Completed,
            );
            return Ok(());
        };
        if view.record.revision != tag.revision
            || view.record.phase != goal::PHASE_ACTIVE
            || view.activation != goal::GoalActivation::Armed
            || view.record.rounds_started != tag.round - 1
        {
            service.driver().notify_turn_ended(
                user_id,
                session_id,
                Some(&tag),
                goal::TurnEndOutcome::Completed,
            );
            return Ok(());
        }
        let tool_names = self
            .orchestrator
            .resolve_session_effective_tool_names(&user, &session)
            .await;
        let config = self.config_store.get().await;
        let agent = if session
            .agent_id
            .as_deref()
            .is_none_or(|id| matches!(id.trim(), "" | "default" | "__default__"))
        {
            crate::user_store::build_default_agent_record_from_storage(
                self.user_store.storage_backend().as_ref(),
                user_id,
            )
            .ok()
        } else {
            session
                .agent_id
                .as_deref()
                .and_then(|id| self.user_store.get_user_agent_by_id(id).ok().flatten())
        };
        let approval_mode = agent
            .map(|agent| agent.approval_mode)
            .or_else(|| config.security.approval_mode.clone())
            .unwrap_or_else(|| "full_auto".to_string());
        let mut overrides = goal::goal_round_overrides(None, &tag);
        if let Some(map) = overrides.as_object_mut() {
            map.insert(
                "security".to_string(),
                json!({ "approval_mode": approval_mode }),
            );
        }
        let question = goal::prompt::render_goal_round_prompt(
            &view.record.objective,
            tag.round,
            view.record.max_goal_rounds,
        );
        let request = WunderRequest {
            user_id: user_id.trim().to_string(),
            question,
            client_message_id: None,
            tool_names,
            skip_tool_calls: false,
            stream: true,
            session_id: Some(session.session_id.clone()),
            agent_id: session.agent_id.clone(),
            workspace_container_id: None,
            workspace_id: None,
            model_name: None,
            language: Some(crate::i18n::get_language()),
            config_overrides: Some(overrides),
            agent_prompt: None,
            preview_skill: false,
            attachments: None,
            allow_queue: true,
            is_admin: UserStore::is_admin(&user),
            enforce_runtime_queue: false,
            approval_tx: None,
        };
        match self.submit_user_request(request).await? {
            ThreadSubmitOutcome::Queued(_) => Ok(()),
            ThreadSubmitOutcome::Run(request, lease) => {
                let orchestrator = self.orchestrator.clone();
                long_task::spawn("runtime.thread.goal_round.run", async move {
                    match orchestrator.stream(*request).await {
                        Ok(stream) => {
                            tokio::pin!(stream);
                            while let Some(item) = stream.next().await {
                                if item.is_err() {
                                    break;
                                }
                                // Drain the background goal round stream; clients
                                // resume persisted stream events through the
                                // session event channel.
                            }
                        }
                        Err(err) => {
                            warn!("goal round stream failed: {err}");
                        }
                    }
                    drop(lease);
                    orchestrator
                        .goal_handle()
                        .driver()
                        .notify_goal_changed(&user.user_id, &session.session_id);
                });
                Ok(())
            }
        }
    }

    /// Withdraw pending queued goal rounds (competing input or stop).
    async fn cancel_queued_goal_rounds(&self, session_id: &str) -> Result<Vec<goal::GoalRoundTag>> {
        let cleaned = session_id.trim();
        if cleaned.is_empty() {
            return Ok(Vec::new());
        }
        let thread_id = format!("thread_{cleaned}");
        let tasks = self.list_thread_tasks(&thread_id, None, 32).await?;
        let mut withdrawn = Vec::new();
        for task in tasks {
            let is_pending = task.status == TASK_STATUS_PENDING || task.status == TASK_STATUS_RETRY;
            if !is_pending {
                continue;
            }
            if let Some(tag) =
                goal::read_goal_round_tag(task.request_payload.get("config_overrides"))
            {
                let _ = self.cancel_task(&task.task_id).await;
                withdrawn.push(tag);
            }
        }
        Ok(withdrawn)
    }

    pub async fn list_thread_tasks(
        &self,
        thread_id: &str,
        status: Option<&str>,
        limit: i64,
    ) -> Result<Vec<AgentTaskRecord>> {
        let store = self.user_store.clone();
        let thread_id = thread_id.to_string();
        let status = status.map(|value| value.to_string());
        blocking::run_db("runtime.thread.list_thread_tasks", move || {
            store.list_agent_tasks_by_thread(&thread_id, status.as_deref(), limit)
        })
        .await
    }

    async fn get_agent_task(&self, task_id: &str) -> Result<Option<AgentTaskRecord>> {
        let store = self.user_store.clone();
        let task_id = task_id.to_string();
        blocking::run_db("runtime.thread.get_agent_task", move || {
            store.get_agent_task(&task_id)
        })
        .await
    }

    pub async fn cancel_task(&self, task_id: &str) -> Result<()> {
        let now = now_ts();
        let task = self.get_agent_task(task_id).await?;
        if let Some(task) = task.as_ref() {
            if let Some(turn_id) = task
                .request_payload
                .pointer("/config_overrides/__thread_log_turn_id")
                .and_then(Value::as_str)
            {
                let payload = json!({"session_id": task.session_id, "turn_id": turn_id, "status": "cancelled", "error": "cancelled"});
                let _ = self
                    .orchestrator
                    .committer
                    .update_turn(
                        &task.user_id,
                        &task.session_id,
                        turn_id,
                        "cancelled",
                        "cancelled",
                        &payload,
                    )
                    .await;
            }
        }
        self.write_task_status(self.task_status_update(
            task_id,
            TASK_STATUS_CANCELLED,
            0,
            now,
            None,
            Some(now),
            Some("cancelled"),
            now,
        ))
        .await?;
        // A queued round may never enter the orchestrator, so cancellation
        // itself must release its driver reservation.
        if let Some(task) = task {
            if let Some(tag) =
                goal::read_goal_round_tag(task.request_payload.get("config_overrides"))
            {
                self.orchestrator.goal_handle().driver().notify_turn_ended(
                    &task.user_id,
                    &task.session_id,
                    Some(&tag),
                    goal::TurnEndOutcome::Aborted,
                );
            }
        }
        Ok(())
    }

    /// Interrupt the current execution so the oldest queued input can dispatch,
    /// preserving every parked successor.
    pub async fn interject_session(
        &self,
        user_id: &str,
        session_id: &str,
        cancel_source: &str,
    ) -> Result<ThreadCancelSettlement> {
        self.interrupt_session_for_delivery(user_id, session_id, cancel_source)
            .await
    }

    /// Interrupt the live execution of one thread without touching its queue.
    /// A timed delivery must never delete work the user already queued, so it
    /// interrupts the way a user interjection does: the running turn settles
    /// itself, pending tasks stay durable, and the delivery is dispatched by
    /// the queue once the session is idle again.
    pub(crate) async fn interrupt_session_for_delivery(
        &self,
        user_id: &str,
        session_id: &str,
        cancel_source: &str,
    ) -> Result<ThreadCancelSettlement> {
        let transition = self.transition_gate(session_id);
        let _transition = transition.lock().await;
        self.cancel_session_activity_inner(user_id, session_id, cancel_source, true)
            .await
    }

    pub async fn cancel_session_activity(
        &self,
        user_id: &str,
        session_id: &str,
        cancel_source: &str,
    ) -> Result<ThreadCancelSettlement> {
        let transition = self.transition_gate(session_id);
        let _transition = transition.lock().await;
        self.cancel_session_activity_inner(user_id, session_id, cancel_source, false)
            .await
    }

    /// 崩溃窗口孤儿受理的结算入口（桌面打开线程成功路径触发）。只把
    /// 无存活会话锁、无存活任务的非终态受理落 interrupted；存活执行
    /// 与排队任务不受影响。返回值是本轮结算的条数。
    pub async fn settle_thread_orphans(&self, session_id: &str) -> Result<usize> {
        let session_id = session_id.trim();
        if session_id.is_empty() {
            return Ok(0);
        }
        self.orchestrator
            .committer
            .settle_thread_orphans(session_id)
            .await
    }

    async fn cancel_session_activity_inner(
        &self,
        user_id: &str,
        session_id: &str,
        cancel_source: &str,
        preserve_root_queue: bool,
    ) -> Result<ThreadCancelSettlement> {
        let cleaned_user = user_id.trim();
        let cleaned_session = session_id.trim();
        if cleaned_user.is_empty() || cleaned_session.is_empty() {
            return Err(anyhow!(i18n::t("error.content_required")));
        }
        let source = cancel_source.trim();
        let source = if source.is_empty() {
            "thread_cancel"
        } else {
            source
        };

        // This fence belongs to the lease, including the pre-registration gap.
        // Registration may reset monitor flags, but cannot reset this execution.
        {
            let active = self
                .active_runtime_sessions
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if active.contains(cleaned_session) {
                if let Some(execution) = self
                    .executions
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get_mut(cleaned_session)
                {
                    execution.interrupted = true;
                }
            }
        }
        let monitor_cancelled = self.monitor.cancel_with_source(cleaned_session, source);
        self.cancel_remote_command_sessions(cleaned_user, cleaned_session)
            .await;
        let cancelled_commands = self
            .command_sessions
            .terminate_scope(cleaned_user, cleaned_session);
        self.orchestrator.scheduling.cancel(cleaned_session);

        // Cancelling a parent turn also cancels every descendant execution unit.
        // Child records stay durable so a later subagent send can resume them.
        let storage = self.user_store.storage_backend();
        let user = cleaned_user.to_string();
        let root = cleaned_session.to_string();
        let descendant_session_ids = blocking::run_db("thread.cancel.descendants", move || {
            super::descendants::collect(storage.as_ref(), &user, &root)
        })
        .await?;
        let mut child_sessions_cancelled = 0usize;
        let mut child_commands_cancelled = 0usize;
        for child_session_id in &descendant_session_ids {
            self.cancel_remote_command_sessions(cleaned_user, child_session_id)
                .await;
            child_commands_cancelled = child_commands_cancelled.saturating_add(
                self.command_sessions
                    .terminate_scope(cleaned_user, child_session_id),
            );
            if self.monitor.cancel_with_source(child_session_id, source) {
                child_sessions_cancelled = child_sessions_cancelled.saturating_add(1);
                self.emit_thread_status_event(
                    child_session_id,
                    cleaned_user,
                    "cancelled",
                    source,
                    0,
                    0,
                )
                .await;
            }
            self.orchestrator.scheduling.cancel(child_session_id);
        }

        let mut queued_tasks_cancelled = 0usize;
        let mut running_tasks_marked_cancelled = 0usize;
        // A stop request arrives while the executor is usually still inside a
        // tool call: it cannot end before that call returns. Writing this
        // process's running task and turn as cancelled right now is what made a
        // stopped thread look settled while its tools kept writing — and the
        // composer reads that status to decide whether the thread is busy, so
        // the next message went out, the engine parked it behind work that had
        // never stopped, and the window painted a「排队中」bubble the user never
        // asked for. The executor owns that terminal: it sees the cancellation
        // at its next checkpoint and settles both rows itself. Anything this
        // process is not executing still settles here.
        let executor_here = self.has_local_execution(cleaned_session);
        for task_session_id in std::iter::once(cleaned_session)
            .chain(descendant_session_ids.iter().map(String::as_str))
        {
            // Interjection cancels the live execution token. Its executor owns
            // terminal settlement; touching the task ledger here could cancel
            // the promoted successor after the current lease is released.
            if preserve_root_queue && task_session_id == cleaned_session {
                continue;
            }
            let thread_id = format!("thread_{task_session_id}");
            for status in [TASK_STATUS_PENDING, TASK_STATUS_RETRY, TASK_STATUS_RUNNING] {
                // The run this process is executing settles its own task row.
                if executor_here
                    && task_session_id == cleaned_session
                    && status == TASK_STATUS_RUNNING
                {
                    continue;
                }
                loop {
                    let store = self.user_store.clone();
                    let thread = thread_id.clone();
                    let user = cleaned_user.to_string();
                    let tasks = blocking::run_db("thread.cancel.queue_page", move || {
                        store
                            .list_agent_tasks_by_thread(&thread, Some(status), 256)
                            .map(|tasks| {
                                tasks
                                    .into_iter()
                                    .filter(|task| task.user_id == user)
                                    .collect::<Vec<_>>()
                            })
                    })
                    .await?;
                    if tasks.is_empty() {
                        break;
                    }
                    let page_len = tasks.len();
                    for task in tasks {
                        self.cancel_task(&task.task_id).await?;
                        if status == TASK_STATUS_RUNNING {
                            running_tasks_marked_cancelled += 1;
                        } else {
                            queued_tasks_cancelled += 1;
                        }
                        self.emit_queue_event(
                            task_session_id,
                            cleaned_user,
                            "queue_fail",
                            json!({
                                "queue_id": task.task_id, "thread_id": task.thread_id,
                                "session_id": task.session_id, "agent_id": task.agent_id,
                                "user_id": task.user_id, "status": TASK_STATUS_CANCELLED,
                                "error": "cancelled", "queue_ahead": 0, "queue_total": 0,
                            }),
                        )
                        .await;
                    }
                    if page_len < 256 {
                        break;
                    }
                }
            }
        }

        let thread_status_reset = !preserve_root_queue;
        let mut turns_cancelled = 0;
        for thread in std::iter::once(cleaned_session)
            .chain(descendant_session_ids.iter().map(String::as_str))
        {
            if preserve_root_queue && thread == cleaned_session {
                continue;
            }
            // Same rule as the task ledger: the running turn of a run this
            // process still owns is settled by that executor, not here.
            turns_cancelled += if executor_here && thread == cleaned_session {
                self.orchestrator
                    .committer
                    .cancel_parked_turns(cleaned_user, thread, source)
                    .await?
            } else {
                self.orchestrator
                    .committer
                    .cancel_active_turns(cleaned_user, thread, source)
                    .await?
            };
        }
        let settlement_event_id = if preserve_root_queue {
            0
        } else {
            self.emit_thread_status_event(
                cleaned_session,
                cleaned_user,
                // A thread whose own executor is still winding down is not
                // cancelled yet: it reports「正在停止」and only becomes terminal
                // when the executor settles its turn.
                if executor_here {
                    "cancelling"
                } else {
                    "cancelled"
                },
                source,
                queued_tasks_cancelled,
                running_tasks_marked_cancelled,
            )
            .await
        };
        let _ = self.queue_tx.try_send(());

        if !preserve_root_queue
            && !executor_here
            && !self
                .has_live_session_lock(cleaned_user, cleaned_session)
                .await
        {
            self.monitor.mark_cancelled(cleaned_session);
        }
        // An interrupt with nothing left to terminate is the common case;
        // it must not push a line into the log on every stop.
        if cancelled_commands + child_commands_cancelled > 0 {
            tracing::info!(
                user_id = cleaned_user,
                session_id = cleaned_session,
                cancelled_commands,
                child_commands_cancelled,
                "terminated active command sessions for interrupted thread tree"
            );
        } else {
            tracing::debug!(
                user_id = cleaned_user,
                session_id = cleaned_session,
                "interrupted thread tree had no active command sessions"
            );
        }

        Ok(ThreadCancelSettlement {
            monitor_cancelled,
            child_sessions_cancelled,
            queued_tasks_cancelled,
            running_tasks_marked_cancelled,
            thread_status_reset,
            settlement_event_id,
            turns_cancelled,
        })
    }

    async fn cancel_remote_command_sessions(&self, user_id: &str, session_id: &str) {
        let config = self.config_store.get().await;
        if !crate::sandbox::sandbox_enabled(&config) {
            return;
        }
        for command_session_id in self
            .command_sessions
            .running_session_ids(user_id, session_id)
        {
            if command_session_id.starts_with("sandcmd_") {
                let _ = crate::sandbox::cancel_command_session(
                    &config,
                    user_id,
                    session_id,
                    &command_session_id,
                )
                .await;
            }
        }
    }

    pub fn create_task_session_id(&self, user_id: &str, agent_id: &str) -> Result<String> {
        create_task_session_id_with(&self.user_store, user_id, agent_id)
    }

    async fn should_queue(
        &self,
        user_id: &str,
        session_id: Option<&str>,
        allow_waiting: bool,
    ) -> bool {
        let Some(session_id) = session_id else {
            return false;
        };
        let config = self.config_store.get().await;
        if !config.agent_queue.enabled {
            return false;
        }
        !self
            .session_available_for_submit(user_id, session_id, allow_waiting)
            .await
    }

    async fn try_acquire_start_lease(
        &self,
        session_id: &str,
        turn_id: &str,
    ) -> Option<SessionLease> {
        let transition = self.transition_gate(session_id);
        // A hand-off may await remote cleanup; keep scheduling other threads.
        let _transition = transition.try_lock().ok()?;
        let config = self.config_store.get().await;
        let mut lease = try_acquire_start_lease_with_limit(
            session_id,
            config
                .server
                .max_active_sessions
                .max(1)
                .saturating_add(self.orchestrator.scheduling.suspended_count()),
            &self.pending_sessions,
            &self.active_runtime_sessions,
        )?;
        lease.queue_wake = Some(self.queue_tx.clone());
        self.executions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                session_id.into(),
                LeaseExecution {
                    turn_id: turn_id.into(),
                    interrupted: false,
                },
            );
        lease.executions = Some(self.executions.clone());
        Some(lease)
    }

    pub(crate) fn execution_interrupted(&self, session: &str) -> bool {
        self.executions
            .lock()
            .map(|runs| runs.get(session).is_some_and(|run| run.interrupted))
            .unwrap_or(true)
    }

    /// Whether this process currently owns a running execution for the thread.
    /// Used by the local UI so control actions can still fence their own turn
    /// after the open lease lapsed (system sleep, stalled heartbeat).
    pub fn has_local_execution(&self, session: &str) -> bool {
        let session = session.trim();
        !session.is_empty()
            && self
                .active_runtime_sessions
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(session)
    }

    /// Serialize destructive hand-off with admission for this thread only.
    /// Weak entries retain no idle locks; unrelated threads never await each other.
    fn transition_gate(&self, session: &str) -> Arc<Mutex<()>> {
        let mut gates = self.transitions.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(gate) = gates.get(session).and_then(Weak::upgrade) {
            return gate;
        }
        gates.retain(|_, gate| gate.strong_count() > 0);
        let gate = Arc::new(Mutex::new(()));
        gates.insert(session.to_owned(), Arc::downgrade(&gate));
        gate
    }

    async fn enqueue_task(
        &self,
        request: &WunderRequest,
        agent_id: &str,
        session_id: Option<&str>,
    ) -> Result<QueueInfo> {
        let Some(session_id) = session_id.filter(|value| !value.trim().is_empty()) else {
            return Err(anyhow!(i18n::t("error.session_not_found")));
        };
        let thread_id = format!("thread_{session_id}");
        let now = now_ts();
        let mut payload = serde_json::to_value(request).unwrap_or(Value::Null);
        if let Value::Object(ref mut map) = payload {
            map.insert("stream".to_string(), Value::Bool(true));
        }
        let mut record = AgentTaskRecord {
            task_id: format!("task_{}", Uuid::new_v4().simple()),
            thread_id: thread_id.clone(),
            user_id: request.user_id.clone(),
            agent_id: agent_id.to_string(),
            session_id: session_id.to_string(),
            status: TASK_STATUS_PENDING.to_string(),
            request_payload: payload,
            request_id: None,
            retry_count: 0,
            retry_at: now,
            created_at: now,
            updated_at: now,
            started_at: None,
            finished_at: None,
            last_error: None,
        };
        let wait_reason = self
            .queue_wait_reason(&record.user_id, &record.session_id)
            .await
            .to_string();
        record.request_payload["__queue_wait"] = json!({
            "queue_id":record.task_id,"reason":wait_reason,"priority":0
        });
        let store = self.user_store.clone();
        let inserted_record = record.clone();
        blocking::run_db("runtime.thread.insert_agent_task", move || {
            store.insert_agent_task(&inserted_record)
        })
        .await?;
        let total_pending = self.count_all_pending_tasks().await;
        let queue_stats = self.compute_queue_stats(&record, total_pending).await;
        let storage = self.user_store.storage_backend();
        let task_id = record.task_id.clone();
        let queue_payload = json!({
            "queue_ahead": queue_stats.queue_ahead, "queue_total": queue_stats.queue_total,
            "active_ahead": queue_stats.active_ahead, "wait_ahead": queue_stats.wait_ahead
        });
        blocking::run_db("runtime.thread.enter_queue_payload", move || {
            storage.update_agent_task_queue_payload(&task_id, &queue_payload)
        })
        .await?;
        // Entry park: the accepted turn is already `queued` here, while the
        // queue loop's first tick is still pending. A thread opened in that
        // window (reload, second device) reads the turn control, so the rank
        // has to be durable at admission, not only once the tick runs.
        if let Err(error) = self
            .publish_queue_wait(&record, &queue_stats, &wait_reason)
            .await
        {
            warn!("publish queue entry failed: {error}");
        }
        let queue_change_seq = self
            .emit_queue_event(&record.session_id, &record.user_id, "queue_enter", {
                let mut payload = json!({
                    "queue_id": record.task_id,
                    "thread_id": record.thread_id,
                    "session_id": record.session_id,
                    "agent_id": record.agent_id,
                    "user_id": record.user_id,
                    "queue_ahead": queue_stats.queue_ahead,
                    "queue_total": queue_stats.queue_total,
                    "active_ahead": queue_stats.active_ahead,
                    "wait_ahead": queue_stats.wait_ahead,
                    "reason": wait_reason.clone(),
                    "turn_id": request.config_overrides.as_ref()
                        .and_then(|value| value.get("__thread_log_turn_id"))
                        .cloned().unwrap_or(Value::Null),
                });
                if let (Some(client_message_id), Value::Object(ref mut map)) =
                    (request.client_message_id.as_deref(), &mut payload)
                {
                    map.insert("client_message_id".to_string(), json!(client_message_id));
                }
                if goal::read_goal_round_tag(request.config_overrides.as_ref()).is_some() {
                    payload["hidden_internal_user"] = json!(true);
                }
                payload
            })
            .await;
        let queue_monitor_payload = json!({
            "summary": i18n::t("monitor.summary.queued"),
            "queue_id": record.task_id,
            "thread_id": record.thread_id,
            "session_id": record.session_id,
            "agent_id": record.agent_id,
            "user_id": record.user_id,
            "queue_ahead": queue_stats.queue_ahead,
            "queue_total": queue_stats.queue_total,
            "active_ahead": queue_stats.active_ahead,
            "wait_ahead": queue_stats.wait_ahead,
            "reason": wait_reason.clone(),
            "queue_change_seq": queue_change_seq,
        });
        // Only a real global-slot wait owns the monitor's queued state. A turn
        // parked behind this thread's own execution (or behind a question
        // panel) is input, not a queued thread. Capacity waits also have to
        // register a brand-new thread first: `mark_queued` only updates an
        // existing row, so a first turn admitted into a full server used to be
        // invisible to the admin monitor.
        if wait_reason == "capacity" {
            if self.monitor.contains_session(&record.session_id) {
                self.monitor.mark_queued(&record.session_id, None);
                self.monitor.record_event(
                    &record.session_id,
                    "queue_enter",
                    &queue_monitor_payload,
                );
            } else {
                self.monitor.register_queued(
                    &record.session_id,
                    &record.user_id,
                    &record.agent_id,
                    &request.question,
                    request.is_admin,
                    &queue_monitor_payload,
                );
            }
        }
        let _ = self.queue_tx.try_send(());
        Ok(QueueInfo {
            task_id: record.task_id,
            thread_id: record.thread_id,
            session_id: record.session_id,
            queue_ahead: queue_stats.queue_ahead,
            queue_total: queue_stats.queue_total,
            active_ahead: queue_stats.active_ahead,
            wait_ahead: queue_stats.wait_ahead,
            wait_reason,
            queue_change_seq,
            queue_after_change_seq: queue_change_seq.saturating_sub(1),
        })
    }

    /// Global pending count. One query serves an entire queue tick: it is the
    /// same number for every task, so callers pass it down instead of letting
    /// `compute_queue_stats` re-read it per task.
    async fn count_all_pending_tasks(&self) -> usize {
        let store = self.user_store.clone();
        blocking::run_db("runtime.thread.count_pending_tasks", move || {
            Ok(store
                .count_pending_agent_tasks()
                .map(|count| count.max(0) as usize)
                .unwrap_or(0))
        })
        .await
        .unwrap_or(0)
    }

    async fn queue_wait_reason(&self, user_id: &str, session: &str) -> &'static str {
        if self.session_has_live_execution(user_id, session).await {
            return "input";
        }
        if self.active_runtime_session_count()
            >= self
                .config_store
                .get()
                .await
                .server
                .max_active_sessions
                .max(1)
        {
            return "capacity";
        }
        // A thread parked on a question/approval panel is not competing for a
        // global slot. Whatever arrives behind that panel belongs to the
        // thread's own input queue, not to the capacity queue: reporting it as
        // `scheduler` used to overwrite the panel's waiting state with a
        // "queued" monitor record.
        if self
            .monitor
            .session_status(session)
            .is_some_and(|status| status == crate::monitor::MonitorState::STATUS_WAITING)
        {
            return "input";
        }
        "scheduler"
    }

    /// Whether this session is still executing its own turn. The in-process
    /// lease disappears when the transport stream detaches, while the detached
    /// execution keeps its durable session lock. New input still waits behind
    /// that execution, so the live lock is the authority, not the lease.
    async fn session_has_live_execution(&self, user_id: &str, session: &str) -> bool {
        self.session_has_active_runtime_slot(session)
            || self.holds_session_lock(user_id, session).await
    }

    async fn publish_queue_wait(
        &self,
        task: &AgentTaskRecord,
        stats: &QueueStats,
        reason: &str,
    ) -> Result<()> {
        let Some(turn) = task
            .request_payload
            .pointer("/config_overrides/__thread_log_turn_id")
            .and_then(Value::as_str)
        else {
            return Ok(());
        };
        // The turn control is what a reloaded thread, a second device and the
        // process view read back. Without the rank here the only durable fact
        // is "queued", so the bubble could never say how many turns are ahead
        // of it, no matter what the live frame carried. `reason` comes from the
        // caller's single evaluation so the bubble and the queue frame cannot
        // disagree about why this turn waits.
        self.orchestrator.committer.update_turn(&task.user_id, &task.session_id, turn,
            "queued", "", &json!({"queued_input": {
                "queue_id": task.task_id, "reason": reason,
                "priority": task.request_payload.get("queue_priority").and_then(Value::as_i64).unwrap_or(0),
                "queue_ahead": stats.queue_ahead,
                "active_ahead": stats.active_ahead,
                "wait_ahead": stats.wait_ahead,
                "queue_total": stats.queue_total
            }})).await?;
        Ok(())
    }

    async fn compute_queue_stats(
        &self,
        task: &AgentTaskRecord,
        total_pending: usize,
    ) -> QueueStats {
        let ahead = {
            let store = self.user_store.clone();
            let retry_at = task.retry_at;
            let created_at = task.created_at;
            let task_id = task.task_id.clone();
            blocking::run_db("runtime.thread.count_pending_ahead", move || {
                Ok(store
                    .count_pending_agent_tasks_ahead(retry_at, created_at, &task_id)
                    .map(|count| count.max(0) as usize)
                    .unwrap_or(0))
            })
            .await
            .unwrap_or(0)
        };
        let queue_ahead = ahead.min(total_pending.saturating_sub(1));
        let active_ahead = self
            .compute_active_wait_ahead(&task.user_id, &task.session_id)
            .await;
        QueueStats {
            queue_ahead,
            queue_total: total_pending,
            active_ahead,
            wait_ahead: queue_ahead.saturating_add(active_ahead),
        }
    }

    async fn compute_active_wait_ahead(&self, user_id: &str, session_id: &str) -> usize {
        let cleaned_user = user_id.trim();
        let cleaned_session = session_id.trim();
        if cleaned_user.is_empty() || cleaned_session.is_empty() {
            return 0;
        }
        let active_sessions = self.active_runtime_session_count();
        if active_sessions == 0 {
            return 0;
        }
        let config = self.config_store.get().await;
        if active_sessions >= config.server.max_active_sessions.max(1) {
            return active_sessions;
        }
        self.session_has_active_runtime_slot(cleaned_session) as usize
    }

    fn active_runtime_session_count(&self) -> usize {
        self.active_runtime_sessions
            .lock()
            .map(|guard| {
                guard
                    .len()
                    .saturating_sub(self.orchestrator.scheduling.suspended_count())
            })
            .unwrap_or(0)
    }

    fn session_has_active_runtime_slot(&self, session_id: &str) -> bool {
        let cleaned = session_id.trim();
        if cleaned.is_empty() {
            return false;
        }
        self.active_runtime_sessions
            .lock()
            .map(|guard| guard.contains(cleaned))
            .unwrap_or(false)
    }

    async fn emit_queue_update(&self, task: &AgentTaskRecord, total_pending: usize) {
        // One stats pass feeds the durable turn control and the live frame so
        // the bubble and the admin row can never disagree about the rank.
        let stats = self.compute_queue_stats(task, total_pending).await;
        let reason = self
            .queue_wait_reason(&task.user_id, &task.session_id)
            .await;
        if let Err(error) = self.publish_queue_wait(task, &stats, reason).await {
            warn!("publish queue wait failed: {error}");
        }
        let payload = json!({"queue_ahead":stats.queue_ahead, "queue_total":stats.queue_total,
            "active_ahead":stats.active_ahead, "wait_ahead":stats.wait_ahead});
        if payload.as_object().is_some_and(|fields| {
            fields
                .iter()
                .all(|(key, value)| task.request_payload.get(key) == Some(value))
        }) {
            return;
        }
        let storage = self.user_store.storage_backend();
        let id = task.task_id.clone();
        if !blocking::run_db("queue.update_position", move || {
            storage.update_agent_task_queue_payload(&id, &payload)
        })
        .await
        .unwrap_or(false)
        {
            return;
        }
        self.emit_queue_event(
            &task.session_id,
            &task.user_id,
            "queue_update",
            json!({
                "queue_id": task.task_id,
                "thread_id": task.thread_id,
                "session_id": task.session_id,
                "agent_id": task.agent_id,
                "user_id": task.user_id,
                "queue_ahead": stats.queue_ahead,
                "queue_total": stats.queue_total,
                "active_ahead": stats.active_ahead,
                "wait_ahead": stats.wait_ahead,
                "reason": reason,
            }),
        )
        .await;
    }

    /// Whether a durable session lock row names this session — expired or not.
    /// This is the takeover question ("may I insert a lock?"), not the liveness
    /// one; use [`Self::has_live_session_lock`] to ask whether someone is
    /// actually running the session.
    /// Read off the worker threads: a SQLite read here would stall one of the
    /// few runtime workers on every submit and every queue tick.
    pub(crate) async fn holds_session_lock(&self, user_id: &str, session_id: &str) -> bool {
        let store = self.user_store.clone();
        let user_id = user_id.to_string();
        let session_id = session_id.to_string();
        blocking::run_db("runtime.thread.holds_session_lock", move || {
            Ok(store
                .list_session_locks_by_user(&user_id)
                .map(|locks| {
                    locks
                        .iter()
                        .any(|lock| lock.session_id.trim() == session_id.as_str())
                })
                .unwrap_or(false))
        })
        .await
        .unwrap_or(false)
    }

    /// Whether a *live* session lock — one whose TTL has not run out — names
    /// this session. [`Self::holds_session_lock`] answers "is there a row",
    /// which is the right question when deciding whether to take a lock (an
    /// expired row is replaced on acquire); a row that already expired is a
    /// crash remnant, so anything deciding "is somebody running this right
    /// now" has to use this instead.
    async fn has_live_session_lock(&self, user_id: &str, session_id: &str) -> bool {
        let store = self.user_store.clone();
        let user_id = user_id.to_string();
        let session_id = session_id.to_string();
        blocking::run_db("runtime.thread.has_live_session_lock", move || {
            Ok(store
                .list_session_locks_by_user(&user_id)
                .map(|locks| {
                    let now = now_ts();
                    locks.iter().any(|lock| {
                        lock.session_id.trim() == session_id.as_str()
                            && session_lock_is_live(lock, now)
                    })
                })
                .unwrap_or(false))
        })
        .await
        .unwrap_or(false)
    }

    pub async fn is_session_available_for_submit(&self, user_id: &str, session_id: &str) -> bool {
        self.session_available_for_submit(user_id, session_id, false)
            .await
    }

    /// Whether the engine still owes this session work.
    ///
    /// Only liveness facts decide: this process's executions, an unexpired
    /// session lock, a task the queue will still run, or a task claimed so
    /// recently that its executor may still be taking over.
    ///
    /// The durable monitor row is deliberately **not** part of the verdict. A
    /// process that dies mid-run leaves `running` in the monitor cache and in
    /// the task ledger; treating that text as work refused archiving forever
    /// ("线程正在运行，请先停止再归档") on a thread nobody was running, and the
    /// sidebar could not tell the difference either.
    pub async fn session_has_live_work(&self, user_id: &str, session_id: &str) -> bool {
        let cleaned_user = user_id.trim();
        let cleaned_session = session_id.trim();
        if cleaned_user.is_empty() || cleaned_session.is_empty() {
            return false;
        }
        if self.has_local_execution(cleaned_session) {
            return true;
        }
        if self
            .has_live_session_lock(cleaned_user, cleaned_session)
            .await
        {
            return true;
        }
        let thread_id = format!("thread_{cleaned_session}");
        let now = now_ts();
        match self.list_thread_tasks(&thread_id, None, 16).await {
            Ok(tasks) => tasks.iter().any(|task| task_owes_work(task, now)),
            // An unreadable ledger must not authorize an archive: keeping the
            // refusal is recoverable, stranding a queued task behind a hidden
            // thread is not.
            Err(error) => {
                warn!("archive gate could not read task ledger: {error}");
                true
            }
        }
    }

    /// Bulk twin of [`Self::session_has_live_work`] for a whole catalogue read,
    /// so a page of threads costs two reads instead of two per row. The two
    /// must stay one rule: the sidebar's archive affordance and the façade's
    /// backstop read the same answer.
    pub async fn live_work_sessions(&self, user_id: &str) -> HashSet<String> {
        let this = self.clone();
        let user = user_id.trim().to_string();
        blocking::run_db("runtime.live_work", move || {
            Ok(this.live_work_sessions_now(&user))
        })
        .await
        .unwrap_or_default()
    }

    /// Same verdict as [`Self::live_work_sessions`] without a runtime handle,
    /// for the synchronous native façades that build a catalogue in place.
    /// Performs storage reads on the calling thread — they already do.
    pub fn live_work_sessions_now(&self, user_id: &str) -> HashSet<String> {
        let cleaned_user = user_id.trim();
        let mut live = self
            .active_runtime_sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if cleaned_user.is_empty() {
            return live;
        }
        let now = now_ts();
        match self.user_store.list_session_locks_by_user(cleaned_user) {
            Ok(locks) => {
                for lock in locks {
                    if session_lock_is_live(&lock, now) {
                        live.insert(lock.session_id.trim().to_string());
                    }
                }
            }
            Err(error) => warn!("live work: session locks unreadable: {error}"),
        }
        match self.user_store.list_user_agent_tasks_in_statuses(
            cleaned_user,
            &[TASK_STATUS_PENDING, TASK_STATUS_RETRY, TASK_STATUS_RUNNING],
            512,
        ) {
            Ok(tasks) => {
                for task in tasks {
                    if task_owes_work(&task, now) {
                        live.insert(task.session_id.trim().to_string());
                    }
                }
            }
            Err(error) => warn!("live work: task ledger unreadable: {error}"),
        }
        live
    }

    /// 结算「没有执行器」的 running 任务行。
    ///
    /// 进程在任务执行中被关闭时，任务行停在 `running`，而队列只领取
    /// pending/retry（见 `should_attempt_task`），于是这一行会永久留在台账里：
    /// 队列统计失真，归档门禁也一直把它当成在途工作。这里把同时满足
    /// 「无本地执行、无存活会话锁、不是刚刚领取」的 running 行落为
    /// cancelled。多副本共享 PostgreSQL 时，仍持锁的实例的任务会被跳过。
    pub async fn settle_orphaned_running_tasks(&self, user_id: &str) -> Result<usize> {
        let cleaned_user = user_id.trim();
        if cleaned_user.is_empty() {
            return Ok(0);
        }
        let now = now_ts();
        let store = self.user_store.clone();
        let user = cleaned_user.to_string();
        let tasks = blocking::run_db("runtime.settle_orphan_tasks.list", move || {
            Ok(store.list_user_agent_tasks_in_statuses(&user, &[TASK_STATUS_RUNNING], 256)?)
        })
        .await?;
        let mut settled = 0usize;
        for task in tasks {
            if self.has_local_execution(task.session_id.trim()) {
                continue;
            }
            if now - task.updated_at <= TASK_EXECUTOR_GRACE_S {
                continue;
            }
            if self
                .has_live_session_lock(cleaned_user, task.session_id.trim())
                .await
            {
                continue;
            }
            let finished_at = now_ts();
            self.write_task_status(self.task_status_update(
                &task.task_id,
                TASK_STATUS_CANCELLED,
                task.retry_count,
                task.retry_at,
                task.started_at,
                Some(finished_at),
                Some(ORPHAN_TASK_INTERRUPTED),
                finished_at,
            ))
            .await?;
            settled = settled.saturating_add(1);
        }
        if settled > 0 {
            warn!("settled {settled} orphaned running task rows for one user");
        }
        Ok(settled)
    }

    /// `allow_waiting` lets the caller treat a `waiting` monitor row as idle.
    /// An inquiry answer is that user action: the session holds no execution
    /// lock, so the answer must run instead of waiting behind a queue slot.
    async fn session_available_for_submit(
        &self,
        user_id: &str,
        session_id: &str,
        allow_waiting: bool,
    ) -> bool {
        let cleaned_user = user_id.trim();
        let cleaned_session = session_id.trim();
        if cleaned_user.is_empty() || cleaned_session.is_empty() {
            return false;
        }
        if self
            .active_runtime_sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(cleaned_session)
        {
            return false;
        }
        if let Some(record) = self.monitor.get_record(cleaned_session) {
            let status = record.get("status").and_then(Value::as_str).unwrap_or("");
            // queued/waiting 合法地不持有会话锁，仍按监控记录判忙。
            if status == crate::monitor::MonitorState::STATUS_QUEUED
                || (!allow_waiting && status == crate::monitor::MonitorState::STATUS_WAITING)
            {
                return false;
            }
            // 崩溃残留的 running/cancelling 记录不再单独判忙：执行必持会话锁
            //（orchestrator/execute.rs:224-233，TTL=120s 心跳 5s），锁活性是唯一
            // 仲裁；干净收尾先标 finished 再删锁行，存活执行不会被误判空闲。
            if (status == crate::monitor::MonitorState::STATUS_RUNNING
                || status == crate::monitor::MonitorState::STATUS_CANCELLING)
                && self
                    .has_live_session_lock(cleaned_user, cleaned_session)
                    .await
            {
                return false;
            }
        }
        if self
            .has_live_session_lock(cleaned_user, cleaned_session)
            .await
        {
            return false;
        }
        let thread_id = format!("thread_{cleaned_session}");
        if let Ok(tasks) = self.list_thread_tasks(&thread_id, None, 8).await {
            if tasks.iter().any(|task| {
                task.status == TASK_STATUS_PENDING
                    || task.status == TASK_STATUS_RETRY
                    || task.status == TASK_STATUS_RUNNING
            }) {
                return false;
            }
        }
        true
    }

    async fn is_session_idle(&self, user_id: &str, session_id: &str) -> bool {
        let cleaned_user = user_id.trim();
        let cleaned_session = session_id.trim();
        if cleaned_user.is_empty() || cleaned_session.is_empty() {
            return false;
        }
        let locked = self
            .has_live_session_lock(cleaned_user, cleaned_session)
            .await;
        if let Some(record) = self.monitor.get_record(cleaned_session) {
            let status = record.get("status").and_then(Value::as_str).unwrap_or("");
            // 崩溃残留的 running/cancelling 记录只在锁存活时作数：执行必持会话锁
            //（orchestrator/execute.rs:224-233），无锁即残留，不得永久挡住派发。
            if locked
                && (status == crate::monitor::MonitorState::STATUS_RUNNING
                    || status == crate::monitor::MonitorState::STATUS_CANCELLING)
            {
                return false;
            }
        }
        !locked
    }

    /// Persist the completed queue item and wake display subscribers after
    /// every committed queue edge, including live states with no durable item.
    async fn emit_queue_event(
        &self,
        session_id: &str,
        user_id: &str,
        event_type: &str,
        mut payload: Value,
    ) -> i64 {
        let session_id = session_id.trim();
        let user_id = user_id.trim();
        let event_type = event_type.trim();
        if session_id.is_empty() || user_id.is_empty() || event_type.is_empty() {
            return 0;
        }
        let queue_id = payload
            .get("queue_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if queue_id.is_empty() {
            return 0;
        }
        // Queue rows are committed before this call. Running/pending edges do
        // not append canonical items, but event-driven views still need a wake.
        // A zero cursor is a wake signal, not a replacement durable position.
        self.orchestrator.change_hub.publish(session_id, 0);
        let turn_id = payload
            .get("turn_id")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .map(str::to_owned)
            .or_else(|| {
                self.user_store
                    .get_agent_task(&queue_id)
                    .ok()
                    .flatten()
                    .and_then(|task| {
                        task.request_payload
                            .pointer("/config_overrides/__thread_log_turn_id")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                    })
            });
        let Some(turn_id) = turn_id else {
            return 0;
        };
        let status =
            durable_queue_status(event_type, payload.get("status").and_then(Value::as_str));
        if let Some(map) = payload.as_object_mut() {
            map.insert("event_type".into(), json!(event_type));
            map.insert("turn_id".into(), json!(turn_id));
            map.insert("kind".into(), json!("queue"));
            map.insert("status".into(), json!(status));
            map.insert(
                "item_id".into(),
                json!(format!("{turn_id}:queue-{queue_id}")),
            );
            map.insert("visibility".into(), json!("user"));
        }
        // Monitoring receives the same stable identity payload that the
        // durable queue item and direct websocket consumers receive.  Recording
        // the caller's incomplete payload made queue_start impossible to
        // correlate in the diagnostic path.
        self.monitor.record_event(session_id, event_type, &payload);
        // Completed queue items pass through the canonical commit boundary.
        match self
            .orchestrator
            .committer
            .commit_item(user_id, &payload)
            .await
        {
            Ok(Some(receipt)) => receipt.get("cursor").and_then(Value::as_i64).unwrap_or(0),
            Ok(None) => 0,
            Err(error) => {
                warn!("persist queue item failed: {error}");
                0
            }
        }
    }

    async fn emit_thread_status_event(
        &self,
        session_id: &str,
        user_id: &str,
        status: &str,
        cancel_source: &str,
        queued_tasks_cancelled: usize,
        running_tasks_marked_cancelled: usize,
    ) -> i64 {
        let session_id = session_id.trim();
        if session_id.is_empty() {
            return 0;
        }
        let payload = json!({"session_id":session_id,"thread_id":format!("thread_{session_id}"),
            "status":status,"thread_status":status,"loaded":true,"active_turn_id":Value::Null,
            "cancel_source":cancel_source,"queued_tasks_cancelled":queued_tasks_cancelled,
            "running_tasks_marked_cancelled":running_tasks_marked_cancelled,"user_id":user_id});
        self.monitor
            .record_event(session_id, "thread_status", &payload);
        0
    }

    async fn run_loop(self: Arc<Self>) {
        let mut rx = {
            let mut guard = self.queue_rx.lock().await;
            guard.take()
        };
        let Some(mut rx) = rx.take() else {
            warn!("agent queue loop skipped: receiver already taken");
            return;
        };
        let mut database_failures = 0_u32;
        // Recover tasks immediately at startup, then park an empty local queue
        // until a submission or settlement arrives through queue_tx.
        let mut next_poll = Some(std::time::Duration::ZERO);
        loop {
            let config = self.config_store.get().await;
            let poll_interval = config.agent_queue.poll_interval_ms.max(200);
            let retry_interval = if database_failures == 0 {
                next_poll
            } else {
                Some(database_retry_delay(poll_interval, database_failures))
            };
            tokio::select! {
                message = rx.recv(), if database_failures == 0 => {
                    if message.is_none() { return; }
                    runtime_metrics::record_loop_tick("runtime.thread.queue_loop", "wake");
                },
                _ = async {
                    if let Some(delay) = retry_interval {
                        tokio::time::sleep(delay).await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                } => {
                    runtime_metrics::record_loop_tick("runtime.thread.queue_loop", "poll");
                },
            }
            match self.process_pending_tasks().await {
                Ok(next_due) => {
                    database_failures = 0;
                    next_poll = queue_scan_delay(
                        matches!(
                            config.storage.backend.trim().to_ascii_lowercase().as_str(),
                            "postgres" | "postgresql" | "pg" | "auto"
                        ),
                        next_due,
                        now_ts(),
                        poll_interval,
                    );
                }
                Err(err) => {
                    database_failures = database_failures.saturating_add(1);
                    next_poll = None;
                    warn!(
                        "agent queue database unavailable; retrying in {}ms: {err:#}",
                        database_retry_delay(poll_interval, database_failures).as_millis()
                    );
                }
            }
        }
    }

    /// Returns the next retry deadline, or no deadline for an empty queue.
    /// Due tasks retain the normal short cadence; future retries sleep until
    /// their deadline and local admissions always wake the dispatcher.
    async fn process_pending_tasks(&self) -> Result<Option<f64>> {
        let pending = {
            let store = self.user_store.clone();
            match blocking::run_db("runtime.thread.list_pending_tasks", move || {
                store.list_pending_agent_tasks(50)
            })
            .await
            {
                Ok(items) => items,
                Err(err) => {
                    // Preserve the database driver's source chain so a pool
                    // create failure reports the PostgreSQL reason instead of
                    // only deadpool's generic `db error` wrapper.
                    return Err(err);
                }
            }
        };
        if pending.is_empty() {
            self.resume_suspended_tasks().await;
            let storage = self.user_store.storage_backend().clone();
            return blocking::run_db("runtime.thread.next_retry", move || {
                storage.next_agent_task_retry_at()
            })
            .await;
        }
        let total_pending = self.count_all_pending_tasks().await;
        for task in &pending {
            self.emit_queue_update(task, total_pending).await;
        }
        let config = self.config_store.get().await;
        let ttl_s = config.agent_queue.task_ttl_s as f64;
        let has_default_priority_task = pending.iter().any(|task| {
            task.request_payload
                .get("queue_priority")
                .and_then(Value::as_i64)
                .unwrap_or(0)
                == 0
        });
        drop(config);
        // Granting resume is capacity-driven, not per task: doing it inside the
        // loop cloned the whole configuration once per queued task.
        if has_default_priority_task {
            self.resume_suspended_tasks().await;
        }
        for task in pending {
            // Disabling admission must not strand previously accepted durable tasks.
            if ttl_s > 0.0 {
                let age = now_ts() - task.created_at;
                if age > ttl_s {
                    let _ = self
                        .fail_task(&task, "task expired".to_string(), TASK_STATUS_DEAD)
                        .await;
                    continue;
                }
            }
            let Some(lease) = self.should_attempt_task(&task).await else {
                continue;
            };
            let task_clone = task.clone();
            let runtime = self.clone();
            long_task::spawn("runtime.thread.execute_task", async move {
                let user = task_clone.user_id.clone();
                let session = task_clone.session_id.clone();
                runtime.execute_task(task_clone).await;
                drop(lease);
                runtime
                    .orchestrator
                    .goal_handle()
                    .driver()
                    .notify_goal_changed(&user, &session);
            });
        }
        self.resume_suspended_tasks().await;
        Ok(Some(now_ts()))
    }

    async fn should_attempt_task(&self, task: &AgentTaskRecord) -> Option<SessionLease> {
        if task.status != TASK_STATUS_PENDING && task.status != TASK_STATUS_RETRY {
            return None;
        }
        if !self.is_session_idle(&task.user_id, &task.session_id).await {
            return None;
        }
        let mut running = self.running_threads.lock().await;
        if running.contains(&task.thread_id) {
            return None;
        }
        running.insert(task.thread_id.clone());
        drop(running);
        let turn = task
            .request_payload
            .pointer("/config_overrides/__thread_log_turn_id")
            .and_then(Value::as_str)
            .unwrap_or("");
        if let Some(mut lease) = self.try_acquire_start_lease(&task.session_id, turn).await {
            lease.bind_goal_wake(
                &self.orchestrator.goal_handle(),
                &task.user_id,
                &task.session_id,
            );
            Some(lease)
        } else {
            self.finish_thread(&task.thread_id).await;
            None
        }
    }

    async fn execute_task(&self, task: AgentTaskRecord) {
        match self.agent_message_is_current(&task).await {
            Ok(true) => {}
            Ok(false) => {
                if let Err(error) = self.discard_agent_message(&task).await {
                    warn!("discard stale agent message failed: {error}");
                }
                self.finish_thread(&task.thread_id).await;
                return;
            }
            Err(error) => {
                // A transient validation failure must leave the durable input pending.
                warn!("validate agent message failed: {error}");
                self.finish_thread(&task.thread_id).await;
                return;
            }
        }
        let started_at = now_ts();
        let task_client_message_id = task
            .request_payload
            .get("client_message_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        let storage = self.user_store.storage_backend();
        let id = task.task_id.clone();
        match blocking::run_db("queue.claim", move || {
            storage.claim_agent_task(&id, started_at)
        })
        .await
        {
            Ok(true) => {}
            result => {
                if let Err(err) = result {
                    warn!("queue claim failed: {err}");
                }
                self.finish_thread(&task.thread_id).await;
                return;
            }
        }
        // Claiming an agent task is the queue → execution hand-off.  Persist
        // the corresponding durable turn before publishing queue_start so a
        // snapshot can never observe a running task as a still-parked input.
        let task_turn_id = task
            .request_payload
            .pointer("/config_overrides/__thread_log_turn_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        if let Some(turn_id) = task_turn_id.as_deref() {
            let payload = json!({
                "session_id": task.session_id,
                "turn_id": turn_id,
                "status": "running",
                "queue_task_id": task.task_id,
                "queue_started_at": started_at,
            });
            if let Err(error) = self
                .orchestrator
                .committer
                .update_turn(
                    &task.user_id,
                    &task.session_id,
                    turn_id,
                    "running",
                    "",
                    &payload,
                )
                .await
            {
                warn!("queue hand-off could not mark durable turn running: {error}");
                let _ = self
                    .fail_task(
                        &task,
                        "queue hand-off could not update durable turn".into(),
                        TASK_STATUS_FAILED,
                    )
                    .await;
                self.finish_thread(&task.thread_id).await;
                let _ = self.queue_tx.try_send(());
                return;
            }
        }
        self.emit_queue_event(&task.session_id, &task.user_id, "queue_start", {
            let mut payload = json!({
            "queue_id": task.task_id,
            "thread_id": task.thread_id,
            "session_id": task.session_id,
            "agent_id": task.agent_id,
            "user_id": task.user_id,
            "queue_ahead": 0,
            "queue_total": 0,
            });
            if let (Some(client_message_id), Value::Object(ref mut map)) =
                (task_client_message_id.as_deref(), &mut payload)
            {
                map.insert("client_message_id".to_string(), json!(client_message_id));
            }
            payload
        })
        .await;

        let mut request: WunderRequest = match serde_json::from_value(task.request_payload.clone())
        {
            Ok(value) => value,
            Err(err) => {
                let _ = self
                    .fail_task(
                        &task,
                        format!("payload decode failed: {err}"),
                        TASK_STATUS_FAILED,
                    )
                    .await;
                self.finish_thread(&task.thread_id).await;
                return;
            }
        };
        request.stream = true;
        request.enforce_runtime_queue = true;
        request.session_id = Some(task.session_id.clone());
        let overrides = request.config_overrides.get_or_insert_with(|| json!({}));
        if let Some(map) = overrides.as_object_mut() {
            map.insert("__queue_task_id".into(), json!(task.task_id));
            map.insert(
                "__queue_priority".into(),
                task.request_payload
                    .get("queue_priority")
                    .cloned()
                    .unwrap_or(json!(0)),
            );
        }
        if request.agent_id.is_none() && !task.agent_id.trim().is_empty() {
            request.agent_id = Some(task.agent_id.clone());
        }
        let store = self.user_store.clone();
        let owner_id = task.user_id.clone();
        if let Ok(Some(user)) = blocking::run_db("runtime.thread.load_task_user", move || {
            store.get_user_by_id(&owner_id)
        })
        .await
        {
            request.is_admin = UserStore::is_admin(&user);
        }
        // Queued goal rounds revalidate against the live goal before running;
        // a superseded round is withdrawn and the driver re-reserves fresh.
        if let Some(tag) = goal::read_goal_round_tag(request.config_overrides.as_ref()) {
            let storage = self.user_store.storage_backend().clone();
            let valid = match self
                .orchestrator
                .goal_handle()
                .get_view(&storage, &task.user_id, &task.session_id)
                .await
            {
                Ok(Some(view)) => {
                    view.record.goal_id == tag.goal_id
                        && view.record.revision == tag.revision
                        && view.record.rounds_started >= tag.round
                        && view.record.phase == goal::PHASE_ACTIVE
                        && view.activation == goal::GoalActivation::Armed
                }
                _ => false,
            };
            if !valid {
                let now = now_ts();
                let _ = self
                    .write_task_status(self.task_status_update(
                        &task.task_id,
                        TASK_STATUS_CANCELLED,
                        task.retry_count,
                        now,
                        Some(started_at),
                        Some(now),
                        Some("goal round superseded"),
                        now,
                    ))
                    .await;
                self.finish_thread(&task.thread_id).await;
                self.orchestrator.goal_handle().driver().notify_turn_ended(
                    &task.user_id,
                    &task.session_id,
                    Some(&tag),
                    goal::TurnEndOutcome::Completed,
                );
                let _ = self.queue_tx.try_send(());
                return;
            }
        }

        match self.orchestrator.stream(request).await {
            Ok(stream) => {
                let mut stream = Box::pin(stream);
                let mut failed = None;
                let mut completed = false;
                while let Some(item) = stream.next().await {
                    match item {
                        Ok(event) => {
                            if event.event == "error" {
                                failed = Some(
                                    event
                                        .data
                                        .get("message")
                                        .and_then(Value::as_str)
                                        .unwrap_or("execution failed")
                                        .to_string(),
                                );
                            }
                            if event.event == "final" {
                                completed = true;
                            }
                        }
                        Err(err) => match err {},
                    }
                    // drain
                }
                if self.is_task_cancelled(&task.task_id).await {
                    self.finish_thread(&task.thread_id).await;
                    let _ = self.queue_tx.try_send(());
                    return;
                }
                // Interjection preserves pending tasks and lets this executor
                // settle its own ledger. A cancelled stream is not a failure.
                if self.monitor.is_cancelled(&task.session_id)
                    || self.execution_interrupted(&task.session_id)
                {
                    let _ = self
                        .fail_task(&task, "cancelled".into(), TASK_STATUS_CANCELLED)
                        .await;
                    self.finish_thread(&task.thread_id).await;
                    return;
                }
                if failed.is_some() || !completed {
                    let _ = self
                        .fail_task(
                            &task,
                            failed.unwrap_or_else(|| "execution ended without final output".into()),
                            TASK_STATUS_FAILED,
                        )
                        .await;
                    self.finish_thread(&task.thread_id).await;
                    let _ = self.queue_tx.try_send(());
                    return;
                }
                let finished_at = now_ts();
                let _ = self
                    .write_task_status(self.task_status_update(
                        &task.task_id,
                        TASK_STATUS_SUCCESS,
                        task.retry_count,
                        finished_at,
                        Some(started_at),
                        Some(finished_at),
                        None,
                        finished_at,
                    ))
                    .await;
                self.emit_queue_event(&task.session_id, &task.user_id, "queue_finish", {
                    let mut payload = json!({
                    "queue_id": task.task_id,
                    "thread_id": task.thread_id,
                    "session_id": task.session_id,
                    "agent_id": task.agent_id,
                    "user_id": task.user_id,
                    "queue_ahead": 0,
                    "queue_total": 0,
                    });
                    if let (Some(client_message_id), Value::Object(ref mut map)) =
                        (task_client_message_id.as_deref(), &mut payload)
                    {
                        map.insert("client_message_id".to_string(), json!(client_message_id));
                    }
                    payload
                })
                .await;
            }
            Err(err) => {
                let is_busy = err
                    .downcast_ref::<OrchestratorError>()
                    .map(|inner| inner.code() == "USER_BUSY")
                    .unwrap_or(false);
                if self.execution_interrupted(&task.session_id)
                    || self.monitor.is_cancelled(&task.session_id)
                {
                    let _ = self
                        .fail_task(&task, "cancelled".into(), TASK_STATUS_CANCELLED)
                        .await;
                } else if is_busy {
                    let _ = self.retry_task(&task, err.to_string()).await;
                } else {
                    let _ = self
                        .fail_task(&task, err.to_string(), TASK_STATUS_FAILED)
                        .await;
                }
            }
        }
        self.finish_thread(&task.thread_id).await;
        // A queued execution remained busy until its task row was settled.
        self.orchestrator
            .goal_handle()
            .driver()
            .notify_goal_changed(&task.user_id, &task.session_id);
        let _ = self.queue_tx.try_send(());
    }

    /// Owned form of a queue lifecycle write so it can leave the worker threads.
    fn task_status_update(
        &self,
        task_id: &str,
        status: &str,
        retry_count: i64,
        retry_at: f64,
        started_at: Option<f64>,
        finished_at: Option<f64>,
        last_error: Option<&str>,
        updated_at: f64,
    ) -> TaskStatusUpdate {
        TaskStatusUpdate {
            task_id: task_id.to_string(),
            status: status.to_string(),
            retry_count,
            retry_at,
            started_at,
            finished_at,
            last_error: last_error.map(|value| value.to_string()),
            updated_at,
        }
    }

    async fn write_task_status(&self, update: TaskStatusUpdate) -> Result<()> {
        let store = self.user_store.clone();
        let session = blocking::run_db("runtime.thread.update_agent_task_status", move || {
            store.update_agent_task_status(update.params())?;
            Ok(store
                .get_agent_task(&update.task_id)?
                .map(|task| task.session_id))
        })
        .await?;
        if let Some(session) = session {
            // Cancellation/retry/superseded paths may have no completed queue
            // item. Wake only after the updated task row is visible.
            self.orchestrator.change_hub.publish(&session, 0);
        }
        Ok(())
    }

    async fn retry_task(&self, task: &AgentTaskRecord, message: String) -> Result<()> {
        let config = self.config_store.get().await;
        let max_retries = config.agent_queue.max_retries as i64;
        let next_retry = task.retry_count.saturating_add(1);
        if next_retry > max_retries {
            return self.fail_task(task, message, TASK_STATUS_DEAD).await;
        }
        let delay = 1.5_f64.powi(next_retry as i32).clamp(1.0, 30.0);
        let now = now_ts();
        self.write_task_status(self.task_status_update(
            &task.task_id,
            TASK_STATUS_RETRY,
            next_retry,
            now + delay,
            task.started_at.or(Some(now)),
            None,
            Some(message.as_str()),
            now,
        ))
        .await?;
        self.monitor
            .mark_queued(&task.session_id, Some(&i18n::t("monitor.summary.queued")));
        Ok(())
    }

    async fn fail_task(&self, task: &AgentTaskRecord, message: String, status: &str) -> Result<()> {
        let now = now_ts();
        self.write_task_status(self.task_status_update(
            &task.task_id,
            status,
            task.retry_count,
            now,
            task.started_at.or(Some(now)),
            Some(now),
            Some(message.as_str()),
            now,
        ))
        .await?;
        if let Some(turn_id) = task
            .request_payload
            .pointer("/config_overrides/__thread_log_turn_id")
            .and_then(Value::as_str)
        {
            let terminal = if status == TASK_STATUS_CANCELLED {
                "cancelled"
            } else {
                "failed"
            };
            let payload = json!({"session_id": task.session_id, "turn_id": turn_id, "status": terminal, "error": message});
            let _ = self
                .orchestrator
                .committer
                .update_turn(
                    &task.user_id,
                    &task.session_id,
                    turn_id,
                    terminal,
                    &message,
                    &payload,
                )
                .await;
        }
        if status == TASK_STATUS_CANCELLED {
            self.monitor.mark_cancelled(&task.session_id);
        } else {
            self.monitor.mark_error(&task.session_id, &message);
        }
        self.emit_queue_event(&task.session_id, &task.user_id, "queue_fail", {
            let task_client_message_id = task
                .request_payload
                .get("client_message_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string);
            let mut payload = json!({
            "queue_id": task.task_id,
            "thread_id": task.thread_id,
            "session_id": task.session_id,
            "agent_id": task.agent_id,
            "user_id": task.user_id,
            "status": status,
            "error": message,
            "queue_ahead": 0,
            "queue_total": 0,
            });
            if let (Some(client_message_id), Value::Object(ref mut map)) =
                (task_client_message_id.as_deref(), &mut payload)
            {
                map.insert("client_message_id".to_string(), json!(client_message_id));
            }
            payload
        })
        .await;
        Ok(())
    }

    async fn is_task_cancelled(&self, task_id: &str) -> bool {
        let cleaned = task_id.trim();
        if cleaned.is_empty() {
            return false;
        }
        self.get_agent_task(cleaned)
            .await
            .ok()
            .flatten()
            .map(|record| {
                record
                    .status
                    .trim()
                    .eq_ignore_ascii_case(TASK_STATUS_CANCELLED)
            })
            .unwrap_or(false)
    }

    async fn finish_thread(&self, thread_id: &str) {
        let mut running = self.running_threads.lock().await;
        running.remove(thread_id);
    }
}

impl goal::GoalDriverHost for ThreadRuntime {
    fn host_session_available(&self, user_id: &str, session_id: &str) -> BoxFuture<'_, bool> {
        let user_id = user_id.trim().to_string();
        let session_id = session_id.trim().to_string();
        Box::pin(async move {
            self.is_session_available_for_submit(&user_id, &session_id)
                .await
        })
    }

    fn host_submit_goal_round(
        &self,
        user_id: &str,
        session_id: &str,
        tag: goal::GoalRoundTag,
    ) -> BoxFuture<'_, Result<()>> {
        let user_id = user_id.trim().to_string();
        let session_id = session_id.trim().to_string();
        Box::pin(async move { self.submit_goal_round(&user_id, &session_id, tag).await })
    }

    fn host_load_goal_view(
        &self,
        user_id: &str,
        session_id: &str,
    ) -> BoxFuture<'_, Result<Option<goal::GoalView>>> {
        let storage = self.user_store.storage_backend().clone();
        let goal = self.orchestrator.goal_handle();
        let user_id = user_id.trim().to_string();
        let session_id = session_id.trim().to_string();
        Box::pin(async move { goal.get_view(&storage, &user_id, &session_id).await })
    }

    fn host_pause_goal(
        &self,
        user_id: &str,
        session_id: &str,
        reference: goal::GoalRef,
    ) -> BoxFuture<'_, Result<()>> {
        let storage = self.user_store.storage_backend().clone();
        let goal = self.orchestrator.goal_handle();
        let user_id = user_id.trim().to_string();
        let session_id = session_id.trim().to_string();
        Box::pin(async move {
            goal.pause(storage, &user_id, &session_id, &reference)
                .await
                .map(|_| ())
        })
    }

    fn host_block_goal(
        &self,
        user_id: &str,
        session_id: &str,
        reference: goal::GoalRef,
        reason: goal::GoalBlockReason,
    ) -> BoxFuture<'_, Result<()>> {
        let storage = self.user_store.storage_backend().clone();
        let goal = self.orchestrator.goal_handle();
        let user_id = user_id.trim().to_string();
        let session_id = session_id.trim().to_string();
        Box::pin(async move {
            goal.block(storage, &user_id, &session_id, &reference, reason)
                .await
                .map(|_| ())
        })
    }
}

fn normalize_agent_id(value: Option<&str>) -> String {
    value.unwrap_or("").trim().to_string()
}

fn normalize_client_message_id(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| value.chars().take(128).collect::<String>())
}

fn now_ts() -> f64 {
    Utc::now().timestamp_millis() as f64 / 1000.0
}

/// The durable status a queue event leaves on its queue item.
///
/// The event name alone cannot express every outcome: cancelling a thread
/// reports `queue_fail` - the family the realtime consumers treat as terminal -
/// while the item itself has to read `cancelled`, not `failed`. Deriving the
/// status purely from the event name used to overwrite the caller's own value,
/// so every cancellation landed in the durable log, and in the 云端版/桌面版/互通
/// projections built from it, as a failure.
fn durable_queue_status(event_type: &str, declared: Option<&str>) -> &'static str {
    // `cancelled` and `failed` are different outcomes and both must survive.
    match declared.map(str::trim) {
        Some("queued") => "queued",
        Some("running") => "running",
        Some("completed") => "completed",
        Some("cancelled") => "cancelled",
        Some("failed") => "failed",
        _ => match event_type {
            "queue_enter" | "queue_update" => "queued",
            "queue_start" => "running",
            "queue_finish" => "completed",
            "queue_cancel" => "cancelled",
            "queue_fail" => "failed",
            _ => "completed",
        },
    }
}

fn try_acquire_start_lease_with_limit(
    session_id: &str,
    max_active: usize,
    pending_sessions: &Arc<StdMutex<HashSet<String>>>,
    active_runtime_sessions: &Arc<StdMutex<HashSet<String>>>,
) -> Option<SessionLease> {
    let cleaned = session_id.trim();
    if cleaned.is_empty() {
        return None;
    }
    let max_active = max_active.max(1);
    let mut pending_guard = pending_sessions.lock().ok()?;
    let mut active_guard = active_runtime_sessions.lock().ok()?;
    if pending_guard.contains(cleaned)
        || active_guard.contains(cleaned)
        || active_guard.len() >= max_active
    {
        return None;
    }
    pending_guard.insert(cleaned.to_string());
    active_guard.insert(cleaned.to_string());
    Some(SessionLease::new(
        cleaned.to_string(),
        pending_sessions.clone(),
        active_runtime_sessions.clone(),
    ))
}

#[derive(Debug, Clone, Copy, Default)]
struct QueueStats {
    queue_ahead: usize,
    queue_total: usize,
    active_ahead: usize,
    wait_ahead: usize,
}

#[derive(Debug, Clone)]
struct TaskStatusUpdate {
    task_id: String,
    status: String,
    retry_count: i64,
    retry_at: f64,
    started_at: Option<f64>,
    finished_at: Option<f64>,
    last_error: Option<String>,
    updated_at: f64,
}

impl TaskStatusUpdate {
    fn params(&self) -> UpdateAgentTaskStatusParams<'_> {
        UpdateAgentTaskStatusParams {
            task_id: &self.task_id,
            status: &self.status,
            retry_count: self.retry_count,
            retry_at: self.retry_at,
            started_at: self.started_at,
            finished_at: self.finished_at,
            last_error: self.last_error.as_deref(),
            updated_at: self.updated_at,
        }
    }
}

fn create_task_session_id_with(store: &UserStore, user_id: &str, agent_id: &str) -> Result<String> {
    let cleaned_user = user_id.trim();
    if cleaned_user.is_empty() {
        return Err(anyhow!(i18n::t("error.user_id_required")));
    }
    let now = now_ts();
    let session_id = format!("sess_{}", Uuid::new_v4().simple());
    let record = ChatSessionRecord {
        session_id: session_id.clone(),
        user_id: cleaned_user.to_string(),
        title: DEFAULT_SESSION_TITLE.to_string(),
        status: "active".to_string(),
        created_at: now,
        updated_at: now,
        last_message_at: now,
        agent_id: if agent_id.trim().is_empty() {
            None
        } else {
            Some(agent_id.trim().to_string())
        },
        workspace_id: None,
        tool_overrides: Vec::new(),
        parent_session_id: None,
        parent_message_id: None,
        spawn_label: None,
        spawned_by: None,
    };
    store.upsert_chat_session(&record)?;
    Ok(session_id)
}

fn ensure_session_record_with(
    store: &UserStore,
    user_id: &str,
    session_id: &str,
    agent_id: &str,
) -> Result<ChatSessionRecord> {
    let cleaned_user = user_id.trim();
    let cleaned_session = session_id.trim();
    if cleaned_user.is_empty() || cleaned_session.is_empty() {
        return Err(anyhow!(i18n::t("error.content_required")));
    }
    let existing = store.get_chat_session(cleaned_user, cleaned_session)?;
    if let Some(record) = existing {
        if record.agent_id.as_deref().unwrap_or("").trim() != agent_id.trim()
            || record.status == "archived"
        {
            return Err(anyhow!(i18n::t("error.permission_denied")));
        }
        return Ok(record);
    }
    let now = now_ts();
    let record = ChatSessionRecord {
        session_id: cleaned_session.to_string(),
        user_id: cleaned_user.to_string(),
        title: DEFAULT_SESSION_TITLE.to_string(),
        status: "active".to_string(),
        created_at: now,
        updated_at: now,
        last_message_at: now,
        agent_id: if agent_id.trim().is_empty() {
            None
        } else {
            Some(agent_id.trim().to_string())
        },
        workspace_id: None,
        tool_overrides: Vec::new(),
        parent_session_id: None,
        parent_message_id: None,
        spawn_label: None,
        spawned_by: None,
    };
    store.upsert_chat_session(&record)?;
    Ok(record)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A detached execution (for example after the browser closes the send
    /// stream) drops its in-process lease but keeps the session lock. The next
    /// question is still behind that execution: it owns the composer input
    /// queue, and the monitor must keep reporting the thread as running.
    #[tokio::test]
    async fn detached_execution_keeps_parked_input_in_the_composer_queue() {
        use crate::state::{AppState, AppStateInitOptions};
        use crate::storage::StorageBackend;
        let root = tempfile::tempdir().unwrap();
        let mut config = crate::config::Config::default();
        config.storage.backend = "sqlite".into();
        config.storage.data_root = root.path().join("data").to_string_lossy().into_owned();
        config.workspace.root = root.path().join("workspace").to_string_lossy().into_owned();
        let store = ConfigStore::new(root.path().join("config.yaml"));
        store
            .update(|current| *current = config.clone())
            .await
            .unwrap();
        let state = AppState::new_with_options(
            store,
            config,
            AppStateInitOptions::cli_default().with_start_thread_runtime(false),
        )
        .unwrap();
        let user = state
            .user_store
            .create_user(
                "fixture-user",
                None,
                "fixture-password",
                None,
                None,
                vec!["user".into()],
                "active",
                false,
            )
            .unwrap();
        let session = "fixture-thread";
        state
            .monitor
            .register(session, &user.user_id, "", "running question", false);
        let _lock = state
            .storage
            .try_acquire_session_lock(session, &user.user_id, "agent-a", 120.0, 8)
            .expect("acquire detached execution lock");
        let request = WunderRequest {
            user_id: user.user_id.clone(),
            question: "next question".into(),
            client_message_id: None,
            tool_names: Vec::new(),
            skip_tool_calls: false,
            stream: true,
            session_id: Some(session.into()),
            agent_id: None,
            workspace_container_id: None,
            workspace_id: None,
            model_name: None,
            language: None,
            config_overrides: None,
            agent_prompt: None,
            preview_skill: false,
            attachments: None,
            allow_queue: true,
            is_admin: false,
            enforce_runtime_queue: false,
            approval_tx: None,
        };
        let outcome = state
            .kernel
            .thread_runtime
            .submit_user_request(request)
            .await
            .unwrap();
        let ThreadSubmitOutcome::Queued(info) = outcome else {
            panic!("a locked session must park the next question");
        };
        assert_eq!(info.wait_reason, "input");
        let record = state.monitor.get_record(session).expect("monitor record");
        assert_eq!(record["status"], json!("running"));
    }

    #[tokio::test]
    async fn pending_input_on_one_thread_does_not_force_a_new_thread_to_queue() {
        use crate::state::{AppState, AppStateInitOptions};
        let root = tempfile::tempdir().unwrap();
        let mut config = crate::config::Config::default();
        config.storage.backend = "sqlite".into();
        config.storage.data_root = root.path().join("data").to_string_lossy().into_owned();
        config.workspace.root = root.path().join("workspace").to_string_lossy().into_owned();
        let store = ConfigStore::new(root.path().join("config.yaml"));
        store
            .update(|current| *current = config.clone())
            .await
            .unwrap();
        let state = AppState::new_with_options(
            store,
            config,
            AppStateInitOptions::cli_default().with_start_thread_runtime(false),
        )
        .unwrap();
        let user = state
            .user_store
            .create_user(
                "fixture-user",
                None,
                "fixture-password",
                None,
                None,
                vec!["user".into()],
                "active",
                false,
            )
            .unwrap();
        state
            .storage
            .insert_agent_task(&AgentTaskRecord {
                task_id: "task-old-thread".into(),
                thread_id: "thread_old-thread".into(),
                user_id: user.user_id.clone(),
                agent_id: String::new(),
                session_id: "old-thread".into(),
                status: TASK_STATUS_PENDING.into(),
                request_payload: json!({}),
                request_id: None,
                retry_count: 0,
                retry_at: now_ts(),
                created_at: now_ts(),
                updated_at: now_ts(),
                started_at: None,
                finished_at: None,
                last_error: None,
            })
            .unwrap();

        let outcome = state
            .kernel
            .thread_runtime
            .submit_user_request(WunderRequest {
                user_id: user.user_id,
                question: "independent question".into(),
                client_message_id: None,
                tool_names: Vec::new(),
                skip_tool_calls: false,
                stream: true,
                session_id: Some("new-thread".into()),
                agent_id: None,
                workspace_container_id: None,
                workspace_id: None,
                model_name: None,
                language: None,
                config_overrides: None,
                agent_prompt: None,
                preview_skill: false,
                attachments: None,
                allow_queue: true,
                is_admin: false,
                enforce_runtime_queue: false,
                approval_tx: None,
            })
            .await
            .unwrap();
        assert!(
            matches!(outcome, ThreadSubmitOutcome::Run(_, _)),
            "an unrelated pending task must not block a fresh thread"
        );
    }

    /// A first turn admitted into a full server used to disappear from the
    /// admin monitor: enqueue only marked an existing record, and a brand-new
    /// thread had none. The capacity wait must register the thread and expose
    /// the user-facing rank (occupied slots included), not just queue_ahead.
    #[tokio::test]
    async fn capacity_queue_registers_new_session_and_reports_wait_rank() {
        use crate::state::{AppState, AppStateInitOptions};
        let root = tempfile::tempdir().unwrap();
        let mut config = crate::config::Config::default();
        config.storage.backend = "sqlite".into();
        config.storage.data_root = root.path().join("data").to_string_lossy().into_owned();
        config.workspace.root = root.path().join("workspace").to_string_lossy().into_owned();
        config.server.max_active_sessions = 1;
        let store = ConfigStore::new(root.path().join("config.yaml"));
        store
            .update(|current| *current = config.clone())
            .await
            .unwrap();
        let state = AppState::new_with_options(
            store,
            config,
            AppStateInitOptions::cli_default().with_start_thread_runtime(false),
        )
        .unwrap();
        let user = state
            .user_store
            .create_user(
                "fixture-user",
                None,
                "fixture-password",
                None,
                None,
                vec!["user".into()],
                "active",
                false,
            )
            .unwrap();
        let runtime = &state.kernel.thread_runtime;
        let occupied = runtime
            .try_acquire_start_lease("fixture-busy", "fixture-busy-turn")
            .await
            .expect("occupy the only execution slot");
        let request = WunderRequest {
            user_id: user.user_id.clone(),
            question: "queued first turn".into(),
            client_message_id: None,
            tool_names: Vec::new(),
            skip_tool_calls: false,
            stream: true,
            session_id: Some("fixture-queued-new".into()),
            agent_id: None,
            workspace_container_id: None,
            workspace_id: None,
            model_name: None,
            language: None,
            config_overrides: None,
            agent_prompt: None,
            preview_skill: false,
            attachments: None,
            allow_queue: true,
            is_admin: false,
            enforce_runtime_queue: false,
            approval_tx: None,
        };
        let outcome = runtime.submit_user_request(request).await.unwrap();
        let ThreadSubmitOutcome::Queued(info) = outcome else {
            panic!("a full server must park the first turn");
        };
        assert_eq!(info.wait_reason, "capacity");
        assert_eq!(info.queue_ahead, 0);
        assert_eq!(info.active_ahead, 1);
        assert_eq!(info.wait_ahead, 1);
        let record = state
            .monitor
            .get_record("fixture-queued-new")
            .expect("capacity wait must be visible to the admin monitor");
        assert_eq!(record["status"], json!("queued"));
        assert_eq!(record["queue_ahead"], json!(0));
        assert_eq!(record["wait_ahead"], json!(1));
        drop(occupied);
    }

    /// 位次是线程视图契约的一部分：容量已满时，同一用户的多个线程各自排队，
    /// 视图必须序列化出「前方还有几个」；前面那一轮出队后位次要前移，开跑后
    /// 排队控制必须消失。视图曾把控制记录反序列化成强类型 QueuedInput，只留
    /// queue_id / reason / priority，位次在投影处被吞掉：刷新线程或第二台设备
    /// 永远只能看到「排队中」，而且只改位次的实时帧比较也被判定为没变化。
    #[tokio::test]
    async fn capacity_queue_serializes_rank_and_advances_in_the_thread_view() {
        use crate::state::{AppState, AppStateInitOptions};
        use crate::storage::StorageBackend;
        let root = tempfile::tempdir().unwrap();
        let mut config = crate::config::Config::default();
        config.storage.backend = "sqlite".into();
        config.storage.data_root = root.path().join("data").to_string_lossy().into_owned();
        config.workspace.root = root.path().join("workspace").to_string_lossy().into_owned();
        config.server.max_active_sessions = 1;
        let store = ConfigStore::new(root.path().join("config.yaml"));
        store
            .update(|current| *current = config.clone())
            .await
            .unwrap();
        let state = AppState::new_with_options(
            store,
            config,
            AppStateInitOptions::cli_default().with_start_thread_runtime(false),
        )
        .unwrap();
        let user = state
            .user_store
            .create_user(
                "fixture-user",
                None,
                "fixture-password",
                None,
                None,
                vec!["user".into()],
                "active",
                false,
            )
            .unwrap();
        let runtime = &state.kernel.thread_runtime;
        let occupied = runtime
            .try_acquire_start_lease("fixture-busy", "fixture-busy-turn")
            .await
            .expect("occupy the only execution slot");
        let submit = |session: &'static str, question: &'static str| WunderRequest {
            user_id: user.user_id.clone(),
            question: question.into(),
            client_message_id: None,
            tool_names: Vec::new(),
            skip_tool_calls: false,
            stream: true,
            session_id: Some(session.into()),
            agent_id: None,
            workspace_container_id: None,
            workspace_id: None,
            model_name: None,
            language: None,
            config_overrides: None,
            agent_prompt: None,
            preview_skill: false,
            attachments: None,
            allow_queue: true,
            is_admin: false,
            enforce_runtime_queue: false,
            approval_tx: None,
        };
        let first = match runtime
            .submit_user_request(submit("fixture-rank-first", "first question"))
            .await
            .unwrap()
        {
            ThreadSubmitOutcome::Queued(info) => info,
            _ => panic!("a full server must park the first turn"),
        };
        let second = match runtime
            .submit_user_request(submit("fixture-rank-second", "second question"))
            .await
            .unwrap()
        {
            ThreadSubmitOutcome::Queued(info) => info,
            _ => panic!("a full server must park the second turn"),
        };
        assert_eq!(first.wait_reason, "capacity");
        assert_eq!(first.queue_ahead, 0);
        assert_eq!(first.active_ahead, 1);
        assert_eq!(first.wait_ahead, 1);
        // Entry admits the first turn alone: its own snapshot is a queue of one.
        assert_eq!(first.queue_total, 1);
        assert_eq!(second.wait_reason, "capacity");
        assert_eq!(second.queue_ahead, 1);
        assert_eq!(second.wait_ahead, 2);
        assert_eq!(second.queue_total, 2);
        let page = |session: &str| {
            serde_json::to_value(
                state
                    .storage
                    .thread_view_page(&user.user_id, session, "chat", None, 12)
                    .expect("thread view page"),
            )
            .expect("serialized page")
        };
        let queued_row = |page: &Value| {
            page["chat"]
                .as_array()
                .and_then(|rows| rows.iter().find(|row| row["status"] == "queued"))
                .unwrap_or_else(|| panic!("queued chat row: {page}"))
                .clone()
        };
        // Entry park is already durable: no queue-loop tick has run yet, so the
        // rank must come from the control written at admission.
        let first_row = queued_row(&page("fixture-rank-first"));
        assert_eq!(first_row["queued_input"]["reason"], json!("capacity"));
        assert_eq!(first_row["queued_input"]["queue_ahead"], json!(0));
        assert_eq!(first_row["queued_input"]["active_ahead"], json!(1));
        assert_eq!(first_row["queued_input"]["wait_ahead"], json!(1));
        // The control is the admission-time snapshot, written before the second
        // thread existed; the queue loop republishes as the queue moves.
        assert_eq!(first_row["queued_input"]["queue_total"], json!(1));
        assert!(!first_row["root_turn_id"]
            .as_str()
            .unwrap_or_default()
            .is_empty());
        let second_row = queued_row(&page("fixture-rank-second"));
        assert_eq!(second_row["queued_input"]["queue_ahead"], json!(1));
        assert_eq!(second_row["queued_input"]["wait_ahead"], json!(2));
        assert_eq!(second_row["queued_input"]["queue_total"], json!(2));
        // 前一轮被派发后，后面那一轮的位次必须前移，而不是停在旧人数上。
        let mut first_tasks = state
            .storage
            .list_agent_tasks_by_thread("thread_fixture-rank-first", Some("pending"), 8)
            .unwrap();
        let first_task = first_tasks.remove(0);
        assert!(state
            .storage
            .claim_agent_task(&first_task.task_id, now_ts())
            .unwrap());
        let mut second_tasks = state
            .storage
            .list_agent_tasks_by_thread("thread_fixture-rank-second", Some("pending"), 8)
            .unwrap();
        let second_task = second_tasks.remove(0);
        runtime.emit_queue_update(&second_task, 1).await;
        let advanced = queued_row(&page("fixture-rank-second"));
        assert_eq!(advanced["queued_input"]["queue_ahead"], json!(0));
        assert_eq!(advanced["queued_input"]["wait_ahead"], json!(1));
        assert_eq!(advanced["queued_input"]["queue_total"], json!(1));
        // 开跑即离队：排队控制必须从视图里消失，不能继续挂着旧位次。
        let first_turn = state
            .storage
            .find_thread_turn_id(&user.user_id, "fixture-rank-first", 1)
            .unwrap()
            .expect("first root turn");
        runtime
            .orchestrator
            .committer
            .update_turn(
                &user.user_id,
                "fixture-rank-first",
                &first_turn,
                "running",
                "",
                &json!({"session_id":"fixture-rank-first","turn_id":first_turn,"status":"running"}),
            )
            .await
            .unwrap();
        let started = page("fixture-rank-first");
        let started_row = started["chat"]
            .as_array()
            .and_then(|rows| {
                rows.iter()
                    .find(|row| row["root_turn_id"] == json!(first_turn))
            })
            .expect("started chat row");
        assert_eq!(started_row["status"], json!("running"));
        assert!(
            started_row["queued_input"].is_null(),
            "a started turn is no longer queued: {started_row}"
        );
        drop(occupied);
    }

    /// A thread parked on a question panel is not a capacity wait. Input sent
    /// while the panel is open must stay in the thread's own input queue and
    /// must not flip the admin monitor to "queued".
    #[tokio::test]
    async fn question_panel_input_never_owns_the_admin_queue_state() {
        use crate::state::{AppState, AppStateInitOptions};
        let root = tempfile::tempdir().unwrap();
        let mut config = crate::config::Config::default();
        config.storage.backend = "sqlite".into();
        config.storage.data_root = root.path().join("data").to_string_lossy().into_owned();
        config.workspace.root = root.path().join("workspace").to_string_lossy().into_owned();
        let store = ConfigStore::new(root.path().join("config.yaml"));
        store
            .update(|current| *current = config.clone())
            .await
            .unwrap();
        let state = AppState::new_with_options(
            store,
            config,
            AppStateInitOptions::cli_default().with_start_thread_runtime(false),
        )
        .unwrap();
        let user = state
            .user_store
            .create_user(
                "fixture-user",
                None,
                "fixture-password",
                None,
                None,
                vec!["user".into()],
                "active",
                false,
            )
            .unwrap();
        let session = "fixture-panel-thread";
        state
            .monitor
            .register(session, &user.user_id, "", "panel question", false);
        state.monitor.mark_question_panel(session);
        let request = WunderRequest {
            user_id: user.user_id.clone(),
            question: "answer while panel is open".into(),
            client_message_id: None,
            tool_names: Vec::new(),
            skip_tool_calls: false,
            stream: true,
            session_id: Some(session.into()),
            agent_id: None,
            workspace_container_id: None,
            workspace_id: None,
            model_name: None,
            language: None,
            config_overrides: None,
            agent_prompt: None,
            preview_skill: false,
            attachments: None,
            allow_queue: true,
            is_admin: false,
            enforce_runtime_queue: false,
            approval_tx: None,
        };
        let outcome = state
            .kernel
            .thread_runtime
            .submit_user_request(request)
            .await
            .unwrap();
        let ThreadSubmitOutcome::Queued(info) = outcome else {
            panic!("a waiting panel must park further input until the panel is answered");
        };
        assert_eq!(info.wait_reason, "input");
        let record = state.monitor.get_record(session).expect("monitor record");
        assert_eq!(record["status"], json!("waiting"));
        assert_eq!(record["stage"], json!("question_panel"));
    }

    /// Regression for desktop goal stalling: the goal is created while a
    /// human turn owns the session fence (the model calls the `goal` tool
    /// mid-turn). The driver's wake is rejected by the busy fence, so the
    /// released direct-run lease must re-evaluate it without another notify.
    #[tokio::test]
    async fn goal_change_during_a_direct_run_drives_after_the_fence_release() {
        use crate::state::{AppState, AppStateInitOptions};
        let root = tempfile::tempdir().unwrap();
        let mut config = crate::config::Config::default();
        config.storage.backend = "sqlite".into();
        config.storage.data_root = root.path().join("data").to_string_lossy().into_owned();
        config.workspace.root = root.path().join("workspace").to_string_lossy().into_owned();
        let store = ConfigStore::new(root.path().join("config.yaml"));
        store
            .update(|current| *current = config.clone())
            .await
            .unwrap();
        let state = AppState::new_with_options(
            store,
            config,
            AppStateInitOptions::cli_default().with_start_thread_runtime(false),
        )
        .unwrap();
        let user = state
            .user_store
            .create_user(
                "fixture-user",
                None,
                "fixture-password",
                None,
                None,
                vec!["user".into()],
                "active",
                false,
            )
            .unwrap();
        let session = "fixture-thread";
        let request = WunderRequest {
            user_id: user.user_id.clone(),
            question: "Fixture prompt".into(),
            client_message_id: None,
            tool_names: Vec::new(),
            skip_tool_calls: false,
            stream: true,
            session_id: Some(session.into()),
            agent_id: None,
            workspace_container_id: None,
            workspace_id: None,
            model_name: None,
            language: None,
            config_overrides: None,
            agent_prompt: None,
            preview_skill: false,
            attachments: None,
            allow_queue: true,
            is_admin: false,
            enforce_runtime_queue: false,
            approval_tx: None,
        };
        let ThreadSubmitOutcome::Run(_, Some(fence)) = state
            .kernel
            .thread_runtime
            .submit_user_request(request)
            .await
            .unwrap()
        else {
            panic!("fixture precondition: an idle session grants a direct-run fence");
        };
        let storage = state.user_store.storage_backend().clone();
        state
            .kernel
            .orchestrator
            .goal_handle()
            .create(storage, &user.user_id, session, "Fixture objective", None)
            .await
            .unwrap();
        // Let the driver evaluate the goal while the human turn still holds
        // the fence; the round must be deferred, not started.
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        let goal = state
            .storage
            .get_session_goal(&user.user_id, session)
            .unwrap()
            .unwrap();
        assert_eq!(
            goal.rounds_started, 0,
            "a busy session must not start a goal round"
        );
        // Ending the human turn releases the fence. The deferred goal round
        // must start with no further goal or turn notification.
        drop(fence);
        let started = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let goal = state
                    .storage
                    .get_session_goal(&user.user_id, session)
                    .unwrap()
                    .unwrap();
                if goal.rounds_started >= 1 {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await;
        assert!(
            started.is_ok(),
            "releasing the direct-run fence must re-drive the deferred goal round"
        );
    }

    #[tokio::test]
    async fn request_preparation_backpressure_releases_on_cancellation() {
        use crate::state::{AppState, AppStateInitOptions};
        let root = tempfile::tempdir().unwrap();
        let mut config = crate::config::Config::default();
        config.storage.backend = "sqlite".into();
        config.storage.data_root = root.path().join("data").to_string_lossy().into_owned();
        config.workspace.root = root.path().join("workspace").to_string_lossy().into_owned();
        let config_store = ConfigStore::new(root.path().join("config.yaml"));
        config_store
            .update(|current| *current = config.clone())
            .await
            .unwrap();
        let state = AppState::new_with_options(
            config_store,
            config,
            AppStateInitOptions::cli_default().with_start_thread_runtime(false),
        )
        .unwrap();
        let runtime = state.kernel.thread_runtime.clone();
        let mut permits = Vec::new();
        for _ in 0..8 {
            permits.push(runtime.request_preparation_slot().await.unwrap());
        }
        assert!(tokio::time::timeout(
            std::time::Duration::from_millis(20),
            runtime.request_preparation_slot()
        )
        .await
        .is_err());
        drop(permits.pop());
        let recovered = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            runtime.request_preparation_slot(),
        )
        .await
        .unwrap()
        .unwrap();
        drop(recovered);
        drop(permits);
        assert_eq!(runtime.admission_slots.available_permits(), 8);
    }

    #[tokio::test]
    async fn question_panel_stop_without_live_monitor_settles_and_wakes_view() {
        use crate::state::{AppState, AppStateInitOptions};
        let root = tempfile::tempdir().unwrap();
        let mut config = crate::config::Config::default();
        config.storage.backend = "sqlite".into();
        config.storage.data_root = root.path().join("data").to_string_lossy().into_owned();
        config.workspace.root = root.path().join("workspace").to_string_lossy().into_owned();
        let store = ConfigStore::new(root.path().join("config.yaml"));
        store
            .update(|current| *current = config.clone())
            .await
            .unwrap();
        let state = AppState::new_with_options(
            store,
            config,
            AppStateInitOptions::cli_default().with_start_thread_runtime(false),
        )
        .unwrap();
        let accepted = state
            .storage
            .accept_thread_turn(
                "fixture-user",
                "fixture-thread",
                &json!({"content":"Fixture input"}),
            )
            .unwrap();
        state
            .kernel
            .orchestrator
            .committer
            .freeze_session(
                "fixture-user",
                "fixture-thread",
                "frozen fixture instructions",
                "fixture-workspace",
            )
            .await
            .unwrap();
        let turn = accepted["turn_id"].as_str().unwrap();
        state.storage.append_thread_item("fixture-user", &json!({"session_id":"fixture-thread","turn_id":turn,
            "item_id":format!("{turn}:text-1"),"kind":"assistant_message","status":"completed","content":"Fixture waiting",
            "meta":{"type":"question_panel","panel":{"status":"pending","questions":[{"question":"Fixture choice?","options":[{"label":"Fixture option"}]}]}}})).unwrap();
        state
            .storage
            .update_thread_turn(
                "fixture-user",
                "fixture-thread",
                turn,
                "waiting_input",
                "",
                &json!({}),
            )
            .unwrap();
        let mut wake = state
            .kernel
            .orchestrator
            .change_hub
            .subscribe("fixture-thread");
        let settled = state
            .kernel
            .thread_runtime
            .cancel_session_activity("fixture-user", "fixture-thread", "user_stop")
            .await
            .unwrap();
        assert_eq!(settled.turns_cancelled, 1);
        assert!(wake.has_changed().unwrap());
        wake.borrow_and_update();
        let page = state
            .storage
            .thread_view_page("fixture-user", "fixture-thread", "chat", None, 12)
            .unwrap();
        assert_eq!(page.runtime_status, "cancelled");
        assert_eq!(
            page.chat[0]
                .assistant
                .question_panel
                .as_ref()
                .unwrap()
                .status,
            "dismissed"
        );
        assert_eq!(page.chat[0].assistant.content, "Fixture waiting");
        assert_eq!(
            state
                .kernel
                .thread_runtime
                .cancel_session_activity("fixture-user", "fixture-thread", "user_stop")
                .await
                .unwrap()
                .turns_cancelled,
            0
        );
        assert!(!wake.has_changed().unwrap());
    }

    /// 停止不替执行器写终态：本进程仍在跑这一轮时，只有排队轮次落定，
    /// 运行中的轮次与任务行留给执行器。否则线程会在工具仍在返回结果时对外
    /// 显示「已停止」，输入框据此判定空闲，把新消息提交给引擎再被挂进队列。
    #[tokio::test]
    async fn stop_leaves_the_running_turn_to_its_executor() {
        use crate::state::{AppState, AppStateInitOptions};
        let root = tempfile::tempdir().unwrap();
        let mut config = crate::config::Config::default();
        config.storage.backend = "sqlite".into();
        config.storage.data_root = root.path().join("data").to_string_lossy().into_owned();
        config.workspace.root = root.path().join("workspace").to_string_lossy().into_owned();
        let store = ConfigStore::new(root.path().join("config.yaml"));
        store
            .update(|current| *current = config.clone())
            .await
            .unwrap();
        let state = AppState::new_with_options(
            store,
            config,
            AppStateInitOptions::cli_default().with_start_thread_runtime(false),
        )
        .unwrap();
        let user = "fixture-user";
        let session = "fixture-thread";
        let accepted = state
            .storage
            .accept_thread_turn(user, session, &json!({"content":"fixture input"}))
            .unwrap();
        let turn = accepted["turn_id"].as_str().unwrap().to_string();
        state
            .storage
            .update_thread_turn(user, session, &turn, "running", "", &json!({}))
            .unwrap();
        // The queue still holds a turn behind this one: a stop clears those.
        state
            .storage
            .insert_agent_task(&AgentTaskRecord {
                task_id: "fixture-parked".to_string(),
                thread_id: format!("thread_{session}"),
                user_id: user.to_string(),
                agent_id: "fixture".to_string(),
                session_id: session.to_string(),
                status: TASK_STATUS_PENDING.to_string(),
                request_payload: json!({
                    "user_id": user, "session_id": session, "question": "parked",
                    "config_overrides": { "__thread_log_turn_id": "fixture-parked-turn" },
                }),
                request_id: None,
                retry_count: 0,
                retry_at: 0.0,
                created_at: 0.0,
                updated_at: 0.0,
                started_at: None,
                finished_at: None,
                last_error: None,
            })
            .unwrap();
        // The run this process is executing: its ledger row stays `running`
        // until the executor itself settles it.
        let running = AgentTaskRecord {
            task_id: "fixture-running".to_string(),
            thread_id: format!("thread_{session}"),
            user_id: user.to_string(),
            agent_id: "fixture".to_string(),
            session_id: session.to_string(),
            status: TASK_STATUS_RUNNING.to_string(),
            request_payload: json!({
                "user_id": user, "session_id": session, "question": "fixture input",
                "config_overrides": { "__thread_log_turn_id": turn },
            }),
            request_id: None,
            retry_count: 0,
            retry_at: 0.0,
            created_at: 0.0,
            updated_at: 0.0,
            started_at: Some(0.0),
            finished_at: None,
            last_error: None,
        };
        state.storage.insert_agent_task(&running).unwrap();
        state
            .monitor
            .register(session, user, "fixture", "fixture running", false);
        let runtime = &state.kernel.thread_runtime;
        // A lease in this process is what "the executor is still running" means.
        let lease = runtime
            .try_acquire_start_lease(session, &turn)
            .await
            .expect("execution lease");

        let settled = runtime
            .cancel_session_activity(user, session, "user_stop")
            .await
            .unwrap();
        assert_eq!(
            settled.turns_cancelled, 0,
            "the running turn must stay open until its executor stops"
        );
        assert_eq!(settled.queued_tasks_cancelled, 1);
        assert_eq!(
            settled.running_tasks_marked_cancelled, 0,
            "the executor settles its own task row"
        );
        let turns = state
            .storage
            .list_thread_turns(user, session, None, 12)
            .unwrap();
        assert_eq!(
            turns[0]["status"], "running",
            "a stop must not report a thread idle while its tools still run"
        );
        let record = state.monitor.get_record(session).unwrap();
        assert_eq!(record["status"], "cancelling");
        assert_eq!(
            state
                .storage
                .get_agent_task("fixture-running")
                .unwrap()
                .unwrap()
                .status,
            TASK_STATUS_RUNNING
        );

        // The executor reaches its cancellation checkpoint: it settles the run
        // exactly the way `run_task` does, and only now does the thread read as
        // stopped.
        runtime
            .fail_task(&running, "cancelled".into(), TASK_STATUS_CANCELLED)
            .await
            .unwrap();
        let turns = state
            .storage
            .list_thread_turns(user, session, None, 12)
            .unwrap();
        assert_eq!(turns[0]["status"], "cancelled");
        let record = state.monitor.get_record(session).unwrap();
        assert_eq!(record["status"], "cancelled");
        assert_eq!(
            state
                .storage
                .get_agent_task("fixture-running")
                .unwrap()
                .unwrap()
                .status,
            TASK_STATUS_CANCELLED
        );
        drop(lease);
    }

    #[tokio::test]
    async fn queue_control_edges_wake_without_appending_running_items() {
        use crate::state::{AppState, AppStateInitOptions};
        let root = tempfile::tempdir().unwrap();
        let mut config = crate::config::Config::default();
        config.storage.backend = "sqlite".into();
        config.storage.data_root = root.path().join("data").to_string_lossy().into_owned();
        config.workspace.root = root.path().join("workspace").to_string_lossy().into_owned();
        let store = ConfigStore::new(root.path().join("config.yaml"));
        store
            .update(|current| *current = config.clone())
            .await
            .unwrap();
        let state = AppState::new_with_options(
            store,
            config,
            AppStateInitOptions::cli_default().with_start_thread_runtime(false),
        )
        .unwrap();
        let committer = &state.kernel.orchestrator.committer;
        let mut wake = state
            .kernel
            .orchestrator
            .change_hub
            .subscribe("fixture-thread");
        let accepted = committer
            .accept_turn(
                "fixture-user",
                "fixture-thread",
                &json!({"content":"input"}),
            )
            .await
            .unwrap();
        assert!(
            wake.has_changed().unwrap(),
            "admission must wake before a rollout exists"
        );
        assert_eq!(*wake.borrow_and_update(), 0);
        committer
            .freeze_session(
                "fixture-user",
                "fixture-thread",
                "fixture prompt",
                "fixture-workspace",
            )
            .await
            .unwrap();
        let turn = accepted["turn_id"].as_str().unwrap();
        committer
            .begin_turn("fixture-user", "fixture-thread", turn, "fixture-model")
            .await
            .unwrap();
        wake.borrow_and_update();
        let before = committer.latest_position("fixture-thread").await.unwrap();
        for event in ["queue_enter", "queue_start"] {
            let cursor = state.kernel.thread_runtime.emit_queue_event("fixture-thread", "fixture-user", event,
                json!({"session_id":"fixture-thread", "turn_id":turn, "queue_id":"fixture-queue"})).await;
            assert_eq!(
                cursor, 0,
                "live queue state must not append a completed item"
            );
            assert!(wake.has_changed().unwrap());
            assert_eq!(*wake.borrow_and_update(), before);
            assert_eq!(
                committer.latest_position("fixture-thread").await.unwrap(),
                before
            );
        }
        let live = committer
            .commit_item(
                "fixture-user",
                &json!({
                    "session_id":"fixture-thread", "turn_id":turn, "item_id":"fixture-assistant",
                    "kind":"assistant_message", "status":"completed", "content":"sample answer",
                    "model_content":"private context", "config_overrides":{"value":"private"},
                }),
            )
            .await
            .unwrap()
            .unwrap();
        let cursor = live["cursor"].as_i64().unwrap();
        let replay = state
            .storage
            .list_thread_changes_by_session("fixture-thread", cursor - 1, 1)
            .unwrap();
        assert_eq!(
            live["payload"], replay[0]["payload"],
            "live and replay item DTOs must agree"
        );
        assert!(live["payload"]["payload"].get("model_content").is_none());
        let child = committer
            .accept_turn(
                "fixture-user",
                "fixture-thread",
                &json!({
                    "content":"continuation input", "root_user_round":1,
                }),
            )
            .await
            .unwrap();
        let child_turn = child["turn_id"].as_str().unwrap();
        committer
            .begin_turn(
                "fixture-user",
                "fixture-thread",
                child_turn,
                "fixture-model",
            )
            .await
            .unwrap();
        let child_item = committer.commit_item("fixture-user", &json!({
            "session_id":"fixture-thread", "turn_id":child_turn, "item_id":"fixture-child-assistant",
            "kind":"assistant_message", "status":"completed", "content":"continued answer",
        })).await.unwrap().unwrap();
        assert_eq!(child_item["payload"]["root_turn_id"], turn);
        let cursor = child_item["cursor"].as_i64().unwrap();
        assert_eq!(
            state
                .storage
                .list_thread_changes_by_session("fixture-thread", cursor - 1, 1)
                .unwrap()[0]["payload"],
            child_item["payload"]
        );
        committer
            .update_turn(
                "fixture-user",
                "fixture-thread",
                child_turn,
                "completed",
                "",
                &json!({}),
            )
            .await
            .unwrap();
        wake.borrow_and_update();
        let cursor = state
            .kernel
            .thread_runtime
            .emit_queue_event(
                "fixture-thread",
                "fixture-user",
                "queue_finish",
                json!({"session_id":"fixture-thread", "turn_id":turn, "queue_id":"fixture-queue"}),
            )
            .await;
        assert!(cursor > before);
        assert!(wake.has_changed().unwrap());
        assert_eq!(*wake.borrow_and_update(), cursor);
        let changes = state
            .storage
            .list_thread_changes_by_session("fixture-thread", cursor - 1, 1)
            .unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(
            changes[0]["payload"]["payload"]["event_type"],
            "queue_finish"
        );
        assert!(committer
            .update_turn(
                "fixture-user",
                "fixture-thread",
                turn,
                "completed",
                "",
                &json!({})
            )
            .await
            .unwrap());
        assert!(wake.has_changed().unwrap());
        wake.borrow_and_update();
        assert_eq!(
            state
                .storage
                .list_thread_turns("fixture-user", "fixture-thread", None, 1)
                .unwrap()[0]["status"],
            "completed",
            "terminal wake must follow the admission commit"
        );
        assert!(!committer
            .update_turn(
                "fixture-user",
                "fixture-thread",
                turn,
                "completed",
                "",
                &json!({})
            )
            .await
            .unwrap());
        assert!(
            !wake.has_changed().unwrap(),
            "an idempotent terminal replay needs no wake"
        );
    }

    #[test]
    fn empty_local_queue_has_no_timer_and_server_retains_recovery_backstop() {
        assert_eq!(queue_scan_delay(false, None, 10.0, 200), None);
        assert_eq!(
            queue_scan_delay(false, Some(40.0), 10.0, 200),
            Some(std::time::Duration::from_secs(30))
        );
        assert_eq!(
            queue_scan_delay(false, Some(9.0), 10.0, 200),
            Some(std::time::Duration::from_millis(200))
        );
        assert_eq!(
            queue_scan_delay(true, None, 10.0, 200),
            Some(CROSS_PROCESS_QUEUE_POLL_INTERVAL)
        );
        assert_eq!(
            queue_scan_delay(true, Some(200.0), 10.0, 200),
            Some(CROSS_PROCESS_QUEUE_POLL_INTERVAL)
        );
    }

    #[test]
    fn start_lease_enforces_global_capacity_and_releases_on_drop() {
        let pending = Arc::new(StdMutex::new(HashSet::new()));
        let active = Arc::new(StdMutex::new(HashSet::new()));

        let first = try_acquire_start_lease_with_limit("session-a", 1, &pending, &active)
            .expect("first session should acquire slot");
        assert!(try_acquire_start_lease_with_limit("session-b", 1, &pending, &active).is_none());
        assert_eq!(active.lock().expect("active lock").len(), 1);

        drop(first);
        assert!(try_acquire_start_lease_with_limit("session-b", 1, &pending, &active).is_some());
    }

    #[test]
    fn start_lease_blocks_same_session_until_release() {
        let pending = Arc::new(StdMutex::new(HashSet::new()));
        let active = Arc::new(StdMutex::new(HashSet::new()));

        let first = try_acquire_start_lease_with_limit("session-a", 2, &pending, &active)
            .expect("first session should acquire slot");
        assert!(try_acquire_start_lease_with_limit("session-a", 2, &pending, &active).is_none());

        drop(first);
        assert!(try_acquire_start_lease_with_limit("session-a", 2, &pending, &active).is_some());
    }

    #[test]
    fn a_cancellation_stays_cancelled_in_the_durable_queue_item() {
        // The thread-cancel settlement reports `queue_fail` (the terminal family the
        // realtime consumers already know) while declaring `cancelled`. Deriving the
        // status purely from the event name used to rewrite every cancellation as a
        // failure, in the durable log and in every projection built from it.
        assert_eq!(
            durable_queue_status("queue_fail", Some(TASK_STATUS_CANCELLED)),
            "cancelled"
        );
        // With nothing declared the event name still decides, exactly as before.
        assert_eq!(durable_queue_status("queue_fail", None), "failed");
        assert_eq!(durable_queue_status("queue_enter", None), "queued");
        assert_eq!(durable_queue_status("queue_start", None), "running");
        assert_eq!(durable_queue_status("queue_finish", None), "completed");
        assert_eq!(durable_queue_status("queue_cancel", None), "cancelled");
        // An unrecognized declared value (or an empty one) falls back to the event
        // name instead of writing a status the projections do not know.
        assert_eq!(
            durable_queue_status("queue_update", Some("pending")),
            "queued"
        );
        assert_eq!(durable_queue_status("queue_fail", Some("")), "failed");
    }

    #[tokio::test]
    async fn stale_running_monitor_records_are_arbitrated_by_session_lock_liveness() {
        use crate::state::{AppState, AppStateInitOptions};
        let root = tempfile::tempdir().unwrap();
        let mut config = crate::config::Config::default();
        config.storage.backend = "sqlite".into();
        config.storage.data_root = root.path().join("data").to_string_lossy().into_owned();
        config.workspace.root = root.path().join("workspace").to_string_lossy().into_owned();
        let store = ConfigStore::new(root.path().join("config.yaml"));
        store
            .update(|current| *current = config.clone())
            .await
            .unwrap();
        let state = AppState::new_with_options(
            store,
            config,
            AppStateInitOptions::cli_default().with_start_thread_runtime(false),
        )
        .unwrap();
        let runtime = &state.kernel.thread_runtime;
        let user = "fixture-user";
        let session = "fixture-thread";
        assert!(runtime.is_session_available_for_submit(user, session).await);
        assert!(runtime.is_session_idle(user, session).await);
        // 崩溃残留：监控记录停在 running，但没有任何存活会话锁。
        state.monitor.mark_running(session, None);
        assert!(
            runtime.is_session_available_for_submit(user, session).await,
            "无锁的 running 残留不得挡住提交"
        );
        assert!(runtime.is_session_idle(user, session).await);
        // 存活执行：running 记录 + 存活会话锁 → 仍然判忙。
        let acquired = state
            .storage
            .try_acquire_session_lock(session, user, "fixture-agent", 120.0, 8)
            .unwrap();
        assert!(matches!(
            acquired,
            crate::storage::SessionLockStatus::Acquired { .. }
        ));
        assert!(!runtime.is_session_available_for_submit(user, session).await);
        assert!(!runtime.is_session_idle(user, session).await);
        // 干净收尾删除锁行后，残留的 running 记录不再挡住派发。
        state.storage.force_release_session_lock(session).unwrap();
        assert!(runtime.is_session_available_for_submit(user, session).await);
        assert!(runtime.is_session_idle(user, session).await);
        // 问询面板把线程标成 waiting，但执行锁已经释放。普通后台提交仍按忙
        // 处理；带解答标记的提交必须视为空闲，否则用户刚给出的回答会先进入
        // 持久队列，首字延迟至少一个轮询周期。
        state
            .monitor
            .register(session, user, "fixture-agent", "", false);
        state.monitor.mark_question_panel(session);
        assert!(!runtime.is_session_available_for_submit(user, session).await);
        assert!(
            runtime
                .session_available_for_submit(user, session, true)
                .await,
            "等待回答的线程没有执行锁，解答必须可以直接开始"
        );

        // 台账里的 running 行同样只是诊断残留：没有执行器、没有存活锁时，
        // 归档门禁必须放行，否则线程永远停在「正在运行，请先停止再归档」。
        let stale_at = now_ts() - TASK_EXECUTOR_GRACE_S - 60.0;
        let mut task = AgentTaskRecord {
            task_id: "task_orphaned_running".to_string(),
            thread_id: format!("thread_{session}"),
            user_id: user.to_string(),
            agent_id: "fixture-agent".to_string(),
            session_id: session.to_string(),
            status: TASK_STATUS_RUNNING.to_string(),
            request_payload: serde_json::json!({}),
            request_id: None,
            retry_count: 0,
            retry_at: stale_at,
            created_at: stale_at,
            updated_at: stale_at,
            started_at: Some(stale_at),
            finished_at: None,
            last_error: None,
        };
        state.user_store.insert_agent_task(&task).unwrap();
        assert!(
            !runtime.session_has_live_work(user, session).await,
            "无人接管的 running 任务行不是在途工作"
        );
        assert!(!runtime.live_work_sessions_now(user).contains(session));
        // 启动收敛要把这一行结算掉：队列只领取 pending/retry，留着就永远
        // 停在 running，归档门禁和队列统计一起失真。
        assert_eq!(
            runtime.settle_orphaned_running_tasks(user).await.unwrap(),
            1
        );
        let settled = state
            .user_store
            .get_agent_task("task_orphaned_running")
            .unwrap()
            .expect("orphan row still present");
        assert_eq!(settled.status, TASK_STATUS_CANCELLED);
        assert_eq!(settled.last_error.as_deref(), Some(ORPHAN_TASK_INTERRUPTED));
        assert!(!runtime.session_has_live_work(user, session).await);

        // 交接窗口内的 running 行仍算在途：领取与执行器接管之间没有锁，
        // 这时把任务当孤儿会误杀正在启动的执行。
        task.task_id = "task_handover".to_string();
        task.updated_at = now_ts();
        task.last_error = None;
        state.user_store.insert_agent_task(&task).unwrap();
        assert!(runtime.session_has_live_work(user, session).await);
        assert_eq!(
            runtime.settle_orphaned_running_tasks(user).await.unwrap(),
            0
        );

        // 存活会话锁本身就是在途证据，哪怕台账里没有任何任务行。
        let locked_session = "fixture-thread-locked";
        let acquired = state
            .storage
            .try_acquire_session_lock(locked_session, user, "fixture-agent", 120.0, 8)
            .unwrap();
        assert!(matches!(
            acquired,
            crate::storage::SessionLockStatus::Acquired { .. }
        ));
        assert!(runtime.session_has_live_work(user, locked_session).await);
        assert!(runtime
            .live_work_sessions_now(user)
            .contains(locked_session));
        state
            .storage
            .force_release_session_lock(locked_session)
            .unwrap();
        assert!(!runtime.session_has_live_work(user, locked_session).await);

        // 过期锁行只是崩溃残留。只看「有没有这一行」会让它永久把线程判成
        // 在途：既提交不进（Busy），也归档不了，而 acquire 前就被拒，连到期
        // 行都等不到被清掉。
        let expired_session = "fixture-thread-expired-lock";
        let acquired = state
            .storage
            .try_acquire_session_lock(expired_session, user, "fixture-agent", 1.0, 8)
            .unwrap();
        assert!(matches!(
            acquired,
            crate::storage::SessionLockStatus::Acquired { .. }
        ));
        assert!(runtime.session_has_live_work(user, expired_session).await);
        assert!(
            !runtime
                .is_session_available_for_submit(user, expired_session)
                .await
        );
        tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
        assert!(!runtime.session_has_live_work(user, expired_session).await);
        assert!(
            runtime
                .is_session_available_for_submit(user, expired_session)
                .await
        );
    }
}
