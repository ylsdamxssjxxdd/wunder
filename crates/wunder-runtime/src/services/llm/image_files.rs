use super::provider::{build_anthropic_files_endpoint, resolve_base_url};
use super::ChatMessage;
use crate::config::LlmModelConfig;
use crate::services::chat_attachments::parse_image_data_url;
use crate::workspace::WorkspaceManager;
use anyhow::{anyhow, Context, Result};
use reqwest::header::HeaderName;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::LazyLock;
use tokio::sync::Mutex;

pub(super) const FILES_BETA_HEADER: &str = "files-api-2025-04-14";
const FILE_EXPIRY_SECONDS: i64 = 7 * 24 * 60 * 60;
const FILE_REFRESH_MARGIN_SECONDS: i64 = 60 * 60;
const MAX_UPLOAD_RECORDS: usize = 1024;

static UPLOADS: LazyLock<Mutex<HashMap<String, Value>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

#[derive(Clone, Debug)]
struct ImageVariant {
    digest: String,
    media_type: String,
    bytes: Vec<u8>,
}

pub(super) async fn prepare_file_references(
    http: &reqwest::Client,
    config: &LlmModelConfig,
    store: Option<&WorkspaceManager>,
    messages: &[ChatMessage],
) -> Result<Vec<ChatMessage>> {
    let (variants, part_digests) = collect_image_variants(messages);
    if variants.is_empty() {
        return Ok(messages.to_vec());
    }
    let base_url = resolve_base_url(config).ok_or_else(|| anyhow!("missing Messages base URL"))?;
    let endpoint = build_anthropic_files_endpoint(&base_url)
        .ok_or_else(|| anyhow!("invalid Messages Files base URL"))?;
    let scope = upload_scope(&endpoint, config.api_key.as_deref().unwrap_or_default());
    let mut uploads = UPLOADS.lock().await;
    let mut index = uploads
        .get(&scope)
        .cloned()
        .or_else(|| store.map(|store| store.load_provider_file_uploads(&scope)))
        .unwrap_or_else(|| json!({}));
    prune_upload_index(&mut index);

    let mut resolved = HashMap::new();
    let mut changed = false;
    for variant in variants.values() {
        if let Some(file_id) = cached_file_id(&index, &variant.digest) {
            resolved.insert(variant.digest.clone(), file_id);
            continue;
        }
        let file = upload_image(http, &endpoint, config, variant).await?;
        let file_id = file
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| anyhow!("Files upload response missing id"))?
            .to_string();
        let now = chrono::Utc::now().timestamp();
        let expires_at = file
            .get("expires_at")
            .and_then(Value::as_i64)
            .unwrap_or(now + FILE_EXPIRY_SECONDS);
        index[&variant.digest] = json!({
            "file_id": file_id,
            "uploaded_at": now,
            "expires_at": expires_at,
        });
        resolved.insert(variant.digest.clone(), file_id);
        changed = true;
    }
    if changed {
        bound_upload_index(&mut index);
        if let Some(store) = store {
            store.save_provider_file_uploads(&scope, &index);
        }
    }
    uploads.insert(scope, index.clone());
    drop(uploads);
    Ok(project_file_references(messages, &resolved, &part_digests))
}

fn collect_image_variants(
    messages: &[ChatMessage],
) -> (
    HashMap<String, ImageVariant>,
    HashMap<(usize, usize), String>,
) {
    let mut variants = HashMap::new();
    let mut part_digests = HashMap::new();
    for (message_index, message) in messages.iter().enumerate() {
        let Some(parts) = message.content.as_array() else {
            continue;
        };
        for (part_index, part) in parts.iter().enumerate() {
            let Some(url) = inline_image_url(part) else {
                continue;
            };
            let Some((media_type, bytes)) = parse_image_data_url(&url, None) else {
                continue;
            };
            let digest = hex::encode(Sha256::digest(&bytes));
            part_digests.insert((message_index, part_index), digest.clone());
            variants.entry(digest.clone()).or_insert(ImageVariant {
                digest,
                media_type,
                bytes,
            });
        }
    }
    (variants, part_digests)
}

