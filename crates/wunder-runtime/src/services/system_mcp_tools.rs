//! 同步接口（系统 MCP）的工具清单与可调用管理接口目录。

use rmcp::model::{JsonObject, Tool};
use serde_json::{json, Value};
use std::borrow::Cow;
use std::sync::Arc;

pub(crate) struct CatalogEntry {
    pub group: &'static str,
    pub methods: &'static str,
    pub path: &'static str,
    pub summary: &'static str,
}

/// 管理面接口目录，供 `admin_api_list` 检索；`admin_api_call` 可调用任意
/// `/wunder/admin/**` 接口，不要求出现在本目录中。
pub(crate) const CATALOG: &[CatalogEntry] = &[
    CatalogEntry {
        group: "组织",
        methods: "GET,POST",
        path: "/wunder/admin/org_units",
        summary: "组织架构列表；POST 保存完整组织单元列表",
    },
    CatalogEntry {
        group: "组织",
        methods: "PATCH,DELETE",
        path: "/wunder/admin/org_units/{unit_id}",
        summary: "更新或删除组织单元",
    },
    CatalogEntry {
        group: "组织",
        methods: "POST",
        path: "/wunder/admin/org_units/import",
        summary: "按树形结构导入组织架构",
    },
    CatalogEntry {
        group: "人员",
        methods: "GET,POST",
        path: "/wunder/admin/user_accounts",
        summary: "用户列表（keyword/unit_id/offset/limit/activity_days）；POST 创建用户",
    },
    CatalogEntry {
        group: "人员",
        methods: "PATCH,DELETE",
        path: "/wunder/admin/user_accounts/{user_id}",
        summary: "更新或删除用户",
    },
    CatalogEntry {
        group: "人员",
        methods: "POST",
        path: "/wunder/admin/user_accounts/{user_id}/password",
        summary: "重置用户密码",
    },
    CatalogEntry {
        group: "人员",
        methods: "POST",
        path: "/wunder/admin/user_accounts/{user_id}/logout",
        summary: "强制用户下线",
    },
    CatalogEntry {
        group: "人员",
        methods: "POST",
        path: "/wunder/admin/user_accounts/{user_id}/quota_adjustment",
        summary: "调整用户额度（action/amount）",
    },
    CatalogEntry {
        group: "人员",
        methods: "POST",
        path: "/wunder/admin/user_accounts/{user_id}/login_token",
        summary: "生成用户代登录链接",
    },
    CatalogEntry {
        group: "人员",
        methods: "GET,PUT",
        path: "/wunder/admin/user_accounts/{user_id}/tool_access",
        summary: "查询或设置用户可用工具",
    },
    CatalogEntry {
        group: "人员",
        methods: "GET,PUT",
        path: "/wunder/admin/user_accounts/{user_id}/agent_access",
        summary: "查询或设置用户可用智能体",
    },
    CatalogEntry {
        group: "预设智能体",
        methods: "GET,POST",
        path: "/wunder/admin/preset_agents",
        summary: "预设智能体列表；POST 全量保存预设列表",
    },
    CatalogEntry {
        group: "预设智能体",
        methods: "POST",
        path: "/wunder/admin/preset_agents/sync",
        summary: "把预设同步到用户（preset_id/mode/dry_run/scope_unit_id）",
    },
    CatalogEntry {
        group: "预设智能体",
        methods: "GET,POST",
        path: "/wunder/admin/preset_agents/bindings",
        summary: "预设与组织单元绑定关系",
    },
    CatalogEntry {
        group: "预设智能体",
        methods: "GET",
        path: "/wunder/admin/preset_agents/{preset_id}/worker_card",
        summary: "查看预设智能体的工作卡片",
    },
    CatalogEntry {
        group: "工具",
        methods: "GET,POST",
        path: "/wunder/admin/tools",
        summary: "内置工具开关与可见范围；POST 全量保存",
    },
    CatalogEntry {
        group: "工具",
        methods: "GET,POST",
        path: "/wunder/admin/mcp",
        summary: "外部 MCP 服务器配置；POST 全量保存 servers",
    },
    CatalogEntry {
        group: "工具",
        methods: "POST",
        path: "/wunder/admin/mcp/tools",
        summary: "探测外部 MCP 服务器的工具清单",
    },
    CatalogEntry {
        group: "工具",
        methods: "POST",
        path: "/wunder/admin/mcp/tools/call",
        summary: "直接调用外部 MCP 工具",
    },
    CatalogEntry {
        group: "工具",
        methods: "GET,POST",
        path: "/wunder/admin/lsp",
        summary: "LSP 服务器配置",
    },
    CatalogEntry {
        group: "模型",
        methods: "GET,POST",
        path: "/wunder/admin/llm",
        summary: "模型服务配置；POST 保存",
    },
    CatalogEntry {
        group: "模型",
        methods: "POST",
        path: "/wunder/admin/llm/models",
        summary: "拉取模型列表",
    },
    CatalogEntry {
        group: "模型",
        methods: "POST",
        path: "/wunder/admin/llm/context_window",
        summary: "设置模型上下文窗口",
    },
    CatalogEntry {
        group: "技能",
        methods: "GET,POST,DELETE",
        path: "/wunder/admin/skills",
        summary: "技能列表；POST 启用技能；DELETE 删除技能",
    },
    CatalogEntry {
        group: "技能",
        methods: "GET",
        path: "/wunder/admin/skills/content",
        summary: "读取技能内容（name）",
    },
    CatalogEntry {
        group: "技能",
        methods: "GET",
        path: "/wunder/admin/skills/files",
        summary: "列出技能目录文件",
    },
    CatalogEntry {
        group: "技能",
        methods: "GET,PUT,DELETE",
        path: "/wunder/admin/skills/file",
        summary: "读取、写入或删除技能文件",
    },
    CatalogEntry {
        group: "技能",
        methods: "POST",
        path: "/wunder/admin/skills/batch",
        summary: "批量启用或停用技能",
    },
    CatalogEntry {
        group: "知识库",
        methods: "GET,POST",
        path: "/wunder/admin/knowledge",
        summary: "知识库配置；POST 保存",
    },
    CatalogEntry {
        group: "知识库",
        methods: "GET,DELETE",
        path: "/wunder/admin/knowledge/doc",
        summary: "知识文档详情与删除",
    },
    CatalogEntry {
        group: "知识库",
        methods: "GET,PUT,DELETE",
        path: "/wunder/admin/knowledge/file",
        summary: "知识库文件读取、写入与删除",
    },
    CatalogEntry {
        group: "知识库",
        methods: "POST",
        path: "/wunder/admin/knowledge/refresh",
        summary: "刷新知识库索引",
    },
    CatalogEntry {
        group: "知识库",
        methods: "POST",
        path: "/wunder/admin/knowledge/reindex",
        summary: "重建知识库索引",
    },
    CatalogEntry {
        group: "线程",
        methods: "GET",
        path: "/wunder/admin/users",
        summary: "按用户汇总在线线程、历史会话与额度消耗",
    },
    CatalogEntry {
        group: "线程",
        methods: "GET",
        path: "/wunder/admin/users/{user_id}/sessions",
        summary: "查看指定用户的会话",
    },
    CatalogEntry {
        group: "监控",
        methods: "GET",
        path: "/wunder/admin/monitor",
        summary: "实时会话监控列表",
    },
    CatalogEntry {
        group: "监控",
        methods: "GET,DELETE",
        path: "/wunder/admin/monitor/{session_id}",
        summary: "会话详情或删除会话",
    },
    CatalogEntry {
        group: "监控",
        methods: "POST",
        path: "/wunder/admin/monitor/{session_id}/cancel",
        summary: "取消正在运行的会话",
    },
    CatalogEntry {
        group: "监控",
        methods: "POST",
        path: "/wunder/admin/monitor/{session_id}/priority",
        summary: "调整会话排队优先级",
    },
    CatalogEntry {
        group: "监控",
        methods: "GET",
        path: "/wunder/admin/monitor/tool_usage",
        summary: "工具调用统计",
    },
    CatalogEntry {
        group: "系统",
        methods: "GET,POST",
        path: "/wunder/admin/system",
        summary:
            "系统设置（server/security/observability/cors/onlyoffice/drawio/ragflow/firecrawl）",
    },
    CatalogEntry {
        group: "系统",
        methods: "GET,POST",
        path: "/wunder/admin/server",
        summary: "服务端监听与访问地址",
    },
    CatalogEntry {
        group: "系统",
        methods: "GET",
        path: "/wunder/admin/security",
        summary: "安全设置与 API Key 状态",
    },
    CatalogEntry {
        group: "系统",
        methods: "GET,POST",
        path: "/wunder/admin/announcement",
        summary: "系统消息",
    },
    CatalogEntry {
        group: "系统",
        methods: "GET",
        path: "/wunder/admin/updates",
        summary: "在线更新状态",
    },
    CatalogEntry {
        group: "系统",
        methods: "POST",
        path: "/wunder/admin/updates/manifest",
        summary: "上传或设置更新清单",
    },
    CatalogEntry {
        group: "系统",
        methods: "POST,DELETE",
        path: "/wunder/admin/updates/packages",
        summary: "管理更新包",
    },
    CatalogEntry {
        group: "系统",
        methods: "GET",
        path: "/wunder/admin/runtime_metrics",
        summary: "运行时指标",
    },
    CatalogEntry {
        group: "渠道",
        methods: "GET",
        path: "/wunder/admin/channels/accounts",
        summary: "渠道账号列表",
    },
    CatalogEntry {
        group: "渠道",
        methods: "GET",
        path: "/wunder/admin/channels/bindings",
        summary: "渠道绑定关系",
    },
    CatalogEntry {
        group: "渠道",
        methods: "GET",
        path: "/wunder/admin/gateway/status",
        summary: "网关状态",
    },
    CatalogEntry {
        group: "渠道",
        methods: "POST",
        path: "/wunder/admin/gateway/invoke",
        summary: "通过网关调用节点",
    },
    CatalogEntry {
        group: "其他",
        methods: "GET,POST",
        path: "/wunder/admin/external_links",
        summary: "外部链接配置",
    },
    CatalogEntry {
        group: "其他",
        methods: "GET,POST",
        path: "/wunder/admin/memory",
        summary: "长期记忆管理",
    },
    CatalogEntry {
        group: "其他",
        methods: "GET,POST",
        path: "/wunder/admin/prompt_templates",
        summary: "提示词模板管理",
    },
    CatalogEntry {
        group: "其他",
        methods: "GET,POST",
        path: "/wunder/admin/companions",
        summary: "桌面伙伴配置",
    },
];

