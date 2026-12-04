//! 同步接口（系统 MCP）入口：feature 关闭时给出明确提示，不做静默降级。

#[cfg(feature = "mcp")]
mod enabled {
    pub use super::super::system_mcp_impl::*;
}

#[cfg(feature = "mcp")]
pub use enabled::*;

#[cfg(not(feature = "mcp"))]
mod disabled {
    use crate::state::AppState;
    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    use axum::routing::any;
    use axum::Router;
    use serde_json::json;
    use std::sync::Arc;

    pub fn router(_state: Arc<AppState>) -> Router<Arc<AppState>> {
        Router::new().route("/wunder/sync/mcp", any(sync_disabled_handler))
    }

    pub fn tool_catalog() -> Vec<serde_json::Value> {
        Vec::new()
    }

    pub fn recent_logs(_limit: usize) -> Vec<serde_json::Value> {
        Vec::new()
    }

    async fn sync_disabled_handler() -> impl IntoResponse {
        (
            StatusCode::NOT_IMPLEMENTED,
            axum::Json(json!({
                "error": "mcp feature is disabled; rebuild with --features mcp"
            })),
        )
    }
}

#[cfg(not(feature = "mcp"))]
pub use disabled::*;
