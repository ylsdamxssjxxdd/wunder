use super::session_run_stream;
use super::{
    append_child_announce, build_effective_tool_names, collect_user_allowed_tools,
    finalize_tool_names, insert_run_metadata_field, load_agent_record, normalize_optional_string,
    now_ts, resolve_child_session_tool_names, should_skip_announce, truncate_text, AnnounceConfig,
    ChildSessionToolMode, SessionCleanup, ToolContext,
};
use crate::config::Config;
use crate::core::blocking;
use crate::core::long_task;
use crate::core::runtime_tuning;
use crate::i18n;
use crate::monitor::MonitorState;
use crate::orchestrator_constants::truncate_tool_result_text;
use crate::schemas::WunderRequest;
use crate::services::subagents;
use crate::storage::{ChatSessionRecord, SessionRunRecord, StorageBackend, UserAgentRecord};
use crate::workspace::WorkspaceManager;
use anyhow::{anyhow, Result};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::sync::oneshot;
use tracing::warn;
use uuid::Uuid;

const SUBAGENT_MESSAGE_PREVIEW_MAX_CHARS: usize = 240;
const MAX_SUBAGENT_SESSION_DEPTH: usize = 32;

#[derive(Debug)]
pub(crate) struct SessionRunOutcome {
    pub(crate) status: String,
    pub(crate) answer: Option<String>,
    pub(crate) error: Option<String>,
    pub(crate) elapsed_s: f64,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct SessionRunMeta {
    pub(crate) dispatch_id: Option<String>,
    pub(crate) run_kind: Option<String>,
    pub(crate) requested_by: Option<String>,
    pub(crate) metadata: Option<Value>,
}

#[derive(Debug, Clone)]
pub(crate) struct PreparedChildSession {
    pub(crate) child_session_id: String,
    pub(crate) child_agent_id: Option<String>,
    pub(crate) model_name: Option<String>,
    pub(crate) request: WunderRequest,
    pub(crate) announce: AnnounceConfig,
    pub(crate) run_metadata: Value,
}

fn child_session_depth(
    storage: &dyn StorageBackend,
    user_id: &str,
    parent_session_id: &str,
) -> i64 {
    let cleaned_user = user_id.trim();
    let cleaned_parent = parent_session_id.trim();
    if cleaned_user.is_empty() || cleaned_parent.is_empty() {
        return 1;
    }
    let mut depth = 0_i64;
    let mut cursor = Some(cleaned_parent.to_string());
    let mut seen = HashSet::new();
    while let Some(session_id) = cursor {
        if !seen.insert(session_id.clone()) || depth >= MAX_SUBAGENT_SESSION_DEPTH as i64 {
            break;
        }
        let Some(session) = storage
            .get_chat_session(cleaned_user, &session_id)
            .ok()
            .flatten()
        else {
            break;
        };
        let Some(next_parent) = session
            .parent_session_id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        else {
            break;
        };
        depth += 1;
        cursor = Some(next_parent.to_string());
    }
    depth + 1
}

fn subagent_control_scope(tool_names: &[String]) -> &'static str {
    if tool_names
        .iter()
        .any(|name| super::resolve_tool_name(name) == "子智能体控制")
    {
        "children"
    } else {
        "none"
    }
}

fn subagent_role_for_scope(control_scope: &str) -> &'static str {
    if control_scope == "children" {
        "orchestrator"
    } else {
        "worker"
    }
}

fn build_prepared_child_run_metadata(
    context: &ToolContext<'_>,
    parent_session_id: &str,
    parent_tool_names: &[String],
    parent_turn_ref: Option<&str>,
) -> Value {
    let depth = child_session_depth(context.storage.as_ref(), context.user_id, parent_session_id);
    let control_scope = subagent_control_scope(parent_tool_names);
    json!({
        "controller_session_id": parent_session_id.trim(),
        "parent_turn_ref": parent_turn_ref.map(str::to_string),
        "parent_user_round": context.user_round,
        "parent_model_round": context.model_round,
        "depth": depth,
        "role": subagent_role_for_scope(control_scope),
        "control_scope": control_scope,
        "auto_wake": false,
        "emit_parent_events": true,
    })
}

