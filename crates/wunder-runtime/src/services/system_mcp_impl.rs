//! 同步接口（系统 MCP）：管理员开启后，外部智能体用专用令牌维护 wunder。

use super::system_mcp_bridge::{
    admin_request, decode_json_arg, decode_json_items, record_auth, record_tool, system_overview,
};
use super::system_mcp_tools::{tool_specs, CATALOG};
use crate::state::AppState;
use axum::body::Body;
use axum::extract::State;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::Router;
use rmcp::handler::server::ServerHandler;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ErrorData as McpError, Implementation,
    JsonObject, ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig,
};
use rmcp::service::{RequestContext, RoleServer};
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::{StreamableHttpServerConfig, StreamableHttpService};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Instant;

pub(crate) const SERVER_NAME: &str = "wunder-sync";
pub(crate) const SYNC_PATH: &str = "/wunder/sync/mcp";

/// 构建系统 MCP 路由；启用状态与令牌在每次请求时读取配置，切换即时生效。
pub fn router(state: Arc<AppState>) -> Router<Arc<AppState>> {
    let service = StreamableHttpService::new(
        {
            let state = state.clone();
            move || Ok(SystemMcpServer::new(state.clone()))
        },
        Arc::new(LocalSessionManager::default()),
        // rmcp 默认只放行 localhost，会挡住局域网与反向代理接入；
        // 访问控制由下方 sync_guard 的专用令牌负责，这里关闭 Host 白名单。
        StreamableHttpServerConfig::default().disable_allowed_hosts(),
    );
    Router::new()
        .nest_service(SYNC_PATH, service)
        .layer(middleware::from_fn_with_state(state, sync_guard))
}

/// 工具名与简介，供管理端展示。
pub fn tool_catalog() -> Vec<Value> {
    tool_specs()
        .into_iter()
        .map(|tool| {
            json!({
                "name": tool.name,
                "description": tool.description.as_deref().unwrap_or_default(),
            })
        })
        .collect()
}

/// 最近活动日志，供管理端同步接口页面展示。
pub fn recent_logs(limit: usize) -> Vec<Value> {
    super::system_mcp_bridge::recent(limit)
        .into_iter()
        .filter_map(|entry| serde_json::to_value(entry).ok())
        .collect()
}

fn provided_token(headers: &HeaderMap) -> Option<String> {
    if let Some(value) = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
    {
        let trimmed = value.trim();
        if let Some(token) = trimmed
            .strip_prefix("Bearer ")
            .or_else(|| trimmed.strip_prefix("bearer "))
        {
            let token = token.trim();
            if !token.is_empty() {
                return Some(token.to_string());
            }
        }
    }
    headers
        .get("x-api-key")
        .and_then(|value| value.to_str().ok())
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

async fn sync_guard(
    State(state): State<Arc<AppState>>,
    request: Request<Body>,
    next: Next,
) -> Response {
    let config = state.config_store.get().await;
    if !config.sync.enabled {
        record_auth(404, "sync interface is disabled");
        return (
            StatusCode::NOT_FOUND,
            axum::Json(json!({ "error": "sync interface is disabled" })),
        )
            .into_response();
    }
    let expected = config
        .sync
        .token
        .as_deref()
        .map(str::trim)
        .unwrap_or_default();
    if expected.is_empty() {
        record_auth(503, "sync token is not configured");
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            axum::Json(json!({ "error": "sync token is not configured" })),
        )
            .into_response();
    }
    if provided_token(request.headers()).as_deref() != Some(expected) {
        record_auth(401, "invalid sync token");
        let mut response = (
            StatusCode::UNAUTHORIZED,
            axum::Json(json!({ "error": "invalid sync token" })),
        )
            .into_response();
        response.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            header::HeaderValue::from_static("Bearer"),
        );
        return response;
    }
    next.run(request).await
}

#[derive(Clone)]
struct SystemMcpServer {
    state: Arc<AppState>,
}

impl SystemMcpServer {
    fn new(state: Arc<AppState>) -> Self {
        Self { state }
    }

    async fn admin_call(&self, method: Method, path: &str) -> Result<Value, McpError> {
        admin_request(&self.state, method, path, None, None).await
    }
}

impl ServerHandler for SystemMcpServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(
                SERVER_NAME,
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(
                "wunder 同步接口：通过管理面工具维护组织、人员、预设智能体、工具、模型、技能、知识库与系统设置。\
                 不确定接口时先调用 admin_api_list，再调用 admin_api_call；涉及全量保存的更新请先读取当前配置。"
                    .to_string(),
            )
    }

    fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> impl std::future::Future<Output = Result<ListToolsResult, McpError>> + Send + '_ {
        async move { Ok(ListToolsResult::with_all_items(tool_specs())) }
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let empty = JsonObject::new();
        let args = request.arguments.as_ref().unwrap_or(&empty);
        let name = request.name.as_ref();
        let detail = call_detail(name, args);
        let started = Instant::now();
        let result = self.dispatch(name, args).await;
        record_tool(name, detail, result.is_ok(), started.elapsed());
        Ok(CallToolResult::structured(result?).into())
    }
}