fn inline_image_url(part: &Value) -> Option<String> {
    if part.get("type").and_then(Value::as_str) != Some("image_url") {
        return None;
    }
    match part.get("image_url")? {
        Value::String(url) => Some(url.clone()),
        Value::Object(map) => map.get("url")?.as_str().map(ToString::to_string),
        _ => None,
    }
}

fn project_file_references(
    messages: &[ChatMessage],
    resolved: &HashMap<String, String>,
    part_digests: &HashMap<(usize, usize), String>,
) -> Vec<ChatMessage> {
    messages
        .iter()
        .enumerate()
        .map(|(message_index, message)| {
            let mut message = message.clone();
            if let Some(parts) = message.content.as_array_mut() {
                for (part_index, part) in parts.iter_mut().enumerate() {
                    let Some(digest) = part_digests.get(&(message_index, part_index)) else {
                        continue;
                    };
                    let Some(file_id) = resolved.get(digest) else {
                        continue;
                    };
                    *part = json!({
                        "type": "image",
                        "source": { "type": "file", "file_id": file_id }
                    });
                }
            }
            message
        })
        .collect()
}

async fn upload_image(
    http: &reqwest::Client,
    endpoint: &str,
    config: &LlmModelConfig,
    image: &ImageVariant,
) -> Result<Value> {
    let api_key = config.api_key.as_deref().unwrap_or_default();
    let mut headers = super::context_probe::build_headers(api_key);
    if let Ok(value) = api_key.parse() {
        headers.insert(HeaderName::from_static("x-api-key"), value);
    }
    for (name, value) in [
        ("anthropic-version", "2023-06-01"),
        ("anthropic-beta", FILES_BETA_HEADER),
    ] {
        if let Ok(value) = value.parse() {
            headers.insert(HeaderName::from_static(name), value);
        }
    }
    let extension = match image.media_type.as_str() {
        "image/jpeg" => "jpg",
        "image/webp" => "webp",
        "image/gif" => "gif",
        _ => "png",
    };
    let filename = format!("wunder-{}.{extension}", &image.digest[..16]);
    let part = reqwest::multipart::Part::bytes(image.bytes.clone())
        .file_name(filename)
        .mime_str(&image.media_type)
        .context("build image upload MIME")?;
    let form = reqwest::multipart::Form::new()
        .text("expires_after[anchor]", "created_at")
        .text("expires_after[seconds]", FILE_EXPIRY_SECONDS.to_string())
        .part("file", part);
    let response = http
        .post(endpoint)
        .headers(headers)
        .multipart(form)
        .send()
        .await
        .context("upload image to Messages Files")?;
    let status = response.status();
    let body = response
        .text()
        .await
        .context("read Files upload response")?;
    if !status.is_success() {
        return Err(anyhow!("Files upload returned {status}: {body}"));
    }
    serde_json::from_str(&body).context("parse Files upload response")
}

fn upload_scope(endpoint: &str, api_key: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(endpoint.as_bytes());
    hasher.update([0]);
    hasher.update(api_key.as_bytes());
    hex::encode(hasher.finalize())
}

fn cached_file_id(index: &Value, digest: &str) -> Option<String> {
    let record = index.get(digest)?;
    let expires_at = record.get("expires_at")?.as_i64()?;
    if expires_at <= chrono::Utc::now().timestamp() + FILE_REFRESH_MARGIN_SECONDS {
        return None;
    }
    record
        .get("file_id")?
        .as_str()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToString::to_string)
}

fn prune_upload_index(index: &mut Value) {
    let now = chrono::Utc::now().timestamp();
    if let Some(map) = index.as_object_mut() {
        map.retain(|_, record| {
            record
                .get("expires_at")
                .and_then(Value::as_i64)
                .is_some_and(|expires_at| expires_at > now)
        });
    }
}

