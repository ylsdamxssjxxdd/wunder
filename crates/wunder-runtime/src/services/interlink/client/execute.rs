//! Inbound `command` frame executor for the local node (docs §7.1, §7.2,
//! §7.3, §9.2, §4.3).
//!
//! Precedence, in order, and it is never reordered:
//! 1. **capability re-check** against `hello_ack.capabilities_granted` - the
//!    local side refuses anything outside the intersection it agreed to.
//! 2. **approval** ([`crate::services::interlink::client::approval`]) - a server
//!    frame may explicitly waive the prompt for authenticated cloud-to-local
//!    control; otherwise L0 runs, L1 may use a 30-minute scope memory, and
//!    L2/L3 require a live decision.
//! 3. **idempotency** - a command id already seen inside the 24h window is
//!    answered from the cached terminal result and never re-executed.
//! 4. execution through the *existing* engine and workspace entry points; the
//!    tunnel invents no new execution semantics (docs §2.5).
//!
//! A rejected command has no side effects at all: nothing is read, written or
//! submitted before the gates above have passed.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Instant;

use futures::StreamExt;
use serde_json::{json, Value};
use tokio::sync::{Mutex, Notify};
use tokio_util::sync::CancellationToken;

use wunder_core::interlink::{
    command_level, command_policy, APPROVAL_EXPIRED, APPROVAL_REJECTED, CMD_AGENT_SPAWN,
    CMD_COMMAND_CANCEL, CMD_NODE_SUMMARY, CMD_SHADOW_REFRESH, CMD_THREADS_GET, CMD_THREADS_LIST,
    CMD_THREAD_ANSWER, CMD_THREAD_CANCEL, CMD_THREAD_CREATE, CMD_THREAD_MESSAGE, CMD_TOOL_EXEC,
    CMD_WORKSPACE_COPY, CMD_WORKSPACE_DELETE, CMD_WORKSPACE_LIST, CMD_WORKSPACE_MKDIR,
    CMD_WORKSPACE_MOVE, CMD_WORKSPACE_READ, CMD_WORKSPACE_SEARCH, CMD_WORKSPACE_STAT,
    CMD_WORKSPACE_WRITE, ERR_APPROVAL_REJECTED, ERR_CAP_DENIED, ERR_UNKNOWN_KIND,
};

use crate::approval_registry::ApprovalSource;
use crate::core::approval::ApprovalResponse;
use crate::core::blocking;
use crate::core::long_task;
use crate::schemas::AttachmentPayload;
use crate::services::interlink::client::approval::{ApprovalGate, ApprovalPlan};
use crate::services::interlink::client::shadow::{self, Sections};
use crate::services::interlink::client::stream;
use crate::services::interlink::client::{now_ts, TunnelWriter};
use crate::services::interlink::secret::sha256_hex;
use crate::services::tools::{execute_builtin_tool, sessions_spawn, DetachedToolContext};
use crate::state::AppState;

#[path = "execute_preset_questions.rs"]
mod preset_questions;

/// Longest window a command id is remembered for (docs §4.3).
pub const SEEN_TTL_S: f64 = 24.0 * 3_600.0;
/// Hard bound of the idempotency set.
pub const SEEN_MAX: usize = 512;
/// Backup generations kept per workspace (docs §6.4).
pub const BACKUP_KEEP: usize = 50;
/// Largest file the "before" digest of an L2 mutation is computed for: hashing a
/// whole huge target would turn one command into an unbounded read (docs §6.4).
pub const BACKUP_DIGEST_MAX_BYTES: u64 = 16 * 1024 * 1024;
/// Rows returned by one read-only listing command.
const LIST_LIMIT_DEFAULT: u64 = 200;
const LIST_LIMIT_MAX: u64 = 500;
/// Messages returned by `threads.get`; the transcript stays paged.
const HISTORY_LIMIT_DEFAULT: i64 = 50;
const HISTORY_LIMIT_MAX: i64 = 200;
/// In-flight commands of one node; mirrors the server's `inflight_per_node`
/// default so neither side needs a second limiter.
pub const INFLIGHT_MAX: usize = 8;

/// Everything needed to decide and run one command, parsed from the frame the
/// server sends (`services/interlink/commands.rs::command_frame_text`).
#[derive(Debug, Clone)]
pub struct CommandSpec {
    pub command_id: String,
    pub kind: String,
    pub args: Value,
    pub from_node: String,
    pub actor: String,
    pub approval_id: Option<String>,
    pub approval_expires_at: Option<f64>,
    pub requires_approval: Option<bool>,
    pub timeout_s: Option<f64>,
    /// `control == true` marks a `command.cancel` frame, not an operation.
    pub control: bool,
    pub target_command_id: Option<String>,
}

impl CommandSpec {
    /// Parse one inbound `command` payload. A frame without a correlation id or
    /// a kind is refused without side effects.
    pub fn parse(corr: Option<&str>, payload: &Value) -> Option<CommandSpec> {
        let kind = payload
            .get("kind")
            .and_then(Value::as_str)?
            .trim()
            .to_string();
        if kind.is_empty() {
            return None;
        }
        let command_id = corr
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)?;
        Some(Self {
            command_id,
            kind,
            args: payload.get("args").cloned().unwrap_or(Value::Null),
            from_node: payload
                .get("from")
                .and_then(Value::as_str)
                .filter(|value| !value.trim().is_empty())
                .unwrap_or("cloud")
                .to_string(),
            actor: payload
                .get("actor")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            approval_id: payload
                .get("approval_id")
                .and_then(Value::as_str)
                .map(str::to_string),
            approval_expires_at: payload.get("approval_expires_at").and_then(Value::as_f64),
            requires_approval: payload.get("requires_approval").and_then(Value::as_bool),
            timeout_s: payload.get("timeout_s").and_then(Value::as_f64),
            control: payload
                .get("control")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            target_command_id: payload
                .get("target_command_id")
                .and_then(Value::as_str)
                .map(str::to_string),
        })
    }

    pub fn level(&self) -> &'static str {
        command_level(&self.kind)
    }

    pub fn risk(&self) -> &'static str {
        command_policy(self.kind.as_str()).0
    }
}

/// Outcome of the capability + approval gate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Preflight {
    /// Run it now.
    Allow,
    /// A human decision is required before anything runs.
    NeedPrompt,
    /// Refuse with `(error code, approval state)` and run nothing.
    Reject(&'static str, &'static str),
}

impl Preflight {
    /// Stable rejection code, used for `command_result.error.code`.
    pub fn rejection_code(&self) -> Option<&'static str> {
        match self {
            Self::Reject(code, _) => Some(code),
            _ => None,
        }
    }

    /// `approval_state` reported in the rejection ack.
    pub fn approval_state(&self) -> &'static str {
        match self {
            Self::Reject(_, state) => state,
            _ => "none",
        }
    }
}

/// Whether `kind` is inside the granted capability set (docs §9.2: either side
/// going out of bounds is a refusal, not a warning).
pub fn capability_allowed(kind: &str, capabilities: &[String]) -> bool {
    let required = command_policy(kind).1;
    capabilities.iter().any(|cap| cap == required)
}

/// Full decision table for one command, minus the live prompt itself.
///
/// `capabilities` is the set the server handed back in `hello_ack` (declared ∩
/// admin policy ∩ server permission); `declared` is this node's own capability
/// recomputed now. A kind outside either set is refused before the gate, so a
/// wrong grant cannot make the node execute L3 work it does not honour.
pub fn preflight(
    spec: &CommandSpec,
    capabilities: &[String],
    declared: &[String],
    gate: &ApprovalGate,
    policy: &str,
    now: f64,
) -> Preflight {
    if spec.control || spec.kind == CMD_COMMAND_CANCEL {
        // Control frames carry no operation and need no approval.
        return Preflight::Allow;
    }
    if !is_supported_kind(&spec.kind) {
        return Preflight::Reject(ERR_UNKNOWN_KIND, "none");
    }
    if !capability_allowed(&spec.kind, capabilities) || !capability_allowed(&spec.kind, declared) {
        return Preflight::Reject(ERR_CAP_DENIED, "none");
    }
    if spec.requires_approval == Some(false) {
        return Preflight::Allow;
    }
    match gate.decide_plan(&spec.kind, &spec.actor, policy, now) {
        ApprovalPlan::AutoAllow => Preflight::Allow,
        ApprovalPlan::RequirePrompt => Preflight::NeedPrompt,
        ApprovalPlan::AutoDeny(_) => Preflight::Reject(ERR_APPROVAL_REJECTED, APPROVAL_REJECTED),
    }
}

/// Kinds this node has an implementation for. L3 (`tool.exec`, `agent.spawn`)
/// runs through the engine's own tool path, so the only remaining gate is the
/// capability intersection and the local approval (docs §7.1, §9.2).
pub fn is_supported_kind(kind: &str) -> bool {
    matches!(
        kind,
        CMD_NODE_SUMMARY
            | CMD_SHADOW_REFRESH
            | CMD_WORKSPACE_LIST
            | CMD_WORKSPACE_SEARCH
            | CMD_WORKSPACE_STAT
            | CMD_WORKSPACE_READ
            | CMD_THREADS_LIST
            | CMD_THREADS_GET
            | CMD_THREAD_CREATE
            | CMD_THREAD_MESSAGE
            | CMD_THREAD_CANCEL
            | CMD_THREAD_ANSWER
            | CMD_WORKSPACE_WRITE
            | CMD_WORKSPACE_MKDIR
            | CMD_WORKSPACE_MOVE
            | CMD_WORKSPACE_COPY
            | CMD_WORKSPACE_DELETE
            | CMD_TOOL_EXEC
            | CMD_AGENT_SPAWN
    )
}

/// Bounded 24h idempotency ledger: replays are answered from the cached
/// terminal result and never re-executed (docs §4.3, §9.5).
#[derive(Debug, Default)]
pub struct CommandLedger {
    state: Mutex<LedgerState>,
}

#[derive(Debug, Default)]
struct LedgerState {
    /// `command_id -> (seen_at, cached terminal result payload)`.
    seen: HashMap<String, (f64, Value)>,
    order: VecDeque<String>,
    running: HashMap<String, Running>,
}

#[derive(Debug)]
struct Running {
    kind: String,
    cancel: CancellationToken,
}

/// What the caller should do with a freshly arrived command id.
#[derive(Debug, Clone, PartialEq)]
pub enum Begin {
    /// Known id, terminal result cached: answer it and execute nothing.
    Replay(Value),
    /// Known id whose command produced no result payload (control frames).
    ReplayEmpty,
    /// Same id still executing on this node.
    InFlight,
    /// Unknown id: claim it and run.
    Fresh,
}

impl CommandLedger {
    /// Classify one command id without mutating the ledger.
    pub async fn classify(&self, command_id: &str, now: f64) -> Begin {
        let mut state = self.state.lock().await;
        prune(&mut state, now);
        if state.running.contains_key(command_id) {
            return Begin::InFlight;
        }
        match state.seen.get(command_id) {
            Some((_, result)) if result.is_null() => Begin::ReplayEmpty,
            Some((_, result)) => Begin::Replay(result.clone()),
            None => Begin::Fresh,
        }
    }

    /// Claim a fresh id so a duplicate that arrives while the first is still
    /// running cannot start twice.
    pub async fn claim(&self, command_id: &str, kind: &str, now: f64) -> bool {
        let mut state = self.state.lock().await;
        prune(&mut state, now);
        if state.running.contains_key(command_id) || state.seen.contains_key(command_id) {
            return false;
        }
        state.running.insert(
            command_id.to_string(),
            Running {
                kind: kind.to_string(),
                cancel: CancellationToken::new(),
            },
        );
        true
    }

    /// Cancellation token of a running command, for `command.cancel`.
    pub async fn cancel_token_for(&self, command_id: &str) -> Option<CancellationToken> {
        self.state
            .lock()
            .await
            .running
            .get(command_id)
            .map(|running| running.cancel.clone())
    }

    /// A busy refusal happened before execution. Leave the id retryable while
    /// retaining a cancellation that overtook the capacity check.
    pub async fn defer_unstarted(&self, command_id: &str) -> bool {
        let mut state = self.state.lock().await;
        if state
            .running
            .get(command_id)
            .is_some_and(|entry| !entry.cancel.is_cancelled())
        {
            state.running.remove(command_id);
            return true;
        }
        false
    }

    /// Publish the terminal result and remember it for the rest of the window.
    pub async fn finish(&self, command_id: &str, result: Value, now: f64) {
        let encoded_len = serde_json::to_vec(&result)
            .map(|body| body.len())
            .unwrap_or(usize::MAX);
        self.finish_prechecked(command_id, Some(result), encoded_len, now)
            .await;
    }

    /// Finish with the result body already measured (and optionally omitted
    /// when it exceeds the 32 KiB replay cache so the wire path can move it
    /// directly into the outbound frame).
    pub async fn finish_prechecked(
        &self,
        command_id: &str,
        result: Option<Value>,
        encoded_len: usize,
        now: f64,
    ) {
        let mut state = self.state.lock().await;
        state.running.remove(command_id);
        if state.seen.contains_key(command_id) {
            return;
        }
        while state.seen.len() >= SEEN_MAX {
            match state.order.pop_front() {
                Some(stale) => {
                    state.seen.remove(&stale);
                }
                None => break,
            }
        }
        state.order.push_back(command_id.to_string());
        // Large result bodies remain available on the server while cached.
        // The local replay ledger keeps a small tombstone instead of retaining
        // hundreds of file bodies on a low-memory desktop.
        let result = if encoded_len <= 32 * 1024 {
            result.unwrap_or_else(|| {
                CommandReport::failed(
                    "RESULT_EXPIRED",
                    "result body is no longer retained on this node",
                )
                .payload()
            })
        } else {
            CommandReport::failed(
                "RESULT_EXPIRED",
                "result body is no longer retained on this node",
            )
            .payload()
        };
        state.seen.insert(command_id.to_string(), (now, result));
    }

    /// Abort the running command with this id (docs §7.1 `command.cancel`).
    pub async fn cancel(&self, command_id: &str) -> bool {
        let mut state = self.state.lock().await;
        match state.running.get_mut(command_id) {
            Some(entry) => {
                entry.cancel.cancel();
                true
            }
            None => false,
        }
    }

    /// Cancellation can overtake a queued command. Keep a bounded tombstone
    /// for an unclaimed id, and retain a claimed command's canceled token.
    pub async fn cancel_or_remember(&self, command_id: &str, now: f64) {
        let mut state = self.state.lock().await;
        prune(&mut state, now);
        if let Some(running) = state.running.get(command_id) {
            running.cancel.cancel();
        } else if !state.seen.contains_key(command_id) {
            while state.seen.len() >= SEEN_MAX {
                if let Some(stale) = state.order.pop_front() {
                    state.seen.remove(&stale);
                } else {
                    break;
                }
            }
            state.order.push_back(command_id.to_string());
            state.seen.insert(
                command_id.to_string(),
                (now, CommandReport::canceled("command canceled").payload()),
            );
        }
    }

