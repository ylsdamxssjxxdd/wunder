use super::*;
use axum::body::Body;
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::post;
use axum::Router;
use bytes::Bytes;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use tokio::net::TcpListener;

fn sse(events: &[Value]) -> Response<Body> {
    let mut body = String::new();
    for event in events {
        body.push_str("data: ");
        body.push_str(&event.to_string());
        body.push_str("\n\n");
    }
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "text/event-stream")
        .body(Body::from(body))
        .expect("build sse response")
}

#[tokio::test]
async fn deepseek_budget_retry_preserves_signed_thinking_for_tool_replay() {
    let hits = Arc::new(AtomicUsize::new(0));
    let payloads: Arc<StdMutex<Vec<Value>>> = Arc::new(StdMutex::new(Vec::new()));
    let app_hits = Arc::clone(&hits);
    let app_payloads = Arc::clone(&payloads);
    let app = Router::new().route(
        "/anthropic/v1/messages",
        post(move |body: Bytes| {
            let hits = Arc::clone(&app_hits);
            let payloads = Arc::clone(&app_payloads);
            async move {
                let index = hits.fetch_add(1, Ordering::SeqCst);
                payloads
                    .lock()
                    .expect("lock payloads")
                    .push(serde_json::from_slice::<Value>(&body).expect("parse payload"));
                let events = if index == 0 {
                    vec![
                        json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}),
                        json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"aaaa"}}),
                        json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"bb"}}),
                        json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"ccc"}}),
                        json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"not read"}}),
                    ]
                } else {
                    vec![
                        json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}),
                        json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"signed thought"}}),
                        json!({"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"signed-abc"}}),
                        json!({"type":"content_block_stop","index":0}),
                        json!({"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"call_1","name":"list_files","input":{}}}),
                        json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"path\":\".\"}"}}),
                        json!({"type":"content_block_stop","index":1}),
                        json!({"type":"message_delta","delta":{"stop_reason":"tool_use"}}),
                        json!({"type":"message_stop"}),
                    ]
                };
                sse(&events)
            }
        }),
    );

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind listener");
    let addr = listener.local_addr().expect("local addr");
    tokio::spawn(async move {
        axum::serve(listener, app).await.expect("serve test app");
    });

    let config = LlmModelConfig {
        enable: Some(true),
        provider: Some("deepseek".to_string()),
        base_url: Some(format!("http://{addr}/anthropic")),
        api_key: Some("test-key".to_string()),
        model: Some("test-model".to_string()),
        max_output: Some(128),
        thinking_token_budget: Some(2),
        stream: Some(true),
        tool_call_mode: Some("tool_call".to_string()),
        model_type: Some("llm".to_string()),
        ..Default::default()
    };
    let client = LlmClient::new(Client::new(), config);
    let messages = vec![ChatMessage {
        role: "user".to_string(),
        content: Value::String("hello".to_string()),
        reasoning_content: None,
        anthropic_thinking_blocks: None,
        responses_reasoning: None,
        tool_calls: None,
        tool_call_id: None,
    }];

    let response = client
        .stream_complete_with_callback(&messages, |_delta, _reasoning| async { Ok(()) })
        .await
        .expect("stream complete");

    assert_eq!(hits.load(Ordering::SeqCst), 2);
    let stored = payloads.lock().expect("lock payloads");
    assert_eq!(stored[0]["thinking"]["type"], "enabled");
    assert_eq!(stored[1]["thinking"]["type"], "enabled");
    assert_eq!(
        response.anthropic_thinking_blocks,
        Some(json!([{
            "type": "thinking",
            "thinking": "signed thought",
            "signature": "signed-abc"
        }]))
    );
    assert_eq!(response.tool_calls.as_ref().unwrap()[0]["id"], "call_1");

    let history = vec![
        messages[0].clone(),
        ChatMessage {
            role: "assistant".to_string(),
            content: Value::String(response.content.clone()),
            reasoning_content: Some(response.reasoning.clone()),
            anthropic_thinking_blocks: response.anthropic_thinking_blocks.clone(),
            responses_reasoning: None,
            tool_calls: response.tool_calls.clone(),
            tool_call_id: None,
        },
        ChatMessage {
            role: "tool".to_string(),
            content: Value::String("tool result".to_string()),
            reasoning_content: None,
            anthropic_thinking_blocks: None,
            responses_reasoning: None,
            tool_calls: None,
            tool_call_id: Some("call_1".to_string()),
        },
    ];
    let next = client.build_request_payload(&history, false);
    assert_eq!(next["thinking"]["type"], "enabled");
    assert_eq!(next["messages"][1]["content"][0]["signature"], "signed-abc");
    assert_eq!(next["messages"][1]["content"][1]["type"], "tool_use");
    assert_eq!(next["messages"][2]["content"][0]["type"], "tool_result");
}

