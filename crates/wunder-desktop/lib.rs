//! Native desktop runtime entry point.
//!
//! The Slint process can link this crate directly. The bridge binary remains a
//! compatibility transport for the server-style desktop and older clients.

pub mod args;
pub mod context_map;
pub mod native;
pub mod native_backup;
pub mod native_command_tasks;
pub mod native_host_hud;
pub mod runtime;
pub mod tool_icons;
pub mod window_state;

mod autostart;
pub use autostart::AUTOSTART_ARG;

pub use native_command_tasks::{NativeCommandTask, NativeCommandTaskDetail};
pub use native_host_hud::{HostHud, HostHudSampler};

pub use native::{
    random_workspace_visual, validate_cloud_password, AgentRecord, AgentSettingsEdit,
    ArchivedThreadPage, ChannelAccountCard, ChannelAccountListing, ChannelBindingCard,
    ChannelCatalogItem, ChannelLogEntry, CloudStatusView, CompanionOverlayState,
    AutomationEdit, AutomationSettings, CompanionPlacement, CronRecord, CronRunRecord, DesktopSettings, DiveBenchView, NativeDiveFastOutcome, LanPeerRecord, LanSettings,
    ModelEdit, ModelProbeOutcome, ModelRecord, NativeChannelAccountEdit, NativeChannelBindingEdit,
    NativeChatAttachment, NativeChatEvent, NativeChatInput, NativeChatRound, NativeChatTurn,
    NativeContextUsage, NativeContextWindow, NativeCronJobEdit, NativeDesktop, NativeMessage,
    NativeMessageAttachment, NativeNavigationOrder, NativePatchFile, NativePatchLine,
    NativePlanStep, NativePlanView, NativeProcessItem, NativeProcessPage, NativeProfile,
    NativeQueueTurn, NativeSession, NativeStream, NativeSubagentCard, NativeThreadUpdate,
    NativeThreadWatch, NativeThreadWatchCancel, NativeWorkflowEntry, NativeWorkflowLine,
    NativeWorkflowSection, NativeWorkspace, RestoredSession, RuntimeToolStatus, ToolRecord,
    UpdateStateView, WorkspaceDeleteSummary, WorkspaceEdit, WorkspacePathReport, CURRENT_VERSION,
    DEFAULT_AGENT_ID, TARGET_CLI, TARGET_DESKTOP, TARGET_SUPPLEMENT, UPDATE_GITHUB_REPO,
    UPDATE_RELAUNCH_ENV, WORKSPACE_COLORS, WORKSPACE_ICONS,
};
pub use runtime::{DesktopRuntime, RuntimeToolPaths};
pub use wunder_server::cloud::update::{is_newer_version, AndroidRelease};
pub use wunder_server::llm::model_candidate_for;
pub use wunder_server::stable_core::{trajectory_axis, trajectory_usage};
/// 工具结果的折叠文案（动作、目标、输出摘要）同源。安卓版实时工具条目在没有
/// 流附带的 `display_result` 时用它兜底，避免展开后只剩一个空面板。
pub use wunder_server::tool_result_display;
/// 工具动作词表（如命令会话的「等待 / 发送输入」）的唯一来源在引擎里。桌面版与安卓版
/// 的投影代码都读这一份；安卓版的主机预览构建没有直接链接运行时，所以由这里转出。
pub use wunder_server::tools::tool_verbs;

/// Adopt a portable installation root as WUNDER_HOME before any path is
/// resolved. Call this at the very start of a local-form process; an explicit
/// WUNDER_HOME still wins.
pub fn install_local_home_env() {
    wunder_server::local_bootstrap::install_local_home_env();
}

/// Shared writable logs directory of the local form, resolved from the same
/// home the runtime uses. Crash reports and other diagnostics land here.
pub fn local_logs_dir() -> std::path::PathBuf {
    wunder_server::local_bootstrap::LocalHomeLayout::from_home(
        wunder_server::local_bootstrap::resolve_home_from_env_or_user(),
    )
    .logs
}

/// Shared writable config directory of the local form. The shell keeps its own
/// window placement here, next to the runtime's `desktop.settings.json`.
pub fn local_config_dir() -> std::path::PathBuf {
    wunder_server::local_bootstrap::LocalHomeLayout::from_home(
        wunder_server::local_bootstrap::resolve_home_from_env_or_user(),
    )
    .config
}
