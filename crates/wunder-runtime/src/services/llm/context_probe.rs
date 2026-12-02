use anyhow::Result;
use futures::StreamExt;
use reqwest::header::{HeaderMap, HeaderValue};
use reqwest::Client;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;
use url::form_urlencoded::byte_serialize;

const MAX_MODEL_DISCOVERY_BODY_BYTES: usize = 2 * 1024 * 1024;
const MAX_DISCOVERED_MODELS: usize = 200;

use super::provider::{
    collect_path_segments, is_official_deepseek_url, is_version_segment,
    normalize_anthropic_base_url, normalize_base_url, normalize_provider,
    parse_url_without_query_fragment,
};

const MODEL_DISCOVERY_CACHE_TTL: Duration = Duration::from_secs(300);
const MODEL_DISCOVERY_CACHE_LIMIT: usize = 32;

#[derive(Clone)]
struct ModelDiscoveryCacheEntry {
    models: Vec<String>,
    stored_at: std::time::Instant,
}

static MODEL_DISCOVERY_CACHE: LazyLock<Mutex<HashMap<String, ModelDiscoveryCacheEntry>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

const PRIMARY_CONTEXT_KEYS: [&str; 10] = [
    "context_length",
    "context_window",
    "max_context",
    "max_context_length",
    "context_tokens",
    "max_model_len",
    "max_seq_len",
    "maxSeqLen",
    "max_sequence_length",
    "max_input_tokens",
];
const FALLBACK_CONTEXT_KEYS: [&str; 2] = ["max_total_tokens", "max_tokens"];
const LLAMA_CPP_CONTEXT_KEYS: [&str; 2] = ["n_ctx", "n_ctx_train"];
const TRITON_CONTEXT_KEYS: [&str; 2] = ["max_seq_len", "maxSeqLen"];
const CONFIG_CONTEXT_KEYS: [&str; 2] = ["maxSeqLen", "max_seq_len"];

pub async fn probe_openai_context_window(
    base_url: &str,
    api_key: &str,
    model: &str,
    timeout_s: u64,
) -> Result<Option<u32>> {
    let endpoint = normalize_base_url(base_url).unwrap_or_default();
    let model = model.trim();
    if endpoint.is_empty() || model.is_empty() {
        return Ok(None);
    }
    let timeout = Duration::from_secs(timeout_s.max(5));
    let client = Client::builder().timeout(timeout).build()?;
    let headers = build_headers(api_key);
    let model_encoded = encode_path_component(model);

    if let Some(payload) = fetch_json(
        &client,
        &headers,
        &format!("{endpoint}/models/{model_encoded}"),
    )
    .await
    {
        if let Some(value) = find_context_value(&payload, &PRIMARY_CONTEXT_KEYS) {
            return Ok(Some(value));
        }
        if let Some(value) = find_context_value(&payload, &FALLBACK_CONTEXT_KEYS) {
            return Ok(Some(value));
        }
    }

    if let Some(payload) = fetch_json(&client, &headers, &format!("{endpoint}/models")).await {
        let entry = select_model_entry(&payload, model).unwrap_or(&payload);
        if let Some(value) = find_context_value(entry, &PRIMARY_CONTEXT_KEYS) {
            return Ok(Some(value));
        }
        if let Some(value) = find_context_value(entry, &FALLBACK_CONTEXT_KEYS) {
            return Ok(Some(value));
        }
    }

    if let Some(props_url) = normalize_llama_props_url(base_url) {
        if let Some(payload) = fetch_json(&client, &headers, &props_url).await {
            if let Some(value) = find_context_value(&payload, &LLAMA_CPP_CONTEXT_KEYS) {
                return Ok(Some(value));
            }
        }
    }

    if let Some(root) = normalize_root_url(base_url) {
        let triton_url = format!("{root}/v2/models/{model_encoded}/config");
        if let Some(payload) = fetch_json(&client, &headers, &triton_url).await {
            if let Some(value) = find_context_value(&payload, &TRITON_CONTEXT_KEYS) {
                return Ok(Some(value));
            }
        }
    }

    if let Some(payload) = fetch_json(&client, &headers, &format!("{endpoint}/config")).await {
        if let Some(value) = find_context_value(&payload, &CONFIG_CONTEXT_KEYS) {
            return Ok(Some(value));
        }
    }

    Ok(None)
}

/// Discover model ids from an OpenAI-compatible `/models` endpoint.
///
/// Providers do not all use the same envelope, so this accepts the common
/// `data`, `models`, `result`, and bare-array forms. The response is bounded
/// before parsing because model discovery is a settings helper, not a general
/// purpose JSON ingestion endpoint.
pub async fn discover_openai_models(
    base_url: &str,
    api_key: &str,
    timeout_s: u64,
) -> Result<Vec<String>> {
    discover_provider_models("openai_compatible", base_url, api_key, timeout_s).await
}

