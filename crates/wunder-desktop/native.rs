//! In-process desktop façade for native UI frontends.
//!
//! This layer deliberately uses the same AppState, ThreadRuntime and
//! Orchestrator as the server. It only translates typed UI requests to runtime
//! calls; it does not duplicate scheduling or permission rules.

use crate::{args::DesktopArgs, runtime::DesktopRuntime};
use anyhow::{anyhow, Result};
use bytes::Bytes;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::runtime::Runtime;
use wunder_server::instance_liveness::{self, InstanceGuard};

/// A local UI owns a thread only while it is open. Keep crash recovery short
/// enough that a closed 命令行 does not leave 桌面版 blocked for half a minute, while
/// renewing well before expiry on slow Win7 disks.
const LOCAL_THREAD_LEASE_TTL: Duration = Duration::from_secs(15);
const LOCAL_THREAD_LEASE_HEARTBEAT: Duration = Duration::from_secs(4);
/// A lease is valid for fifteen seconds.  Keep a small margin so an ordinary
/// user action never trusts the in-memory confirmation after SQLite may have
/// expired the durable row.
const LOCAL_THREAD_LEASE_CONFIRM_WINDOW: Duration = Duration::from_secs(10);
#[path = "native_trajectory.rs"]
mod trajectory;

#[path = "native_workflow.rs"]
mod native_workflow;

#[path = "native_message_stats.rs"]
mod message_stats;
pub use message_stats::NativeMessageStats;

#[path = "native_commands.rs"]
mod commands;
pub use commands::{NativeChatCommand, NativeGoal};

#[path = "native_context.rs"]
mod context;
pub use context::{NativeCompaction, NativeContextUsage, NativeContextWindow};

#[path = "native_chat_process.rs"]
mod chat_process;
#[path = "native_chat_turns.rs"]
mod chat_turns;
pub use chat_process::{NativeProcessItem, NativeProcessPage};
pub fn project_native_process_page(page: &Value, final_id: &str) -> NativeProcessPage {
    chat_process::project_page(page, final_id)
}
#[path = "native_approvals.rs"]
mod approvals;
#[path = "native_observer.rs"]
mod observer;
#[path = "native_queue.rs"]
mod queue;
#[path = "native_stream.rs"]
mod stream;
pub use crate::runtime::RuntimeToolStatus;
pub use chat_turns::{NativeChatRound, NativeChatTurn, NativePlanStep, NativePlanView};
pub use observer::{NativeThreadUpdate, NativeThreadWatch, NativeThreadWatchCancel};
pub use queue::{NativeQueueTurn, NATIVE_QUEUE_LIMIT};
pub use stream::{NativeChatEvent, NativeStream};
#[path = "native_catalog.rs"]
mod catalog;
#[path = "native_cloud.rs"]
mod cloud;
#[path = "native_cloud_threads.rs"]
mod cloud_threads;
#[path = "native_external.rs"]
mod external;
pub use cloud_threads::{
    NativeCloudAgent, NativeCloudChatRow, NativeCloudThread, NativeCloudThreadSnapshot,
    NativeCloudThreadView,
};

#[path = "native_interlink.rs"]
mod interlink;
pub use interlink::{
    CloudOpOutcome, NativeInterlinkApproval, NativeInterlinkEntry, NativeInterlinkListing,
    NativeInterlinkNode, NativeInterlinkPull, NativeInterlinkStatus,
};
#[path = "native_companion_overlay.rs"]
mod companion_overlay;
#[path = "native_companions.rs"]
mod companions;
pub use companion_overlay::{
    clamp_companion_scale, CompanionOverlayState, CompanionPlacement, COMPANION_SCALE_MAX,
    COMPANION_SCALE_MIN, DEFAULT_COMPANION_SCALE,
};
#[path = "native_navigation.rs"]
mod navigation;
pub use companions::CompanionSummaryRecord;
pub use navigation::NativeNavigationOrder;
#[path = "native_tool_manager.rs"]
mod tool_manager;
pub use tool_manager::{
    NativeKnowledgeConfig, NativeKnowledgeDraft, NativeMcpConfig, NativeMcpServerDraft,
    NativeToolFile, NativeToolFiles, NativeToolManager, NativeToolResource, ToolResourceKind,
};
#[path = "native_expert.rs"]
mod expert;
pub use expert::ExpertMemory;
#[path = "native_activity.rs"]
mod activity;
#[path = "native_android_update.rs"]
mod android_update;
#[path = "native_channels.rs"]
mod channels;
#[path = "native_cli.rs"]
mod cli;
#[path = "native_cron.rs"]
mod cron;
#[path = "native_profile.rs"]
mod profile;
#[path = "native_prompts.rs"]
mod prompts;
#[path = "native_settings.rs"]
mod settings;
#[path = "native_dive_bench.rs"]
mod dive_bench;
pub use dive_bench::DiveBenchView;
#[path = "native_dive_fast.rs"]
mod dive_fast;
pub use dive_fast::NativeDiveFastOutcome;
#[path = "native_supplement.rs"]
mod supplement;
#[path = "native_update.rs"]
mod update;
#[path = "native_workspace.rs"]
mod workspace;
pub use catalog::{AgentRecord, AgentSettingsEdit, ToolRecord, DEFAULT_AGENT_ID};
pub use channels::{
    ChannelAccountCard, ChannelAccountListing, ChannelBindingCard, ChannelCatalogItem,
    ChannelLogEntry, NativeChannelAccountEdit, NativeChannelBindingEdit, WeixinQrLoginStart,
    WeixinQrLoginStatus,
};
pub use cloud::{validate_cloud_password, CloudStatusView};
pub use cron::{CronRecord, CronRunRecord, NativeCronJobEdit};
pub use profile::NativeProfile;
pub use settings::{
    AutomationEdit, AutomationSettings, DesktopSettings, LanPeerRecord, LanSettings, ModelEdit,
    ModelProbeOutcome, ModelRecord,
};
pub use supplement::SupplementImportReport;
pub use update::{
    UpdateStateView, CURRENT_VERSION, RELAUNCH_ENV as UPDATE_RELAUNCH_ENV, TARGET_CLI,
    TARGET_DESKTOP, TARGET_SUPPLEMENT, UPDATE_GITHUB_REPO,
};
pub use workspace::{
    random_workspace_visual, NativeWorkspace, WorkspaceDeleteSummary, WorkspaceEdit,
    WorkspacePathReport, WORKSPACE_COLORS, WORKSPACE_ICONS,
};

#[derive(Debug, Clone)]
pub struct NativeChatInput {
    pub session_id: String,
    pub content: String,
    pub client_message_id: Option<String>,
    pub reasoning_effort: Option<String>,
    /// Dive 桌面快操：线程使用独立极简提示词与桌面工具面，不沿用主聊天提示词。
    pub dive: bool,
    /// Pending inquiry turn settled by this new user round.
    pub inquiry_turn_id: Option<String>,
    /// Local UI attachments retain their original data URL until the shared
    /// runtime persists them into the workspace attachment store.
    pub attachments: Vec<NativeChatAttachment>,
}

#[derive(Debug, Clone)]
pub struct NativeChatAttachment {
    pub name: String,
    pub content: String,
    pub content_type: String,
}

#[derive(Debug, Clone)]
pub struct NativeSession {
    pub goal: NativeGoal,
    pub id: String,
    pub title: String,
    pub updated_at: f64,
    pub agent_id: Option<String>,
    pub workspace_id: Option<String>,
    pub workspace_name: String,
    pub workspace_color: String,
    /// The thread's workspace binding no longer exists and no recorded folder
    /// can put it back, so a restore has to ask the reader for a folder first.
    /// Only archive pages project this; a live catalogue row never needs it.
    pub workspace_orphaned: bool,
    pub consumed_tokens: i64,
    pub tool_calls: i64,
    pub model_request_count: i64,
    pub quota_used: i64,
    pub runtime_status: String,
    /// Unix seconds at which the thread's last turn settled, `0.0` while it is
    /// live or unknown. The status alone cannot say whether a settled mark is
    /// still news; the front end compares this with its own clock.
    pub runtime_ended_at: f64,
    pub locked: bool,
    pub reasoning_effort: String,
    /// Thread model override (workspace meta). `None` means the thread follows
    /// the agent configuration.
    pub session_model_name: Option<String>,
    /// Remote origin of the thread (`cloud` / `device:<id>`), from the
    /// session row's `spawned_by`; `None` for locally created threads.
    pub origin: Option<String>,
    /// A thread that has never admitted a durable user turn, i.e. safe to reuse
    /// as the "new thread" target. Derived from durable history rather than the
    /// process-local monitor stats, which read as zero for every thread this
    /// process has never watched and so misclassified old threads as drafts.
    pub draft: bool,
}

/// One bounded page of archived threads plus the paging envelope the settings
/// page renders. `pages` is derived here so the UI never has to mirror the
/// server-side page size.
#[derive(Debug, Clone, Default)]
pub struct ArchivedThreadPage {
    pub items: Vec<NativeSession>,
    pub total: i64,
    pub page: i64,
    pub pages: i64,
}

/// Where a restored thread landed.
///
/// Archiving a workspace removes its row but keeps the folder in a snapshot. A
/// restore therefore may have to re-create that workspace (or attach the thread
/// to a live one) before the thread can show up in the sidebar again. The UI
/// reads these flags to tell the reader what actually happened.
#[derive(Debug, Clone, Default)]
pub struct RestoredSession {
    pub workspace_id: String,
    pub workspace_name: String,
    /// The thread was attached to a different workspace than the one it was
    /// archived with (the old binding no longer exists).
    pub rebound: bool,
    /// The workspace row itself was re-created for this restore.
    pub workspace_restored: bool,
}

/// One bounded thread-open snapshot. `change_cursor` is the history page's
/// transactional waterline, captured before reading its rows. A watcher can
/// replay every later commit without a separate cursor read.
#[derive(Debug, Clone)]
pub struct NativeChatSnapshot {
    pub session: NativeSession,
    pub turns: Vec<NativeChatTurn>,
    /// Exclusive user-round cursor of the oldest retained card. The frontend
    /// uses it to request the next older bounded page when the user reaches
    /// the top of the transcript.
    pub history_before: Option<i64>,
    /// Whether there are older user rounds beyond `history_before`.
    pub history_has_more: bool,
    pub change_cursor: i64,
}

/// A short lived, bounded projection cache for thread switching.  The
/// observer still replays changes from `change_cursor`, so this cache is only
/// a fast first paint and never the source of truth.
#[derive(Debug, Clone)]
struct CachedNativeChatSnapshot {
    snapshot: NativeChatSnapshot,
    cached_at: Instant,
}

const CHAT_SNAPSHOT_CACHE_LIMIT: usize = 8;
const CHAT_SNAPSHOT_CACHE_TTL: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq)]
pub struct NativeMessage {
    pub turn_id: String,
    pub text: String,
    pub mine: bool,
    pub created_at: f64,
    pub state: String,
    pub stats_status: String,
    pub user_round: i64,
    pub stats: NativeMessageStats,
    pub attachments: Vec<NativeMessageAttachment>,
}

/// Bounded attachment card for a user message: enough to render a thumbnail
/// or file row and to open the stored file from the workspace.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NativeMessageAttachment {
    pub name: String,
    pub content_type: String,
    pub public_path: String,
}

/// Compact, bounded tool-call presentation for native frontends. The raw
/// durable payload remains in storage; this projection contains only the
/// fields needed to render the collapsed row and its local detail view.
#[derive(Debug, Clone, PartialEq)]
pub struct NativeWorkflowEntry {
    pub id: String,
    pub title: String,
    pub preview: String,
    pub detail: String,
    /// Bounded, chronological output preview for command tools.
    pub command_output: String,
    /// Working directory, exit status and stdin details for command tools.
    pub command_meta: String,
    pub state: String,
    /// Model round that issued this call, from the event payload. Zero when the
    /// adapter did not record one (fixtures, legacy rows).
    pub round: i32,
    pub tokens: String,
    pub duration: String,
    /// Pre-formatted line count of a read call ("142 行" / "120/676 行"); empty
    /// for every tool that does not return file lines.
    pub read_lines: String,
    pub sections: Vec<NativeWorkflowSection>,
    /// Structured file diffs for the timeline patch card; empty for every tool
    /// that does not change files.
    pub patch_files: Vec<NativePatchFile>,
}

/// The name a child row shows: the model-given name, the persisted title, then
/// the legacy label. The runtime resolves placeholder titles to the task, so
/// an empty result here means the card simply has nothing recognisable yet.
fn card_title(payload: &Value) -> String {
    [
        payload.get("title"),
        payload.get("label"),
        payload.get("spawn_label"),
    ]
    .into_iter()
    .flatten()
    .filter_map(Value::as_str)
    .map(str::trim)
    .find(|value| !value.is_empty())
    .unwrap_or("子智能体")
    .to_string()
}

/// The model that actually served the child's requests.
fn card_model(payload: &Value) -> String {
    [payload.get("model"), payload.get("model_name")]
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::trim)
        .find(|value| !value.is_empty())
        .unwrap_or_default()
        .to_string()
}

/// Subagent quota follows the same rule as the assistant bubble: the account
/// debit and the run's own model requests are both real usage, and an exempt
/// run (the local desktop owner is an admin, virtual replay never bills) has a
/// zero debit. Reading only the debit showed every such child as zero quota.
fn card_credits(metrics: &Value, item: Option<&Value>) -> i64 {
    if let Some(credits) = metrics.get("credits").and_then(Value::as_i64) {
        return credits.max(0);
    }
    let read = |key: &str| {
        metrics
            .get(key)
            .and_then(Value::as_i64)
            .or_else(|| item.and_then(|item| item.get(key)).and_then(Value::as_i64))
            .unwrap_or(0)
            .max(0)
    };
    read("account_credits_consumed").max(read("model_request_count"))
}

/// One child run of a parent turn, projected from the parent thread log's
/// `subagent_run` item. The card carries identity, live status and counters
/// only; the child thread itself is loaded separately for the detail view.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NativeSubagentCard {
    pub item_id: String,
    /// The child session; the detail view loads its turns directly.
    pub session_id: String,
    pub run_id: String,
    pub title: String,
    /// The model that actually served the child's requests. Empty only while
    /// no request has been dispatched and no model was requested at spawn.
    pub model: String,
    pub status: String,
    pub terminal: bool,
    pub failed: bool,
    pub latest_message: String,
    pub error_message: String,
    pub can_terminate: bool,
    pub tool_calls: i64,
    pub model_requests: i64,
    pub context_tokens: i64,
    pub credits: i64,
    /// Wall-clock epoch seconds; zero when the payload never reported one.
    pub started_at: f64,
    pub finished_at: f64,
    /// The run's own duration, authoritative once the child finished.
    pub elapsed_s: f64,
    /// Context window size; zero when the child never reported it.
    pub max_context: i64,
}