pub(crate) fn prepare_child_session(
    context: &ToolContext<'_>,
    parent_session_id: &str,
    task: &str,
    label: Option<String>,
    agent_id: Option<String>,
    model_name: Option<String>,
    tool_mode: ChildSessionToolMode,
) -> Result<PreparedChildSession> {
    let cleaned_task = task.trim();
    if cleaned_task.is_empty() {
        return Err(anyhow!(i18n::prompt_t("error.content_required")));
    }
    let user_id = context.user_id.trim();
    if user_id.is_empty() {
        return Err(anyhow!(i18n::prompt_t("error.user_id_required")));
    }
    let cleaned_parent_session_id = parent_session_id.trim();
    if cleaned_parent_session_id.is_empty() {
        return Err(anyhow!(i18n::prompt_t("error.session_not_found")));
    }

    if matches!(tool_mode, ChildSessionToolMode::InheritParentSession) {
        let identity = subagents::tree::identity(
            context.storage.as_ref(),
            user_id,
            cleaned_parent_session_id,
        )?;
        if identity.depth >= subagents::tree::MAX_DEPTH {
            return Err(anyhow!("subagent nesting exceeds 32 levels"));
        }
    }
    // The model names the child it creates. A missing name (or an old
    // placeholder such as "新会话" passed through by a client) must not leave
    // the row indistinguishable, so the brief's headline becomes the title.
    let label = subagents::title::normalize_name(label.as_deref());
    let child_title = subagents::title::resolve(label.as_deref(), cleaned_task);
    let agent_id = normalize_optional_string(agent_id);
    let model_name = normalize_optional_string(model_name);
    let parent_record = context
        .storage
        .get_chat_session(user_id, cleaned_parent_session_id)
        .unwrap_or(None);
    let parent_agent_id = parent_record
        .as_ref()
        .and_then(|record| record.agent_id.clone())
        .or_else(|| context.agent_id.map(|value| value.to_string()));
    // A child works on the same files as its parent: inherit the workspace so
    // the child thread shows up beside it and its tools keep the same root.
    let parent_workspace_id = parent_record
        .as_ref()
        .and_then(|record| record.workspace_id.as_deref())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let parent_agent_record = load_agent_record(
        context.storage.as_ref(),
        user_id,
        parent_agent_id.as_deref(),
        true,
    )?;
    let parent_tool_names = if let Some(record) = parent_record.as_ref() {
        build_effective_tool_names(context, user_id, record, parent_agent_record.as_ref())?
    } else {
        finalize_tool_names(collect_user_allowed_tools(context, user_id)?)
    };

    let (child_agent_id, child_agent_record) = resolve_child_agent(
        context.storage.as_ref(),
        user_id,
        agent_id.as_deref(),
        parent_agent_id.as_deref(),
    )?;
    let child_tool_names = resolve_child_session_tool_names(
        tool_mode,
        &parent_tool_names,
        child_agent_record.as_ref(),
    );
    // 子智能体模型：工具参数 > 模型配置里的“默认子智能体”能力块 > 智能体模型 >
    // 全局默认模型。参数里的模型在这里被校验为已配置的对话模型；能力块同时
    // 决定这条线程的并发上限（旧配置即默认 4）。
    let dispatch_plan = crate::services::subagent_models::resolve_dispatch_plan(
        context.config,
        context.model_name,
        model_name.as_deref(),
    )?;
    let resolved_model_name = dispatch_plan.model_name.clone().or_else(|| {
        resolve_effective_agent_model_name(context.config, child_agent_record.as_ref())
    });
    let agent_prompt = {
        let child_note = i18n::prompt_t("tool.subagent.child_system_note");
        match child_agent_record
            .as_ref()
            .map(|record| record.system_prompt.trim().to_string())
            .filter(|value| !value.is_empty())
        {
            Some(base) => Some(format!("{base}\n\n{child_note}")),
            None => Some(child_note),
        }
    };
    let preview_skill = child_agent_record
        .as_ref()
        .map(|record| record.preview_skill)
        .unwrap_or(false);

    let now = now_ts();
    let child_session_id = format!("sess_{}", Uuid::new_v4().simple());
    let parent_turn_ref =
        subagents::encode_parent_turn_ref(context.user_round, context.model_round);
    let child_record = ChatSessionRecord {
        session_id: child_session_id.clone(),
        user_id: user_id.to_string(),
        title: child_title,
        status: "active".to_string(),
        created_at: now,
        updated_at: now,
        last_message_at: now,
        agent_id: child_agent_id.clone(),
        workspace_id: parent_workspace_id.clone(),
        tool_overrides: child_tool_names.clone(),
        parent_session_id: Some(cleaned_parent_session_id.to_string()),
        parent_message_id: parent_turn_ref.clone(),
        spawn_label: label.clone(),
        spawned_by: Some("model".to_string()),
    };
    context.storage.upsert_chat_session(&child_record)?;
    let mut run_metadata = build_prepared_child_run_metadata(
        context,
        cleaned_parent_session_id,
        &parent_tool_names,
        parent_turn_ref.as_deref(),
    );
    insert_run_metadata_field(
        &mut run_metadata,
        "subagent_model_name",
        json!(resolved_model_name),
    );
    insert_run_metadata_field(
        &mut run_metadata,
        "subagent_model_source",
        json!(dispatch_plan.model_source.as_str()),
    );
    insert_run_metadata_field(
        &mut run_metadata,
        "subagent_max_concurrent",
        json!(dispatch_plan.max_concurrent),
    );

    Ok(PreparedChildSession {
        child_session_id: child_session_id.clone(),
        child_agent_id: child_agent_id.clone(),
        model_name: resolved_model_name.clone(),
        request: WunderRequest {
            user_id: user_id.to_string(),
            question: cleaned_task.to_string(),
            client_message_id: None,
            tool_names: child_tool_names,
            skip_tool_calls: false,
            stream: true,
            session_id: Some(child_session_id),
            agent_id: child_agent_id,
            workspace_container_id: None,
            workspace_id: None,
            model_name: resolved_model_name,
            language: Some(i18n::get_language()),
            config_overrides: child_config_overrides(context),
            agent_prompt,
            preview_skill,
            attachments: None,
            // Child runs must fail fast when global active-session slots are
            // full instead of queueing behind their own parent (which holds a
            // slot for the whole tool call) and blocking synchronous spawn.
            allow_queue: false,
            is_admin: context.is_admin,
            enforce_runtime_queue: false,
            approval_tx: None,
        },
        announce: AnnounceConfig {
            parent_session_id: cleaned_parent_session_id.to_string(),
            label,
            dispatch_id: None,
            strategy: None,
            completion_mode: None,
            remaining_action: None,
            parent_turn_ref,
            parent_user_round: context.user_round,
            parent_model_round: context.model_round,
            emit_parent_events: true,
            // Background child runs wake the parent once they settle.
            // Waiting parent turns collect the result inline and disable auto_wake later.
            auto_wake: false,
            persist_history_message: false,
        },
        run_metadata,
    })
}

