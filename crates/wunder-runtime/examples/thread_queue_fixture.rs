//! Isolated real HTTP/WS peer for the cloud queue-position regression.
//!
//! One fixture user owns several independent threads. The server is limited to
//! one active session, the chat model is the deterministic virtual provider, and
//! every thread runs with no tools. That gives real admission, queue persistence
//! and WebSocket frames without touching repository config, a real account or a
//! running deployment. All state lives in a fresh temporary directory.
use anyhow::Result;
use axum::{extract::State, routing::get, Json, Router};
use serde_json::{json, Value};
use std::sync::Arc;
use tower_http::services::{ServeDir, ServeFile};
use wunder_core::virtual_model::VirtualModelSpeed;
use wunder_server::{
    api,
    config::{Config, LlmModelConfig},
    config_store::ConfigStore,
    state::{AppState, AppStateInitOptions},
    storage::ChatSessionRecord,
};

const FIXTURE_USER: &str = "fixture-user";
const FIXTURE_PASSWORD: &str = "fixture-password";
const SESSIONS: [(&str, &str); 4] = [
    ("queue-thread-a", "Queue thread A"),
    ("queue-thread-b", "Queue thread B"),
    ("queue-thread-c", "Queue thread C"),
    ("queue-thread-d", "Queue thread D"),
];

#[tokio::main]
async fn main() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut config = Config::default();
    config.storage.backend = "sqlite".into();
    config.storage.data_root = dir.path().join("data").to_string_lossy().into();
    config.workspace.root = dir
        .path()
        .join("fixture-workspace")
        .to_string_lossy()
        .into();
    config.skills.enabled.clear();
    config.mcp.servers.clear();
    // One execution slot makes every later thread wait for capacity instead of
    // starting. The queue is the product feature under test, not a test shim.
    config.server.max_active_sessions = 1;
    config.agent_queue.enabled = true;
    config.agent_queue.poll_interval_ms = 200;
    // Slow virtual output keeps the first turn running long enough to submit the
    // remaining threads and observe their persisted ranks before it settles.
    config.llm.default = "fixture-virtual".into();
    let mut model = LlmModelConfig::default();
    model.provider = Some("virtual".into());
    model.model = Some("fixture-virtual".into());
    model.enable = Some(true);
    model.simulation_speed = Some(VirtualModelSpeed::Slow);
    model.max_output = Some(512);
    config.llm.models.insert("fixture-virtual".into(), model);

    let store = ConfigStore::new(dir.path().join("fixture.yaml"));
    let saved = config.clone();
    store.update(|current| *current = saved.clone()).await?;
    let state = Arc::new(AppState::new_with_options(
        store,
        config,
        AppStateInitOptions::cli_default()
            .with_start_thread_runtime(true)
            .with_start_cron(false),
    )?);
    let user = state.user_store.create_user(
        FIXTURE_USER,
        None,
        FIXTURE_PASSWORD,
        None,
        None,
        vec!["user".into()],
        "active",
        false,
    )?;
    for (index, (session_id, title)) in SESSIONS.iter().enumerate() {
        state.storage.upsert_chat_session(&ChatSessionRecord {
            session_id: (*session_id).into(),
            user_id: user.user_id.clone(),
            title: (*title).into(),
            status: "active".into(),
            created_at: index as f64 + 1.0,
            updated_at: index as f64 + 1.0,
            last_message_at: index as f64 + 1.0,
            agent_id: None,
            workspace_id: None,
            // No tool surface keeps every turn a single final model round, so
            // the fixture does not execute synthetic tool calls while waiting.
            tool_overrides: vec!["__no_tools__".into()],
            parent_session_id: None,
            parent_message_id: None,
            spawn_label: None,
            spawned_by: None,
        })?;
    }
    // Serve the already-built cloud frontend without touching it. The env
    // override lets a test point at a temporary Vite outDir; the fallback is
    // resolved from this crate, so the fixture works from any cwd.
    let dist = std::env::var_os("FIXTURE_DIST")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../frontend/dist")
        });
    let app = api::build_router(state.clone())
        .merge(
            Router::new()
                .route("/fixture/state", get(fixture_state))
                .with_state(state),
        )
        .fallback_service(
            ServeDir::new(&dist).not_found_service(ServeFile::new(dist.join("index.html"))),
        );
    let port = std::env::var("FIXTURE_PORT")
        .ok()
        .and_then(|value| value.parse::<u16>().ok())
        .unwrap_or(4181);
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    println!(
        "queue fixture ready on {port}: user={FIXTURE_USER} sessions={:?} max_active_sessions=1",
        SESSIONS.iter().map(|(id, _)| *id).collect::<Vec<_>>()
    );
    axum::serve(listener, app).await?;
    drop(dir);
    Ok(())
}

async fn fixture_state(State(state): State<Arc<AppState>>) -> Json<Value> {
    let config = state.config_store.get().await;
    Json(json!({
        "user": FIXTURE_USER,
        "password": FIXTURE_PASSWORD,
        "sessions": SESSIONS.iter().map(|(id, title)| json!({"session_id": id, "title": title})).collect::<Vec<_>>(),
        "max_active_sessions": config.server.max_active_sessions,
        "agent_queue": config.agent_queue.enabled,
        "simulation_speed": config.llm.models.get("fixture-virtual").and_then(|model| model.simulation_speed),
    }))
}