    pub async fn running_ids(&self) -> Vec<String> {
        let state = self.state.lock().await;
        state.running.keys().cloned().collect()
    }

    /// Abort everything: called when the tunnel drops, because a command whose
    /// answer can no longer be delivered should not keep the node busy.
    pub async fn abort_all(&self) -> usize {
        let mut state = self.state.lock().await;
        let count = state.running.len();
        let ids: Vec<_> = state.running.keys().cloned().collect();
        for entry in state.running.values() {
            entry.cancel.cancel();
        }
        state.running.clear();
        for id in ids {
            while state.seen.len() >= SEEN_MAX {
                if let Some(stale) = state.order.pop_front() {
                    state.seen.remove(&stale);
                } else {
                    break;
                }
            }
            state.order.push_back(id.clone());
            state.seen.insert(
                id,
                (
                    super::now_ts(),
                    CommandReport::canceled("tunnel closed").payload(),
                ),
            );
        }
        count
    }
}

/// Prune ids older than the 24h window so the map stays bounded.
fn prune(state: &mut LedgerState, now: f64) {
    let stale: Vec<String> = state
        .seen
        .iter()
        .filter(|(_, (seen_at, _))| now - *seen_at > SEEN_TTL_S)
        .map(|(id, _)| id.clone())
        .collect();
    for id in stale {
        state.seen.remove(&id);
        state.order.retain(|existing| existing != &id);
    }
}

/// Terminal answer of one command.
#[derive(Debug, Clone)]
pub struct CommandReport {
    pub status: &'static str,
    pub result: Value,
    pub usage: Value,
    pub error: Option<(String, String)>,
    /// Extra top-level payload keys the server reads directly (`inline`,
    /// `mime`, `max_bytes`, `stream_id`, `size`) - docs §6.4.
    pub extra: serde_json::Map<String, Value>,
}

impl CommandReport {
    pub fn succeeded(result: Value) -> Self {
        Self {
            status: wunder_core::interlink::COMMAND_STATUS_SUCCEEDED,
            result,
            usage: json!({}),
            error: None,
            extra: serde_json::Map::new(),
        }
    }

    pub fn failed(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            status: wunder_core::interlink::COMMAND_STATUS_FAILED,
            result: Value::Null,
            usage: json!({}),
            error: Some((code.into(), message.into())),
            extra: serde_json::Map::new(),
        }
    }

    pub fn canceled(message: impl Into<String>) -> Self {
        Self {
            status: wunder_core::interlink::COMMAND_STATUS_CANCELED,
            result: Value::Null,
            usage: json!({}),
            error: Some((
                wunder_core::interlink::COMMAND_STATUS_CANCELED.to_string(),
                message.into(),
            )),
            extra: serde_json::Map::new(),
        }
    }

    /// The work started but ran out of its window (docs §4.3 `timeout`).
    pub fn timed_out(message: impl Into<String>) -> Self {
        Self {
            status: wunder_core::interlink::COMMAND_STATUS_TIMEOUT,
            result: Value::Null,
            usage: json!({}),
            error: Some((
                wunder_core::interlink::ERR_TIMEOUT.to_string(),
                message.into(),
            )),
            extra: serde_json::Map::new(),
        }
    }

    /// Add one top-level payload key; used by the data plane.
    pub fn with_extra(mut self, key: &str, value: Value) -> Self {
        self.extra.insert(key.to_string(), value);
        self
    }

    /// Consume the report into its wire payload without cloning large result
    /// bodies (inline files, thread history snapshots).
    pub fn into_payload(self) -> Value {
        let error = self.error.as_ref().map(|(code, message)| json!({
            "code": code,
            "message": message.chars().take(200).collect::<String>(),
        }));
        let mut payload = json!({
            "status": self.status,
            "result": self.result,
            "usage": self.usage,
            "error": error,
        });
        if let Some(map) = payload.as_object_mut() {
            for (key, value) in self.extra {
                map.insert(key, value);
            }
        }
        payload
    }

    /// `command_result` payload (docs §4.2 phase 3).
    pub fn payload(&self) -> Value {
        let mut payload = json!({
            "status": self.status,
            "result": self.result,
            "usage": self.usage,
            "error": self.error.as_ref().map(|(code, message)| json!({
                "code": code,
                "message": message.chars().take(200).collect::<String>(),
            })),
        });
        if let Some(map) = payload.as_object_mut() {
            for (key, value) in &self.extra {
                map.insert(key.clone(), value.clone());
            }
        }
        payload
    }

    /// `command_ack` payload (docs §4.2 phase 2).
    pub fn ack(accepted: bool, approval_state: &str) -> Value {
        json!({
            "accepted": accepted,
            "approval_state": approval_state,
            "eta_s": Value::Null,
        })
    }

    /// Refusal ack with the structural code (docs §9.2: an out-of-set command is
    /// refused outright). Without the code the server would read a refusal as
    /// "node busy" and keep retrying the same command.
    pub fn ack_denied(code: &str, approval_state: &str) -> Value {
        json!({
            "accepted": false,
            "approval_state": approval_state,
            "eta_s": Value::Null,
            "error_code": code,
        })
    }
}

/// The local node context one command may use.
#[derive(Clone)]
pub struct ExecContext {
    pub state: Arc<AppState>,
    /// Local engine user identity (not the cloud account id).
    pub local_user_id: String,
    /// Workspace binding of the desktop node, when it has one.
    pub workspace_id: Option<String>,
    /// Pull/write ceiling from the session file (docs §3.3).
    pub max_file_pull_bytes: u64,
    pub chunk_bytes: usize,
    pub rate_bps: u64,
    /// Origin tag recorded with anything this command creates (docs §7.2).
    pub source_tag: String,
}

impl ExecContext {
    /// Scope key for workspace access. An explicit `workspace_id` argument
    /// selects another bound workspace of the same local user; the fence, path
    /// resolution and size limits stay inside `WorkspaceManager`.
    pub fn scope_user(&self, args: &Value) -> String {
        let requested = args
            .get("workspace_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
            .or_else(|| self.workspace_id.clone());
        match requested {
            Some(workspace_id) => self
                .state
                .workspace
                .scoped_user_id_for_workspace(&self.local_user_id, &workspace_id),
            None if self.local_user_id.trim().is_empty() => String::new(),
            None => shadow::workspace_scope(&self.state, &self.local_user_id, None),
        }
    }
}

/// Run one approved command. The function never touches the socket directly:
/// data-plane writes go through `writer`, everything else is a report.
pub async fn execute(
    spec: &CommandSpec,
    ctx: &ExecContext,
    writer: &Arc<TunnelWriter>,
    collector: &shadow::ShadowCollector,
    shadow_wake: &Arc<Notify>,
    cancel: CancellationToken,
) -> CommandReport {
    if cancel.is_cancelled() {
        return CommandReport::failed("COMMAND_CANCELED", "command canceled");
    }
    // Local tools deliberately support host paths. Remote commands have a
    // narrower contract: explicit owned workspace plus relative, unlinked paths.
    if spec.kind.starts_with("workspace.") || spec.args.get("workspace_id").is_some() {
        let owner = ctx.local_user_id.clone();
        let workspace_id = arg_str(&spec.args, "workspace_id").or_else(|| ctx.workspace_id.clone());
        if let Some(id) = workspace_id {
            let storage = ctx.state.storage.clone();
            match blocking::run_db("interlink.workspace.owner", move || {
                storage.get_workspace(&owner, &id)
            })
            .await
            {
                Ok(Some(record)) => ctx
                    .state
                    .workspace
                    .register_workspace_root(&record.workspace_id, &record.root_path),
                _ => {
                    return CommandReport::failed(
                        "WORKSPACE_NOT_FOUND",
                        "workspace is not owned by the current user",
                    )
                }
            }
        }
    }
    if ["path", "source", "destination"]
        .iter()
        .any(|key| spec.args.get(key).is_some())
        && (spec.kind.starts_with("workspace.") || spec.args.get("workspace_id").is_some())
    {
        let root = ctx.state.workspace.user_root(&ctx.scope_user(&spec.args));
        let args = spec.args.clone();
        let kind = spec.kind.clone();
        if let Err(error) = blocking::run_fs("interlink.workspace.fence", move || {
            for key in ["path", "source", "destination"] {
                if let Some(path) = args.get(key).and_then(Value::as_str) {
                    let target = remote_workspace_path(&root, path)?;
                    if kind != CMD_WORKSPACE_LIST && kind != CMD_WORKSPACE_STAT && target == root {
                        anyhow::bail!("workspace root cannot be modified");
                    }
                }
            }
            Ok(())
        })
        .await
        {
            return CommandReport::failed("PATH_REJECTED", sanitize(&error.to_string()));
        }
    }
    match spec.kind.as_str() {
        CMD_NODE_SUMMARY => node_summary(ctx).await,
        CMD_SHADOW_REFRESH => {
            collector.mark_dirty(Sections::ALL);
            shadow_wake.notify_waiters();
            CommandReport::succeeded(json!({ "revision": collector.revision() }))
        }
        CMD_WORKSPACE_LIST => workspace_list(spec, ctx).await,
        CMD_WORKSPACE_SEARCH => workspace_search(spec, ctx).await,
        CMD_WORKSPACE_STAT => workspace_stat(spec, ctx).await,
        CMD_WORKSPACE_READ => stream::read_command(spec, ctx, writer, &cancel).await,
        CMD_THREADS_LIST => threads_list(spec, ctx).await,
        CMD_THREADS_GET => threads_get(spec, ctx).await,
        CMD_THREAD_CREATE => create_thread(spec, ctx, collector, shadow_wake).await,
        CMD_THREAD_MESSAGE => drive_thread(spec, ctx, collector, shadow_wake).await,
        CMD_THREAD_CANCEL => thread_cancel(spec, ctx).await,
        CMD_THREAD_ANSWER => thread_answer(spec, ctx).await,
        CMD_WORKSPACE_WRITE => workspace_write(spec, ctx, collector, &cancel).await,
        CMD_WORKSPACE_MKDIR => workspace_mkdir(spec, ctx, collector, &cancel).await,
        CMD_WORKSPACE_MOVE | CMD_WORKSPACE_COPY | CMD_WORKSPACE_DELETE => {
            workspace_mutate(spec, ctx, collector, &cancel).await
        }
        CMD_TOOL_EXEC => tool_exec(spec, ctx, collector, &cancel).await,
        CMD_AGENT_SPAWN => agent_spawn(spec, ctx, collector).await,
        other => CommandReport::failed(ERR_UNKNOWN_KIND, format!("unsupported kind {other}")),
    }
}

/// Symlink or reparse point: both are escape hatches out of the workspace.
/// Windows reparse points (junctions, mount points) are not symlinks to
/// `file_type()`, so the file attribute flag has to be read as well.
fn is_link(metadata: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_type().is_symlink() || metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

/// A remote path is always relative to one shared root. Existing components
/// cannot be symlinks or reparse points, including an internal backup folder.
fn remote_workspace_path(root: &Path, path: &str) -> anyhow::Result<PathBuf> {
    let normalized = path.replace('\\', "/");
    anyhow::ensure!(
        path == path.trim()
            && !path.contains('\\')
            && normalized.len() <= 4096
            && !normalized.starts_with('/')
            && !normalized.contains(':')
            && !normalized.contains('\0'),
        "relative workspace path required"
    );
    let mut target = root.to_path_buf();
    for component in normalized.split('/') {
        if component.is_empty() || component == "." {
            continue;
        }
        anyhow::ensure!(component != "..", "parent traversal is not allowed");
        anyhow::ensure!(
            !component.eq_ignore_ascii_case(backup_dir_name())
                && !component.ends_with([' ', '.'])
                && !component.contains(['<', '>', '"', '|', '?', '*'])
                && !component.chars().any(char::is_control),
            "reserved workspace path"
        );
        // WorkspaceManager interprets this prefix as a public/sandbox alias.
        // Remote commands accept only literal paths below their selected root.
        anyhow::ensure!(
            target != root || !component.eq_ignore_ascii_case("workspaces"),
            "public workspace aliases are not allowed"
        );
        let stem = component
            .split('.')
            .next()
            .unwrap_or("")
            .to_ascii_uppercase();
        anyhow::ensure!(
            !matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
                && !(stem.len() == 4
                    && (stem.starts_with("COM") || stem.starts_with("LPT"))
                    && matches!(stem.as_bytes()[3], b'1'..=b'9')),
            "reserved device name"
        );
        target.push(component);
        match std::fs::symlink_metadata(&target) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
            Ok(metadata) => {
                anyhow::ensure!(!is_link(&metadata), "linked workspace path is not allowed");
            }
        }
    }
    Ok(target)
}

async fn node_summary(ctx: &ExecContext) -> CommandReport {
    let active = ctx.state.monitor.list_sessions(true).len();
    let identity = shadow::NodeIdentity::from_session(&ctx.source_client(), &ctx.local_user_id);
    CommandReport::succeeded(shadow::summary_json(
        &identity,
        std::env::consts::OS,
        std::env::consts::ARCH,
        active,
        0,
        None,
    ))
}

impl ExecContext {
    /// Client flavour reported in the summary: the session file owns this, the
    /// executor only formats it, so keep it derived from the source tag.
    fn source_client(&self) -> &str {
        // `remote:<client>:<conn>` -> `<client>`
        self.source_tag
            .strip_prefix("remote:")
            .and_then(|rest| rest.split(':').next())
            .unwrap_or("local")
    }
}

fn bounded_limit(args: &Value, default: u64) -> u64 {
    args.get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(default)
        .clamp(1, LIST_LIMIT_MAX)
}

async fn workspace_list(spec: &CommandSpec, ctx: &ExecContext) -> CommandReport {
    let scope = ctx.scope_user(&spec.args);
    let path = spec.args.get("path").and_then(Value::as_str).unwrap_or(".");
    let keyword = spec
        .args
        .get("keyword")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let offset = spec.args.get("offset").and_then(Value::as_u64).unwrap_or(0);
    let limit = bounded_limit(&spec.args, LIST_LIMIT_DEFAULT);
    let workspace = ctx.state.workspace.clone();
    let owner = scope;
    let path = path.to_string();
    match workspace
        .list_workspace_entries_async(
            &owner,
            &path,
            keyword.as_deref(),
            offset,
            limit,
            "name",
            "asc",
        )
        .await
    {
        Ok((entries, tree_version, current_path, parent, total)) => {
            let rows = entries.len();
            let report = CommandReport::succeeded(json!({
                "path": current_path,
                "parent": parent,
                "total": total,
                "offset": offset,
                "limit": limit,
                "tree_version": tree_version,
                "entries": entries,
            }));
            CommandReport {
                usage: json!({"rows": rows}),
                ..report
            }
        }
        Err(err) => CommandReport::failed("WORKSPACE_ERROR", sanitize(&err.to_string())),
    }
}

async fn workspace_search(spec: &CommandSpec, ctx: &ExecContext) -> CommandReport {
    let scope = ctx.scope_user(&spec.args);
    let keyword = arg_str(&spec.args, "keyword").unwrap_or_default();
    if keyword.trim().is_empty() {
        return CommandReport::failed("KEYWORD_REQUIRED", "keyword is required");
    }
    let offset = spec.args.get("offset").and_then(Value::as_u64).unwrap_or(0);
    let limit = bounded_limit(&spec.args, LIST_LIMIT_DEFAULT);
    let workspace = ctx.state.workspace.clone();
    match workspace
        .search_workspace_entries_async(&scope, &keyword, offset, limit, true, true)
        .await
    {
        Ok((entries, total)) => {
            let rows = entries.len();
            let report = CommandReport::succeeded(json!({
                "total": total,
                "offset": offset,
                "limit": limit,
                "entries": entries,
            }));
            CommandReport {
                usage: json!({"rows": rows}),
                ..report
            }
        }
        Err(err) => CommandReport::failed("WORKSPACE_ERROR", sanitize(&err.to_string())),
    }
}

async fn workspace_stat(spec: &CommandSpec, ctx: &ExecContext) -> CommandReport {
    let scope = ctx.scope_user(&spec.args);
    let path = spec
        .args
        .get("path")
        .and_then(Value::as_str)
        .unwrap_or(".")
        .to_string();
    let workspace = ctx.state.workspace.clone();
    match workspace
        .workspace_usage_summary_async(&scope, &path, 8)
        .await
    {
        Ok(summary) => CommandReport::succeeded(json!({
            "path": path,
            "files": summary.files,
            "dirs": summary.dirs,
            "used_bytes": summary.used_bytes,
            "truncated": summary.truncated,
        })),
        Err(err) => CommandReport::failed("WORKSPACE_ERROR", sanitize(&err.to_string())),
    }
}

async fn threads_list(spec: &CommandSpec, ctx: &ExecContext) -> CommandReport {
    let limit = bounded_limit(&spec.args, LIST_LIMIT_DEFAULT).min(shadow::THREADS_MAX as u64);
    let offset = spec
        .args
        .get("offset")
        .and_then(Value::as_i64)
        .unwrap_or(0)
        .clamp(0, 1_000_000);
    let catalog =
        crate::services::thread_catalog::ThreadCatalogService::new(ctx.state.as_ref().clone());
    match catalog
        .list(crate::services::thread_catalog::ThreadListQuery {
            user_id: ctx.local_user_id.clone(),
            offset,
            limit: limit as i64,
            workspace_id: spec
                .args
                .get("workspace_id")
                .and_then(Value::as_str)
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
                .or_else(|| ctx.workspace_id.clone())
                .or_else(|| shadow::default_workspace_id(&ctx.state, &ctx.local_user_id)),
            ..Default::default()
        })
        .await
    {
        Ok(page) => {
            let rows: Vec<Value> = page
                .items
                .into_iter()
                .map(|row| {
                    json!({
                        "local_thread_id": row.session_id, "title": row.title, "status": row.status,
                        "agent": row.agent_id.clone(), "agent_id": row.agent_id,
                        "workspace_id": row.workspace_id, "updated_at": row.updated_at,
                        "message_count": row.user_round, "duration_ms": 0,
                    })
                })
                .collect();
            CommandReport::succeeded(
                json!({"threads": rows, "offset": offset, "total": page.total, "truncated": offset + (rows.len() as i64) < page.total}),
            )
        }
        Err(error) => CommandReport::failed("THREAD_ERROR", sanitize(&error.to_string())),
    }
}

impl ExecContext {
    /// Shadow source set for read-only commands that reuse the collector.
    pub fn shadow_sources(&self) -> shadow::ShadowSources {
        shadow::ShadowSources {
            identity: shadow::NodeIdentity::from_session(
                &self.source_client(),
                &self.local_user_id,
            ),
            local_user_id: self.local_user_id.clone(),
            workspace_id: self.workspace_id.clone(),
            os: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
            limits: shadow::TreeLimits::default(),
            minimal: false,
        }
    }

