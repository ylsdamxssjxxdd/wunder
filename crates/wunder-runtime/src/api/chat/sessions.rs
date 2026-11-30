use super::{
    error_response, fetch_agent_record, format_ts, now_ts, resolve_thread_model_name,
    CHAT_SESSION_STATUS_ACTIVE, CHAT_SESSION_STATUS_ARCHIVED, DEFAULT_SESSION_TITLE,
};
use crate::api::user_context::resolve_user;
use crate::i18n;
use crate::monitor::MonitorState;
use crate::services::chat_runtime_projection::{load_chat_session_activity, MonitorStateView};
use crate::services::chat_transcript::build_chat_transcript;
use crate::services::llm::is_llm_model;
use crate::services::thread_catalog::StatusSignals;
use crate::state::AppState;
use crate::user_store::UserStore;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::{routing::get, routing::post, Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use tracing::warn;
use uuid::Uuid;

const DEFAULT_MESSAGE_LIMIT: i64 = 500;
const SESSION_DETAIL_MAX_LIMIT: i64 = 500;
const MAX_VISIBLE_HISTORY_PAGE_FETCHES: usize = 6;
const TRANSCRIPT_SUMMARY_CONTENT_LIMIT: usize = 6_000;
const TRANSCRIPT_SUMMARY_REASONING_LIMIT: usize = 1_500;

struct RawHistoryPage {
    history: Vec<Value>,
    has_more: bool,
    before_id: Option<i64>,
}

struct VisibleTranscriptPage {
    transcript: Vec<Value>,
    has_more: bool,
    before_seq: Option<i64>,
}

#[derive(Clone, Copy, Debug, Default)]
struct RunningTurnHint {
    user_round: Option<i64>,
    model_round: Option<i64>,
}

#[derive(Debug, Clone)]
struct SessionModelRuntime {
    config_key: Option<String>,
    display_name: Option<String>,
    max_context: Option<u32>,
}

pub(super) fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/wunder/chat/sessions",
            post(create_session).get(list_sessions),
        )
        .route(
            "/wunder/chat/sessions/{session_id}",
            get(get_session).delete(delete_session),
        )
        .route(
            "/wunder/chat/sessions/{session_id}/archive",
            post(archive_session),
        )
        .route(
            "/wunder/chat/sessions/{session_id}/restore",
            post(restore_session),
        )
        .route(
            "/wunder/chat/sessions/{session_id}/fork",
            post(fork_session),
        )
        .route(
            "/wunder/chat/sessions/{session_id}/title",
            post(update_session_title),
        )
        .route(
            "/wunder/chat/sessions/{session_id}/reasoning-effort",
            post(update_session_reasoning_effort),
        )
        .route(
            "/wunder/chat/sessions/{session_id}/model",
            post(update_session_model),
        )
        .route(
            "/wunder/chat/sessions/{session_id}/thread-log/messages",
            get(get_session_history),
        )
        .route(
            "/wunder/chat/sessions/{session_id}/thread-log/items/{item_id}/feedback",
            post(submit_message_feedback),
        )
}

#[derive(Debug, Deserialize)]
struct SessionListQuery {
    /// Bounded client catalog reconciliation, independent of the requested page.
    #[serde(default)]
    known_session_ids: Option<String>,
    #[serde(default)]
    page: Option<i64>,
    #[serde(default)]
    page_size: Option<i64>,
    #[serde(default)]
    offset: Option<i64>,
    #[serde(default)]
    limit: Option<i64>,
    #[serde(default)]
    agent_id: Option<String>,
    #[serde(
        default,
        alias = "parent_id",
        alias = "parentId",
        alias = "parentSessionId"
    )]
    parent_session_id: Option<String>,
    #[serde(default)]
    status: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CreateSessionRequest {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    agent_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ForkSessionRequest {
    #[serde(default, alias = "userRound", alias = "through_round")]
    user_round: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct SessionDetailQuery {
    #[serde(default)]
    limit: Option<i64>,
    #[serde(default)]
    summary: bool,
}

#[derive(Debug, Deserialize)]
struct HistoryPageQuery {
    #[serde(default)]
    before_seq: Option<String>,
    #[serde(default)]
    limit: Option<i64>,
    #[serde(default)]
    summary: bool,
}

#[derive(Debug, Deserialize)]
struct SessionTitleUpdateRequest {
    title: String,
}

#[derive(Debug, Deserialize)]
struct SessionReasoningEffortUpdateRequest {
    reasoning_effort: String,
}

#[derive(Debug, Deserialize)]
struct SessionModelUpdateRequest {
    /// Thread model override; empty clears it so the thread follows the agent
    /// configuration again.
    #[serde(default)]
    model_name: String,
}

#[derive(Debug, Deserialize)]
struct MessageFeedbackRequest {
    vote: String,
}

async fn create_session(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<CreateSessionRequest>,
) -> Result<Json<Value>, Response> {
    let resolved = resolve_user(&state, &headers, None).await?;
    let now = now_ts();
    let session_id = format!("sess_{}", Uuid::new_v4().simple());
    let title = payload
        .title
        .unwrap_or_else(|| DEFAULT_SESSION_TITLE.to_string())
        .trim()
        .to_string();
    let agent_id = payload
        .agent_id
        .as_deref()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    let agent_record =
        fetch_agent_record(&state, &resolved.user, agent_id.as_deref(), false).await?;
    let record = crate::storage::ChatSessionRecord {
        session_id: session_id.clone(),
        user_id: resolved.user.user_id.clone(),
        title: if title.is_empty() {
            DEFAULT_SESSION_TITLE.to_string()
        } else {
            title
        },
        status: CHAT_SESSION_STATUS_ACTIVE.to_string(),
        created_at: now,
        updated_at: now,
        last_message_at: now,
        agent_id,
        workspace_id: None,
        tool_overrides: Vec::new(),
        parent_session_id: None,
        parent_message_id: None,
        spawn_label: None,
        spawned_by: None,
    };
    state
        .user_store
        .upsert_chat_session(&record)
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    let config = state.config_store.get().await;
    let runtime = resolve_session_model_runtime(&config, agent_record.as_ref());
    let goal = state
        .kernel
        .orchestrator
        .goal_handle()
        .get_view(&state.storage, &resolved.user.user_id, &session_id)
        .await
        .ok()
        .flatten();
    let mut payload = session_payload(&record);
    insert_session_goal_payload(&mut payload, goal.as_ref());
    insert_session_runtime_fields(
        &mut payload,
        runtime.as_ref(),
        state
            .workspace
            .load_session_context_tokens(&resolved.user.user_id, &session_id),
        state
            .workspace
            .load_session_compacted(&resolved.user.user_id, &session_id),
    );
    Ok(Json(json!({ "data": payload })))
}

fn build_forked_session_record(
    source: &crate::storage::ChatSessionRecord,
    session_id: String,
    title: String,
    now: f64,
) -> crate::storage::ChatSessionRecord {
    crate::storage::ChatSessionRecord {
        session_id,
        user_id: source.user_id.clone(),
        title,
        status: CHAT_SESSION_STATUS_ACTIVE.to_string(),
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
    }
}

async fn fork_session(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(session_id): AxumPath<String>,
    Json(payload): Json<ForkSessionRequest>,
) -> Result<Json<Value>, Response> {
    let resolved = resolve_user(&state, &headers, None).await?;
    let source_session_id = session_id.trim().to_string();
    let through_round = payload
        .user_round
        .filter(|round| *round > 0)
        .ok_or_else(|| error_response(StatusCode::BAD_REQUEST, i18n::t("error.param_required")))?;
    let source = state
        .user_store
        .get_chat_session(&resolved.user.user_id, &source_session_id)
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?
        .ok_or_else(|| error_response(StatusCode::NOT_FOUND, i18n::t("error.session_not_found")))?;
    let (existing, _) = state
        .user_store
        .list_chat_sessions_by_status(&resolved.user.user_id, None, None, None, 0, 1000)
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    let title = wunder_core::thread_store::fork_thread_title(
        &source.title,
        existing.iter().map(|item| item.title.as_str()),
    );
    let now = now_ts();
    let target_session_id = format!("sess_{}", Uuid::new_v4().simple());
    let record = build_forked_session_record(&source, target_session_id.clone(), title, now);
    state
        .user_store
        .upsert_chat_session(&record)
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;

    let storage = state.storage.clone();
    let user_id = resolved.user.user_id.clone();
    let source_for_fork = source_session_id.clone();
    let target_for_fork = target_session_id.clone();
    if let Err(err) = crate::core::blocking::run_db("api.chat.fork_session", move || {
        storage.fork_thread_log(&user_id, &source_for_fork, &target_for_fork, through_round)
    })
    .await
    {
        let _ = state
            .user_store
            .delete_chat_session(&resolved.user.user_id, &target_session_id);
        warn!(error = %err, "session fork failed");
        return Err(error_response(StatusCode::CONFLICT, err.to_string()));
    }

    let model_override = state
        .workspace
        .load_session_model_override(&resolved.user.user_id, &source_session_id);
    if let Err(err) = state.workspace.save_session_model_override(
        &resolved.user.user_id,
        &target_session_id,
        model_override.as_deref(),
    ) {
        warn!(error = %err, "forked session model override was not copied");
    }
    let reasoning_effort = state
        .workspace
        .load_session_reasoning_effort(&resolved.user.user_id, &source_session_id);
    if let Err(err) = state.workspace.save_session_reasoning_effort(
        &resolved.user.user_id,
        &target_session_id,
        &reasoning_effort,
    ) {
        warn!(error = %err, "forked session reasoning effort was not copied");
    }
    let context_tokens = state
        .workspace
        .load_session_context_tokens(&resolved.user.user_id, &source_session_id);
    state.workspace.save_session_context_tokens(
        &resolved.user.user_id,
        &target_session_id,
        context_tokens,
    );

    let config = state.config_store.get().await;
    let agent_record =
        fetch_agent_record(&state, &resolved.user, record.agent_id.as_deref(), true).await?;
    let runtime = resolve_session_model_runtime_with_override(
        &config,
        agent_record.as_ref(),
        model_override.as_deref(),
    );
    let mut payload = session_payload(&record);
    insert_session_goal_payload(&mut payload, None);
    insert_session_runtime_fields(
        &mut payload,
        runtime.as_ref(),
        context_tokens,
        state
            .workspace
            .load_session_compacted(&resolved.user.user_id, &target_session_id),
    );
    Ok(Json(json!({ "data": payload })))
}

async fn list_sessions(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<SessionListQuery>,
) -> Result<Json<Value>, Response> {
    let resolved = resolve_user(&state, &headers, None).await?;
    let (offset, limit) = resolve_pagination(&query);
    let known_ids = query
        .known_session_ids
        .as_deref()
        .unwrap_or("")
        .split(',')
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .collect::<Vec<_>>();
    if known_ids.len() > 100 || known_ids.iter().any(|id| id.len() > 128) {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            i18n::t("error.param_required"),
        ));
    }
    let storage = state.storage.clone();
    let user_id = resolved.user.user_id.clone();
    let known_ids = known_ids
        .into_iter()
        .map(str::to_string)
        .collect::<Vec<_>>();
    let unavailable_ids = crate::core::blocking::run_db(
        "api.chat.reconcile_catalog",
        move || -> anyhow::Result<Vec<String>> {
            let active = storage
                .list_active_chat_session_ids(&user_id, &known_ids)?
                .into_iter()
                .collect::<std::collections::HashSet<_>>();
            Ok(known_ids
                .into_iter()
                .filter(|id| !active.contains(id))
                .collect())
        },
    )
    .await
    .map_err(|err| {
        warn!(error = %err, "session catalog reconciliation failed");
        error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            i18n::t("error.internal_error"),
        )
    })?;
    let agent_id = query.agent_id.as_deref().map(str::trim);
    let parent_session_id = query.parent_session_id.as_deref().map(str::trim);
    let status_filter = match query.status.as_deref().map(str::trim) {
        Some(value) if value.eq_ignore_ascii_case(CHAT_SESSION_STATUS_ARCHIVED) => {
            Some(CHAT_SESSION_STATUS_ARCHIVED)
        }
        Some(value) if value.eq_ignore_ascii_case("all") => None,
        _ => Some(CHAT_SESSION_STATUS_ACTIVE),
    };
    let (sessions, total) = if parent_session_id.is_none() {
        state.storage.list_work_chat_sessions(
            &resolved.user.user_id,
            agent_id,
            status_filter,
            offset,
            limit,
        )
    } else {
        state.user_store.list_chat_sessions_by_status(
            &resolved.user.user_id,
            agent_id,
            parent_session_id,
            status_filter,
            offset,
            limit,
        )
    }
    .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    let config = state.config_store.get().await;
    let mut agent_record_map: HashMap<String, Option<crate::storage::UserAgentRecord>> =
        HashMap::new();
    let session_ids = sessions
        .iter()
        .map(|record| record.session_id.clone())
        .collect::<Vec<_>>();
    let goal_map = state
        .kernel
        .orchestrator
        .goal_handle()
        .list_views(&state.storage, &resolved.user.user_id, &session_ids)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|view| (view.record.session_id.clone(), view))
        .collect::<HashMap<_, _>>();
    let mut items = Vec::with_capacity(sessions.len());
    let session_ids = sessions
        .iter()
        .map(|record| record.session_id.clone())
        .collect::<Vec<_>>();
    let durable_turn_tails = state
        .storage
        .thread_turn_tails(&resolved.user.user_id, &session_ids)
        .unwrap_or_default();
    let usage_by_session = state.monitor.session_usage_summaries(&session_ids);
    // Workspace display names for this page: one bounded read per request so
    // clients can label every thread with the workspace that owns it without a
    // per-row round trip.
    let workspace_names = state
        .storage
        .list_workspaces(&resolved.user.user_id)
        .unwrap_or_default()
        .into_iter()
        .map(|record| (record.workspace_id.clone(), record))
        .collect::<HashMap<String, crate::storage::WorkspaceRecord>>();
    for record in &sessions {
        let mut payload = session_payload(record);
        if let Value::Object(map) = &mut payload {
            insert_session_workspace_fields(map, record.workspace_id.as_deref(), &workspace_names);
            map.insert(
                "reasoning_effort".to_string(),
                json!(state
                    .workspace
                    .load_session_reasoning_effort(&resolved.user.user_id, &record.session_id)),
            );
            // Thread model override; absent means the thread follows the agent
            // configuration.
            if let Some(session_model) = state
                .workspace
                .load_session_model_override(&resolved.user.user_id, &record.session_id)
            {
                map.insert("session_model_name".to_string(), json!(session_model));
            }
        }
        let monitor = state.monitor.get_record(&record.session_id);
        // Background commands and subagents outlive their turn: a settled row
        // that still owns this work reads as running, exactly as in the
        // desktop directory.
        let background = state
            .control
            .command_sessions
            .has_background_tasks(&record.session_id)
            || state.monitor.has_running_child_runs(&record.session_id);
        // One precedence table for every client: the chat list resolves its wire
        // status from the same signals the local directory uses.
        let runtime_status = StatusSignals {
            record: record.status.as_str(),
            monitor: monitor
                .as_ref()
                .and_then(|value| value.monitor_status())
                .unwrap_or_default(),
            turn: durable_turn_tails
                .get(&record.session_id)
                .map(|tail| tail.turn_status.as_str())
                .unwrap_or_default(),
            runtime: "",
            running: false,
            background,
        }
        .runtime_status();
        // The runtime head is the live execution projection. Its transport
        // placeholders ("idle"/"ready"/...) mean "nothing in flight", not
        // "the last turn vanished": keep the durable outcome the signals
        // derived above. Only a head carrying real work or an explicit
        // outcome may override it. Background work outranks a settled head:
        // the thread still owes work even though its last turn finished.
        let head_status = durable_turn_tails
            .get(&record.session_id)
            .and_then(|tail| tail.runtime_head.as_ref())
            .map(|head| head.runtime_status.trim().to_ascii_lowercase())
            .unwrap_or_default();
        let head_is_transport = matches!(
            head_status.as_str(),
            "" | "idle" | "ready" | "not_loaded" | "paused" | "none"
        );
        let runtime_status = if head_is_transport || background {
            runtime_status
        } else {
            head_status.as_str()
        };
        if let Value::Object(map) = &mut payload {
            if let Some(head) = durable_turn_tails
                .get(&record.session_id)
                .and_then(|tail| tail.runtime_head.as_ref())
            {
                map.insert("runtime_head".into(), json!(head));
            }
            map.insert("runtime_status".to_string(), json!(runtime_status));
            map.insert("runtimeStatus".to_string(), json!(runtime_status));
            map.insert("thread_status".to_string(), json!(runtime_status));
            map.insert("background_work".to_string(), json!(background));
            insert_session_queue_fields(map, monitor.as_ref(), &runtime_status);
        }
        if let Some(usage) = usage_by_session.get(&record.session_id) {
            if let Value::Object(map) = &mut payload {
                map.insert("consumed_tokens".to_string(), json!(usage.consumed_tokens));
                map.insert("tool_calls".to_string(), json!(usage.tool_calls));
                map.insert(
                    "model_request_count".to_string(),
                    json!(usage.model_request_count),
                );
                // Legacy alias retained for older clients during the protocol migration.
                map.insert("quota_used".to_string(), json!(usage.model_request_count));
            }
        }
        insert_session_goal_payload(&mut payload, goal_map.get(&record.session_id));
        let runtime = resolve_cached_session_model_runtime(
            &config,
            &mut agent_record_map,
            &state,
            &resolved.user,
            record.agent_id.as_deref(),
        )
        .await?;
        insert_session_runtime_fields(
            &mut payload,
            runtime.as_ref(),
            state
                .workspace
                .load_session_context_tokens(&resolved.user.user_id, &record.session_id),
            state
                .workspace
                .load_session_compacted(&resolved.user.user_id, &record.session_id),
        );
        items.push(payload);
    }
    Ok(Json(
        json!({ "data": { "total": total, "items": items, "unavailable_session_ids": unavailable_ids } }),
    ))
}

