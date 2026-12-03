//! Read-only context window endpoints for the cloud shell.
//!
//! The engine records the composition of each outgoing request at the request
//! gate (`ContextWindowSnapshot`, text kept in a bounded in-memory cache). These
//! handlers expose that record to the cloud card: the snapshot itself and
//! one item's memory-only text. The latest committed compaction has a separate
//! owner-scoped detail endpoint. These handlers do not persist or log text, and
//! never echo the requesting user's identity back in the body.
//!
//! Ownership follows every other chat read: the resolved user must own the
//! session, otherwise the lookup returns `None` and the handler replies 404.
use super::error_response;
use crate::api::user_context::resolve_user;
use crate::context_window::ContextWindowSnapshot;
use crate::core::blocking;
use crate::state::AppState;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::{routing::get, Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

pub(super) fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/wunder/chat/sessions/{session_id}/context_window",
            get(context_window),
        )
        .route(
            "/wunder/chat/sessions/{session_id}/context_window/text",
            get(context_window_text),
        )
        .route(
            "/wunder/chat/sessions/{session_id}/context_window/item_detail",
            get(item_detail),
        )
        .route(
            "/wunder/chat/sessions/{session_id}/context_window/call_text",
            get(call_text),
        )
        .route(
            "/wunder/chat/sessions/{session_id}/context_window/compaction_summary",
            get(compaction_summary),
        )
}

#[derive(Debug, Deserialize)]
struct ContextTextQuery {
    /// 1-based palette slot, matching `PART_KINDS` order.
    slot: i32,
    tag: String,
    #[serde(default)]
    name: Option<String>,
    count: i64,
}

/// The composition of the thread's last outgoing request. An empty record
/// (thread that never sent a request) returns just the window capacity and an
/// empty parts list; the shell must not invent a zero breakdown.
async fn context_window(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(session_id): AxumPath<String>,
) -> Result<Json<Value>, Response> {
    let resolved = resolve_user(&state, &headers, None).await?;
    let session_id = session_id.trim().to_string();
    if session_id.is_empty() {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            crate::i18n::t("error.content_required"),
        ));
    }
    let db = state.clone();
    let owner = resolved.user.user_id.clone();
    let target = session_id.clone();
    let (recorded, display) = read_owned(
        "api.chat.context_window",
        db,
        owner,
        target,
        |state, owner, target| {
            (
                state.workspace.load_session_context_window(owner, target),
                state.workspace.load_compaction_display(owner, target),
            )
        },
    )
    .await?;

    // The same capacity policy as the native shell: a recorded window wins,
    // otherwise the model/agent policy resolves the limit; still 0 means
    // "unknown" and the shell shows a dash instead of dividing by it.
    let capacity = super::native_chat_context_capacity(&state, &resolved.user.user_id, &session_id)
        .await
        .map_err(|err| error_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?
        .map(i64::from)
        .unwrap_or(0);

    let snapshot = match recorded {
        Some(mut recorded) => {
            if recorded.window <= 0 {
                recorded.window = capacity;
            }
            recorded
        }
        None => ContextWindowSnapshot {
            window: capacity,
            ..Default::default()
        },
    };

    let mut data = json!(snapshot);
    data["compaction_display"] = json!(display);
    Ok(Json(json!({ "data": data })))
}

/// One item's full text, straight from the memory-only `ContextTextCache`.
/// The text lives only in this process: after a restart or cache eviction the
/// row is unreachable, which the endpoint reports as 404 rather than a stored
/// copy.
async fn context_window_text(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(session_id): AxumPath<String>,
    Query(query): Query<ContextTextQuery>,
) -> Result<Json<Value>, Response> {
    let resolved = resolve_user(&state, &headers, None).await?;
    let session_id = session_id.trim().to_string();
    if session_id.is_empty() {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            crate::i18n::t("error.content_required"),
        ));
    }
    if !(1..=crate::context_window::PART_KINDS.len() as i32).contains(&query.slot) {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            "invalid context part slot".to_string(),
        ));
    }
    let tag = query.tag.trim().to_string();
    if tag.is_empty() {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            "invalid context item tag".to_string(),
        ));
    }
    let name = query.name.unwrap_or_default();

    let db = state.clone();
    let owner = resolved.user.user_id.clone();
    let target = session_id.clone();
    let slot = query.slot;
    let tag_clone = tag.clone();
    let name_clone = name.clone();
    let count = query.count;
    let text = read_owned(
        "api.chat.context_text",
        db,
        owner,
        target,
        move |state, owner, target| {
            state
                .workspace
                .context_text(owner, target, slot, &tag_clone, &name_clone, count)
        },
    )
    .await?;

    match text {
        Some(text) => Ok(Json(json!({ "data": { "text": text } }))),
        None => Err(error_response(
            StatusCode::NOT_FOUND,
            "context text is not held in this process".to_string(),
        )),
    }
}