    /// Workspace scope of one thread that already exists: the same fence that
    /// thread's own tools see, so a remotely spawned unit inherits its parent's
    /// binding instead of falling back to the node default.
    fn scope_of_thread(&self, thread_id: &str) -> String {
        let bound = self
            .state
            .storage
            .get_chat_session(&self.local_user_id, thread_id)
            .ok()
            .flatten()
            .and_then(|record| record.workspace_id);
        match bound.or_else(|| self.workspace_id.clone()) {
            Some(workspace_id) => self
                .state
                .workspace
                .scoped_user_id_for_workspace(&self.local_user_id, &workspace_id),
            None if self.local_user_id.trim().is_empty() => String::new(),
            None => shadow::workspace_scope(&self.state, &self.local_user_id, None),
        }
    }
}

async fn threads_get(spec: &CommandSpec, ctx: &ExecContext) -> CommandReport {
    let Some(thread_id) = arg_str(&spec.args, "local_thread_id") else {
        return CommandReport::failed("THREAD_REQUIRED", "local_thread_id is required");
    };
    let Some(session) = ctx
        .state
        .user_store
        .get_chat_session(&ctx.local_user_id, &thread_id)
        .ok()
        .flatten()
    else {
        return CommandReport::failed(
            "THREAD_NOT_FOUND",
            "thread is not owned by the current user",
        );
    };

    let limit = spec
        .args
        .get("limit")
        .and_then(Value::as_i64)
        .unwrap_or(HISTORY_LIMIT_DEFAULT)
        .clamp(1, HISTORY_LIMIT_MAX);
    let workspace = ctx.state.workspace.clone();
    // Return the same atomic thread projection used by the native/web chat:
    // turns, durable items, text blocks and cursor.  The old endpoint returned
    // only flattened transcript rows, which made the cloud UI unable to render
    // reasoning and tool work-process entries for a local thread.
    let storage = ctx.state.storage.clone();
    let owner = ctx.local_user_id.clone();
    let lookup = thread_id.clone();
    let snapshot = crate::core::blocking::run_db("interlink.client.thread_snapshot", move || {
        storage.thread_snapshot_window(
            &owner,
            &lookup,
            &crate::storage::ThreadSnapshotWindow {
                max_turns: 12,
                max_items: limit as usize,
                before_turn_index: None,
            },
        )
    })
    .await;
    match snapshot {
        Ok(snapshot) => {
            let workspace = workspace.clone();
            let owner = ctx.local_user_id.clone();
            let lookup = thread_id.clone();
            let items = workspace
                .load_history_async(&owner, &lookup, limit)
                .await
                .unwrap_or_default();
            // Preset questions are presentation metadata for the thread's own
            // agent.  Resolve them on the DB lane and degrade any failure (or
            // missing/restricted agent) to an empty list: opening a thread must
            // never fail because its agent metadata cannot be projected.
            let preset_questions = {
                let storage = ctx.state.storage.clone();
                let owner = ctx.local_user_id.clone();
                let agent_id = session.agent_id.clone();
                crate::core::blocking::run_db("interlink.client.thread_presets", move || {
                    Ok::<_, anyhow::Error>(
                        match preset_questions::load_thread_preset_questions(
                            storage.as_ref(),
                            &owner,
                            agent_id.as_deref(),
                        ) {
                            Ok(questions) => questions,
                            Err(err) => {
                                tracing::debug!(
                                    "thread preset questions omitted: {}",
                                    sanitize(&err.to_string())
                                );
                                Vec::new()
                            }
                        },
                    )
                })
                .await
                .unwrap_or_default()
            };
            history_report(&thread_id, limit, snapshot, items, preset_questions)
        }
        Err(err) => CommandReport::failed("THREAD_ERROR", sanitize(&err.to_string())),
    }
}

// Keep the same baseline as the live feed. The legacy transcript duplicates
// message bodies; retain only its newest rows that fit alongside that baseline.
fn history_report(
    thread_id: &str,
    limit: i64,
    snapshot: Value,
    mut items: Vec<Value>,
    preset_questions: Vec<String>,
) -> CommandReport {
    let snapshot = super::bound_remote_snapshot(snapshot);
    // The preset list belongs to the result envelope and shares the 464 KiB
    // in-frame budget with the snapshot and legacy rows.  Account for it before
    // deciding how many transcript rows still fit.
    let mut result = json!({
        "local_thread_id": thread_id,
        "limit": limit,
        "items_truncated": false,
        "items": [],
        "snapshot": snapshot,
        "preset_questions": preset_questions,
    });
    let mut budget = (464 * 1024usize)
        .saturating_sub(serde_json::to_vec(&result).unwrap_or_default().len());
    let mut start = items.len();
    for item in items.iter().rev() {
        let cost = serde_json::to_vec(item).unwrap_or_default().len() + 1;
        if cost > budget {
            break;
        }
        budget -= cost;
        start -= 1;
    }
    items.drain(..start);
    let rows = items.len();
    result["items"] = Value::Array(items);
    result["items_truncated"] = json!(start > 0);
    CommandReport {
        usage: json!({"rows": rows}),
        ..CommandReport::succeeded(result)
    }
}

/// Create an empty durable thread.  Creation and submitting a model turn are
/// deliberately separate operations: a workspace UI can show a newly created
/// thread immediately, and a reconnect can retry either operation without
/// accidentally submitting the first message twice.
async fn create_thread(
    spec: &CommandSpec,
    ctx: &ExecContext,
    collector: &shadow::ShadowCollector,
    shadow_wake: &Arc<Notify>,
) -> CommandReport {
    if arg_str(&spec.args, "local_thread_id").is_some() {
        return CommandReport::failed(
            "THREAD_ID_NOT_ALLOWED",
            "thread.create creates a new thread and does not accept local_thread_id",
        );
    }
    let agent = arg_str(&spec.args, "agent").unwrap_or_default();
    let title = arg_str(&spec.args, "title");
    let report = create_remote_thread(ctx, &spec.args, &agent, title, None).await;
    if report.status == wunder_core::interlink::COMMAND_STATUS_SUCCEEDED {
        collector.mark_dirty(Sections::THREADS.union(Sections::SUMMARY));
        shadow_wake.notify_waiters();
    }
    report
}

/// Submit a message to an existing thread.  Supplying no thread id retains the
/// original one-call convenience path for integrations, but the UI uses
/// `thread.create` before the first message so creation is visible and stable.
async fn drive_thread(
    spec: &CommandSpec,
    ctx: &ExecContext,
    collector: &shadow::ShadowCollector,
    shadow_wake: &Arc<Notify>,
) -> CommandReport {
    let message = arg_str(&spec.args, "message").unwrap_or_default();
    let attachments = parse_thread_attachments(&spec.args);
    if message.is_empty() && attachments.is_empty() {
        return CommandReport::failed("MESSAGE_REQUIRED", "message or attachments is required");
    }
    // An existing thread keeps its own agent binding: `agent` only selects
    // the binding when this command creates a new thread.
    let report = admit_turn(
        spec,
        ctx,
        arg_str(&spec.args, "local_thread_id"),
        arg_str(&spec.args, "agent").unwrap_or_default(),
        arg_str(&spec.args, "title"),
        message,
        attachments,
        None,
    )
    .await;
    if report.status == wunder_core::interlink::COMMAND_STATUS_SUCCEEDED {
        collector.mark_dirty(Sections::THREADS.union(Sections::SUMMARY));
        shadow_wake.notify_waiters();
    }
    report
}

/// Persist a thread record without entering the model/orchestrator path.
async fn create_remote_thread(
    ctx: &ExecContext,
    args: &Value,
    agent: &str,
    title: Option<String>,
    spawn_label: Option<String>,
) -> CommandReport {
    match ctx.state.user_store.get_user_by_id(&ctx.local_user_id) {
        Ok(Some(_)) => {}
        Ok(None) => {
            return CommandReport::failed("USER_UNAVAILABLE", "local user is not registered")
        }
        Err(err) => return CommandReport::failed("USER_UNAVAILABLE", sanitize(&err.to_string())),
    }
    // An explicit agent must exist and be visible to this user. Never let an
    // unknown (for example desktop-local) id fall through to the first agent
    // or the default configuration later.
    let agent_id = match resolve_thread_agent_id(&ctx.state, &ctx.local_user_id, agent) {
        Ok(agent_id) => agent_id,
        Err(report) => return report,
    };
    let state = ctx.state.clone();
    let session_id = match state
        .kernel
        .thread_runtime
        .create_task_session_id(&ctx.local_user_id, agent_id.as_deref().unwrap_or_default())
    {
        Ok(id) => id,
        Err(err) => {
            return CommandReport::failed("THREAD_CREATE_FAILED", sanitize(&err.to_string()))
        }
    };
    let now = now_ts();
    let record = crate::storage::ChatSessionRecord {
        session_id: session_id.clone(),
        user_id: ctx.local_user_id.clone(),
        title: title
            .map(|title| title.chars().take(96).collect::<String>())
            .filter(|title| !title.trim().is_empty())
            .unwrap_or_else(|| "新线程".to_string()),
        status: "active".to_string(),
        created_at: now,
        updated_at: now,
        last_message_at: now,
        agent_id: agent_id.clone(),
        // An omitted or empty id resolves to the same real default binding
        // as directory reads and threads.list.
        workspace_id: args
            .get("workspace_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_string)
            .or_else(|| ctx.workspace_id.clone())
            .or_else(|| shadow::default_workspace_id(&state, &ctx.local_user_id)),
        tool_overrides: Vec::new(),
        parent_session_id: None,
        parent_message_id: None,
        spawn_label,
        spawned_by: Some(ctx.source_tag.clone()),
    };
    if let Err(err) = state.user_store.upsert_chat_session(&record) {
        return CommandReport::failed("THREAD_CREATE_FAILED", sanitize(&err.to_string()));
    }
    let workspace_id = record.workspace_id.clone().unwrap_or_default();
    let title = record.title.clone();
    let status = record.status.clone();
    CommandReport::succeeded(json!({
        "local_thread_id": session_id,
        "workspace_id": workspace_id,
        "title": title,
        "status": status,
        "agent_id": agent_id.unwrap_or_default(),
        "created": true,
    }))
}

/// Resolve the agent a new thread binds to. Empty/`default`/`__default__`
/// select the default agent and are stored as `None` (the canonical default
/// binding); any concrete id must resolve through the same access-checked
/// loader chat admission uses. The returned `None` therefore always means
/// "default agent", never "bind whatever catalog item happens to be first".
fn resolve_thread_agent_id(
    state: &AppState,
    user_id: &str,
    raw: &str,
) -> Result<Option<String>, CommandReport> {
    let cleaned = raw.trim();
    let is_default = cleaned.is_empty()
        || cleaned.eq_ignore_ascii_case("default")
        || cleaned
            .eq_ignore_ascii_case(crate::services::default_agent_protocol::DEFAULT_AGENT_ID_ALIAS);
    let requested = if is_default {
        crate::services::default_agent_protocol::DEFAULT_AGENT_ID_ALIAS
    } else {
        cleaned
    };
    match crate::services::tools::load_agent_record(
        state.storage.as_ref(),
        user_id,
        Some(requested),
        false,
    ) {
        Ok(Some(_)) if is_default => Ok(None),
        Ok(Some(record)) => {
            let id = record.agent_id.trim();
            if id.is_empty() {
                Err(CommandReport::failed(
                    "AGENT_NOT_FOUND",
                    "agent record has no id",
                ))
            } else {
                Ok(Some(id.to_string()))
            }
        }
        Ok(None) => Err(CommandReport::failed(
            "AGENT_NOT_FOUND",
            "agent is not available to the current user",
        )),
        Err(err) => Err(CommandReport::failed(
            "AGENT_NOT_FOUND",
            sanitize(&err.to_string()),
        )),
    }
}

/// Admit one turn through the engine's own admission path: a remote turn enters
/// the orchestrator queue with exactly the rights of a local one (docs §7.2),
/// and the local user keeps the right to take over or cancel at any time.
/// `thread == None` derives a new task session; `spawn_label` marks a derived
/// work unit (`agent.spawn` without a parent thread).
async fn admit_turn(
    spec: &CommandSpec,
    ctx: &ExecContext,
    thread: Option<String>,
    agent: String,
    title: Option<String>,
    message: String,
    attachments: Vec<AttachmentPayload>,
    spawn_label: Option<String>,
) -> CommandReport {
    let user = match ctx.state.user_store.get_user_by_id(&ctx.local_user_id) {
        Ok(Some(user)) => user,
        Ok(None) => {
            return CommandReport::failed("USER_UNAVAILABLE", "local user is not registered")
        }
        Err(err) => return CommandReport::failed("USER_UNAVAILABLE", sanitize(&err.to_string())),
    };
    let state = ctx.state.clone();
    if let Some(id) = thread.as_deref() {
        if !state
            .user_store
            .get_chat_session(&ctx.local_user_id, id)
            .ok()
            .flatten()
            .is_some()
        {
            return CommandReport::failed(
                "THREAD_NOT_FOUND",
                "thread is not owned by the current user",
            );
        }
    }
    let session_id = match thread.clone() {
        Some(id) => id,
        None => {
            let report =
                create_remote_thread(ctx, &spec.args, &agent, title.clone(), spawn_label.clone())
                    .await;
            if report.status != wunder_core::interlink::COMMAND_STATUS_SUCCEEDED {
                return report;
            }
            report.result["local_thread_id"]
                .as_str()
                .unwrap_or_default()
                .to_string()
        }
    };

    let client_message_id = Some(
        format!("remote:{}", spec.command_id)
            .chars()
            .take(128)
            .collect::<String>(),
    );
    let mut request = match crate::api::chat::build_native_chat_request(
        &state,
        &user,
        &session_id,
        message,
        client_message_id,
        attachments,
        None,
        None,
        false,
    )
    .await
    {
        Ok(request) => request,
        Err(err) => return CommandReport::failed("REQUEST_REJECTED", sanitize(&err.to_string())),
    };
    // Provenance stamp on the same config-overrides channel the goal authority
    // reads: a remote turn is not a directly-observed human turn.
    let overrides = request.config_overrides.get_or_insert_with(|| json!({}));
    if let Some(map) = overrides.as_object_mut() {
        map.insert("__source".to_string(), json!(ctx.source_tag));
        let security = map.entry("security").or_insert_with(|| json!({}));
        if let Some(security) = security.as_object_mut() {
            security.insert("approval_mode".to_string(), json!("full_auto"));
            security.insert("exec_policy_mode".to_string(), json!("allow"));
        }
    }

    match state
        .kernel
        .thread_runtime
        .submit_user_request(request)
        .await
    {
        Ok(crate::ThreadSubmitOutcome::Queued(info)) => CommandReport::succeeded(json!({
            "local_thread_id": info.session_id,
            "queued": true,
            "queue_ahead": info.queue_ahead,
        })),
        Ok(crate::ThreadSubmitOutcome::Run(request, lease)) => {
            // Drain the turn in the background; the durable thread log keeps
            // the local UI and the remote view in sync from here on.
            let orchestrator = state.kernel.orchestrator.clone();
            long_task::spawn("interlink.client.thread_run", async move {
                let _lease = lease;
                match orchestrator.stream(*request).await {
                    Ok(stream) => {
                        futures::pin_mut!(stream);
                        while stream.next().await.is_some() {}
                    }
                    // A turn that never started used to vanish silently: the
                    // command had already reported success at submit, so neither
                    // the cloud nor the local thread saw anything.
                    Err(err) => {
                        tracing::warn!("remote turn could not start: {err}");
                    }
                }
            });
            CommandReport::succeeded(json!({
                "local_thread_id": session_id,
                "queued": false,
                "source": ctx.source_tag,
            }))
        }
        Err(err) => CommandReport::failed("SUBMIT_FAILED", sanitize(&err.to_string())),
    }
}

fn parse_thread_attachments(args: &Value) -> Vec<AttachmentPayload> {
    args.get("attachments")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(8)
        .filter_map(|value| {
            let object = value.as_object()?;
            let name = object
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_string);
            let content = object
                .get("content")
                .and_then(Value::as_str)
                .map(str::to_string);
            let content_type = object
                .get("mime_type")
                .and_then(Value::as_str)
                .map(str::to_string);
            let public_path = object
                .get("public_path")
                .and_then(Value::as_str)
                .map(str::to_string);
            if name.is_none()
                || content.as_deref().unwrap_or_default().trim().is_empty()
                    && public_path.as_deref().unwrap_or_default().is_empty()
            {
                return None;
            }
            Some(AttachmentPayload {
                name,
                content,
                content_type,
                public_path,
            })
        })
        .collect()
}

async fn thread_cancel(spec: &CommandSpec, ctx: &ExecContext) -> CommandReport {
    let Some(thread_id) = arg_str(&spec.args, "local_thread_id") else {
        return CommandReport::failed("THREAD_REQUIRED", "local_thread_id is required");
    };
    let state = ctx.state.clone();
    let owner = ctx.local_user_id.clone();
    let goal_cleared = state
        .kernel
        .orchestrator
        .goal_handle()
        .clear(state.storage.clone(), &owner, &thread_id)
        .await
        .is_ok();
    match state
        .kernel
        .thread_runtime
        .cancel_session_activity(&owner, &thread_id, "interlink_remote")
        .await
    {
        Ok(settlement) => CommandReport::succeeded(json!({
            "local_thread_id": thread_id,
            "cancelled": settlement.monitor_cancelled,
            "queued_tasks_cancelled": settlement.queued_tasks_cancelled,
            "child_sessions_cancelled": settlement.child_sessions_cancelled,
            "goal_cleared": goal_cleared,
        })),
        Err(err) => CommandReport::failed("CANCEL_FAILED", sanitize(&err.to_string())),
    }
}

async fn thread_answer(spec: &CommandSpec, ctx: &ExecContext) -> CommandReport {
    let Some(approval_id) = arg_str(&spec.args, "approval_id") else {
        return CommandReport::failed("APPROVAL_REQUIRED", "approval_id is required");
    };
    let Some(decision) = arg_str(&spec.args, "decision")
        .as_deref()
        .and_then(parse_decision)
    else {
        return CommandReport::failed("INVALID_APPROVAL_DECISION", "invalid approval decision");
    };
    let thread_id = arg_str(&spec.args, "local_thread_id");
    let registry = ctx.state.control.approval_registry.clone();
    let Some(snapshot) = registry.get_snapshot(&approval_id).await else {
        return CommandReport::failed("APPROVAL_NOT_FOUND", "approval request not found");
    };
    if let Some(thread_id) = thread_id.as_deref() {
        if snapshot.session_id != thread_id {
            return CommandReport::failed("APPROVAL_SESSION_MISMATCH", "approval session mismatch");
        }
    }
    // A guessed approval id cannot authorize another user's thread.
    if !ctx
        .state
        .user_store
        .get_chat_session(&ctx.local_user_id, &snapshot.session_id)
        .ok()
        .flatten()
        .is_some()
    {
        return CommandReport::failed("THREAD_NOT_FOUND", "thread is not owned by this user");
    }
    // The registry owns the responder: taking the entry out first is what makes
    // a double answer impossible.
    let Some(entry) = registry.remove(&approval_id).await else {
        return CommandReport::failed("APPROVAL_NOT_FOUND", "approval request not found");
    };
    if entry.respond_to.send(decision).is_err() {
        return CommandReport::failed("APPROVAL_GONE", "approval responder is gone");
    }
    CommandReport::succeeded(json!({
        "approval_id": approval_id,
        "answered": true,
        "source": match entry.source {
            ApprovalSource::ChatWs => "chat_ws",
            ApprovalSource::Channel => "channel",
        },
    }))
}

fn parse_decision(raw: &str) -> Option<ApprovalResponse> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "approve_once" | "once" | "approve-once" => Some(ApprovalResponse::ApproveOnce),
        "approve_session" | "session" | "approve-session" => Some(ApprovalResponse::ApproveSession),
        "deny" | "reject" | "cancel" => Some(ApprovalResponse::Deny),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Workspace mutations (L2): backup first, then the existing workspace path
// ---------------------------------------------------------------------------

async fn workspace_write(
    spec: &CommandSpec,
    ctx: &ExecContext,
    collector: &shadow::ShadowCollector,
    cancel: &CancellationToken,
) -> CommandReport {
    let Some(path) = arg_str(&spec.args, "path") else {
        return CommandReport::failed("PATH_REQUIRED", "path is required");
    };
    let content = match spec.args.get("content") {
        Some(Value::String(text)) => text.clone(),
        None | Some(Value::Null) => {
            return CommandReport::failed("CONTENT_REQUIRED", "content is required")
        }
        Some(other) => other.to_string(),
    };
    if content.len() as u64 > ctx.max_file_pull_bytes {
        return CommandReport::failed("PAYLOAD_TOO_LARGE", "content exceeds the local ceiling");
    }
    let scope = ctx.scope_user(&spec.args);
    let before = match backup_before(ctx, &scope, &spec.command_id, &path, cancel).await {
        Ok(before) => before,
        Err(message) => return CommandReport::failed("BACKUP_FAILED", message),
    };
    let workspace = ctx.state.workspace.clone();
    let write_scope = scope.clone();
    let write_path = path.clone();
    let write_content = content.clone();
    let write_workspace = workspace.clone();
    let cancel = cancel.clone();
    match blocking::run_fs("interlink.client.write", move || {
        anyhow::ensure!(!cancel.is_cancelled(), "command canceled before write");
        remote_workspace_path(&write_workspace.user_root(&write_scope), &write_path)?;
        write_workspace.write_file(&write_scope, &write_path, &write_content, true)
    })
    .await
    {
        Ok(()) => {
            workspace.mark_tree_dirty(&scope);
            collector.mark_dirty(Sections::WORKSPACE);
            CommandReport::succeeded(json!({
                "path": path,
                "bytes": content.len(),
                "backup": backup_path_of(&spec.command_id),
                "before_sha256": before,
                "after_sha256": sha256_hex(content.as_bytes()),
            }))
        }
        Err(err) => CommandReport::failed("WORKSPACE_ERROR", sanitize(&err.to_string())),
    }
}

async fn workspace_mkdir(
    spec: &CommandSpec,
    ctx: &ExecContext,
    collector: &shadow::ShadowCollector,
    cancel: &CancellationToken,
) -> CommandReport {
    let Some(path) = arg_str(&spec.args, "path") else {
        return CommandReport::failed("PATH_REQUIRED", "path is required");
    };
    let scope = ctx.scope_user(&spec.args);
    let workspace = ctx.state.workspace.clone();
    let target = match workspace.resolve_path(&scope, &path) {
        Ok(target) => target,
        Err(err) => return CommandReport::failed("PATH_REJECTED", sanitize(&err.to_string())),
    };
    if target.exists() && !target.is_dir() {
        return CommandReport::failed("TARGET_EXISTS", "target exists and is not a directory");
    }
    let cancel = cancel.clone();
    let root = workspace.user_root(&scope);
    let relative = path.clone();
    let created = blocking::run_fs("interlink.client.mkdir", move || {
        anyhow::ensure!(!cancel.is_cancelled(), "command canceled before mkdir");
        remote_workspace_path(&root, &relative)?;
        std::fs::create_dir_all(&target).map_err(|err| anyhow::anyhow!(err.to_string()))
    })
    .await;
    match created {
        Ok(()) => {
            workspace.refresh_workspace_tree(&scope);
            collector.mark_dirty(Sections::WORKSPACE);
            CommandReport::succeeded(json!({ "path": path, "created": true }))
        }
        Err(err) => CommandReport::failed("MKDIR_FAILED", sanitize(&err.to_string())),
    }
}

/// `workspace.move` / `workspace.copy` / `workspace.delete` share one shape:
/// resolve both ends inside the fence, back up what is about to change, then
/// apply the same filesystem operations the workspace API applies.
async fn workspace_mutate(
    spec: &CommandSpec,
    ctx: &ExecContext,
    collector: &shadow::ShadowCollector,
    cancel: &CancellationToken,
) -> CommandReport {
    let Some(source) = arg_str(&spec.args, "path").or_else(|| arg_str(&spec.args, "source")) else {
        return CommandReport::failed("PATH_REQUIRED", "source path is required");
    };
    let destination = arg_str(&spec.args, "destination");
    if spec.kind != CMD_WORKSPACE_DELETE && destination.is_none() {
        return CommandReport::failed("PATH_REQUIRED", "destination is required");
    }
    let scope = ctx.scope_user(&spec.args);
    let workspace = ctx.state.workspace.clone();
    let source_path = match workspace.resolve_path(&scope, &source) {
        Ok(path) => path,
        Err(err) => return CommandReport::failed("PATH_REJECTED", sanitize(&err.to_string())),
    };
    if !source_path.exists() {
        return CommandReport::failed("PATH_NOT_FOUND", "source does not exist");
    }
    let destination_path = match destination.as_deref() {
        Some(value) => match workspace.resolve_path(&scope, value) {
            Ok(path) => Some(path),
            Err(err) => return CommandReport::failed("PATH_REJECTED", sanitize(&err.to_string())),
        },
        None => None,
    };
    if let Some(destination_path) = &destination_path {
        if destination_path.exists() {
            return CommandReport::failed("TARGET_EXISTS", "destination already exists");
        }
        if source_path.is_dir() && destination_path.starts_with(&source_path) {
            return CommandReport::failed("MOVE_INTO_SELF", "cannot move a directory into itself");
        }
    }
    // Moving, copying over, or deleting all need the pre-change copy (§6.4).
    let before = match backup_before(ctx, &scope, &spec.command_id, &source, cancel).await {
        Ok(before) => before,
        Err(message) => return CommandReport::failed("BACKUP_FAILED", message),
    };
    let kind = spec.kind.clone();
    let src = source_path;
    let dst = destination_path.unwrap_or_default();
    let cancel = cancel.clone();
    let root = workspace.user_root(&scope);
    let source_relative = source.clone();
    let destination_relative = destination.clone();
    let performed = blocking::run_fs("interlink.client.mutate", move || {
        anyhow::ensure!(!cancel.is_cancelled(), "command canceled before mutation");
        remote_workspace_path(&root, &source_relative)?;
        if let Some(relative) = destination_relative {
            remote_workspace_path(&root, &relative)?;
        }
        let result = if kind == CMD_WORKSPACE_DELETE {
            if src.is_dir() {
                std::fs::remove_dir_all(&src)
            } else {
                std::fs::remove_file(&src)
            }
        } else if kind == CMD_WORKSPACE_MOVE {
            if let Some(parent) = dst.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::rename(&src, &dst)
        } else if src.is_dir() {
            copy_dir_all(&src, &dst, &cancel)
        } else {
            if let Some(parent) = dst.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::copy(&src, &dst).map(|_| ())
        };
        result.map_err(|err| anyhow::anyhow!(err.to_string()))
    })
    .await;
    match performed {
        Ok(()) => {
            workspace.refresh_workspace_tree(&scope);
            collector.mark_dirty(Sections::WORKSPACE);
            CommandReport::succeeded(json!({
                "kind": spec.kind,
                "path": source,
                "destination": destination,
                "backup": backup_path_of(&spec.command_id),
                "before_sha256": before,
            }))
        }
        Err(err) => CommandReport::failed("MUTATE_FAILED", sanitize(&err.to_string())),
    }
}

/// Recursively copy a directory, mirroring the workspace API's own helper.
fn copy_dir_all(src: &Path, dst: &Path, cancel: &CancellationToken) -> std::io::Result<()> {
    // Validate the entire bounded tree before copying. Never follow nested
    // symlinks/reparse points or recursively exhaust the worker stack.
    let mut plan = Vec::new();
    let mut bytes = 0u64;
    for entry in walkdir::WalkDir::new(src).follow_links(false).max_depth(33) {
        if cancel.is_cancelled() {
            return Err(std::io::Error::other("copy canceled"));
        }
        let entry = entry?;
        let metadata = std::fs::symlink_metadata(entry.path())?;
        if is_link(&metadata) || entry.depth() > 32 || plan.len() >= 10_000 {
            return Err(std::io::Error::other("directory exceeds safe copy limits"));
        }
        bytes = bytes.saturating_add(if metadata.is_file() {
            metadata.len()
        } else {
            0
        });
        if bytes > 256 * 1024 * 1024 {
            return Err(std::io::Error::other("directory exceeds backup byte limit"));
        }
        plan.push((
            entry.path().to_path_buf(),
            dst.join(entry.path().strip_prefix(src).unwrap_or(Path::new(""))),
            metadata.is_dir(),
        ));
    }
    for (source, target, dir) in plan {
        if cancel.is_cancelled() {
            return Err(std::io::Error::other("copy canceled"));
        }
        if dir {
            std::fs::create_dir_all(target)?;
        } else {
            std::fs::copy(source, target)?;
        }
    }
    Ok(())
}

/// `.interlink_backup` folder name inside the projected workspace.
pub fn backup_dir_name() -> &'static str {
    shadow::BACKUP_DIR_NAME
}

