// Builtin tool definitions and execution entrypoint.
// NOTE FOR CONTRIBUTORS:
// This file is in maintenance mode due to its size and complexity.
// Do not add new tool business logic directly in `tools.rs`.
// Implement new capabilities in dedicated modules/files and only wire them here.
mod android_notifications;
mod android_screen;
mod apply_patch_tool;
mod apply_patch_update;
mod browser_tool;
mod capabilities;
mod catalog;
#[cfg(all(test, feature = "sqlite-storage"))]
mod child_pool_tests;
pub(crate) mod command_notify;
pub(crate) mod command_options;
pub(crate) use command_tool::spawn_sandbox_command_observer;
pub(crate) mod command_output_guard;
pub mod command_sessions;
mod command_tool;
mod context;
pub(crate) mod desktop_control;
#[cfg(all(feature = "desktop-control", any(windows, target_os = "linux")))]
mod desktop_control_impl;
mod desktop_automation;
#[cfg(all(feature = "desktop-control", any(windows, target_os = "linux")))]
mod desktop_frame_gate;
#[cfg(all(feature = "desktop-control", any(windows, target_os = "linux")))]
pub mod dive_bench;
#[cfg(all(feature = "desktop-control", any(windows, target_os = "linux")))]
pub mod dive_live_bench;
#[cfg(all(feature = "desktop-control", any(windows, target_os = "linux")))]
mod desktop_automation_impl;
mod dispatch;
mod edit_args;
mod edit_batch;
mod edit_match;
mod edit_recovery;
mod edit_tool;
mod file_history;
mod file_tool;
mod freeform;
mod fs_walk;
mod glob_tool;
mod image_tool_contract;
mod knowledge_tool;
mod line_diff;
mod lsp_support;
mod mcp_pack;
mod memory_manager_tool;
mod multimodal_generation_tool;
mod panel_tools;
mod phone_control;
pub(crate) mod pipeline;
mod prompt_surface;
pub(crate) mod read_audio_tool;
mod read_file_guard;
mod read_image_tool;
mod read_indentation;
pub(crate) mod read_outline;
pub(crate) mod read_receipts;
pub(crate) mod registry;
pub(crate) mod responses_actions;
mod schedule_task_tool;
mod schema;
mod search_content_tool;
mod session_announce_support;
mod session_run_lifecycle;
mod session_run_stream;
mod session_tool;
mod session_tool_access;
mod session_tool_args;
mod session_tool_support;
pub(crate) mod skill_call;
mod specification;
mod str_replace_editor_tool;
mod subagent_control;
mod thread_control_tool;
pub(crate) mod tool_error;
pub mod tool_verbs;
mod user_tool_dispatch;
#[cfg(any(feature = "web-fetch", test))]
mod web_fetch_provider;
#[cfg(feature = "web-fetch")]
mod web_fetch_provider_impl;
mod web_fetch_tool;
#[cfg(feature = "web-fetch")]
mod web_fetch_tool_impl;
pub(crate) mod web_result_cache;
mod web_search_tool;
mod write_guard;
mod write_receipt;
pub(crate) mod write_syntax;

