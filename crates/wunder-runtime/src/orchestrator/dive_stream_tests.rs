use super::*;
use crate::state::{AppState, AppStateInitOptions};
use axum::{body::Body, routing::post, Json, Router};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use tokio_stream::wrappers::ReceiverStream;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn complete_delta_executes_before_response_end_and_only_once() {
    let calls = Arc::new(AtomicUsize::new(0));
    let response_done = Arc::new(AtomicBool::new(false));
    let counter = calls.clone();
    let done = response_done.clone();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(_request): Json<Value>| {
            let index = counter.fetch_add(1, Ordering::SeqCst);
            let done = done.clone();
            async move {
                if index > 0 {
                    return Body::from(
                        "data: {\"choices\":[{\"delta\":{\"content\":\"完成\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
                    );
                }
                let (tx, rx) = mpsc::channel::<Result<axum::body::Bytes, std::io::Error>>(4);
                tokio::spawn(async move {
                    let first = json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_dive","type":"function","function":{"name":"desktop_plan","arguments":"{\"steps\":["}}]}}]});
                    let second = json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"action\":\"wait\",\"delay_ms\":20}]}"}}]}}]});
                    let _ = tx.send(Ok(axum::body::Bytes::from(format!("data: {first}\n\n")))).await;
                    let _ = tx.send(Ok(axum::body::Bytes::from(format!("data: {second}\n\n")))).await;
                    tokio::time::sleep(Duration::from_millis(1_000)).await;
                    let _ = tx.send(Ok(axum::body::Bytes::from("data: [DONE]\n\n"))).await;
                    done.store(true, Ordering::SeqCst);
                });
                Body::from_stream(ReceiverStream::new(rx))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let root = tempfile::tempdir().unwrap();
    let mut config = Config::default();
    config.server.mode = "desktop".into();
    config.storage.backend = "sqlite".into();
    config.storage.data_root = root.path().join("data").to_string_lossy().into_owned();
    config.workspace.root = root.path().join("workspace").to_string_lossy().into_owned();
    config.tools.desktop_control.enabled = true;
    config.tools.automation.enabled = true;
    config.tools.automation.execution_mode = "dry_run".into();
    config.tools.builtin.enabled = vec![resolve_tool_name("desktop_plan")];
    config.llm.default = "fixture-model".into();
    config.llm.models.insert(
        "fixture-model".into(),
        LlmModelConfig {
            provider: Some("openai_compatible".into()),
            model: Some("fixture-model".into()),
            base_url: Some(format!("http://{address}/v1")),
            max_rounds: Some(4),
            max_context: Some(131072),
            stream: Some(true),
            support_vision: Some(true),
            tool_call_mode: Some("function_call".into()),
            ..Default::default()
        },
    );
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
    let mut request: WunderRequest = serde_json::from_value(json!({
        "user_id": "fixture-user",
        "session_id": "fixture-dive-stream",
        "question": "等待一下",
        "stream": true,
        "tool_names": ["desktop_plan"],
        "config_overrides": {"__dive_mode": true}
    }))
    .unwrap();
    request.is_admin = true;
    let stream = state.kernel.orchestrator.stream(request).await.unwrap();
    tokio::pin!(stream);
    let mut tool_calls = 0usize;
    let mut early_results = 0usize;
    let mut all_results = 0usize;
    let mut final_tool_calls = None;
    while let Some(event) = tokio::time::timeout(Duration::from_secs(15), stream.next())
        .await
        .expect("dive stream must finish")
    {
        let event = event.unwrap();
        match event.event.as_str() {
            "progress" if event.data["data"]["stage"] == "dive_stream_action_completed" => {
                if !response_done.load(Ordering::SeqCst) {
                    early_results += 1;
                }
            }
            "tool_call" => tool_calls += 1,
            "tool_result" => {
                all_results += 1;
                if !response_done.load(Ordering::SeqCst) {
                    early_results += 1;
                }
            }
            "final" => {
                final_tool_calls = event.data.pointer("/data/message_stats/toolCalls").cloned();
            }
            _ => {}
        }
    }
    assert_eq!(tool_calls, 1, "the same call must not be emitted twice");
    assert_eq!(all_results, 1, "the same call must not execute twice");
    assert_eq!(
        early_results, 1,
        "the result must arrive before the delayed response end"
    );
    assert_eq!(final_tool_calls, Some(json!(1)));
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "one follow-up model call is expected"
    );
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn streamed_move_mouse_lands_once_before_response_end() {
    if std::env::var_os("WUNDER_X11_DIVE_E2E").is_none() {
        return;
    }
    let calls = Arc::new(AtomicUsize::new(0));
    let response_done = Arc::new(AtomicBool::new(false));
    let counter = calls.clone();
    let done = response_done.clone();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(_request): Json<Value>| {
            let index = counter.fetch_add(1, Ordering::SeqCst);
            let done = done.clone();
            async move {
                if index > 0 {
                    return Body::from(
                        "data: {\"choices\":[{\"delta\":{\"content\":\"完成\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
                    );
                }
                let (tx, rx) = mpsc::channel::<Result<axum::body::Bytes, std::io::Error>>(4);
                tokio::spawn(async move {
                    let first = json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_move","type":"function","function":{"name":"desktop_plan","arguments":"{\"steps\":["}}]}}]});
                    let second = json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"action\":\"move_mouse\",\"bbox\":[400,360],\"duration_ms\":0}]}"}}]}}]});
                    let _ = tx.send(Ok(axum::body::Bytes::from(format!("data: {first}\n\n")))).await;
                    let _ = tx.send(Ok(axum::body::Bytes::from(format!("data: {second}\n\n")))).await;
                    tokio::time::sleep(Duration::from_millis(1_000)).await;
                    let _ = tx.send(Ok(axum::body::Bytes::from("data: [DONE]\n\n"))).await;
                    done.store(true, Ordering::SeqCst);
                });
                Body::from_stream(ReceiverStream::new(rx))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let root = tempfile::tempdir().unwrap();
    let mut config = Config::default();
    config.server.mode = "desktop".into();
    config.storage.backend = "sqlite".into();
    config.storage.data_root = root.path().join("data").to_string_lossy().into_owned();
    config.workspace.root = root.path().join("workspace").to_string_lossy().into_owned();
    config.tools.desktop_control.enabled = true;
    config.tools.automation.enabled = true;
    config.tools.automation.execution_mode = "standard".into();
    config.tools.automation.pause_on_user_input = false;
    config.tools.builtin.enabled = vec![resolve_tool_name("desktop_plan")];
    config.llm.default = "fixture-model".into();
    config.llm.models.insert(
        "fixture-model".into(),
        LlmModelConfig {
            provider: Some("openai_compatible".into()),
            model: Some("fixture-model".into()),
            base_url: Some(format!("http://{address}/v1")),
            max_rounds: Some(4),
            max_context: Some(131072),
            stream: Some(true),
            support_vision: Some(true),
            tool_call_mode: Some("function_call".into()),
            ..Default::default()
        },
    );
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
    let mut request: WunderRequest = serde_json::from_value(json!({
        "user_id": "fixture-user",
        "session_id": "fixture-dive-move",
        "question": "移动指针",
        "stream": true,
        "tool_names": ["desktop_plan"],
        "config_overrides": {"__dive_mode": true}
    }))
    .unwrap();
    request.is_admin = true;
    let stream = state.kernel.orchestrator.stream(request).await.unwrap();
    tokio::pin!(stream);
    let mut completed_early = 0usize;
    while let Some(event) = tokio::time::timeout(Duration::from_secs(15), stream.next())
        .await
        .expect("real pointer stream must finish")
    {
        let event = event.unwrap();
        if event.event == "progress"
            && event.data["data"]["stage"] == "dive_stream_action_completed"
            && !response_done.load(Ordering::SeqCst)
        {
            completed_early += 1;
        }
    }
    assert_eq!(completed_early, 1);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(
        crate::services::tools::desktop_control::cursor_pos(),
        Some((400, 360)),
        "the streamed model action must land exactly once at the requested point"
    );
    server.abort();
}