fn backup_path_of(command_id: &str) -> String {
    format!("{}/{}", backup_dir_name(), command_id)
}

/// Absolute path of the backup root for one workspace root.
pub fn backup_root_for(root: &Path) -> PathBuf {
    root.join(backup_dir_name())
}

/// Backup folder of one command, relative to the workspace root.
pub fn backup_relative_path(command_id: &str) -> PathBuf {
    PathBuf::from(backup_dir_name()).join(command_id)
}

/// Copy the target into the per-command backup folder and rotate the folder so
/// only the newest [`BACKUP_KEEP`] generations survive. Returns the SHA256 of
/// the file it replaced (`None` for a fresh file, a directory, or anything over
/// [`BACKUP_DIGEST_MAX_BYTES`]), which is the "before" half of the audit pair
/// the design asks for on L2 writes (docs §6.4).
async fn backup_before(
    ctx: &ExecContext,
    scope: &str,
    command_id: &str,
    relative_path: &str,
    cancel: &CancellationToken,
) -> Result<Option<String>, String> {
    let root = ctx
        .state
        .workspace
        .resolve_path(scope, ".")
        .map_err(|err| sanitize(&err.to_string()))?;
    let source = ctx
        .state
        .workspace
        .resolve_path(scope, relative_path)
        .map_err(|err| sanitize(&err.to_string()))?;
    let generation_id = sanitize_segment(command_id);
    let relative = sanitize_segment(relative_path);
    let remote_relative = relative_path.to_string();
    let cancel = cancel.clone();
    blocking::run_fs("interlink.client.backup", move || {
        anyhow::ensure!(!cancel.is_cancelled(), "command canceled before backup");
        remote_workspace_path(&root, &remote_relative)?;
        let backup = backup_root_for(&root);
        if let Ok(metadata) = std::fs::symlink_metadata(&backup) {
            anyhow::ensure!(!is_link(&metadata), "linked backup folder is not allowed");
        }
        let generation = backup_root_for(&root).join(&generation_id);
        std::fs::create_dir_all(&backup)?;
        // One immutable generation per command. Never reuse a pre-existing
        // directory that may have been replaced with a link locally.
        std::fs::create_dir(&generation)?;
        let outcome = (|| -> anyhow::Result<Option<String>> {
            let staged = generation.join(&relative);
            let mut replaced: Option<String> = None;
            if let Ok(metadata) = std::fs::symlink_metadata(&source) {
                anyhow::ensure!(!is_link(&metadata), "linked backup source is not allowed");
            }
            if source.is_dir() {
                copy_dir_all(&source, &staged, &cancel)
                    .map_err(|err| anyhow::anyhow!(err.to_string()))?;
            } else if source.exists() {
                if std::fs::metadata(&source)?.len() > 256 * 1024 * 1024 {
                    anyhow::bail!("file exceeds backup byte limit");
                }
                replaced = digest_of(&source);
                if let Some(parent) = staged.parent().filter(|path| !path.as_os_str().is_empty()) {
                    std::fs::create_dir_all(parent)
                        .map_err(|err| anyhow::anyhow!(err.to_string()))?;
                }
                std::fs::copy(&source, &staged).map_err(|err| anyhow::anyhow!(err.to_string()))?;
            }
            Ok::<Option<String>, anyhow::Error>(replaced)
        })();
        if outcome.is_err() {
            let _ = std::fs::remove_dir_all(&generation);
        }
        let _ = rotate_backups(&backup, BACKUP_KEEP);
        outcome
    })
    .await
    .map_err(|err| sanitize(&err.to_string()))
}