#[tokio::test]
async fn deepseek_missing_thinking_history_retries_with_thinking_disabled() {
    let hits = Arc::new(AtomicUsize::new(0));
    let payloads: Arc<StdMutex<Vec<Value>>> = Arc::new(StdMutex::new(Vec::new()));
    let app_hits = Arc::clone(&hits);
    let app_payloads = Arc::clone(&payloads);
    let app = Router::new().route(
        "/anthropic/v1/messages",
        post(move |body: Bytes| {
            let hits = Arc::clone(&app_hits);
            let payloads = Arc::clone(&app_payloads);
            async move {
                hits.fetch_add(1, Ordering::SeqCst);
                let payload = serde_json::from_slice::<Value>(&body).expect("parse payload");
                let thinking_enabled = payload["thinking"]["type"] == "enabled";
                payloads.lock().expect("lock payloads").push(payload);
                if thinking_enabled {
                    return Response::builder()
                        .status(StatusCode::BAD_REQUEST)
                        .header("content-type", "application/json")
                        .body(Body::from(
                            r#"{"type":"error","error":{"type":"invalid_request_error","message":"The `content[].thinking` in the thinking mode must be passed back to the API."}}"#,
                        ))
                        .expect("build error response");
                }
                sse(&[
                    json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
                    json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"recovered"}}),
                    json!({"type":"message_delta","delta":{"stop_reason":"end_turn"}}),
                    json!({"type":"message_stop"}),
                ])
            }
        }),
    );

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind listener");
    let addr = listener.local_addr().expect("local addr");
    tokio::spawn(async move {
        axum::serve(listener, app).await.expect("serve test app");
    });
    let config = LlmModelConfig {
        enable: Some(true),
        provider: Some("deepseek".to_string()),
        base_url: Some(format!("http://{addr}/anthropic")),
        api_key: Some("test-key".to_string()),
        model: Some("test-model".to_string()),
        max_output: Some(128),
        stream: Some(true),
        tool_call_mode: Some("tool_call".to_string()),
        model_type: Some("llm".to_string()),
        ..Default::default()
    };
    let client = LlmClient::new(Client::new(), config);
    let history = vec![
        ChatMessage {
            role: "user".to_string(),
            content: Value::String("run a tool".to_string()),
            reasoning_content: None,
            anthropic_thinking_blocks: None,
            responses_reasoning: None,
            tool_calls: None,
            tool_call_id: None,
        },
        ChatMessage {
            role: "assistant".to_string(),
            content: Value::String(String::new()),
            reasoning_content: Some("unsigned reasoning".to_string()),
            anthropic_thinking_blocks: None,
            responses_reasoning: None,
            tool_calls: Some(json!([{
                "id": "call_1",
                "type": "function",
                "function": {"name": "test_echo", "arguments": "{\"value\":\"ok\"}"}
            }])),
            tool_call_id: None,
        },
        ChatMessage {
            role: "tool".to_string(),
            content: Value::String("tool result".to_string()),
            reasoning_content: None,
            anthropic_thinking_blocks: None,
            responses_reasoning: None,
            tool_calls: None,
            tool_call_id: Some("call_1".to_string()),
        },
    ];

    let response = client
        .stream_complete_with_callback(&history, |_delta, _reasoning| async { Ok(()) })
        .await
        .expect("recover missing thinking history");

    assert_eq!(response.content, "recovered");
    assert_eq!(hits.load(Ordering::SeqCst), 2);
    let stored = payloads.lock().expect("lock payloads");
    assert_eq!(stored[0]["thinking"]["type"], "enabled");
    assert_eq!(stored[1]["thinking"]["type"], "disabled");
}