impl NativeSubagentCard {
    /// Project one card out of a `subagent_run` item payload. `payload` is the
    /// durable item payload with the child runtime under `runtime`; missing
    /// fields degrade to defaults instead of failing the whole turn.
    pub fn from_payload(payload: &Value) -> Option<Self> {
        let runtime = payload.get("runtime").unwrap_or(&Value::Null);
        let session_id = runtime["session_id"]
            .as_str()
            .unwrap_or_default()
            .trim()
            .to_string();
        if session_id.is_empty() {
            return None;
        }
        let metrics = &runtime["metrics"];
        Some(Self {
            item_id: payload["item_id"].as_str().unwrap_or_default().to_string(),
            session_id,
            run_id: runtime["run_id"].as_str().unwrap_or_default().to_string(),
            title: card_title(runtime),
            model: card_model(runtime),
            status: runtime["status"].as_str().unwrap_or_default().to_string(),
            terminal: runtime["terminal"].as_bool().unwrap_or(false),
            failed: runtime["failed"].as_bool().unwrap_or(false),
            latest_message: runtime["latest_message"]
                .as_str()
                .unwrap_or_default()
                .to_string(),
            error_message: runtime["error_message"]
                .as_str()
                .unwrap_or_default()
                .to_string(),
            can_terminate: runtime["can_terminate"].as_bool().unwrap_or(false),
            tool_calls: metrics["tool_calls"].as_i64().unwrap_or(0),
            model_requests: metrics["model_request_count"].as_i64().unwrap_or(0),
            context_tokens: metrics["context_tokens"].as_i64().unwrap_or(0),
            credits: card_credits(metrics, None),
            started_at: runtime["started_time"].as_f64().unwrap_or(0.0),
            finished_at: runtime["finished_time"].as_f64().unwrap_or(0.0),
            elapsed_s: runtime["elapsed_s"].as_f64().unwrap_or(0.0),
            max_context: metrics["max_context"].as_i64().unwrap_or(0),
        })
    }

    /// Whether the child has run to an end the card can settle on.
    pub fn is_running(&self) -> bool {
        !self.terminal && !matches!(self.status.as_str(), "closed" | "cancelled" | "canceled")
    }

    /// Project one card out of a live `subagent_dispatch_item_update` payload.
    /// The dispatch item is flat (the durable card nests the same fields under
    /// `runtime`), so it uses its own mapping but degrades the same way: an
    /// item without a child session is not renderable.
    pub fn from_dispatch_item(payload: &Value) -> Option<Self> {
        let session_id = payload["session_id"]
            .as_str()
            .unwrap_or_default()
            .trim()
            .to_string();
        if session_id.is_empty() {
            return None;
        }
        let state = &payload["agent_state"];
        let status = payload["status"]
            .as_str()
            .or_else(|| state["status"].as_str())
            .unwrap_or_default()
            .to_string();
        let failed = payload["failed"].as_bool().unwrap_or(false)
            || matches!(status.as_str(), "failed" | "error");
        let error_message = payload["error_message"]
            .as_str()
            .or_else(|| payload["error"].as_str())
            .unwrap_or_default()
            .to_string();
        let latest_message = payload["latest_message"]
            .as_str()
            .or_else(|| payload["result_preview"].as_str())
            .or_else(|| state["message"].as_str())
            .unwrap_or_default()
            .to_string();
        let metrics = &payload["metrics"];
        Some(Self {
            item_id: payload["item_id"].as_str().unwrap_or_default().to_string(),
            session_id,
            run_id: payload["run_id"].as_str().unwrap_or_default().to_string(),
            title: card_title(payload),
            model: card_model(payload),
            status,
            terminal: payload["terminal"].as_bool().unwrap_or(false),
            failed,
            latest_message,
            error_message,
            can_terminate: payload["can_terminate"].as_bool().unwrap_or(false),
            tool_calls: metrics["tool_calls"]
                .as_i64()
                .or_else(|| payload["tool_calls"].as_i64())
                .unwrap_or(0),
            model_requests: metrics["model_request_count"]
                .as_i64()
                .or_else(|| payload["model_request_count"].as_i64())
                .unwrap_or(0),
            context_tokens: metrics["context_tokens"].as_i64().unwrap_or(0),
            credits: card_credits(metrics, Some(payload)),
            started_at: payload["started_time"]
                .as_f64()
                .or_else(|| metrics["started_time"].as_f64())
                .unwrap_or(0.0),
            finished_at: payload["finished_time"]
                .as_f64()
                .or_else(|| metrics["finished_time"].as_f64())
                .unwrap_or(0.0),
            elapsed_s: payload["elapsed_s"]
                .as_f64()
                .or_else(|| metrics["elapsed_s"].as_f64())
                .unwrap_or(0.0),
            max_context: metrics["max_context"]
                .as_i64()
                .or_else(|| payload["max_context"].as_i64())
                .unwrap_or(0),
        })
    }
}