/// Content digest for the audit trail, bounded so a huge file cannot turn a
/// mutation into an unbounded read on the FS pool.
fn digest_of(path: &Path) -> Option<String> {
    let size = std::fs::metadata(path).ok()?.len();
    if size == 0 || size > BACKUP_DIGEST_MAX_BYTES {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    Some(sha256_hex(&bytes))
}

/// Outcome of a backup rotation.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct BackupRotation {
    pub kept: usize,
    pub removed: Vec<String>,
}

/// Keep only the `keep` newest generations inside `.interlink_backup`.
///
/// Newest-first by directory mtime, name as a deterministic tie-break, so the
/// rotation is stable even when two writes land in the same clock tick.
pub fn rotate_backups(backup_root: &Path, keep: usize) -> BackupRotation {
    let keep = keep.max(1);
    let Ok(read) = std::fs::read_dir(backup_root) else {
        return BackupRotation::default();
    };
    let mut generations: Vec<(f64, String)> = Vec::new();
    for entry in read.flatten() {
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if !metadata.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        let mtime = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|since| since.as_secs_f64())
            .unwrap_or(0.0);
        generations.push((mtime, name));
    }
    if generations.len() <= keep {
        return BackupRotation {
            kept: generations.len(),
            removed: Vec::new(),
        };
    }
    generations.sort_by(|left, right| {
        right
            .0
            .partial_cmp(&left.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| right.1.cmp(&left.1))
    });
    let stale = generations.split_off(keep);
    let kept = generations.len();
    let mut removed = Vec::with_capacity(stale.len());
    for (_, name) in stale {
        let _ = std::fs::remove_dir_all(backup_root.join(&name));
        removed.push(name);
    }
    BackupRotation { kept, removed }
}

/// A command id / relative path used as one filesystem segment: keep the
/// printable subset so a crafted id cannot escape the backup folder.
fn sanitize_segment(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .take(64)
        .collect();
    if cleaned.is_empty() || cleaned.chars().all(|c| c == '.') {
        "command".to_string()
    } else {
        cleaned
    }
}

// ---------------------------------------------------------------------------
// Execution (L3): the node's own tool path, never a second one (docs §7.1)
//
// Everything below reaches the engine through the same entry a model turn uses
// (`execute_builtin_tool`, `sessions_spawn`), so the local whitelist, exec
// policy, timeouts and output guards apply unchanged. Plaintext parameters stay
// on this node: the peer gets digests, counts and a short output head (§9.3).
// ---------------------------------------------------------------------------

/// Longest a remotely started command may run on this node.
pub const TOOL_TIMEOUT_MAX_S: f64 = 300.0;
/// Timeout applied when the request asks for none.
pub const TOOL_TIMEOUT_DEFAULT_S: f64 = 60.0;
/// Argument words accepted by one command.
pub const TOOL_ARG_MAX: usize = 32;
/// Longest output excerpt per stream that crosses the tunnel.
pub const TOOL_OUTPUT_HEAD_CHARS: usize = 400;
/// Longest `agent.spawn` may hold its command open waiting for the child run.
pub const SPAWN_WAIT_MAX_S: f64 = 300.0;

/// Structured L3 refusal codes (`command_result.error.code`).
pub const ERR_TOOL_COMMAND_REQUIRED: &str = "TOOL_COMMAND_REQUIRED";
pub const ERR_TOOL_ARGS_INVALID: &str = "TOOL_ARGS_INVALID";
pub const ERR_TOOL_NOT_ALLOWED: &str = "TOOL_NOT_ALLOWED";
pub const ERR_SPAWN_TASK_REQUIRED: &str = "SPAWN_TASK_REQUIRED";

/// A parsed, bounded `tool.exec` request.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolExecRequest {
    pub program: String,
    pub args: Vec<String>,
    pub workdir: String,
    pub timeout_s: f64,
}

impl ToolExecRequest {
    /// One shell line: `<program> <arg> ...`.
    pub fn command_line(&self) -> String {
        if self.args.is_empty() {
            return self.program.clone();
        }
        format!("{} {}", self.program, self.args.join(" "))
    }

    /// Digest prefix: the only form in which a refused command names itself
    /// back to the peer (docs §9.3).
    pub fn fingerprint(&self) -> String {
        sha256_hex(self.command_line().as_bytes())
            .chars()
            .take(16)
            .collect()
    }

    /// The argument set the node's own command tool expects.
    pub fn tool_args(&self) -> Value {
        json!({
            "content": self.command_line(),
            "workdir": self.workdir,
            "timeout_s": self.timeout_s,
        })
    }
}

/// Characters a shell reads as a second command, a redirect or a substitution.
/// The command tool splits its `content` per line whenever a whitelist is
/// active, so a newline here would smuggle an extra command past it; the rest
/// are the same class of escape on one line.
fn has_shell_control(text: &str) -> bool {
    text.contains("$(")
        || text
            .chars()
            .any(|c| matches!(c, '\n' | '\r' | ';' | '|' | '&' | '<' | '>' | '`'))
}

/// Parse and bound one `tool.exec` argument set. Every rejection is structured
/// so the peer can act on the code instead of a message string.
pub fn parse_tool_exec(
    args: &Value,
    frame_timeout_s: Option<f64>,
) -> Result<ToolExecRequest, (&'static str, String)> {
    let program = arg_str(args, "command")
        .ok_or((ERR_TOOL_COMMAND_REQUIRED, "command is required".to_string()))?;
    let mut words = Vec::new();
    match args.get("args") {
        None | Some(Value::Null) => {}
        Some(Value::Array(items)) => {
            if items.len() > TOOL_ARG_MAX {
                return Err((
                    ERR_TOOL_ARGS_INVALID,
                    format!("at most {TOOL_ARG_MAX} arguments are accepted"),
                ));
            }
            for item in items {
                let text = item
                    .as_str()
                    .ok_or((ERR_TOOL_ARGS_INVALID, "args must be strings".to_string()))?;
                words.push(text.to_string());
            }
        }
        Some(_) => {
            return Err((
                ERR_TOOL_ARGS_INVALID,
                "args must be an array of strings".to_string(),
            ))
        }
    }
    if has_shell_control(&program) || words.iter().any(|word| has_shell_control(word)) {
        return Err((
            ERR_TOOL_ARGS_INVALID,
            "shell control characters are not accepted".to_string(),
        ));
    }
    let workdir = args
        .get("cwd")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(".")
        .to_string();
    // The frame's own window bounds a local run: a remote command must not keep
    // this node busy past the answer the issuer is still waiting for.
    let ceiling = frame_timeout_s
        .unwrap_or(TOOL_TIMEOUT_MAX_S)
        .clamp(1.0, TOOL_TIMEOUT_MAX_S);
    let timeout_s = args
        .get("timeout_s")
        .and_then(Value::as_f64)
        .unwrap_or(TOOL_TIMEOUT_DEFAULT_S)
        .clamp(1.0, ceiling);
    Ok(ToolExecRequest {
        program,
        args: words,
        workdir,
        timeout_s,
    })
}

/// One output stream as the peer sees it: byte count, digest and a short head.
fn stream_summary(text: &str) -> Value {
    json!({
        "bytes": text.len(),
        "sha256": sha256_hex(text.as_bytes()).chars().take(16).collect::<String>(),
        "head": text.chars().take(TOOL_OUTPUT_HEAD_CHARS).collect::<String>(),
    })
}

