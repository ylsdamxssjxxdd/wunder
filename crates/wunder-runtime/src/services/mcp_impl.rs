// MCP 客户端：对齐 codex-main 的 rmcp SDK，用于流式 HTTP 与工具调用。
use crate::config::{Config, McpServerConfig};
use crate::schemas::ToolSpec;
use crate::tools::validate_external_tool_spec;
use anyhow::{anyhow, Result};
use parking_lot::Mutex;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, AUTHORIZATION};
use rmcp::handler::client::ClientHandler;
use rmcp::model::{CallToolRequestParams, CallToolResult, JsonObject, Tool};
use rmcp::service::serve_client;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::transport::StreamableHttpClientTransport;
use serde_json::{json, Value};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

/// 编译期是否真正带上了 MCP 客户端能力（rmcp）。
/// 关闭时 `mcp` 模块退化为静态 tool_specs stub，调用方据此给出可读提示。
pub const ENABLED: bool = true;

const MCP_TOOL_CACHE_TTL_S: f64 = 30.0;
const MCP_TOOL_CACHE_MAX_ENTRIES: usize = 128;

pub(crate) fn normalize_transport(transport: Option<&str>) -> String {
    let value = transport.unwrap_or("streamable-http").trim();
    if value.is_empty() || value.eq_ignore_ascii_case("http") {
        return "streamable-http".to_string();
    }
    match value.to_ascii_lowercase().as_str() {
        "streamable-http" | "streamable_http" | "streamablehttp" => "streamable-http".to_string(),
        other => other.to_string(),
    }
}

fn mcp_client_cache() -> &'static Mutex<HashMap<String, reqwest::Client>> {
    static CACHE: OnceLock<Mutex<HashMap<String, reqwest::Client>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn build_mcp_client_key(headers: &HeaderMap, timeout_s: Option<u64>) -> String {
    let mut pairs = headers
        .iter()
        .map(|(key, value)| {
            let value_text = value
                .to_str()
                .map(str::to_string)
                .unwrap_or_else(|_| String::from_utf8_lossy(value.as_bytes()).to_string());
            format!("{}={}", key.as_str().to_lowercase(), value_text)
        })
        .collect::<Vec<_>>();
    pairs.sort();
    format!("timeout={};{}", timeout_s.unwrap_or(0), pairs.join(";"))
}

#[derive(Clone, Default)]
struct NoopClientHandler;

impl ClientHandler for NoopClientHandler {}

#[derive(Clone)]
struct McpToolCacheEntry {
    specs: Vec<ToolSpec>,
    timestamp: f64,
}

fn mcp_tool_cache() -> &'static Mutex<HashMap<String, McpToolCacheEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<String, McpToolCacheEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn build_mcp_tool_cache_key(server: &McpServerConfig) -> String {
    let mut allow = server.allow_tools.clone();
    allow.sort();
    let allow_key = allow.join(",");

    let mut headers = server
        .headers
        .iter()
        .map(|(key, value)| format!("{}={}", key.to_lowercase(), value))
        .collect::<Vec<_>>();
    headers.sort();
    let headers_key = headers.join(";");

    let auth_key = server
        .auth
        .as_ref()
        .and_then(|value| serde_json::to_string(value).ok())
        .unwrap_or_default();
    let transport = server.transport.clone().unwrap_or_default();
    format!(
        "name={};endpoint={};transport={};allow={};headers={};auth={}",
        server.name.trim(),
        server.endpoint.trim(),
        transport,
        allow_key,
        headers_key,
        auth_key
    )
}

fn get_cached_mcp_tool_specs(key: &str) -> Option<Vec<ToolSpec>> {
    if MCP_TOOL_CACHE_TTL_S <= 0.0 {
        return None;
    }
    let now = now_ts();
    let mut cache = mcp_tool_cache().lock();
    if let Some(entry) = cache.get(key) {
        if now - entry.timestamp <= MCP_TOOL_CACHE_TTL_S {
            return Some(entry.specs.clone());
        }
    }
    cache.remove(key);
    None
}

fn store_mcp_tool_specs(key: String, specs: Vec<ToolSpec>) {
    if MCP_TOOL_CACHE_TTL_S <= 0.0 {
        return;
    }
    let now = now_ts();
    let mut cache = mcp_tool_cache().lock();
    cache.insert(
        key,
        McpToolCacheEntry {
            specs,
            timestamp: now,
        },
    );
    evict_mcp_tool_cache(&mut cache, now);
}