/// One file of a bounded patch projection (§7.4). Line numbers stay as strings
/// because a pending preview has none.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NativePatchFile {
    pub path: String,
    pub action: String,
    pub added: String,
    pub deleted: String,
    pub lines: Vec<NativePatchLine>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct NativePatchLine {
    pub text: String,
    pub kind: String,
    pub number: String,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct NativeWorkflowSection {
    pub title: String,
    pub meta: String,
    pub kind: String,
    pub lines: Vec<NativeWorkflowLine>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct NativeWorkflowLine {
    pub ratio: f32,
    pub text: String,
    pub kind: String,
    pub number: String,
}

pub struct NativeDesktop {
    runtime: Arc<Runtime>,
    desktop: DesktopRuntime,
    settings_lock: std::sync::Mutex<()>,
    instance_id: String,
    /// 本进程的实例存活文件；别的本地实例据此立即回收崩溃残留的租约，
    /// 不必等满 15 秒 TTL。认领失败时为 None，行为退回原来的 TTL 兜底。
    _instance_guard: Option<InstanceGuard>,
    /// 实例存活文件目录（`<home>/data/instances`）。
    instance_dir: std::path::PathBuf,
    open_threads: Arc<Mutex<HashMap<String, u64>>>,
    /// Recent thread headers are reused when the user switches away and back.
    /// Keeping this on the façade avoids a second HDD history decode while the
    /// durable observer catches up from the saved cursor.
    chat_snapshot_cache: Arc<Mutex<HashMap<String, CachedNativeChatSnapshot>>>,
    /// Every local selection/use bumps this counter. Delayed selection cleanup
    /// captures a value and only releases a lease if nobody returned to that
    /// thread in the meantime.
    lease_activity: Arc<Mutex<HashMap<String, u64>>>,
    /// Monotonic source for activity generations. Keeping this separate from
    /// the bounded per-open map prevents a delayed close from matching a
    /// reopened thread merely because its old entry was removed and recreated.
    lease_generation: Arc<AtomicU64>,
    /// Last successful ownership confirmation. Reopening a thread during this
    /// short healthy interval is pure in-memory work; after it expires we
    /// verify the fencing token before trusting the cached projection.
    lease_confirmed: Arc<Mutex<HashMap<String, SystemTime>>>,
    /// Close requests issued while a model run is still active are deferred;
    /// dropping the UI lease at that boundary made A -> B -> A fail because
    /// the runtime execution lock correctly prevented a new owner.
    lease_reapers: Arc<Mutex<HashMap<String, u64>>>,
    /// Serializes short local lease transitions. SQLite's fencing protects
    /// processes; this prevents an opener and a delayed local reaper from
    /// observing and then independently mutating the same in-memory token.
    lease_operations: Arc<Mutex<()>>,
    /// Only submitted local turns keep a lease alive. A selected idle thread
    /// is a read-only view and must not wake an old disk every few seconds.
    lease_heartbeat: Arc<(Mutex<LeaseHeartbeatState>, Condvar)>,
    /// Online self-update state machine (check / download / apply). The
    /// download worker shares the progress counter through this handle.
    update: Arc<Mutex<update::UpdateState>>,
    /// Tool approvals waiting for this window's answer. Handles are scoped to
    /// the turn that registered them and dropped when it settles.
    approvals: Arc<approvals::NativeApprovals>,
    /// Whether the attached UI renders the approval card. A facade without
    /// one (the phone shell) must keep the engine's deny-only behavior rather
    /// than leave a turn waiting for an answer nobody can give.
    approval_ui: AtomicBool,
}

#[derive(Clone, Copy)]
struct ActiveThreadLease {
    fencing_token: u64,
    holders: usize,
}

/// 一个用户当前仍在途的线程集合，与归档门禁共用同一规则
/// （`ThreadRuntime::live_work_sessions`）。目录投影用它把持久缓存里残留的
/// running/queued/waiting 收敛成「已中断」，否则侧栏会把崩溃过的线程永久画成
/// 运行中，归档按钮一直灰着。
#[derive(Default)]
struct LiveWork {
    sessions: HashSet<String>,
    /// 轮次已结束但仍有后台命令或子智能体在跑的线程。它们不算前台在途，
    /// 但线程状态必须继续显示运行中。
    background: HashSet<String>,
}

impl LiveWork {
    fn contains(&self, session_id: &str) -> bool {
        self.sessions.contains(session_id.trim())
    }

    fn has_background(&self, session_id: &str) -> bool {
        self.background.contains(session_id.trim())
    }
}

/// Workspace rows plus the delete-time snapshots that still explain archived
/// threads' bindings. Display data reads both; existence questions read `live`
/// only, because a snapshot means the workspace row is gone.
pub(crate) struct WorkspaceLookup {
    live: HashMap<String, wunder_server::storage::WorkspaceRecord>,
    removed: HashMap<String, wunder_server::storage::RemovedWorkspaceRecord>,
}

impl WorkspaceLookup {
    fn live(&self, workspace_id: &str) -> Option<&wunder_server::storage::WorkspaceRecord> {
        self.live.get(workspace_id)
    }

    fn removed(
        &self,
        workspace_id: &str,
    ) -> Option<&wunder_server::storage::RemovedWorkspaceRecord> {
        self.removed.get(workspace_id)
    }

    /// The binding no longer resolves to a workspace row.
    pub(crate) fn is_removed(&self, workspace_id: &str) -> bool {
        !workspace_id.trim().is_empty() && !self.live.contains_key(workspace_id.trim())
    }

    fn name(&self, workspace_id: &str) -> String {
        self.live(workspace_id)
            .map(|record| record.name.clone())
            .or_else(|| self.removed(workspace_id).map(|record| record.name.clone()))
            .unwrap_or_default()
    }

    fn color(&self, workspace_id: &str) -> String {
        self.live(workspace_id)
            .map(|record| record.color.clone())
            .or_else(|| {
                self.removed(workspace_id)
                    .map(|record| record.color.clone())
            })
            .unwrap_or_default()
    }
}

/// 线程是否停在问询面板上等用户回答。执行头是权威的实时投影，但重启后可能
/// 只是 `idle`/`not_loaded` 这类 transport 占位词；那时回退到最新持久轮次的
/// 状态。审批等待不算在内：挂起的审批仍由执行器持有这一轮。
fn thread_waits_for_input(tail: &wunder_server::storage::ThreadTurnTail) -> bool {
    let head = tail
        .runtime_head
        .as_ref()
        .map(|head| head.runtime_status.trim().to_ascii_lowercase())
        .filter(|status| {
            !status.is_empty()
                && !matches!(
                    status.as_str(),
                    "idle" | "ready" | "not_loaded" | "paused" | "none"
                )
        });
    let status = head
        .as_deref()
        .unwrap_or_else(|| tail.turn_status.trim())
        .to_ascii_lowercase();
    matches!(
        status.as_str(),
        "waiting_input" | "waiting_user_input" | "needs_input"
    )
}

#[derive(Default)]
struct LeaseHeartbeatState {
    active: HashMap<String, ActiveThreadLease>,
    stopping: bool,
}

/// Keeps one durable open-thread lease alive until the native stream has
/// accepted, run and settled its request. The stream task owns this guard, so
/// navigating away only detaches the UI subscriber; it never drops custody
/// while a queued or running request still needs it.
pub(super) struct ThreadLeaseHeartbeat {
    session_id: String,
    fencing_token: u64,
    state: Arc<(Mutex<LeaseHeartbeatState>, Condvar)>,
}

impl Drop for ThreadLeaseHeartbeat {
    fn drop(&mut self) {
        let (lock, wake) = &*self.state;
        if let Ok(mut state) = lock.lock() {
            let remove = match state.active.get_mut(&self.session_id) {
                Some(active) if active.fencing_token == self.fencing_token => {
                    active.holders = active.holders.saturating_sub(1);
                    active.holders == 0
                }
                _ => false,
            };
            if remove {
                state.active.remove(&self.session_id);
            }
            wake.notify_all();
        }
    }
}

/// 结算上一进程崩在中间、仍在执行的线程：标中断那一轮、释放 120 秒 TTL
/// 的执行锁、收敛监视状态。
///
/// 执行锁不清的话，这段时间里打开线程一律回 Busy——这是唯一必须赶在用户
/// 操作之前完成的收尾。锁行只出现在真正执行过的线程上，数量由崩溃瞬间的
/// 并发决定（通常 0～2 条），所以留在启动路径上几乎不花时间。
///
/// 只动“没人正在用”的线程：命令行等其它本地客户端仍在执行时一定持有自己
/// 的打开租约，按租约让位；租约读不到时也宁可留给 TTL 兜底。
fn settle_restarted_executions(state: &wunder_server::state::AppState, user_id: &str) -> usize {
    let user = user_id.trim();
    if user.is_empty() {
        return 0;
    }
    let storage = &state.storage;
    let Ok(locks) = storage.list_session_locks_by_user(user) else {
        return 0;
    };
    let mut settled = 0usize;
    for lock in locks {
        let session = lock.session_id.trim().to_string();
        if session.is_empty() {
            continue;
        }
        match storage.get_thread_open_lease(&session, user) {
            Ok(Some(_)) => continue,
            Err(error) => {
                tracing::warn!(%error, session, "skip restarted thread settle: lease unreadable");
                continue;
            }
            Ok(None) => {}
        }
        if let Err(error) = state
            .thread_store
            .settle_orphaned_turns_for_restart(&session)
        {
            tracing::warn!(%error, session, "settle restarted thread failed");
            continue;
        }
        // 还有待派发任务会继续执行：保留执行锁与监视状态，别把它画成已停止。
        let tails = state
            .storage
            .thread_turn_tails(user, std::slice::from_ref(&session))
            .unwrap_or_default();
        let still_active = tails
            .get(&session)
            .map(|tail| matches!(tail.turn_status.as_str(), "accepted" | "queued" | "running"))
            .unwrap_or(false);
        if still_active {
            continue;
        }
        // 线程已无活跃轮次：残留的执行锁只可能属于已退出的上一进程。
        if let Err(error) = storage.force_release_session_lock(&session) {
            tracing::warn!(%error, session, "release orphaned session lock failed");
            continue;
        }
        if state.monitor.settle_restarted_session(&session) {
            settled += 1;
        }
    }
    settled
}

/// 启动收尾的后台部分：上一进程留下的轮次、监视缓存与任务台账痕迹。
///
/// 它们只决定历史怎么显示（以及台账统计），不影响用户能不能操作，因此不占
/// 启动路径。逐条处理并在条目之间让出一段时间，避免和首屏自己的会话列表、
/// 个人概况查询抢同一块慢盘。
///
/// 结算一律走 `settle_thread_orphans`：它与受理共用同一把线程闸，且只在
/// 没有存活执行锁、轮次也已陈旧时动手，因此不会打断用户刚发出的新一轮。
async fn settle_restarted_state(state: Arc<wunder_server::state::AppState>, user_id: String) {
    let user = user_id.trim().to_string();
    if user.is_empty() {
        return;
    }
    // 任务台账会留下上一进程的 running 行：队列只领取 pending/retry，没有
    // 人会再收尾它们，归档门禁却会一直把它当成在途工作。
    let thread_runtime = state.kernel.thread_runtime.clone();
    match thread_runtime.settle_orphaned_running_tasks(&user).await {
        Ok(0) => {}
        Ok(settled) => tracing::info!(settled, "settled orphaned running task rows"),
        Err(error) => tracing::warn!(%error, "settle orphaned running task rows failed"),
    }
    let records = state.monitor.load_records_by_user(
        &user,
        // `waiting` 是停在问询/审批上的运行态：上一进程消失后它同样没有
        // 执行器，不收敛就会一直显示「等待回答」并挡住归档。
        Some(&["running", "cancelling", "queued", "waiting"]),
        None,
        128,
    );
    let mut seen: HashSet<String> = HashSet::new();
    for payload in &records {
        let Some(session_id) = payload.get("session_id").and_then(Value::as_str) else {
            continue;
        };
        let session_id = session_id.trim();
        if session_id.is_empty() || !seen.insert(session_id.to_string()) {
            continue;
        }
        // 用户已经在跑这个线程：残留状态归新一轮所有，不能再结算。
        if thread_runtime.has_local_execution(session_id) {
            continue;
        }
        if let Err(error) = thread_runtime.settle_thread_orphans(session_id).await {
            tracing::warn!(%error, session_id, "settle restarted thread failed");
        }
        state.monitor.settle_restarted_session(session_id);
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
}

impl NativeDesktop {
    pub fn start() -> Result<Self> {
        Self::start_with_args(DesktopArgs::native_defaults())
    }

    /// Headless scheduled-job tick used by 安卓版's `:background` process.
    /// Skips the cron loop, thread recovery, cloud probe and interlink so the
    /// tick cannot settle or duplicate work owned by the UI process.
    pub fn start_background() -> Result<Self> {
        let mut args = DesktopArgs::native_defaults();
        args.background_runtime = true;
        Self::start_with_args(args)
    }

    pub fn start_with_args(mut args: DesktopArgs) -> Result<Self> {
        wunder_server::rustls_provider::install_process_default_provider();
        args.native_runtime = true;
        let runtime = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                // 桌面版常驻在老机器上；休眠恢复时多个到期任务会被同时唤醒，
                // 固定 8 线程只会放大 CPU 竞争与 32 位进程的栈地址占用。
                .worker_threads(wunder_server::runtime_tuning::available_parallelism().min(4))
                .enable_all()
                .build()?,
        );
        wunder_server::cloud::shared().set_client_kind(if cfg!(target_os = "android") {
            "android"
        } else {
            "desktop"
        });
        let desktop = runtime.block_on(DesktopRuntime::init(&args))?;
        if !args.background_runtime {
            // Startup self-healing probe: refresh the session, re-synthesize
            // the cloud models and fire one heartbeat in the background.
            //
            // 它内部要先抢 `config/cloud.session.lock`（命令行同时在线、上一
            // 进程没退净时会等），超时预算 8 秒。放在启动关键路径上，工作台会
            // 一直停在「正在准备本地运行环境…」；探针体本身只写连接状态，因此
            // 整体挪到后台，未登录时也照旧只做一次 adopt 尝试。
            {
                let state = Arc::clone(&desktop.state);
                runtime.spawn(async move {
                    state.cloud.startup_probe(&state.config_store).await;
                });
            }
            // Interlink tunnel (互通方案 I9): one shared client per process. A
            // no-session start stays a cheap poller; the loop picks up the
            // session after a later login on its own. `start` takes a blocking
            // lock, so it must run outside the async executor's worker threads.
            {
                let state = Arc::clone(&desktop.state);
                let user_id = desktop.user_id.clone();
                // Interlink startup may take a blocking lock while it restores
                // its durable ledger. Do not wait for it before returning the
                // native desktop handle: the UI can render immediately and the
                // tunnel publishes its state asynchronously when ready.
                runtime.spawn(async move {
                    let _ = tokio::task::spawn_blocking(move || {
                        wunder_server::interlink::client::start_with_options(
                            state,
                            wunder_server::interlink::client::InterlinkLocalOptions {
                                local_user_id: user_id,
                                workspace_id: None,
                                session_base_dir: wunder_server::cloud::session::wunder_home_dir(),
                            },
                        );
                    })
                    .await;
                });
            }
        }
        let instance_id = uuid::Uuid::new_v4().simple().to_string();
        // 实例存活文件：进程崩溃或被强杀时，内核会释放这把锁，另一个实例
        // 打开同一线程时就能立即判断“持有者已经死了”，直接回收租约。
        let instance_dir = desktop.wunder_home.join("data").join("instances");
        let instance_guard = match InstanceGuard::claim(&instance_dir, &instance_id) {
            Ok(guard) => {
                // 后台命令等跨重启记录用它标注归属；命令行启动时据此跳过
                // 桌面版仍在跟踪的记录。没有存活文件就无法判活，宁可不标。
                wunder_server::instance_liveness::set_current_instance(&instance_id);
                Some(guard)
            }
            Err(error) => {
                tracing::warn!(%error, "claim instance liveness file failed");
                None
            }
        };
        // 本地进程重启后，上一进程来不及收尾的运行痕迹会残留在监视缓存
        // 与受理表里；启动时收敛一次，避免线程目录和已停止的线程永久
        // 显示“运行中”。A background tick must never settle turns owned by
        // the live UI process.
        //
        // 安装版与开发版可能指向同一个 ~/.wunder：它们各自持有实例存活文件。
        // 只要还有另一个桌面实例活着，这些“残留”其实是它的在途工作——清租约
        // 会把别人的轮次结算成中断（显示「已停止」），结算任务行也会抢走它
        // 的后台任务。清扫只对“没有其它活实例”的启动生效。
        let another_desktop_alive =
            instance_liveness::any_other_instance_alive(&instance_dir, &instance_id);
        if another_desktop_alive {
            tracing::info!("skip startup recovery: another desktop instance is alive");
        }
        if !args.background_runtime && !another_desktop_alive {
            // 启动关键路径上只做两件“不立刻做就会挡住用户”的事，各自都只是
            // 一两条 SQL；其余收尾只影响显示与统计，放到首屏之后后台慢慢做。
            //
            // 桌面版由单实例锁保证本机只有一个桌面进程，因此上一次崩溃/强杀
            // 留下的 desktop 打开租约必然是死的。不清扫时线程要等满 15 秒
            // TTL 才能重新打开，中间每一次点击都只回 THREAD_IN_USE。
            let mut stage_start = std::time::Instant::now();
            match desktop
                .state
                .storage
                .purge_thread_open_leases("desktop", &instance_id)
            {
                Ok(removed) if removed > 0 => {
                    tracing::info!(removed, "released stale desktop thread leases");
                }
                Ok(_) => {}
                Err(error) => tracing::warn!(%error, "purge stale thread leases failed"),
            }
            wunder_server::startup_probe::point(
                "desktop:purge_thread_leases",
                stage_start.elapsed().as_secs_f64() * 1000.0,
            );
            // 崩溃留下的执行锁有 120 秒 TTL：不清的话这段时间内打开线程一律
            // 回 Busy。锁行只会出现在真正执行过的线程上，通常 0～2 条。
            stage_start = std::time::Instant::now();
            let settled = settle_restarted_executions(&desktop.state, &desktop.user_id);
            if settled > 0 {
                tracing::info!(settled, "settled restarted thread status");
            }
            wunder_server::startup_probe::point(
                "desktop:settle_restarted_executions",
                stage_start.elapsed().as_secs_f64() * 1000.0,
            );
            // 监视缓存里成批的 running/queued/waiting 残留只决定历史怎么显示，
            // 与用户能不能操作无关；老机器上逐条收敛要摸很多次慢盘，因此整体
            // 交给首屏之后的后台。结算走与受理共用线程闸的安全路径。
            {
                let state = Arc::clone(&desktop.state);
                let user_id = desktop.user_id.clone();
                runtime.spawn(async move {
                    settle_restarted_state(state, user_id).await;
                });
            }
            // 崩溃留下的执行锁有 120 秒 TTL：启动瞬间它仍算“存活”，后台的
            // 孤儿结算会跳过这类任务。锁过期后再补一次结算，避免任务行永远
            // 停在 running（归档门禁会一直把它当成在途工作）。活着的实例
            // 仍由 has_live_session_lock 保护，不会被误结算。
            {
                let thread_runtime = desktop.state.kernel.thread_runtime.clone();
                let user_id = desktop.user_id.clone();
                runtime.spawn(async move {
                    tokio::time::sleep(Duration::from_secs(150)).await;
                    match thread_runtime.settle_orphaned_running_tasks(&user_id).await {
                        Ok(settled) if settled > 0 => {
                            tracing::info!(settled, "settled orphaned task rows after lock expiry");
                        }
                        Ok(_) => {}
                        Err(error) => {
                            tracing::warn!(%error, "resettle orphaned task rows failed")
                        }
                    }
                });
            }
            // 后台命令的会话记录写在 MetaStore：沙盒会话跨重启后重新挂
            // observer，本地会话结算为失联并通知一次。
            {
                let state = Arc::clone(&desktop.state);
                let background_instance_dir = instance_dir.clone();
                runtime.spawn(async move {
                    match wunder_server::startup::recover_background_commands(
                        state,
                        Some(background_instance_dir),
                    )
                    .await
                    {
                        Ok(0) => {}
                        Ok(recovered) => {
                            tracing::info!(recovered, "recovered background command sessions")
                        }
                        Err(error) => {
                            tracing::warn!(%error, "recover background command sessions failed")
                        }
                    }
                });
            }
        }
        let open_threads: Arc<Mutex<HashMap<String, u64>>> = Arc::new(Mutex::new(HashMap::new()));
        let chat_snapshot_cache = Arc::new(Mutex::new(HashMap::new()));
        let lease_activity = Arc::new(Mutex::new(HashMap::new()));
        let lease_generation = Arc::new(AtomicU64::new(0));
        let lease_confirmed = Arc::new(Mutex::new(HashMap::new()));
        let lease_reapers = Arc::new(Mutex::new(HashMap::new()));
        let lease_operations = Arc::new(Mutex::new(()));
        let lease_heartbeat =
            Arc::new((Mutex::new(LeaseHeartbeatState::default()), Condvar::new()));
        let heartbeat_threads = Arc::clone(&open_threads);
        let heartbeat_confirmed = Arc::clone(&lease_confirmed);
        let heartbeat_operations = Arc::clone(&lease_operations);
        let heartbeat_state = Arc::clone(&lease_heartbeat);
        let heartbeat_storage = Arc::clone(&desktop.state.storage);
        let heartbeat_instance = instance_id.clone();
        thread::Builder::new()
            .name("wunder-desktop-thread-lease".into())
            .spawn(move || {
                let (heartbeat_lock, heartbeat_wake) = &*heartbeat_state;
                loop {
                    // Every locally opened thread owns its cross-process
                    // lease for as long as it stays open, not only while a
                    // local stream is pumped. An idle selected thread used to
                    // let the durable lease expire after fifteen seconds; a
                    // background goal round then held the execution lock and
                    // the next stop/pause could neither renew nor re-acquire
                    // the lease, surfacing THREAD_IN_USE on the stop button.
                    let mut state = match heartbeat_lock.lock() {
                        Ok(state) => state,
                        Err(_) => return,
                    };
                    // Re-read the open set on every wake: a notify carries no
                    // payload, so a cached emptiness would keep us asleep
                    // after the first thread is opened.
                    while state.active.is_empty() && !state.stopping {
                        let no_open_threads = heartbeat_threads
                            .lock()
                            .map(|set| set.is_empty())
                            .unwrap_or(true);
                        if !no_open_threads {
                            break;
                        }
                        state = match heartbeat_wake.wait(state) {
                            Ok(state) => state,
                            Err(_) => return,
                        };
                    }
                    if state.stopping {
                        return;
                    }
                    let (state, _) =
                        match heartbeat_wake.wait_timeout(state, LOCAL_THREAD_LEASE_HEARTBEAT) {
                            Ok(wait) => wait,
                            Err(_) => return,
                        };
                    if state.stopping {
                        return;
                    }
                    drop(state);
                    let sessions = heartbeat_threads
                        .lock()
                        .map(|set| {
                            set.iter()
                                .map(|(session, token)| (session.clone(), *token))
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default();
                    for (session, token) in sessions {
                        // The SQLite write runs outside the operation lock so a
                        // slow disk never stalls a UI-side lease transition.
                        // Confirmation is published under the lock only if the
                        // fencing token is still current, so a close/reopen
                        // transition still retires this snapshot.
                        let touched_at = SystemTime::now();
                        if !heartbeat_storage
                            .touch_thread_open_lease(
                                &session,
                                &heartbeat_instance,
                                token,
                                LOCAL_THREAD_LEASE_TTL.as_secs_f64(),
                            )
                            .unwrap_or(false)
                        {
                            continue;
                        }
                        let Ok(_operation) = heartbeat_operations.lock() else {
                            continue;
                        };
                        let current = heartbeat_threads
                            .lock()
                            .map(|set| set.get(&session).copied())
                            .unwrap_or(None);
                        if current != Some(token) {
                            continue;
                        }
                        if let Ok(mut confirmed) = heartbeat_confirmed.lock() {
                            confirmed.insert(session, touched_at);
                        }
                    }
                }
            })
            .ok();
        let desktop = Self {
            runtime,
            desktop,
            settings_lock: std::sync::Mutex::new(()),
            instance_id,
            _instance_guard: instance_guard,
            instance_dir,
            open_threads,
            chat_snapshot_cache,
            lease_activity,
            lease_generation,
            lease_confirmed,
            lease_reapers,
            lease_operations,
            lease_heartbeat,
            update: Arc::new(Mutex::new(update::UpdateState::new())),
            approvals: Arc::new(approvals::NativeApprovals::default()),
            approval_ui: AtomicBool::new(false),
        };
        // Rotation leftovers from a previous update must go before any UI
        // binding reads the update state; cheap local file operations only.
        desktop.update_cleanup();
        Ok(desktop)
    }

    /// 打开线程成功后顺手结算崩溃孤儿受理（无存活锁与任务的非终态受理落
    /// interrupted）。结算失败不阻断打开：下一次打开或提交仍会重试，
    /// accept 事务内也有同一结算兜底。
    fn settle_orphans_best_effort(&self, session_id: &str) {
        if let Err(error) = self.runtime.block_on(
            self.desktop
                .state
                .kernel
                .thread_runtime
                .settle_thread_orphans(session_id),
        ) {
            tracing::warn!(%error, session_id, "settle orphaned turns failed");
        }
    }

    fn ensure_thread_open(&self, session_id: &str) -> Result<()> {
        let session_id = session_id.trim();
        anyhow::ensure!(!session_id.is_empty(), "线程不存在");
        // Keep every local transition of one fencing token ordered. Without
        // this an old idle reaper can race a second opener after both have
        // inspected the same token, then drop the lease the opener returned.
        let _operation = self
            .lease_operations
            .lock()
            .map_err(|_| anyhow!("thread lease operation unavailable"))?;
        let existing = self
            .open_threads
            .lock()
            .map_err(|_| anyhow!("thread lease state unavailable"))?
            .get(session_id)
            .copied();
        if let Some(fencing_token) = existing {
            let recently_confirmed = self
                .lease_confirmed
                .lock()
                .ok()
                .and_then(|confirmed| confirmed.get(session_id).copied())
                // The durable lease expires after 15 seconds. Keep the local
                // fast path shorter and use wall time like SQLite: Android
                // monotonic time can stand still throughout deep sleep.
                .and_then(|confirmed| confirmed.elapsed().ok())
                .is_some_and(|elapsed| elapsed < LOCAL_THREAD_LEASE_CONFIRM_WINDOW);
            if recently_confirmed {
                // The heartbeat refreshes durable TTLs. Returning during its
                // healthy window avoids SQLite work on the interaction path.
                self.mark_thread_lease_used(session_id);
                return Ok(());
            }
            let touched_at = SystemTime::now();
            if self.state().storage.touch_thread_open_lease(
                session_id,
                &self.instance_id,
                fencing_token,
                LOCAL_THREAD_LEASE_TTL.as_secs_f64(),
            )? {
                if let Ok(mut confirmed) = self.lease_confirmed.lock() {
                    confirmed.insert(session_id.to_string(), touched_at);
                }
                self.mark_thread_lease_used(session_id);
                self.settle_orphans_best_effort(session_id);
                return Ok(());
            }
            let mut leases = self
                .open_threads
                .lock()
                .map_err(|_| anyhow!("thread lease state unavailable"))?;
            if leases.get(session_id).copied() == Some(fencing_token) {
                leases.remove(session_id);
            }
            if let Ok(mut confirmed) = self.lease_confirmed.lock() {
                confirmed.remove(session_id);
            }
            if let Ok(mut activity) = self.lease_activity.lock() {
                activity.remove(session_id);
            }
        }
        use wunder_server::storage::ThreadOpenLeaseStatus;
        // The lease is a write. Startup background work can hold the single
        // SQLite writer for a moment, and a first click that lands in that
        // window used to fail with a raw "database is locked" and no way back.
        // One short retry rides out a maintenance commit; a genuine second
        // owner still reports Busy immediately.
        let acquired_at = SystemTime::now();
        let mut status = None;
        for attempt in 0..3u32 {
            match self.state().storage.try_acquire_thread_open_lease(
                session_id,
                self.user_id(),
                &self.instance_id,
                "desktop",
                LOCAL_THREAD_LEASE_TTL.as_secs_f64(),
            ) {
                Ok(acquired) => {
                    status = Some(acquired);
                    break;
                }
                Err(error) if attempt < 2 && lease_error_is_transient(&error) => {
                    thread::sleep(Duration::from_millis(60 * u64::from(attempt + 1)));
                }
                Err(error) => return Err(error),
            }
        }
        let status = status.ok_or_else(|| anyhow!("线程租约获取失败"))?;
        let mut leases = self
            .open_threads
            .lock()
            .map_err(|_| anyhow!("thread lease state unavailable"))?;
        match status {
            ThreadOpenLeaseStatus::Acquired { fencing_token } => {
                leases.insert(session_id.to_string(), fencing_token);
                drop(leases);
                if let Ok(mut confirmed) = self.lease_confirmed.lock() {
                    confirmed.insert(session_id.to_string(), acquired_at);
                }
                self.mark_thread_lease_used(session_id);
                // Start (or keep) the durable heartbeat now that the open set
                // is non-empty; it otherwise waits on its condvar.
                self.wake_lease_heartbeat();
                self.settle_orphans_best_effort(session_id);
                Ok(())
            }
            ThreadOpenLeaseStatus::Busy => {
                // 持有者可能已经崩溃：实例存活文件能立刻给出结论，不必等
                // 15 秒 TTL。只回收“确认已死”的本地实例，无法判断时保持等待。
                if self.reclaim_dead_instance_lease(session_id) {
                    let retried = self.state().storage.try_acquire_thread_open_lease(
                        session_id,
                        self.user_id(),
                        &self.instance_id,
                        "desktop",
                        LOCAL_THREAD_LEASE_TTL.as_secs_f64(),
                    );
                    if let Ok(ThreadOpenLeaseStatus::Acquired { fencing_token }) = retried {
                        leases.insert(session_id.to_string(), fencing_token);
                        drop(leases);
                        if let Ok(mut confirmed) = self.lease_confirmed.lock() {
                            confirmed.insert(session_id.to_string(), acquired_at);
                        }
                        self.mark_thread_lease_used(session_id);
                        self.wake_lease_heartbeat();
                        self.settle_orphans_best_effort(session_id);
                        return Ok(());
                    }
                }
                Err(anyhow!(
                    "THREAD_IN_USE: 线程正在由{}打开或运行，可在该工作线程条目点击强制终止后重试",
                    self.describe_thread_owner(session_id)
                ))
            }
        }
    }

    /// 回收“持有者已死”的本地实例留下的线程租约。
    ///
    /// 只认 `desktop` / `cli` 两种本地客户端，并且只在实例存活文件明确报告
    /// 已死（锁可获取）时动手；文件不存在、无权限或其它错误都视为未知，
    /// 保持原来的 TTL 兜底，避免抢占可能还活着的实例。
    fn reclaim_dead_instance_lease(&self, session_id: &str) -> bool {
        let reclaimed = instance_liveness::reclaim_dead_thread_lease(
            self.state().storage.as_ref(),
            self.user_id(),
            session_id,
            &self.instance_dir,
            &self.instance_id,
        );
        if reclaimed {
            tracing::info!(session_id, "released thread lease of a dead local instance");
        }
        reclaimed
    }

    /// 线程打开租约的持有者，以及它是否还活着。
    ///
    /// `None` 表示租约属于本进程（或不存在）。前端用它把两种情况分开：
    /// 外部实例仍存活时显示强制终止入口；持有者已经消失时走自动回收，
    /// 不把短暂的 TTL 窗口误画成永久锁。
    pub fn thread_open_owner(&self, session_id: &str) -> Option<(String, Option<bool>)> {
        let lease = self
            .state()
            .storage
            .get_thread_open_lease(session_id, self.user_id())
            .ok()
            .flatten()?;
        if lease.owner_instance_id == self.instance_id {
            return None;
        }
        let kind = match lease.client_kind.as_str() {
            "cli" => "命令行实例",
            "desktop" => "另一个桌面版实例",
            _ => "其他实例",
        };
        let alive =
            instance_liveness::is_instance_alive(&self.instance_dir, &lease.owner_instance_id);
        Some((kind.to_string(), alive))
    }

    /// 给 THREAD_IN_USE 提示标明是哪种实例占着，帮助用户确认强制终止的目标。
    fn describe_thread_owner(&self, session_id: &str) -> &'static str {
        match self
            .state()
            .storage
            .get_thread_open_lease(session_id, self.user_id())
        {
            Ok(Some(lease)) if lease.client_kind == "cli" => "命令行实例",
            Ok(Some(lease)) if lease.client_kind == "desktop" => "另一个桌面版实例",
            _ => "其他实例",
        }
    }

    pub fn open_session(&self, session_id: &str) -> Result<()> {
        self.ensure_thread_open(session_id)
    }

    /// Control entry for stop and goal commands. A turn this very process is
    /// running stays stoppable even if the open lease lapsed meanwhile (system
    /// sleep, stalled heartbeat): the execution lock this process holds keeps
    /// every foreign instance out, so the fallback cannot fence someone
    /// else's work.
    fn ensure_thread_control(&self, session_id: &str) -> Result<()> {
        match self.ensure_thread_open(session_id) {
            Ok(()) => Ok(()),
            Err(error) => {
                if self
                    .state()
                    .kernel
                    .thread_runtime
                    .has_local_execution(session_id)
                {
                    Ok(())
                } else {
                    Err(error)
                }
            }
        }
    }

    fn wake_lease_heartbeat(&self) {
        let (_, wake) = &*self.lease_heartbeat;
        wake.notify_all();
    }

    fn hold_thread_lease_for_stream(
        &self,
        session_id: &str,
        fencing_token: u64,
    ) -> Result<ThreadLeaseHeartbeat> {
        let session_id = session_id.trim();
        anyhow::ensure!(!session_id.is_empty(), "线程不存在");
        let (lock, wake) = &*self.lease_heartbeat;
        let mut state = lock
            .lock()
            .map_err(|_| anyhow!("thread lease heartbeat unavailable"))?;
        anyhow::ensure!(!state.stopping, "线程运行时正在关闭");
        match state.active.get_mut(session_id) {
            Some(active) if active.fencing_token == fencing_token => {
                active.holders = active.holders.saturating_add(1);
            }
            Some(_) => return Err(anyhow!("THREAD_IN_USE")),
            None => {
                state.active.insert(
                    session_id.to_string(),
                    ActiveThreadLease {
                        fencing_token,
                        holders: 1,
                    },
                );
            }
        }
        wake.notify_all();
        Ok(ThreadLeaseHeartbeat {
            session_id: session_id.to_string(),
            fencing_token,
            state: Arc::clone(&self.lease_heartbeat),
        })
    }

    pub fn close_session(&self, session_id: &str) -> Result<()> {
        let session_id = session_id.trim();
        if session_id.is_empty() {
            return Ok(());
        }
        let _operation = self
            .lease_operations
            .lock()
            .map_err(|_| anyhow!("thread lease operation unavailable"))?;
        let fencing_token = self
            .open_threads
            .lock()
            .map_err(|_| anyhow!("thread lease state unavailable"))?
            .get(session_id)
            .copied();
        if let Some(fencing_token) = fencing_token {
            self.state().storage.release_thread_open_lease(
                session_id,
                &self.instance_id,
                fencing_token,
            )?;
            if let Ok(mut leases) = self.open_threads.lock() {
                if leases.get(session_id).copied() == Some(fencing_token) {
                    leases.remove(session_id);
                }
            }
            if let Ok(mut activity) = self.lease_activity.lock() {
                activity.remove(session_id);
            }
            if let Ok(mut confirmed) = self.lease_confirmed.lock() {
                confirmed.remove(session_id);
            }
        }
        Ok(())
    }

    /// Delay a navigation-originated release briefly. If the user switches
    /// A -> B -> A in that interval, A's activity generation changes and the
    /// stale B cleanup becomes a no-op instead of closing the newly selected
    /// thread underneath its observer.
    pub fn defer_close_session(self: &Arc<Self>, session_id: &str, grace: Duration) {
        let session_id = session_id.trim().to_string();
        if session_id.is_empty() {
            return;
        }
        let activity = self
            .lease_activity
            .lock()
            .ok()
            .and_then(|activity| activity.get(&session_id).copied());
        let Some(activity) = activity else {
            return;
        };
        let desktop = Arc::clone(self);
        thread::spawn(move || {
            thread::sleep(grace);
            let unchanged = desktop
                .lease_activity
                .lock()
                .map(|current| current.get(&session_id).copied() == Some(activity))
                .unwrap_or(false);
            if unchanged {
                desktop.close_session_when_idle(session_id, activity);
            }
        });
    }

    fn mark_thread_lease_used(&self, session_id: &str) {
        if let Ok(mut activity) = self.lease_activity.lock() {
            let next = self
                .lease_generation
                .fetch_add(1, Ordering::Relaxed)
                .wrapping_add(1);
            activity.insert(session_id.to_string(), next);
        }
    }

    fn close_session_when_idle(&self, session_id: String, activity: u64) {
        let should_start = self
            .lease_reapers
            .lock()
            .map(
                |mut reapers| match reapers.insert(session_id.clone(), activity) {
                    Some(previous) => previous != activity,
                    None => true,
                },
            )
            .unwrap_or(false);
        if !should_start {
            return;
        }
        let storage = self.state().storage.clone();
        let open_threads = self.open_threads.clone();
        let lease_activity = self.lease_activity.clone();
        let lease_confirmed = self.lease_confirmed.clone();
        let lease_heartbeat = self.lease_heartbeat.clone();
        let lease_reapers = self.lease_reapers.clone();
        let lease_operations = self.lease_operations.clone();
        let instance_id = self.instance_id.clone();
        let user_id = self.user_id().to_string();
        thread::spawn(move || {
            loop {
                let current_activity = lease_activity
                    .lock()
                    .ok()
                    .and_then(|current| current.get(&session_id).copied());
                let current_reaper = lease_reapers
                    .lock()
                    .ok()
                    .and_then(|current| current.get(&session_id).copied());
                if current_activity != Some(activity) || current_reaper != Some(activity) {
                    break;
                }
                let still_owned = open_threads
                    .lock()
                    .map(|leases| leases.get(&session_id).copied())
                    .unwrap_or(None);
                let Some(fencing_token) = still_owned else {
                    break;
                };
                // A submitted local stream owns the lease independently of
                // the UI selection. Queued turns do not have a session lock
                // yet, so do not release their fencing row while they wait
                // for the runtime scheduler.
                let stream_active = lease_heartbeat
                    .0
                    .lock()
                    .map(|state| {
                        state.active.get(&session_id).is_some_and(|active| {
                            active.fencing_token == fencing_token && active.holders > 0
                        })
                    })
                    .unwrap_or(true);
                if stream_active {
                    thread::sleep(Duration::from_secs(1));
                    continue;
                }
                let running = storage
                    .list_session_locks_by_user(&user_id)
                    .map(|locks| locks.iter().any(|lock| lock.session_id == session_id))
                    .unwrap_or(true);
                if running {
                    thread::sleep(Duration::from_secs(1));
                    continue;
                }
                // Re-check activity under the same process-local transition
                // lock used by open/close. An opener either advances the
                // generation before we enter, or waits until the durable
                // release finishes and acquires a fresh fencing token.
                let Ok(_operation) = lease_operations.lock() else {
                    break;
                };
                let Ok(activity_guard) = lease_activity.lock() else {
                    break;
                };
                if activity_guard.get(&session_id).copied() != Some(activity) {
                    break;
                }
                if let Ok(mut leases) = open_threads.lock() {
                    if leases.get(&session_id).copied() == Some(fencing_token) {
                        leases.remove(&session_id);
                        if let Ok(mut confirmed) = lease_confirmed.lock() {
                            confirmed.remove(&session_id);
                        }
                        let _ = storage.release_thread_open_lease(
                            &session_id,
                            &instance_id,
                            fencing_token,
                        );
                    }
                }
                drop(activity_guard);
                break;
            }
            if let Ok(mut active) = lease_reapers.lock() {
                if active.get(&session_id).copied() == Some(activity) {
                    active.remove(&session_id);
                }
            }
        });
    }

    pub fn user_id(&self) -> &str {
        &self.desktop.user_id
    }

    pub fn state(&self) -> &Arc<wunder_server::state::AppState> {
        &self.desktop.state
    }

    /// Threads of one workspace, newest activity first. `workspace_id` empty
    /// means every active thread of the user.
    ///
    /// The sidebar renders one bounded page and never shows a total, so this
    /// uses the page-only storage reads instead of the counted variants.
    pub fn list_sessions(&self, workspace_id: Option<&str>) -> Result<Vec<NativeSession>> {
        let records = match workspace_id.map(str::trim).filter(|id| !id.is_empty()) {
            Some(workspace_id) => self
                .desktop
                .state
                .storage
                .list_chat_sessions_by_workspace_page(
                    &self.desktop.user_id,
                    workspace_id,
                    Some("active"),
                    0,
                    100,
                )?,
            None => self.desktop.state.storage.list_work_chat_sessions_page(
                &self.desktop.user_id,
                None,
                Some("active"),
                0,
                100,
            )?,
        };
        let goals = self.state().storage.list_session_goals(
            self.user_id(),
            &records
                .iter()
                .map(|record| record.session_id.clone())
                .collect::<Vec<_>>(),
        )?;
        let workspaces = self.workspace_lookup();
        // Durable draft truth for reuse: a session with any committed user turn
        // is not a draft. Process-local monitor stats read as zero for threads
        // this process never watched, which made old threads look untouched and
        // let a "new thread" click silently reopen one instead of creating one.
        let session_ids = records
            .iter()
            .map(|record| record.session_id.clone())
            .collect::<Vec<_>>();
        let turn_tails = self
            .state()
            .storage
            .thread_turn_tails(self.user_id(), &session_ids)
            .ok();
        // One bulk read for the whole page: the archive gate and the projected
        // status must be the same verdict for every row.
        let live = self.live_work();
        Ok(records
            .into_iter()
            .map(|record| {
                let goal = goals
                    .iter()
                    .find(|goal| goal.session_id == record.session_id);
                let mut session =
                    self.session_with_stats(record, &workspaces, &live, turn_tails.as_ref());
                // Durable and authoritative: the thread log records admitted
                // user turns. A row with no tail has never run a turn and is the
                // reusable draft. Timestamps are deliberately NOT consulted —
                // opening or selecting a thread touches them, which made a
                // draft look "used" and turned "new thread" into a walk over
                // the leftover empty drafts. On a log error we prefer "no
                // draft" (create) over reusing a possibly-used thread.
                session.draft = turn_tails
                    .as_ref()
                    .map(|tails| !tails.contains_key(&session.id))
                    .unwrap_or(false);
                if let Some(goal) = goal {
                    let activation = self
                        .state()
                        .kernel
                        .orchestrator
                        .goal_handle()
                        .activation(&goal.session_id)
                        .as_str()
                        .to_string();
                    session.goal = NativeGoal {
                        objective: goal.objective.clone(),
                        phase: goal.phase.clone(),
                        rounds_started: goal.rounds_started,
                        max_goal_rounds: goal.max_goal_rounds,
                        activation,
                    };
                }
                session
            })
            .collect())
    }

    /// Archived threads for shells that expose archive management locally.
    /// Ordered newest-first by the storage layer, bounded to one page.
    pub fn list_archived_sessions(
        &self,
        offset: i64,
        limit: i64,
    ) -> Result<(Vec<NativeSession>, i64)> {
        let (records, total) = self.state().user_store.list_chat_sessions_by_status(
            self.user_id(),
            None,
            None,
            Some("archived"),
            offset.max(0),
            limit.clamp(1, 200),
        )?;
        let workspaces = self.workspace_lookup();
        let live = self.live_work();
        Ok((
            records
                .into_iter()
                .map(|record| self.session_with_stats(record, &workspaces, &live, None))
                .collect(),
            total,
        ))
    }

    /// Workspace display data keyed by id for session projection.
    ///
    /// A removed workspace still owns archived threads, so its name/colour and
    /// recorded folder come from the delete-time snapshot instead of a row.
    fn workspace_lookup(&self) -> WorkspaceLookup {
        let storage = self.state().storage.as_ref();
        WorkspaceLookup {
            live: storage
                .list_workspaces(self.user_id())
                .unwrap_or_default()
                .into_iter()
                .map(|record| (record.workspace_id.clone(), record))
                .collect(),
            removed: storage
                .removed_workspace_bindings(self.user_id())
                .unwrap_or_default()
                .into_iter()
                .map(|record| (record.workspace_id.clone(), record))
                .collect(),
        }
    }

    /// 一个用户当前仍在途的线程集合，一次读取覆盖一页目录。规则来自运行时，
    /// 与归档门禁完全一致（存活会话锁、在途任务、本进程执行）。
    fn live_work(&self) -> LiveWork {
        let state = &self.desktop.state;
        let user_id = self.desktop.user_id.as_str();
        let mut background = state
            .control
            .command_sessions
            .background_task_sessions(user_id);
        background.extend(state.monitor.running_child_run_parents());
        LiveWork {
            sessions: state.kernel.thread_runtime.live_work_sessions_now(user_id),
            background,
        }
    }

    /// 仍有后台命令或子智能体在跑的线程集合，供前端状态投影每秒采样。
    /// 只读内存中的命令会话与子运行，不触碰会话锁/任务台账。
    pub fn background_work_sessions(&self) -> HashSet<String> {
        let state = self.state();
        let mut background = state
            .control
            .command_sessions
            .background_task_sessions(self.user_id());
        background.extend(state.monitor.running_child_run_parents());
        background
    }

    /// 该线程当前是否有后台工作在跑；终态写入时用它决定显示「后台运行中」。
    pub fn session_has_background_work(&self, session_id: &str) -> bool {
        let session_id = session_id.trim();
        if session_id.is_empty() {
            return false;
        }
        let state = self.state();
        state
            .control
            .command_sessions
            .has_background_tasks(session_id)
            || state.monitor.has_running_child_runs(session_id)
    }

    fn session_with_stats(
        &self,
        record: wunder_server::storage::ChatSessionRecord,
        workspaces: &WorkspaceLookup,
        live: &LiveWork,
        turn_tails: Option<
            &std::collections::HashMap<String, wunder_server::storage::ThreadTurnTail>,
        >,
    ) -> NativeSession {
        let session_id = record.session_id.clone();
        // Draft heuristic: `create_session` stamps `created_at` and
        // `last_message_at` together, and the shared chat preparation touches
        // `last_message_at` on every admitted user turn. The catalogue list
        // later overrides this with durable per-thread turn tails.
        let draft = is_draft_session(false, record.last_message_at, record.created_at);
        let overview = self
            .desktop
            .state
            .monitor
            .get_session_stats(&record.session_id);
        // 问询面板把轮次停在用户身上：执行器已经结束（finish_active_turn 落成
        // WaitingUserInput），租约释放后 live 探针就看不到它了，但 durable 轮次
        // 仍是 waiting_input、面板也还在。它属于用户欠答的闸门，不是上个进程
        // 留下的「在途」残留；若按残留降级成 idle，切走再回目录就会把「等待回答」
        // 变成空闲/停止。执行头（transport 占位词除外）一旦换成 running/queued，
        // 新一轮已经接管，这里自然不再算等待。
        let parked_on_input = turn_tails
            .and_then(|tails| tails.get(&record.session_id))
            .is_some_and(thread_waits_for_input);
        // 缓存里声称在途、但已经没有执行器/存活锁/在途任务时，这一行属于上个
        // 进程的残留。按空闲呈现而不是「已中断」：没有哪一轮是刚刚结束的，
        // 落成终态会在这行上闪一个「刚停止」的记号，等于用另一种假状态替换
        // 原来的假状态。中断本身已经记在线程轮次里，打开线程就能看到。
        let (mut runtime_status, mut runtime_ended_at) = if parked_on_input {
            ("waiting_input".to_string(), 0.0)
        } else {
            match overview.as_ref() {
                Some(stats)
                    if wunder_server::monitor::status_is_live_text(&stats.status)
                        && !live.contains(&record.session_id) =>
                {
                    ("idle".to_string(), 0.0)
                }
                Some(stats) => (stats.status.clone(), stats.ended_at.unwrap_or(0.0)),
                None => ("idle".to_string(), 0.0),
            }
        };
        // 轮次已结束但后台命令/子智能体还在跑：线程没有闲着，继续显示运行中。
        // 后台工作全部结束后，下一次目录读取会自然回到原来的终态。
        if live.has_background(&record.session_id)
            && !wunder_server::monitor::status_is_live_text(&runtime_status)
            && !parked_on_input
        {
            runtime_status = "后台运行中".to_string();
            runtime_ended_at = 0.0;
        }
        let reasoning_effort = self
            .desktop
            .state
            .workspace
            .load_session_reasoning_effort(self.user_id(), &record.session_id);
        let session_model_name = self
            .desktop
            .state
            .workspace
            .load_session_model_override(self.user_id(), &record.session_id);
        let workspace_name = record
            .workspace_id
            .as_deref()
            .map(|id| workspaces.name(id))
            .unwrap_or_default();
        let workspace_color = record
            .workspace_id
            .as_deref()
            .map(|id| workspaces.color(id))
            .unwrap_or_default();
        NativeSession {
            goal: NativeGoal::default(),
            id: session_id.clone(),
            draft,
            title: record.title,
            updated_at: record.updated_at,
            agent_id: record.agent_id,
            workspace_id: record.workspace_id,
            workspace_name,
            workspace_color,
            workspace_orphaned: false,
            consumed_tokens: overview
                .as_ref()
                .map(|stats| stats.consumed_tokens)
                .unwrap_or(0),
            tool_calls: overview.as_ref().map(|stats| stats.tool_calls).unwrap_or(0),
            model_request_count: overview
                .as_ref()
                .map(|stats| stats.model_request_count)
                .unwrap_or(0),
            quota_used: overview
                .as_ref()
                .map(|stats| stats.model_request_count)
                .unwrap_or(0),
            // A thread this process holds no statistics for carries no status:
            // calling it "done" made every row look finished on start-up and
            // every desktop pet celebrate a run nobody had watched.
            //
            // A durable row may still claim running/queued/waiting from a
            // process that died mid-run. Such a claim is honoured only while
            // the thread really has work in flight; otherwise the row reads
            // idle, which is what lets the sidebar offer archiving again.
            runtime_status: runtime_status,
            // When the last turn settled. A reader uses it to tell a
            // completion it just watched from one that ended long ago.
            runtime_ended_at: runtime_ended_at,
            origin: record
                .spawned_by
                .as_deref()
                .and_then(|source| source.strip_prefix("remote:"))
                .map(str::to_string),
            // 租约的持有者已经确认死掉时，这个线程不该继续显示成“被占用”：
            // 它的租约最多只剩十几秒 TTL，把这个窗口画成锁只会让用户以为
            // 自己永远打不开。真正活着的外部实例仍然照常上锁。
            locked: self
                .state()
                .storage
                .get_thread_open_lease(&session_id, self.user_id())
                .ok()
                .flatten()
                .is_some_and(|lease| {
                    lease.owner_instance_id != self.instance_id
                        && instance_liveness::is_instance_alive(
                            &self.instance_dir,
                            &lease.owner_instance_id,
                        ) != Some(false)
                }),
            reasoning_effort,
            session_model_name,
        }
    }

    pub fn save_session_reasoning_effort(&self, session_id: &str, value: &str) -> Result<String> {
        self.ensure_thread_open(session_id)?;
        let session_id = session_id.trim();
        if session_id.is_empty() {
            return Err(anyhow!("线程不存在"));
        }
        if self
            .state()
            .user_store
            .get_chat_session(self.user_id(), session_id)?
            .is_none()
        {
            return Err(anyhow!("线程不存在"));
        }
        let saved = self.desktop.state.workspace.save_session_reasoning_effort(
            self.user_id(),
            session_id,
            value,
        )?;
        self.invalidate_chat_snapshot(session_id);
        Ok(saved)
    }

    /// Pins the thread's model override (empty clears it). The model key is
    /// validated against the engine's LLM catalogue; a stale key written
    /// earlier degrades to the agent/global chain at turn time.
    pub fn set_session_model(&self, session_id: &str, model_key: &str) -> Result<()> {
        self.ensure_thread_open(session_id)?;
        let session_id = session_id.trim();
        if session_id.is_empty() {
            return Err(anyhow!("线程不存在"));
        }
        if self
            .state()
            .user_store
            .get_chat_session(self.user_id(), session_id)?
            .is_none()
        {
            return Err(anyhow!("线程不存在"));
        }
        let model_key = model_key.trim();
        if !model_key.is_empty() {
            let config = self.runtime.block_on(self.state().config_store.get());
            let valid = config.llm.models.get(model_key).is_some_and(|model| {
                model.enable != Some(false)
                    && matches!(
                        model.model_type.as_deref().unwrap_or("llm"),
                        "llm" | "LLM" | "Llm"
                    )
            });
            if !valid {
                return Err(anyhow!("模型不存在或不可用"));
            }
        }
        self.desktop.state.workspace.save_session_model_override(
            self.user_id(),
            session_id,
            (!model_key.is_empty()).then_some(model_key),
        )?;
        self.invalidate_chat_snapshot(session_id);
        Ok(())
    }

    pub fn get_session(&self, session_id: &str) -> Result<(NativeSession, Vec<NativeMessage>)> {
        let (session, turns) = self.get_session_turns(session_id)?;
        Ok((
            session,
            turns
                .into_iter()
                .flat_map(|turn| [turn.user, turn.assistant])
                .collect(),
        ))
    }

    /// Read an archived thread for the settings preview without acquiring an
    /// execution lease. Archive inspection is read-only and must not prevent
    /// another local client from restoring or opening the thread.
    pub fn get_archived_session_detail(
        &self,
        session_id: &str,
    ) -> Result<(NativeSession, Vec<NativeMessage>)> {
        let session_id = session_id.trim();
        anyhow::ensure!(!session_id.is_empty(), "线程不存在");
        let record = self
            .desktop
            .state
            .user_store
            .get_chat_session(&self.desktop.user_id, session_id)?
            .ok_or_else(|| anyhow!("线程不存在"))?;
        anyhow::ensure!(record.status.eq_ignore_ascii_case("archived"), "线程未归档");
        let turns = self.load_chat_turns(session_id)?;
        let workspaces = self.workspace_lookup();
        let live = self.live_work();
        Ok((
            self.session_with_stats(record, &workspaces, &live, None),
            turns
                .into_iter()
                .flat_map(|turn| [turn.user, turn.assistant])
                .collect(),
        ))
    }

    pub fn get_session_info(&self, session_id: &str) -> Result<NativeSession> {
        let record = self
            .state()
            .user_store
            .get_chat_session(self.user_id(), session_id.trim())?
            .ok_or_else(|| anyhow!("chat session not found"))?;
        self.ensure_thread_open(session_id)?;
        let workspaces = self.workspace_lookup();
        let live = self.live_work();
        Ok(self.session_with_stats(record, &workspaces, &live, None))
    }

    pub fn get_session_turns(
        &self,
        session_id: &str,
    ) -> Result<(NativeSession, Vec<NativeChatTurn>)> {
        let cleaned = session_id.trim();
        self.ensure_thread_open(cleaned)?;
        let record = self
            .desktop
            .state
            .user_store
            .get_chat_session(&self.desktop.user_id, cleaned)?
            .ok_or_else(|| anyhow!("chat session not found"))?;
        let turns = self.load_chat_turns(cleaned)?;
        let workspaces = self.workspace_lookup();
        let live = self.live_work();
        Ok((
            self.session_with_stats(record, &workspaces, &live, None),
            turns,
        ))
    }

    /// Bounded, detail-free history for thread selection. Full rounds and
    /// tool output stay behind `chat_process_page`, which is invoked only
    /// after the work-process disclosure is opened.
    pub fn load_chat_headers(&self, session_id: &str) -> Result<Vec<NativeChatTurn>> {
        chat_turns::load_turn_headers(self.state(), self.user_id(), session_id)
    }

    /// Acquire the local open lease, then take the compact initial history and
    /// its replay cursor from one storage snapshot. The cursor is read before
    /// the rows in that transaction; commits racing a slow page read remain
    /// available to the passive watcher.
    pub fn open_chat_snapshot(&self, session_id: &str) -> Result<NativeChatSnapshot> {
        let session_id = session_id.trim();
        self.ensure_thread_open(session_id)?;
        if let Some(snapshot) = self.cached_chat_snapshot(session_id) {
            return Ok(snapshot);
        }
        let snapshot = self.read_chat_snapshot(session_id)?;
        self.store_chat_snapshot(session_id, snapshot.clone());
        Ok(snapshot)
    }

    /// Read the current user's transcript and replay cursor without taking a
    /// writer lease. Android reattaches this way while a background turn runs.
    pub fn read_chat_snapshot(&self, session_id: &str) -> Result<NativeChatSnapshot> {
        let session_id = session_id.trim();
        let record = self
            .state()
            .user_store
            .get_chat_session(self.user_id(), session_id)?
            .ok_or_else(|| anyhow!("chat session not found"))?;
        let workspaces = self.workspace_lookup();
        let live = self.live_work();
        let session = self.session_with_stats(record, &workspaces, &live, None);
        let (turns, history_before, history_has_more, change_cursor) =
            chat_turns::load_turn_header_snapshot(self.state(), self.user_id(), session_id, None)?;
        Ok(NativeChatSnapshot {
            session,
            turns,
            history_before,
            history_has_more,
            change_cursor,
        })
    }

    fn cached_chat_snapshot(&self, session_id: &str) -> Option<NativeChatSnapshot> {
        let mut cache = self.chat_snapshot_cache.lock().ok()?;
        cache.retain(|_, entry| entry.cached_at.elapsed() <= CHAT_SNAPSHOT_CACHE_TTL);
        cache.get(session_id).map(|entry| entry.snapshot.clone())
    }

    /// Drop one thread's cached open snapshot after a write it carries. The
    /// composer restores the thread model and reasoning effort from that
    /// snapshot, so a switch away and back inside the cache TTL would
    /// otherwise resurrect the values from before the write.
    fn invalidate_chat_snapshot(&self, session_id: &str) {
        if let Ok(mut cache) = self.chat_snapshot_cache.lock() {
            cache.remove(session_id.trim());
        }
    }

    fn store_chat_snapshot(&self, session_id: &str, snapshot: NativeChatSnapshot) {
        let Ok(mut cache) = self.chat_snapshot_cache.lock() else {
            return;
        };
        cache.retain(|_, entry| entry.cached_at.elapsed() <= CHAT_SNAPSHOT_CACHE_TTL);
        if !cache.contains_key(session_id) && cache.len() >= CHAT_SNAPSHOT_CACHE_LIMIT {
            if let Some(oldest) = cache
                .iter()
                .min_by_key(|(_, entry)| entry.cached_at)
                .map(|(id, _)| id.clone())
            {
                cache.remove(&oldest);
            }
        }
        cache.insert(
            session_id.to_string(),
            CachedNativeChatSnapshot {
                snapshot,
                cached_at: Instant::now(),
            },
        );
    }

    /// Create a thread in the given workspace (or the default workspace when
    /// none is provided). The single built-in agent owns every thread.
    pub fn create_session(&self, workspace_id: Option<&str>) -> Result<NativeSession> {
        self.runtime
            .block_on(wunder_server::agent_management::owned(
                self.state(),
                self.user_id(),
                "__default__",
            ))?;
        let workspace_id = match workspace_id.map(str::trim).filter(|id| !id.is_empty()) {
            Some(id) => {
                self.state()
                    .storage
                    .get_workspace(self.user_id(), id)?
                    .ok_or_else(|| anyhow!("工作区不存在"))?;
                id.to_string()
            }
            None => self
                .state()
                .storage
                .list_workspaces(self.user_id())?
                .first()
                .map(|record| record.workspace_id.clone())
                .ok_or_else(|| anyhow!("工作区不存在"))?,
        };
        let now = now_ts();
        let id = format!("native_{}", uuid::Uuid::new_v4().simple());
        let record = wunder_server::storage::ChatSessionRecord {
            session_id: id,
            user_id: self.desktop.user_id.clone(),
            title: "新会话".to_string(),
            status: "active".to_string(),
            created_at: now,
            updated_at: now,
            last_message_at: now,
            agent_id: None,
            workspace_id: Some(workspace_id),
            tool_overrides: Vec::new(),
            parent_session_id: None,
            parent_message_id: None,
            spawn_label: None,
            spawned_by: None,
        };
        self.desktop.state.user_store.upsert_chat_session(&record)?;
        let workspaces = self.workspace_lookup();
        let live = self.live_work();
        Ok(self.session_with_stats(record, &workspaces, &live, None))
    }

    pub fn fork_session(&self, session_id: &str, user_round: i64) -> Result<NativeSession> {
        anyhow::ensure!(user_round > 0, "分叉轮次无效");
        let source = self
            .desktop
            .state
            .user_store
            .get_chat_session(self.user_id(), session_id.trim())?
            .ok_or_else(|| anyhow!("线程不存在"))?;
        let (existing, _) = self.desktop.state.user_store.list_chat_sessions_by_status(
            self.user_id(),
            None,
            None,
            None,
            0,
            1000,
        )?;
        let title = wunder_server::stable_core::thread_store::fork_thread_title(
            &source.title,
            existing.iter().map(|item| item.title.as_str()),
        );
        let now = now_ts();
        let id = format!("native_{}", uuid::Uuid::new_v4().simple());
        let record = wunder_server::storage::ChatSessionRecord {
            session_id: id.clone(),
            user_id: source.user_id.clone(),
            title,
            status: "active".into(),
            created_at: now,
            updated_at: now,
            last_message_at: now,
            agent_id: source.agent_id.clone(),
            workspace_id: source.workspace_id.clone(),
            tool_overrides: source.tool_overrides.clone(),
            parent_session_id: None,
            parent_message_id: None,
            spawn_label: None,
            spawned_by: None,
        };
        self.desktop.state.user_store.upsert_chat_session(&record)?;
        if let Err(error) = self.desktop.state.storage.fork_thread_log(
            self.user_id(),
            session_id.trim(),
            &id,
            user_round,
        ) {
            let _ = self
                .desktop
                .state
                .user_store
                .delete_chat_session(self.user_id(), &id);
            return Err(error);
        }
        let workspace = &self.desktop.state.workspace;
        let model = workspace.load_session_model_override(self.user_id(), session_id.trim());
        let _ = workspace.save_session_model_override(self.user_id(), &id, model.as_deref());
        let effort = workspace.load_session_reasoning_effort(self.user_id(), session_id.trim());
        let _ = workspace.save_session_reasoning_effort(self.user_id(), &id, &effort);
        let tokens = workspace.load_session_context_tokens(self.user_id(), session_id.trim());
        workspace.save_session_context_tokens(self.user_id(), &id, tokens);
        let workspaces = self.workspace_lookup();
        let live = self.live_work();
        Ok(self.session_with_stats(record, &workspaces, &live, None))
    }

    pub fn rename_session(&self, session_id: &str, title: &str) -> Result<()> {
        let title = title.trim();
        if title.is_empty() || title.chars().count() > 120 || title.chars().any(char::is_control) {
            return Err(anyhow!("线程名称无效"));
        }
        self.desktop.state.user_store.update_chat_session_title(
            &self.desktop.user_id,
            session_id.trim(),
            title,
            now_ts(),
        )
    }

    pub fn archive_session(&self, session_id: &str) -> Result<()> {
        let session_id = session_id.trim();
        anyhow::ensure!(!session_id.is_empty(), "线程不存在");
        let mut record = self
            .desktop
            .state
            .user_store
            .get_chat_session(&self.desktop.user_id, session_id)?
            .ok_or_else(|| anyhow!("线程不存在"))?;
        // A thread that still owes work is not archivable: the old transaction
        // cancelled the running turn itself, so clicking archive silently killed
        // work the user only meant to hide. The sidebar disables the action for
        // the same reason; this is the backstop for a stale row or a caller that
        // skips the UI.
        if self.runtime.block_on(
            self.desktop
                .state
                .kernel
                .thread_runtime
                .session_has_live_work(&self.desktop.user_id, session_id),
        ) {
            return Err(anyhow!("线程正在运行，请先停止再归档"));
        }
        // Background commands and subagents outlive the turn: the last turn is
        // done, but the thread still owes work and archiving would cancel it.
        // The sidebar reads the same rule through the background status.
        if self.session_has_background_work(session_id) {
            return Err(anyhow!("线程仍在后台运行，请等待后台任务完成再归档"));
        }
        // Another instance may own the thread; archiving underneath it would
        // leave that process writing into an archived row.
        if self
            .desktop
            .state
            .storage
            .get_thread_open_lease(session_id, self.user_id())?
            .is_some_and(|lease| lease.owner_instance_id != self.instance_id)
        {
            return Err(anyhow!("线程正被另一个 wunder 实例占用，无法归档"));
        }
        // Archiving is a terminal user action. Sweep leftover goal and monitor
        // state (a crashed run keeps its row but no lease) so an archived thread
        // can never be resurrected as running after the next catalog refresh.
        self.ensure_thread_open(session_id)?;
        self.runtime.block_on(
            self.desktop
                .state
                .kernel
                .thread_runtime
                .cancel_session_activity(&self.desktop.user_id, session_id, "archive"),
        )?;
        record.status = "archived".into();
        record.updated_at = now_ts();
        self.desktop.state.user_store.upsert_chat_session(&record)?;
        self.close_session(session_id)
    }

    /// Restore an archived thread without opening its execution lease. The
    /// caller can select it afterwards, at which point normal ownership checks
    /// apply.
    ///
    /// A thread whose workspace was deleted is put back into a live workspace:
    /// the recorded folder is re-created when it still exists, `root_path` (the
    /// folder the reader picked) is used when the old folder is gone, and the
    /// default workspace is the last resort. Restoring used to flip the status
    /// only, which left the thread bound to a row that no longer existed — the
    /// catalogue kept it, but the sidebar groups by workspace, so the thread
    /// simply never appeared.
    pub fn restore_session(
        &self,
        session_id: &str,
        root_path: Option<&str>,
    ) -> Result<RestoredSession> {
        let session_id = session_id.trim();
        anyhow::ensure!(!session_id.is_empty(), "线程不存在");
        let mut record = self
            .desktop
            .state
            .user_store
            .get_chat_session(&self.desktop.user_id, session_id)?
            .ok_or_else(|| anyhow!("线程不存在"))?;
        anyhow::ensure!(record.status.eq_ignore_ascii_case("archived"), "线程未归档");
        let original = record
            .workspace_id
            .as_deref()
            .unwrap_or_default()
            .trim()
            .to_string();
        let (restored, rebound, workspace_restored) =
            match self.recover_workspace_binding(&original, root_path)? {
                Some((workspace, created)) => {
                    let rebound = workspace.workspace_id != original;
                    (Some(workspace), rebound, created)
                }
                None => {
                    // The folder is unreachable and the reader did not pick
                    // one: keep the conversation usable in the default
                    // workspace rather than restoring it into a binding that
                    // does not exist.
                    let fallback = self
                        .desktop
                        .state
                        .storage
                        .list_workspaces(self.user_id())?
                        .into_iter()
                        .next();
                    let rebound = fallback
                        .as_ref()
                        .is_some_and(|workspace| workspace.workspace_id != original);
                    (fallback, rebound, false)
                }
            };
        if let Some(workspace) = restored.as_ref() {
            if record.workspace_id.as_deref() != Some(workspace.workspace_id.as_str()) {
                record.workspace_id = Some(workspace.workspace_id.clone());
            }
        }
        record.status = "active".into();
        record.updated_at = now_ts();
        self.desktop.state.user_store.upsert_chat_session(&record)?;
        Ok(RestoredSession {
            workspace_id: restored
                .as_ref()
                .map(|workspace| workspace.workspace_id.clone())
                .unwrap_or_default(),
            workspace_name: restored
                .as_ref()
                .map(|workspace| workspace.name.clone())
                .unwrap_or_default(),
            rebound,
            workspace_restored,
        })
    }

    /// Permanently remove an archived thread and its local metadata. Active
    /// threads remain protected by the archive-first UI flow.
    pub fn delete_archived_session(&self, session_id: &str) -> Result<()> {
        let session_id = session_id.trim();
        anyhow::ensure!(!session_id.is_empty(), "线程不存在");
        let record = self
            .desktop
            .state
            .user_store
            .get_chat_session(&self.desktop.user_id, session_id)?
            .ok_or_else(|| anyhow!("线程不存在"))?;
        anyhow::ensure!(
            record.status.eq_ignore_ascii_case("archived"),
            "只能删除已归档线程"
        );
        self.desktop
            .state
            .workspace
            .purge_session_data(&self.desktop.user_id, session_id);
        self.desktop
            .state
            .workspace
            .schedule_deleted_session_log_cleanup(&self.desktop.user_id, session_id);
        let _ = self
            .desktop
            .state
            .storage
            .delete_cron_jobs_by_session(&self.desktop.user_id, session_id);
        let _ = self
            .desktop
            .state
            .storage
            .delete_session_goal(&self.desktop.user_id, session_id);
        let _ = self
            .desktop
            .state
            .memory
            .delete_record(&self.desktop.user_id, session_id);
        let _ = self.desktop.state.monitor.forget_session(session_id);
        self.desktop
            .state
            .user_store
            .delete_chat_session(&self.desktop.user_id, session_id)?;
        // 最后一个引用已删工作区的线程没了，名字快照也不必再留。
        let _ = self
            .desktop
            .state
            .storage
            .purge_unused_workspace_names(&self.desktop.user_id);
        Ok(())
    }

    pub fn session_detail_page(
        &self,
        session_id: &str,
        offset: usize,
        limit: usize,
    ) -> Result<Value> {
        self.ensure_thread_open(session_id)?;
        self.desktop
            .state
            .monitor
            .get_detail_page(session_id.trim(), offset, limit)
            .ok_or_else(|| anyhow!("线程日志不存在"))
    }

    pub fn cancel_chat(&self, session_id: &str) -> Result<()> {
        self.ensure_thread_control(session_id)?;
        self.runtime.block_on(stream::cancel_chat(
            &self.desktop.state,
            &self.desktop.user_id,
            session_id,
        ))
    }

    /// 强制结束线程在其他本地实例中的工作，并撤销它的打开租约。
    /// 返回后调用方可直接走正常 `open_session` 取得新的 fencing token。
    pub fn force_terminate_session(&self, session_id: &str) -> Result<()> {
        let session_id = session_id.trim();
        anyhow::ensure!(!session_id.is_empty(), "线程不存在");
        let _operation = self
            .lease_operations
            .lock()
            .map_err(|_| anyhow!("thread lease operation unavailable"))?;
        self.runtime.block_on(
            self.desktop
                .state
                .kernel
                .thread_runtime
                .force_terminate_local_session(&self.desktop.user_id, session_id),
        )?;
        if let Ok(mut leases) = self.open_threads.lock() {
            leases.remove(session_id);
        }
        if let Ok(mut confirmed) = self.lease_confirmed.lock() {
            confirmed.remove(session_id);
        }
        if let Ok(mut activity) = self.lease_activity.lock() {
            activity.remove(session_id);
        }
        if let Ok(mut reapers) = self.lease_reapers.lock() {
            reapers.remove(session_id);
        }
        Ok(())
    }

    /// The child-run cards of one parent thread, as the parent thread log's
    /// `subagent_run` items report them. Bounded by the runtime list limit.
    pub fn subagent_cards(&self, parent_session: &str) -> Result<Vec<NativeSubagentCard>> {
        let parent = parent_session.trim();
        anyhow::ensure!(!parent.is_empty(), "missing parent thread identity");
        let state = self.state();
        let items = wunder_server::list_parent_subagents(
            state.storage.as_ref(),
            Some(&state.monitor),
            self.user_id(),
            parent,
            None,
        )?;
        Ok(items
            .iter()
            // The list payloads carry the runtime fields at the top level;
            // only the thread item nests them under `runtime`.
            .filter_map(|item| NativeSubagentCard::from_payload(&json!({"runtime": item})))
            .collect())
    }

    /// One page of a parent's child runs in creation order (newest first).
    ///
    /// `more` is proved by reading one extra row, so a scrolling dock never
    /// pays a per-parent count or a history scan. While a child is running the
    /// caller refreshes only that child through [`Self::subagent_card`].
    pub fn subagent_cards_page(
        &self,
        parent_session: &str,
        offset: usize,
        limit: usize,
    ) -> Result<(Vec<NativeSubagentCard>, bool)> {
        let parent = parent_session.trim();
        anyhow::ensure!(!parent.is_empty(), "missing parent thread identity");
        let state = self.state();
        let (items, more) = wunder_server::list_parent_subagents_page(
            state.storage.as_ref(),
            Some(&state.monitor),
            self.user_id(),
            parent,
            i64::try_from(offset).unwrap_or(i64::MAX),
            i64::try_from(limit).unwrap_or(i64::MAX),
        )?;
        let cards = items
            .iter()
            .filter_map(|item| NativeSubagentCard::from_payload(&json!({ "runtime": item })))
            .collect();
        Ok((cards, more))
    }

    /// One child card of a parent thread. This is the cheap refresh for a UI
    /// that already knows which child is live, instead of re-reading the list.
    pub fn subagent_card(
        &self,
        parent_session: &str,
        child_session: &str,
    ) -> Result<Option<NativeSubagentCard>> {
        let parent = parent_session.trim();
        let child = child_session.trim();
        if parent.is_empty() || child.is_empty() {
            return Ok(None);
        }
        let state = self.state();
        let payload = wunder_server::parent_subagent_payload(
            state.storage.as_ref(),
            Some(&state.monitor),
            self.user_id(),
            parent,
            child,
        )?;
        Ok(payload
            .as_ref()
            .and_then(|item| NativeSubagentCard::from_payload(&json!({ "runtime": item }))))
    }

    /// Interrupt or close one child run of the parent thread. The runtime owns
    /// the permission and settlement semantics; the desktop only forwards.
    pub fn subagent_control(
        &self,
        parent_session: &str,
        action: &str,
        child_session: &str,
    ) -> Result<()> {
        let parent = parent_session.trim();
        let child = child_session.trim();
        anyhow::ensure!(!parent.is_empty(), "missing parent thread identity");
        anyhow::ensure!(!child.is_empty(), "missing child thread identity");
        anyhow::ensure!(
            matches!(action.trim(), "interrupt" | "terminate"),
            "unsupported subagent action"
        );
        self.ensure_thread_open(parent)?;
        let state = self.state();
        wunder_server::control_parent_subagents(
            state.storage.as_ref(),
            Some(&state.monitor),
            self.user_id(),
            parent,
            action.trim(),
            &[child.to_string()],
            None,
        )?;
        Ok(())
    }

    pub fn send_chat(&self, input: NativeChatInput) -> Result<NativeStream> {
        if NativeChatCommand::parse(&input.content).is_some() {
            return Err(anyhow!("请通过原生命令入口执行斜杠命令"));
        }
        if input.session_id.trim().is_empty()
            || (input.content.trim().is_empty() && input.attachments.is_empty())
        {
            return Err(anyhow!(
                "chat session and content or attachment are required"
            ));
        }
        // An archived (or removed) thread is terminal for normal sending: the
        // runtime rejects it deeper in the turn with a generic model error, so
        // callers such as Dive could never tell why every retry failed. Fail
        // synchronously with a stable marker they can recover from by opening
        // a fresh thread.
        let record = self
            .desktop
            .state
            .user_store
            .get_chat_session(&self.desktop.user_id, input.session_id.trim())?
            .ok_or_else(|| anyhow!("THREAD_NOT_FOUND: 线程不存在"))?;
        if record.status.eq_ignore_ascii_case("archived") {
            return Err(anyhow!("THREAD_ARCHIVED: 线程已归档"));
        }
        self.ensure_thread_open(&input.session_id)?;
        let token = self
            .open_threads
            .lock()
            .map_err(|_| anyhow!("thread lease unavailable"))?
            .get(&input.session_id)
            .copied()
            .ok_or_else(|| anyhow!("THREAD_IN_USE"))?;
        let heartbeat = self.hold_thread_lease_for_stream(&input.session_id, token)?;
        Ok(stream::start(
            &self.runtime,
            self.desktop.state.clone(),
            self.desktop.user_id.clone(),
            input,
            json!({"owner":self.instance_id,"token":token}),
            heartbeat,
            self.approvals.clone(),
            self.approval_ui.load(Ordering::Relaxed),
        ))
    }

    /// Claim that the attached window renders approval cards. The native
    /// Slint shell calls this once after startup; without it, gated calls keep
    /// the engine's deny-only behavior.
    pub fn enable_tool_approvals(&self) {
        self.approval_ui.store(true, Ordering::Relaxed);
    }

    /// Answer one parked tool approval of a local turn.
    ///
    /// `decision` is the UI vocabulary (`once` / `session` / `deny`); the
    /// runtime gate owns what each answer means. An unknown id means the turn
    /// already settled or was cancelled, which the window can treat as stale.
    pub fn decide_chat_approval(
        &self,
        session_id: &str,
        approval_id: &str,
        decision: &str,
    ) -> Result<()> {
        let response = match decision.trim().to_ascii_lowercase().as_str() {
            "once" | "approve_once" | "approve-once" => {
                wunder_server::approval::ApprovalResponse::ApproveOnce
            }
            "session" | "approve_session" | "approve-session" => {
                wunder_server::approval::ApprovalResponse::ApproveSession
            }
            "deny" | "reject" => wunder_server::approval::ApprovalResponse::Deny,
            _ => return Err(anyhow!("未知的审批结果")),
        };
        self.approvals.decide(session_id, approval_id, response)
    }

    pub fn has_asr_model(&self) -> bool {
        let config = self.runtime.block_on(self.state().config_store.get());
        let Ok(requested) = wunder_server::dive::speech_model_request(&config) else {
            return false;
        };
        wunder_server::multimodal_models::resolve_asr_model(&config, requested.as_deref()).is_some()
    }

    /// Transcribe an in-memory recording through the shared multimodal runtime.
    /// No local HTTP or bridge transport is involved; the model provider call,
    /// when configured remotely, remains inside the existing runtime service.
    pub fn transcribe_audio(
        &self,
        filename: String,
        content_type: String,
        audio_bytes: Vec<u8>,
    ) -> Result<String> {
        if audio_bytes.is_empty() {
            return Err(anyhow!("录音为空"));
        }
        let config = self.runtime.block_on(self.state().config_store.get());
        let requested = wunder_server::dive::speech_model_request(&config)
            .map_err(|_| anyhow!("堕落模式语音识别已禁用（设置 → 堕落 → speech）"))?;
        let response =
            self.runtime
                .block_on(wunder_server::multimodal_models::transcribe_audio(
                    &config,
                    wunder_server::multimodal_models::AudioTranscriptionRequest {
                        audio_bytes: Bytes::from(audio_bytes),
                        filename,
                        content_type,
                        model_name: requested,
                        language: None,
                        prompt: None,
                        response_format: None,
                        temperature: None,
                    },
                ))?;
        let text = response.text.trim().to_string();
        if text.is_empty() {
            return Err(anyhow!("语音识别没有返回文字"));
        }
        Ok(text)
    }

    /// 任务执行中对本地无法确定的语音做一次模型可寻址性复核。
    /// 返回 `command` / `ignore` / `uncertain`；调用在后台线程执行，避免阻塞 UI。
    pub fn classify_voice_address(
        &self,
        transcript: String,
        recent_lines: Vec<String>,
    ) -> Result<String, String> {
        let config = self.runtime.block_on(self.state().config_store.get());
        let verdict = self.runtime.block_on(wunder_server::dive::semantic_voice_address(
            &config,
            &transcript,
            &recent_lines,
        ))?;
        Ok(verdict.as_str().to_string())
    }

    /// Dive 是否配置了可用的默认 TTS 模型（设置 → 模型 中的默认 tts 或首个 tts）。
    pub fn has_tts_model(&self) -> bool {
        let config = self.runtime.block_on(self.state().config_store.get());
        wunder_server::multimodal_models::resolve_tts_model(&config, None).is_some()
    }

    /// 用默认 TTS 模型合成 WAV 音频字节，供 Dive 全双工语音播报。
    pub fn synthesize_speech(&self, text: String) -> Result<Vec<u8>> {
        let text = text.trim().to_string();
        if text.is_empty() {
            return Err(anyhow!("播报文本为空"));
        }
        let config = self.runtime.block_on(self.state().config_store.get());
        let response = self
            .runtime
            .block_on(wunder_server::multimodal_models::synthesize_speech(
                &config,
                wunder_server::multimodal_models::SpeechSynthesisRequest {
                    text,
                    model_name: None,
                    voice: None,
                    instructions: None,
                    response_format: Some("wav".to_string()),
                    speed: None,
                    ref_audio: None,
                    ref_text: None,
                    model_specific_params: None,
                },
            ))?;
        if response.bytes.is_empty() {
            return Err(anyhow!("语音合成没有返回音频"));
        }
        Ok(response.bytes.to_vec())
    }
}

impl Drop for NativeDesktop {
    fn drop(&mut self) {
        let (lock, wake) = &*self.lease_heartbeat;
        if let Ok(mut state) = lock.lock() {
            state.stopping = true;
            state.active.clear();
            wake.notify_all();
        }
        let sessions = self
            .open_threads
            .lock()
            .map(|mut set| set.drain().collect::<Vec<_>>())
            .unwrap_or_default();
        for (session_id, fencing_token) in sessions {
            let _ = self.desktop.state.storage.release_thread_open_lease(
                &session_id,
                &self.instance_id,
                fencing_token,
            );
        }
    }
}

#[cfg(test)]
mod thread_switch_tests {
    use super::*;

    static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn serial() -> std::sync::MutexGuard<'static, ()> {
        SERIAL
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    #[test]
    fn a_parked_question_turn_is_not_a_dead_process_residue() {
        use wunder_server::stable_core::thread_view::ThreadExecutionHead;
        let tail = |runtime_status: Option<&str>, turn_status: &str| {
            wunder_server::storage::ThreadTurnTail {
                session_id: "fixture-session".into(),
                user_round: 1,
                turn_status: turn_status.into(),
                runtime_head: runtime_status.map(|status| ThreadExecutionHead {
                    runtime_status: status.into(),
                    status_turn_id: "fixture-turn".into(),
                    active_turn_id: String::new(),
                    epoch: 1,
                    view_seq: 1,
                }),
                last_activity: String::new(),
                change_seq: 1,
            }
        };
        // The question panel is the durable gate; a transport placeholder in
        // the execution head must not hide it.
        assert!(thread_waits_for_input(&tail(
            Some("waiting_input"),
            "waiting_input"
        )));
        assert!(thread_waits_for_input(&tail(Some("idle"), "waiting_input")));
        assert!(thread_waits_for_input(&tail(None, "waiting_input")));
        // A newer turn taking the thread over ends the pause.
        assert!(!thread_waits_for_input(&tail(
            Some("running"),
            "waiting_input"
        )));
        assert!(!thread_waits_for_input(&tail(
            Some("completed"),
            "waiting_input"
        )));
        // An approval is still held by the executor and stays a pending row.
        assert!(!thread_waits_for_input(&tail(
            Some("waiting_approval"),
            "waiting_approval"
        )));
    }

    /// Config, settings and the database all live under `WUNDER_HOME`; point it
    /// at a throw-away directory so these tests never touch the developer's
    /// real home. The home (and its database) is shared across the module, so
    /// every test that starts a desktop must hold `serial()` for its whole body.
    fn isolated_home() -> &'static std::path::Path {
        static HOME: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
        HOME.get_or_init(|| {
            let directory = tempfile::tempdir().expect("temp home");
            let path = directory.path().to_path_buf();
            std::env::set_var("WUNDER_HOME", &path);
            std::mem::forget(directory);
            path
        })
    }

    /// The dock pages through a parent's children in creation order; page two
    /// continues where page one stopped, and one child can be refreshed alone.
    #[test]
    fn subagent_cards_page_walks_children_and_refreshes_one() {
        let _serial = serial();
        let desktop = Arc::new(start_isolated());
        let user = desktop.user_id().to_string();
        let storage = desktop.state().storage.clone();
        let parent = "fixture-subagent-parent";
        let make_session =
            |session_id: &str, title: &str, parent_id: Option<&str>, created: f64| {
                wunder_server::storage::ChatSessionRecord {
                    session_id: session_id.to_string(),
                    user_id: user.clone(),
                    title: title.to_string(),
                    status: "active".to_string(),
                    created_at: created,
                    updated_at: created,
                    last_message_at: created,
                    agent_id: None,
                    workspace_id: None,
                    tool_overrides: Vec::new(),
                    parent_session_id: parent_id.map(str::to_string),
                    parent_message_id: None,
                    spawn_label: parent_id.map(|_| title.to_string()),
                    spawned_by: parent_id.map(|_| "model".to_string()),
                }
            };
        storage
            .upsert_chat_session(&make_session(parent, "parent", None, 0.5))
            .expect("parent session");
        for (index, title) in ["一号", "二号", "三号"].iter().enumerate() {
            storage
                .upsert_chat_session(&make_session(
                    &format!("fixture-child-{index}"),
                    title,
                    Some(parent),
                    index as f64 + 1.0,
                ))
                .expect("child session");
        }

        let (first, more) = desktop
            .subagent_cards_page(parent, 0, 2)
            .expect("first page");
        assert_eq!(first.len(), 2);
        assert_eq!(first[0].session_id, "fixture-child-2");
        assert_eq!(first[0].title, "三号");
        assert_eq!(first[1].session_id, "fixture-child-1");
        assert!(more);

        let (second, more) = desktop
            .subagent_cards_page(parent, 2, 2)
            .expect("second page");
        assert_eq!(second.len(), 1);
        assert_eq!(second[0].session_id, "fixture-child-0");
        assert!(!more);

        let card = desktop
            .subagent_card(parent, "fixture-child-1")
            .expect("single card")
            .expect("child belongs to the parent");
        assert_eq!(card.title, "二号");
        assert!(
            desktop
                .subagent_card("fixture-other-parent", "fixture-child-1")
                .expect("scoped lookup")
                .is_none(),
            "a child must only resolve through its own parent"
        );
    }

    fn start_isolated() -> NativeDesktop {
        let home = isolated_home();
        let config = home.join("config");
        std::fs::create_dir_all(&config).expect("config directory");
        std::fs::write(config.join("wunder.yaml"), "{}\n").expect("runtime config");
        let settings = serde_json::json!({
            "workspace_root": "", "desktop_token": "", "updated_at": 0,
            "lan_mesh": {"enabled": false}
        });
        std::fs::write(
            config.join("desktop.settings.json"),
            serde_json::to_vec(&settings).expect("settings json"),
        )
        .expect("desktop settings");
        let temp = home.join("temp");
        std::fs::create_dir_all(&temp).expect("temp directory");
        let mut args = DesktopArgs::native_defaults();
        args.temp_root = Some(temp.canonicalize().expect("runtime root"));
        args.workspace = Some(home.join("workspace"));
        NativeDesktop::start_with_args(args).expect("isolated desktop")
    }

    #[test]
    fn open_thread_lease_stays_fresh_without_a_live_stream() {
        let _serial = serial();
        let desktop = Arc::new(start_isolated());
        let session = desktop.create_session(None).expect("session");
        desktop.open_chat_snapshot(&session.id).expect("open");
        let opened = desktop
            .state()
            .storage
            .get_thread_open_lease(&session.id, desktop.user_id())
            .expect("lease read")
            .expect("open lease");
        // A selected idle thread used to let its lease expire: only a local
        // stream drove the heartbeat. A goal continuation then held the
        // execution lock and stop/pause could not renew or re-acquire it.
        std::thread::sleep(Duration::from_secs(6));
        let refreshed = desktop
            .state()
            .storage
            .get_thread_open_lease(&session.id, desktop.user_id())
            .expect("lease read")
            .expect("an open thread keeps its lease");
        assert_eq!(refreshed.owner_instance_id, opened.owner_instance_id);
        assert!(
            refreshed.expires_at > opened.expires_at + 1.0,
            "an idle open thread must keep renewing its lease \
             (opened {}, refreshed {})",
            opened.expires_at,
            refreshed.expires_at
        );
    }

    #[test]
    fn reopened_local_thread_reuses_lease_and_header_snapshot() {
        let _serial = serial();
        let desktop = Arc::new(start_isolated());
        let session = desktop.create_session(None).expect("session");
        let first = desktop.open_chat_snapshot(&session.id).expect("first open");
        desktop.defer_close_session(&session.id, Duration::from_millis(10));
        let second = desktop.open_chat_snapshot(&session.id).expect("reopen");
        assert_eq!(first.session.id, second.session.id);
        assert_eq!(first.change_cursor, second.change_cursor);
        std::thread::sleep(Duration::from_millis(30));
        assert!(
            desktop
                .open_threads
                .lock()
                .expect("lease map")
                .contains_key(&session.id),
            "a stale delayed close must not release a thread selected again"
        );
        desktop.defer_close_session(&session.id, Duration::from_millis(10));
        std::thread::sleep(Duration::from_millis(30));
        assert!(
            !desktop
                .open_threads
                .lock()
                .expect("lease map")
                .contains_key(&session.id),
            "the current delayed close releases an idle thread after the grace window"
        );
    }

    #[test]
    fn archived_thread_rejects_send_with_stable_marker() {
        let _serial = serial();
        let desktop = start_isolated();
        let session = desktop.create_session(None).expect("session");
        desktop.archive_session(&session.id).expect("archive");
        let error = match desktop.send_chat(NativeChatInput {
            session_id: session.id,
            content: "hello".into(),
            client_message_id: None,
            reasoning_effort: None,
            dive: true,
            inquiry_turn_id: None,
            attachments: Vec::new(),
        }) {
            Ok(_) => panic!("an archived thread must reject send"),
            Err(error) => error.to_string(),
        };
        assert!(
            error.contains("THREAD_ARCHIVED"),
            "stale-session callers need the stable marker, got: {error}"
        );
    }

    #[test]
    fn a_used_thread_is_never_reused_as_a_new_thread_draft() {
        // Fresh, turn-less rows are drafts: repeated "new thread" clicks reuse
        // the single empty thread instead of stacking empty sessions.
        assert!(is_draft_session(false, 0.0, 0.0));
        assert!(is_draft_session(false, 100.0, 100.0));
        // A durable user turn, or a message timestamp past creation, means the
        // thread was used; the next click must create a new one.
        assert!(!is_draft_session(true, 100.0, 100.0));
        assert!(!is_draft_session(false, 101.0, 100.0));
    }

    #[test]
    fn merely_touching_a_thread_does_not_consume_its_draft() {
        let _serial = serial();
        let desktop = Arc::new(start_isolated());
        let fresh = desktop.create_session(None).expect("fresh session");
        // Touching the row is what opening/selecting a thread does. The durable
        // thread log, not the timestamp, decides a draft: a mere touch must not
        // turn the empty draft into a used one and send "new thread" walking
        // through the leftover empties.
        desktop
            .state()
            .storage
            .touch_chat_session(desktop.user_id(), &fresh.id, 1.0e9, 1.0e9)
            .expect("touch");
        let listed = desktop.list_sessions(None).expect("list sessions");
        let row = listed
            .iter()
            .find(|session| session.id == fresh.id)
            .expect("fresh thread in catalogue");
        assert!(
            row.draft,
            "an empty draft stays reusable after a mere touch"
        );
    }

    #[test]
    fn the_catalogue_keeps_a_turn_less_thread_a_draft() {
        let _serial = serial();
        let desktop = Arc::new(start_isolated());
        let fresh = desktop.create_session(None).expect("fresh session");
        assert!(fresh.draft, "a freshly created thread must be a draft");
        let listed = desktop.list_sessions(None).expect("list sessions");
        let row = listed
            .iter()
            .find(|session| session.id == fresh.id)
            .expect("fresh thread in catalogue");
        assert!(
            row.draft,
            "a turn-less thread stays a reusable draft in the catalogue"
        );
    }

    #[test]
    fn forked_native_thread_keeps_only_the_selected_completed_prefix() {
        let _serial = serial();
        let desktop = start_isolated();
        let generated = desktop
            .generate_stress_threads(3, 1, 1, None, |_, _, _| {})
            .expect("source history");
        let source_id = generated[0].session_id.clone();
        let fork = desktop.fork_session(&source_id, 2).expect("fork session");
        assert_ne!(fork.id, source_id);
        assert!(fork.title.starts_with("分叉 · "));
        let second = desktop.fork_session(&source_id, 2).expect("second fork");
        assert!(second.title.starts_with("分叉 2 · "));
        assert_ne!(fork.title, second.title);
        let source = desktop.open_chat_snapshot(&source_id).expect("source view");
        let target = desktop.open_chat_snapshot(&fork.id).expect("fork view");
        assert_eq!(source.turns.len(), 3);
        assert_eq!(target.turns.len(), 2);
        for index in 0..2 {
            assert_eq!(target.turns[index].user.text, source.turns[index].user.text);
            assert_eq!(
                target.turns[index].assistant.text,
                source.turns[index].assistant.text
            );
        }
    }

    /// The sidebar renders one bounded page and shows no total, so both scopes
    /// must read through the page-only storage methods: a workspace lists only
    /// its own threads, and no workspace lists the user's active catalogue.
    #[test]
    fn session_catalogue_pages_both_workspace_scopes() {
        let _serial = serial();
        let desktop = Arc::new(start_isolated());
        let user = desktop.user_id().to_string();
        let default_workspace = desktop
            .state()
            .storage
            .list_workspaces(&user)
            .expect("workspaces")
            .into_iter()
            .next()
            .expect("default workspace");
        let second_id = "native-secondary-workspace".to_string();
        desktop
            .state()
            .storage
            .upsert_workspace(&wunder_server::storage::WorkspaceRecord {
                workspace_id: second_id.clone(),
                user_id: user.clone(),
                name: "次要工作区".to_string(),
                root_path: format!(
                    "{}/secondary",
                    default_workspace.root_path.trim_end_matches('/')
                ),
                icon: String::new(),
                color: String::new(),
                sort_index: desktop
                    .state()
                    .storage
                    .next_workspace_sort_index(&user)
                    .expect("next sort index"),
                created_at: 1.0,
                updated_at: 1.0,
            })
            .expect("upsert second workspace");

        let in_default = desktop.create_session(None).expect("default thread");
        let in_second = desktop
            .create_session(Some(&second_id))
            .expect("second workspace thread");

        let all = desktop.list_sessions(None).expect("all threads");
        assert!(all.iter().any(|row| row.id == in_default.id));
        assert!(all.iter().any(|row| row.id == in_second.id));

        let second = desktop
            .list_sessions(Some(&second_id))
            .expect("second workspace threads");
        assert_eq!(second.len(), 1);
        assert_eq!(second[0].id, in_second.id);

        let first = desktop
            .list_sessions(Some(&default_workspace.workspace_id))
            .expect("default workspace threads");
        assert!(first.iter().any(|row| row.id == in_default.id));
        assert!(first.iter().all(|row| row.id != in_second.id));
    }
}

/// A thread row is a reusable "draft" only when the durable thread log records
/// no admitted user turn and the session row has not been touched by one. The
/// log tail (checked by the catalogue) is authoritative; the timestamp
/// comparison is the fallback for rows the log has not indexed yet. Relying on
/// process-local token/tool counters misread every thread the process had never
/// watched as untouched.
fn is_draft_session(has_durable_turn: bool, last_message_at: f64, created_at: f64) -> bool {
    !has_durable_turn && last_message_at <= created_at
}

fn message_from_value(value: Value) -> Option<NativeMessage> {
    if value.pointer("/meta/type").and_then(Value::as_str) == Some("model_context_internal") {
        return None;
    }
    let role = value.get("role").and_then(Value::as_str)?;
    if role != "user" && role != "assistant" {
        return None;
    }
    // Desktop history reads the storage record directly (rather than the web
    // transcript mapper), so accept all persisted locations used by older
    // records and by the current message_stats metadata.
    let stats = value
        .get("stats")
        .or_else(|| value.get("message_stats"))
        .or_else(|| value.pointer("/meta/message_stats"))
        .unwrap_or(&Value::Null);
    Some(NativeMessage {
        turn_id: value
            .get("turn_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        text: wunder_server::stable_core::thread_view::message_content_text(
            value.get("content").unwrap_or(&Value::Null),
        )?
        .to_string(),
        attachments: value
            .get("attachments")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .take(8)
                    .filter_map(attachment_from_value)
                    .collect()
            })
            .unwrap_or_default(),
        mine: role == "user",
        created_at: value
            .get("created_at")
            .and_then(Value::as_f64)
            .unwrap_or_default(),
        state: value
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        stats_status: if role == "assistant" {
            value
                .get("status")
                .and_then(Value::as_str)
                .filter(|value| !value.trim().is_empty())
                .unwrap_or("任务完成")
                .to_string()
        } else {
            String::new()
        },
        user_round: value
            .get("user_round")
            .or_else(|| value.get("userRound"))
            .and_then(Value::as_i64)
            .unwrap_or_default(),
        stats: NativeMessageStats::from_payload(stats),
    })
}