/// Per-turn overrides the parent request carries are scoped to the parent
/// session: the open lease proves custody of *that* thread, and the turn and
/// resume cursors address *its* durable log. Handing them to a fresh child
/// session fails the child's turn acceptance with a stale-lease error, so a
/// child request starts from the same configuration without the parent's
/// turn identity.
pub(crate) fn child_config_overrides(context: &ToolContext<'_>) -> Option<Value> {
    strip_child_config_overrides(context.request_config_overrides.cloned())
}

fn strip_child_config_overrides(overrides: Option<Value>) -> Option<Value> {
    let mut overrides = overrides?;
    if let Some(map) = overrides.as_object_mut() {
        for key in [
            "__local_open_lease",
            "__thread_log_turn_id",
            "__thread_log_user_round",
            "__thread_log_resume_from_seq",
            "__queue_task_id",
            "__queue_priority",
        ] {
            map.remove(key);
        }
        if map.is_empty() {
            return None;
        }
    }
    Some(overrides)
}

pub(crate) fn resolve_effective_agent_model_name(
    config: &Config,
    agent_record: Option<&UserAgentRecord>,
) -> Option<String> {
    if let Some(model_name) = agent_record
        .and_then(|record| normalize_optional_string(record.model_name.clone()))
        .filter(|model_name| {
            config
                .llm
                .models
                .get(model_name)
                .is_some_and(crate::services::llm::is_llm_model)
        })
    {
        return Some(model_name);
    }

    let default_model_name = config.llm.default.trim();
    if config
        .llm
        .models
        .get(default_model_name)
        .is_some_and(crate::services::llm::is_llm_model)
    {
        return Some(default_model_name.to_string());
    }

    config.llm.models.iter().find_map(|(name, model)| {
        if !crate::services::llm::is_llm_model(model) {
            return None;
        }
        let trimmed = name.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    })
}