fn bound_upload_index(index: &mut Value) {
    let Some(map) = index.as_object_mut() else {
        return;
    };
    if map.len() <= MAX_UPLOAD_RECORDS {
        return;
    }
    let mut entries: Vec<(String, i64)> = map
        .iter()
        .map(|(digest, record)| {
            (
                digest.clone(),
                record
                    .get("uploaded_at")
                    .and_then(Value::as_i64)
                    .unwrap_or(0),
            )
        })
        .collect();
    entries.sort_by_key(|(_, uploaded_at)| *uploaded_at);
    let remove = entries.len() - MAX_UPLOAD_RECORDS;
    for (digest, _) in entries.into_iter().take(remove) {
        map.remove(&digest);
    }
}

pub(super) fn has_file_reference(payload: &Value) -> bool {
    let mut pending = vec![payload];
    while let Some(value) = pending.pop() {
        match value {
            Value::Array(items) => pending.extend(items),
            Value::Object(map) => {
                if map.get("type").and_then(Value::as_str) == Some("image")
                    && map
                        .get("source")
                        .and_then(|source| source.get("type"))
                        .and_then(Value::as_str)
                        == Some("file")
                {
                    return true;
                }
                pending.extend(map.values());
            }
            _ => {}
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{SqliteStorage, StorageBackend};
    use axum::{extract::State, routing::post, Json, Router};
    use base64::Engine;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    #[derive(Clone, Default)]
    struct ServerState {
        uploads: Arc<AtomicUsize>,
        messages: Arc<std::sync::Mutex<Vec<Value>>>,
    }

    fn message_with_image() -> Vec<ChatMessage> {
        let image = image::RgbaImage::from_pixel(2, 2, image::Rgba([255, 0, 0, 255]));
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgba8(image)
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .expect("encode test image");
        let url = format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(bytes)
        );
        vec![ChatMessage {
            role: "user".to_string(),
            content: json!([
                { "type": "text", "text": "inspect" },
                { "type": "image_url", "image_url": { "url": url } }
            ]),
            reasoning_content: None,
            anthropic_thinking_blocks: None,
            responses_reasoning: None,
            tool_calls: None,
            tool_call_id: None,
        }]
    }

    fn config(base_url: String) -> LlmModelConfig {
        LlmModelConfig {
            provider: Some("deepseek_messages".to_string()),
            base_url: Some(base_url),
            api_key: Some("test-key".to_string()),
            model: Some("deepseek-flash".to_string()),
            reasoning_effort: Some("none".to_string()),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn upload_is_reused_across_clients_and_restored_from_storage() {
        let state = ServerState::default();
        let upload_state = state.clone();
        let message_state = state.clone();
        let app = Router::new()
            .route(
                "/v1/files",
                post(move |State(state): State<ServerState>| async move {
                    state.uploads.fetch_add(1, Ordering::SeqCst);
                    Json(json!({ "id": "file-stable", "created_at": 1_800_000_000_i64 }))
                })
                .with_state(upload_state),
            )
            .route(
                "/v1/messages",
                post(
                    |State(state): State<ServerState>, Json(body): Json<Value>| async move {
                        state.messages.lock().unwrap().push(body);
                        Json(json!({
                            "content": [{ "type": "text", "text": "ok" }],
                            "stop_reason": "end_turn",
                            "usage": { "input_tokens": 1, "output_tokens": 1 }
                        }))
                    },
                )
                .with_state(message_state),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind test server");
        let address = listener.local_addr().expect("server address");
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.expect("serve test app");
        });
        let base_url = format!("http://{address}/v1");
        let directory = tempfile::tempdir().expect("tempdir");
        let storage: Arc<dyn StorageBackend> = Arc::new(SqliteStorage::new(
            directory
                .path()
                .join("uploads.db")
                .to_string_lossy()
                .to_string(),
        ));
        let workspace = Arc::new(WorkspaceManager::new(
            directory.path().to_string_lossy().as_ref(),
            storage,
            0,
            &HashMap::new(),
        ));
        let messages = message_with_image();

        for _ in 0..2 {
            let client =
                super::super::LlmClient::new(reqwest::Client::new(), config(base_url.clone()))
                    .with_provider_file_store(workspace.clone());
            client.complete(&messages).await.expect("complete request");
        }
        assert_eq!(state.uploads.load(Ordering::SeqCst), 1);

        let endpoint = build_anthropic_files_endpoint(&base_url).expect("files endpoint");
        let scope = upload_scope(&endpoint, "test-key");
        UPLOADS.lock().await.remove(&scope);
        let client = super::super::LlmClient::new(reqwest::Client::new(), config(base_url.clone()))
            .with_provider_file_store(workspace);
        client.complete(&messages).await.expect("stored request");
        assert_eq!(
            state.uploads.load(Ordering::SeqCst),
            1,
            "durable file id must avoid a second upload"
        );

        let bodies = state.messages.lock().unwrap();
        assert_eq!(bodies.len(), 3);
        for body in bodies.iter() {
            assert_eq!(
                body.pointer("/messages/0/content/1/source/file_id"),
                Some(&json!("file-stable"))
            );
            assert!(!body.to_string().contains("base64"));
            assert!(has_file_reference(body));
        }
        drop(bodies);
        server.abort();
    }

    #[test]
    fn upload_scope_does_not_contain_credentials() {
        let scope = upload_scope("https://example.test/v1/files", "secret-value");
        assert_eq!(scope.len(), 64);
        assert!(!scope.contains("secret-value"));
    }
}

#[cfg(test)]
mod live_tests {
    use super::*;
    use crate::storage::{SqliteStorage, StorageBackend};
    use reqwest::header::HeaderMap;
    use std::collections::{HashMap, HashSet};
    use std::sync::Arc;

    fn live_config(api_key: String) -> LlmModelConfig {
        LlmModelConfig {
            provider: Some("deepseek_messages".to_string()),
            api_key: Some(api_key),
            model: Some("deepseek-flash".to_string()),
            reasoning_effort: Some("none".to_string()),
            max_output: Some(8),
            ..Default::default()
        }
    }

    fn image_message(index: usize) -> Vec<ChatMessage> {
        let color = [
            ((index * 37 + 20) % 256) as u8,
            ((index * 71 + 40) % 256) as u8,
            ((index * 109 + 60) % 256) as u8,
            255,
        ];
        let image = image::RgbaImage::from_pixel(64, 64, image::Rgba(color));
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgba8(image)
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .expect("encode live image");
        let url = format!(
            "data:image/png;base64,{}",
            base64::Engine::encode(&base64::engine::general_purpose::STANDARD, bytes)
        );
        vec![
            ChatMessage {
                role: "assistant".to_string(),
                content: json!(""),
                reasoning_content: None,
                anthropic_thinking_blocks: None,
                responses_reasoning: None,
                tool_calls: Some(json!([{
                    "id": format!("call_live_{index}"),
                    "type": "function",
                    "function": {
                        "name": "read_image",
                        "arguments": json!({ "path": format!("/tmp/live_{index}.png") }).to_string()
                    }
                }])),
                tool_call_id: None,
            },
            ChatMessage {
                role: "tool".to_string(),
                content: json!([
                    { "type": "text", "text": format!("Image /tmp/live_{index}.png") },
                    { "type": "image_url", "image_url": { "url": url } }
                ]),
                reasoning_content: None,
                anthropic_thinking_blocks: None,
                responses_reasoning: None,
                tool_calls: None,
                tool_call_id: Some(format!("call_live_{index}")),
            },
        ]
    }

    async fn run_live(api_key: String) -> Result<Vec<crate::schemas::TokenUsage>> {
        let directory = tempfile::tempdir().context("create live test tempdir")?;
        let storage: Arc<dyn StorageBackend> = Arc::new(SqliteStorage::new(
            directory
                .path()
                .join("live.db")
                .to_string_lossy()
                .to_string(),
        ));
        let workspace = Arc::new(WorkspaceManager::new(
            directory.path().to_string_lossy().as_ref(),
            storage,
            0,
            &HashMap::new(),
        ));
        let client = super::super::LlmClient::new(reqwest::Client::new(), live_config(api_key))
            .with_provider_file_store(workspace);
        let filler = (0..150)
            .map(|index| format!("{index:03} stable context line for image cache measurement"))
            .collect::<Vec<_>>()
            .join("\n");
        let mut messages = vec![ChatMessage {
            role: "user".to_string(),
            content: json!(format!(
                "cache-wunder-files-{}\n{}\nInspect each image as it arrives.",
                chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default(),
                filler
            )),
            reasoning_content: None,
            anthropic_thinking_blocks: None,
            responses_reasoning: None,
            tool_calls: None,
            tool_call_id: None,
        }];
        let mut usages = Vec::new();
        for index in 0..13 {
            messages.extend(image_message(index));
            let response = client
                .stream_complete_with_callback(&messages, |_content, _reasoning| async { Ok(()) })
                .await?;
            let usage = response.usage.context("live response missing usage")?;
            println!(
                "wunder-files image={:02} hit={} miss={}",
                index + 1,
                usage.cache_read,
                usage.input
            );
            usages.push(usage);
        }
        Ok(usages)
    }

    async fn file_ids(http: &reqwest::Client, api_key: &str) -> Result<HashSet<String>> {
        let response = http
            .get("https://api.deepseek.com/anthropic/v1/files?limit=1000")
            .headers(live_headers(api_key)?)
            .send()
            .await?;
        let status = response.status();
        let body: Value = response.json().await?;
        if !status.is_success() {
            return Err(anyhow!("list live files returned {status}: {body}"));
        }
        Ok(body
            .get("data")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|file| file.get("id")?.as_str().map(ToString::to_string))
            .collect())
    }

    fn live_headers(api_key: &str) -> Result<HeaderMap> {
        let mut headers = super::super::provider::build_model_auth_headers(api_key);
        for (name, value) in [
            ("x-api-key", api_key),
            ("anthropic-version", "2023-06-01"),
            ("anthropic-beta", FILES_BETA_HEADER),
        ] {
            headers.insert(HeaderName::from_static(name), value.parse()?);
        }
        Ok(headers)
    }

    #[tokio::test]
    #[ignore]
    async fn deepseek_file_references_keep_cache_append_only() {
        let Ok(api_key) = std::env::var("DEEPSEEK_API_KEY") else {
            return;
        };
        let http = reqwest::Client::new();
        let before = file_ids(&http, &api_key).await.expect("list initial files");
        let outcome = run_live(api_key.clone()).await;
        let after = file_ids(&http, &api_key).await.expect("list created files");
        let created: Vec<String> = after.difference(&before).cloned().collect();
        for file_id in &created {
            let status = http
                .delete(format!(
                    "https://api.deepseek.com/anthropic/v1/files/{file_id}"
                ))
                .headers(live_headers(&api_key).expect("cleanup headers"))
                .send()
                .await
                .expect("delete live file")
                .status();
            assert!(status.is_success(), "cleanup {file_id} returned {status}");
        }
        assert_eq!(created.len(), 13, "each image must be uploaded only once");
        let usages = outcome.expect("run live file-reference requests");
        let total_hit: u64 = usages.iter().map(|usage| usage.cache_read).sum();
        let total_miss: u64 = usages.iter().map(|usage| usage.input).sum();
        println!("wunder-files total_hit={total_hit} total_miss={total_miss}");
        assert_eq!(usages.len(), 13);
        assert!(usages.iter().skip(1).all(|usage| usage.cache_read > 0));
        assert!(usages.iter().skip(1).all(|usage| usage.input < 2_000));
    }
}
