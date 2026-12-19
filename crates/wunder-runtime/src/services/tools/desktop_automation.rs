//! Dive 桌面快操工具的编译门与平台桩。
//!
//! 实现与桌面控制共用同一套 Windows / Linux/X11 后端；没编译 feature 或
//! 平台没有后端时，这里提供同名桩：工具规格仍在目录里（便于界面稳定），
//! 但运行时可用性检查恒为 false，调用会得到明确的不可用错误。

#[cfg(all(feature = "desktop-control", any(windows, target_os = "linux")))]
mod enabled {
    pub use super::super::desktop_automation_impl::*;
}

#[cfg(all(feature = "desktop-control", any(windows, target_os = "linux")))]
pub use enabled::*;

#[cfg(not(all(feature = "desktop-control", any(windows, target_os = "linux"))))]
mod disabled {
    use super::super::context::ToolContext;
    use super::super::tool_error::{build_failed_tool_result, ToolErrorMeta};
    use crate::config::Config;
    use crate::schemas::ToolSpec;
    use anyhow::Result;
    use serde_json::{json, Value};

    pub const TOOL_DESKTOP_PLAN: &str = "桌面计划";
    pub const TOOL_DESKTOP_PLAN_ALIAS: &str = "desktop_plan";
    pub const TOOL_DESKTOP_LOCATE: &str = "桌面定位";
    pub const TOOL_DESKTOP_LOCATE_ALIAS: &str = "desktop_locate";
    pub const TOOL_DESKTOP_WATCH_CLICK: &str = "桌面循环点击";
    pub const TOOL_DESKTOP_WATCH_CLICK_ALIAS: &str = "desktop_watch_click";

    pub fn automation_tools_enabled(_config: &Config) -> bool {
        false
    }

    pub fn locator_tools_enabled(_config: &Config) -> bool {
        false
    }

    pub fn is_desktop_automation_tool_name(name: &str) -> bool {
        let cleaned = name.trim();
        matches!(
            cleaned,
            TOOL_DESKTOP_PLAN | TOOL_DESKTOP_LOCATE | TOOL_DESKTOP_WATCH_CLICK
        ) || matches!(
            cleaned.to_ascii_lowercase().as_str(),
            TOOL_DESKTOP_PLAN_ALIAS | TOOL_DESKTOP_LOCATE_ALIAS | TOOL_DESKTOP_WATCH_CLICK_ALIAS
        )
    }

    fn spec(name: &str, key: &str, language: &str) -> ToolSpec {
        ToolSpec {
            name: name.to_string(),
            title: None,
            description: crate::i18n::t_in_language(key, language),
            input_schema: json!({"type": "object"}),
        }
    }

    pub fn desktop_plan_tool_spec(language: &str) -> ToolSpec {
        spec(
            TOOL_DESKTOP_PLAN,
            "tool.spec.desktop_plan.description",
            language,
        )
    }

    pub fn desktop_locate_tool_spec(language: &str) -> ToolSpec {
        spec(
            TOOL_DESKTOP_LOCATE,
            "tool.spec.desktop_locate.description",
            language,
        )
    }

    pub fn desktop_watch_click_tool_spec(language: &str) -> ToolSpec {
        spec(
            TOOL_DESKTOP_WATCH_CLICK,
            "tool.spec.desktop_watch_click.description",
            language,
        )
    }

    async fn unsupported(_context: &ToolContext<'_>, tool: &str) -> Result<Value> {
        let (code, summary) = if cfg!(feature = "desktop-control") {
            (
                "TOOL_DESKTOP_CONTROL_UNSUPPORTED_PLATFORM",
                "desktop automation needs a Windows or Linux/X11 host; this platform has no backend",
            )
        } else {
            (
                "TOOL_DESKTOP_CONTROL_FEATURE_DISABLED",
                "desktop-control feature is disabled; rebuild with --features desktop-control",
            )
        };
        Ok(build_failed_tool_result(
            summary,
            json!({"tool": tool, "phase": "feature_gate", "failure_summary": summary}),
            ToolErrorMeta::new(code, None, false, None),
            false,
        ))
    }

    pub async fn tool_desktop_plan(context: &ToolContext<'_>, _args: &Value) -> Result<Value> {
        unsupported(context, TOOL_DESKTOP_PLAN_ALIAS).await
    }

    pub async fn tool_desktop_locate(context: &ToolContext<'_>, _args: &Value) -> Result<Value> {
        unsupported(context, TOOL_DESKTOP_LOCATE_ALIAS).await
    }

    pub async fn tool_desktop_watch_click(
        context: &ToolContext<'_>,
        _args: &Value,
    ) -> Result<Value> {
        unsupported(context, TOOL_DESKTOP_WATCH_CLICK_ALIAS).await
    }
}

#[cfg(not(all(feature = "desktop-control", any(windows, target_os = "linux"))))]
pub use disabled::*;