fn evict_mcp_tool_cache(cache: &mut HashMap<String, McpToolCacheEntry>, now: f64) {
    let mut expired = Vec::new();
    for (key, entry) in cache.iter() {
        if now - entry.timestamp > MCP_TOOL_CACHE_TTL_S {
            expired.push(key.clone());
        }
    }
    for key in expired {
        cache.remove(&key);
    }
    if MCP_TOOL_CACHE_MAX_ENTRIES == 0 || cache.len() <= MCP_TOOL_CACHE_MAX_ENTRIES {
        return;
    }
    let mut items = cache
        .iter()
        .map(|(key, entry)| (key.clone(), entry.timestamp))
        .collect::<Vec<_>>();
    items.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    let overflow = cache.len().saturating_sub(MCP_TOOL_CACHE_MAX_ENTRIES);
    for (key, _) in items.into_iter().take(overflow) {
        cache.remove(&key);
    }
}

fn now_ts() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs_f64())
        .unwrap_or(0.0)
}

/// 查询 MCP 工具列表，转换为 Wunder ToolSpec。
pub async fn fetch_tools(config: &Config, server: &McpServerConfig) -> Result<Vec<ToolSpec>> {
    let cache_key = build_mcp_tool_cache_key(server);
    if let Some(cached) = get_cached_mcp_tool_specs(&cache_key) {
        return Ok(cached);
    }

    let transport = normalize_transport(server.transport.as_deref());
    if transport != "streamable-http" {
        return Err(anyhow!(
            "不再支持旧版 MCP 传输类型: {transport}，请改用 streamable-http"
        ));
    }
    let transport = build_transport(config, server)?;
    let service = serve_client(NoopClientHandler, transport).await?;
    let tools = service.list_all_tools().await?;
    let specs = collect_tool_specs(server, tools);
    store_mcp_tool_specs(cache_key, specs.clone());
    Ok(specs)
}

fn collect_tool_specs(server: &McpServerConfig, tools: Vec<Tool>) -> Vec<ToolSpec> {
    // 统一处理 MCP 工具过滤与描述兜底，避免不同传输分支重复实现。
    let allow_list = server.allow_tools.iter().cloned().collect::<HashSet<_>>();
    let mut items = Vec::new();
    for tool in tools {
        let name = tool.name.to_string();
        if name.is_empty() {
            continue;
        }
        if !allow_list.is_empty() && !allow_list.contains(&name) {
            continue;
        }
        let description = tool.description.as_deref().unwrap_or("").trim().to_string();
        let fallback = server
            .description
            .clone()
            .or_else(|| server.display_name.clone())
            .unwrap_or_default();
        let spec = ToolSpec {
            name,
            title: tool.title.clone(),
            description: if description.is_empty() {
                fallback
            } else {
                description
            },
            input_schema: tool.schema_as_json_value(),
        };
        // MCP servers are an external schema boundary.  Ignore one malformed
        // declaration while keeping the remaining tools available; the
        // caller can still refresh and repair the provider independently.
        if validate_external_tool_spec(&spec).is_ok() {
            items.push(spec);
        }
    }
    items
}

pub fn build_tool_specs_from_config(server: &McpServerConfig) -> Vec<ToolSpec> {
    server
        .tool_specs
        .iter()
        .filter_map(|spec| {
            let tool = ToolSpec {
                name: spec.name.clone(),
                title: spec.title.clone(),
                description: spec.description.clone(),
                input_schema: serde_json::to_value(&spec.input_schema).unwrap_or(Value::Null),
            };
            validate_external_tool_spec(&tool).is_ok().then_some(tool)
        })
        .collect()
}

/// 调用 MCP 工具并返回结构化结果。
pub async fn call_tool(
    config: &Config,
    server_name: &str,
    tool_name: &str,
    args: &Value,
) -> Result<Value> {
    let server = config
        .mcp
        .servers
        .iter()
        .find(|item| item.name == server_name)
        .ok_or_else(|| anyhow!("MCP 服务不存在: {server_name}"))?;
    call_tool_with_server(config, server, tool_name, args).await
}

/// 使用指定的 MCP 服务配置调用工具，支持用户自定义服务。
pub async fn call_tool_with_server(
    config: &Config,
    server: &McpServerConfig,
    tool_name: &str,
    args: &Value,
) -> Result<Value> {
    if !server.enabled {
        return Err(anyhow!("MCP 服务已禁用: {}", server.name));
    }
    if !server.allow_tools.is_empty() && !server.allow_tools.contains(&tool_name.to_string()) {
        return Err(anyhow!("MCP 工具不在允许列表中"));
    }
    let transport = normalize_transport(server.transport.as_deref());
    if transport != "streamable-http" {
        return Err(anyhow!(
            "不再支持旧版 MCP 传输类型: {transport}，请改用 streamable-http"
        ));
    }
    let transport = build_transport(config, server)?;
    let service = serve_client(NoopClientHandler, transport).await?;
    let result = service
        .call_tool(build_call_tool_request_params(tool_name, args))
        .await?;
    Ok(serialize_tool_result(result))
}