/// One attachment card from either the durable source shape (`content_type`)
/// or the bounded view projection (`mime_type`).
pub(crate) fn attachment_from_value(item: &Value) -> Option<NativeMessageAttachment> {
    let attachment = NativeMessageAttachment {
        name: item
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        content_type: item
            .get("content_type")
            .or_else(|| item.get("mime_type"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        public_path: item
            .get("public_path")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    };
    (attachment != NativeMessageAttachment::default()).then_some(attachment)
}

fn now_ts() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_secs_f64())
        .unwrap_or_default()
}

/// A SQLite writer contention verdict, as opposed to a real storage failure.
/// Retrying these is safe because the corresponding statement is idempotent.
fn lease_error_is_transient(error: &anyhow::Error) -> bool {
    let text = error.to_string().to_ascii_lowercase();
    text.contains("database is locked")
        || text.contains("database table is locked")
        || text.contains("sqlite_busy")
        || text.contains("busy")
}

/// Compose the environment inherited by an interactive terminal. Supplement
/// discovery only covers optional runtimes; the two local executables live in
/// the install's `bin` directory and must be present explicitly so a terminal
/// opened from any workspace can invoke `wunder-cli` and `wunder-desktop`.
fn terminal_child_path(
    roots: &[std::path::PathBuf],
    app_dir: &std::path::Path,
) -> Result<std::ffi::OsString, std::env::JoinPathsError> {
    let mut entries = wunder_server::local_bootstrap::supplement::path_entries(roots);
    let current_exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(std::path::Path::to_path_buf));
    let executable_dirs = [Some(app_dir.to_path_buf()), current_exe_dir]
        .into_iter()
        .flatten()
        .flat_map(|directory| {
            let parent_bin = directory.parent().map(|parent| parent.join("bin"));
            [Some(directory.join("bin")), Some(directory), parent_bin]
                .into_iter()
                .flatten()
        });
    for directory in roots
        .iter()
        .map(|root| root.join("bin"))
        .chain(executable_dirs)
    {
        if directory.is_dir() && !entries.contains(&directory) {
            entries.push(directory);
        }
    }
    if let Some(existing) = std::env::var_os("PATH") {
        for directory in std::env::split_paths(&existing) {
            if !entries.contains(&directory) {
                entries.push(directory);
            }
        }
    }
    std::env::join_paths(entries)
}