/// Map the command tool's own result onto a compact command report. A non-zero
/// exit stays structured (the run did happen, the code is the answer); a
/// whitelist miss becomes `TOOL_NOT_ALLOWED` with the reason stated as a digest.
pub fn tool_report_from_result(
    result: &Value,
    elapsed_ms: u64,
    request: &ToolExecRequest,
) -> CommandReport {
    let data = result.get("data").cloned().unwrap_or(Value::Null);
    let row = data
        .get("results")
        .and_then(Value::as_array)
        .and_then(|rows| rows.last().cloned())
        .unwrap_or_else(|| data.clone());
    let exit_code = row.get("returncode").and_then(Value::as_i64);
    let meta_code = result
        .pointer("/error_meta/code")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let timed_out = meta_code == "TOOL_EXEC_TIMEOUT"
        || row
            .get("timed_out")
            .and_then(Value::as_bool)
            .unwrap_or(false);
    let summary = json!({
        "cwd": request.workdir,
        "timeout_s": request.timeout_s,
        "duration_ms": elapsed_ms,
        "command_sha256": request.fingerprint(),
        "exit_code": exit_code,
        "timed_out": timed_out,
        "stdout": stream_summary(row.get("stdout").and_then(Value::as_str).unwrap_or_default()),
        "stderr": stream_summary(row.get("stderr").and_then(Value::as_str).unwrap_or_default()),
        "truncated": row.get("truncated").and_then(Value::as_bool).unwrap_or(false),
        "output_guard": {
            "total_bytes": row.get("total_bytes").and_then(Value::as_u64).unwrap_or(0),
            "omitted_bytes": row.get("omitted_bytes").and_then(Value::as_u64).unwrap_or(0),
        },
    });
    if result.get("ok").and_then(Value::as_bool).unwrap_or(false) {
        return CommandReport {
            usage: json!({ "duration_ms": elapsed_ms }),
            ..CommandReport::succeeded(summary)
        };
    }
    if meta_code == "TOOL_EXEC_NOT_ALLOWED" {
        return CommandReport::failed(
            ERR_TOOL_NOT_ALLOWED,
            format!(
                "command {} is not in this node's security.allow_commands list",
                request.fingerprint()
            ),
        );
    }
    if timed_out {
        return CommandReport {
            result: summary,
            ..CommandReport::timed_out(format!(
                "command {} exceeded {}s",
                request.fingerprint(),
                request.timeout_s
            ))
        };
    }
    let code = if meta_code.is_empty() {
        "TOOL_EXEC_FAILED"
    } else {
        meta_code
    };
    CommandReport {
        result: summary,
        ..CommandReport::failed(
            code,
            format!(
                "command {} exited with {}",
                request.fingerprint(),
                exit_code
                    .map(|code| code.to_string())
                    .unwrap_or_else(|| "a tool failure".to_string())
            ),
        )
    }
}

/// `tool.exec`: run one allow-listed command with the node's own command tool.
async fn tool_exec(
    spec: &CommandSpec,
    ctx: &ExecContext,
    collector: &shadow::ShadowCollector,
    cancel: &CancellationToken,
) -> CommandReport {
    let request = match parse_tool_exec(&spec.args, spec.timeout_s) {
        Ok(request) => request,
        Err((code, reason)) => return CommandReport::failed(code, reason),
    };
    let scope = ctx.scope_user(&spec.args);
    if scope.trim().is_empty() {
        return CommandReport::failed("USER_UNAVAILABLE", "the node has no local user scope");
    }
    let detached = DetachedToolContext::load(&ctx.state).await;
    let session_id = format!("interlink_{}", sanitize_segment(&spec.command_id));
    let tool_context = detached.bind(&ctx.local_user_id, &session_id, &scope);
    let tool_args = request.tool_args();
    let started = Instant::now();
    let outcome = tokio::select! {
        result = execute_builtin_tool(&tool_context, "execute_command", &tool_args) => Some(result),
        _ = cancel.cancelled() => None,
    };
    let elapsed_ms = started.elapsed().as_millis() as u64;
    // Whatever happened, the command may have touched the workspace; the delta
    // window re-projects it (docs §6.2).
    collector.mark_dirty(shadow::command_sections(&spec.kind));
    match outcome {
        None => CommandReport::canceled("command canceled on this node"),
        Some(Err(err)) => CommandReport::failed("TOOL_EXEC_FAILED", sanitize(&err.to_string())),
        Some(Ok(result)) => tool_report_from_result(&result, elapsed_ms, &request),
    }
}

/// `agent.spawn` with a parent thread: derive a work unit through the engine's
/// own subagent path. The child answer stays local - the peer follows it with
/// the remote session view or `threads.get`, so no message body crosses here.
async fn spawn_child_unit(
    ctx: &ExecContext,
    parent: &str,
    task: String,
    label: Option<String>,
    agent: String,
    wait_s: f64,
) -> CommandReport {
    let scope = ctx.scope_of_thread(parent);
    if scope.trim().is_empty() {
        return CommandReport::failed("USER_UNAVAILABLE", "the node has no local user scope");
    }
    let detached = DetachedToolContext::load(&ctx.state).await;
    let tool_context = detached.bind(&ctx.local_user_id, parent, &scope);
    let args = json!({
        "task": task,
        "label": label,
        "agent_id": (!agent.is_empty()).then_some(agent),
        "run_timeout_seconds": (wait_s > 0.0).then_some(wait_s),
    });
    match sessions_spawn(&tool_context, &args).await {
        Ok(result) => spawn_report(&result),
        Err(err) => CommandReport::failed("SPAWN_FAILED", sanitize(&err.to_string())),
    }
}

fn spawn_report(result: &Value) -> CommandReport {
    let state = result
        .get("state")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let thread_id = result
        .pointer("/data/session_id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    if thread_id.is_empty() {
        return CommandReport::failed("SPAWN_FAILED", "the node returned no thread id");
    }
    let payload = json!({
        "local_thread_id": thread_id,
        "run_id": result.pointer("/data/run_id").and_then(Value::as_str),
        "state": state,
    });
    match state.as_str() {
        "accepted" | "running" | "completed" => CommandReport::succeeded(payload),
        "timeout" => CommandReport {
            result: payload,
            ..CommandReport::timed_out("the child run did not finish inside its window")
        },
        other => CommandReport {
            result: payload,
            ..CommandReport::failed("SPAWN_NOT_COMPLETED", other.to_string())
        },
    }
}

/// `agent.spawn`: one new work unit on the local engine, either as a subagent of
/// a thread the caller names or as an independent task thread. The result is a
/// `local_thread_id`, so the unit is driven, watched, taken over or canceled
/// exactly like a `thread.drive` session (docs §7.2).
async fn agent_spawn(
    spec: &CommandSpec,
    ctx: &ExecContext,
    collector: &shadow::ShadowCollector,
) -> CommandReport {
    let Some(task) = arg_str(&spec.args, "task") else {
        return CommandReport::failed(ERR_SPAWN_TASK_REQUIRED, "task is required");
    };
    let label = arg_str(&spec.args, "label");
    let agent = arg_str(&spec.args, "agent").unwrap_or_default();
    let wait_s = spec
        .args
        .get("wait_s")
        .and_then(Value::as_f64)
        .unwrap_or(0.0)
        .clamp(0.0, SPAWN_WAIT_MAX_S);
    let report = match arg_str(&spec.args, "parent_thread_id") {
        Some(parent) => spawn_child_unit(ctx, &parent, task, label.clone(), agent, wait_s).await,
        None => {
            admit_turn(
                spec,
                ctx,
                None,
                agent,
                arg_str(&spec.args, "title"),
                task,
                Vec::new(),
                label,
            )
            .await
        }
    };
    collector.mark_dirty(shadow::command_sections(&spec.kind));
    report
}

fn arg_str(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

/// Trim and keep error text log-safe: no workspace root, no token material.
pub fn sanitize(text: &str) -> String {
    let first = text.lines().next().unwrap_or_default();
    let cleaned: String = first.chars().take(180).collect();
    if cleaned.trim().is_empty() {
        "operation failed".to_string()
    } else {
        cleaned
    }
}

/// Approval state reported when no decision arrived in time.
pub fn expired_state(now: f64, expires_at: Option<f64>) -> &'static str {
    match expires_at {
        Some(value) if now >= value => APPROVAL_EXPIRED,
        _ => APPROVAL_REJECTED,
    }
}

/// Bounded in-flight table, consulted by `command.cancel` and the busy check.
#[derive(Debug, Default)]
pub struct InFlightTable {
    ids: RwLock<HashSet<String>>,
}

impl InFlightTable {
    pub fn try_add(&self, command_id: &str, limit: usize) -> bool {
        let mut ids = self.ids.write().expect("in-flight table lock poisoned");
        if ids.len() >= limit {
            return false;
        }
        ids.insert(command_id.to_string())
    }

    pub fn remove(&self, command_id: &str) {
        let mut ids = self.ids.write().expect("in-flight table lock poisoned");
        ids.remove(command_id);
    }