fn schema(value: Value) -> Arc<JsonObject> {
    Arc::new(serde_json::from_value(value).unwrap_or_default())
}

fn tool(name: &'static str, description: &'static str, input_schema: Value) -> Tool {
    Tool::new(
        Cow::Borrowed(name),
        Cow::Borrowed(description),
        schema(input_schema),
    )
}

pub(crate) fn tool_specs() -> Vec<Tool> {
    vec![
        tool(
            "system_overview",
            "查看 wunder 版本、运行形态、存储后端以及组织、人员、预设智能体的数量，先了解系统现状。",
            json!({ "type": "object", "properties": {} }),
        ),
        tool(
            "admin_api_list",
            "检索 wunder 管理面可用接口（按分组、方法、路径、说明）。不确定用什么接口时先调用它，再用 admin_api_call 执行。",
            json!({
                "type": "object",
                "properties": {
                    "keyword": { "type": "string", "description": "按分组、路径或说明过滤，留空返回全部" }
                }
            }),
        ),
        tool(
            "admin_api_call",
            "调用任意 /wunder/admin/** 管理接口，覆盖组织、人员、预设智能体、工具、模型、技能、知识库、线程、系统设置等。GET 用 query 传参，POST/PATCH/PUT 用 body 传 JSON；DELETE 直接给 path。返回 status 与 data。不支持 multipart 上传接口。",
            json!({
                "type": "object",
                "properties": {
                    "method": {
                        "type": "string",
                        "enum": ["GET", "POST", "PATCH", "PUT", "DELETE"],
                        "description": "HTTP 方法"
                    },
                    "path": {
                        "type": "string",
                        "description": "以 /wunder/admin/ 开头的接口路径，例如 /wunder/admin/user_accounts"
                    },
                    "query": {
                        "type": "object",
                        "description": "查询参数对象，值可为字符串、数字、布尔或数组"
                    },
                    "body": {
                        "anyOf": [{ "type": "object" }, { "type": "array" }],
                        "description": "JSON 请求体；对象接口传对象，数组接口直接传数组。部分客户端只能传 JSON 字符串，服务端会自动解析"
                    }
                },
                "required": ["method", "path"]
            }),
        ),
        tool(
            "org_units_list",
            "列出组织架构。默认只返回扁平 items（去掉树形副本与路径、时间戳）；需要树结构或完整字段时显式打开。",
            json!({
                "type": "object",
                "properties": {
                    "include_tree": { "type": "boolean", "description": "同时返回 tree 树形结构，默认 false" },
                    "include_meta": { "type": "boolean", "description": "保留 path、path_name、level 与时间戳，默认 false" }
                }
            }),
        ),
        tool(
            "org_units_create",
            "创建组织单元。parent_id 留空表示根节点，leader_ids 为负责人用户 ID 列表。",
            json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string" },
                    "parent_id": { "type": "string" },
                    "sort_order": { "type": "integer" },
                    "leader_ids": { "type": "array", "items": { "type": "string" } }
                },
                "required": ["name"]
            }),
        ),
        tool(
            "org_units_update",
            "更新组织单元名称、上级、排序或负责人。",
            json!({
                "type": "object",
                "properties": {
                    "unit_id": { "type": "string" },
                    "name": { "type": "string" },
                    "parent_id": { "type": "string" },
                    "sort_order": { "type": "integer" },
                    "leader_ids": { "type": "array", "items": { "type": "string" } }
                },
                "required": ["unit_id"]
            }),
        ),
        tool(
            "org_units_delete",
            "删除组织单元。请先确认其下没有用户或子单元。",
            json!({
                "type": "object",
                "properties": { "unit_id": { "type": "string" } },
                "required": ["unit_id"]
            }),
        ),
        tool(
            "user_accounts_list",
            "查询用户列表，支持关键词、组织单元过滤与分页。",
            json!({
                "type": "object",
                "properties": {
                    "keyword": { "type": "string" },
                    "unit_id": { "type": "string" },
                    "offset": { "type": "integer" },
                    "limit": { "type": "integer" },
                    "activity_days": { "type": "integer" }
                }
            }),
        ),
        tool(
            "user_accounts_create",
            "创建用户账号。roles 常见值：user、admin。",
            json!({
                "type": "object",
                "properties": {
                    "username": { "type": "string" },
                    "password": { "type": "string" },
                    "email": { "type": "string" },
                    "unit_id": { "type": "string" },
                    "roles": { "type": "array", "items": { "type": "string" } },
                    "status": { "type": "string" },
                    "is_demo": { "type": "boolean" }
                },
                "required": ["username", "password"]
            }),
        ),
        tool(
            "user_accounts_update",
            "更新用户邮箱、状态、组织单元、角色或额度余额。",
            json!({
                "type": "object",
                "properties": {
                    "user_id": { "type": "string" },
                    "email": { "type": "string" },
                    "status": { "type": "string" },
                    "unit_id": { "type": "string" },
                    "roles": { "type": "array", "items": { "type": "string" } },
                    "quota_balance": { "type": "integer" }
                },
                "required": ["user_id"]
            }),
        ),
        tool(
            "user_accounts_delete",
            "删除用户账号及其会话数据，高危操作。",
            json!({
                "type": "object",
                "properties": { "user_id": { "type": "string" } },
                "required": ["user_id"]
            }),
        ),
        tool(
            "user_password_reset",
            "重置用户密码。",
            json!({
                "type": "object",
                "properties": {
                    "user_id": { "type": "string" },
                    "password": { "type": "string" }
                },
                "required": ["user_id", "password"]
            }),
        ),
        tool(
            "preset_agents_list",
            "列出预设智能体及其配置。",
            json!({ "type": "object", "properties": {} }),
        ),
        tool(
            "preset_agents_update",
            "保存预设智能体。默认 mode=merge：按 preset_id（或 name）合并，未传字段沿用原值、未提及的预设保留；mode=replace 才是全量覆盖并移除未包含项。",
            json!({
                "type": "object",
                "properties": {
                    "items": {
                        "type": "array",
                        "items": { "type": "object", "additionalProperties": true },
                        "description": "预设数组；每项至少包含 name，可带 preset_id、description、system_prompt、model_name、tool_names、visible_unit_ids 等"
                    },
                    "mode": { "type": "string", "enum": ["merge", "replace"], "description": "默认 merge" }
                },
                "required": ["items"]
            }),
        ),
        tool(
            "preset_agents_sync",
            "把预设智能体同步到用户。mode=safe 保留用户改动，force 强制覆盖；dry_run 只预演。",
            json!({
                "type": "object",
                "properties": {
                    "preset_id": { "type": "string" },
                    "mode": { "type": "string", "enum": ["safe", "force"] },
                    "dry_run": { "type": "boolean" },
                    "scope_unit_id": { "type": "string" }
                },
                "required": ["preset_id"]
            }),
        ),
        tool(
            "builtin_tools_get",
            "查看内置工具启用列表与可见范围规则。默认省略 input_schema、截断描述；需要完整目录时传 full=true。",
            json!({
                "type": "object",
                "properties": {
                    "full": { "type": "boolean", "description": "返回完整工具目录（含 input_schema），默认 false" }
                }
            }),
        ),
        tool(
            "builtin_tools_update",
            "调整内置工具。传 enabled 数组表示完整替换；只传 enable/disable 表示在当前启用集合上增量增减。不传 visibility_rules 时保留原有规则。",
            json!({
                "type": "object",
                "properties": {
                    "enabled": { "type": "array", "items": { "type": "string" }, "description": "完整启用列表；与 enable/disable 二选一" },
                    "enable": { "type": "array", "items": { "type": "string" }, "description": "增量启用的工具名" },
                    "disable": { "type": "array", "items": { "type": "string" }, "description": "增量停用的工具名" },
                    "visibility_rules": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "name": { "type": "string" },
                                "visible_unit_ids": { "type": "array", "items": { "type": "string" } }
                            },
                            "required": ["name"]
                        }
                    },
                    "full": { "type": "boolean", "description": "响应返回完整工具目录，默认只返回精简列表" }
                }
            }),
        ),
        tool(
            "mcp_servers_get",
            "查看外部 MCP 服务器配置。",
            json!({ "type": "object", "properties": {} }),
        ),
        tool(
            "mcp_servers_update",
            "保存外部 MCP 服务器。默认 mode=merge：按 name 合并，未传字段沿用原值、未提及的服务器保留；mode=replace 才是全量覆盖并移除未包含项。每项包含 name、endpoint、transport、headers、enabled 等字段。",
            json!({
                "type": "object",
                "properties": {
                    "servers": { "type": "array", "items": { "type": "object" } },
                    "mode": { "type": "string", "enum": ["merge", "replace"], "description": "默认 merge" }
                },
                "required": ["servers"]
            }),
        ),
        tool(
            "system_settings_get",
            "查看系统设置当前值。",
            json!({ "type": "object", "properties": {} }),
        ),
        tool(
            "system_settings_update",
            "更新系统设置。patch 只需包含要修改的分组：server、security、observability、cors、onlyoffice、drawio、ragflow、firecrawl。",
            json!({
                "type": "object",
                "properties": {
                    "patch": { "type": "object" }
                },
                "required": ["patch"]
            }),
        ),
        tool(
            "skills_list",
            "列出已安装技能与启用状态。",
            json!({ "type": "object", "properties": {} }),
        ),
        tool(
            "knowledge_get",
            "查看知识库配置与索引状态。",
            json!({ "type": "object", "properties": {} }),
        ),
    ]
}