async fn get_session(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(session_id): AxumPath<String>,
    Query(query): Query<SessionDetailQuery>,
) -> Result<Json<Value>, Response> {
    let resolved = resolve_user(&state, &headers, None).await?;
    let is_admin = UserStore::is_admin(&resolved.user);
    let session_id = session_id.trim().to_string();
    if session_id.is_empty() {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            i18n::t("error.content_required"),
        ));
    }
    let record = state
        .user_store
        .get_chat_session(&resolved.user.user_id, &session_id)
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?
        .ok_or_else(|| error_response(StatusCode::NOT_FOUND, i18n::t("error.session_not_found")))?;
    let agent_record =
        fetch_agent_record(&state, &resolved.user, record.agent_id.as_deref(), true).await?;
    let agent_name = agent_record
        .as_ref()
        .map(|item| item.name.trim())
        .filter(|value| !value.is_empty())
        .map(str::to_string);

    let monitor_record = state.monitor.get_record(&session_id);
    // Capture before reading the transcript so the watcher can replay concurrent changes.
    let thread_change_cursor = state
        .workspace
        .latest_thread_change_seq(&session_id)
        .map_err(|err| error_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?;
    let limit = normalize_session_detail_limit(
        query.limit,
        if is_admin { 0 } else { DEFAULT_MESSAGE_LIMIT },
    );
    let mut history_incomplete = false;
    let mut transcript_page = match load_visible_transcript_page(
        state.as_ref(),
        &resolved.user.user_id,
        &session_id,
        None,
        limit,
    ) {
        Ok(page) => page,
        Err(err) => {
            warn!(
                "load history failed: user_id={}, session_id={}, error={err}",
                resolved.user.user_id, session_id
            );
            history_incomplete = true;
            VisibleTranscriptPage {
                transcript: Vec::new(),
                has_more: false,
                before_seq: None,
            }
        }
    };
    let activity = load_chat_session_activity(&state, &session_id, monitor_record.as_ref()).await;
    let monitor_active = activity.running;
    let active_queue_tasks = list_active_queue_tasks(&state.user_store, &session_id);
    // The queue endpoint contains both parked input (`input`/`scheduler`) and
    // global capacity waits. Only the latter owns the session's queued state;
    // an input parked behind an active execution must keep the thread running.
    let capacity_queue_phase = !monitor_active
        && active_queue_tasks.iter().any(|task| {
            task.request_payload
                .pointer("/__queue_wait/reason")
                .and_then(Value::as_str)
                // Older queue records predate the reason field. Keep their
                // historical projection until they are rewritten by the
                // queue worker; new records always carry an explicit reason.
                .is_none_or(|reason| reason.eq_ignore_ascii_case("capacity"))
        });
    let mut transcript = std::mem::take(&mut transcript_page.transcript);
    project_queued_session_messages(&mut transcript, &active_queue_tasks, capacity_queue_phase);
    apply_session_running_state(
        &mut transcript,
        monitor_active,
        running_turn_hint(monitor_record.as_ref()),
    );
    let transcript = transcript
        .into_iter()
        .enumerate()
        .map(|(index, item)| {
            if let Value::Object(mut map) = item {
                map.insert("turn_index".to_string(), json!((index + 1) as i64));
                return Value::Object(map);
            }
            item
        })
        .collect::<Vec<_>>();
    let transcript = if query.summary {
        summarize_transcript_messages(transcript)
    } else {
        transcript
    };

    let config = state.config_store.get().await;
    let session_model_override = state
        .workspace
        .load_session_model_override(&resolved.user.user_id, &session_id);
    let runtime = resolve_session_model_runtime_with_override(
        &config,
        agent_record.as_ref(),
        session_model_override.as_deref(),
    );
    let context_tokens = state
        .workspace
        .load_session_context_tokens(&resolved.user.user_id, &session_id)
        .max(0);
    let context_compacted = state
        .workspace
        .load_session_compacted(&resolved.user.user_id, &session_id);
    let goal = state
        .kernel
        .orchestrator
        .goal_handle()
        .get_view(&state.storage, &resolved.user.user_id, &session_id)
        .await
        .ok()
        .flatten();
    let log_overview = state
        .monitor
        .get_log_overview(&session_id)
        .map(|mut overview| {
            if let Value::Object(map) = &mut overview {
                if let Some(agent_name) = agent_name.as_ref() {
                    map.insert("agent_name".to_string(), json!(agent_name));
                }
            }
            overview
        });
    let log_overview = merge_persisted_transcript_metrics(
        log_overview,
        &transcript,
        &session_id,
        agent_name.as_deref(),
    );
    Ok(Json(json!({
        "data": {
            "id": record.session_id,
            "user_name": resolved.user.username,
            "title": record.title,
            "created_at": format_ts(record.created_at),
            "updated_at": format_ts(record.updated_at),
            "last_message_at": format_ts(record.last_message_at),
            "agent_id": record.agent_id,
            "agent_name": agent_name,
            "tool_overrides": record.tool_overrides,
            "reasoning_effort": state.workspace.load_session_reasoning_effort(&resolved.user.user_id, &session_id),
            "session_model_name": session_model_override,
            "history_incomplete": history_incomplete,
            "transcript": transcript,
            "model_name": runtime.as_ref().and_then(|runtime| runtime.display_name.clone()),
            "model_key": runtime.as_ref().and_then(|runtime| runtime.config_key.clone()),
            "context_max_tokens": runtime.as_ref().and_then(|runtime| runtime.max_context),
            "context_total_tokens": runtime.as_ref().and_then(|runtime| runtime.max_context),
            "goal": goal.as_ref().map(crate::services::goal::goal_payload),
            "context_tokens": context_tokens,
            "context_occupancy_tokens": context_tokens,
            "context_compacted": context_compacted,
            "contextCompacted": context_compacted,
            "log_overview": log_overview,
            "has_more": transcript_page.has_more,
            "before_seq": transcript_page.before_seq,
            "thread_change_cursor": thread_change_cursor,
            "running": monitor_active,
            "queued": capacity_queue_phase,
            "runtime": activity.runtime.unwrap_or_else(|| json!({"thread_status": if monitor_active { "running" } else if capacity_queue_phase { "queued" } else { "idle" }, "loaded": true}))
        }
    })))
}