pub use android_notifications::{install_android_notifications_host, AndroidNotificationsHost};
pub use android_screen::{install_android_screen_host, AndroidScreenHost};
pub use browser_tool::{
    browser_tool_names, browser_tool_summary_spec, browser_tool_summary_spec_in_language,
    BROWSER_GROUP_NAME, BROWSER_GROUP_NAME_ALIAS,
};
pub use catalog::{
    android_notifications_tools_enabled, android_screen_tools_enabled, browser_tools_available,
    build_browser_followup_user_message, build_desktop_followup_user_message,
    build_mcp_tool_alias_entries, build_mcp_tool_alias_entries_for_names,
    build_phone_followup_user_message, build_read_image_followup_user_message,
    build_runtime_tool_display_map, builtin_aliases, builtin_tool_specs,
    collect_available_tool_names, collect_enabled_tool_names_for_catalog,
    collect_prompt_tool_specs, collect_prompt_tool_specs_with_language, collect_tool_catalog_specs,
    current_tool_schema_reference, desktop_tools_available, expand_browser_group_selection,
    filter_tool_names_by_model_capability, is_android_notifications_tool_name,
    is_android_screen_tool_name, is_browser_group_name, is_browser_tool_name,
    is_desktop_control_tool_name, is_phone_control_tool_name, is_read_image_tool_name,
    normalize_frozen_tool_ids, phone_tools_available, resolve_builtin_tool_schema,
    resolve_builtin_tool_schema_reference, resolve_runtime_tool_display_name, resolve_tool_name,
    runtime_tool_schema, runtime_tool_schema_reference, tool_catalog_title,
    tool_specs_with_runtime_names, with_browser_group_members,
};
pub(crate) use catalog::{builtin_tool_specs_with_language, current_executable_tool_input_schema};
/// Decode raw command output (UTF-8, then Windows GBK / UTF-16 fallbacks).
/// Exposed so non-tool callers that render command streams use the same
/// byte-level decoder instead of a lossy conversion.
pub use command_tool::decode_command_output;
pub use context::{
    build_tool_roots, DetachedToolContext, ToolContext, ToolEventEmitter, ToolRoots,
};
pub(crate) use context::{
    collect_allow_roots, collect_read_roots, resolve_tool_path, roots_allow_any_path,
};
pub use dispatch::{execute_builtin_tool, execute_tool};
pub(crate) use freeform::{
    build_freeform_tool, extract_freeform_tool_input, is_freeform_tool_name,
    render_prompt_tool_spec,
};
pub(crate) use lsp_support::touch_lsp_file;
pub(crate) use mcp_pack::{
    runtime_name as mcp_pack_runtime_name, schema as mcp_pack_schema,
    spec_for_server as mcp_pack_spec_for_server,
};
pub(crate) use memory_manager_tool::execute_memory_manager_tool;
pub use phone_control::{install_phone_control_host, PhoneControlHost};
/// Produce the reduced tool specification the model actually receives.
pub use prompt_surface::prompt_tool_spec;
pub(crate) use session_announce_support::{
    append_child_announce, build_parent_follow_up_announce, insert_run_metadata_field,
    should_auto_wake_parent_after_child_run, should_auto_wake_parent_follow_up,
    should_skip_announce, sync_announce_auto_wake, AnnounceConfig,
};
pub(crate) use session_run_lifecycle::{
    cleanup_session, load_session_messages, prepare_child_session, spawn_session_run,
    PreparedChildSession, SessionRunMeta,
};
pub(crate) use session_tool::{sessions_history, sessions_list, sessions_send, sessions_spawn};
pub(crate) use session_tool_access::{
    build_effective_tool_names, collect_user_allowed_tools, finalize_tool_names, load_agent_record,
    resolve_child_session_tool_names, ChildSessionToolMode,
};
pub(crate) use session_tool_args::{
    SessionHistoryArgs, SessionListArgs, SessionSendArgs, SessionSpawnArgs, SubagentControlArgs,
};
pub(crate) use session_tool_support::{
    build_session_tool_result, clamp_limit, dedupe_non_empty_strings, format_ts,
    normalize_optional_string, now_ts, parse_cleanup_mode, session_cleanup_label, truncate_text,
    SessionCleanup,
};
pub use specification::{
    compact_tool_spec, filter_tool_names_by_frozen_ids, filter_tool_names_by_profile,
    resolve_tool_profile, schema_reference, select_tool_profile, tool_profile_binding,
    tool_profile_snapshot, tool_profile_snapshot_for_profile, tool_schema_document,
    validate_dynamic_tool_spec, validate_external_tool_spec, validate_tool_spec_size, TinyToolSpec,
    ToolEffect, ToolProfile, ToolProfileBinding, ToolProfileSnapshot, ToolSchemaReference,
    ToolSpecification, TOOL_CATALOG_VERSION,
};
pub(crate) use thread_control_tool::execute_thread_control_tool;
pub use tool_verbs::{
    command_session_verb, command_session_writes_stdin, is_command_session_tool,
    COMMAND_SESSION_TOOL,
};
pub(crate) use user_tool_dispatch::{execute_mcp_tool, execute_user_tool, is_mcp_tool_name};

pub(crate) use crate::i18n;