impl SystemMcpServer {
    /// 按工具名分发，返回值写入结构化结果；错误统一交由 `call_tool` 记录。
    async fn dispatch(&self, name: &str, args: &JsonObject) -> Result<Value, McpError> {
        let value = match name {
            "system_overview" => system_overview(&self.state).await?,
            "admin_api_list" => admin_api_list(args),
            "admin_api_call" => self.admin_api_call(args).await?,
            "org_units_list" => {
                self.admin_call(Method::GET, "/wunder/admin/org_units")
                    .await?
            }
            "org_units_create" => self.org_units_create(args).await?,
            "org_units_update" => self.org_units_update(args).await?,
            "org_units_delete" => {
                let unit_id = required_str(args, "unit_id")?;
                self.admin_call(
                    Method::DELETE,
                    &format!("/wunder/admin/org_units/{unit_id}"),
                )
                .await?
            }
            "user_accounts_list" => self.user_accounts_list(args).await?,
            "user_accounts_create" => self.user_accounts_create(args).await?,
            "user_accounts_update" => self.user_accounts_update(args).await?,
            "user_accounts_delete" => {
                let user_id = required_str(args, "user_id")?;
                self.admin_call(
                    Method::DELETE,
                    &format!("/wunder/admin/user_accounts/{user_id}"),
                )
                .await?
            }
            "user_password_reset" => {
                let user_id = required_str(args, "user_id")?;
                let body = json!({ "password": required_str(args, "password")? });
                admin_request(
                    &self.state,
                    Method::POST,
                    &format!("/wunder/admin/user_accounts/{user_id}/password"),
                    None,
                    Some(body),
                )
                .await?
            }
            "preset_agents_list" => {
                self.admin_call(Method::GET, "/wunder/admin/preset_agents")
                    .await?
            }
            "preset_agents_update" => {
                let items = args
                    .get("items")
                    .filter(|value| value.is_array())
                    .map(decode_json_items)
                    .ok_or_else(|| McpError::invalid_params("缺少必填参数 items 数组", None))?;
                admin_request(
                    &self.state,
                    Method::POST,
                    "/wunder/admin/preset_agents",
                    None,
                    Some(json!({ "items": items })),
                )
                .await?
            }
            "preset_agents_sync" => {
                let mut body = JsonObject::new();
                body.insert(
                    "preset_id".to_string(),
                    Value::String(required_str(args, "preset_id")?),
                );
                copy_fields(args, &mut body, &["mode", "dry_run", "scope_unit_id"]);
                admin_request(
                    &self.state,
                    Method::POST,
                    "/wunder/admin/preset_agents/sync",
                    None,
                    Some(Value::Object(body)),
                )
                .await?
            }
            "builtin_tools_get" => self.admin_call(Method::GET, "/wunder/admin/tools").await?,
            "builtin_tools_update" => {
                let mut body = JsonObject::new();
                body.insert(
                    "enabled".to_string(),
                    args.get("enabled")
                        .filter(|value| value.is_array())
                        .cloned()
                        .ok_or_else(|| {
                            McpError::invalid_params("缺少必填参数 enabled 数组", None)
                        })?,
                );
                copy_fields(args, &mut body, &["visibility_rules"]);
                if let Some(rules) = body.get("visibility_rules").cloned() {
                    body.insert("visibility_rules".to_string(), decode_json_items(&rules));
                }
                admin_request(
                    &self.state,
                    Method::POST,
                    "/wunder/admin/tools",
                    None,
                    Some(Value::Object(body)),
                )
                .await?
            }
            "mcp_servers_get" => self.admin_call(Method::GET, "/wunder/admin/mcp").await?,
            "mcp_servers_update" => {
                let servers = args
                    .get("servers")
                    .filter(|value| value.is_array())
                    .map(decode_json_items)
                    .ok_or_else(|| McpError::invalid_params("缺少必填参数 servers 数组", None))?;
                admin_request(
                    &self.state,
                    Method::POST,
                    "/wunder/admin/mcp",
                    None,
                    Some(json!({ "servers": servers })),
                )
                .await?
            }
            "system_settings_get" => self.admin_call(Method::GET, "/wunder/admin/system").await?,
            "system_settings_update" => {
                let patch = args
                    .get("patch")
                    .map(decode_json_arg)
                    .filter(|value| value.is_object())
                    .ok_or_else(|| McpError::invalid_params("缺少必填参数 patch 对象", None))?;
                admin_request(
                    &self.state,
                    Method::POST,
                    "/wunder/admin/system",
                    None,
                    Some(patch),
                )
                .await?
            }
            "skills_list" => self.admin_call(Method::GET, "/wunder/admin/skills").await?,
            "knowledge_get" => {
                self.admin_call(Method::GET, "/wunder/admin/knowledge")
                    .await?
            }
            other => {
                return Err(McpError::invalid_params(
                    format!("未知同步接口工具: {other}"),
                    None,
                ))
            }
        };
        Ok(value)
    }
}