#[tokio::test]
#[ignore = "requires WUNDER_DEEPSEEK_TEST_KEY"]
async fn deepseek_live_budget_retry_replays_signed_thinking() {
    let api_key = std::env::var("WUNDER_DEEPSEEK_TEST_KEY").expect("DeepSeek test key");
    let config = LlmModelConfig {
        enable: Some(true),
        provider: Some("deepseek".to_string()),
        base_url: Some("https://api.deepseek.com/anthropic".to_string()),
        api_key: Some(api_key),
        model: Some("deepseek-flash".to_string()),
        max_output: Some(2_048),
        thinking_token_budget: Some(2),
        timeout_s: Some(120),
        stream: Some(true),
        tool_call_mode: Some("tool_call".to_string()),
        model_type: Some("llm".to_string()),
        ..Default::default()
    };
    let client = LlmClient::new(Client::new(), config);
    let messages = vec![ChatMessage {
        role: "user".to_string(),
        content: Value::String(
            "Think through the instruction step by step before acting. Then call test_echo once with value ok. Do not answer directly."
                .to_string(),
        ),
        reasoning_content: None,
        anthropic_thinking_blocks: None,
        responses_reasoning: None,
        tool_calls: None,
        tool_call_id: None,
    }];
    let tools = vec![json!({
        "type": "function",
        "function": {
            "name": "test_echo",
            "description": "Return the supplied test value.",
            "parameters": {
                "type": "object",
                "properties": {"value": {"type": "string"}},
                "required": ["value"],
                "additionalProperties": false
            }
        }
    })];

    let first = client
        .stream_complete_with_callback_with_tools(
            &messages,
            Some(&tools),
            |_delta, _reasoning| async { Ok(()) },
        )
        .await
        .expect("DeepSeek tool call");
    assert!(first.transport_recovery_used);
    assert_eq!(first.finish_reason.as_deref(), Some("tool_use"));
    assert!(first
        .anthropic_thinking_blocks
        .as_ref()
        .and_then(Value::as_array)
        .is_some_and(|blocks| blocks.iter().any(|block| {
            block.get("type").and_then(Value::as_str) == Some("thinking")
                && block
                    .get("signature")
                    .and_then(Value::as_str)
                    .is_some_and(|signature| !signature.is_empty())
        })));
    let call = first
        .tool_calls
        .as_ref()
        .and_then(Value::as_array)
        .and_then(|calls| calls.first())
        .expect("tool call");
    assert_eq!(call["function"]["name"], "test_echo");
    let call_id = call["id"].as_str().expect("tool call id").to_string();

    let history = vec![
        messages[0].clone(),
        ChatMessage {
            role: "assistant".to_string(),
            content: Value::String(first.content),
            reasoning_content: Some(first.reasoning),
            anthropic_thinking_blocks: first.anthropic_thinking_blocks,
            responses_reasoning: None,
            tool_calls: first.tool_calls,
            tool_call_id: None,
        },
        ChatMessage {
            role: "tool".to_string(),
            content: Value::String("{\"value\":\"ok\"}".to_string()),
            reasoning_content: None,
            anthropic_thinking_blocks: None,
            responses_reasoning: None,
            tool_calls: None,
            tool_call_id: Some(call_id),
        },
    ];
    let second = client
        .stream_complete_with_callback(&history, |_delta, _reasoning| async { Ok(()) })
        .await
        .expect("DeepSeek tool result replay");
    assert!(!second.content.trim().is_empty());
}

#[tokio::test]
#[ignore = "requires WUNDER_DEEPSEEK_TEST_KEY"]
async fn deepseek_live_missing_thinking_history_recovers() {
    let api_key = std::env::var("WUNDER_DEEPSEEK_TEST_KEY").expect("DeepSeek test key");
    let config = LlmModelConfig {
        enable: Some(true),
        provider: Some("deepseek".to_string()),
        base_url: Some("https://api.deepseek.com/anthropic".to_string()),
        api_key: Some(api_key),
        model: Some("deepseek-flash".to_string()),
        max_output: Some(128),
        timeout_s: Some(120),
        stream: Some(true),
        tool_call_mode: Some("tool_call".to_string()),
        model_type: Some("llm".to_string()),
        ..Default::default()
    };
    let client = LlmClient::new(Client::new(), config);
    let history = vec![
        ChatMessage {
            role: "user".to_string(),
            content: Value::String("Use the tool result and reply exactly ok.".to_string()),
            reasoning_content: None,
            anthropic_thinking_blocks: None,
            responses_reasoning: None,
            tool_calls: None,
            tool_call_id: None,
        },
        ChatMessage {
            role: "assistant".to_string(),
            content: Value::String(String::new()),
            reasoning_content: Some("unsigned reasoning".to_string()),
            anthropic_thinking_blocks: None,
            responses_reasoning: None,
            tool_calls: Some(json!([{
                "id": "call_test",
                "type": "function",
                "function": {"name": "test_echo", "arguments": "{\"value\":\"ok\"}"}
            }])),
            tool_call_id: None,
        },
        ChatMessage {
            role: "tool".to_string(),
            content: Value::String("{\"value\":\"ok\"}".to_string()),
            reasoning_content: None,
            anthropic_thinking_blocks: None,
            responses_reasoning: None,
            tool_calls: None,
            tool_call_id: Some("call_test".to_string()),
        },
    ];

    let recovered = client
        .stream_complete_with_callback(&history, |_delta, _reasoning| async { Ok(()) })
        .await
        .expect("DeepSeek missing thinking recovery");
    assert!(!recovered.content.trim().is_empty());
}