/// First stage: only the row's readable text and the collapsed call headers.
async fn item_detail(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(session): AxumPath<String>,
    Query(q): Query<ContextTextQuery>,
) -> Result<Json<Value>, Response> {
    let user = resolve_user(&state, &headers, None).await?;
    if q.slot != 5
        || !matches!(q.tag.as_str(), "turn" | "resumed")
        || q.count < 1
        || q.name.as_deref().is_some_and(|name| !name.is_empty())
    {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            "Invalid chat row".into(),
        ));
    }
    let detail = read_owned(
        "api.chat.context_item_detail",
        state,
        user.user.user_id.clone(),
        session,
        move |s, u, t| {
            s.workspace
                .context_item_detail(u, t, q.slot, &q.tag, "", q.count)
        },
    )
    .await?
    .ok_or_else(missing_detail)?;
    Ok(Json(json!({"data":detail})))
}

#[derive(Deserialize)]
struct CallTextQuery {
    key: String,
}

/// Second stage: resolve one opaque, snapshot-bound call key, never a result's list index.
async fn call_text(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(session): AxumPath<String>,
    Query(q): Query<CallTextQuery>,
) -> Result<Json<Value>, Response> {
    let user = resolve_user(&state, &headers, None).await?;
    if q.key.is_empty() || q.key.len() > 256 {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            "Invalid call key".into(),
        ));
    }
    let text = read_owned(
        "api.chat.context_call_text",
        state,
        user.user.user_id.clone(),
        session,
        move |s, u, t| s.workspace.context_call_text(u, t, &q.key),
    )
    .await?
    .ok_or_else(missing_detail)?;
    Ok(Json(json!({"data":{"text":text}})))
}

fn missing_detail() -> Response {
    error_response(
        StatusCode::NOT_FOUND,
        "Context detail is not held in the current snapshot".into(),
    )
}

