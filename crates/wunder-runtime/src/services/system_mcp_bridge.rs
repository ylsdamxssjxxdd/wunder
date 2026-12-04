//! 同步接口（系统 MCP）的管理面桥接：进程内转发 `/wunder/admin/**` 请求。

use crate::state::AppState;
use axum::body::Body;
use axum::http::{header, Method, Request};
use rmcp::model::ErrorData as McpError;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tower::ServiceExt;

const MAX_RESPONSE_BYTES: usize = 1024 * 1024;
const ADMIN_PREFIX: &str = "/wunder/admin/";
const MAX_LOG_ENTRIES: usize = 200;

/// 同步接口最近活动，供管理端日志区展示；进程内保留最近 200 条。
#[derive(Debug, Clone, Serialize)]
pub(crate) struct SyncLogEntry {
    /// Unix 秒（含小数），前端按本地时区格式化。
    pub at: f64,
    /// info | warn | error
    pub level: &'static str,
    /// 工具名，或 auth 表示鉴权拒绝。
    pub source: String,
    pub detail: String,
    pub ok: bool,
    pub duration_ms: u64,
}

static LOGS: OnceLock<Mutex<VecDeque<SyncLogEntry>>> = OnceLock::new();

fn logs() -> &'static Mutex<VecDeque<SyncLogEntry>> {
    LOGS.get_or_init(|| Mutex::new(VecDeque::new()))
}

fn push_log(level: &'static str, source: String, detail: String, ok: bool, duration: Duration) {
    let at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_secs_f64())
        .unwrap_or(0.0);
    let entry = SyncLogEntry {
        at,
        level,
        source,
        detail,
        ok,
        duration_ms: duration.as_millis().min(u64::MAX as u128) as u64,
    };
    if let Ok(mut store) = logs().lock() {
        if store.len() >= MAX_LOG_ENTRIES {
            store.pop_front();
        }
        store.push_back(entry);
    }
}

/// 记录一次同步接口工具调用。
pub(crate) fn record_tool(name: &str, detail: String, ok: bool, duration: Duration) {
    let level = if ok { "info" } else { "error" };
    push_log(level, name.to_string(), detail, ok, duration);
}

/// 记录一次鉴权拒绝。
pub(crate) fn record_auth(status: u16, reason: &str) {
    push_log(
        "warn",
        "auth".to_string(),
        format!("{status} {reason}"),
        false,
        Duration::ZERO,
    );
}

/// 最近日志，按时间正序返回。
pub(crate) fn recent(limit: usize) -> Vec<SyncLogEntry> {
    let Ok(store) = logs().lock() else {
        return Vec::new();
    };
    let skip = store.len().saturating_sub(limit);
    store.iter().skip(skip).cloned().collect()
}

/// 只允许访问管理面接口，避免同步令牌被用于普通用户面能力。
fn validate_path(path: &str) -> Result<&str, McpError> {
    let trimmed = path.trim();
    if !trimmed.starts_with(ADMIN_PREFIX) {
        return Err(McpError::invalid_params(
            "path 必须是以 /wunder/admin/ 开头的管理接口",
            None,
        ));
    }
    if trimmed.contains('?') || trimmed.contains('#') || trimmed.contains("..") {
        return Err(McpError::invalid_params(
            "path 不能包含查询串、锚点或 ..；查询参数请使用 query 字段",
            None,
        ));
    }
    Ok(trimmed)
}

/// 部分客户端无法表达嵌套的对象/数组，会把结构化参数压成 JSON 字符串发过来。
/// 这里统一还原一次，避免管理面收到字符串字面量后直接反序列化失败（422）。
pub(crate) fn decode_json_arg(value: &Value) -> Value {
    match value {
        Value::String(text) => {
            let trimmed = text.trim_start();
            if trimmed.starts_with('{') || trimmed.starts_with('[') {
                serde_json::from_str(text).unwrap_or_else(|_| value.clone())
            } else {
                value.clone()
            }
        }
        other => other.clone(),
    }
}

/// 还原数组元素：客户端常把「对象数组」发成「JSON 字符串数组」。
pub(crate) fn decode_json_items(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(decode_json_arg).collect()),
        other => decode_json_arg(other),
    }
}

fn encode_query(query: Option<&Value>) -> String {
    // 客户端可能把 query 对象压成 JSON 字符串，先还原再编码。
    let decoded = query.and_then(|value| match value {
        Value::String(_) => Some(decode_json_arg(value)),
        _ => None,
    });
    let Some(Value::Object(map)) = decoded.as_ref().or(query) else {
        return String::new();
    };
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    for (key, value) in map {
        match value {
            Value::Array(items) => {
                for item in items {
                    serializer.append_pair(key, &scalar_value(item));
                }
            }
            Value::Null => {}
            other => {
                serializer.append_pair(key, &scalar_value(other));
            }
        }
    }
    serializer.finish()
}

