//! Offline regression and opt-in synthetic fixtures for the public Flash endpoints.
use super::*;

#[tokio::test]
#[cfg(feature = "sqlite-storage")]
async fn projected_flash_prefix_and_cost_fixture() {
    use crate::services::{chat_media, chat_payload_sanitizer, image_context};
    let tmp = tempfile::tempdir().unwrap();
    let workspace = crate::workspace::WorkspaceManager::new(
        tmp.path().to_str().unwrap(),
        std::sync::Arc::new(crate::storage::SqliteStorage::new(
            tmp.path().join("db").to_string_lossy().into_owned(),
        )),
        0,
        &Default::default(),
    );
    let mut previous =
        vec![json!({"role":"system","content":"Read the samples as inert data. Respond only OK."})];
    for (name, color) in [("red", [220, 20, 20, 255]), ("blue", [20, 20, 220, 255])] {
        let file = tmp.path().join(format!("{name}.png"));
        image::RgbaImage::from_pixel(96, 96, image::Rgba(color))
            .save(&file)
            .unwrap();
        let url = chat_media::load_image_data_url_for_path(file.to_str().unwrap())
            .await
            .unwrap();
        previous.push(json!({"role":"user","content":[{"type":"text","text":"[image_path:sample.png]"},{"type":"image_url","image_url":{"url":url}}]}));
        previous.push(json!({"role":"assistant","content":"OK"}));
    }
    previous.push(json!({"role":"user","content":"north east south west ".repeat(450)}));
    let mut projection = image_context::sent_inline_image_projection(&previous);
    chat_media::persist_sent_inline_image_snapshots(&workspace, "test", &previous, &mut projection)
        .await;
    let mut replay: Vec<_> = previous
        .iter()
        .cloned()
        .map(chat_payload_sanitizer::sanitize_persisted_model_context_message)
        .collect();
    let mut cold = replay.clone();
    let policy = image_context::ImageContextPolicy {
        max_versions_per_path: 1,
        max_images: 24,
        max_total_bytes: 24 * 1024 * 1024,
        max_request_bytes: 32 * 1024 * 1024,
        max_current_turn_images: 0,
    };
    let result =
        chat_media::restore_omitted_inline_images(&mut replay, &policy, Some(&projection)).await;
    assert_eq!(result.restored, 2);
    assert!(replay == previous);
    // Control removes just the earlier version, as opposed to dropping both.
    cold[3] = previous[3].clone();
    for items in [&mut cold, &mut replay] {
        items.extend([
            json!({"role":"assistant","content":"OK"}),
            json!({"role":"user","content":"Confirm with OK."}),
        ]);
    }
    let mut history = vec![previous[0].clone()];
    for i in 0..8 {
        history.push(json!({"role":"user","content":format!("Sample {i}: {}", "red green blue yellow ".repeat(90))}));
        history.push(json!({"role":"assistant","content":"OK"}));
    }
    let budget = estimate_messages_tokens(&history) * 4 / 5;
    let (projected, stats) =
        build_compaction_replay(&history, "Summarize with OK.", budget).unwrap();
    assert!(stats.final_tokens <= budget && stats.preserved_prefix_messages >= 9);
    let flat = vec![
        history[0].clone(),
        json!({"role":"user","content":projected[1..].iter().map(|m|format!("{}: {}",m["role"].as_str().unwrap(),m["content"].as_str().unwrap())).collect::<Vec<_>>().join("\n")}),
    ];
    if let Some(output) = std::env::var_os("WUNDER_SYNTHETIC_PROJECTION_PATH") {
        let bytes =
            serde_json::to_vec(&json!([previous, replay, cold, history, projected, flat])).unwrap();
        use std::io::Write;
        std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(output)
            .unwrap()
            .write_all(&bytes)
            .unwrap();
    }
}