use crate::core::tool_args::recover_tool_args_value as recover_tool_args_value_lossy;
use crate::sandbox;
use anyhow::{anyhow, Result};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const MAX_READ_BYTES: usize = 1024 * 1024;
const MAX_READ_LINES: usize = 500;
const DEFAULT_START_LINE_WINDOW: usize = 200;
const MAX_READ_BUDGET_FILES: usize = 20;
const DEFAULT_READ_OUTPUT_BUDGET_BYTES: usize = 16 * 1024;
const MIN_READ_OUTPUT_BUDGET_BYTES: usize = 1024;
const MAX_READ_OUTPUT_BUDGET_BYTES: usize = 2 * 1024 * 1024;
const MAX_READ_TIME_BUDGET_MS: u64 = 10 * 60 * 1000;
const MAX_RANGE_SPAN: usize = 2000;
const DEFAULT_LIST_DEPTH: usize = 1;
const DEFAULT_LIST_PAGE_LIMIT: usize = 500;
const MAX_LIST_ITEMS: usize = 500;
const MAX_SEARCH_MATCHES: usize = 200;
const MAX_SESSION_LIST_ITEMS: i64 = 200;
const MAX_SESSION_HISTORY_ITEMS: i64 = 500;
const MAX_SESSION_MESSAGE_ITEMS: i64 = 50;
const TOOL_OVERRIDE_NONE: &str = "__no_tools__";

pub(crate) fn build_model_tool_success(
    action: &str,
    state: &str,
    summary: impl Into<String>,
    data: Value,
) -> Value {
    json!({
        "ok": true,
        "action": action,
        "state": state,
        "summary": summary.into(),
        "data": data,
    })
}

pub(crate) fn build_model_tool_success_with_hint(
    action: &str,
    state: &str,
    summary: impl Into<String>,
    data: Value,
    next_step_hint: Option<String>,
) -> Value {
    let mut result = build_model_tool_success(action, state, summary, data);
    if let Some(next_step_hint) = next_step_hint
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
    {
        result["next_step_hint"] = Value::String(next_step_hint);
    }
    result
}

pub(crate) async fn execute_in_sandbox(
    context: &ToolContext<'_>,
    tool: &str,
    args: &Value,
) -> Option<Value> {
    if !sandbox::sandbox_enabled(context.config) {
        return None;
    }
    Some(
        sandbox::execute_tool(
            context.config,
            context.workspace.as_ref(),
            context.user_id,
            context.workspace_id,
            context.session_id,
            tool,
            args,
            context.user_tool_bindings,
        )
        .await,
    )
}

pub(crate) fn recover_tool_args_value(args: &Value) -> Value {
    recover_tool_args_value_lossy(args)
}

pub(crate) fn tool_result_data(value: &Value) -> &Value {
    value.get("data").unwrap_or(value)
}

pub(crate) fn tool_result_field<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    tool_result_data(value).get(key).or_else(|| value.get(key))
}

fn tool_result_field_or_null(value: &Value, key: &str) -> Value {
    tool_result_field(value, key)
        .cloned()
        .unwrap_or(Value::Null)
}

async fn subagent_control(context: &ToolContext<'_>, args: &Value) -> Result<Value> {
    self::subagent_control::execute(context, args).await
}

#[allow(dead_code)]
async fn subagent_control_legacy(context: &ToolContext<'_>, args: &Value) -> Result<Value> {
    let payload: SubagentControlArgs =
        serde_json::from_value(args.clone()).map_err(|err| anyhow!(err.to_string()))?;
    let action = payload.action.trim();
    if action.is_empty() {
        return Err(anyhow!("子智能体控制 action 不能为空"));
    }
    let action_lower = action.to_lowercase();
    match action_lower.as_str() {
        "list" | "sessions_list" | "session_list" | "会话列表" | "列表" => {
            sessions_list(context, args).await
        }
        "history" | "sessions_history" | "session_history" | "会话历史" | "历史" => {
            sessions_history(context, args).await
        }
        "send" | "sessions_send" | "session_send" => sessions_send(context, args).await,
        "spawn" | "sessions_spawn" | "session_spawn" | "会话派生" | "派生" => {
            sessions_spawn(context, args).await
        }
        _ => Err(anyhow!("未知子智能体控制 action: {action}")),
    }
}