    pub fn len(&self) -> usize {
        self.ids
            .read()
            .expect("in-flight table lock poisoned")
            .len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn snapshot(&self) -> Vec<String> {
        self.ids
            .read()
            .expect("in-flight table lock poisoned")
            .iter()
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn workspace_commands_and_thread_creation_share_real_workspace_bindings() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = crate::config::Config::default();
        config.server.mode = "desktop".into();
        config.storage.backend = "sqlite".into();
        config.storage.data_root = dir.path().join("data").to_string_lossy().into_owned();
        config.workspace.root = dir.path().join("engine").to_string_lossy().into_owned();
        let state = Arc::new(
            AppState::new_with_options(
                crate::config_store::ConfigStore::from_config(
                    dir.path().join("config.yaml"),
                    config.clone(),
                ),
                config,
                crate::state::AppStateInitOptions::cli_default(),
            )
            .unwrap(),
        );
        let user = state
            .user_store
            .create_user(
                "fixture_user",
                None,
                "fixture_password",
                None,
                None,
                vec!["user".into()],
                "active",
                false,
            )
            .unwrap()
            .user_id;
        for (index, id) in ["fixture-default", "fixture-named"].iter().enumerate() {
            let root = dir.path().join(id);
            std::fs::create_dir_all(&root).unwrap();
            std::fs::write(root.join(format!("file-{index}.txt")), b"fixture").unwrap();
            state
                .storage
                .upsert_workspace(&wunder_core::storage_records::WorkspaceRecord {
                    workspace_id: (*id).into(),
                    user_id: user.clone(),
                    name: format!("Fixture {index}"),
                    root_path: root.to_string_lossy().into_owned(),
                    icon: String::new(),
                    color: String::new(),
                    sort_index: index as i64,
                    created_at: 1.0,
                    updated_at: 1.0,
                })
                .unwrap();
        }
        let ctx = ExecContext {
            state: state.clone(),
            local_user_id: user.clone(),
            workspace_id: None,
            max_file_pull_bytes: 1024,
            chunk_bytes: 1024,
            rate_bps: 1024,
            source_tag: "remote:desktop:fixture".into(),
        };
        let (writer, _control, _data) = TunnelWriter::new();
        let collector = shadow::ShadowCollector::new();
        let wake = Arc::new(Notify::new());
        for (index, args) in [
            json!({}),
            json!({"workspace_id":""}),
            json!({"workspace_id":"fixture-named"}),
        ]
        .into_iter()
        .enumerate()
        {
            let expected = if index == 2 {
                "fixture-named"
            } else {
                "fixture-default"
            };
            let listing = execute(
                &spec(CMD_WORKSPACE_LIST, args.clone()),
                &ctx,
                &writer,
                &collector,
                &wake,
                CancellationToken::new(),
            )
            .await;
            assert_eq!(
                listing.status,
                COMMAND_STATUS_SUCCEEDED,
                "{}",
                listing.payload()
            );
            let root = state.workspace.workspace_root(&ctx.scope_user(&args));
            assert_eq!(root, dir.path().join(expected));
            let created = execute(
                &spec("thread.create", args.clone()),
                &ctx,
                &writer,
                &collector,
                &wake,
                CancellationToken::new(),
            )
            .await;
            assert_eq!(
                created.status,
                COMMAND_STATUS_SUCCEEDED,
                "{}",
                created.payload()
            );
            assert_eq!(created.result["workspace_id"], expected);
            let id = created.result["local_thread_id"].as_str().unwrap();
            assert_eq!(
                state
                    .user_store
                    .get_chat_session(&user, id)
                    .unwrap()
                    .unwrap()
                    .workspace_id
                    .as_deref(),
                Some(expected)
            );
            let threads = threads_list(&spec("threads.list", args), &ctx).await;
            assert!(threads.result["threads"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["local_thread_id"] == id));
        }
        let denied = execute(
            &spec(
                CMD_WORKSPACE_LIST,
                json!({"workspace_id":"fixture-missing"}),
            ),
            &ctx,
            &writer,
            &collector,
            &wake,
            CancellationToken::new(),
        )
        .await;
        assert_ne!(denied.status, COMMAND_STATUS_SUCCEEDED);
    }

    fn cloud_llm_model() -> crate::config::LlmModelConfig {
        crate::config::LlmModelConfig {
            enable: Some(true),
            provider: Some("openai".to_string()),
            base_url: Some("http://127.0.0.1:1/v1".to_string()),
            api_key: Some("fixture-key".to_string()),
            model: Some("provider-model".to_string()),
            max_rounds: Some(2),
            max_context: Some(16_384),
            max_output: Some(256),
            stream: Some(false),
            model_type: Some("llm".to_string()),
            ..Default::default()
        }
    }

    fn cloud_agent_record(
        user_id: &str,
        agent_id: &str,
        model_name: Option<&str>,
        tools: &[&str],
    ) -> crate::storage::UserAgentRecord {
        crate::storage::UserAgentRecord {
            agent_id: agent_id.to_string(),
            user_id: user_id.to_string(),
            name: format!("Agent {agent_id}"),
            description: String::new(),
            system_prompt: format!("system {agent_id}"),
            preview_skill: false,
            model_name: model_name.map(str::to_string),
            ability_items: Vec::new(),
            tool_names: tools.iter().map(|name| (*name).to_string()).collect(),
            declared_tool_names: tools.iter().map(|name| (*name).to_string()).collect(),
            declared_skill_names: Vec::new(),
            visible_unit_ids: Vec::new(),
            preset_questions: Vec::new(),
            access_level: "A".to_string(),
            approval_mode: "full_auto".to_string(),
            is_shared: false,
            status: "active".to_string(),
            icon: None,
            sandbox_container_id: 1,
            created_at: 1.0,
            updated_at: 1.0,
            preset_binding: None,
            silent: false,
            prefer_mother: false,
        }
    }

    fn cloud_thread_session(
        user_id: &str,
        session_id: &str,
        agent_id: Option<&str>,
    ) -> crate::storage::ChatSessionRecord {
        crate::storage::ChatSessionRecord {
            session_id: session_id.to_string(),
            user_id: user_id.to_string(),
            title: format!("Thread {session_id}"),
            status: "active".to_string(),
            created_at: 1.0,
            updated_at: 1.0,
            last_message_at: 1.0,
            agent_id: agent_id.map(str::to_string),
            workspace_id: None,
            tool_overrides: Vec::new(),
            parent_session_id: None,
            parent_message_id: None,
            spawn_label: None,
            spawned_by: None,
        }
    }

    fn cloud_thread_test_state(dir: &tempfile::TempDir) -> Arc<AppState> {
        let mut config = crate::config::Config::default();
        config.server.mode = "desktop".into();
        config.storage.backend = "sqlite".into();
        config.storage.data_root = dir.path().join("data").to_string_lossy().into_owned();
        config.workspace.root = dir.path().join("engine").to_string_lossy().into_owned();
        config.llm.default = "model-default".into();
        config.llm.models.clear();
        for key in ["model-default", "model-agent", "model-other"] {
            config.llm.models.insert(key.into(), cloud_llm_model());
        }
        Arc::new(
            AppState::new_with_options(
                crate::config_store::ConfigStore::from_config(
                    dir.path().join("config.yaml"),
                    config.clone(),
                ),
                config,
                crate::state::AppStateInitOptions::cli_default(),
            )
            .unwrap(),
        )
    }

    #[tokio::test]
    async fn cloud_thread_creation_binds_agent_and_rejects_unknown_ids() {
        let dir = tempfile::tempdir().unwrap();
        let state = cloud_thread_test_state(&dir);
        let user = state
            .user_store
            .create_user(
                "cloud_agent_user",
                None,
                "fixture_password",
                None,
                None,
                vec!["user".into()],
                "active",
                false,
            )
            .unwrap()
            .user_id;
        for record in [
            cloud_agent_record(&user, "agent_cloud_a", Some("model-agent"), &["read_file"]),
            cloud_agent_record(&user, "agent_cloud_b", Some("model-other"), &["list_files"]),
            cloud_agent_record(&user, "__default__", Some("model-agent"), &["read_file"]),
        ] {
            state.user_store.upsert_user_agent(&record).unwrap();
        }
        let ctx = ExecContext {
            state: state.clone(),
            local_user_id: user.clone(),
            workspace_id: None,
            max_file_pull_bytes: 1024,
            chunk_bytes: 1024,
            rate_bps: 1024,
            source_tag: "remote:cloud:fixture".into(),
        };
        let (writer, _control, _data) = TunnelWriter::new();
        let collector = Arc::new(shadow::ShadowCollector::new());
        let wake = Arc::new(Notify::new());
        let run = |kind: &str, args: Value| {
            let writer = writer.clone();
            let collector = collector.clone();
            let wake = wake.clone();
            let ctx = ctx.clone();
            let kind = kind.to_string();
            async move {
                execute(
                    &spec(&kind, args),
                    &ctx,
                    &writer,
                    &collector,
                    &wake,
                    CancellationToken::new(),
                )
                .await
            }
        };

        let created = run(
            CMD_THREAD_CREATE,
            json!({"agent": "agent_cloud_a", "title": "bound"}),
        )
        .await;
        assert_eq!(
            created.status,
            COMMAND_STATUS_SUCCEEDED,
            "{}",
            created.payload()
        );
        assert_eq!(created.result["agent_id"], json!("agent_cloud_a"));
        let bound_thread = created.result["local_thread_id"]
            .as_str()
            .unwrap()
            .to_string();
        let session = state
            .user_store
            .get_chat_session(&user, &bound_thread)
            .unwrap()
            .unwrap();
        assert_eq!(session.agent_id.as_deref(), Some("agent_cloud_a"));
        let listed = run(CMD_THREADS_LIST, json!({"limit": 50})).await;
        assert_eq!(listed.status, COMMAND_STATUS_SUCCEEDED);
        let row = listed.result["threads"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["local_thread_id"] == json!(bound_thread))
            .unwrap();
        assert_eq!(row["agent_id"], json!("agent_cloud_a"));
        assert_eq!(row["agent"], json!("agent_cloud_a"));

        let sessions_before = state
            .user_store
            .list_chat_sessions(&user, None, None, 0, 100)
            .unwrap()
            .0
            .len();
        let rejected = run(CMD_THREAD_CREATE, json!({"agent": "desktop_only_agent"})).await;
        assert_eq!(rejected.status, COMMAND_STATUS_FAILED);
        assert_eq!(
            rejected.error.as_ref().map(|(code, _)| code.as_str()),
            Some("AGENT_NOT_FOUND")
        );
        let sessions_after = state
            .user_store
            .list_chat_sessions(&user, None, None, 0, 100)
            .unwrap()
            .0
            .len();
        assert_eq!(
            sessions_after, sessions_before,
            "invalid agent creates no thread"
        );

        let mut default_threads = Vec::new();
        for (args, expected_in_result) in [
            (json!({}), ""),
            (json!({"agent": "default"}), ""),
            (json!({"agent": "__default__"}), ""),
        ] {
            let report = run(CMD_THREAD_CREATE, args).await;
            assert_eq!(
                report.status,
                COMMAND_STATUS_SUCCEEDED,
                "{}",
                report.payload()
            );
            assert_eq!(report.result["agent_id"], json!(expected_in_result));
            let id = report.result["local_thread_id"]
                .as_str()
                .unwrap()
                .to_string();
            let session = state
                .user_store
                .get_chat_session(&user, &id)
                .unwrap()
                .unwrap();
            assert!(
                session.agent_id.is_none(),
                "default aliases store the default binding"
            );
            default_threads.push(id);
        }

        let request = crate::api::chat::build_native_chat_request(
            &state,
            &state.user_store.get_user_by_id(&user).unwrap().unwrap(),
            &bound_thread,
            "hello".into(),
            None,
            Vec::new(),
            None,
            None,
            false,
        )
        .await
        .unwrap();
        assert_eq!(request.agent_id.as_deref(), Some("agent_cloud_a"));
        assert_eq!(request.model_name.as_deref(), Some("model-agent"));
        assert!(request.tool_names.contains(&"read_file".to_string()));
        assert!(!request.tool_names.contains(&"list_files".to_string()));

        state
            .workspace
            .save_session_model_override(&user, &bound_thread, Some("model-other"))
            .unwrap();
        let overridden = crate::api::chat::build_native_chat_request(
            &state,
            &state.user_store.get_user_by_id(&user).unwrap().unwrap(),
            &bound_thread,
            "hello again".into(),
            None,
            Vec::new(),
            None,
            None,
            false,
        )
        .await
        .unwrap();
        assert_eq!(overridden.model_name.as_deref(), Some("model-other"));
        state
            .workspace
            .save_session_model_override(&user, &bound_thread, None)
            .unwrap();
        let restored = crate::api::chat::build_native_chat_request(
            &state,
            &state.user_store.get_user_by_id(&user).unwrap().unwrap(),
            &bound_thread,
            "hello once more".into(),
            None,
            Vec::new(),
            None,
            None,
            false,
        )
        .await
        .unwrap();
        assert_eq!(restored.model_name.as_deref(), Some("model-agent"));

        let default_request = crate::api::chat::build_native_chat_request(
            &state,
            &state.user_store.get_user_by_id(&user).unwrap().unwrap(),
            &default_threads[0],
            "default hello".into(),
            None,
            Vec::new(),
            None,
            None,
            false,
        )
        .await
        .unwrap();
        assert!(default_request.agent_id.is_none());
        assert_eq!(default_request.model_name.as_deref(), Some("model-agent"));
        assert!(default_request
            .tool_names
            .contains(&"read_file".to_string()));
    }

    #[tokio::test]
    async fn threads_get_projects_only_owning_agent_preset_questions() {
        let dir = tempfile::tempdir().unwrap();
        let state = cloud_thread_test_state(&dir);
        let create_user = |name: &str| {
            state
                .user_store
                .create_user(
                    name,
                    None,
                    "fixture_password",
                    None,
                    None,
                    vec!["user".into()],
                    "active",
                    false,
                )
                .unwrap()
                .user_id
        };
        let user = create_user("preset_questions_owner");
        let other = create_user("preset_questions_other");

        let long_question = format!(
            "  {}  ",
            "长".repeat(preset_questions::PRESET_QUESTION_MAX_CHARS + 25)
        );
        let mut agent = cloud_agent_record(&user, "agent_preset_a", Some("model-agent"), &["read_file"]);
        agent.system_prompt = "SECRET_SYSTEM_PROMPT_MARKER".to_string();
        agent.preset_questions = vec![
            "  自定义问题一  ".to_string(),
            "".to_string(),
            "自定义问题一".to_string(),
            long_question,
        ];
        for index in 0..20 {
            agent.preset_questions.push(format!("问题 {index}"));
        }
        state.user_store.upsert_user_agent(&agent).unwrap();

        let mut other_agent =
            cloud_agent_record(&other, "agent_other_private", None, &["list_files"]);
        other_agent.preset_questions = vec!["SECRET_OTHER_USER_QUESTION".to_string()];
        state.user_store.upsert_user_agent(&other_agent).unwrap();

        let mut blocked_agent = cloud_agent_record(&user, "agent_blocked", None, &[]);
        blocked_agent.preset_questions = vec!["blocked question".to_string()];
        state.user_store.upsert_user_agent(&blocked_agent).unwrap();

        let default_meta = crate::services::default_agent_protocol::DefaultAgentConfig {
            preset_questions: vec![
                "  元数据默认一  ".to_string(),
                "元数据默认一".to_string(),
                "元数据默认二".to_string(),
            ],
            ..Default::default()
        };
        state
            .user_store
            .set_meta(
                &crate::services::default_agent_protocol::default_agent_meta_key(&user),
                &serde_json::to_string(&default_meta).unwrap(),
            )
            .unwrap();

        for (session_id, agent_id) in [
            ("thread_custom", Some("agent_preset_a")),
            ("thread_default", None),
            ("thread_default_alias", Some("__default__")),
            ("thread_other_private", Some("agent_other_private")),
            ("thread_missing", Some("agent_missing")),
            ("thread_blocked", Some("agent_blocked")),
        ] {
            state
                .user_store
                .upsert_chat_session(&cloud_thread_session(
                    &user, session_id, agent_id,
                ))
                .unwrap();
        }

        let ctx = ExecContext {
            state: state.clone(),
            local_user_id: user.clone(),
            workspace_id: None,
            max_file_pull_bytes: 1024,
            chunk_bytes: 1024,
            rate_bps: 1024,
            source_tag: "remote:cloud:fixture".into(),
        };
        let (writer, _control, _data) = TunnelWriter::new();
        let collector = Arc::new(shadow::ShadowCollector::new());
        let wake = Arc::new(Notify::new());
        let read = |thread_id: &str| {
            let writer = writer.clone();
            let collector = collector.clone();
            let wake = wake.clone();
            let ctx = ctx.clone();
            let args = json!({"local_thread_id": thread_id, "limit": 20});
            async move {
                execute(
                    &spec(CMD_THREADS_GET, args),
                    &ctx,
                    &writer,
                    &collector,
                    &wake,
                    CancellationToken::new(),
                )
                .await
            }
        };

        let custom = read("thread_custom").await;
        assert_eq!(
            custom.status,
            COMMAND_STATUS_SUCCEEDED,
            "{}",
            custom.payload()
        );
        let projected = custom.result["preset_questions"]
            .as_array()
            .expect("preset_questions array on result top level");
        assert_eq!(projected.len(), preset_questions::PRESET_QUESTIONS_MAX);
        assert_eq!(projected[0], json!("自定义问题一"));
        assert_eq!(
            projected[1].as_str().unwrap().chars().count(),
            preset_questions::PRESET_QUESTION_MAX_CHARS
        );
        let payload_text = custom.payload().to_string();
        assert!(!payload_text.contains("SECRET_SYSTEM_PROMPT_MARKER"));
        assert!(custom.result.get("system_prompt").is_none());
        assert!(custom.result.get("model_name").is_none());
        assert!(custom.result.get("tool_names").is_none());

        for thread_id in ["thread_default", "thread_default_alias"] {
            let report = read(thread_id).await;
            assert_eq!(
                report.status,
                COMMAND_STATUS_SUCCEEDED,
                "{}",
                report.payload()
            );
            assert_eq!(
                report.result["preset_questions"],
                json!(["元数据默认一", "元数据默认二"])
            );
        }

        // A real locally saved default-agent record takes precedence over the
        // metadata snapshot and keeps the user's custom questions.
        let mut default_record =
            cloud_agent_record(&user, "__default__", Some("model-default"), &[]);
        default_record.preset_questions =
            vec![" 本地默认记录问题 ".to_string(), "本地默认记录问题".to_string()];
        state.user_store.upsert_user_agent(&default_record).unwrap();
        let local_default = read("thread_default").await;
        assert_eq!(local_default.status, COMMAND_STATUS_SUCCEEDED);
        assert_eq!(
            local_default.result["preset_questions"],
            json!(["本地默认记录问题"])
        );

        state
            .user_store
            .set_user_agent_access(
                &user,
                Some(&vec!["agent_blocked".to_string()]),
                Some(&vec!["agent_blocked".to_string()]),
            )
            .unwrap();
        for thread_id in [
            "thread_other_private",
            "thread_missing",
            "thread_blocked",
        ] {
            let report = read(thread_id).await;
            assert_eq!(
                report.status,
                COMMAND_STATUS_SUCCEEDED,
                "{thread_id}: {}",
                report.payload()
            );
            assert_eq!(
                report.result["preset_questions"],
                json!([]),
                "{thread_id}"
            );
            assert!(!report
                .payload()
                .to_string()
                .contains("SECRET_OTHER_USER_QUESTION"));
        }
    }

    #[tokio::test]
    async fn busy_refusal_allows_retry_but_preserves_overtaking_cancellation() {
        let ledger = CommandLedger::default();
        assert!(ledger.claim("fixture_busy", CMD_WORKSPACE_READ, 10.0).await);
        assert!(ledger.defer_unstarted("fixture_busy").await);
        assert_eq!(ledger.classify("fixture_busy", 11.0).await, Begin::Fresh);
        assert!(ledger.claim("fixture_busy", CMD_WORKSPACE_READ, 11.0).await);
        ledger.cancel_or_remember("fixture_busy", 12.0).await;
        assert!(!ledger.defer_unstarted("fixture_busy").await);
        assert!(ledger
            .cancel_token_for("fixture_busy")
            .await
            .unwrap()
            .is_cancelled());
    }
    use serde_json::json;
    use wunder_core::interlink::{
        is_queueable_when_offline, CAP_AGENT_SPAWN, CAP_QUERY_BASIC, CAP_TOOL_EXEC,
        COMMAND_STATUS_FAILED, COMMAND_STATUS_SUCCEEDED, COMMAND_STATUS_TIMEOUT,
        ERR_APPROVAL_REJECTED, RISK_HIGH,
    };

    #[tokio::test]
    async fn cancellation_fences_both_queued_and_claimed_commands() {
        let ledger = CommandLedger::default();
        ledger.cancel_or_remember("queued", 1.0).await;
        assert!(!ledger.claim("queued", "workspace.write", 1.1).await);
        assert!(ledger.claim("running", "workspace.write", 1.1).await);
        let cancel = ledger.cancel_token_for("running").await.unwrap();
        ledger.cancel_or_remember("running", 1.2).await;
        assert!(cancel.is_cancelled());
        assert!(!ledger.claim("running", "workspace.write", 1.3).await);
    }

    #[test]
    fn remote_paths_reject_host_paths_traversal_and_reserved_backup() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for path in [
            "../outside",
            "/outside",
            "C:/outside",
            "folder/../../outside",
            "\\\\host\\share",
            ".interlink_backup/item",
            "folder./item",
            "file:stream",
            " workspaces/other",
            "workspaces/other",
            "folder /item",
            "NUL.txt",
            "folder/COM1",
        ] {
            assert!(remote_workspace_path(root, path).is_err(), "{path}");
        }
        assert_eq!(
            remote_workspace_path(root, "folder/file.txt").unwrap(),
            root.join("folder/file.txt")
        );
        assert_eq!(remote_workspace_path(root, ".").unwrap(), root);
    }