async fn update_session_reasoning_effort(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(session_id): AxumPath<String>,
    Json(payload): Json<SessionReasoningEffortUpdateRequest>,
) -> Result<Json<Value>, Response> {
    let resolved = resolve_user(&state, &headers, None).await?;
    let session_id = session_id.trim().to_string();
    if session_id.is_empty() {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            i18n::t("error.content_required"),
        ));
    }
    let exists = state
        .user_store
        .get_chat_session(&resolved.user.user_id, &session_id)
        .map_err(|error| error_response(StatusCode::BAD_REQUEST, error.to_string()))?;
    if exists.is_none() {
        return Err(error_response(
            StatusCode::NOT_FOUND,
            i18n::t("error.session_not_found"),
        ));
    }
    let reasoning_effort = state
        .workspace
        .save_session_reasoning_effort(
            &resolved.user.user_id,
            &session_id,
            &payload.reasoning_effort,
        )
        .map_err(|error| error_response(StatusCode::BAD_REQUEST, error.to_string()))?;
    Ok(Json(
        json!({ "data": { "id": session_id, "reasoning_effort": reasoning_effort } }),
    ))
}

async fn update_session_model(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(session_id): AxumPath<String>,
    Json(payload): Json<SessionModelUpdateRequest>,
) -> Result<Json<Value>, Response> {
    let resolved = resolve_user(&state, &headers, None).await?;
    let session_id = session_id.trim().to_string();
    if session_id.is_empty() {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            i18n::t("error.content_required"),
        ));
    }
    let exists = state
        .user_store
        .get_chat_session(&resolved.user.user_id, &session_id)
        .map_err(|error| error_response(StatusCode::BAD_REQUEST, error.to_string()))?;
    if exists.is_none() {
        return Err(error_response(
            StatusCode::NOT_FOUND,
            i18n::t("error.session_not_found"),
        ));
    }
    let requested = payload.model_name.trim().to_string();
    // An empty value clears the override; a non-empty value must still resolve
    // to a configured LLM so a typo never silently pins the thread to the
    // fallback chain.
    if !requested.is_empty() {
        let config = state.config_store.get().await;
        let valid = config
            .llm
            .models
            .get(&requested)
            .is_some_and(crate::services::llm::is_llm_model);
        if !valid {
            return Err(error_response(
                StatusCode::BAD_REQUEST,
                i18n::t("error.model_not_found"),
            ));
        }
    }
    state
        .workspace
        .save_session_model_override(
            &resolved.user.user_id,
            &session_id,
            if requested.is_empty() {
                None
            } else {
                Some(requested.as_str())
            },
        )
        .map_err(|error| error_response(StatusCode::BAD_REQUEST, error.to_string()))?;
    Ok(Json(json!(
        { "data": { "id": session_id, "model_name": requested } }
    )))
}

/// Monitor events are intentionally bounded and older sessions may not retain
/// the output timing events needed to calculate a decode speed. The assistant
/// transcript stores the final, user-visible timing snapshot, so use it to
/// complete the presentation projection when the monitor value is unavailable.
fn merge_persisted_transcript_metrics(
    overview: Option<Value>,
    transcript: &[Value],
    session_id: &str,
    agent_name: Option<&str>,
) -> Option<Value> {
    let metric = |stats: &serde_json::Map<String, Value>, keys: &[&str]| -> Option<f64> {
        keys.iter().find_map(|key| {
            let value = stats.get(*key)?;
            value
                .as_f64()
                .or_else(|| value.as_i64().map(|number| number as f64))
                .filter(|number| number.is_finite() && *number > 0.0)
        })
    };
    const MIN_DECODE_DURATION_S: f64 = wunder_core::llm_speed::MIN_DECODE_DURATION_S;
    let measured_duration = |stats: &serde_json::Map<String, Value>| -> Option<f64> {
        metric(
            stats,
            &[
                "decode_duration_total_s",
                "decode_duration_s",
                "visible_decode_duration_s",
            ],
        )
        .filter(|duration| *duration >= MIN_DECODE_DURATION_S)
    };
    let persisted_stats = transcript.iter().rev().find_map(|message| {
        if message.get("role").and_then(Value::as_str) != Some("assistant") {
            return None;
        }
        let stats = message.get("stats").and_then(Value::as_object)?;
        let direct_speed = metric(
            stats,
            &[
                "visible_decode_speed_tps",
                "decode_speed_tps",
                "avg_model_round_speed_tps",
                "avg_model_round_decode_speed_tps",
            ],
        )
        .filter(|_| measured_duration(stats).is_some());
        let derived_speed = metric(stats, &["visible_decode_tokens", "decode_tokens"])
            .zip(measured_duration(stats))
            .filter(|(_, duration)| *duration >= MIN_DECODE_DURATION_S);
        (direct_speed.is_some() || derived_speed.is_some()).then_some(stats)
    });
    let Some(stats) = persisted_stats else {
        return overview;
    };
    let decode_speed = metric(
        stats,
        &[
            "visible_decode_speed_tps",
            "decode_speed_tps",
            "avg_model_round_speed_tps",
            "avg_model_round_decode_speed_tps",
        ],
    )
    .filter(|_| measured_duration(stats).is_some());
    let decode_speed = decode_speed.or_else(|| {
        let tokens = metric(stats, &["visible_decode_tokens", "decode_tokens"])?;
        let duration = measured_duration(stats)?;
        (duration >= MIN_DECODE_DURATION_S).then_some(tokens / duration)
    });
    let Some(decode_speed) = decode_speed.filter(|value| value.is_finite() && *value > 0.0) else {
        return overview;
    };

    let mut map = match overview {
        Some(Value::Object(map)) => map,
        Some(_) => serde_json::Map::new(),
        None => serde_json::Map::new(),
    };
    map.entry("session_id".to_string())
        .or_insert_with(|| json!(session_id));
    if let Some(agent_name) = agent_name.filter(|value| !value.trim().is_empty()) {
        map.entry("agent_name".to_string())
            .or_insert_with(|| json!(agent_name));
    }
    let overview_speed_missing = map
        .get("decode_speed_tps")
        .and_then(Value::as_f64)
        .is_none_or(|value| !value.is_finite() || value <= 0.0);
    if overview_speed_missing {
        map.insert("decode_speed_tps".to_string(), json!(decode_speed));
    }
    if map.get("decode_duration_s").is_none_or(Value::is_null) {
        if let Some(duration) = measured_duration(stats) {
            map.insert("decode_duration_s".to_string(), json!(duration));
        }
    }
    Some(Value::Object(map))
}

fn normalize_session_detail_limit(raw: Option<i64>, fallback: i64) -> i64 {
    let value = raw.unwrap_or(fallback);
    if value <= 0 {
        0
    } else {
        value.min(SESSION_DETAIL_MAX_LIMIT)
    }
}

fn summarize_transcript_messages(transcript: Vec<Value>) -> Vec<Value> {
    transcript
        .into_iter()
        .map(summarize_transcript_message)
        .collect()
}

fn summarize_transcript_message(mut message: Value) -> Value {
    let Some(map) = message.as_object_mut() else {
        return message;
    };
    summarize_transcript_text_field(map, "content", TRANSCRIPT_SUMMARY_CONTENT_LIMIT);
    summarize_transcript_text_field(map, "reasoning", TRANSCRIPT_SUMMARY_REASONING_LIMIT);
    // Workflow and subagent details are hydrated only for an explicitly expanded message.
    for key in ["workflowItems", "subagents"] {
        if let Some(Value::Array(items)) = map.get(key) {
            if !items.is_empty() {
                map.insert(format!("{}_truncated", key), Value::Bool(true));
                map.remove(key);
            }
        }
    }
    message
}

fn summarize_transcript_text_field(
    map: &mut serde_json::Map<String, Value>,
    key: &str,
    limit: usize,
) {
    let Some(text) = map.get(key).and_then(Value::as_str) else {
        return;
    };
    let length = text.chars().count();
    if length <= limit {
        return;
    }
    let prefix = text.chars().take(limit).collect::<String>();
    map.insert(key.to_string(), Value::String(prefix));
    map.insert(format!("{key}_truncated"), Value::Bool(true));
    map.insert(format!("{key}_length"), json!(length));
}

fn oldest_item_seq_from_transcript(transcript: &[Value]) -> Option<i64> {
    transcript
        .iter()
        .find_map(|item| item.get("created_seq").and_then(Value::as_i64))
}

fn merge_visible_transcript_page(
    transcript: &mut Vec<Value>,
    page_transcript: Vec<Value>,
    limit: i64,
) -> bool {
    if page_transcript.is_empty() {
        return false;
    }
    let mut merged = page_transcript;
    merged.extend(std::mem::take(transcript));
    let trimmed = limit > 0 && merged.len() > limit as usize;
    if limit > 0 && merged.len() > limit as usize {
        let overflow = merged.len() - limit as usize;
        merged.drain(0..overflow);
    }
    *transcript = merged;
    trimmed
}

fn raw_item_page_from_loaded_history(mut history: Vec<Value>, limit: i64) -> RawHistoryPage {
    let has_more = limit > 0 && history.len() as i64 > limit;
    if has_more && !history.is_empty() {
        history.remove(0);
    }
    let before_id = history
        .first()
        .and_then(|item| item.get("created_seq"))
        .and_then(Value::as_i64);
    RawHistoryPage {
        history,
        has_more,
        before_id,
    }
}

