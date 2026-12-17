use crate::core::long_task;
use crate::monitor::MonitorState;
use crate::orchestrator::Orchestrator;
use crate::orchestrator_constants::OBSERVATION_PREFIX;
use crate::schemas::WunderRequest;
use crate::services::stream_events::StreamEventService;
use crate::storage::{ChatSessionRecord, SessionRunRecord, StorageBackend};
use anyhow::{anyhow, Result};
use chrono::Utc;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::Arc;
use tracing::warn;

mod completions;
pub(crate) use completions::is_auto_wake_consumed;
use completions::Completion;
pub(crate) mod context;
#[cfg(test)]
mod lifecycle_tests;
#[path = "subagents/message_payload.rs"]
mod message_payload;
pub(crate) mod recovery;
pub(crate) mod runtime_progress;
pub(crate) mod title;
pub(crate) mod tree;

pub const AUTO_WAKE_CONFIG_KEY: &str = "_subagent_auto_wake";
pub const HIDE_START_QUESTION_CONFIG_KEY: &str = "_subagent_hide_start_question";
pub const SKIP_STREAM_CLEAR_CONFIG_KEY: &str = "_subagent_skip_stream_clear";
pub const HIDDEN_USER_MESSAGE_CONFIG_KEY: &str = "_subagent_hidden_user_message";
pub const SKIP_AUTO_MEMORY_CONFIG_KEY: &str = "_subagent_skip_auto_memory_extract";
pub const HIDDEN_HISTORY_META_TYPE: &str = "subagent_hidden_observation";

const PARENT_TURN_REF_PREFIX: &str = "subagent_turn:";
const DEFAULT_LIST_LIMIT: i64 = 200;
const MAX_LIST_LIMIT: i64 = 500;
const AUTO_WAKE_OBSERVATION_MAX_CHARS: usize = 240;
/// How many recent runs of one child thread the runtime status projection
/// looks at before it settles on the run that describes the task. Bounded so a
/// child with a long follow-up history never costs a full table scan.
const RUNTIME_ITEM_RUN_SCAN_LIMIT: i64 = 8;