fn build_call_tool_request_params(tool_name: &str, args: &Value) -> CallToolRequestParams {
    let mut params = CallToolRequestParams::new(Cow::Owned(tool_name.to_string()));
    params.arguments = normalize_mcp_arguments(args);
    params
}

fn normalize_mcp_arguments(args: &Value) -> Option<JsonObject> {
    // MCP 只接受对象参数，其它类型统一视为无参数。
    match args {
        Value::Object(map) => Some(map.clone()),
        Value::Null => None,
        _ => None,
    }
}

fn serialize_tool_result(result: CallToolResult) -> Value {
    // 统一将 MCP 返回内容序列化为结构化 JSON，保持前端解析一致。
    let mut content = result
        .content
        .into_iter()
        .map(|block| serde_json::to_value(block).unwrap_or(Value::Null))
        .collect::<Vec<_>>();
    let structured_content = result.structured_content;
    if should_drop_duplicate_text_content(&content, structured_content.as_ref()) {
        content.clear();
    }
    json!({
        "content": content,
        "structured_content": structured_content,
        "meta": result.meta,
        "is_error": result.is_error,
    })
}

fn should_drop_duplicate_text_content(
    content: &[Value],
    structured_content: Option<&Value>,
) -> bool {
    let Some(structured_content) = structured_content else {
        return false;
    };
    if structured_content.is_null() || content.is_empty() {
        return false;
    }
    parse_json_from_single_text_block(content).as_ref() == Some(structured_content)
}

fn parse_json_from_single_text_block(content: &[Value]) -> Option<Value> {
    if content.len() != 1 {
        return None;
    }
    let block = content.first()?.as_object()?;
    if block.get("type").and_then(Value::as_str) != Some("text") {
        return None;
    }
    let text = block.get("text").and_then(Value::as_str)?.trim();
    if text.is_empty() {
        return None;
    }
    serde_json::from_str::<Value>(text).ok()
}

fn build_mcp_client(headers: HeaderMap, timeout_s: Option<u64>) -> Result<reqwest::Client> {
    let key = build_mcp_client_key(&headers, timeout_s);
    if let Some(client) = mcp_client_cache().lock().get(&key) {
        return Ok(client.clone());
    }
    let mut builder = crate::http_client::builder().default_headers(headers);
    if let Some(seconds) = timeout_s.filter(|seconds| *seconds > 0) {
        builder = builder.timeout(std::time::Duration::from_secs(seconds));
    }
    let client = builder.build()?;
    mcp_client_cache().lock().insert(key, client.clone());
    Ok(client)
}

fn build_transport(
    config: &Config,
    server: &McpServerConfig,
) -> Result<StreamableHttpClientTransport<reqwest::Client>> {
    let transport = normalize_transport(server.transport.as_deref());
    if transport != "streamable-http" {
        return Err(anyhow!("暂不支持的 MCP 传输类型: {transport}"));
    }
    let headers = build_mcp_headers(server)?;
    let timeout_s = if config.mcp.timeout_s > 0 {
        Some(config.mcp.timeout_s)
    } else {
        None
    };
    let client = build_mcp_client(headers, timeout_s)?;
    let http_config = StreamableHttpClientTransportConfig::with_uri(server.endpoint.clone());
    Ok(StreamableHttpClientTransport::with_client(
        client,
        http_config,
    ))
}

fn build_mcp_headers(server: &McpServerConfig) -> Result<HeaderMap> {
    let mut header_map = HeaderMap::new();
    for (key, value) in &server.headers {
        let name = HeaderName::from_bytes(key.as_bytes())?;
        let value = HeaderValue::from_str(value)?;
        header_map.insert(name, value);
    }
    if let Some(auth) = &server.auth {
        let auth_json = serde_json::to_value(auth).unwrap_or(Value::Null);
        let Value::Object(map) = auth_json else {
            return Ok(header_map);
        };
        if let Some(Value::String(token)) = map.get("bearer_token") {
            let header = HeaderValue::from_str(&format!("Bearer {token}"))?;
            header_map.insert(AUTHORIZATION, header);
        }
        if let Some(Value::String(token)) = map.get("token") {
            let header = HeaderValue::from_str(&format!("Bearer {token}"))?;
            header_map.insert(AUTHORIZATION, header);
        }
        if let Some(Value::String(token)) = map.get("api_key") {
            let header = HeaderValue::from_str(token)?;
            header_map.insert(HeaderName::from_static("x-api-key"), header);
        }
    }
    Ok(header_map)
}