fn item_page_cursor_after_merge(
    transcript_was_trimmed: bool,
    transcript: &[Value],
    raw_before_id: Option<i64>,
) -> Option<i64> {
    if transcript_was_trimmed {
        oldest_item_seq_from_transcript(transcript).or(raw_before_id)
    } else {
        raw_before_id
    }
}

fn load_visible_transcript_page(
    state: &AppState,
    user_id: &str,
    session_id: &str,
    before_id: Option<i64>,
    limit: i64,
) -> anyhow::Result<VisibleTranscriptPage> {
    let requested = if limit > 0 { limit } else { 500 };
    let rows = state.storage.list_thread_visible_messages(
        user_id,
        session_id,
        before_id,
        requested.saturating_add(1),
    )?;
    let has_more = rows.len() > requested as usize;
    let mut rows = rows;
    if has_more {
        rows.truncate(requested as usize);
    }
    rows.reverse();
    for message in &mut rows {
        crate::services::thread_log::hydrate_active_text(
            state.storage.as_ref(),
            user_id,
            session_id,
            message,
        )?;
    }
    let transcript = build_chat_transcript(session_id, rows);
    let next_before = transcript
        .first()
        .and_then(|item| item.get("created_seq"))
        .and_then(Value::as_i64)
        .or_else(|| before_id.filter(|_| has_more));
    Ok(VisibleTranscriptPage {
        transcript,
        has_more: has_more,
        before_seq: next_before,
    })
}

async fn get_session_history(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(session_id): AxumPath<String>,
    Query(query): Query<HistoryPageQuery>,
) -> Result<Json<Value>, Response> {
    let resolved = resolve_user(&state, &headers, None).await?;
    let session_id = session_id.trim().to_string();
    if session_id.is_empty() {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            i18n::t("error.content_required"),
        ));
    }
    let _record = state
        .user_store
        .get_chat_session(&resolved.user.user_id, &session_id)
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?
        .ok_or_else(|| error_response(StatusCode::NOT_FOUND, i18n::t("error.session_not_found")))?;
    let limit = normalize_history_page_limit(query.limit);
    let before_id = normalize_before_seq(query.before_seq.as_deref());
    let transcript_page = match load_visible_transcript_page(
        state.as_ref(),
        &resolved.user.user_id,
        &session_id,
        before_id,
        limit,
    ) {
        Ok(page) => page,
        Err(err) => {
            warn!(
                "load history page failed: user_id={}, session_id={}, error={err}",
                resolved.user.user_id, session_id
            );
            return Err(error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                err.to_string(),
            ));
        }
    };
    let transcript = transcript_page
        .transcript
        .into_iter()
        .enumerate()
        .map(|(index, item)| {
            if let Value::Object(mut map) = item {
                map.insert("turn_index".to_string(), json!((index + 1) as i64));
                return Value::Object(map);
            }
            item
        })
        .collect::<Vec<_>>();
    let transcript = if query.summary {
        summarize_transcript_messages(transcript)
    } else {
        transcript
    };
    Ok(Json(json!({
        "data": {
            "id": session_id,
            "transcript": transcript,
            "has_more": transcript_page.has_more,
            "before_seq": transcript_page.before_seq
        }
    })))
}

async fn submit_message_feedback(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath((session_id, item_id)): AxumPath<(String, String)>,
    Json(payload): Json<MessageFeedbackRequest>,
) -> Result<Json<Value>, Response> {
    let resolved = resolve_user(&state, &headers, None).await?;
    let session_id = session_id.trim().to_string();
    let item_id = item_id.trim().to_string();
    if session_id.is_empty() || item_id.is_empty() {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            i18n::t("error.param_required"),
        ));
    }
    let vote = normalize_message_feedback_vote(&payload.vote).ok_or_else(|| {
        error_response(
            StatusCode::BAD_REQUEST,
            "invalid vote, expected up/down".to_string(),
        )
    })?;
    let _record = state
        .user_store
        .get_chat_session(&resolved.user.user_id, &session_id)
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?
        .ok_or_else(|| error_response(StatusCode::NOT_FOUND, i18n::t("error.session_not_found")))?;
    let target_item = state
        .storage
        .get_thread_item(&resolved.user.user_id, &session_id, &item_id, false)
        .map_err(|err| error_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?
        .ok_or_else(|| error_response(StatusCode::NOT_FOUND, i18n::t("error.content_not_found")))?;
    if target_item.get("kind").and_then(Value::as_str) != Some("assistant_message") {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            "feedback only supports assistant messages".to_string(),
        ));
    }

    match state
        .kernel
        .orchestrator
        .committer
        .set_feedback(&resolved.user.user_id, &session_id, &item_id, vote)
        .await
        .map_err(|err| error_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?
    {
        Some(feedback) => {
            // The durable feedback change is committed and the unified exit has
            // already woken local feeders; polling remains the cross-instance
            // fallback.
            Ok(Json(json!({
                "data": {
                    "session_id": session_id,
                    "item_id": item_id,
                    "feedback": feedback
                }
            })))
        }
        None => Err(error_response(
            StatusCode::CONFLICT,
            "feedback already submitted".to_string(),
        )),
    }
}

async fn delete_session(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(session_id): AxumPath<String>,
) -> Result<Json<Value>, Response> {
    let resolved = resolve_user(&state, &headers, None).await?;
    let session_id = session_id.trim().to_string();
    if session_id.is_empty() {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            i18n::t("error.content_required"),
        ));
    }
    let _record = state
        .user_store
        .get_chat_session(&resolved.user.user_id, &session_id)
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?
        .ok_or_else(|| error_response(StatusCode::NOT_FOUND, i18n::t("error.session_not_found")))?;
    state
        .workspace
        .purge_session_data(&resolved.user.user_id, &session_id);
    state
        .workspace
        .schedule_deleted_session_log_cleanup(&resolved.user.user_id, &session_id);
    let _ = state
        .storage
        .delete_cron_jobs_by_session(&resolved.user.user_id, &session_id);
    let _ = state
        .storage
        .delete_session_goal(&resolved.user.user_id, &session_id);
    let _ = state
        .memory
        .delete_record(&resolved.user.user_id, &session_id);
    let _ = state.monitor.forget_session(&session_id);
    let _ = state
        .user_store
        .delete_chat_session(&resolved.user.user_id, &session_id);
    Ok(Json(json!({ "data": { "id": session_id } })))
}

async fn update_session_title(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(session_id): AxumPath<String>,
    Json(payload): Json<SessionTitleUpdateRequest>,
) -> Result<Json<Value>, Response> {
    let resolved = resolve_user(&state, &headers, None).await?;
    let session_id = session_id.trim().to_string();
    if session_id.is_empty() {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            i18n::t("error.content_required"),
        ));
    }
    let title = payload.title.trim();
    if title.is_empty() {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            i18n::t("error.content_required"),
        ));
    }
    let mut record = state
        .user_store
        .get_chat_session(&resolved.user.user_id, &session_id)
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?
        .ok_or_else(|| error_response(StatusCode::NOT_FOUND, i18n::t("error.session_not_found")))?;
    let now = now_ts();
    record.title = title.to_string();
    record.updated_at = now;
    if !record
        .status
        .trim()
        .eq_ignore_ascii_case(CHAT_SESSION_STATUS_ARCHIVED)
    {
        record.status = CHAT_SESSION_STATUS_ACTIVE.to_string();
    }
    state
        .user_store
        .upsert_chat_session(&record)
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    let config = state.config_store.get().await;
    let agent_record =
        fetch_agent_record(&state, &resolved.user, record.agent_id.as_deref(), true).await?;
    let runtime = resolve_session_model_runtime_with_override(
        &config,
        agent_record.as_ref(),
        state
            .workspace
            .load_session_model_override(&resolved.user.user_id, &session_id)
            .as_deref(),
    );
    let goal = state
        .kernel
        .orchestrator
        .goal_handle()
        .get_view(&state.storage, &resolved.user.user_id, &session_id)
        .await
        .ok()
        .flatten();
    let mut payload = session_payload(&record);
    insert_session_goal_payload(&mut payload, goal.as_ref());
    insert_session_runtime_fields(
        &mut payload,
        runtime.as_ref(),
        state
            .workspace
            .load_session_context_tokens(&resolved.user.user_id, &session_id),
        state
            .workspace
            .load_session_compacted(&resolved.user.user_id, &session_id),
    );
    Ok(Json(json!({ "data": payload })))
}

async fn archive_session(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(session_id): AxumPath<String>,
) -> Result<Json<Value>, Response> {
    let resolved = resolve_user(&state, &headers, None).await?;
    let session_id = session_id.trim().to_string();
    if session_id.is_empty() {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            i18n::t("error.content_required"),
        ));
    }
    let mut record = state
        .user_store
        .get_chat_session(&resolved.user.user_id, &session_id)
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?
        .ok_or_else(|| error_response(StatusCode::NOT_FOUND, i18n::t("error.session_not_found")))?;
    if !state
        .kernel
        .thread_runtime
        .is_session_available_for_submit(&resolved.user.user_id, &session_id)
        .await
    {
        return Err(error_response(
            StatusCode::CONFLICT,
            i18n::t("error.user_session_busy"),
        ));
    }
    let now = now_ts();
    record.status = CHAT_SESSION_STATUS_ARCHIVED.to_string();
    record.updated_at = now;
    state
        .user_store
        .upsert_chat_session(&record)
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;

    let config = state.config_store.get().await;
    let agent_record =
        fetch_agent_record(&state, &resolved.user, record.agent_id.as_deref(), true).await?;
    let runtime = resolve_session_model_runtime_with_override(
        &config,
        agent_record.as_ref(),
        state
            .workspace
            .load_session_model_override(&resolved.user.user_id, &session_id)
            .as_deref(),
    );
    let goal = state
        .kernel
        .orchestrator
        .goal_handle()
        .get_view(&state.storage, &resolved.user.user_id, &session_id)
        .await
        .ok()
        .flatten();
    let mut payload = session_payload(&record);
    insert_session_goal_payload(&mut payload, goal.as_ref());
    insert_session_runtime_fields(
        &mut payload,
        runtime.as_ref(),
        state
            .workspace
            .load_session_context_tokens(&resolved.user.user_id, &session_id),
        state
            .workspace
            .load_session_compacted(&resolved.user.user_id, &session_id),
    );
    Ok(Json(json!({ "data": payload })))
}

