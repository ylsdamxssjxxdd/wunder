#![recursion_limit = "256"]
#![allow(dead_code)]
#![allow(clippy::result_large_err)]
// Library entrypoint for integration tests and internal reuse.
pub mod api;
mod channels;
pub mod context_window;
mod core;
mod gateway;
mod lsp;
mod ops;
mod orchestrator;
pub mod request_limits;
pub mod sandbox;
mod services;
pub use services::archive_extract;
pub use services::companions;
pub use services::memory_fragments;
pub use services::read_image_display;
pub use services::thread_log::export_stream as export_thread_log_stream;
pub use services::thread_log::hydrate_active_text as hydrate_thread_item_text;
pub use services::tool_result_display;
pub use services::tools::command_sessions::{CommandTaskDetail, CommandTaskView};
// 写后语法校验的宿主探测结论：桌面版设置页要显示「当前生效的解释器」，
// 与写入回执里的校验器标签同源，所以从引擎侧统一出口。
pub use services::tools::write_syntax::{
    reset_hosts as reset_syntax_hosts, syntax_hosts, SyntaxHosts,
};
pub mod storage;

pub use api::{build_desktop_router, build_router};
pub use channels::ChannelHub;
pub use core::{
    approval, approval_registry, auth, blocking, bounded_queue, command_utils, config,
    config_store, dpi, drawio_config, exec_policy, http_client, i18n, instance_liveness,
    local_assets, local_bootstrap, logging, long_task, onlyoffice_config, path_utils,
    process_file_lock, repo_assets, runtime_metrics, runtime_tuning, rustls_provider, schemas,
    shutdown, startup_probe, state, token_utils,
};
pub use lsp::LspManager;
pub use ops::{benchmark, monitor, performance, startup, throughput};
pub use orchestrator::constants as orchestrator_constants;
pub use services::runtime::thread::{ThreadCancelSettlement, ThreadSubmitOutcome};
pub use services::skill_archive;
pub use services::stress_thread::{
    register_stress_session, resolve_stress_workspace, stress_session_record,
    validate_stress_params, MAX_MODEL_ROUNDS, MAX_USER_ROUNDS,
};
pub use services::subagents::{
    control_parent_subagents, list_parent_subagents, list_parent_subagents_page,
    parent_subagent_payload,
};
pub use services::thread_catalog::{
    StatusSignals, ThreadCatalogService, ThreadListQuery, ThreadPage, ThreadPendingReason,
    ThreadSnapshot, ThreadStatus, ThreadWriteAccess,
};
pub use services::thread_change_feeder::{watch_thread_changes, ThreadChangeFrame};
pub use services::user_world::UserWorldRealtimeEvent;
pub use services::work_state_reset::{
    reset_user_work_state, ResetWorkStateSession, ResetWorkStateSummary,
};
pub use services::worker_card_settings;
pub use services::{
    admin_skills, agent_management, attachment, browser, cloud, cron, cron_schedule,
    default_agent_protocol, default_tool_profile, desktop_lan, dive, dive_fast, doc2md, drawio,
    goal, history, interlink, knowledge, llm, local_tool_defaults, mcp, memory, multimodal_models,
    onlyoffice, org_units, presence, prompting, ragflow_knowledge, runtime, skills, speech_text,
    system_mcp, tools, user_access, user_leveling, user_prompt_templates, user_store, user_tools,
    user_world, vector_knowledge, virtual_llm, workspace,
};
pub use wunder_core as stable_core;