fn scalar_value(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// 进程内调用管理接口：与真实 HTTP 请求共用处理器、参数校验与权限范围。
pub(crate) async fn admin_request(
    state: &Arc<AppState>,
    method: Method,
    path: &str,
    query: Option<&Value>,
    body: Option<Value>,
) -> Result<Value, McpError> {
    let path = validate_path(path)?;
    let query = encode_query(query);
    let uri = if query.is_empty() {
        path.to_string()
    } else {
        format!("{path}?{query}")
    };
    let body_bytes = if method == Method::GET || method == Method::DELETE {
        Vec::new()
    } else {
        match body {
            Some(value) => {
                let value = decode_json_arg(&value);
                serde_json::to_vec(&value).map_err(|err| {
                    McpError::invalid_params(format!("body 无法序列化: {err}"), None)
                })?
            }
            None => Vec::new(),
        }
    };
    let request = Request::builder()
        .method(method.clone())
        .uri(&uri)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body_bytes))
        .map_err(|err| McpError::invalid_params(format!("请求构造失败: {err}"), None))?;
    let router = crate::api::build_router(state.clone());
    let response = router
        .oneshot(request)
        .await
        .map_err(|err| McpError::internal_error(format!("管理接口调用失败: {err}"), None))?;
    let status = response.status();
    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_string();
    tracing::info!(
        target: "wunder::sync",
        method = %method,
        path = %path,
        status = status.as_u16(),
        "sync mcp admin api call"
    );
    let bytes = match axum::body::to_bytes(response.into_body(), MAX_RESPONSE_BYTES).await {
        Ok(bytes) => bytes,
        Err(_) => {
            return Ok(json!({
                "status": status.as_u16(),
                "ok": status.is_success(),
                "truncated": true,
                "message": "响应体超过 1MB，请缩小查询范围或分页读取"
            }));
        }
    };
    let text = String::from_utf8_lossy(&bytes).to_string();
    let data = if text.trim().is_empty() {
        Value::Null
    } else if content_type.contains("application/json") {
        serde_json::from_str(&text).unwrap_or(Value::String(text))
    } else {
        Value::String(text)
    };
    Ok(json!({
        "status": status.as_u16(),
        "ok": status.is_success(),
        "data": data
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_path_only_allows_admin_api() {
        assert!(validate_path("/wunder/admin/user_accounts").is_ok());
        assert!(validate_path("/wunder/chat/sessions").is_err());
        assert!(validate_path("/wunder/admin/user_accounts?limit=1").is_err());
        assert!(validate_path("/wunder/admin/../chat").is_err());
        assert!(validate_path("http://example.com/wunder/admin").is_err());
    }

    #[test]
    fn encode_query_flattens_arrays() {
        let query = json!({ "unit_id": "u1", "ids": ["a", "b"], "limit": 10, "skip": null });
        let encoded = encode_query(Some(&query));
        assert_eq!(encoded, "ids=a&ids=b&limit=10&unit_id=u1");
    }

    #[test]
    fn encode_query_accepts_json_string() {
        let query = json!("{\"unit_id\":\"u1\",\"limit\":5}");
        assert_eq!(encode_query(Some(&query)), "limit=5&unit_id=u1");
    }

    #[test]
    fn decode_json_arg_parses_object_and_array_strings() {
        let body = json!("{\"servers\":[]}");
        assert_eq!(decode_json_arg(&body), json!({ "servers": [] }));
        let array = json!("[{\"name\":\"x\"}]");
        assert_eq!(decode_json_arg(&array), json!([{ "name": "x" }]));
    }

    #[test]
    fn decode_json_arg_keeps_plain_strings_and_objects() {
        assert_eq!(decode_json_arg(&json!("plain")), json!("plain"));
        assert_eq!(decode_json_arg(&json!({ "a": 1 })), json!({ "a": 1 }));
        assert_eq!(decode_json_arg(&json!("{not json")), json!("{not json"));
    }

    #[test]
    fn decode_json_items_unpacks_array_elements() {
        let items = json!(["{\"name\":\"a\"}", "{\"name\":\"b\"}", 7]);
        assert_eq!(
            decode_json_items(&items),
            json!([{ "name": "a" }, { "name": "b" }, 7])
        );
    }
}

/// 系统概览：让外部智能体先了解版本、运行形态与规模。
pub(crate) async fn system_overview(state: &Arc<AppState>) -> Result<Value, McpError> {
    let config = state.config_store.get().await;
    let store = state.user_store.clone();
    let counts = tokio::task::spawn_blocking(move || {
        let org_units = store.list_org_units().map(|units| units.len()).unwrap_or(0);
        let user_accounts = store
            .list_users(None, None, 0, 1)
            .map(|(_, total)| total)
            .unwrap_or(0);
        (org_units, user_accounts)
    })
    .await
    .unwrap_or((0, 0));
    Ok(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "profile": format!("{:?}", state.runtime_profile),
        "storage_backend": config.storage.backend,
        "sync": {
            "enabled": config.sync.enabled,
            "endpoint": "/wunder/sync/mcp"
        },
        "counts": {
            "org_units": counts.0,
            "user_accounts": counts.1,
            "preset_agents": config.user_agents.presets.len()
        }
    }))
}