async fn restore_session(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(session_id): AxumPath<String>,
) -> Result<Json<Value>, Response> {
    let resolved = resolve_user(&state, &headers, None).await?;
    let session_id = session_id.trim().to_string();
    if session_id.is_empty() {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            i18n::t("error.content_required"),
        ));
    }
    let mut record = state
        .user_store
        .get_chat_session(&resolved.user.user_id, &session_id)
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?
        .ok_or_else(|| error_response(StatusCode::NOT_FOUND, i18n::t("error.session_not_found")))?;
    let now = now_ts();
    record.status = CHAT_SESSION_STATUS_ACTIVE.to_string();
    record.updated_at = now;
    state
        .user_store
        .upsert_chat_session(&record)
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;

    let config = state.config_store.get().await;
    let agent_record =
        fetch_agent_record(&state, &resolved.user, record.agent_id.as_deref(), true).await?;
    let runtime = resolve_session_model_runtime_with_override(
        &config,
        agent_record.as_ref(),
        state
            .workspace
            .load_session_model_override(&resolved.user.user_id, &session_id)
            .as_deref(),
    );
    let goal = state
        .kernel
        .orchestrator
        .goal_handle()
        .get_view(&state.storage, &resolved.user.user_id, &session_id)
        .await
        .ok()
        .flatten();
    let mut payload = session_payload(&record);
    insert_session_runtime_fields(
        &mut payload,
        runtime.as_ref(),
        state
            .workspace
            .load_session_context_tokens(&resolved.user.user_id, &session_id),
        state
            .workspace
            .load_session_compacted(&resolved.user.user_id, &session_id),
    );
    insert_session_goal_payload(&mut payload, goal.as_ref());
    Ok(Json(json!({ "data": payload })))
}

fn normalize_message_feedback_vote(raw: &str) -> Option<&'static str> {
    let value = raw.trim().to_ascii_lowercase();
    match value.as_str() {
        "up" | "like" | "thumb_up" | "thumbs_up" => Some("up"),
        "down" | "dislike" | "thumb_down" | "thumbs_down" => Some("down"),
        _ => None,
    }
}

fn normalize_history_page_limit(raw: Option<i64>) -> i64 {
    let value = raw.unwrap_or(80);
    if value <= 0 {
        80
    } else {
        value.min(200)
    }
}

fn normalize_before_seq(raw: Option<&str>) -> Option<i64> {
    raw.and_then(|value| value.trim().parse::<i64>().ok())
        .filter(|value| *value > 0)
}

pub(super) fn is_session_stream_active(status: &str) -> bool {
    matches!(
        status,
        MonitorState::STATUS_RUNNING
            | MonitorState::STATUS_CANCELLING
            | MonitorState::STATUS_QUEUED
            | MonitorState::STATUS_WAITING
    )
}

fn is_active_queue_task_status(status: &str) -> bool {
    matches!(status, "pending" | "retry" | "running")
}