#[derive(Debug, Clone)]
pub struct ParentTurnRef {
    pub user_round: i64,
    pub model_round: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct ParentDispatchConfig {
    pub(crate) cancellation_guard:
        Option<Arc<crate::services::runtime::thread::child_runs::ChildRunGuard>>,
    pub parent_session_id: String,
    pub dispatch_id: Option<String>,
    pub strategy: Option<String>,
    pub completion_mode: Option<String>,
    pub remaining_action: Option<String>,
    pub label: Option<String>,
    pub parent_turn_ref: Option<String>,
    pub parent_user_round: Option<i64>,
    pub parent_model_round: Option<i64>,
    pub emit_parent_events: bool,
    pub auto_wake: bool,
    /// 派生子任务时父线程的语言，用于唤醒说明与结果提示。
    pub language: String,
}

#[derive(Debug, Clone, Default)]
pub struct ParentSubagentListOptions {
    pub limit: Option<i64>,
    pub dispatch_id: Option<String>,
    pub parent_turn_ref: Option<String>,
    pub parent_user_round: Option<i64>,
    pub latest_turn_only: bool,
}

#[derive(Debug, Clone)]
struct SubagentRuntimeItem {
    session: ChatSessionRecord,
    run: Option<SessionRunRecord>,
    status: String,
    terminal: bool,
    failed: bool,
    summary: Option<String>,
    user_message: Option<String>,
    assistant_message: Option<String>,
    error_message: Option<String>,
    updated_time: f64,
    progress: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CompletionMode {
    All,
    Any,
    FirstSuccess,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RemainingAction {
    Keep,
    Interrupt,
    Close,
}

#[derive(Debug, Clone, Copy)]
struct CompletionProgress {
    completion_reached: bool,
    all_finished: bool,
    completed_reason: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct ParentTurnKey {
    user_round: i64,
    model_round: i64,
}

pub fn encode_parent_turn_ref(user_round: Option<i64>, model_round: Option<i64>) -> Option<String> {
    let user_round = user_round.unwrap_or(0);
    if user_round <= 0 {
        return None;
    }
    let model_round = model_round.unwrap_or(0).max(0);
    Some(format!(
        "{PARENT_TURN_REF_PREFIX}{user_round}:{model_round}"
    ))
}

pub fn decode_parent_turn_ref(value: Option<&str>) -> Option<ParentTurnRef> {
    let raw = value?.trim();
    let tail = raw.strip_prefix(PARENT_TURN_REF_PREFIX)?;
    let mut parts = tail.split(':');
    let user_round = parts.next()?.trim().parse::<i64>().ok()?;
    if user_round <= 0 {
        return None;
    }
    let model_round = parts
        .next()
        .and_then(|part| part.trim().parse::<i64>().ok())
        .filter(|value| *value > 0);
    Some(ParentTurnRef {
        user_round,
        model_round,
    })
}

fn normalize_optional(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToString::to_string)
}

fn payload_string_field(payload: &Value, key: &str) -> Option<String> {
    normalize_optional(payload.get(key).and_then(Value::as_str))
}

fn payload_parent_session_id(payload: &Value) -> Option<String> {
    payload_string_field(payload, "parent_session_id")
}

fn payload_run_id(payload: &Value) -> Option<String> {
    payload_string_field(payload, "run_id")
}

fn payload_dispatch_id(payload: &Value) -> Option<String> {
    payload_string_field(payload, "dispatch_id")
}

pub(crate) fn suppress_auto_wake_from_wait_result(result: &Value) {
    suppress_auto_wake_from_wait_result_with_parent(result, None);
}

pub(crate) fn suppress_auto_wake_from_wait_result_with_parent(
    result: &Value,
    fallback_parent_session_id: Option<&str>,
) {
    let payload = result
        .get("data")
        .filter(|value| value.is_object())
        .unwrap_or(result);
    let completion_reached = payload
        .get("completion_reached")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || payload
            .get("all_finished")
            .and_then(Value::as_bool)
            .unwrap_or(false);
    if !completion_reached {
        return;
    }
    let selected_items = payload
        .get("selected_items")
        .and_then(Value::as_array)
        .filter(|items| !items.is_empty());
    let items = payload
        .get("items")
        .and_then(Value::as_array)
        .filter(|entries| !entries.is_empty());
    let source = selected_items.or(items);
    let Some(source) = source else {
        return;
    };
    let Some(parent_session_id) = source
        .iter()
        .find_map(payload_parent_session_id)
        .or_else(|| normalize_optional(fallback_parent_session_id))
    else {
        return;
    };
    // A partial wait consumes its selected terminal results, not every run
    // mentioned by the selector or the batch containing a single queried run.
    if let Some(key) = Completion::new(
        &parent_session_id,
        payload.get("dispatch_id").and_then(Value::as_str),
        None,
    ) {
        key.consume();
    }
    for item in source {
        if item.get("terminal").and_then(Value::as_bool) == Some(false) {
            continue;
        }
        if let Some(key) =
            Completion::new(&parent_session_id, None, payload_run_id(item).as_deref())
        {
            key.consume();
        }
    }
}

pub fn build_hidden_user_meta() -> Value {
    json!({
        "type": HIDDEN_HISTORY_META_TYPE,
        "hidden": true,
        "internal_user": true,
    })
}

pub fn build_auto_wake_request_overrides(base: Option<&Value>) -> Value {
    let mut payload = match base.cloned() {
        Some(Value::Object(map)) => Value::Object(map),
        _ => json!({}),
    };
    let Some(object) = payload.as_object_mut() else {
        return json!({
            AUTO_WAKE_CONFIG_KEY: true,
            HIDE_START_QUESTION_CONFIG_KEY: true,
            SKIP_STREAM_CLEAR_CONFIG_KEY: true,
            HIDDEN_USER_MESSAGE_CONFIG_KEY: true,
            SKIP_AUTO_MEMORY_CONFIG_KEY: true,
        });
    };
    object.insert(AUTO_WAKE_CONFIG_KEY.to_string(), Value::Bool(true));
    object.insert(
        HIDE_START_QUESTION_CONFIG_KEY.to_string(),
        Value::Bool(true),
    );
    object.insert(SKIP_STREAM_CLEAR_CONFIG_KEY.to_string(), Value::Bool(true));
    object.insert(
        HIDDEN_USER_MESSAGE_CONFIG_KEY.to_string(),
        Value::Bool(true),
    );
    object.insert(SKIP_AUTO_MEMORY_CONFIG_KEY.to_string(), Value::Bool(true));
    payload
}

pub fn config_flag(config_overrides: Option<&Value>, key: &str) -> bool {
    config_overrides
        .and_then(|value| value.get(key))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn cloned_metadata_field(metadata: Option<&Value>, key: &str) -> Option<Value> {
    metadata
        .and_then(|value| value.get(key))
        .filter(|value| !value.is_null())
        .cloned()
}

pub(crate) fn run_metadata_field(metadata: Option<&Value>, key: &str) -> Value {
    cloned_metadata_field(metadata, key).unwrap_or(Value::Null)
}

pub(crate) fn parent_turn_payload(
    metadata: Option<&Value>,
    fallback_parent_turn_ref: Option<&str>,
) -> (Value, Value, Value) {
    let fallback_turn = decode_parent_turn_ref(fallback_parent_turn_ref);
    let fallback_ref = encode_parent_turn_ref(
        fallback_turn.as_ref().map(|value| value.user_round),
        fallback_turn.as_ref().and_then(|value| value.model_round),
    );
    let parent_turn_ref = cloned_metadata_field(metadata, "parent_turn_ref")
        .unwrap_or_else(|| fallback_ref.map(Value::String).unwrap_or(Value::Null));
    let parent_user_round =
        cloned_metadata_field(metadata, "parent_user_round").unwrap_or_else(|| {
            fallback_turn
                .as_ref()
                .map(|value| json!(value.user_round))
                .unwrap_or(Value::Null)
        });
    let parent_model_round =
        cloned_metadata_field(metadata, "parent_model_round").unwrap_or_else(|| {
            fallback_turn
                .as_ref()
                .and_then(|value| value.model_round)
                .map(|value| json!(value))
                .unwrap_or(Value::Null)
        });
    (parent_turn_ref, parent_user_round, parent_model_round)
}

pub fn list_parent_subagents(
    storage: &dyn StorageBackend,
    monitor: Option<&MonitorState>,
    user_id: &str,
    parent_session_id: &str,
    limit: Option<i64>,
) -> Result<Vec<Value>> {
    list_parent_subagents_with_options(
        storage,
        monitor,
        user_id,
        parent_session_id,
        ParentSubagentListOptions {
            limit,
            ..ParentSubagentListOptions::default()
        },
    )
}

pub fn list_parent_subagents_with_options(
    storage: &dyn StorageBackend,
    monitor: Option<&MonitorState>,
    user_id: &str,
    parent_session_id: &str,
    options: ParentSubagentListOptions,
) -> Result<Vec<Value>> {
    let cleaned_user = user_id.trim();
    let cleaned_parent = parent_session_id.trim();
    if cleaned_user.is_empty() {
        return Err(anyhow!("user_id is required"));
    }
    if cleaned_parent.is_empty() {
        return Err(anyhow!("parent_session_id is required"));
    }
    let safe_limit = options
        .limit
        .unwrap_or(DEFAULT_LIST_LIMIT)
        .clamp(1, MAX_LIST_LIMIT);
    let dispatch_id = normalize_optional(options.dispatch_id.as_deref());
    let mut items = if let Some(dispatch_id) = dispatch_id.as_deref() {
        list_dispatch_runtime_items(storage, monitor, cleaned_user, cleaned_parent, dispatch_id)?
    } else {
        let (sessions, _) = storage.list_chat_sessions_by_status(
            cleaned_user,
            None,
            Some(cleaned_parent),
            Some("all"),
            0,
            safe_limit,
        )?;
        let mut items = sessions
            .into_iter()
            .map(|session| build_runtime_item(storage, monitor, cleaned_user, session))
            .collect::<Result<Vec<_>>>()?;
        items.sort_by(|left, right| {
            right
                .updated_time
                .partial_cmp(&left.updated_time)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        items
    };
    items.retain(should_include_parent_subagent_runtime_item);
    if items.len() > safe_limit as usize {
        items.truncate(safe_limit as usize);
    }
    let requested_turn_ref = normalize_optional(options.parent_turn_ref.as_deref());
    let requested_user_round = options.parent_user_round.filter(|value| *value > 0);
    let mut payloads = items
        .into_iter()
        .map(runtime_item_payload)
        .collect::<Vec<_>>();
    if let Some(parent_turn_ref) = requested_turn_ref.as_deref() {
        payloads.retain(|item| payload_matches_parent_turn_ref(item, parent_turn_ref));
    } else if let Some(parent_user_round) = requested_user_round {
        payloads.retain(|item| payload_parent_user_round(item) == Some(parent_user_round));
    } else if options.latest_turn_only {
        if let Some(latest_turn) = resolve_latest_parent_turn_key(&payloads) {
            payloads.retain(|item| payload_parent_turn_key(item) == Some(latest_turn));
        }
    }
    Ok(payloads)
}

/// One bounded page of a parent's children in creation order (newest first).
///
/// The paged surface shows no total: reading one extra row answers "more", so
/// a scrolling dock never pays a per-parent `COUNT(*)` or a history scan.
/// Storage orders by `created_at DESC, session_id DESC`, so pages stay stable
/// and a newly spawned child simply lands on the first page.
pub fn list_parent_subagents_page(
    storage: &dyn StorageBackend,
    monitor: Option<&MonitorState>,
    user_id: &str,
    parent_session_id: &str,
    offset: i64,
    limit: i64,
) -> Result<(Vec<Value>, bool)> {
    let cleaned_user = user_id.trim();
    let cleaned_parent = parent_session_id.trim();
    if cleaned_user.is_empty() {
        return Err(anyhow!("user_id is required"));
    }
    if cleaned_parent.is_empty() {
        return Err(anyhow!("parent_session_id is required"));
    }
    let safe_offset = offset.max(0);
    let safe_limit = limit.clamp(1, MAX_LIST_LIMIT);
    let sessions = storage.list_child_chat_sessions_page(
        cleaned_user,
        cleaned_parent,
        Some("all"),
        safe_offset,
        safe_limit + 1,
    )?;
    let more = sessions.len() as i64 > safe_limit;
    let mut items = Vec::new();
    for session in sessions.into_iter().take(safe_limit as usize) {
        let item = build_runtime_item(storage, monitor, cleaned_user, session)?;
        // Control-created threads are not subagent cards; skipping them can
        // leave a short page, but `more` still reports that rows remain.
        if !should_include_parent_subagent_runtime_item(&item) {
            continue;
        }
        items.push(bounded_runtime_payload(item));
    }
    Ok((items, more))
}

/// Project one child run of a parent for a UI that already knows which child
/// changed. `None` when the session is missing, belongs to another parent, or
/// is a control-created thread the parent never shows.
pub fn parent_subagent_payload(
    storage: &dyn StorageBackend,
    monitor: Option<&MonitorState>,
    user_id: &str,
    parent_session_id: &str,
    child_session_id: &str,
) -> Result<Option<Value>> {
    let cleaned_user = user_id.trim();
    let cleaned_parent = parent_session_id.trim();
    let cleaned_child = child_session_id.trim();
    if cleaned_user.is_empty() || cleaned_parent.is_empty() || cleaned_child.is_empty() {
        return Ok(None);
    }
    let Some(session) = storage.get_chat_session(cleaned_user, cleaned_child)? else {
        return Ok(None);
    };
    if session
        .parent_session_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        != Some(cleaned_parent)
    {
        return Ok(None);
    }
    let item = build_runtime_item(storage, monitor, cleaned_user, session)?;
    if !should_include_parent_subagent_runtime_item(&item) {
        return Ok(None);
    }
    Ok(Some(bounded_runtime_payload(item)))
}

/// Cards only read identity, status and counters; dropping the child's own
/// result/error keeps a periodic refresh from moving large payloads.
fn bounded_runtime_payload(item: SubagentRuntimeItem) -> Value {
    let mut payload = runtime_item_payload(item);
    if let Some(object) = payload.as_object_mut() {
        for key in ["result", "error", "metadata"] {
            object.remove(key);
        }
    }
    payload
}

fn payload_parent_turn_ref(payload: &Value) -> Option<String> {
    normalize_optional(payload.get("parent_turn_ref").and_then(Value::as_str))
}

fn payload_parent_user_round(payload: &Value) -> Option<i64> {
    payload
        .get("parent_user_round")
        .and_then(Value::as_i64)
        .filter(|value| *value > 0)
        .or_else(|| {
            payload_parent_turn_ref(payload)
                .as_deref()
                .and_then(|value| decode_parent_turn_ref(Some(value)))
                .map(|turn| turn.user_round)
        })
}

fn payload_parent_turn_key(payload: &Value) -> Option<ParentTurnKey> {
    let parent_user_round = payload_parent_user_round(payload)?;
    let parent_model_round = payload
        .get("parent_model_round")
        .and_then(Value::as_i64)
        .filter(|value| *value > 0)
        .or_else(|| {
            payload_parent_turn_ref(payload)
                .as_deref()
                .and_then(|value| decode_parent_turn_ref(Some(value)))
                .and_then(|turn| turn.model_round)
        })
        .unwrap_or(0);
    Some(ParentTurnKey {
        user_round: parent_user_round,
        model_round: parent_model_round,
    })
}

fn payload_matches_parent_turn_ref(payload: &Value, parent_turn_ref: &str) -> bool {
    let requested = normalize_optional(Some(parent_turn_ref));
    if requested.is_none() {
        return true;
    }
    let requested_ref = requested.as_deref().unwrap_or_default();
    if payload_parent_turn_ref(payload).as_deref() == Some(requested_ref) {
        return true;
    }
    let requested_turn = decode_parent_turn_ref(Some(requested_ref));
    let payload_turn = payload_parent_turn_key(payload);
    match (requested_turn, payload_turn) {
        (Some(requested_turn), Some(payload_turn)) => {
            requested_turn.user_round == payload_turn.user_round
                && requested_turn.model_round.unwrap_or(0) == payload_turn.model_round
        }
        _ => false,
    }
}

fn resolve_latest_parent_turn_key(items: &[Value]) -> Option<ParentTurnKey> {
    items.iter().filter_map(payload_parent_turn_key).max()
}

/// Interrupting a run whose worker vanished (for example after a process
/// restart before the lease expired) must still settle its durable record;
/// otherwise the card stays "running" forever and every later click is a no-op.
fn settle_orphan_interrupted_run(
    storage: &dyn StorageBackend,
    user_id: &str,
    session_id: &str,
    monitor: Option<&MonitorState>,
) -> Result<bool> {
    let Some(monitor) = monitor else {
        return Ok(false);
    };
    if monitor.child_run_token(session_id).is_some() {
        return Ok(false);
    }
    let Some(mut run) = storage
        .list_session_runs_by_session(user_id, session_id, 1)?
        .into_iter()
        .next()
    else {
        return Ok(false);
    };
    if !matches!(
        run.status.trim().to_ascii_lowercase().as_str(),
        "queued" | "running" | "waiting"
    ) {
        return Ok(false);
    }
    let now = now_ts();
    run.status = "cancelled".to_string();
    run.error = Some("interrupted".to_string());
    run.finished_time = if run.finished_time > 0.0 {
        run.finished_time
    } else {
        now
    };
    run.updated_time = now;
    storage.upsert_session_run(&run)?;
    Ok(true)
}

pub fn control_parent_subagents(
    storage: &dyn StorageBackend,
    monitor: Option<&MonitorState>,
    user_id: &str,
    parent_session_id: &str,
    action: &str,
    target_session_ids: &[String],
    dispatch_id: Option<&str>,
) -> Result<Value> {
    let normalized_action = action.trim().to_ascii_lowercase();
    let mut requested_order: Vec<String> = Vec::new();
    let mut requested = HashSet::new();
    for value in target_session_ids {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            continue;
        }
        if requested.insert(trimmed.to_string()) {
            requested_order.push(trimmed.to_string());
        }
    }
    // A paged dock may show children beyond the default list window, so a
    // targeted control command resolves its own session ids instead of asking
    // the bounded directory list to happen to contain them.
    let mut items = if requested_order.is_empty() {
        list_parent_subagents(storage, monitor, user_id, parent_session_id, None)?
    } else {
        let cleaned_parent = parent_session_id.trim();
        let mut resolved = Vec::new();
        for session_id in &requested_order {
            let Some(session) = storage.get_chat_session(user_id, session_id)? else {
                continue;
            };
            if session
                .parent_session_id
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                != Some(cleaned_parent)
            {
                continue;
            }
            let item = build_runtime_item(storage, monitor, user_id, session)?;
            if should_include_parent_subagent_runtime_item(&item) {
                resolved.push(runtime_item_payload(item));
            }
        }
        resolved
    };
    if let Some(dispatch_id) = dispatch_id.map(str::trim).filter(|value| !value.is_empty()) {
        items.retain(|item| {
            item.get("dispatch_id")
                .and_then(Value::as_str)
                .map(str::trim)
                == Some(dispatch_id)
        });
    }
    let mut updated = Vec::new();
    for item in items {
        let session_id = item
            .get("session_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        if session_id.is_empty() {
            continue;
        }
        match normalized_action.as_str() {
            "interrupt" | "cancel" | "stop" => {
                let changed = monitor.is_some_and(|entry| entry.cancel(session_id));
                let settled = if changed {
                    false
                } else {
                    settle_orphan_interrupted_run(storage, user_id, session_id, monitor)?
                };
                let updated_any = changed || settled;
                updated.push(json!({
                    "session_id": session_id,
                    "run_id": item.get("run_id").cloned().unwrap_or(Value::Null),
                    "dispatch_id": item.get("dispatch_id").cloned().unwrap_or(Value::Null),
                    "updated": updated_any,
                    "status": if changed { "cancelling" } else if settled { "cancelled" } else { "unchanged" },
                    "action": "interrupt",
                }));
            }
            "terminate" | "close" => {
                let Some(mut record) = storage.get_chat_session(user_id, session_id)? else {
                    updated.push(json!({
                        "session_id": session_id,
                        "updated": false,
                        "status": "not_found",
                        "action": "close",
                    }));
                    continue;
                };
                if let Some(entry) = monitor {
                    let _ = entry.cancel(session_id);
                }
                let changed = record.status.trim() != "closed";
                if changed {
                    record.status = "closed".to_string();
                    record.updated_at = now_ts();
                    storage.upsert_chat_session(&record)?;
                }
                updated.push(json!({
                    "session_id": session_id,
                    "run_id": item.get("run_id").cloned().unwrap_or(Value::Null),
                    "dispatch_id": item.get("dispatch_id").cloned().unwrap_or(Value::Null),
                    "updated": changed,
                    "status": if changed { "closed" } else { "unchanged" },
                    "action": "close",
                }));
            }
            _ => return Err(anyhow!("unsupported subagent control action: {action}")),
        }
    }
    let updated_total = updated
        .iter()
        .filter(|item| {
            item.get("updated")
                .and_then(Value::as_bool)
                .unwrap_or(false)
        })
        .count() as i64;
    Ok(json!({
        "status": if updated_total > 0 { "ok" } else { "noop" },
        "updated_total": updated_total,
        "items": updated,
    }))
}

#[allow(clippy::too_many_arguments)]
pub async fn handle_child_completion(
    storage: Arc<dyn StorageBackend>,
    monitor: Option<Arc<MonitorState>>,
    orchestrator: Arc<Orchestrator>,
    user_id: String,
    child_session_id: String,
    run_id: String,
    answer: Option<String>,
    error: Option<String>,
    config_overrides: Option<Value>,
    dispatch: ParentDispatchConfig,
) {
    let cleaned_parent = dispatch.parent_session_id.trim().to_string();
    if cleaned_parent.is_empty() {
        return;
    }

    let parent_item = match storage
        .get_chat_session(&user_id, &child_session_id)
        .ok()
        .flatten()
        .and_then(|session| {
            build_runtime_item(storage.as_ref(), monitor.as_deref(), &user_id, session).ok()
        }) {
        Some(item) => item,
        None => return,
    };

    if dispatch.emit_parent_events {
        let _ = publish_runtime_item(
            storage.as_ref(),
            &orchestrator,
            &user_id,
            &cleaned_parent,
            parent_item.clone(),
        )
        .await;
    }

    let Some(dispatch_id) = dispatch
        .dispatch_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        if dispatch.auto_wake {
            let wake_payload = json!({
                "status": parent_item.status,
                "run_id": run_id,
                "session_id": child_session_id,
                "answer": answer,
                "error": error,
            });
            schedule_parent_auto_wake(
                orchestrator,
                storage,
                monitor.clone(),
                &user_id,
                &cleaned_parent,
                config_overrides,
                dispatch,
                wake_payload,
            );
        }
        return;
    };

    let dispatch_key =
        Completion::new(&cleaned_parent, Some(dispatch_id), None).expect("nonempty dispatch");
    let items = match list_dispatch_runtime_items(
        storage.as_ref(),
        monitor.as_deref(),
        &user_id,
        &cleaned_parent,
        dispatch_id,
    ) {
        Ok(items) => items,
        Err(err) => {
            warn!(
                "list subagent dispatch items failed: parent_session_id={}, dispatch_id={}, error={err}",
                cleaned_parent, dispatch_id
            );
            return;
        }
    };
    if items.is_empty() {
        return;
    }

    let completion_mode = parse_completion_mode(dispatch.completion_mode.as_deref());
    let remaining_action = parse_remaining_action(dispatch.remaining_action.as_deref());
    let progress = evaluate_completion(completion_mode, &items);
    if !progress.completion_reached {
        return;
    }
    if !dispatch_key.begin_dispatch_finish() {
        return;
    }

    let mut finish_payload =
        build_dispatch_finish_payload(&dispatch, &items, completion_mode, progress);
    let settled_items = apply_remaining_action(
        storage.as_ref(),
        monitor.as_deref(),
        &user_id,
        remaining_action,
        &items,
        progress.completed_reason,
    );
    if let Some(object) = finish_payload.as_object_mut() {
        object.insert(
            "remaining_action".to_string(),
            Value::String(remaining_action.as_str().to_string()),
        );
        object.insert(
            "remaining_action_applied".to_string(),
            Value::Bool(!settled_items.is_empty()),
        );
        object.insert(
            "settled_total".to_string(),
            json!(settled_items.len() as i64),
        );
        object.insert(
            "settled_items".to_string(),
            Value::Array(settled_items.clone()),
        );
    }

    if dispatch.emit_parent_events {
        if let Err(err) = append_parent_stream_event(
            storage.clone(),
            &user_id,
            &cleaned_parent,
            "subagent_dispatch_finish",
            finish_payload.clone(),
        )
        .await
        {
            warn!(
                "append subagent dispatch finish failed: parent_session_id={}, dispatch_id={}, error={err}",
                cleaned_parent, dispatch_id
            );
        }
        for settled in &settled_items {
            let event_type = match settled
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or_default()
            {
                "close" => "subagent_close",
                _ => "subagent_interrupt",
            };
            let _ = append_parent_stream_event(
                storage.clone(),
                &user_id,
                &cleaned_parent,
                event_type,
                settled.clone(),
            )
            .await;
        }
    }

    if dispatch.auto_wake {
        schedule_parent_auto_wake(
            orchestrator,
            storage,
            monitor.clone(),
            &user_id,
            &cleaned_parent,
            config_overrides,
            dispatch,
            finish_payload,
        );
    }
}

pub async fn emit_child_runtime_update(
    storage: Arc<dyn StorageBackend>,
    monitor: Option<Arc<MonitorState>>,
    orchestrator: &Orchestrator,
    user_id: &str,
    parent_session_id: &str,
    child_session_id: &str,
) -> Result<()> {
    let cleaned_user = user_id.trim();
    let cleaned_parent = parent_session_id.trim();
    let cleaned_child = child_session_id.trim();
    if cleaned_user.is_empty() || cleaned_parent.is_empty() || cleaned_child.is_empty() {
        return Ok(());
    }
    let Some(session) = storage.get_chat_session(cleaned_user, cleaned_child)? else {
        return Ok(());
    };
    if session
        .parent_session_id
        .as_deref()
        .map(str::trim)
        .unwrap_or_default()
        != cleaned_parent
    {
        return Ok(());
    }
    let item = build_runtime_item(storage.as_ref(), monitor.as_deref(), cleaned_user, session)?;
    publish_runtime_item(
        storage.as_ref(),
        orchestrator,
        cleaned_user,
        cleaned_parent,
        item,
    )
    .await?;
    Ok(())
}

async fn publish_runtime_item(
    storage: &dyn StorageBackend,
    orchestrator: &Orchestrator,
    user_id: &str,
    parent_session_id: &str,
    item: SubagentRuntimeItem,
) -> Result<()> {
    let Some(payload) = runtime_thread_item(storage, user_id, parent_session_id, item)? else {
        return Ok(());
    };
    orchestrator
        .committer
        .commit_item(user_id, &payload)
        .await?;
    Ok(())
}

fn runtime_thread_item(
    storage: &dyn StorageBackend,
    user_id: &str,
    parent_session_id: &str,
    item: SubagentRuntimeItem,
) -> Result<Option<Value>> {
    if !should_include_parent_subagent_runtime_item(&item) {
        return Ok(None);
    }
    let mut runtime = runtime_item_payload(item);
    // Cards retain previews and counters, not a second copy of full child
    // results or execution configuration on every progress revision.
    if let Some(object) = runtime.as_object_mut() {
        for key in ["result", "error", "metadata"] {
            object.remove(key);
        }
    }
    let Some(round) = payload_parent_user_round(&runtime) else {
        return Ok(None);
    };
    let Some(turn) = storage.find_thread_turn_id(user_id, parent_session_id, round)? else {
        return Ok(None);
    };
    let Some(run_id) = runtime["run_id"].as_str() else {
        return Ok(None);
    };
    // Canonical completed items are immutable by item id. A subagent card is a
    // sequence of observations of the same run, so each distinct observation
    // needs its own item id; the write-time projection collapses revisions by
    // the run identity carried inside `runtime`.
    let digest = {
        use sha2::{Digest, Sha256};
        let mut hasher = Sha256::new();
        hasher.update(serde_json::to_vec(&runtime).unwrap_or_default());
        format!("{:x}", hasher.finalize())
    };
    // The record is a completed observation, while runtime.status belongs to
    // the child. Settling the parent must never settle a background child.
    Ok(Some(json!({
        "session_id": parent_session_id, "turn_id": turn, "user_round": round,
        "item_id": format!("{turn}:subagent-{run_id}:{}", &digest[..16]),
        "kind": "subagent_run",
        "status": "completed", "visibility": "user", "runtime": runtime,
    })))
}

async fn append_parent_stream_event(
    storage: Arc<dyn StorageBackend>,
    user_id: &str,
    parent_session_id: &str,
    event_type: &str,
    data: Value,
) -> Result<i64> {
    let service = StreamEventService::new(storage);
    service
        .append_event(
            parent_session_id,
            user_id,
            json!({
                "event": event_type,
                "data": data,
                "timestamp": Utc::now().to_rfc3339(),
            }),
        )
        .await
}

/// 父线程有打开的一轮时接收完成观测；没有活跃轮次（或邮箱已满）返回 false，
/// 由调用方退回持久唤醒。
fn try_mailbox_wake(
    monitor: Option<&MonitorState>,
    user_id: &str,
    parent_session_id: &str,
    message: crate::services::runtime::thread::mailbox::AgentMessage,
) -> bool {
    monitor.is_some_and(|monitor| {
        matches!(
            monitor.mailboxes.send(user_id, parent_session_id, message),
            Ok(true)
        )
    })
}

fn schedule_parent_auto_wake(
    orchestrator: Arc<Orchestrator>,
    storage: Arc<dyn StorageBackend>,
    monitor: Option<Arc<MonitorState>>,
    user_id: &str,
    parent_session_id: &str,
    config_overrides: Option<Value>,
    dispatch: ParentDispatchConfig,
    payload: Value,
) {
    let user_id = user_id.trim().to_string();
    let parent_session_id = parent_session_id.trim().to_string();
    if user_id.is_empty() || parent_session_id.is_empty() {
        return;
    }
    match parent_session_blocks_auto_wake(
        storage.as_ref(),
        monitor.as_deref(),
        &user_id,
        &parent_session_id,
    ) {
        Ok(true) => return,
        Ok(false) => {}
        Err(err) => {
            warn!(
                "inspect parent auto wake gate failed before enqueue: parent_session_id={}, error={err}",
                parent_session_id
            );
            return;
        }
    }
    let auto_wake_dispatch_id = dispatch
        .dispatch_id
        .clone()
        .or_else(|| payload_dispatch_id(&payload));
    let auto_wake_run_id = payload_run_id(&payload);
    let Some(wake_key) = Completion::new(
        &parent_session_id,
        auto_wake_dispatch_id.as_deref(),
        auto_wake_run_id.as_deref(),
    ) else {
        warn!("subagent completion missing run or dispatch identity");
        return;
    };
    if !wake_key.begin_delivery() {
        return;
    }
    let message_id = wake_key.message_id();
    let payload = message_payload::bounded_completion(build_auto_wake_payload(payload, &dispatch));
    // 父线程正在跑：完成结果进当前轮的邮箱，在下一个模型轮次作为隐藏观测注入，
    // 不另起一条用户气泡；线程空闲或邮箱已关闭时才走持久唤醒。
    let message = crate::services::runtime::thread::mailbox::AgentMessage {
        id: message_id.clone(),
        source: dispatch
            .cancellation_guard
            .as_ref()
            .map(|guard| guard.session_id().to_string())
            .unwrap_or_default(),
        kind: "completion".into(),
        text: serde_json::to_string(&payload).unwrap_or_default(),
        cancellation: dispatch
            .cancellation_guard
            .as_ref()
            .map(|guard| guard.delivery.clone()),
    };
    if try_mailbox_wake(monitor.as_deref(), &user_id, &parent_session_id, message) {
        return;
    }
    let request = match build_parent_auto_wake_request(
        storage.as_ref(),
        &user_id,
        &parent_session_id,
        config_overrides.as_ref(),
        payload,
    ) {
        Ok(request) => request,
        Err(err) => {
            warn!(
                "build parent auto wake request failed: parent_session_id={}, error={err}",
                parent_session_id
            );
            wake_key.delivery_failed();
            return;
        }
    };
    long_task::spawn("services.subagents.parent_auto_wake", async move {
        // Retain the original run cancellation through delayed wake-up; a new
        // parent turn must not revive a completion from an interrupted run.
        let _cancellation_guard = dispatch.cancellation_guard;
        if _cancellation_guard
            .as_ref()
            .is_some_and(|guard| guard.delivery.is_cancelled())
        {
            return;
        }
        match parent_session_blocks_auto_wake(
            storage.as_ref(),
            monitor.as_deref(),
            &user_id,
            &parent_session_id,
        ) {
            Ok(true) => return,
            Ok(false) => {}
            Err(err) => {
                warn!(
                    "inspect parent auto wake gate failed before run: parent_session_id={}, error={err}",
                    parent_session_id
                );
                wake_key.delivery_failed();
                return;
            }
        }
        if is_auto_wake_consumed(
            &parent_session_id,
            auto_wake_dispatch_id.as_deref(),
            auto_wake_run_id.as_deref(),
        ) {
            return;
        }
        let message = crate::services::runtime::thread::mailbox::AgentMessage {
            id: message_id,
            source: _cancellation_guard
                .as_ref()
                .map(|guard| guard.session_id().to_string())
                .unwrap_or_default(),
            kind: "completion".into(),
            text: request.question.clone(),
            cancellation: _cancellation_guard
                .as_ref()
                .map(|guard| guard.delivery.clone()),
        };
        let runtime = orchestrator.task_runtime.read().upgrade();
        let result = match runtime {
            Some(runtime) => runtime
                .submit_agent_message(request, &message)
                .await
                .map(|_| ()),
            None => Err(anyhow!("thread runtime unavailable")),
        };
        if let Err(err) = result {
            warn!(
                "run parent auto wake failed: parent_session_id={}, error={err}",
                parent_session_id
            );
            wake_key.delivery_failed();
        }
    });
}

pub(crate) fn build_parent_auto_wake_request(
    storage: &dyn StorageBackend,
    user_id: &str,
    parent_session_id: &str,
    config_overrides: Option<&Value>,
    payload: Value,
) -> Result<WunderRequest> {
    let Some(session) = storage.get_chat_session(user_id, parent_session_id)? else {
        return Err(anyhow!("parent session not found"));
    };
    Ok(WunderRequest {
        user_id: user_id.to_string(),
        question: format!("{OBSERVATION_PREFIX}{}", serde_json::to_string(&payload)?),
        client_message_id: None,
        tool_names: session.tool_overrides.clone(),
        skip_tool_calls: false,
        stream: true,
        session_id: Some(parent_session_id.to_string()),
        agent_id: session.agent_id.clone(),
        workspace_container_id: None,
        workspace_id: None,
        model_name: None,
        language: None,
        config_overrides: Some(build_auto_wake_request_overrides(config_overrides)),
        agent_prompt: None,
        preview_skill: false,
        attachments: None,
        allow_queue: true,
        is_admin: false,
        enforce_runtime_queue: false,
        approval_tx: None,
    })
}

fn build_runtime_item(
    storage: &dyn StorageBackend,
    monitor: Option<&MonitorState>,
    user_id: &str,
    session: ChatSessionRecord,
) -> Result<SubagentRuntimeItem> {
    recovery::recover(storage, user_id, &session.session_id)?;
    let run = select_effective_run(storage.list_session_runs_by_session(
        user_id,
        &session.session_id,
        RUNTIME_ITEM_RUN_SCAN_LIMIT,
    )?);
    let run_status = run
        .as_ref()
        .map(|record| record.status.as_str())
        .unwrap_or_default();
    let runtime_status = monitor
        .and_then(|entry| entry.get_record(&session.session_id))
        .and_then(|value| {
            value
                .get("status")
                .and_then(Value::as_str)
                .map(|status| status.trim().to_ascii_lowercase())
        })
        .filter(|value| !value.is_empty());
    let session_status = normalize_session_status(&session.status);
    let status = resolve_effective_status(run_status, runtime_status.as_deref(), &session_status);
    let terminal = is_terminal_status(&status);
    let failed = is_failed_status(&status);
    let updated_time = run
        .as_ref()
        .map(|record| record.updated_time)
        .unwrap_or(session.updated_at);
    let user_message = run
        .as_ref()
        .and_then(|record| record.metadata.as_ref())
        .and_then(|meta| meta.get("user_message_preview"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|text| truncate_text(text, AUTO_WAKE_OBSERVATION_MAX_CHARS));
    let progress = run
        .as_ref()
        .and_then(|record| record.metadata.as_ref())
        .and_then(|meta| meta.get("subagent_progress"))
        .cloned()
        .unwrap_or_else(|| json!({}));
    let assistant_message = run
        .as_ref()
        .and_then(|record| record.result.as_deref())
        .map(|text| truncate_text(text, AUTO_WAKE_OBSERVATION_MAX_CHARS))
        .or_else(|| progress["latest_message"].as_str().map(str::to_owned));
    let error_message = run
        .as_ref()
        .and_then(|record| record.error.as_deref())
        .map(|text| truncate_text(text, AUTO_WAKE_OBSERVATION_MAX_CHARS));
    let summary = if status == "success" {
        assistant_message.clone()
    } else if failed {
        error_message.clone()
    } else {
        assistant_message.clone().or_else(|| user_message.clone())
    };
    Ok(SubagentRuntimeItem {
        session,
        run,
        status,
        terminal,
        failed,
        summary,
        user_message,
        assistant_message,
        error_message,
        updated_time,
        progress,
    })
}

/// One child thread can accumulate follow-up runs after the task it was
/// spawned for. A run that never got going — refused before the first model
/// request or tool call — says nothing about the work the child already
/// delivered, so it must not overwrite that result. Without this, a settled
/// child flips to "failed" as soon as the next refresh reads the newest run.
fn select_effective_run(runs: Vec<SessionRunRecord>) -> Option<SessionRunRecord> {
    let latest = runs.first().cloned();
    runs.into_iter()
        .find(|run| !is_run_without_trace_failure(run))
        .or(latest)
}

fn is_run_without_trace_failure(run: &SessionRunRecord) -> bool {
    let status = run.status.trim().to_ascii_lowercase();
    if !matches!(
        status.as_str(),
        "error" | "failed" | "timeout" | "cancelled"
    ) {
        return false;
    }
    let progress = run
        .metadata
        .as_ref()
        .and_then(|meta| meta.get("subagent_progress"));
    let model_requests = progress
        .and_then(|value| value.get("model_request_count"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let tool_calls = progress
        .and_then(|value| value.get("tool_calls"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let has_result = run
        .result
        .as_deref()
        .map(str::trim)
        .is_some_and(|text| !text.is_empty());
    model_requests == 0 && tool_calls == 0 && !has_result && run.elapsed_s < 0.5
}

fn runtime_marker_matches(value: Option<&str>, expected: &str) -> bool {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .is_some_and(|value| value.eq_ignore_ascii_case(expected))
}

fn should_include_parent_subagent_runtime_item(item: &SubagentRuntimeItem) -> bool {
    !runtime_marker_matches(item.session.spawned_by.as_deref(), "thread_control")
}

fn runtime_item_payload(item: SubagentRuntimeItem) -> Value {
    let run = item.run.clone();
    let metadata = run.as_ref().and_then(|record| record.metadata.clone());
    let (parent_turn_ref, parent_user_round, parent_model_round) =
        parent_turn_payload(metadata.as_ref(), item.session.parent_message_id.as_deref());
    // The name the model gave at spawn wins; a legacy placeholder title or an
    // unnamed child falls back to its own brief so the row stays recognisable.
    let title = title::display(
        item.session.spawn_label.as_deref(),
        Some(item.session.title.as_str()),
        item.user_message.as_deref(),
    );
    // The child's progress records the model that actually dispatched a
    // request; the run record keeps the model the parent asked for. Either is
    // a real identifier, and neither is invented when both are missing.
    let model = item
        .progress
        .get("model")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .or_else(|| {
            run.as_ref()
                .and_then(|record| record.model_name.clone())
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
        });
    let mut payload = json!({
        "session_id": item.session.session_id,
        "parent_session_id": item.session.parent_session_id,
        "run_id": run.as_ref().map(|record| record.run_id.clone()),
        "dispatch_id": run.as_ref().and_then(|record| record.dispatch_id.clone()),
        "run_kind": run.as_ref().and_then(|record| record.run_kind.clone()),
        "requested_by": run.as_ref().and_then(|record| record.requested_by.clone()),
        "agent_id": item.session.agent_id,
        "model": model,
        "model_name": model,
        "title": title,
        "label": item.session.spawn_label,
        "spawn_label": item.session.spawn_label,
        "spawned_by": item.session.spawned_by,
        "status": item.status,
        "terminal": item.terminal,
        "failed": item.failed,
        "summary": item.summary,
        "user_message": item.user_message,
        "assistant_message": item.assistant_message,
        "latest_message": item.assistant_message,
        "metrics": item.progress,
        "error_message": item.error_message,
        "updated_time": item.updated_time,
        "queued_time": run.as_ref().map(|record| record.queued_time),
        "started_time": run.as_ref().map(|record| record.started_time),
        "finished_time": run.as_ref().map(|record| record.finished_time),
        "elapsed_s": run.as_ref().map(|record| record.elapsed_s),
        "result": run.as_ref().and_then(|record| record.result.clone()),
        "error": run.as_ref().and_then(|record| record.error.clone()),
        "parent_user_round": parent_user_round,
        "parent_model_round": parent_model_round,
        "parent_turn_ref": parent_turn_ref,
        "can_terminate": !item.terminal,
        "agent_state": {
            "status": collab_agent_status(&item.status),
            "message": item.summary,
        }
    });
    let Some(object) = payload.as_object_mut() else {
        return payload;
    };
    object.insert(
        "metadata".to_string(),
        metadata.clone().unwrap_or(Value::Null),
    );
    object.insert(
        "controller_session_id".to_string(),
        run_metadata_field(metadata.as_ref(), "controller_session_id"),
    );
    object.insert(
        "depth".to_string(),
        run_metadata_field(metadata.as_ref(), "depth"),
    );
    object.insert(
        "role".to_string(),
        run_metadata_field(metadata.as_ref(), "role"),
    );
    object.insert(
        "control_scope".to_string(),
        run_metadata_field(metadata.as_ref(), "control_scope"),
    );
    object.insert(
        "spawn_mode".to_string(),
        run_metadata_field(metadata.as_ref(), "spawn_mode"),
    );
    object.insert(
        "strategy".to_string(),
        run_metadata_field(metadata.as_ref(), "strategy"),
    );
    object.insert(
        "completion_mode".to_string(),
        run_metadata_field(metadata.as_ref(), "completion_mode"),
    );
    object.insert(
        "remaining_action".to_string(),
        run_metadata_field(metadata.as_ref(), "remaining_action"),
    );
    object.insert(
        "dispatch_label".to_string(),
        run_metadata_field(metadata.as_ref(), "dispatch_label"),
    );
    object.insert(
        "dispatch_index".to_string(),
        run_metadata_field(metadata.as_ref(), "dispatch_index"),
    );
    object.insert(
        "dispatch_size".to_string(),
        run_metadata_field(metadata.as_ref(), "dispatch_size"),
    );
    object.insert(
        "cleanup".to_string(),
        run_metadata_field(metadata.as_ref(), "cleanup"),
    );
    object.insert(
        "run_timeout_seconds".to_string(),
        run_metadata_field(metadata.as_ref(), "run_timeout_seconds"),
    );
    payload
}

fn list_dispatch_runtime_items(
    storage: &dyn StorageBackend,
    monitor: Option<&MonitorState>,
    user_id: &str,
    parent_session_id: &str,
    dispatch_id: &str,
) -> Result<Vec<SubagentRuntimeItem>> {
    let runs = storage.list_session_runs_by_dispatch(user_id, dispatch_id, DEFAULT_LIST_LIMIT)?;
    let mut seen = HashSet::new();
    let mut items = Vec::new();
    for run in runs {
        if run.parent_session_id.as_deref() != Some(parent_session_id) {
            continue;
        }
        if !seen.insert(run.session_id.clone()) {
            continue;
        }
        let Some(session) = storage.get_chat_session(user_id, &run.session_id)? else {
            continue;
        };
        items.push(build_runtime_item(storage, monitor, user_id, session)?);
    }
    items.sort_by(|left, right| {
        right
            .updated_time
            .partial_cmp(&left.updated_time)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    Ok(items)
}

fn build_dispatch_finish_payload(
    dispatch: &ParentDispatchConfig,
    items: &[SubagentRuntimeItem],
    completion_mode: CompletionMode,
    progress: CompletionProgress,
) -> Value {
    let payload_items = items
        .iter()
        .cloned()
        .map(runtime_item_payload)
        .collect::<Vec<_>>();
    let selected_items = select_completion_items(completion_mode, items);
    let success_total = items.iter().filter(|item| item.status == "success").count() as i64;
    let failed_total = items.iter().filter(|item| item.failed).count() as i64;
    let done_total = items.iter().filter(|item| item.terminal).count() as i64;
    let status = summarize_completion_status(completion_mode, items, progress);
    let mut payload = json!({
        "status": status,
        "dispatch_id": dispatch.dispatch_id.clone(),
        "strategy": dispatch.strategy.clone(),
        "completion_mode": completion_mode.as_str(),
        "completion_reached": progress.completion_reached,
        "completed_reason": progress.completed_reason,
        "all_finished": progress.all_finished,
        "total": items.len() as i64,
        "done_total": done_total,
        "success_total": success_total,
        "failed_total": failed_total,
        "selected_items": selected_items,
        "items": payload_items,
        "label": dispatch.label.clone(),
        "parent_user_round": dispatch.parent_user_round,
        "parent_model_round": dispatch.parent_model_round,
    });
    if let Some(object) = payload.as_object_mut() {
        if let Some(winner) = select_winner_item(items) {
            object.insert("winner_item".to_string(), winner.clone());
            object.insert("selected_item".to_string(), winner);
        }
        if let Some(summary) = build_dispatch_summary(items) {
            object.insert("summary".to_string(), Value::String(summary));
        }
    }
    payload
}

fn build_auto_wake_payload(payload: Value, dispatch: &ParentDispatchConfig) -> Value {
    let mut wake_payload = json!({
        "kind": "subagent_auto_wake",
        "instruction": "Background subagent work has produced new observations. Continue the parent task using the latest subagent state.",
        "next_step": crate::i18n::t_in_language("tool.subagent.wake_next_step", &dispatch.language),
        "dispatch": payload,
    });
    if let Some(object) = wake_payload.as_object_mut() {
        object.insert(
            "parent_turn_ref".to_string(),
            Value::String(
                dispatch
                    .parent_turn_ref
                    .clone()
                    .unwrap_or_else(|| "__none__".to_string()),
            ),
        );
        if let Some(label) = dispatch.label.clone() {
            object.insert("label".to_string(), Value::String(label));
        }
    }
    wake_payload
}

fn parse_completion_mode(value: Option<&str>) -> CompletionMode {
    match value.unwrap_or("").trim().to_ascii_lowercase().as_str() {
        "any" | "first" | "first_terminal" => CompletionMode::Any,
        "first_success" | "success" => CompletionMode::FirstSuccess,
        _ => CompletionMode::All,
    }
}

fn parse_remaining_action(value: Option<&str>) -> RemainingAction {
    match value.unwrap_or("").trim().to_ascii_lowercase().as_str() {
        "interrupt" | "cancel" | "stop" => RemainingAction::Interrupt,
        "close" | "shutdown" | "terminate" => RemainingAction::Close,
        _ => RemainingAction::Keep,
    }
}

fn evaluate_completion(mode: CompletionMode, items: &[SubagentRuntimeItem]) -> CompletionProgress {
    let all_finished = items.iter().all(|item| item.terminal);
    let has_terminal = items.iter().any(|item| item.terminal);
    let has_success = items.iter().any(|item| item.status == "success");
    match mode {
        CompletionMode::All => CompletionProgress {
            completion_reached: all_finished,
            all_finished,
            completed_reason: if all_finished {
                "all_finished"
            } else {
                "pending"
            },
        },
        CompletionMode::Any => CompletionProgress {
            completion_reached: has_terminal,
            all_finished,
            completed_reason: if has_terminal {
                "first_terminal"
            } else {
                "pending"
            },
        },
        CompletionMode::FirstSuccess => CompletionProgress {
            completion_reached: has_success || all_finished,
            all_finished,
            completed_reason: if has_success {
                "first_success"
            } else if all_finished {
                "all_finished_without_success"
            } else {
                "pending"
            },
        },
    }
}

fn select_completion_items(mode: CompletionMode, items: &[SubagentRuntimeItem]) -> Vec<Value> {
    match mode {
        CompletionMode::All | CompletionMode::Any => items
            .iter()
            .filter(|item| item.terminal)
            .cloned()
            .map(runtime_item_payload)
            .collect(),
        CompletionMode::FirstSuccess => {
            let winners = items
                .iter()
                .filter(|item| item.status == "success")
                .cloned()
                .map(runtime_item_payload)
                .collect::<Vec<_>>();
            if winners.is_empty() {
                items
                    .iter()
                    .filter(|item| item.terminal)
                    .cloned()
                    .map(runtime_item_payload)
                    .collect()
            } else {
                winners
            }
        }
    }
}

fn summarize_completion_status(
    mode: CompletionMode,
    items: &[SubagentRuntimeItem],
    progress: CompletionProgress,
) -> &'static str {
    if items.is_empty() {
        return "empty";
    }
    match mode {
        CompletionMode::All => {
            if !progress.all_finished {
                "running"
            } else if items.iter().all(|item| !item.failed) {
                "ok"
            } else {
                "partial"
            }
        }
        CompletionMode::Any => {
            if !progress.completion_reached {
                "running"
            } else if items.iter().any(|item| item.status == "success") {
                "ok"
            } else {
                "partial"
            }
        }
        CompletionMode::FirstSuccess => {
            if items.iter().any(|item| item.status == "success") {
                "ok"
            } else if progress.all_finished {
                "partial"
            } else {
                "running"
            }
        }
    }
}

fn apply_remaining_action(
    storage: &dyn StorageBackend,
    monitor: Option<&MonitorState>,
    user_id: &str,
    action: RemainingAction,
    items: &[SubagentRuntimeItem],
    completed_reason: &str,
) -> Vec<Value> {
    if !matches!(completed_reason, "first_success" | "first_terminal") {
        return Vec::new();
    }
    let mut settled = Vec::new();
    for item in items {
        if item.terminal {
            continue;
        }
        let session_id = item.session.session_id.as_str();
        match action {
            RemainingAction::Keep => {}
            RemainingAction::Interrupt => {
                let changed = monitor.is_some_and(|entry| entry.cancel(session_id));
                let orphan_settled = if changed {
                    false
                } else {
                    settle_orphan_interrupted_run(storage, user_id, session_id, monitor)
                        .unwrap_or(false)
                };
                let updated_any = changed || orphan_settled;
                settled.push(json!({
                    "session_id": session_id,
                    "run_id": item.run.as_ref().map(|record| record.run_id.clone()),
                    "dispatch_id": item.run.as_ref().and_then(|record| record.dispatch_id.clone()),
                    "status": if changed { "cancelling" } else if orphan_settled { "cancelled" } else { "unchanged" },
                    "updated": updated_any,
                    "action": "interrupt",
                }));
            }
            RemainingAction::Close => {
                let changed = if let Some(mut record) =
                    storage.get_chat_session(user_id, session_id).ok().flatten()
                {
                    let changed = record.status.trim() != "closed";
                    if changed {
                        record.status = "closed".to_string();
                        record.updated_at = now_ts();
                        let _ = storage.upsert_chat_session(&record);
                    }
                    changed
                } else {
                    false
                };
                if let Some(entry) = monitor {
                    let _ = entry.cancel(session_id);
                }
                settled.push(json!({
                    "session_id": session_id,
                    "run_id": item.run.as_ref().map(|record| record.run_id.clone()),
                    "dispatch_id": item.run.as_ref().and_then(|record| record.dispatch_id.clone()),
                    "status": if changed { "closed" } else { "unchanged" },
                    "updated": changed,
                    "action": "close",
                }));
            }
        }
    }
    settled
}

fn select_winner_item(items: &[SubagentRuntimeItem]) -> Option<Value> {
    items
        .iter()
        .find(|item| item.status == "success")
        .cloned()
        .map(runtime_item_payload)
}

fn build_dispatch_summary(items: &[SubagentRuntimeItem]) -> Option<String> {
    fn model_summary(item: &SubagentRuntimeItem) -> Option<String> {
        let run = item.run.as_ref();
        let result = run.and_then(|record| record.result.as_deref());
        let error = run.and_then(|record| record.error.as_deref());
        let summary = result.or(error).or(item.summary.as_deref())?;
        Some(truncate_text(summary, 4000))
    }

    let winner = items.iter().find(|item| item.status == "success");
    if let Some(item) = winner {
        let label = item
            .session
            .spawn_label
            .as_deref()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or(item.session.title.as_str());
        let summary = model_summary(item).unwrap_or_else(|| "completed".to_string());
        return Some(format!("{label}: {summary}"));
    }
    let lines = items
        .iter()
        .filter_map(|item| {
            let label = item
                .session
                .spawn_label
                .as_deref()
                .filter(|value| !value.trim().is_empty())
                .unwrap_or(item.session.title.as_str());
            let summary = model_summary(item)?;
            Some(format!("{label}: {summary}"))
        })
        .collect::<Vec<_>>();
    if lines.is_empty() {
        None
    } else {
        Some(lines.join("\n"))
    }
}

fn monitor_record_blocks_auto_wake(record: &Value) -> bool {
    if record
        .get("cancel_requested")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return true;
    }
    matches!(
        record
            .get("status")
            .and_then(Value::as_str)
            .map(|value| value.trim().to_ascii_lowercase())
            .as_deref(),
        Some("cancelling" | "cancelled")
    )
}

pub(crate) fn parent_session_blocks_auto_wake(
    storage: &dyn StorageBackend,
    monitor: Option<&MonitorState>,
    user_id: &str,
    parent_session_id: &str,
) -> Result<bool> {
    let cleaned_user_id = user_id.trim();
    let cleaned_parent_session_id = parent_session_id.trim();
    if cleaned_user_id.is_empty() || cleaned_parent_session_id.is_empty() {
        return Ok(true);
    }
    let Some(session) = storage.get_chat_session(cleaned_user_id, cleaned_parent_session_id)?
    else {
        return Ok(true);
    };
    if normalize_session_status(&session.status) != "active" {
        return Ok(true);
    }
    let monitor_record = monitor
        .and_then(|state| state.get_record(cleaned_parent_session_id))
        .or_else(|| {
            storage
                .get_monitor_record(cleaned_parent_session_id)
                .ok()
                .flatten()
        });
    Ok(monitor_record
        .as_ref()
        .is_some_and(monitor_record_blocks_auto_wake))
}

fn normalize_session_status(status: &str) -> String {
    let normalized = status.trim().to_ascii_lowercase();
    if normalized.is_empty() {
        "active".to_string()
    } else {
        normalized
    }
}

fn resolve_effective_status(
    run_status: &str,
    runtime_status: Option<&str>,
    session_status: &str,
) -> String {
    let run_status = run_status.trim().to_ascii_lowercase();
    if is_terminal_status(&run_status) {
        return run_status;
    }
    if session_status == "closed" {
        return "closed".to_string();
    }
    if let Some(runtime_status) = runtime_status.and_then(normalize_runtime_status) {
        return runtime_status;
    }
    if run_status.is_empty() {
        if session_status == "active" {
            "idle".to_string()
        } else {
            session_status.to_string()
        }
    } else {
        run_status
    }
}

/// Monitor records speak their own vocabulary — a settled child reports
/// `finished`, not `success`. Map the live side onto the durable turn
/// vocabulary, otherwise a finished child stays "running" in every surface
/// that reads terminal-ness off the status string.
fn normalize_runtime_status(status: &str) -> Option<String> {
    let status = status.trim().to_ascii_lowercase();
    if status.is_empty() {
        return None;
    }
    let mapped = match status.as_str() {
        "finished" | "completed" | "complete" | "done" | "succeeded" => "success",
        "failed" | "failure" => "error",
        "canceled" | "aborted" => "cancelled",
        other => other,
    };
    Some(mapped.to_string())
}

fn is_terminal_status(status: &str) -> bool {
    matches!(
        status,
        "success"
            | "error"
            | "timeout"
            | "cancelled"
            | "failed"
            | "closed"
            | "archived"
            | "idle"
            | "not_found"
    )
}

fn is_failed_status(status: &str) -> bool {
    matches!(
        status,
        "error" | "timeout" | "cancelled" | "failed" | "closed" | "not_found"
    )
}

fn collab_agent_status(status: &str) -> &'static str {
    match status.trim().to_ascii_lowercase().as_str() {
        "queued" | "accepted" | "active" => "pending_init",
        "running" | "waiting" => "running",
        "cancelling" | "cancelled" => "interrupted",
        "success" | "idle" => "completed",
        "error" | "timeout" | "failed" => "errored",
        "closed" => "shutdown",
        "not_found" => "not_found",
        _ => "running",
    }
}

fn truncate_text(text: &str, max_chars: usize) -> String {
    let cleaned = text.trim();
    if cleaned.chars().count() <= max_chars {
        return cleaned.to_string();
    }
    let mut output = cleaned.chars().take(max_chars).collect::<String>();
    output.push_str("...");
    output
}

fn now_ts() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs_f64())
        .unwrap_or(0.0)
}

impl CompletionMode {
    fn as_str(self) -> &'static str {
        match self {
            CompletionMode::All => "all",
            CompletionMode::Any => "any",
            CompletionMode::FirstSuccess => "first_success",
        }
    }
}

impl RemainingAction {
    fn as_str(self) -> &'static str {
        match self {
            RemainingAction::Keep => "keep",
            RemainingAction::Interrupt => "interrupt",
            RemainingAction::Close => "close",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        encode_parent_turn_ref, is_auto_wake_consumed, is_failed_status, is_terminal_status,
        list_parent_subagents_with_options, parent_session_blocks_auto_wake,
        resolve_effective_status, select_effective_run, suppress_auto_wake_from_wait_result,
        suppress_auto_wake_from_wait_result_with_parent, try_mailbox_wake,
        ParentSubagentListOptions,
    };
    use crate::storage::*;
    use serde_json::{json, Value};
    use tempfile::tempdir;

    fn run_fixture(
        run_id: &str,
        status: &str,
        elapsed_s: f64,
        progress: Option<Value>,
        result: Option<&str>,
    ) -> SessionRunRecord {
        SessionRunRecord {
            run_id: run_id.to_string(),
            session_id: "sess_child".to_string(),
            parent_session_id: Some("sess_parent".to_string()),
            user_id: "fixture-owner".to_string(),
            dispatch_id: None,
            run_kind: Some("subagent".to_string()),
            requested_by: Some("subagent_control".to_string()),
            agent_id: None,
            model_name: Some("test-model".to_string()),
            status: status.to_string(),
            queued_time: 1.0,
            started_time: 1.0,
            finished_time: 1.0 + elapsed_s,
            elapsed_s,
            result: result.map(str::to_string),
            error: None,
            updated_time: 1.0 + elapsed_s,
            metadata: progress.map(|progress| json!({"subagent_progress": progress})),
        }
    }

    #[test]
    fn settled_child_keeps_its_result_when_a_later_run_never_started() {
        // Newest first, the order the storage query returns.
        let runs = vec![
            run_fixture("run_refused", "error", 0.02, None, None),
            run_fixture(
                "run_task",
                "success",
                2.04,
                Some(json!({"model_request_count": 2, "tool_calls": 1})),
                Some("25 个"),
            ),
        ];
        let picked = select_effective_run(runs).expect("a run is selected");
        assert_eq!(picked.run_id, "run_task");
        assert_eq!(picked.status, "success");
    }

    #[test]
    fn real_failure_still_wins_over_an_earlier_success() {
        let runs = vec![
            run_fixture(
                "run_failed",
                "error",
                3.5,
                Some(json!({"model_request_count": 4, "tool_calls": 2})),
                None,
            ),
            run_fixture("run_task", "success", 2.0, None, Some("done")),
        ];
        assert_eq!(
            select_effective_run(runs).map(|run| run.run_id),
            Some("run_failed".to_string())
        );
    }

    #[test]
    fn only_refused_runs_fall_back_to_the_newest_one() {
        let runs = vec![
            run_fixture("run_b", "error", 0.01, None, None),
            run_fixture("run_a", "error", 0.02, None, None),
        ];
        assert_eq!(
            select_effective_run(runs).map(|run| run.run_id),
            Some("run_b".to_string())
        );
    }

    #[test]
    fn finished_runtime_status_settles_the_card() {
        // The monitor says `finished`; the surfaces read terminal-ness off the
        // turn vocabulary, so the live word has to be translated.
        let status = resolve_effective_status("", Some("finished"), "archived");
        assert_eq!(status, "success");
        assert!(is_terminal_status(&status));
        assert!(!is_failed_status(&status));
        assert_eq!(
            resolve_effective_status("", Some("failed"), "active"),
            "error"
        );
    }

    #[test]
    fn archived_child_without_runs_is_done_not_failed() {
        let status = resolve_effective_status("", None, "archived");
        assert_eq!(status, "archived");
        assert!(
            is_terminal_status(&status),
            "archived settles the indicator"
        );
        assert!(!is_failed_status(&status), "archived is not a failure");
    }

    fn build_storage() -> (tempfile::TempDir, SqliteStorage) {
        let dir = tempdir().expect("tempdir");
        let db_path = dir.path().join("subagents-tests.db");
        (
            dir,
            SqliteStorage::new(db_path.to_string_lossy().to_string()),
        )
    }

    #[test]
    fn completed_child_snapshot_publishes_latest_status_and_metrics() {
        let (dir, storage) = build_storage();
        let user = "fixture-user";
        let parent = "fixture-parent";
        let child = "fixture-child";
        upsert_parent_session(&storage, user, parent);
        crate::storage::test_support::freeze_thread(dir.path(), user, parent);
        let accepted = storage
            .accept_thread_turn(
                user,
                parent,
                &json!({"content": "Fixture task", "client_message_id": "fixture-message"}),
            )
            .unwrap();
        upsert_child_session(&storage, user, parent, child, 1.0, None);
        upsert_session_run(
            &storage,
            user,
            parent,
            child,
            "fixture-run",
            1.0,
            None,
            Some(json!({"parent_user_round": 1, "subagent_progress": {
                "tool_calls": 2, "account_credits_consumed": 0, "context_tokens": 1024
            }})),
        );
        let session = storage.get_chat_session(user, child).unwrap().unwrap();
        let runtime = super::build_runtime_item(&storage, None, user, session.clone()).unwrap();
        let payload = super::runtime_thread_item(&storage, user, parent, runtime)
            .unwrap()
            .unwrap();
        assert_eq!(payload["turn_id"], accepted["turn_id"]);
        let first = storage.commit_thread_item(user, &payload).unwrap().unwrap();
        let mut record = storage.get_session_run("fixture-run").unwrap().unwrap();
        record.status = "success".to_string();
        record.metadata.as_mut().unwrap()["subagent_progress"]["tool_calls"] = json!(4);
        record.result = Some("Latest fixture reply".into());
        record.finished_time = 1.2;
        record.updated_time = 1.2;
        storage.upsert_session_run(&record).unwrap();
        let runtime = super::build_runtime_item(&storage, None, user, session).unwrap();
        let updated = super::runtime_thread_item(&storage, user, parent, runtime)
            .unwrap()
            .unwrap();
        let second = storage.commit_thread_item(user, &updated).unwrap().unwrap();
        assert_ne!(first["item_id"], second["item_id"]);
        // The canonical log keeps both immutable observations, while the chat
        // card collapses them onto one run and shows the committed outcome.
        let page = storage
            .thread_view_page(user, parent, "chat", None, 10)
            .unwrap();
        let row = page
            .chat
            .iter()
            .find(|row| row.root_turn_id == accepted["turn_id"].as_str().unwrap())
            .expect("parent chat row");
        assert_eq!(row.subagents.len(), 1);
        let card = &row.subagents[0];
        assert_eq!(card["run_id"], "fixture-run");
        assert_eq!(card["status"], "success");
        assert_eq!(card["terminal"], true);
        assert_eq!(card["latest_message"], "Latest fixture reply");
        assert_eq!(card["metrics"]["tool_calls"], 4);
        assert_eq!(card["metrics"]["account_credits_consumed"], 0);
    }

    #[test]
    fn legacy_placeholder_title_projects_the_child_brief() {
        let (_dir, storage) = build_storage();
        let user = "fixture-user";
        let parent = "fixture-parent";
        let child = "fixture-legacy-child";
        upsert_parent_session(&storage, user, parent);
        storage
            .upsert_chat_session(&ChatSessionRecord {
                session_id: child.to_string(),
                user_id: user.to_string(),
                title: "新会话".to_string(),
                status: "active".to_string(),
                created_at: 1.0,
                updated_at: 1.0,
                last_message_at: 1.0,
                agent_id: None,
                workspace_id: None,
                tool_overrides: Vec::new(),
                parent_session_id: Some(parent.to_string()),
                parent_message_id: None,
                spawn_label: None,
                spawned_by: Some("model".to_string()),
            })
            .expect("upsert legacy child");
        upsert_session_run(
            &storage,
            user,
            parent,
            child,
            "fixture-legacy-run",
            1.0,
            None,
            Some(json!({
                "parent_user_round": 1,
                "user_message_preview": "整理发票\n按月归档",
                "subagent_progress": {
                    "model_request_count": 3,
                    "account_credits_consumed": 0,
                    "credits": 3,
                    "model": "fixture-model"
                }
            })),
        );
        let items = super::list_parent_subagents(&storage, None, user, parent, None)
            .expect("list children");
        assert_eq!(items.len(), 1);
        // 旧的占位标题不是名字：投影必须换成任务首句。
        assert_eq!(items[0]["title"], "整理发票");
        assert_eq!(items[0]["model"], "fixture-model");
        assert_eq!(items[0]["model_name"], "fixture-model");
        // 免扣费运行的额度口径来自真实请求次数，而不是恒为 0 的账户扣费。
        assert_eq!(items[0]["metrics"]["credits"], 3);
    }

    fn upsert_parent_session(storage: &dyn StorageBackend, user_id: &str, session_id: &str) {
        upsert_parent_session_with_status(storage, user_id, session_id, "active");
    }

    #[test]
    fn child_pages_walk_creation_order_without_a_total() {
        let (_dir, storage) = build_storage();
        let user = "fixture-user";
        let parent = "fixture-parent";
        upsert_parent_session(&storage, user, parent);
        for (index, created) in [1.0_f64, 2.0, 3.0].iter().enumerate() {
            upsert_child_session(
                &storage,
                user,
                parent,
                &format!("fixture-child-{index}"),
                *created,
                None,
            );
        }
        let (first, more) = super::list_parent_subagents_page(&storage, None, user, parent, 0, 2)
            .expect("first page");
        assert_eq!(first.len(), 2);
        assert_eq!(first[0]["session_id"], "fixture-child-2");
        assert_eq!(first[1]["session_id"], "fixture-child-1");
        assert!(more, "a third child means another page exists");
        // 卡片不需要子线程的完整结果，刷新时不搬运大负载。
        assert!(first[0].get("result").is_none());

        let (second, more) = super::list_parent_subagents_page(&storage, None, user, parent, 2, 2)
            .expect("second page");
        assert_eq!(second.len(), 1);
        assert_eq!(second[0]["session_id"], "fixture-child-0");
        assert!(!more);

        let scoped =
            super::parent_subagent_payload(&storage, None, user, parent, "fixture-child-1")
                .expect("single card")
                .expect("child belongs to the parent");
        assert_eq!(scoped["session_id"], "fixture-child-1");
        assert!(
            super::parent_subagent_payload(
                &storage,
                None,
                user,
                "fixture-other",
                "fixture-child-1"
            )
            .expect("scoped lookup")
            .is_none(),
            "a child resolves only through its own parent"
        );
    }

    fn upsert_parent_session_with_status(
        storage: &dyn StorageBackend,
        user_id: &str,
        session_id: &str,
        status: &str,
    ) {
        storage
            .upsert_chat_session(&ChatSessionRecord {
                session_id: session_id.to_string(),
                user_id: user_id.to_string(),
                title: "parent".to_string(),
                status: status.to_string(),
                created_at: 1.0,
                updated_at: 1.0,
                last_message_at: 1.0,
                agent_id: Some("mother-1".to_string()),
                workspace_id: None,
                tool_overrides: Vec::new(),
                parent_session_id: None,
                parent_message_id: None,
                spawn_label: None,
                spawned_by: None,
            })
            .expect("upsert parent session");
    }

    fn upsert_monitor_record(
        storage: &dyn StorageBackend,
        user_id: &str,
        session_id: &str,
        status: &str,
        cancel_requested: bool,
    ) {
        storage
            .upsert_monitor_record(&json!({
                "session_id": session_id,
                "user_id": user_id,
                "status": status,
                "cancel_requested": cancel_requested,
                "updated_time": 2.0,
            }))
            .expect("upsert monitor record");
    }

    fn upsert_child_session(
        storage: &dyn StorageBackend,
        user_id: &str,
        parent_session_id: &str,
        session_id: &str,
        updated_at: f64,
        parent_message_id: Option<String>,
    ) {
        storage
            .upsert_chat_session(&ChatSessionRecord {
                session_id: session_id.to_string(),
                user_id: user_id.to_string(),
                title: session_id.to_string(),
                status: "active".to_string(),
                created_at: updated_at,
                updated_at,
                last_message_at: updated_at,
                agent_id: Some(format!("agent-{session_id}")),
                workspace_id: None,
                tool_overrides: Vec::new(),
                parent_session_id: Some(parent_session_id.to_string()),
                parent_message_id,
                spawn_label: Some(session_id.to_string()),
                spawned_by: Some("subagent_control".to_string()),
            })
            .expect("upsert child session");
    }

    fn upsert_session_run(
        storage: &dyn StorageBackend,
        user_id: &str,
        parent_session_id: &str,
        session_id: &str,
        run_id: &str,
        updated_time: f64,
        dispatch_id: Option<&str>,
        metadata: Option<Value>,
    ) {
        storage
            .upsert_session_run(&SessionRunRecord {
                run_id: run_id.to_string(),
                session_id: session_id.to_string(),
                parent_session_id: Some(parent_session_id.to_string()),
                user_id: user_id.to_string(),
                dispatch_id: dispatch_id.map(ToString::to_string),
                run_kind: Some("subagent".to_string()),
                requested_by: Some("subagent_control".to_string()),
                agent_id: Some(format!("agent-{session_id}")),
                model_name: None,
                status: "completed".to_string(),
                queued_time: updated_time,
                started_time: updated_time,
                finished_time: updated_time,
                elapsed_s: 0.2,
                result: Some(format!("result-{session_id}")),
                error: None,
                updated_time,
                metadata,
            })
            .expect("upsert session run");
    }

    #[test]
    fn list_parent_subagents_latest_turn_only_returns_only_latest_parent_turn() {
        let (_dir, storage) = build_storage();
        let user_id = "user_subagents";
        let parent_session_id = "sess_parent";
        upsert_parent_session(&storage, user_id, parent_session_id);

        let turn_1 = encode_parent_turn_ref(Some(1), Some(1)).expect("turn 1");
        let turn_2_1 = encode_parent_turn_ref(Some(2), Some(1)).expect("turn 2-1");
        let turn_2_2 = encode_parent_turn_ref(Some(2), Some(2)).expect("turn 2-2");

        upsert_child_session(
            &storage,
            user_id,
            parent_session_id,
            "sess_child_1",
            11.0,
            None,
        );
        upsert_session_run(
            &storage,
            user_id,
            parent_session_id,
            "sess_child_1",
            "run_child_1",
            11.0,
            Some("dispatch-a"),
            Some(json!({
                "parent_turn_ref": turn_1,
                "parent_user_round": 1,
                "parent_model_round": 1
            })),
        );

        upsert_child_session(
            &storage,
            user_id,
            parent_session_id,
            "sess_child_2",
            12.0,
            None,
        );
        upsert_session_run(
            &storage,
            user_id,
            parent_session_id,
            "sess_child_2",
            "run_child_2",
            12.0,
            Some("dispatch-b"),
            Some(json!({
                "parent_turn_ref": turn_2_1,
                "parent_user_round": 2,
                "parent_model_round": 1
            })),
        );

        upsert_child_session(
            &storage,
            user_id,
            parent_session_id,
            "sess_child_3",
            13.0,
            None,
        );
        upsert_session_run(
            &storage,
            user_id,
            parent_session_id,
            "sess_child_3",
            "run_child_3",
            13.0,
            Some("dispatch-c"),
            Some(json!({
                "parent_turn_ref": turn_2_2,
                "parent_user_round": 2,
                "parent_model_round": 2
            })),
        );

        let items = list_parent_subagents_with_options(
            &storage,
            None,
            user_id,
            parent_session_id,
            ParentSubagentListOptions {
                latest_turn_only: true,
                ..ParentSubagentListOptions::default()
            },
        )
        .expect("list subagents");

        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["session_id"], json!("sess_child_3"));
        assert_eq!(items[0]["parent_turn_ref"], json!(turn_2_2));
    }

    #[test]
    fn list_parent_subagents_matches_parent_turn_ref_from_session_fallback() {
        let (_dir, storage) = build_storage();
        let user_id = "user_subagents";
        let parent_session_id = "sess_parent";
        upsert_parent_session(&storage, user_id, parent_session_id);

        let fallback_turn = encode_parent_turn_ref(Some(3), Some(1)).expect("fallback turn");
        let other_turn = encode_parent_turn_ref(Some(3), Some(2)).expect("other turn");

        upsert_child_session(
            &storage,
            user_id,
            parent_session_id,
            "sess_child_fallback",
            21.0,
            Some(fallback_turn.clone()),
        );
        upsert_session_run(
            &storage,
            user_id,
            parent_session_id,
            "sess_child_fallback",
            "run_child_fallback",
            21.0,
            None,
            None,
        );

        upsert_child_session(
            &storage,
            user_id,
            parent_session_id,
            "sess_child_other",
            22.0,
            None,
        );
        upsert_session_run(
            &storage,
            user_id,
            parent_session_id,
            "sess_child_other",
            "run_child_other",
            22.0,
            None,
            Some(json!({
                "parent_turn_ref": other_turn,
                "parent_user_round": 3,
                "parent_model_round": 2
            })),
        );

        let items = list_parent_subagents_with_options(
            &storage,
            None,
            user_id,
            parent_session_id,
            ParentSubagentListOptions {
                parent_turn_ref: Some(fallback_turn.clone()),
                ..ParentSubagentListOptions::default()
            },
        )
        .expect("list subagents by turn ref");

        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["session_id"], json!("sess_child_fallback"));
        assert_eq!(items[0]["parent_turn_ref"], json!(fallback_turn));
        assert_eq!(items[0]["parent_user_round"], json!(3));
        assert_eq!(items[0]["parent_model_round"], json!(1));
    }

    #[test]
    fn list_parent_subagents_filters_by_parent_user_round_and_dispatch_id() {
        let (_dir, storage) = build_storage();
        let user_id = "user_subagents";
        let parent_session_id = "sess_parent";
        upsert_parent_session(&storage, user_id, parent_session_id);

        upsert_child_session(
            &storage,
            user_id,
            parent_session_id,
            "sess_child_a",
            31.0,
            None,
        );
        upsert_session_run(
            &storage,
            user_id,
            parent_session_id,
            "sess_child_a",
            "run_child_a",
            31.0,
            Some("dispatch-keep"),
            Some(json!({
                "parent_turn_ref": encode_parent_turn_ref(Some(5), Some(1)),
                "parent_user_round": 5,
                "parent_model_round": 1
            })),
        );

        upsert_child_session(
            &storage,
            user_id,
            parent_session_id,
            "sess_child_b",
            32.0,
            None,
        );
        upsert_session_run(
            &storage,
            user_id,
            parent_session_id,
            "sess_child_b",
            "run_child_b",
            32.0,
            Some("dispatch-keep"),
            Some(json!({
                "parent_turn_ref": encode_parent_turn_ref(Some(5), Some(2)),
                "parent_user_round": 5,
                "parent_model_round": 2
            })),
        );

        upsert_child_session(
            &storage,
            user_id,
            parent_session_id,
            "sess_child_c",
            33.0,
            None,
        );
        upsert_session_run(
            &storage,
            user_id,
            parent_session_id,
            "sess_child_c",
            "run_child_c",
            33.0,
            Some("dispatch-drop"),
            Some(json!({
                "parent_turn_ref": encode_parent_turn_ref(Some(4), Some(1)),
                "parent_user_round": 4,
                "parent_model_round": 1
            })),
        );

        let by_user_round = list_parent_subagents_with_options(
            &storage,
            None,
            user_id,
            parent_session_id,
            ParentSubagentListOptions {
                parent_user_round: Some(5),
                ..ParentSubagentListOptions::default()
            },
        )
        .expect("list by user round");
        let mut user_round_ids = by_user_round
            .iter()
            .filter_map(|item| item.get("session_id").and_then(Value::as_str))
            .collect::<Vec<_>>();
        user_round_ids.sort();
        assert_eq!(user_round_ids, vec!["sess_child_a", "sess_child_b"]);

        let by_dispatch = list_parent_subagents_with_options(
            &storage,
            None,
            user_id,
            parent_session_id,
            ParentSubagentListOptions {
                dispatch_id: Some("dispatch-keep".to_string()),
                ..ParentSubagentListOptions::default()
            },
        )
        .expect("list by dispatch");
        let mut dispatch_ids = by_dispatch
            .iter()
            .filter_map(|item| item.get("session_id").and_then(Value::as_str))
            .collect::<Vec<_>>();
        dispatch_ids.sort();
        assert_eq!(dispatch_ids, vec!["sess_child_a", "sess_child_b"]);
    }

    #[test]
    fn wait_result_suppresses_single_run_auto_wake_after_completion() {
        let parent_session_id = "sess_parent_wait_single";
        let run_id = "run_wait_single";
        suppress_auto_wake_from_wait_result(&json!({
            "completion_reached": true,
            "dispatch_id": Value::Null,
            "selected_items": [
                {
                    "parent_session_id": parent_session_id,
                    "run_id": run_id,
                }
            ]
        }));
        assert!(is_auto_wake_consumed(parent_session_id, None, Some(run_id)));
        assert!(!is_auto_wake_consumed(
            parent_session_id,
            None,
            Some("run_wait_single_other")
        ));
    }

    #[test]
    fn wait_result_suppresses_dispatch_auto_wake_after_completion() {
        let parent_session_id = "sess_parent_wait_dispatch";
        let dispatch_id = "dispatch_wait_consumed";
        suppress_auto_wake_from_wait_result(&json!({
            "completion_reached": true,
            "dispatch_id": dispatch_id,
            "selected_items": [
                {
                    "parent_session_id": parent_session_id,
                    "run_id": "run_wait_dispatch_a",
                    "dispatch_id": dispatch_id,
                }
            ]
        }));
        assert!(is_auto_wake_consumed(
            parent_session_id,
            Some(dispatch_id),
            None
        ));
        assert!(!is_auto_wake_consumed(
            parent_session_id,
            Some("dispatch_wait_consumed_other"),
            None
        ));
    }

    #[test]
    fn wait_result_suppresses_auto_wake_when_all_finished_flag_is_present() {
        let parent_session_id = "sess_parent_wait_all_finished";
        let run_id = "run_wait_all_finished";
        suppress_auto_wake_from_wait_result(&json!({
            "all_finished": true,
            "items": [
                {
                    "parent_session_id": parent_session_id,
                    "run_id": run_id,
                }
            ]
        }));
        assert!(is_auto_wake_consumed(parent_session_id, None, Some(run_id)));
    }

    #[test]
    fn wrapped_wait_result_suppresses_auto_wake_from_nested_data_payload() {
        let parent_session_id = "sess_parent_wait_wrapped";
        let run_id = "run_wait_wrapped";
        suppress_auto_wake_from_wait_result(&json!({
            "ok": true,
            "state": "completed",
            "data": {
                "all_finished": true,
                "items": [
                    {
                        "parent_session_id": parent_session_id,
                        "run_id": run_id,
                    }
                ]
            }
        }));
        assert!(is_auto_wake_consumed(parent_session_id, None, Some(run_id)));
    }

    #[test]
    fn wait_result_can_use_fallback_parent_session_to_suppress_auto_wake() {
        let parent_session_id = "sess_parent_wait_fallback";
        let run_id = "run_wait_fallback";
        suppress_auto_wake_from_wait_result_with_parent(
            &json!({
                "completion_reached": true,
                "run_ids": [run_id],
                "selected_items": [
                    {
                        "run_id": run_id,
                    }
                ]
            }),
            Some(parent_session_id),
        );
        assert!(is_auto_wake_consumed(parent_session_id, None, Some(run_id)));
    }

    #[test]
    fn parent_auto_wake_is_blocked_when_parent_monitor_is_cancelling() {
        let (_dir, storage) = build_storage();
        let user_id = "user_subagents";
        let parent_session_id = "sess_parent_cancelled";
        upsert_parent_session(&storage, user_id, parent_session_id);
        upsert_monitor_record(&storage, user_id, parent_session_id, "cancelling", true);

        assert!(
            parent_session_blocks_auto_wake(&storage, None, user_id, parent_session_id)
                .expect("inspect auto wake gate")
        );
    }

    #[test]
    fn parent_auto_wake_is_blocked_when_parent_session_is_not_active() {
        let (_dir, storage) = build_storage();
        let user_id = "user_subagents";
        let parent_session_id = "sess_parent_archived";
        upsert_parent_session_with_status(&storage, user_id, parent_session_id, "archived");

        assert!(
            parent_session_blocks_auto_wake(&storage, None, user_id, parent_session_id)
                .expect("inspect auto wake gate")
        );
    }

    #[test]
    fn parent_auto_wake_allows_active_parent_without_cancel_marker() {
        let (_dir, storage) = build_storage();
        let user_id = "user_subagents";
        let parent_session_id = "sess_parent_active";
        upsert_parent_session(&storage, user_id, parent_session_id);

        assert!(
            !parent_session_blocks_auto_wake(&storage, None, user_id, parent_session_id)
                .expect("inspect auto wake gate")
        );
    }

    #[test]
    fn completion_wake_prefers_an_open_parent_turn_mailbox() {
        let (dir, storage) = build_storage();
        let monitor = crate::monitor::MonitorState::new(
            std::sync::Arc::new(storage),
            crate::config::Config::default().observability,
            dir.path().to_string_lossy().into(),
        );
        let user_id = "user_subagents";
        let parent_session_id = "sess_parent_mailbox";
        let message = || crate::services::runtime::thread::mailbox::AgentMessage {
            id: "completion_run_mailbox".to_string(),
            source: "sess_child".to_string(),
            kind: "completion".to_string(),
            text: json!({"kind":"subagent_auto_wake","next_step":"report"}).to_string(),
            cancellation: None,
        };
        let inbox = monitor
            .mailboxes
            .open(user_id, parent_session_id)
            .expect("open parent mailbox");
        assert!(try_mailbox_wake(
            Some(&monitor),
            user_id,
            parent_session_id,
            message()
        ));
        let delivered = inbox.take(true);
        assert_eq!(delivered.len(), 1);
        assert_eq!(delivered[0].id, "completion_run_mailbox");
        // 轮次收尾后邮箱关闭：同一份完成观测退回持久唤醒。
        drop(inbox);
        assert!(!try_mailbox_wake(
            Some(&monitor),
            user_id,
            parent_session_id,
            message()
        ));
        assert!(!try_mailbox_wake(
            None,
            user_id,
            parent_session_id,
            message()
        ));
    }
}