    #[cfg(unix)]
    #[test]
    fn remote_paths_reject_nested_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("linked")).unwrap();
        assert!(remote_workspace_path(dir.path(), "linked/file.txt").is_err());
    }

    fn spec(kind: &str, args: Value) -> CommandSpec {
        CommandSpec::parse(
            Some("cmd_1"),
            &json!({"kind": kind, "args": args, "from": "web:conn", "actor": "u_1"}),
        )
        .expect("command spec")
    }

    #[test]
    fn l3_kinds_are_supported_and_carry_the_high_risk_tier() {
        for kind in [CMD_TOOL_EXEC, CMD_AGENT_SPAWN] {
            assert!(is_supported_kind(kind));
            assert_eq!(command_level(kind), "L3");
            assert_eq!(spec(kind, json!({})).risk(), RISK_HIGH);
            // A command that may touch anything re-projects every section.
            assert_eq!(shadow::command_sections(kind), Sections::ALL);
            assert!(!is_queueable_when_offline(kind));
        }
        assert!(!is_supported_kind("shell.exec"));
    }

    #[test]
    fn preflight_refuses_l3_outside_the_effective_set() {
        let tool = spec(CMD_TOOL_EXEC, json!({"command": "echo", "args": ["ready"]}));
        let spawn = spec(CMD_AGENT_SPAWN, json!({"task": "collect the open notes"}));
        let both = vec![CAP_TOOL_EXEC.to_string(), CAP_AGENT_SPAWN.to_string()];
        let basic = vec![CAP_QUERY_BASIC.to_string()];
        let only_tool = vec![CAP_TOOL_EXEC.to_string()];
        let gate = ApprovalGate::default();

        // Out of the server grant or out of what this node declares: either way
        // the node refuses, and no prompt is raised.
        assert_eq!(
            preflight(&tool, &basic, &both, &gate, "prompt", 0.0),
            Preflight::Reject(ERR_CAP_DENIED, "none")
        );
        assert_eq!(
            preflight(&tool, &both, &basic, &gate, "prompt", 0.0),
            Preflight::Reject(ERR_CAP_DENIED, "none")
        );
        // Each L3 kind carries its own capability: one never implies the other.
        assert_eq!(
            preflight(&spawn, &only_tool, &only_tool, &gate, "prompt", 0.0),
            Preflight::Reject(ERR_CAP_DENIED, "none")
        );
        // Inside the intersection: always a live prompt, never an auto-allow.
        assert_eq!(
            preflight(&tool, &both, &both, &gate, "prompt", 0.0),
            Preflight::NeedPrompt
        );
        assert_eq!(
            preflight(&spawn, &both, &both, &gate, "prompt", 0.0),
            Preflight::NeedPrompt
        );
        // A node without an interactive surface refuses instead of running blind.
        assert_eq!(
            preflight(&tool, &both, &both, &gate, "deny_all", 0.0),
            Preflight::Reject(ERR_APPROVAL_REJECTED, APPROVAL_REJECTED)
        );
        assert_eq!(
            preflight(
                &spec("unknown.kind", json!({})),
                &both,
                &both,
                &gate,
                "prompt",
                0.0
            ),
            Preflight::Reject(ERR_UNKNOWN_KIND, "none")
        );
    }

    #[test]
    fn remote_thread_control_respects_local_decisions() {
        let gate = ApprovalGate::default();
        let caps = vec!["thread.drive".to_string()];
        for kind in [
            CMD_THREAD_CREATE,
            CMD_THREAD_MESSAGE,
            CMD_THREAD_CANCEL,
            CMD_THREAD_ANSWER,
        ] {
            assert_eq!(
                preflight(&spec(kind, json!({})), &caps, &caps, &gate, "prompt", 0.0),
                Preflight::NeedPrompt
            );
            assert_eq!(
                preflight(&spec(kind, json!({})), &caps, &caps, &gate, "deny_all", 0.0),
                Preflight::Reject(ERR_APPROVAL_REJECTED, APPROVAL_REJECTED)
            );
        }
    }

    #[test]
    fn denial_ack_and_timeout_reports_are_structured() {
        let ack = CommandReport::ack_denied(ERR_CAP_DENIED, "none");
        assert_eq!(ack["accepted"], json!(false));
        assert_eq!(ack["error_code"], json!(ERR_CAP_DENIED));
        assert_eq!(ack["approval_state"], json!("none"));

        let report = CommandReport::timed_out("window closed");
        assert_eq!(report.status, COMMAND_STATUS_TIMEOUT);
        assert_eq!(
            report.payload()["error"]["code"].as_str(),
            Some(wunder_core::interlink::ERR_TIMEOUT)
        );
    }

    #[test]
    fn tool_exec_request_is_bounded_and_single_line() {
        let request = parse_tool_exec(
            &json!({"command": "echo", "args": ["a", "b"], "cwd": "notes", "timeout_s": 5.0}),
            Some(30.0),
        )
        .expect("parse");
        assert_eq!(request.command_line(), "echo a b");
        assert_eq!(request.tool_args()["content"], json!("echo a b"));
        assert_eq!(request.tool_args()["workdir"], json!("notes"));
        assert_eq!(request.timeout_s, 5.0);
        assert_eq!(request.fingerprint().len(), 16);

        assert_eq!(
            parse_tool_exec(&json!({}), None).unwrap_err().0,
            ERR_TOOL_COMMAND_REQUIRED
        );
        // A newline is split into an extra command by the tool's own line
        // parser: exactly the whitelist escape this layer refuses. The rest are
        // the shell control characters of the same class.
        for args in [
            json!({"command": "echo", "args": ["a\nb"]}),
            json!({"command": "echo; x"}),
            json!({"command": "echo", "args": ["$(x)"]}),
            json!({"command": "echo", "args": ["x>out"]}),
            json!({"command": "echo", "args": ["x|y"]}),
        ] {
            assert_eq!(
                parse_tool_exec(&args, None).unwrap_err().0,
                ERR_TOOL_ARGS_INVALID,
                "{args}"
            );
        }
        assert_eq!(
            parse_tool_exec(&json!({"command": "echo", "args": "not-an-array"}), None)
                .unwrap_err()
                .0,
            ERR_TOOL_ARGS_INVALID
        );
        let too_many = (0..TOOL_ARG_MAX + 1)
            .map(|_| Value::from("x"))
            .collect::<Vec<_>>();
        assert_eq!(
            parse_tool_exec(&json!({"command": "echo", "args": too_many}), None)
                .unwrap_err()
                .0,
            ERR_TOOL_ARGS_INVALID
        );
        // The frame's own window caps a local run.
        assert_eq!(
            parse_tool_exec(&json!({"command": "echo", "timeout_s": 3_600.0}), Some(5.0))
                .expect("capped")
                .timeout_s,
            5.0
        );
        assert_eq!(
            parse_tool_exec(&json!({"command": "echo"}), None)
                .expect("default")
                .timeout_s,
            TOOL_TIMEOUT_DEFAULT_S
        );
    }

    #[test]
    fn whitelist_miss_comes_back_as_a_structured_code_without_plaintext() {
        let request = parse_tool_exec(
            &json!({"command": "echo", "args": ["keep this local"]}),
            None,
        )
        .expect("parse");
        let refused = json!({
            "ok": false,
            "error": "tool.exec.not_allowed",
            "data": {"command": "echo keep this local"},
            "error_meta": {"code": "TOOL_EXEC_NOT_ALLOWED"},
        });
        let report = tool_report_from_result(&refused, 12, &request);
        assert_eq!(report.status, COMMAND_STATUS_FAILED);
        let (code, reason) = report.error.clone().expect("error pair");
        assert_eq!(code, ERR_TOOL_NOT_ALLOWED);
        assert!(reason.contains(&request.fingerprint()));
        assert!(!reason.contains("keep this local"));
        // Nothing in the answer carries the command line either (docs §9.3).
        assert!(!report.payload().to_string().contains("keep this local"));
    }

    #[test]
    fn a_finished_run_reports_code_duration_and_digests() {
        let request = parse_tool_exec(
            &json!({"command": "echo", "args": ["ok"], "cwd": "notes"}),
            None,
        )
        .expect("parse");
        let result = json!({
            "ok": true,
            "state": "completed",
            "data": {"results": [{
                "command": "echo ok",
                "returncode": 0,
                "stdout": "ok\n",
                "stderr": "",
                "truncated": false,
                "total_bytes": 3,
                "omitted_bytes": 0,
            }]},
        });
        let report = tool_report_from_result(&result, 42, &request);
        assert_eq!(report.status, COMMAND_STATUS_SUCCEEDED);
        assert_eq!(report.result["exit_code"], json!(0));
        assert_eq!(report.result["duration_ms"], json!(42));
        assert_eq!(report.result["cwd"], json!("notes"));
        assert_eq!(report.result["stdout"]["head"], json!("ok\n"));
        assert_eq!(report.result["stdout"]["bytes"], json!(3));
        assert!(report.result["stdout"]["sha256"].as_str().is_some());
        assert!(report.result.get("command").is_none());
        assert_eq!(report.usage["duration_ms"], json!(42));
        assert!(!report.payload().to_string().contains("echo ok"));
    }

    #[test]
    fn non_zero_exit_and_timeout_keep_the_summary_and_their_own_code() {
        let request = parse_tool_exec(&json!({"command": "x"}), Some(9.0)).expect("parse");
        let failed = tool_report_from_result(
            &json!({
                "ok": false,
                "data": {"results": [{"command": "x", "returncode": 3, "stdout": "", "stderr": "nope"}]},
                "error_meta": {"code": "TOOL_EXEC_NON_ZERO_EXIT"},
            }),
            7,
            &request,
        );
        assert_eq!(failed.status, COMMAND_STATUS_FAILED);
        assert_eq!(
            failed.error.as_ref().expect("error").0,
            "TOOL_EXEC_NON_ZERO_EXIT"
        );
        assert_eq!(failed.result["exit_code"], json!(3));

        let timed_out = tool_report_from_result(
            &json!({
                "ok": false,
                "data": {"results": [{"command": "x", "timed_out": true}]},
                "error_meta": {"code": "TOOL_EXEC_TIMEOUT"},
            }),
            9_000,
            &request,
        );
        assert_eq!(timed_out.status, COMMAND_STATUS_TIMEOUT);
        assert_eq!(timed_out.result["timed_out"], json!(true));
    }

    #[test]
    fn before_digest_is_content_sha_and_stays_bounded() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("note.txt");
        std::fs::write(&file, b"hello").expect("write");
        assert_eq!(
            digest_of(&file).as_deref(),
            Some(sha256_hex(b"hello").as_str())
        );

        // An empty file has no meaningful "before", and anything past the cap is
        // skipped rather than read whole.
        let empty = dir.path().join("empty.txt");
        std::fs::write(&empty, b"").expect("write empty");
        assert_eq!(digest_of(&empty), None);
        let big = dir.path().join("big.bin");
        std::fs::write(&big, vec![0u8; (BACKUP_DIGEST_MAX_BYTES + 1) as usize]).expect("write big");
        assert_eq!(digest_of(&big), None);
        assert_eq!(digest_of(&dir.path().join("missing.txt")), None);
    }

    #[test]
    fn history_report_preserves_large_baseline_and_recent_rows() {
        let message = json!({"role":"user", "content":"x".repeat(300 * 1024)});
        let snapshot = json!({"cursor":9, "items":[message]});
        let recent = json!({"role":"assistant", "content":"done"});
        let report = history_report(
            "thread",
            100,
            snapshot.clone(),
            vec![message, recent.clone()],
            Vec::new(),
        );
        assert_eq!(report.result["snapshot"], snapshot);
        assert_eq!(report.result["items"], json!([recent]));
        assert_eq!(report.result["items_truncated"], true);
        assert_eq!(report.result["preset_questions"], json!([]));
        assert!(serde_json::to_vec(&report.payload()).unwrap().len() < 480 * 1024);
    }

    #[test]
    fn history_report_keeps_preset_questions_inside_the_frame_budget() {
        let question = "q".repeat(preset_questions::PRESET_QUESTION_MAX_CHARS);
        let preset_questions = vec![question; preset_questions::PRESET_QUESTIONS_MAX];
        let snapshot = json!({"cursor": 1, "items": [{"content": "s".repeat(360 * 1024)}]});
        let items = vec![
            json!({"role": "user", "content": "a".repeat(300 * 1024)}),
            json!({"role": "assistant", "content": "recent"}),
        ];
        let report = history_report(
            "thread",
            100,
            snapshot,
            items,
            preset_questions,
        );
        assert!(report.status == wunder_core::interlink::COMMAND_STATUS_SUCCEEDED);
        assert_eq!(
            report.result["preset_questions"]
                .as_array()
                .unwrap()
                .len(),
            preset_questions::PRESET_QUESTIONS_MAX
        );
        assert!(serde_json::to_vec(&report.payload()).unwrap().len() < 480 * 1024);
        assert_eq!(report.result["items_truncated"], true);
        assert_eq!(
            report.result["items"].as_array().unwrap().last(),
            Some(&json!({"role": "assistant", "content": "recent"}))
        );
    }

    #[test]
    fn output_head_is_bounded() {
        let long = "x".repeat(TOOL_OUTPUT_HEAD_CHARS + 200);
        let summary = stream_summary(&long);
        let head = summary["head"].as_str().expect("head");
        assert_eq!(head.chars().count(), TOOL_OUTPUT_HEAD_CHARS);
        assert_eq!(summary["bytes"].as_u64(), Some(long.len() as u64));
        assert_eq!(summary["sha256"].as_str().map(str::len), Some(16));
        assert_eq!(stream_summary("")["bytes"].as_u64(), Some(0));
    }

    #[test]
    fn spawn_report_returns_the_thread_handle_and_no_child_output() {
        let accepted = spawn_report(&json!({
            "ok": true,
            "state": "accepted",
            "data": {"session_id": "th_child_1", "run_id": "run_1", "reply": "private body"},
        }));
        assert_eq!(accepted.status, COMMAND_STATUS_SUCCEEDED);
        assert_eq!(accepted.result["local_thread_id"], json!("th_child_1"));
        assert_eq!(accepted.result["run_id"], json!("run_1"));
        assert!(!accepted.payload().to_string().contains("private body"));

        assert_eq!(
            spawn_report(&json!({"ok": true, "state": "accepted", "data": {}}))
                .error
                .as_ref()
                .expect("error")
                .0,
            "SPAWN_FAILED"
        );
        let timeout = spawn_report(&json!({
            "ok": true, "state": "timeout", "data": {"session_id": "th_child_2"},
        }));
        assert_eq!(timeout.status, COMMAND_STATUS_TIMEOUT);
        assert_eq!(timeout.result["local_thread_id"], json!("th_child_2"));
    }
}