fn resolve_child_agent(
    storage: &dyn StorageBackend,
    user_id: &str,
    requested_agent_id: Option<&str>,
    parent_agent_id: Option<&str>,
) -> Result<(Option<String>, Option<UserAgentRecord>)> {
    let requested = requested_agent_id
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if let Some(requested) = requested {
        if let Some(record) = load_agent_record(storage, user_id, Some(requested), true)? {
            return Ok((Some(record.agent_id.clone()), Some(record)));
        }
    }
    let parent = parent_agent_id
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if let Some(parent) = parent {
        if let Some(record) = load_agent_record(storage, user_id, Some(parent), true)? {
            return Ok((Some(record.agent_id.clone()), Some(record)));
        }
    }
    Ok((None, None))
}

fn session_run_runtime() -> &'static tokio::runtime::Runtime {
    static SESSION_RUN_RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    SESSION_RUN_RUNTIME.get_or_init(|| {
        let threads = runtime_tuning::session_run_runtime_threads();
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(threads.worker_threads)
            .max_blocking_threads(threads.max_blocking_threads)
            .thread_name("wunder-session-run")
            .enable_all()
            .build()
            .expect("build session run runtime")
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn spawn_session_run(
    context: &ToolContext<'_>,
    request: WunderRequest,
    run_id: String,
    parent_session_id: Option<String>,
    agent_id: Option<String>,
    model_name: Option<String>,
    run_meta: SessionRunMeta,
    announce: Option<AnnounceConfig>,
    cleanup: SessionCleanup,
    run_timeout_s: Option<f64>,
) -> Result<oneshot::Receiver<SessionRunOutcome>> {
    let orchestrator = context
        .orchestrator
        .clone()
        .ok_or_else(|| anyhow!(i18n::prompt_t("error.internal_error")))?;
    let session_id = request
        .session_id
        .clone()
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| anyhow!(i18n::prompt_t("error.session_not_found")))?;
    let user_id = request.user_id.clone();
    // Admission precedes the first await so a concurrent stop cannot miss queued runs.
    let child_run = context
        .monitor
        .as_ref()
        .zip(parent_session_id.as_deref())
        .map(|(monitor, parent)| monitor.register_child_run(&session_id, parent))
        .transpose()?
        .map(Arc::new);
    let request_config_overrides = request.config_overrides.clone();
    let mut run_metadata = match run_meta.metadata.clone() {
        Some(Value::Object(map)) => Value::Object(map),
        _ => json!({}),
    };
    let user_message_preview =
        truncate_text(request.question.trim(), SUBAGENT_MESSAGE_PREVIEW_MAX_CHARS);
    if !user_message_preview.is_empty() {
        insert_run_metadata_field(
            &mut run_metadata,
            "user_message_preview",
            json!(user_message_preview),
        );
    }
    let now = now_ts();
    let record = SessionRunRecord {
        run_id: run_id.clone(),
        session_id: session_id.clone(),
        parent_session_id: parent_session_id.clone(),
        user_id: user_id.clone(),
        dispatch_id: run_meta.dispatch_id.clone(),
        run_kind: run_meta.run_kind.clone(),
        requested_by: run_meta.requested_by.clone(),
        agent_id: agent_id.clone(),
        model_name: model_name.clone(),
        status: "queued".to_string(),
        queued_time: now,
        started_time: 0.0,
        finished_time: 0.0,
        elapsed_s: 0.0,
        result: None,
        error: None,
        updated_time: now,
        metadata: Some(run_metadata),
    };

    let storage = context.storage.clone();
    let workspace = context.workspace.clone();
    let monitor = context.monitor.clone();
    let (tx, rx) = oneshot::channel::<SessionRunOutcome>();
    let (ready_tx, ready_rx) = oneshot::channel::<Result<()>>();
    let announce_for_start = announce.clone();
    long_task::spawn("tools.session_run.lifecycle", async move {
        let _child_run = child_run;
        if let Err(error) = blocking::run_db("tools.session_run.queued", {
            let storage = storage.clone();
            let record = record.clone();
            move || storage.upsert_session_run(&record)
        })
        .await
        {
            let _ = ready_tx.send(Err(error));
            return;
        }
        let _ = ready_tx.send(Ok(()));
        if let (Some(monitor), Some(parent)) = (&monitor, &parent_session_id) {
            monitor.run_signals.notify(parent);
        }
        let started = now_ts();
        let running = SessionRunRecord {
            status: "running".to_string(),
            started_time: started,
            updated_time: started,
            ..record.clone()
        };
        {
            let storage_for_start = storage.clone();
            let user_for_start = user_id.clone();
            let session_for_start = session_id.clone();
            let running_for_start = running.clone();
            let _ = blocking::run_db("tools.session_run.started", move || {
                let _ = storage_for_start.touch_chat_session(
                    &user_for_start,
                    &session_for_start,
                    started,
                    started,
                );
                let _ = storage_for_start.upsert_session_run(&running_for_start);
                Ok(())
            })
            .await;
        }
        if let Some(config) = announce_for_start
            .as_ref()
            .filter(|entry| entry.emit_parent_events)
        {
            let _ = subagents::emit_child_runtime_update(
                storage.clone(),
                monitor.as_ref().map(Arc::clone),
                &orchestrator,
                &user_id,
                &config.parent_session_id,
                &session_id,
            )
            .await;
        }

        // Use a dedicated runtime so high fan-out runs do not contend with the main runtime worker pool.
        let request_language = request.language.clone().unwrap_or_default();
        let mut run_request = request;
        run_request.stream = true;
        let child_orchestrator = orchestrator.clone();
        let child_token = _child_run.as_ref().map(|guard| guard.token.clone());
        let progress = announce_for_start
            .as_ref()
            .filter(|entry| entry.emit_parent_events)
            .map(|_| {
                subagents::runtime_progress::RuntimeProgress::new(
                    storage.clone(),
                    monitor.clone(),
                    running.clone(),
                )
            });
        let mut run_handle = session_run_runtime().spawn(async move {
            session_run_stream::run_request(child_orchestrator, run_request, child_token, progress)
                .await
        });
        let mut timeout_triggered = false;
        let expire = || {
            if let Some(guard) = &_child_run {
                guard.expire();
            } else if let Some(monitor) = &monitor {
                monitor.cancel(&session_id);
            }
        };
        let mut heartbeat = tokio::time::interval(Duration::from_secs(15));
        heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let deadline = run_timeout_s
            .filter(|value| value.is_finite() && *value > 0.0)
            .map(|seconds| {
                tokio::time::Instant::now() + Duration::from_secs_f64(seconds.min(86400.0))
            });
        let run_result = loop {
            tokio::select! {
                res = &mut run_handle => break match res {
                    Ok(value) => value,
                    Err(err) => Err(anyhow!(err.to_string())),
                },
                _ = heartbeat.tick() => {
                    let store = storage.clone();
                    let user = user_id.clone();
                    let run = run_id.clone();
                    let renewed = blocking::run_db("subagent.heartbeat", move || {
                        store.touch_session_run(&user, &run, now_ts())?;
                        Ok(store.get_session_run(&run)?.is_some_and(|record|
                            matches!(record.status.as_str(), "queued" | "running" | "waiting")))
                    }).await;
                    match renewed {
                        Ok(false) => { if let Some(monitor) = monitor.as_ref() { let _ = monitor.cancel(&session_id); } },
                        Err(error) => warn!("child execution heartbeat failed: {error}"),
                        Ok(true) => {},
                    }
                    if !timeout_triggered && deadline.is_some_and(|deadline| tokio::time::Instant::now() >= deadline) {
                        timeout_triggered = true;
                        expire();
                    }
                },
                _ = async {
                    match deadline {
                        Some(deadline) => tokio::time::sleep_until(deadline).await,
                        None => std::future::pending::<()>().await,
                    }
                }, if !timeout_triggered => {
                    timeout_triggered = true;
                    expire();
                }
            }
        };
        let finished = now_ts();
        let elapsed = (finished - started).max(0.0);
        let interrupted = _child_run
            .as_ref()
            .is_some_and(|guard| guard.token.is_cancelled())
            || monitor
                .as_ref()
                .is_some_and(|monitor| monitor.is_cancelled(&session_id));
        let expired = timeout_triggered
            && !_child_run
                .as_ref()
                .is_some_and(|guard| guard.delivery.is_cancelled());
        let (status, answer, error) = if expired {
            ("timeout".to_string(), None, Some("timeout".to_string()))
        } else if interrupted {
            (
                "cancelled".to_string(),
                None,
                Some("interrupted".to_string()),
            )
        } else {
            match run_result {
                Ok(response) => {
                    let answer =
                        truncate_tool_result_text(response.answer.as_deref().unwrap_or_default());
                    ("success".to_string(), Some(answer), None)
                }
                Err(err) => (
                    "error".to_string(),
                    None,
                    Some(truncate_tool_result_text(&err.to_string())),
                ),
            }
        };
        let finished_record = SessionRunRecord {
            status: status.clone(),
            finished_time: finished,
            elapsed_s: elapsed,
            result: answer.clone(),
            error: error.clone(),
            updated_time: finished,
            metadata: storage
                .get_session_run(&run_id)
                .ok()
                .flatten()
                .and_then(|record| record.metadata)
                .or_else(|| running.metadata.clone()),
            ..running
        };
        {
            let storage_for_finish = storage.clone();
            let finished_for_write = finished_record.clone();
            let _ = blocking::run_db("tools.session_run.finished", move || {
                let _ = storage_for_finish.upsert_session_run(&finished_for_write);
                Ok(())
            })
            .await;
        }
        // Recovery may have fenced this execution while it was finishing.
        // Publish only the committed outcome, never the late worker's success.
        let finished_record = storage
            .get_session_run(&run_id)
            .ok()
            .flatten()
            .unwrap_or(finished_record);
        let status = finished_record.status.clone();
        let answer = finished_record.result.clone();
        let error = finished_record.error.clone();

        if matches!(cleanup, SessionCleanup::Keep) || interrupted {
            if let Some(guard) = &_child_run {
                guard.settle();
            }
        }
        if let Some(announce) = announce {
            if let Some(monitor) = &monitor {
                monitor.run_signals.notify(&announce.parent_session_id);
            }
            if announce.persist_history_message && !should_skip_announce(answer.as_deref()) {
                append_child_announce(
                    &workspace,
                    &storage,
                    &user_id,
                    &announce.parent_session_id,
                    &session_id,
                    &run_id,
                    &status,
                    answer.as_deref(),
                    error.as_deref(),
                    elapsed,
                    model_name.as_deref(),
                    announce.label.as_deref(),
                    announce.parent_user_round,
                    announce.parent_model_round,
                );
            }
            if announce.emit_parent_events || announce.auto_wake {
                let parent_dispatch = subagents::ParentDispatchConfig {
                    cancellation_guard: _child_run.clone(),
                    parent_session_id: announce.parent_session_id.clone(),
                    dispatch_id: announce.dispatch_id.clone(),
                    strategy: announce.strategy.clone(),
                    completion_mode: announce.completion_mode.clone(),
                    remaining_action: announce.remaining_action.clone(),
                    label: announce.label.clone(),
                    parent_turn_ref: announce.parent_turn_ref.clone(),
                    parent_user_round: announce.parent_user_round,
                    parent_model_round: announce.parent_model_round,
                    emit_parent_events: announce.emit_parent_events,
                    auto_wake: announce.auto_wake
                        && (!interrupted || (expired && status == "timeout")),
                    language: request_language.clone(),
                };
                subagents::handle_child_completion(
                    storage.clone(),
                    monitor.as_ref().map(Arc::clone),
                    orchestrator.clone(),
                    user_id.clone(),
                    session_id.clone(),
                    run_id.clone(),
                    answer.clone(),
                    error.clone(),
                    request_config_overrides.clone(),
                    parent_dispatch,
                )
                .await;
            }
        }
        if matches!(cleanup, SessionCleanup::Delete) && !interrupted {
            cleanup_session(
                &storage,
                &workspace,
                monitor.as_ref(),
                &user_id,
                &session_id,
            );
        }

        let _ = tx.send(SessionRunOutcome {
            status,
            answer,
            error,
            elapsed_s: elapsed,
        });
    });
    // The worker owns cancellation even if this tool future is dropped while
    // persisting. Accepted callers must see the queued ledger immediately.
    ready_rx
        .await
        .map_err(|_| anyhow!("child startup did not settle"))??;
    Ok(rx)
}

pub(crate) fn cleanup_session(
    storage: &Arc<dyn StorageBackend>,
    workspace: &WorkspaceManager,
    monitor: Option<&Arc<MonitorState>>,
    user_id: &str,
    session_id: &str,
) {
    workspace.purge_session_data(user_id, session_id);
    if let Ok(Some(mut record)) = storage.get_chat_session(user_id, session_id) {
        record.status = "closed".to_string();
        record.updated_at = now_ts();
        let _ = storage.upsert_chat_session(&record);
    }
    if let Some(monitor) = monitor {
        let _ = monitor.forget_session(session_id);
    }
    super::read_receipts::forget_session(session_id);
}

pub(crate) async fn load_session_messages(
    workspace: Arc<WorkspaceManager>,
    user_id: String,
    session_id: String,
    limit: i64,
    include_tools: bool,
) -> Vec<Value> {
    blocking::run_fs("tools.session_run.load_messages", move || {
        // Tool transcript inspection reads completed items. Model recovery
        // uses the separate execution-context contract in HistoryManager.
        let messages = workspace
            .load_history(&user_id, &session_id, limit)
            .unwrap_or_default()
            .into_iter()
            .filter(|item| {
                let role = item.get("role").and_then(Value::as_str);
                if include_tools {
                    role != Some("system")
                } else {
                    matches!(role, Some("user" | "assistant"))
                        && item.pointer("/meta/hidden").and_then(Value::as_bool) != Some(true)
                }
            })
            .collect::<Vec<_>>();
        Ok(messages)
    })
    .await
    .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::SqliteStorage;
    use std::collections::HashMap;

    #[test]
    fn child_config_overrides_drop_parent_thread_identity() {
        let overrides = json!({
            "__local_open_lease": {"owner": "parent-instance", "token": 7},
            "__thread_log_turn_id": "turn-of-parent",
            "__thread_log_user_round": 3,
            "__thread_log_resume_from_seq": 42,
            "__queue_task_id": "task-of-parent",
            "__queue_priority": 5,
            "temperature": 0.2,
        });
        let stripped = strip_child_config_overrides(Some(overrides)).expect("remaining keys kept");
        let map = stripped.as_object().expect("object");
        for key in [
            "__local_open_lease",
            "__thread_log_turn_id",
            "__thread_log_user_round",
            "__thread_log_resume_from_seq",
            "__queue_task_id",
            "__queue_priority",
        ] {
            assert!(
                map.get(key).is_none(),
                "{key} must not reach another session"
            );
        }
        assert_eq!(map.get("temperature"), Some(&json!(0.2)));
    }

    #[test]
    fn child_config_overrides_collapse_to_none_when_only_identity_remains() {
        let overrides = json!({
            "__local_open_lease": {"owner": "parent-instance", "token": 7},
            "__thread_log_turn_id": "turn-of-parent",
        });
        assert!(strip_child_config_overrides(Some(overrides)).is_none());
        assert!(strip_child_config_overrides(None).is_none());
    }

    #[test]
    fn cleanup_closes_child_without_deleting_inspectable_history() {
        let dir = tempfile::tempdir().unwrap();
        let storage: Arc<dyn StorageBackend> = Arc::new(SqliteStorage::new(
            dir.path().join("fixture.db").to_string_lossy().into(),
        ));
        storage.ensure_initialized().unwrap();
        storage
            .upsert_chat_session(&ChatSessionRecord {
                session_id: "child".into(),
                user_id: "owner".into(),
                title: "Fixture".into(),
                status: "active".into(),
                created_at: 1.0,
                updated_at: 1.0,
                last_message_at: 1.0,
                agent_id: None,
                workspace_id: None,
                tool_overrides: vec![],
                parent_session_id: Some("parent".into()),
                parent_message_id: None,
                spawn_label: None,
                spawned_by: Some("model".into()),
            })
            .unwrap();
        let workspace = WorkspaceManager::new(
            dir.path().to_string_lossy().as_ref(),
            storage.clone(),
            0,
            &HashMap::new(),
        );

        cleanup_session(&storage, &workspace, None, "owner", "child");

        let record = storage
            .get_chat_session("owner", "child")
            .unwrap()
            .expect("child record remains readable for detail views");
        assert_eq!(record.status, "closed");
    }
}