/// 日志里补一层可读信息：通用桥带出 method + path，其余工具只记工具名。
fn call_detail(name: &str, args: &JsonObject) -> String {
    if name != "admin_api_call" {
        return String::new();
    }
    let method = args.get("method").and_then(Value::as_str).unwrap_or("");
    let path = args.get("path").and_then(Value::as_str).unwrap_or("");
    format!("{method} {path}").trim().to_string()
}

impl SystemMcpServer {
    async fn admin_api_call(&self, args: &JsonObject) -> Result<Value, McpError> {
        let method = required_str(args, "method")?.to_uppercase();
        let method = Method::from_bytes(method.as_bytes())
            .map_err(|_| McpError::invalid_params("不支持的 method", None))?;
        if !matches!(
            method,
            Method::GET | Method::POST | Method::PATCH | Method::PUT | Method::DELETE
        ) {
            return Err(McpError::invalid_params(
                "method 仅支持 GET/POST/PATCH/PUT/DELETE",
                None,
            ));
        }
        let path = required_str(args, "path")?;
        admin_request(
            &self.state,
            method,
            &path,
            args.get("query"),
            args.get("body").cloned(),
        )
        .await
    }

    async fn org_units_create(&self, args: &JsonObject) -> Result<Value, McpError> {
        let mut body = JsonObject::new();
        body.insert(
            "name".to_string(),
            Value::String(required_str(args, "name")?),
        );
        copy_fields(args, &mut body, &["parent_id", "sort_order", "leader_ids"]);
        admin_request(
            &self.state,
            Method::POST,
            "/wunder/admin/org_units",
            None,
            Some(Value::Object(body)),
        )
        .await
    }

    async fn org_units_update(&self, args: &JsonObject) -> Result<Value, McpError> {
        let unit_id = required_str(args, "unit_id")?;
        let mut body = JsonObject::new();
        copy_fields(
            args,
            &mut body,
            &["name", "parent_id", "sort_order", "leader_ids"],
        );
        admin_request(
            &self.state,
            Method::PATCH,
            &format!("/wunder/admin/org_units/{unit_id}"),
            None,
            Some(Value::Object(body)),
        )
        .await
    }

    async fn user_accounts_list(&self, args: &JsonObject) -> Result<Value, McpError> {
        let mut query = JsonObject::new();
        copy_fields(
            args,
            &mut query,
            &["keyword", "unit_id", "offset", "limit", "activity_days"],
        );
        admin_request(
            &self.state,
            Method::GET,
            "/wunder/admin/user_accounts",
            Some(&Value::Object(query)),
            None,
        )
        .await
    }

    async fn user_accounts_create(&self, args: &JsonObject) -> Result<Value, McpError> {
        let mut body = JsonObject::new();
        body.insert(
            "username".to_string(),
            Value::String(required_str(args, "username")?),
        );
        body.insert(
            "password".to_string(),
            Value::String(required_str(args, "password")?),
        );
        copy_fields(
            args,
            &mut body,
            &["email", "unit_id", "roles", "status", "is_demo"],
        );
        admin_request(
            &self.state,
            Method::POST,
            "/wunder/admin/user_accounts",
            None,
            Some(Value::Object(body)),
        )
        .await
    }

    async fn user_accounts_update(&self, args: &JsonObject) -> Result<Value, McpError> {
        let user_id = required_str(args, "user_id")?;
        let mut body = JsonObject::new();
        copy_fields(
            args,
            &mut body,
            &["email", "status", "unit_id", "roles", "quota_balance"],
        );
        admin_request(
            &self.state,
            Method::PATCH,
            &format!("/wunder/admin/user_accounts/{user_id}"),
            None,
            Some(Value::Object(body)),
        )
        .await
    }
}

fn required_str(args: &JsonObject, key: &str) -> Result<String, McpError> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .ok_or_else(|| McpError::invalid_params(format!("缺少必填参数 {key}"), None))
}

fn copy_fields(args: &JsonObject, target: &mut JsonObject, keys: &[&str]) {
    for key in keys {
        if let Some(value) = args.get(*key) {
            target.insert((*key).to_string(), value.clone());
        }
    }
}

fn admin_api_list(args: &JsonObject) -> Value {
    let keyword = args
        .get("keyword")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_lowercase();
    let items = CATALOG
        .iter()
        .filter(|entry| {
            keyword.is_empty()
                || entry.group.to_lowercase().contains(&keyword)
                || entry.path.to_lowercase().contains(&keyword)
                || entry.summary.to_lowercase().contains(&keyword)
        })
        .map(|entry| {
            json!({
                "group": entry.group,
                "methods": entry.methods,
                "path": entry.path,
                "summary": entry.summary
            })
        })
        .collect::<Vec<_>>();
    json!({
        "count": items.len(),
        "items": items,
        "note": "admin_api_call 可调用任意 /wunder/admin/** 接口；{param} 为路径占位符，请替换为实际值"
    })
}
