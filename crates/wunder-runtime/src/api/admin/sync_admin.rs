//! 管理端同步接口：开启/关闭系统 MCP、轮换专用令牌并生成客户端配置。

use crate::state::AppState;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

use crate::api::errors::error_response;

pub(super) fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/wunder/admin/sync",
            get(get_sync_status).post(update_sync_status),
        )
        .route("/wunder/admin/sync/logs", get(list_sync_logs))
}

#[derive(Debug, Deserialize, Default)]
struct SyncLogQuery {
    #[serde(default)]
    limit: Option<usize>,
}

async fn list_sync_logs(Query(params): Query<SyncLogQuery>) -> Json<Value> {
    let limit = params.limit.unwrap_or(50).clamp(1, 200);
    let items = crate::system_mcp::recent_logs(limit);
    Json(json!({ "items": items }))
}

#[derive(Debug, Deserialize, Default)]
struct SyncUpdateRequest {
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    public_base_url: Option<String>,
    #[serde(default)]
    rotate_token: Option<bool>,
}

async fn get_sync_status(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, Response> {
    Ok(Json(build_status(&state, &headers).await))
}

async fn update_sync_status(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<SyncUpdateRequest>,
) -> Result<Json<Value>, Response> {
    let rotate = payload.rotate_token.unwrap_or(false);
    let enable = payload.enabled;
    let public_base_url = payload.public_base_url;
    state
        .config_store
        .update(|config| {
            if let Some(enabled) = enable {
                config.sync.enabled = enabled;
            }
            if let Some(base_url) = public_base_url.as_ref() {
                let cleaned = base_url.trim().trim_end_matches('/').to_string();
                config.sync.public_base_url = (!cleaned.is_empty()).then_some(cleaned);
            }
            let needs_token = rotate
                || config
                    .sync
                    .token
                    .as_deref()
                    .map(str::trim)
                    .unwrap_or_default()
                    .is_empty();
            if needs_token && (rotate || config.sync.enabled) {
                config.sync.token = Some(generate_token());
            }
        })
        .await
        .map_err(|err| {
            error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("保存同步接口配置失败: {err}"),
            )
        })?;
    Ok(Json(build_status(&state, &headers).await))
}

fn generate_token() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

async fn build_status(state: &Arc<AppState>, headers: &HeaderMap) -> Value {
    let config = state.config_store.get().await;
    let endpoint = format!(
        "{}/wunder/sync/mcp",
        resolve_base_url(&config, headers).trim_end_matches('/')
    );
    let token = config
        .sync
        .token
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let client_config = token.as_ref().map(|token| {
        json!({
            "mcpServers": {
                "wunder": {
                    "type": "streamable-http",
                    "url": endpoint,
                    "headers": { "Authorization": format!("Bearer {token}") }
                }
            }
        })
    });
    json!({
        "supported": crate::mcp::ENABLED,
        "enabled": config.sync.enabled,
        "path": "/wunder/sync/mcp",
        "endpoint": endpoint,
        "public_base_url": config.sync.public_base_url,
        "token": token,
        "client_config": client_config,
        "tools": crate::system_mcp::tool_catalog(),
    })
}

fn resolve_base_url(config: &crate::config::Config, headers: &HeaderMap) -> String {
    if let Some(base_url) = config
        .sync
        .public_base_url
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        return base_url.trim_end_matches('/').to_string();
    }
    let host = headers
        .get("x-forwarded-host")
        .or_else(|| headers.get(axum::http::header::HOST))
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if let Some(host) = host {
        let scheme = headers
            .get("x-forwarded-proto")
            .and_then(|value| value.to_str().ok())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or("http");
        return format!("{scheme}://{host}");
    }
    let host = if config.server.host == "0.0.0.0" || config.server.host.is_empty() {
        "127.0.0.1"
    } else {
        config.server.host.as_str()
    };
    format!("http://{host}:{}", config.server.port)
}

#[cfg(test)]
mod tests {
    use super::generate_token;

    #[test]
    fn generated_token_is_long_and_hex() {
        let token = generate_token();
        assert_eq!(token.len(), 64);
        assert!(token.chars().all(|ch| ch.is_ascii_hexdigit()));
        assert_ne!(token, generate_token());
    }
}