pub async fn discover_provider_models(
    provider: &str,
    base_url: &str,
    api_key: &str,
    timeout_s: u64,
) -> Result<Vec<String>> {
    let provider = normalize_provider(Some(provider));
    let endpoint = if provider == "anthropic" {
        normalize_anthropic_base_url(base_url)
    } else if provider == "deepseek" && is_official_deepseek_url(base_url) {
        normalize_base_url("https://api.deepseek.com")
    } else {
        normalize_base_url(base_url)
    }
    .unwrap_or_default();
    if endpoint.is_empty() {
        return Ok(Vec::new());
    }
    let cache_key = model_discovery_cache_key(&provider, &endpoint, api_key);
    if let Some(models) = cached_models(&cache_key, false) {
        return Ok(models);
    }
    let timeout = Duration::from_secs(timeout_s.max(5));
    let client = Client::builder().timeout(timeout).build()?;
    let headers = build_model_discovery_headers(&provider, api_key);
    let Some(payload) = fetch_json_limited(&client, &headers, &format!("{endpoint}/models")).await
    else {
        return Ok(cached_models(&cache_key, true).unwrap_or_default());
    };

    let mut models = Vec::new();
    collect_model_ids(&payload, &mut models);
    models.sort_by_key(|value| value.to_ascii_lowercase());
    models.dedup_by(|left, right| left.eq_ignore_ascii_case(right));
    models.truncate(MAX_DISCOVERED_MODELS);
    if models.is_empty() {
        return Ok(cached_models(&cache_key, true).unwrap_or_default());
    }
    if !models.is_empty() {
        store_cached_models(cache_key, models.clone());
    }
    Ok(models)
}

fn encode_path_component(value: &str) -> String {
    byte_serialize(value.as_bytes()).collect::<String>()
}

pub(super) fn normalize_root_url(base_url: &str) -> Option<String> {
    let normalized = normalize_base_url(base_url)?;
    if let Some(mut parsed) = parse_url_without_query_fragment(&normalized) {
        let mut segments = collect_path_segments(parsed.path());
        if segments
            .last()
            .is_some_and(|segment| is_version_segment(segment))
        {
            segments.pop();
        }
        if segments.is_empty() {
            parsed.set_path("/");
        } else {
            parsed.set_path(&format!("/{}", segments.join("/")));
        }
        return Some(parsed.to_string().trim_end_matches('/').to_string());
    }

    let cleaned = normalized.trim_end_matches('/');
    let (prefix, segment) = cleaned.rsplit_once('/').unwrap_or(("", cleaned));
    let root = if is_version_segment(segment) {
        prefix.trim_end_matches('/')
    } else {
        cleaned
    };
    if root.is_empty() {
        None
    } else {
        Some(root.to_string())
    }
}

fn normalize_llama_props_url(base_url: &str) -> Option<String> {
    let root = normalize_root_url(base_url)?;
    Some(format!("{root}/props"))
}

fn strip_ascii_prefix_case_insensitive<'a>(value: &'a str, prefix: &str) -> Option<&'a str> {
    let head = value.get(..prefix.len())?;
    if !head.eq_ignore_ascii_case(prefix) {
        return None;
    }
    value.get(prefix.len()..)
}

pub(super) fn normalize_api_key_token(raw: &str) -> Option<&str> {
    let mut token = raw.trim();
    if token.is_empty() {
        return None;
    }
    if let Some(rest) = strip_ascii_prefix_case_insensitive(token, "authorization:") {
        token = rest.trim();
    }
    if let Some(rest) = strip_ascii_prefix_case_insensitive(token, "bearer ") {
        token = rest.trim();
    }
    token = token.trim_matches(|ch| ch == '"' || ch == '\'').trim();
    if token.is_empty() {
        None
    } else {
        Some(token)
    }
}

pub(super) fn build_headers(api_key: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    let Some(token) = normalize_api_key_token(api_key) else {
        return headers;
    };
    if let Ok(value) = format!("Bearer {token}").parse() {
        headers.insert(reqwest::header::AUTHORIZATION, value);
    }
    headers
}

fn build_model_discovery_headers(provider: &str, api_key: &str) -> HeaderMap {
    if provider != "anthropic" {
        return build_headers(api_key);
    }
    let mut headers = HeaderMap::new();
    let Some(token) = normalize_api_key_token(api_key) else {
        return headers;
    };
    if let Ok(value) = HeaderValue::from_str(token) {
        headers.insert("x-api-key", value);
    }
    headers.insert("anthropic-version", HeaderValue::from_static("2023-06-01"));
    headers
}

fn model_discovery_cache_key(provider: &str, endpoint: &str, api_key: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(
        normalize_api_key_token(api_key)
            .unwrap_or_default()
            .as_bytes(),
    );
    format!("{provider}|{endpoint}|{:x}", digest.finalize())
}

