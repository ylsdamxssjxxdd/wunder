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
use std::collections::{HashMap, HashSet};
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
        // route_layer 只包裹已注册路由，避免把默认 fallback 也套上令牌校验：
        // 否则任意未知路径都会返回 401 invalid sync token 而不是 404。
        .route_layer(middleware::from_fn_with_state(state, sync_guard))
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
                let mut value = self
                    .admin_call(Method::GET, "/wunder/admin/org_units")
                    .await?;
                trim_org_units(
                    &mut value,
                    arg_flag(args, "include_tree"),
                    arg_flag(args, "include_meta"),
                );
                value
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
            "preset_agents_update" => self.preset_agents_update(args).await?,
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
            "builtin_tools_get" => {
                let mut value = self.admin_call(Method::GET, "/wunder/admin/tools").await?;
                slim_tools_payload(&mut value, arg_flag(args, "full"));
                value
            }
            "builtin_tools_update" => {
                let mut value = self.builtin_tools_update(args).await?;
                slim_tools_payload(&mut value, arg_flag(args, "full"));
                value
            }
            "mcp_servers_get" => self.admin_call(Method::GET, "/wunder/admin/mcp").await?,
            "mcp_servers_update" => self.mcp_servers_update(args).await?,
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
        let mut value = admin_request(
            &self.state,
            method.clone(),
            &path,
            args.get("query"),
            args.get("body").cloned(),
        )
        .await?;
        trim_admin_call_response(&method, &path, args, &mut value);
        Ok(value)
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

    /// 默认合并：未传字段沿用现有值、未提及的预设保留；mode=replace 才是全量覆盖。
    async fn preset_agents_update(&self, args: &JsonObject) -> Result<Value, McpError> {
        let incoming = args
            .get("items")
            .filter(|value| value.is_array())
            .map(decode_json_items)
            .and_then(|value| match value {
                Value::Array(items) => Some(items),
                _ => None,
            })
            .ok_or_else(|| McpError::invalid_params("缺少必填参数 items 数组", None))?;
        let replace = args
            .get("mode")
            .and_then(Value::as_str)
            .is_some_and(|mode| mode.eq_ignore_ascii_case("replace"));
        let items = if replace {
            incoming
        } else {
            self.merge_preset_items(incoming).await?
        };
        admin_request(
            &self.state,
            Method::POST,
            "/wunder/admin/preset_agents",
            None,
            Some(json!({ "items": items })),
        )
        .await
    }

    async fn merge_preset_items(&self, incoming: Vec<Value>) -> Result<Vec<Value>, McpError> {
        let mut current = self
            .admin_call(Method::GET, "/wunder/admin/preset_agents")
            .await?;
        let existing = payload_object(&mut current)
            .and_then(|data| data.get("items"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            // 默认智能体由用户记录维护，不参与预设批量保存
            .filter(|item| {
                !item
                    .get("is_default_agent")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
            })
            .collect::<Vec<_>>();
        let mut pending_by_id = HashMap::new();
        let mut pending_by_name = HashMap::new();
        for item in incoming {
            if let Some(id) = preset_id_of(&item) {
                pending_by_id.insert(id.to_string(), item);
            } else if let Some(name) = preset_name_of(&item) {
                pending_by_name.insert(name.to_string(), item);
            }
        }
        let mut merged =
            Vec::with_capacity(existing.len() + pending_by_id.len() + pending_by_name.len());
        for item in existing {
            let id = preset_id_of(&item).unwrap_or_default();
            let name = preset_name_of(&item).unwrap_or_default();
            let matched = (!id.is_empty())
                .then(|| pending_by_id.remove(id))
                .flatten()
                .or_else(|| pending_by_name.remove(name));
            match matched {
                Some(mut incoming_item) => {
                    merge_missing_fields(&mut incoming_item, &item, PRESET_MERGE_FIELDS);
                    merged.push(incoming_item);
                }
                None => merged.push(item),
            }
        }
        merged.extend(pending_by_id.into_values());
        merged.extend(pending_by_name.into_values());
        Ok(merged)
    }

    /// 默认合并：未传字段沿用现有值、未提及的服务器保留；mode=replace 才是全量覆盖。
    async fn mcp_servers_update(&self, args: &JsonObject) -> Result<Value, McpError> {
        let incoming = args
            .get("servers")
            .filter(|value| value.is_array())
            .map(decode_json_items)
            .and_then(|value| match value {
                Value::Array(items) => Some(items),
                _ => None,
            })
            .ok_or_else(|| McpError::invalid_params("缺少必填参数 servers 数组", None))?;
        let replace = args
            .get("mode")
            .and_then(Value::as_str)
            .is_some_and(|mode| mode.eq_ignore_ascii_case("replace"));
        let servers = if replace {
            incoming
        } else {
            self.merge_mcp_servers(incoming).await?
        };
        admin_request(
            &self.state,
            Method::POST,
            "/wunder/admin/mcp",
            None,
            Some(json!({ "servers": servers })),
        )
        .await
    }

    async fn merge_mcp_servers(&self, incoming: Vec<Value>) -> Result<Vec<Value>, McpError> {
        let mut current = self.admin_call(Method::GET, "/wunder/admin/mcp").await?;
        let existing = payload_object(&mut current)
            .and_then(|data| data.get("servers"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut pending = incoming
            .into_iter()
            .filter_map(|item| {
                let name = item.get("name").and_then(Value::as_str)?.trim();
                (!name.is_empty()).then_some((name.to_string(), item))
            })
            .collect::<HashMap<_, _>>();
        let mut merged = Vec::with_capacity(existing.len() + pending.len());
        for item in existing {
            let name = item
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            match pending.remove(&name) {
                Some(mut incoming_item) => {
                    merge_missing_fields(&mut incoming_item, &item, MCP_MERGE_FIELDS);
                    merged.push(incoming_item);
                }
                None => merged.push(item),
            }
        }
        merged.extend(pending.into_values());
        Ok(merged)
    }

    /// enabled 为完整列表；只给 enable/disable 时在当前启用集合上增量调整。
    async fn builtin_tools_update(&self, args: &JsonObject) -> Result<Value, McpError> {
        let incremental = args.get("enabled").is_none();
        let mut enabled = match args.get("enabled") {
            Some(Value::Array(items)) => items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect::<Vec<_>>(),
            Some(_) => return Err(McpError::invalid_params("enabled 必须是字符串数组", None)),
            None => {
                if args.get("enable").is_none() && args.get("disable").is_none() {
                    return Err(McpError::invalid_params(
                        "缺少 enabled 数组；增量调整请提供 enable 或 disable",
                        None,
                    ));
                }
                let mut current = self.admin_call(Method::GET, "/wunder/admin/tools").await?;
                payload_object(&mut current)
                    .and_then(|data| data.get("enabled"))
                    .and_then(Value::as_array)
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default()
            }
        };
        if incremental {
            if let Some(disable) = args.get("disable").and_then(Value::as_array) {
                let removed = disable
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<HashSet<_>>();
                enabled.retain(|name| !removed.contains(name.as_str()));
            }
            if let Some(enable) = args.get("enable").and_then(Value::as_array) {
                for name in enable.iter().filter_map(Value::as_str) {
                    if !enabled.iter().any(|existing| existing == name) {
                        enabled.push(name.to_string());
                    }
                }
            }
        }
        let mut body = JsonObject::new();
        body.insert("enabled".to_string(), json!(enabled));
        if let Some(rules) = args.get("visibility_rules") {
            body.insert("visibility_rules".to_string(), decode_json_items(rules));
        }
        admin_request(
            &self.state,
            Method::POST,
            "/wunder/admin/tools",
            None,
            Some(Value::Object(body)),
        )
        .await
    }
}

const PRESET_MERGE_FIELDS: &[&str] = &[
    "preset_id",
    "description",
    "system_prompt",
    "preview_skill",
    "model_name",
    "icon",
    "icon_name",
    "icon_color",
    "tool_names",
    "declared_tool_names",
    "declared_skill_names",
    "visible_unit_ids",
    "preset_questions",
    "approval_mode",
    "status",
    "customizable",
];

const MCP_MERGE_FIELDS: &[&str] = &[
    "endpoint",
    "allow_tools",
    "packaged",
    "enabled",
    "transport",
    "description",
    "display_name",
    "headers",
    "auth",
    "tool_specs",
];

fn preset_id_of(item: &Value) -> Option<&str> {
    item.get("preset_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn preset_name_of(item: &Value) -> Option<&str> {
    item.get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn merge_missing_fields(target: &mut Value, source: &Value, fields: &[&str]) {
    let (Some(target), Some(source)) = (target.as_object_mut(), source.as_object()) else {
        return;
    };
    for field in fields {
        if target.contains_key(*field) {
            continue;
        }
        if let Some(value) = source.get(*field) {
            target.insert((*field).to_string(), value.clone());
        }
    }
}

fn arg_flag(args: &JsonObject, key: &str) -> bool {
    args.get(key).and_then(Value::as_bool).unwrap_or(false)
}

/// 通用桥也接受把开关放在 query 里，避免模型按 REST 习惯传参时绕过精简。
fn arg_or_query_flag(args: &JsonObject, key: &str) -> bool {
    if arg_flag(args, key) {
        return true;
    }
    args.get("query")
        .and_then(Value::as_object)
        .and_then(|query| query.get(key))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// 通用桥按接口做同样的精简：模型绕过专用工具直接调重接口时，上下文不会被灌满。
fn trim_admin_call_response(method: &Method, path: &str, args: &JsonObject, value: &mut Value) {
    let path = path.trim_end_matches('/');
    if *method == Method::GET && path == "/wunder/admin/org_units" {
        let include_tree = arg_or_query_flag(args, "include_tree");
        let include_meta = arg_or_query_flag(args, "include_meta");
        if include_tree && include_meta || payload_object(value).is_none() {
            return;
        }
        trim_org_units(value, include_tree, include_meta);
        mark_trimmed(
            value,
            "组织架构已精简：include_tree=true 返回树形结构，include_meta=true 返回路径与时间戳",
        );
        return;
    }
    if path == "/wunder/admin/tools" && !arg_flag(args, "full") {
        if payload_object(value).is_none() {
            return;
        }
        slim_tools_payload(value, false);
        mark_trimmed(
            value,
            "工具目录已精简：full=true 返回含 input_schema 的完整目录",
        );
    }
}

fn mark_trimmed(value: &mut Value, hint: &str) {
    let Some(object) = value.as_object_mut() else {
        return;
    };
    object.insert("slimmed".to_string(), Value::Bool(true));
    object.insert("hint".to_string(), Value::String(hint.to_string()));
}

/// 管理接口的响应体可能再包一层 `data`（如组织架构），统一取出真正承载字段的对象。
fn payload_object(value: &mut Value) -> Option<&mut serde_json::Map<String, Value>> {
    let mut object = value.as_object_mut()?;
    while object.get("data").is_some_and(Value::is_object) {
        object = object.get_mut("data")?.as_object_mut()?;
    }
    Some(object)
}

/// 组织架构默认去掉树形副本与时间戳等展示字段，需要时显式打开。
fn trim_org_units(value: &mut Value, include_tree: bool, include_meta: bool) {
    let Some(data) = payload_object(value) else {
        return;
    };
    if !include_tree {
        data.remove("tree");
    }
    if include_meta {
        return;
    }
    let Some(items) = data.get_mut("items").and_then(Value::as_array_mut) else {
        return;
    };
    for item in items {
        if let Some(object) = item.as_object_mut() {
            for key in ["level", "path", "path_name", "created_at", "updated_at"] {
                object.remove(key);
            }
        }
    }
}

/// 内置工具目录默认去掉 input_schema 并截断描述，避免每次返回几十 KB。
fn slim_tools_payload(value: &mut Value, full: bool) {
    if full {
        return;
    }
    let Some(data) = payload_object(value) else {
        return;
    };
    if let Some(tools) = data.get_mut("tools").and_then(Value::as_array_mut) {
        for tool in tools.iter_mut() {
            let Some(object) = tool.as_object_mut() else {
                continue;
            };
            object.remove("input_schema");
            if let Some(description) = object.get("description").and_then(Value::as_str) {
                object.insert(
                    "description".to_string(),
                    Value::String(truncate_text(description, 200)),
                );
            }
        }
    }
    let tool_count = data
        .get("tools")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    data.insert("tool_count".to_string(), json!(tool_count));
    data.insert(
        "hint".to_string(),
        Value::String(
            "已省略 input_schema；需要完整目录时传 full=true（专用工具与 admin_api_call 均支持）"
                .to_string(),
        ),
    );
}

fn truncate_text(text: &str, max_chars: usize) -> String {
    let mut output = String::new();
    for (index, ch) in text.chars().enumerate() {
        if index >= max_chars {
            output.push('…');
            break;
        }
        output.push(ch);
    }
    output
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_missing_fields_keeps_provided_values() {
        let mut incoming = json!({"name": "a", "model_name": "new"});
        let existing = json!({
            "name": "a",
            "preset_id": "p1",
            "model_name": "old",
            "tool_names": ["x"],
            "bound_users": 3
        });
        merge_missing_fields(&mut incoming, &existing, PRESET_MERGE_FIELDS);
        assert_eq!(incoming["model_name"], "new");
        assert_eq!(incoming["preset_id"], "p1");
        assert_eq!(incoming["tool_names"][0], "x");
        assert!(incoming.get("bound_users").is_none());
    }

    #[test]
    fn preset_identity_helpers_trim_values() {
        let item = json!({"preset_id": " p1 ", "name": "a"});
        assert_eq!(preset_id_of(&item), Some("p1"));
        assert_eq!(preset_name_of(&item), Some("a"));
        assert_eq!(preset_id_of(&json!({"preset_id": "  "})), None);
        assert_eq!(preset_name_of(&json!({})), None);
    }

    #[test]
    fn trim_org_units_drops_tree_and_meta() {
        let mut value = json!({
            "status": 200,
            "ok": true,
            "data": {
                "data": {
                    "items": [{"unit_id": "u1", "name": "n", "path": "/", "level": 1}],
                    "tree": [{"unit_id": "u1"}]
                }
            }
        });
        trim_org_units(&mut value, false, false);
        assert!(value["data"]["data"].get("tree").is_none());
        assert!(value["data"]["data"]["items"][0].get("path").is_none());
        assert_eq!(value["data"]["data"]["items"][0]["unit_id"], "u1");
    }

    #[test]
    fn slim_tools_payload_strips_schema_and_truncates() {
        let mut value = json!({
            "status": 200,
            "data": {
                "enabled": ["读取文件"],
                "tools": [{
                    "name": "读取文件",
                    "description": "x".repeat(300),
                    "input_schema": {"type": "object"}
                }]
            }
        });
        slim_tools_payload(&mut value, false);
        assert!(value["data"]["tools"][0].get("input_schema").is_none());
        assert_eq!(value["data"]["tool_count"], 1);
        let description = value["data"]["tools"][0]["description"].as_str().unwrap();
        assert_eq!(description.chars().count(), 201);
    }

    #[test]
    fn admin_call_bridge_slims_org_units_and_honors_query_flags() {
        let mut args = JsonObject::new();
        let mut value = json!({
            "status": 200,
            "ok": true,
            "data": {
                "data": {
                    "items": [{"unit_id": "u1", "name": "n", "path": "/", "level": 1}],
                    "tree": [{"unit_id": "u1"}]
                }
            }
        });
        trim_admin_call_response(&Method::GET, "/wunder/admin/org_units/", &args, &mut value);
        assert!(value["data"]["data"].get("tree").is_none());
        assert!(value["data"]["data"]["items"][0].get("path").is_none());
        assert_eq!(value["slimmed"], true);

        args.insert("query".to_string(), json!({"include_tree": true}));
        let mut value = json!({
            "status": 200,
            "ok": true,
            "data": {
                "data": {
                    "items": [{"unit_id": "u1", "path": "/"}],
                    "tree": [{"unit_id": "u1"}]
                }
            }
        });
        trim_admin_call_response(&Method::GET, "/wunder/admin/org_units", &args, &mut value);
        assert!(value["data"]["data"].get("tree").is_some());
        assert!(value["data"]["data"]["items"][0].get("path").is_none());
    }

    #[test]
    fn admin_call_bridge_slims_tools_unless_full() {
        let payload = || {
            json!({
                "status": 200,
                "ok": true,
                "data": {
                    "enabled": ["读取文件"],
                    "tools": [{
                        "name": "读取文件",
                        "description": "x".repeat(300),
                        "input_schema": {"type": "object"}
                    }]
                }
            })
        };
        let args = JsonObject::new();
        let mut value = payload();
        trim_admin_call_response(&Method::POST, "/wunder/admin/tools", &args, &mut value);
        assert!(value["data"]["tools"][0].get("input_schema").is_none());
        assert_eq!(value["slimmed"], true);

        let mut args = JsonObject::new();
        args.insert("full".to_string(), json!(true));
        let mut value = payload();
        trim_admin_call_response(&Method::POST, "/wunder/admin/tools", &args, &mut value);
        assert!(value["data"]["tools"][0].get("input_schema").is_some());
        assert!(value.get("slimmed").is_none());
    }
}