/// Authorization and the associated read run together off the async executor.
/// A caller must never be able to probe another thread's compaction text.
async fn read_owned<T: Send + 'static>(
    operation: &'static str,
    state: Arc<AppState>,
    owner: String,
    target: String,
    read: impl FnOnce(&AppState, &str, &str) -> T + Send + 'static,
) -> Result<T, Response> {
    blocking::run_db(operation, move || {
        Ok(state
            .user_store
            .get_chat_session(&owner, &target)?
            .map(|_| read(&state, &owner, &target)))
    })
    .await
    .map_err(|err| error_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?
    .ok_or_else(|| {
        error_response(
            StatusCode::NOT_FOUND,
            crate::i18n::t("error.session_not_found"),
        )
    })
}

async fn compaction_summary(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(session): AxumPath<String>,
) -> Result<Json<Value>, Response> {
    let user = resolve_user(&state, &headers, None).await?;
    let text = read_owned(
        "api.chat.compaction_summary",
        state,
        user.user.user_id.clone(),
        session,
        |state, owner, target| state.workspace.load_compaction_summary_text(owner, target),
    )
    .await?;
    text.map(|text| Json(json!({"data":{"text":text}})))
        .ok_or_else(|| {
            error_response(
                StatusCode::NOT_FOUND,
                "No recorded compaction summary".into(),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config_store::ConfigStore;
    use crate::context_window::{ContextItem, ContextPart, ContextWindowSnapshot};
    use crate::state::AppStateInitOptions;
    use crate::storage::ChatSessionRecord;
    use axum::body::{to_bytes, Body};
    use axum::http::Request;
    use tower::ServiceExt;

    fn session_record(id: &str, user_id: &str) -> ChatSessionRecord {
        ChatSessionRecord {
            session_id: id.into(),
            user_id: user_id.into(),
            title: "thread".into(),
            status: "active".into(),
            created_at: 1.0,
            updated_at: 1.0,
            last_message_at: 1.0,
            agent_id: None,
            workspace_id: None,
            tool_overrides: vec![],
            parent_session_id: None,
            parent_message_id: None,
            spawn_label: None,
            spawned_by: None,
        }
    }

    async fn build_state() -> (tempfile::TempDir, Arc<AppState>) {
        let dir = tempfile::tempdir().unwrap();
        let mut config = crate::config::Config::default();
        config.storage.backend = "sqlite".into();
        config.storage.data_root = dir.path().join("data").to_string_lossy().into();
        config.workspace.root = dir.path().join("workspace").to_string_lossy().into();
        let store = ConfigStore::new(dir.path().join("config.yaml"));
        store
            .update(|current| *current = config.clone())
            .await
            .unwrap();
        let state =
            AppState::new_with_options(store, config, AppStateInitOptions::cli_default()).unwrap();
        (dir, Arc::new(state))
    }

    async fn token_for(state: &AppState, username: &str) -> String {
        let user = state
            .user_store
            .create_user(
                username,
                None,
                "test-password",
                None,
                None,
                vec!["user".into()],
                "active",
                false,
            )
            .unwrap();
        state
            .user_store
            .create_session_token(&user.user_id)
            .unwrap()
            .token
    }

    fn five_part_snapshot() -> ContextWindowSnapshot {
        ContextWindowSnapshot {
            model: "test-model".into(),
            provider: "test-provider".into(),
            window: 128_000,
            tokens: 1_000,
            measured: true,
            turns: 1,
            parts: vec![
                ContextPart {
                    kind: "system".into(),
                    tokens: 300,
                    items: vec![ContextItem {
                        tag: "prompt".into(),
                        name: String::new(),
                        count: 1,
                        tokens: 300,
                        order: 1,
                        text: "system prompt body".into(),
                        ..Default::default()
                    }],
                },
                ContextPart {
                    kind: "tools".into(),
                    tokens: 200,
                    items: vec![ContextItem {
                        tag: "tool".into(),
                        name: "read_file".into(),
                        count: 1,
                        tokens: 200,
                        order: 0,
                        text: "tool definition".into(),
                        ..Default::default()
                    }],
                },
                ContextPart {
                    kind: "files".into(),
                    tokens: 120,
                    items: vec![ContextItem {
                        tag: "image".into(),
                        name: String::new(),
                        count: 2,
                        tokens: 120,
                        order: 0,
                        text: String::new(),
                        ..Default::default()
                    }],
                },
                ContextPart {
                    kind: "results".into(),
                    tokens: 180,
                    items: vec![ContextItem {
                        tag: "result".into(),
                        name: "read_file".into(),
                        count: 1,
                        tokens: 180,
                        order: 6,
                        text: "file body".into(),
                        ..Default::default()
                    }],
                },
                ContextPart {
                    kind: "chat".into(),
                    tokens: 200,
                    items: vec![ContextItem {
                        tag: "turn".into(),
                        name: String::new(),
                        count: 1,
                        tokens: 200,
                        order: 2,
                        text: "first question".into(),
                        ..Default::default()
                    }],
                },
            ],
        }
    }

    async fn get_json(
        state: Arc<AppState>,
        token: &str,
        uri: &str,
    ) -> (axum::http::StatusCode, Value) {
        let app = crate::api::chat::router().with_state(state);
        let response = app
            .oneshot(
                Request::builder()
                    .uri(uri)
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        (status, value)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn empty_snapshot_reports_window_only_without_fake_parts() {
        let (_dir, state) = build_state().await;
        let token = token_for(&state, "owner-empty").await;
        state
            .storage
            .upsert_chat_session(&session_record("empty-session", "owner-empty"))
            .unwrap();

        let (status, body) = get_json(
            state.clone(),
            &token,
            "/wunder/chat/sessions/empty-session/context_window",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let data = &body["data"];
        assert!(data["parts"].as_array().unwrap().is_empty());
        assert_eq!(data["tokens"], json!(0));
        // No text field leaks from a persisted/empty record.
        assert!(data.get("text").is_none());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn compaction_result_without_a_subsequent_request_has_separate_full_text() {
        let (dir, state) = build_state().await;
        let user = "sample-owner";
        let session = "sample-compaction";
        let token = token_for(&state, user).await;
        state
            .storage
            .upsert_chat_session(&session_record(session, user))
            .unwrap();
        let root = dir.path().join("data");
        crate::storage::test_support::freeze_thread(&root, user, session);
        let accepted = state
            .storage
            .accept_thread_turn(user, session, &json!({"content":"sample input"}))
            .unwrap();
        let turn = accepted["turn_id"].as_str().unwrap();
        crate::storage::test_support::begin_turn(&root, user, session, turn);
        let summary = format!(
            "[Context Summary]\n## Current progress\n- The sample is ready.\n## Remaining work\n{}",
            "verify sample details. ".repeat(36)
        );
        let row = json!({"session_id": session, "turn_id":turn, "item_id":"sample-checkpoint", "role":"system", "content":summary,
            "meta":{"type":"compaction_summary","compaction_id":"sample-id","replacement_history":[
                {"role":"user","compaction_kind":"summary","content":summary}]}});
        state
            .thread_store
            .append_chat_payload(user, &row)
            .await
            .unwrap();
        state.workspace.save_session_compacted(user, session, true);
        let record = crate::context_window::CompactionRecord::new(
            "sample-id",
            turn,
            2000,
            380,
            (2, 1, 1),
            "compare samples".into(),
            Some(&summary),
        );
        state
            .workspace
            .save_compaction_display(user, session, &record);
        let base = format!("/wunder/chat/sessions/{session}/context_window");
        let (status, body) = get_json(state.clone(), &token, &base).await;
        assert_eq!(status, StatusCode::OK);
        let data = &body["data"];
        assert!(data["parts"].as_array().unwrap().is_empty());
        let result = &data["compaction_display"];
        assert_eq!(result["source_preview"], "compare samples");
        assert!(result["summary_preview"]
            .as_str()
            .unwrap()
            .contains("sample is ready"));
        assert_eq!(result["has_summary"], true);
        assert!(result.get("summary_text").is_none());
        let (status, body) = get_json(state, &token, &format!("{base}/compaction_summary")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["data"]["text"], summary.trim());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn five_part_snapshot_round_trips_its_recorded_fields() {
        let (_dir, state) = build_state().await;
        let token = token_for(&state, "owner-five").await;
        state
            .storage
            .upsert_chat_session(&session_record("five-session", "owner-five"))
            .unwrap();
        let snapshot = five_part_snapshot();
        state
            .workspace
            .remember_context_texts("owner-five", "five-session", &snapshot);
        state
            .workspace
            .save_session_context_window("owner-five", "five-session", &snapshot);

        let (status, body) = get_json(
            state.clone(),
            &token,
            "/wunder/chat/sessions/five-session/context_window",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let data = &body["data"];
        assert_eq!(data["model"], json!("test-model"));
        assert_eq!(data["provider"], json!("test-provider"));
        assert_eq!(data["window"], json!(128_000));
        assert_eq!(data["tokens"], json!(1_000));
        assert_eq!(data["measured"], json!(true));
        assert_eq!(data["turns"], json!(1));
        let kinds: Vec<String> = data["parts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|part| part["kind"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(kinds, vec!["system", "tools", "files", "results", "chat"]);
        // Persisted snapshot never carries the item text.
        let serialized = serde_json::to_string(&data).unwrap();
        assert!(!serialized.contains("first question"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn context_text_hit_and_miss() {
        let (_dir, state) = build_state().await;
        let token = token_for(&state, "owner-text").await;
        state
            .storage
            .upsert_chat_session(&session_record("text-session", "owner-text"))
            .unwrap();
        let mut snapshot = five_part_snapshot();
        snapshot.parts.push(ContextPart {
            kind: "compaction".into(),
            tokens: 10,
            items: vec![ContextItem {
                tag: "summary".into(),
                count: 1,
                tokens: 10,
                order: 2,
                text: "sample compressed history".into(),
                ..Default::default()
            }],
        });
        snapshot.tokens += 10;
        state
            .workspace
            .remember_context_texts("owner-text", "text-session", &snapshot);
        state
            .workspace
            .save_session_context_window("owner-text", "text-session", &snapshot);

        // Hit: chat turn, identified by the turn ordinal carried in `count`.
        let (hit_status, hit_body) = get_json(
            state.clone(),
            &token,
            "/wunder/chat/sessions/text-session/context_window/text?slot=5&tag=turn&name=&count=1",
        )
        .await;
        assert_eq!(hit_status, StatusCode::OK);
        assert_eq!(hit_body["data"]["text"], json!("first question"));

        let (status, body) = get_json(
            state.clone(),
            &token,
            "/wunder/chat/sessions/text-session/context_window/text?slot=6&tag=summary&count=1",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["data"]["text"], json!("sample compressed history"));

        // Result row, named by the tool.
        let (result_status, result_body) = get_json(
            state.clone(),
            &token,
            "/wunder/chat/sessions/text-session/context_window/text?slot=4&tag=result&name=read_file&count=1",
        )
        .await;
        assert_eq!(result_status, StatusCode::OK);
        assert_eq!(result_body["data"]["text"], json!("file body"));

        // Miss: an ordinal that does not exist in the memory cache.
        let (miss_status, _) = get_json(
            state.clone(),
            &token,
            "/wunder/chat/sessions/text-session/context_window/text?slot=5&tag=turn&name=&count=99",
        )
        .await;
        assert_eq!(miss_status, StatusCode::NOT_FOUND);

        // Out-of-range slot is a bad request, not a silent miss.
        let (bad_status, _) = get_json(
            state.clone(),
            &token,
            "/wunder/chat/sessions/text-session/context_window/text?slot=9&tag=turn&name=&count=1",
        )
        .await;
        assert_eq!(bad_status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cross_user_cannot_read_another_user_session() {
        let (_dir, state) = build_state().await;
        let owner_token = token_for(&state, "owner-a").await;
        let other_token = token_for(&state, "owner-b").await;
        state
            .storage
            .upsert_chat_session(&session_record("owned-session", "owner-a"))
            .unwrap();
        let snapshot = five_part_snapshot();
        state
            .workspace
            .remember_context_texts("owner-a", "owned-session", &snapshot);
        state
            .workspace
            .save_session_context_window("owner-a", "owned-session", &snapshot);

        // The other user's token resolves but the session lookup by owner is
        // empty, so both read paths reject with 404.
        let (window_status, _) = get_json(
            state.clone(),
            &other_token,
            "/wunder/chat/sessions/owned-session/context_window",
        )
        .await;
        assert_eq!(window_status, StatusCode::NOT_FOUND);

        let (text_status, _) = get_json(
            state.clone(),
            &other_token,
            "/wunder/chat/sessions/owned-session/context_window/text?slot=5&tag=turn&name=&count=1",
        )
        .await;
        assert_eq!(text_status, StatusCode::NOT_FOUND);

        let (summary_status, _) = get_json(
            state.clone(),
            &other_token,
            "/wunder/chat/sessions/owned-session/context_window/compaction_summary",
        )
        .await;
        assert_eq!(summary_status, StatusCode::NOT_FOUND);

        // The owner still reads its own session.
        let (owner_status, _) = get_json(
            state.clone(),
            &owner_token,
            "/wunder/chat/sessions/owned-session/context_window",
        )
        .await;
        assert_eq!(owner_status, StatusCode::OK);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn chat_call_arguments_are_lazy_and_thread_scoped() {
        let (_dir, state) = build_state().await;
        let token = token_for(&state, "sample-owner").await;
        let other = token_for(&state, "sample-other").await;
        let sess = "sample-calls";
        state
            .storage
            .upsert_chat_session(&session_record(sess, "sample-owner"))
            .unwrap();
        let mut snapshot = five_part_snapshot();
        let item = &mut snapshot.parts.last_mut().unwrap().items[0];
        item.calls.push(crate::context_window::ContextCallEntry {
            name: "sample".into(),
            key: "sample-lookup".into(),
            kind: Default::default(),
            text_offset: 0,
            count: 2,
            matched: true,
        });
        item.call_args.push("sample detail body".into());
        state
            .workspace
            .remember_context_texts("sample-owner", sess, &snapshot);
        state
            .workspace
            .save_session_context_window("sample-owner", sess, &snapshot);
        let path = format!("/wunder/chat/sessions/{sess}/context_window");
        let (status, overview) = get_json(state.clone(), &token, &path).await;
        assert_eq!(status, StatusCode::OK);
        assert!(!overview.to_string().contains("sample-lookup"));
        let (status, row) = get_json(
            state.clone(),
            &token,
            &format!("{path}/item_detail?slot=5&tag=turn&count=1"),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(row["data"]["calls"][0]["count"], 2);
        assert!(!row.to_string().contains("sample detail body"));
        let uri = format!("{path}/call_text?key=sample-lookup");
        let (status, args) = get_json(state.clone(), &token, &uri).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(args["data"]["text"], "sample detail body");
        assert_eq!(
            get_json(state.clone(), &other, &uri).await.0,
            StatusCode::NOT_FOUND
        );
        state.workspace.forget_context_texts("sample-owner", sess);
        assert_eq!(get_json(state, &token, &uri).await.0, StatusCode::NOT_FOUND);
    }

    #[test]
    fn default_snapshot_empty_parts_and_zero_window() {
        let snapshot = ContextWindowSnapshot::default();
        assert!(snapshot.parts.is_empty());
        assert_eq!(snapshot.window, 0);
    }
}