fn list_active_queue_tasks(
    user_store: &UserStore,
    session_id: &str,
) -> Vec<crate::storage::AgentTaskRecord> {
    let cleaned_session = session_id.trim();
    if cleaned_session.is_empty() {
        return Vec::new();
    }
    let thread_id = format!("thread_{cleaned_session}");
    let mut tasks = user_store
        .list_agent_tasks_by_thread(&thread_id, None, 16)
        .map(|items| {
            items
                .into_iter()
                .filter(|task| is_active_queue_task_status(task.status.as_str()))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    tasks.sort_by(|left, right| {
        // 与派发序一致（优先级 → retry_at → created_at → task_id），
        // 否则插话/拖拽排序后的展示顺序会与实际执行顺序相反。
        let priority_of = |task: &crate::storage::AgentTaskRecord| {
            task.request_payload
                .get("queue_priority")
                .and_then(Value::as_i64)
                .unwrap_or(0)
        };
        priority_of(right)
            .cmp(&priority_of(left))
            .then(
                left.retry_at
                    .partial_cmp(&right.retry_at)
                    .unwrap_or(std::cmp::Ordering::Equal),
            )
            .then_with(|| {
                left.created_at
                    .partial_cmp(&right.created_at)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| left.task_id.cmp(&right.task_id))
    });
    tasks
}

pub(super) fn has_active_queue_task(user_store: &UserStore, session_id: &str) -> bool {
    !list_active_queue_tasks(user_store, session_id).is_empty()
}

pub(super) fn is_session_stream_active_or_queued(
    user_store: &UserStore,
    monitor_status: Option<&str>,
    session_id: &str,
) -> bool {
    monitor_status
        .map(is_session_stream_active)
        .unwrap_or(false)
        || has_active_queue_task(user_store, session_id)
}

fn normalize_queue_task_attachments(value: Option<&Value>) -> Option<Value> {
    match value {
        Some(Value::Array(items)) if items.is_empty() => None,
        Some(Value::Null) | None => None,
        Some(other) => Some(other.clone()),
    }
}

fn latest_trailing_user_matches_queue_task(
    messages: &[Value],
    task: &crate::storage::AgentTaskRecord,
) -> bool {
    let Some(last_message) = messages.last() else {
        return false;
    };
    if last_message.get("role").and_then(Value::as_str) != Some("user") {
        return false;
    }
    let task_question = task
        .request_payload
        .get("question")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let message_content = last_message
        .get("content")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if task_question != Some(message_content) {
        return false;
    }
    normalize_queue_task_attachments(last_message.get("attachments"))
        == normalize_queue_task_attachments(task.request_payload.get("attachments"))
}

fn build_projected_queue_user_message(task: &crate::storage::AgentTaskRecord) -> Option<Value> {
    let content = task
        .request_payload
        .get("question")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())?;
    let client_message_id = queue_task_client_message_id(task);
    let message_id = match client_message_id.as_deref() {
        Some(value) => value.to_string(),
        None => format!("queue:{}:user", task.task_id),
    };
    let mut message = json!({
        "role": "user",
        "content": content,
        "created_at": format_ts(task.created_at),
        "message_id": message_id,
        "user_turn_id": format!("queue-turn:{}:user", task.task_id),
        "turn_index": i64::MAX - 1,
        "status": "queued",
    });
    if let Some(client_message_id) = client_message_id {
        if let Value::Object(ref mut map) = message {
            map.insert("client_message_id".to_string(), json!(client_message_id));
        }
    }
    if let Some(attachments) =
        normalize_queue_task_attachments(task.request_payload.get("attachments"))
    {
        if let Value::Object(ref mut map) = message {
            map.insert("attachments".to_string(), attachments);
        }
    }
    Some(message)
}

fn build_projected_queue_assistant_message(task: &crate::storage::AgentTaskRecord) -> Value {
    let workflow_events = build_projected_queue_workflow_events(task);
    let mut message = json!({
        "role": "assistant",
        "content": "",
        "created_at": format_ts(task.created_at),
        "message_id": format!("queue:{}:assistant", task.task_id),
        "user_turn_id": format!("queue-turn:{}:user", task.task_id),
        "model_turn_id": format!("queue-turn:{}:model", task.task_id),
        "turn_index": i64::MAX,
        "status": "queued",
        "state": "queued",
        "runtime_status": "queued",
        "workflowStreaming": true,
        "stream_incomplete": true,
    });
    if !workflow_events.is_empty() {
        if let Value::Object(ref mut map) = message {
            map.insert("workflow_events".to_string(), Value::Array(workflow_events));
        }
    }
    message
}

fn build_projected_queue_workflow_events(task: &crate::storage::AgentTaskRecord) -> Vec<Value> {
    let mut events = vec![build_projected_queue_workflow_event(
        task,
        "queue_enter",
        task.created_at,
    )];
    if task.status == "running" {
        let queue_start_ts = task
            .started_at
            .unwrap_or(task.updated_at.max(task.created_at));
        events.push(build_projected_queue_workflow_event(
            task,
            "queue_start",
            queue_start_ts,
        ));
    }
    events
}

fn build_projected_queue_workflow_event(
    task: &crate::storage::AgentTaskRecord,
    event_type: &str,
    timestamp: f64,
) -> Value {
    let queue_ahead = task
        .request_payload
        .get("queue_ahead")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let queue_total = task
        .request_payload
        .get("queue_total")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let active_ahead = task
        .request_payload
        .get("active_ahead")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let wait_ahead = task
        .request_payload
        .get("wait_ahead")
        .and_then(Value::as_u64)
        .unwrap_or(queue_ahead.saturating_add(active_ahead));
    let mut data = json!({
        "queue_id": task.task_id,
        "thread_id": task.thread_id,
        "session_id": task.session_id,
        "agent_id": task.agent_id,
        "user_id": task.user_id,
        "retry_count": task.retry_count,
        "queue_ahead": queue_ahead,
        "queue_total": queue_total,
        "active_ahead": active_ahead,
        "wait_ahead": wait_ahead,
    });
    if let Value::Object(ref mut map) = data {
        map.insert("status".to_string(), json!(task.status));
        if let Some(client_message_id) = queue_task_client_message_id(task) {
            map.insert("client_message_id".to_string(), json!(client_message_id));
        }
    }
    json!({
        "event": event_type,
        "timestamp": format_ts(timestamp),
        "data": data,
    })
}

fn queue_task_client_message_id(task: &crate::storage::AgentTaskRecord) -> Option<String> {
    task.request_payload
        .get("client_message_id")
        .or_else(|| task.request_payload.get("clientMessageId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToString::to_string)
}

fn project_queued_session_messages(
    messages: &mut Vec<Value>,
    active_queue_tasks: &[crate::storage::AgentTaskRecord],
    pure_queue_phase: bool,
) {
    if !pure_queue_phase || active_queue_tasks.is_empty() {
        return;
    }
    for task in active_queue_tasks {
        // A parked execution already owns its transcript; never append its original request again.
        if task.status == "running" {
            continue;
        }
        if latest_trailing_user_matches_queue_task(messages, task) {
            messages.push(build_projected_queue_assistant_message(task));
            continue;
        }
        let Some(user_message) = build_projected_queue_user_message(task) else {
            continue;
        };
        messages.push(user_message);
        messages.push(build_projected_queue_assistant_message(task));
    }
}

fn apply_session_running_state(
    messages: &mut Vec<Value>,
    session_running: bool,
    turn_hint: RunningTurnHint,
) {
    if !session_running {
        return;
    }
    if let Some(user_turn_id) = resolve_running_user_turn_id(messages, turn_hint) {
        let model_turn_id = resolve_running_model_turn_id(user_turn_id.as_str(), turn_hint);
        if mark_existing_running_message(messages, user_turn_id.as_str(), model_turn_id.as_str()) {
            return;
        }
        let mut placeholder = json!({
            "role": "assistant",
            "content": "",
            "created_at": format_ts(now_ts()),
            "message_id": format!("runtime:{user_turn_id}:assistant"),
            "user_turn_id": user_turn_id,
            "model_turn_id": model_turn_id,
            "turn_index": i64::MAX,
            "status": "streaming",
            "stream_incomplete": true,
        });
        if let Value::Object(ref mut map) = placeholder {
            if let Some(user_round) = turn_hint.user_round {
                map.insert("user_turn_index".to_string(), json!(user_round));
                map.insert("user_round".to_string(), json!(user_round));
            }
            if let Some(model_round) = turn_hint.model_round {
                map.insert("model_turn_index".to_string(), json!(model_round));
                map.insert("model_round".to_string(), json!(model_round));
            }
        }
        let insert_at = running_placeholder_insert_index(messages, user_turn_id.as_str());
        messages.insert(insert_at, placeholder);
        return;
    }

    let last_role = messages
        .last()
        .and_then(|item| item.get("role").and_then(Value::as_str))
        .unwrap_or("");
    if last_role == "user" || messages.is_empty() {
        let user_turn_id = messages
            .last()
            .and_then(|item| item.get("user_turn_id"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| "runtime-turn:orphan".to_string());
        messages.push(json!({
            "role": "assistant",
            "content": "",
            "created_at": format_ts(now_ts()),
            "message_id": format!("runtime:{user_turn_id}:assistant"),
            "user_turn_id": user_turn_id,
            "model_turn_id": format!("runtime:{user_turn_id}:model"),
            "turn_index": i64::MAX,
            "status": "streaming",
            "stream_incomplete": true,
        }));
    } else if let Some(Value::Object(map)) = messages.iter_mut().rev().find(|item| {
        item.get("role")
            .and_then(Value::as_str)
            .map(|value| value == "assistant")
            .unwrap_or(false)
    }) {
        map.insert("stream_incomplete".to_string(), json!(true));
    }
}

fn mark_existing_running_message(
    messages: &mut [Value],
    user_turn_id: &str,
    model_turn_id: &str,
) -> bool {
    let Some(Value::Object(map)) = messages.iter_mut().rev().find(|item| {
        item.get("role")
            .and_then(Value::as_str)
            .map(|value| value == "assistant")
            .unwrap_or(false)
            && item
                .get("user_turn_id")
                .and_then(Value::as_str)
                .map(|value| value == user_turn_id)
                .unwrap_or(false)
            && item
                .get("model_turn_id")
                .and_then(Value::as_str)
                .map(|value| value == model_turn_id)
                .unwrap_or(model_turn_id.is_empty())
    }) else {
        return false;
    };
    map.insert("stream_incomplete".to_string(), json!(true));
    map.insert("status".to_string(), json!("streaming"));
    true
}

fn running_placeholder_insert_index(messages: &[Value], user_turn_id: &str) -> usize {
    let mut insert_at = None;
    for (index, item) in messages.iter().enumerate() {
        let item_user_turn_id = item.get("user_turn_id").and_then(Value::as_str);
        if item_user_turn_id == Some(user_turn_id) {
            insert_at = Some(index + 1);
            continue;
        }
        if insert_at.is_some() && item_user_turn_id.is_some() {
            break;
        }
    }
    insert_at.unwrap_or(messages.len())
}

fn resolve_running_model_turn_id(user_turn_id: &str, turn_hint: RunningTurnHint) -> String {
    let Some(model_round) = turn_hint.model_round else {
        return format!("runtime:{user_turn_id}:model");
    };
    let Some(user_round) = turn_hint.user_round else {
        return format!("runtime:{user_turn_id}:model:{model_round}");
    };
    let Some(session_id) = user_turn_id
        .strip_prefix("user-turn:")
        .and_then(|rest| rest.strip_suffix(format!(":round:{user_round}").as_str()))
        .map(str::to_string)
    else {
        return format!("runtime:{user_turn_id}:model:{model_round}");
    };
    format!("model-turn:{session_id}:user:{user_round}:model:{model_round}")
}

fn resolve_running_user_turn_id(messages: &[Value], turn_hint: RunningTurnHint) -> Option<String> {
    let user_round = turn_hint.user_round?;
    messages
        .iter()
        .find(|item| {
            item.get("role")
                .and_then(Value::as_str)
                .map(|role| role == "user")
                .unwrap_or(false)
                && item
                    .get("user_turn_index")
                    .and_then(Value::as_i64)
                    .map(|index| index == user_round)
                    .unwrap_or(false)
        })
        .and_then(|item| item.get("user_turn_id").and_then(Value::as_str))
        .map(str::to_string)
}

fn running_turn_hint(record: Option<&Value>) -> RunningTurnHint {
    let mut hint = RunningTurnHint::default();
    let Some(record) = record else {
        return hint;
    };
    if let Some(events) = record.get("events").and_then(Value::as_array) {
        for event in events.iter().rev() {
            let data = event.get("data").unwrap_or(event);
            let Some(user_round) = positive_i64(data.get("user_round")) else {
                continue;
            };
            hint.user_round = Some(user_round);
            hint.model_round = positive_i64(data.get("model_round"));
            break;
        }
        for event in events.iter().rev() {
            let data = event.get("data").unwrap_or(event);
            if hint.user_round.is_some() && positive_i64(data.get("user_round")) != hint.user_round
            {
                continue;
            }
            if hint.model_round.is_none() {
                hint.model_round = positive_i64(data.get("model_round"));
            }
            if hint.model_round.is_some() {
                break;
            }
        }
    }
    if hint.user_round.is_none() {
        hint.user_round =
            positive_i64(record.get("user_rounds")).or_else(|| positive_i64(record.get("rounds")));
    }
    if hint.model_round.is_none() {
        hint.model_round = hint.user_round.and_then(|round| {
            record
                .get("model_round_high_water")?
                .get(round.to_string())
                .and_then(Value::as_i64)
        });
    }
    hint
}

fn positive_i64(value: Option<&Value>) -> Option<i64> {
    let parsed = value.and_then(|value| {
        value.as_i64().or_else(|| {
            value
                .as_str()
                .and_then(|text| text.trim().parse::<i64>().ok())
        })
    })?;
    (parsed > 0).then_some(parsed)
}

fn session_payload(record: &crate::storage::ChatSessionRecord) -> Value {
    json!({
        "id": record.session_id,
        "title": record.title,
        "status": record.status,
        "created_at": format_ts(record.created_at),
        "updated_at": format_ts(record.updated_at),
        "last_message_at": format_ts(record.last_message_at),
        "agent_id": record.agent_id,
        // Owning workspace; the list projection adds its display name.
        "workspace_id": record.workspace_id,
        "tool_overrides": record.tool_overrides,
        "parent_session_id": record.parent_session_id,
        "parent_message_id": record.parent_message_id,
        "spawn_label": record.spawn_label,
        "spawned_by": record.spawned_by,
    })
}

/// Label one session payload with the workspace that owns it. A thread whose
/// workspace record is gone (deleted workspace) or that never carried one
/// (cloud-created thread) stays unlabeled, so each client falls back to its own
/// default label instead of showing a dangling id.
fn insert_session_workspace_fields(
    map: &mut serde_json::Map<String, Value>,
    workspace_id: Option<&str>,
    workspaces: &HashMap<String, crate::storage::WorkspaceRecord>,
) {
    let workspace = workspace_id
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .and_then(|id| workspaces.get(id));
    let Some(workspace) = workspace else {
        return;
    };
    map.insert("workspace_name".to_string(), json!(workspace.name));
    map.insert("workspace_color".to_string(), json!(workspace.color));
}

/// Capacity-queue rank for a work-thread row. The monitor record already owns
/// the authoritative position and clears it on every exit edge; this projection
/// re-checks the live status because a stored record can outlive the wait.
///
/// Only the user-facing rank leaves the server. `queue_total` is a global
/// queue-load counter, so it is deliberately not copied into a user's thread
/// page. Both fields are written even when the thread is not queued (as nulls):
/// the catalog merge only overwrites keys present on the incoming row, so an
/// omitted key would leave the previous rank visible after dequeue or while the
/// thread waits for the user.
fn insert_session_queue_fields(
    map: &mut serde_json::Map<String, Value>,
    monitor: Option<&Value>,
    runtime_status: &str,
) {
    let queued = runtime_status.eq_ignore_ascii_case("queued")
        && monitor
            .and_then(|record| record.get("status"))
            .and_then(Value::as_str)
            .is_some_and(|status| status.eq_ignore_ascii_case("queued"));
    let position_value = |key: &str| -> Value {
        if !queued {
            return Value::Null;
        }
        monitor
            .and_then(|record| record.get(key))
            .and_then(Value::as_i64)
            .map(|value| json!(value.max(0)))
            .unwrap_or(Value::Null)
    };
    map.insert("queue_ahead".to_string(), position_value("queue_ahead"));
    map.insert("wait_ahead".to_string(), position_value("wait_ahead"));
}

fn insert_session_goal_payload(
    payload: &mut Value,
    goal: Option<&crate::services::goal::GoalView>,
) {
    let Value::Object(map) = payload else {
        return;
    };
    map.insert(
        "goal".to_string(),
        goal.map(crate::services::goal::goal_payload)
            .unwrap_or(Value::Null),
    );
}

fn insert_session_runtime_fields(
    payload: &mut Value,
    runtime: Option<&SessionModelRuntime>,
    context_tokens: i64,
    compacted: bool,
) {
    let Value::Object(map) = payload else {
        return;
    };
    if let Some(model_name) = runtime
        .and_then(|runtime| runtime.display_name.as_deref())
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        map.insert("model_name".to_string(), json!(model_name));
    }
    if let Some(model_key) = runtime
        .and_then(|runtime| runtime.config_key.as_deref())
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        map.insert("model_key".to_string(), json!(model_key));
    }
    if let Some(max_context) = runtime
        .and_then(|runtime| runtime.max_context)
        .filter(|value| *value > 0)
    {
        map.insert("context_max_tokens".to_string(), json!(max_context));
        map.insert("context_total_tokens".to_string(), json!(max_context));
        map.insert("max_context".to_string(), json!(max_context));
    }
    let context_tokens = context_tokens.max(0);
    map.insert("context_tokens".to_string(), json!(context_tokens));
    map.insert(
        "context_occupancy_tokens".to_string(),
        json!(context_tokens),
    );
    // Durable, thread-level fact: the visible history is a compaction summary.
    // The composer paints its context gauge red from then on (same signal the
    // desktop shell reads from the workspace), independent of which message
    // slice the client happens to have loaded.
    map.insert("context_compacted".to_string(), json!(compacted));
    map.insert("contextCompacted".to_string(), json!(compacted));
}

fn resolve_session_model_runtime(
    config: &crate::config::Config,
    agent_record: Option<&crate::storage::UserAgentRecord>,
) -> Option<SessionModelRuntime> {
    resolve_session_model_runtime_with_override(config, agent_record, None)
}

/// Same as `resolve_session_model_runtime`, but a thread model override wins
/// over the agent configuration when it still points at a configured LLM.
pub(super) fn session_model_view(
    config: &crate::config::Config,
    agent: Option<&crate::storage::UserAgentRecord>,
    model_override: Option<&str>,
) -> Value {
    let runtime = resolve_session_model_runtime_with_override(config, agent, model_override);
    json!({"model_name":runtime.as_ref().and_then(|r|r.display_name.as_ref()).map(|v|wunder_core::thread_view::preview(v,128)),
        "model_key":runtime.as_ref().and_then(|r|r.config_key.as_ref()).map(|v|wunder_core::thread_view::preview(v,128)),
        "context_max_tokens":runtime.as_ref().and_then(|r|r.max_context),"context_total_tokens":runtime.as_ref().and_then(|r|r.max_context)})
}

fn resolve_session_model_runtime_with_override(
    config: &crate::config::Config,
    agent_record: Option<&crate::storage::UserAgentRecord>,
    session_override: Option<&str>,
) -> Option<SessionModelRuntime> {
    let config_key = resolve_thread_model_name(config, agent_record, session_override)?;
    let model_config = config.llm.models.get(&config_key)?;
    if !is_llm_model(model_config) {
        return None;
    }
    let display_name = model_config
        .model
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(config_key.as_str())
        .to_string();
    Some(SessionModelRuntime {
        config_key: Some(config_key),
        display_name: Some(display_name),
        max_context: model_config.max_context.filter(|value| *value > 0),
    })
}

async fn resolve_cached_session_model_runtime(
    config: &crate::config::Config,
    cache: &mut HashMap<String, Option<crate::storage::UserAgentRecord>>,
    state: &Arc<AppState>,
    user: &crate::storage::UserAccountRecord,
    agent_id: Option<&str>,
) -> Result<Option<SessionModelRuntime>, Response> {
    let agent_key = agent_id
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("__default__")
        .to_string();
    if !cache.contains_key(&agent_key) {
        let record = fetch_agent_record(state, user, agent_id, true).await?;
        cache.insert(agent_key.clone(), record);
    }
    Ok(resolve_session_model_runtime(
        config,
        cache.get(&agent_key).and_then(|record| record.as_ref()),
    ))
}

fn resolve_pagination(query: &SessionListQuery) -> (i64, i64) {
    if let (Some(page), Some(size)) = (query.page, query.page_size) {
        let safe_page = page.max(1);
        let safe_size = size.clamp(1, 200);
        return ((safe_page - 1) * safe_size, safe_size);
    }
    let offset = query.offset.unwrap_or(0).max(0);
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    (offset, limit)
}

#[cfg(test)]
mod tests {
    use super::{
        apply_session_running_state, build_forked_session_record,
        build_projected_queue_assistant_message, build_projected_queue_user_message,
        has_active_queue_task, insert_session_queue_fields, insert_session_runtime_fields,
        insert_session_workspace_fields, is_session_stream_active_or_queued,
        item_page_cursor_after_merge, merge_persisted_transcript_metrics,
        merge_visible_transcript_page, normalize_before_seq, project_queued_session_messages,
        raw_item_page_from_loaded_history, summarize_transcript_messages, RunningTurnHint,
    };
    use crate::storage::{AgentTaskRecord, SqliteStorage, StorageBackend};
    use crate::user_store::UserStore;
    use serde_json::json;
    use serde_json::Value;
    use std::sync::Arc;

    #[test]
    fn session_list_payload_labels_owning_workspace() {
        use crate::storage::WorkspaceRecord;
        use std::collections::HashMap;

        let workspace = WorkspaceRecord {
            workspace_id: "ws_projects".into(),
            user_id: "user".into(),
            name: "项目".into(),
            root_path: "/tmp/projects".into(),
            icon: "folder".into(),
            color: "#4f8ef7".into(),
            sort_index: 0,
            created_at: 1.0,
            updated_at: 1.0,
        };
        let workspaces = HashMap::from([(workspace.workspace_id.clone(), workspace)]);

        let mut payload = serde_json::Map::new();
        payload.insert("id".into(), json!("sess_1"));
        insert_session_workspace_fields(&mut payload, Some("ws_projects"), &workspaces);
        assert_eq!(payload.get("workspace_name"), Some(&json!("项目")));
        assert_eq!(payload.get("workspace_color"), Some(&json!("#4f8ef7")));

        // A deleted workspace and a cloud thread without one stay unlabeled so
        // every client falls back to its own default instead of a dangling id.
        let mut unlabeled = serde_json::Map::new();
        insert_session_workspace_fields(&mut unlabeled, Some("ws_gone"), &workspaces);
        insert_session_workspace_fields(&mut unlabeled, None, &workspaces);
        insert_session_workspace_fields(&mut unlabeled, Some("  "), &workspaces);
        assert!(unlabeled.get("workspace_name").is_none());
    }

    /// The sidebar shows one queue rank per thread. The row may only carry the
    /// live position while that thread is queued: dequeue, user inquiry and a
    /// stale stored monitor record must all project explicit nulls so the
    /// catalog merge cannot keep the last rank on screen.
    #[test]
    fn session_queue_position_is_bound_to_the_queued_thread() {
        let queued_monitor = json!({
            "status": "queued",
            "queue_ahead": 1,
            "wait_ahead": 3,
            "queue_total": 6
        });

        let mut queued = serde_json::Map::new();
        insert_session_queue_fields(&mut queued, Some(&queued_monitor), "queued");
        assert_eq!(queued.get("queue_ahead"), Some(&json!(1)));
        assert_eq!(queued.get("wait_ahead"), Some(&json!(3)));
        // Queue depth is global queue load, not this user's rank; the user
        // thread page must not leak it even though the monitor row has it.
        assert!(queued.get("queue_total").is_none());

        for status in [
            "waiting_user_input",
            "waiting_approval",
            "running",
            "idle",
            "completed",
        ] {
            let mut settled = serde_json::Map::new();
            insert_session_queue_fields(&mut settled, Some(&queued_monitor), status);
            assert_eq!(settled.get("queue_ahead"), Some(&Value::Null), "{status}");
            assert_eq!(settled.get("wait_ahead"), Some(&Value::Null), "{status}");
        }

        // The monitor already left the queue even if a stale turn still says
        // queued: the live monitor status owns the position.
        let exited_monitor = json!({
            "status": "running",
            "queue_ahead": 1,
            "wait_ahead": 3,
            "queue_total": 6
        });
        let mut stale = serde_json::Map::new();
        insert_session_queue_fields(&mut stale, Some(&exited_monitor), "queued");
        assert_eq!(stale.get("wait_ahead"), Some(&Value::Null));

        // A queued monitor row without a published edge carries no rank yet;
        // the row keeps its pending icon but never invents a position.
        let positionless = json!({"status": "queued"});
        let mut empty = serde_json::Map::new();
        insert_session_queue_fields(&mut empty, Some(&positionless), "queued");
        assert_eq!(empty.get("queue_ahead"), Some(&Value::Null));
        assert_eq!(empty.get("wait_ahead"), Some(&Value::Null));
    }

    /// The composer's context gauge needs the durable "this history is a
    /// summary" fact on the session payload itself: the client cannot infer it
    /// from the message slice it happens to have loaded.
    #[test]
    fn session_payload_carries_the_durable_compacted_flag() {
        let mut compacted = json!({ "id": "sess_c" });
        insert_session_runtime_fields(&mut compacted, None, 4096, true);
        assert_eq!(compacted.get("context_compacted"), Some(&json!(true)));
        assert_eq!(compacted.get("contextCompacted"), Some(&json!(true)));

        let mut fresh = json!({ "id": "sess_f" });
        insert_session_runtime_fields(&mut fresh, None, 4096, false);
        assert_eq!(fresh.get("context_compacted"), Some(&json!(false)));
        assert_eq!(fresh.get("context_occupancy_tokens"), Some(&json!(4096)));
    }

    fn build_user_store() -> UserStore {
        let db_path = std::env::temp_dir().join(format!(
            "wunder_chat_queue_active_{}.db",
            uuid::Uuid::new_v4().simple()
        ));
        let storage: Arc<dyn StorageBackend> =
            Arc::new(SqliteStorage::new(db_path.to_string_lossy().to_string()));
        UserStore::new(storage)
    }

    #[test]
    fn forked_session_is_an_independent_work_thread_with_inherited_settings() {
        let source = crate::storage::ChatSessionRecord {
            session_id: "source".into(),
            user_id: "fixture-user".into(),
            title: "fixture title".into(),
            status: "archived".into(),
            created_at: 1.0,
            updated_at: 2.0,
            last_message_at: 3.0,
            agent_id: Some("fixture-agent".into()),
            workspace_id: Some("fixture-workspace".into()),
            tool_overrides: vec!["fixture_tool".into()],
            parent_session_id: Some("fixture-parent".into()),
            parent_message_id: Some("fixture-message".into()),
            spawn_label: Some("fixture-label".into()),
            spawned_by: Some("fixture-spawn".into()),
        };
        let fork = build_forked_session_record(
            &source,
            "target".into(),
            "分叉 · fixture title".into(),
            10.0,
        );
        assert_eq!(fork.user_id, source.user_id);
        assert_eq!(fork.title, "分叉 · fixture title");
        assert_eq!(fork.agent_id, source.agent_id);
        assert_eq!(fork.workspace_id, source.workspace_id);
        assert_eq!(fork.tool_overrides, source.tool_overrides);
        assert_eq!(fork.status, "active");
        assert_eq!(fork.created_at, 10.0);
        assert_eq!(fork.parent_session_id, None);
        assert_eq!(fork.parent_message_id, None);
        assert_eq!(fork.spawned_by, None);
    }

    #[test]
    fn normalize_before_seq_ignores_invalid_cursor_values() {
        assert_eq!(normalize_before_seq(Some("42")), Some(42));
        assert_eq!(normalize_before_seq(Some(" 42 ")), Some(42));
        assert_eq!(normalize_before_seq(Some("NaN")), None);
        assert_eq!(normalize_before_seq(Some("0")), None);
        assert_eq!(normalize_before_seq(Some("-1")), None);
        assert_eq!(normalize_before_seq(None), None);
    }

    #[test]
    fn transcript_summary_preserves_identity_and_marks_large_fields() {
        let content = "x".repeat(6_100);
        let reasoning = "r".repeat(1_600);
        let summary = summarize_transcript_messages(vec![json!({
            "message_id": "item:turn-42:text-1",
            "created_seq": 42,
            "user_turn_id": "user-turn:sample:round:1",
            "content": content,
            "reasoning": reasoning,
            "workflowItems": [{"event": "tool_call"}],
            "subagents": [{"status": "completed"}]
        })]);
        let message = summary.first().expect("summary message");

        assert_eq!(message["message_id"], json!("item:turn-42:text-1"));
        assert_eq!(message["created_seq"], json!(42));
        assert_eq!(
            message["content"]
                .as_str()
                .unwrap_or_default()
                .chars()
                .count(),
            6_000
        );
        assert_eq!(message["content_truncated"], json!(true));
        assert_eq!(message["content_length"], json!(6_100));
        assert_eq!(message["reasoning_truncated"], json!(true));
        assert_eq!(message["workflowItems_truncated"], json!(true));
        assert_eq!(message["subagents_truncated"], json!(true));
        assert!(message.get("workflowItems").is_none());
        assert!(message.get("subagents").is_none());
    }

    #[test]
    fn log_overview_falls_back_to_persisted_assistant_decode_speed() {
        let overview = Some(json!({
            "session_id": "session-speed",
            "decode_speed_tps": null,
            "ttft_ms": null
        }));
        let transcript = vec![json!({
            "role": "assistant",
            "stats": {
                "visible_decode_speed_tps": 44.1259,
                "visible_decode_duration_s": 3.82
            }
        })];
        let merged = merge_persisted_transcript_metrics(
            overview,
            &transcript,
            "session-speed",
            Some("Default agent"),
        )
        .expect("overview");

        assert_eq!(merged["decode_speed_tps"], json!(44.1259));
        assert_eq!(merged["decode_duration_s"], json!(3.82));
        assert_eq!(merged["agent_name"], json!("Default agent"));
    }

    #[test]
    fn visible_transcript_page_merge_backfills_without_dropping_recent_window() {
        let mut transcript = vec![
            json!({"role": "user", "content": "newer-user", "created_seq": 40}),
            json!({"role": "assistant", "content": "newer-assistant", "created_seq": 41}),
        ];
        let trimmed = merge_visible_transcript_page(
            &mut transcript,
            vec![
                json!({"role": "user", "content": "older-user", "created_seq": 20}),
                json!({"role": "assistant", "content": "older-assistant", "created_seq": 21}),
            ],
            3,
        );

        assert!(trimmed);
        let contents = transcript
            .iter()
            .map(|item| item["content"].as_str().unwrap_or_default().to_string())
            .collect::<Vec<_>>();
        assert_eq!(
            contents,
            vec!["older-assistant", "newer-user", "newer-assistant"]
        );
    }

    #[test]
    fn raw_history_page_uses_oldest_raw_id_as_cursor_after_sentinel_trim() {
        let page = raw_item_page_from_loaded_history(
            vec![
                json!({"role": "system", "content": "hidden", "created_seq": 7}),
                json!({"role": "tool", "content": "hidden", "created_seq": 8}),
                json!({"role": "assistant", "content": "visible", "created_seq": 9}),
            ],
            2,
        );

        assert!(page.has_more);
        assert_eq!(page.before_id, Some(8));
        assert_eq!(page.history.len(), 2);
    }

    #[test]
    fn history_cursor_advances_past_scanned_raw_rows_when_visible_window_not_trimmed() {
        let transcript = vec![json!({"role": "assistant", "content": "visible", "created_seq": 9})];

        assert_eq!(
            item_page_cursor_after_merge(false, &transcript, Some(7)),
            Some(7)
        );
        assert_eq!(
            item_page_cursor_after_merge(true, &transcript, Some(7)),
            Some(9)
        );
    }

    #[test]
    fn queue_task_counts_as_active_stream_state() {
        let store = build_user_store();
        store
            .insert_agent_task(&AgentTaskRecord {
                task_id: "task_1".to_string(),
                thread_id: "thread_sess_active".to_string(),
                user_id: "user_a".to_string(),
                agent_id: "agent_a".to_string(),
                session_id: "sess_active".to_string(),
                status: "pending".to_string(),
                request_payload: json!({}),
                request_id: None,
                retry_count: 0,
                retry_at: 1.0,
                created_at: 1.0,
                updated_at: 1.0,
                started_at: None,
                finished_at: None,
                last_error: None,
            })
            .expect("insert agent task");

        assert!(has_active_queue_task(&store, "sess_active"));
        assert!(is_session_stream_active_or_queued(
            &store,
            None,
            "sess_active"
        ));
    }

    #[test]
    fn finished_queue_task_does_not_keep_stream_active() {
        let store = build_user_store();
        store
            .insert_agent_task(&AgentTaskRecord {
                task_id: "task_2".to_string(),
                thread_id: "thread_sess_done".to_string(),
                user_id: "user_b".to_string(),
                agent_id: "agent_b".to_string(),
                session_id: "sess_done".to_string(),
                status: "success".to_string(),
                request_payload: json!({}),
                request_id: None,
                retry_count: 0,
                retry_at: 1.0,
                created_at: 1.0,
                updated_at: 1.0,
                started_at: Some(1.0),
                finished_at: Some(2.0),
                last_error: None,
            })
            .expect("insert completed agent task");

        assert!(!has_active_queue_task(&store, "sess_done"));
        assert!(!is_session_stream_active_or_queued(
            &store,
            None,
            "sess_done"
        ));
    }

    fn build_queue_task(
        task_id: &str,
        session_id: &str,
        status: &str,
        question: &str,
        created_at: f64,
    ) -> AgentTaskRecord {
        AgentTaskRecord {
            task_id: task_id.to_string(),
            thread_id: format!("thread_{session_id}"),
            user_id: "user_queue".to_string(),
            agent_id: "agent_queue".to_string(),
            session_id: session_id.to_string(),
            status: status.to_string(),
            request_payload: json!({
                "question": question,
                "queue_ahead": 2,
                "queue_total": 3,
                "active_ahead": 1,
                "wait_ahead": 3,
                "attachments": [
                    {
                        "name": "note.txt",
                        "content": "hello"
                    }
                ]
            }),
            request_id: None,
            retry_count: 0,
            retry_at: created_at,
            created_at,
            updated_at: created_at,
            started_at: None,
            finished_at: None,
            last_error: None,
        }
    }

    #[test]
    fn pure_queue_projection_appends_pending_turn_without_touching_previous_assistant() {
        let task = build_queue_task(
            "task_proj_1",
            "sess_proj_1",
            "pending",
            "new queued turn",
            3.0,
        );
        let mut messages = vec![
            json!({
                "role": "user",
                "content": "old question",
                "created_at": "2026-03-26T10:00:00+08:00"
            }),
            json!({
                "role": "assistant",
                "content": "old answer",
                "created_at": "2026-03-26T10:00:01+08:00"
            }),
        ];

        project_queued_session_messages(&mut messages, &[task], true);

        assert_eq!(messages.len(), 4);
        assert_eq!(messages[1]["role"], json!("assistant"));
        assert_ne!(messages[1]["stream_incomplete"], json!(true));
        assert_eq!(messages[2]["role"], json!("user"));
        assert_eq!(messages[2]["content"], json!("new queued turn"));
        assert_eq!(
            messages[2]["attachments"],
            json!([
                {
                    "name": "note.txt",
                    "content": "hello"
                }
            ])
        );
        assert_eq!(messages[3]["role"], json!("assistant"));
        assert_eq!(messages[3]["status"], json!("queued"));
        assert_eq!(messages[3]["runtime_status"], json!("queued"));
        assert_eq!(messages[3]["stream_incomplete"], json!(true));
    }

    #[test]
    fn pure_queue_projection_reuses_trailing_user_message() {
        let task = build_queue_task(
            "task_proj_2",
            "sess_proj_2",
            "retry",
            "already persisted",
            5.0,
        );
        let mut messages = vec![json!({
            "role": "user",
            "content": "already persisted",
            "created_at": "2026-03-26T10:00:05+08:00",
            "attachments": [
                {
                    "name": "note.txt",
                    "content": "hello"
                }
            ]
        })];

        project_queued_session_messages(&mut messages, &[task], true);

        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0]["role"], json!("user"));
        assert_eq!(messages[1]["role"], json!("assistant"));
        assert_eq!(messages[1]["status"], json!("queued"));
        assert_eq!(messages[1]["runtime_status"], json!("queued"));
        assert_eq!(messages[1]["stream_incomplete"], json!(true));
    }

    #[test]
    fn running_state_uses_monitor_user_round_hint() {
        let mut messages = vec![
            json!({
                "role": "user",
                "content": "first",
                "user_turn_id": "user-turn:sess_run:round:1",
                "user_turn_index": 1,
            }),
            json!({
                "role": "user",
                "content": "second",
                "user_turn_id": "user-turn:sess_run:round:2",
                "user_turn_index": 2,
            }),
        ];

        apply_session_running_state(
            &mut messages,
            true,
            RunningTurnHint {
                user_round: Some(1),
                model_round: Some(2),
            },
        );

        assert_eq!(messages.len(), 3);
        assert_eq!(messages[1]["role"], json!("assistant"));
        assert_eq!(
            messages[1]["user_turn_id"],
            json!("user-turn:sess_run:round:1")
        );
        assert_eq!(
            messages[1]["model_turn_id"],
            json!("model-turn:sess_run:user:1:model:2")
        );
        assert_eq!(messages[2]["content"], json!("second"));
    }

    #[test]
    fn running_state_inserts_placeholder_after_hinted_user_round() {
        let mut messages = vec![
            json!({
                "role": "user",
                "content": "first",
                "user_turn_id": "user-turn:sess_run:round:1",
                "user_turn_index": 1,
            }),
            json!({
                "role": "user",
                "content": "second",
                "user_turn_id": "user-turn:sess_run:round:2",
                "user_turn_index": 2,
            }),
        ];

        apply_session_running_state(
            &mut messages,
            true,
            RunningTurnHint {
                user_round: Some(1),
                model_round: Some(1),
            },
        );

        assert_eq!(messages.len(), 3);
        assert_eq!(messages[0]["content"], json!("first"));
        assert_eq!(messages[1]["role"], json!("assistant"));
        assert_eq!(
            messages[1]["user_turn_id"],
            json!("user-turn:sess_run:round:1")
        );
        assert_eq!(messages[2]["content"], json!("second"));
    }

    #[test]
    fn projected_queue_user_message_keeps_attachment_payload() {
        let task = build_queue_task(
            "task_proj_3",
            "sess_proj_3",
            "pending",
            "queued with file",
            7.0,
        );
        let message = build_projected_queue_user_message(&task).expect("projected user message");

        assert_eq!(message["role"], json!("user"));
        assert_eq!(message["content"], json!("queued with file"));
        assert_eq!(
            message["attachments"],
            json!([
                {
                    "name": "note.txt",
                    "content": "hello"
                }
            ])
        );
    }

    #[test]
    fn projected_queue_messages_keep_client_message_id() {
        let mut task = build_queue_task(
            "task_proj_client",
            "sess_proj_client",
            "pending",
            "queued",
            8.0,
        );
        if let Value::Object(ref mut map) = task.request_payload {
            map.insert("client_message_id".to_string(), json!("client_msg_generic"));
        }

        let user_message =
            build_projected_queue_user_message(&task).expect("projected user message");
        let assistant_message = build_projected_queue_assistant_message(&task);
        let events = assistant_message
            .get("workflow_events")
            .and_then(Value::as_array)
            .expect("workflow events");

        assert_eq!(user_message["message_id"], json!("client_msg_generic"));
        assert_eq!(
            user_message["client_message_id"],
            json!("client_msg_generic")
        );
        assert_eq!(
            events[0]["data"]["client_message_id"],
            json!("client_msg_generic")
        );
    }

    #[test]
    fn projected_queue_assistant_message_contains_queue_workflow() {
        let task = build_queue_task("task_proj_4", "sess_proj_4", "pending", "queued now", 9.0);
        let message = build_projected_queue_assistant_message(&task);
        let events = message
            .get("workflow_events")
            .and_then(Value::as_array)
            .expect("workflow events");

        assert_eq!(message["role"], json!("assistant"));
        assert_eq!(message["status"], json!("queued"));
        assert_eq!(message["runtime_status"], json!("queued"));
        assert_eq!(message["stream_incomplete"], json!(true));
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["event"], json!("queue_enter"));
        assert_eq!(events[0]["data"]["queue_id"], json!("task_proj_4"));
        assert_eq!(events[0]["data"]["queue_ahead"], json!(2));
        assert_eq!(events[0]["data"]["queue_total"], json!(3));
        assert_eq!(events[0]["data"]["active_ahead"], json!(1));
        assert_eq!(events[0]["data"]["wait_ahead"], json!(3));
    }

    #[test]
    fn projected_queue_workflow_derives_wait_ahead_for_legacy_task_payload() {
        let mut task = build_queue_task(
            "task_proj_legacy",
            "sess_proj_legacy",
            "pending",
            "queued now",
            10.0,
        );
        if let Value::Object(ref mut map) = task.request_payload {
            map.remove("wait_ahead");
        }
        let message = build_projected_queue_assistant_message(&task);
        let events = message
            .get("workflow_events")
            .and_then(Value::as_array)
            .expect("workflow events");

        assert_eq!(events[0]["data"]["queue_ahead"], json!(2));
        assert_eq!(events[0]["data"]["active_ahead"], json!(1));
        assert_eq!(events[0]["data"]["wait_ahead"], json!(3));
    }
}
