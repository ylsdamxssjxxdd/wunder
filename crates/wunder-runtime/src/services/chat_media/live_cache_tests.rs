use serde_json::{json, Value};

fn cache_counts(usage: &Value) -> (i64, i64) {
    (
        usage
            .get("prompt_cache_hit_tokens")
            .and_then(Value::as_i64)
            .unwrap_or(0),
        usage
            .get("prompt_cache_miss_tokens")
            .and_then(Value::as_i64)
            .unwrap_or(0),
    )
}

async fn request_usage(
    client: &reqwest::Client,
    url: &str,
    key: &str,
    model: &str,
    messages: &[Value],
) -> Value {
    let response = client
        .post(url)
        .bearer_auth(key)
        .json(&json!({
            "model": model,
            "messages": messages,
            "max_tokens": 8,
            "temperature": 0,
            "stream": false,
        }))
        .send()
        .await
        .expect("live request");
    let status = response.status();
    let body: Value = response.json().await.expect("live response JSON");
    assert!(
        status.is_success(),
        "live request failed with {status}: {body}"
    );
    body.get("usage").cloned().expect("live usage")
}

#[cfg(all(feature = "desktop-control", any(windows, target_os = "linux")))]
#[tokio::test]
async fn frozen_image_projection_reuses_live_provider_cache_when_gated() {
    let Ok(key) = std::env::var("WUNDER_LIVE_API_KEY") else {
        return;
    };
    let base = std::env::var("WUNDER_LIVE_BASE_URL")
        .unwrap_or_else(|_| "https://api.deepseek.com".to_string());
    let model = std::env::var("WUNDER_LIVE_MODEL").unwrap_or_else(|_| "deepseek-flash".to_string());

    let dir = tempfile::tempdir().expect("tempdir");
    let first = dir.path().join("first.png");
    let second = dir.path().join("second.png");
    image::RgbaImage::from_pixel(2, 2, image::Rgba([255, 0, 0, 255]))
        .save(&first)
        .expect("write first");
    image::RgbaImage::from_pixel(2, 2, image::Rgba([0, 0, 255, 255]))
        .save(&second)
        .expect("write second");
    let omitted = crate::services::chat_payload_sanitizer::INLINE_IMAGE_OMITTED_TEXT;
    let desktop = crate::services::tools::build_desktop_followup_user_message(&json!({
        "screenshot_path": first.to_string_lossy().to_string(),
        "followup_prompt": "记录第一张图。",
    }))
    .await
    .expect("desktop followup")
    .expect("desktop message");
    let nonce = uuid::Uuid::new_v4();
    let previous = vec![
        json!({"role": "system", "content": format!(
            "缓存测试隔离标识 {nonce}。{}", "稳定前缀。".repeat(4000)
        )}),
        desktop,
        json!({"role": "assistant", "content": "已记录。"}),
        json!({
            "role": "user",
            "content": [
                {"type": "text", "text": "第二张图此前保持占位。"},
                {"type": "text", "text": format!("[image_path:{}]", second.display())},
                {"type": "text", "text": omitted},
            ]
        }),
    ];
    let mut projection = crate::services::image_context::sent_inline_image_projection(&previous);
    assert_eq!(projection.len(), 1);
    assert_eq!(projection[0].message_index, 1);
    let workspace = crate::workspace::WorkspaceManager::new(
        dir.path().to_string_lossy().as_ref(),
        std::sync::Arc::new(crate::storage::SqliteStorage::new(
            dir.path().join("state.db").to_string_lossy().to_string(),
        )),
        0,
        &std::collections::HashMap::new(),
    );
    super::persist_sent_inline_image_snapshots(&workspace, "user", &previous, &mut projection)
        .await;
    assert!(projection[0].snapshot_path.is_some());
    std::fs::remove_file(&first).expect("delete original image");

    let mut replayed = previous
        .iter()
        .cloned()
        .map(crate::services::chat_payload_sanitizer::sanitize_persisted_model_context_message)
        .filter_map(crate::storage::thread_store::compact_replayed_model_message)
        .map(|message| {
            crate::services::history::build_message_from_item(&message, true)
                .expect("replayed model message")
        })
        .collect::<Vec<_>>();
    assert_eq!(replayed[1]["content"][2]["type"], "text");
    let policy = crate::services::image_context::ImageContextPolicy {
        max_images: 1,
        max_total_bytes: 1024 * 1024,
        max_versions_per_path: 1,
        max_request_bytes: 32 * 1024 * 1024,
        max_current_turn_images: 0,
    };
    super::restore_omitted_inline_images(&mut replayed, &policy, Some(&projection)).await;
    if replayed != previous {
        for (index, (actual, expected)) in replayed.iter().zip(&previous).enumerate() {
            if actual == expected {
                continue;
            }
            eprintln!("message {index} differs");
            for (name, message) in [("actual", actual), ("expected", expected)] {
                if let Some(parts) = message.get("content").and_then(Value::as_array) {
                    for (part_index, part) in parts.iter().enumerate() {
                        let url = part.pointer("/image_url/url").and_then(Value::as_str);
                        eprintln!(
                            "{name} part {part_index}: type={:?} text={:?} image_sha256={:?}",
                            part.get("type"),
                            part.get("text"),
                            url.map(crate::services::image_context::inline_image_content_sha256)
                        );
                    }
                } else {
                    eprintln!("{name}: {message}");
                }
            }
        }
    }
    assert!(replayed == previous);

    let mut next = replayed.clone();
    next.push(json!({"role": "assistant", "content": "OK"}));
    next.push(json!({"role": "user", "content": "继续。"}));

    let client = reqwest::Client::new();
    let url = format!("{}/chat/completions", base.trim_end_matches('/'));
    let warmup = request_usage(&client, &url, &key, &model, &replayed).await;
    let continued = request_usage(&client, &url, &key, &model, &next).await;
    let (warm_hit, warm_miss) = cache_counts(&warmup);
    let (continued_hit, continued_miss) = cache_counts(&continued);
    eprintln!(
        "live provider cache: warm hit={warm_hit} miss={warm_miss}; continued hit={continued_hit} miss={continued_miss}"
    );
    assert!(warm_miss > 0, "warmup did not report uncached input");
    assert!(
        continued_hit * 5 >= warm_miss * 4,
        "continued request reused less than 80% of the warm prefix"
    );
}