fn cached_models(key: &str, allow_stale: bool) -> Option<Vec<String>> {
    let cache = MODEL_DISCOVERY_CACHE.lock().ok()?;
    let entry = cache.get(key)?;
    if allow_stale || entry.stored_at.elapsed() <= MODEL_DISCOVERY_CACHE_TTL {
        Some(entry.models.clone())
    } else {
        None
    }
}

fn store_cached_models(key: String, models: Vec<String>) {
    let Ok(mut cache) = MODEL_DISCOVERY_CACHE.lock() else {
        return;
    };
    if cache.len() >= MODEL_DISCOVERY_CACHE_LIMIT && !cache.contains_key(&key) {
        if let Some(oldest) = cache
            .iter()
            .min_by_key(|(_, entry)| entry.stored_at)
            .map(|(key, _)| key.clone())
        {
            cache.remove(&oldest);
        }
    }
    cache.insert(
        key,
        ModelDiscoveryCacheEntry {
            models,
            stored_at: std::time::Instant::now(),
        },
    );
}

async fn fetch_json(client: &Client, headers: &HeaderMap, url: &str) -> Option<Value> {
    let response = client.get(url).headers(headers.clone()).send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    response.json::<Value>().await.ok()
}

async fn fetch_json_limited(client: &Client, headers: &HeaderMap, url: &str) -> Option<Value> {
    let response = client.get(url).headers(headers.clone()).send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    if response
        .content_length()
        .is_some_and(|length| length > MAX_MODEL_DISCOVERY_BODY_BYTES as u64)
    {
        return None;
    }
    let mut stream = response.bytes_stream();
    let mut bytes = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.ok()?;
        if bytes.len().saturating_add(chunk.len()) > MAX_MODEL_DISCOVERY_BODY_BYTES {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).ok()
}

fn collect_model_ids(payload: &Value, output: &mut Vec<String>) {
    if output.len() >= MAX_DISCOVERED_MODELS {
        return;
    }
    match payload {
        Value::Array(items) => {
            for item in items {
                collect_model_ids(item, output);
                if output.len() >= MAX_DISCOVERED_MODELS {
                    break;
                }
            }
        }
        Value::Object(map) => {
            for key in ["id", "name", "model"] {
                if let Some(value) = map.get(key).and_then(Value::as_str) {
                    let value = value.trim();
                    if !value.is_empty() && value.len() <= 256 {
                        output.push(value.to_string());
                        return;
                    }
                }
            }
            for key in ["data", "models", "result"] {
                if let Some(value) = map.get(key) {
                    collect_model_ids(value, output);
                    if output.len() >= MAX_DISCOVERED_MODELS {
                        return;
                    }
                }
            }
        }
        _ => {}
    }
}

fn find_context_value(payload: &Value, keys: &[&str]) -> Option<u32> {
    match payload {
        Value::Object(map) => {
            for key in keys {
                if let Some(value) = map.get(*key) {
                    if let Some(parsed) = extract_int(value) {
                        return Some(parsed);
                    }
                }
            }
            for value in map.values() {
                if let Some(found) = find_context_value(value, keys) {
                    return Some(found);
                }
            }
            None
        }
        Value::Array(items) => items.iter().find_map(|item| find_context_value(item, keys)),
        _ => None,
    }
}

fn extract_int(value: &Value) -> Option<u32> {
    match value {
        Value::Number(num) => num.as_u64().and_then(|value| u32::try_from(value).ok()),
        Value::String(text) => text.trim().parse::<u32>().ok(),
        _ => None,
    }
}

fn select_model_entry<'a>(payload: &'a Value, model: &str) -> Option<&'a Value> {
    let candidates = payload
        .get("data")
        .or_else(|| payload.get("models"))
        .or_else(|| payload.get("result"))
        .and_then(Value::as_array)?;
    for item in candidates {
        let obj = item.as_object()?;
        let id = obj
            .get("id")
            .or_else(|| obj.get("name"))
            .or_else(|| obj.get("model"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if id == model {
            return Some(item);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{build_model_discovery_headers, collect_model_ids};
    use serde_json::json;

    #[test]
    fn model_discovery_accepts_common_envelopes_and_deduplicates_later() {
        let payload = json!({
            "result": [
                {"name": "alpha"},
                {"id": "Beta"},
                {"model": "alpha"}
            ]
        });
        let mut models = Vec::new();
        collect_model_ids(&payload, &mut models);
        models.sort_by_key(|value| value.to_ascii_lowercase());
        models.dedup_by(|left, right| left.eq_ignore_ascii_case(right));
        assert_eq!(models, ["alpha", "Beta"]);
    }

    #[test]
    fn anthropic_discovery_uses_native_auth_headers() {
        let headers = build_model_discovery_headers("anthropic", "sk-test");
        assert_eq!(
            headers
                .get("x-api-key")
                .and_then(|value| value.to_str().ok()),
            Some("sk-test")
        );
        assert_eq!(
            headers
                .get("anthropic-version")
                .and_then(|value| value.to_str().ok()),
            Some("2023-06-01")
        );
        assert!(headers.get("authorization").is_none());
    }
}
