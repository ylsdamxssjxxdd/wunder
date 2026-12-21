// 桌面控制的实现只有 Windows 与 Linux/X11 两条真实后端。没编译 feature、
// 或平台没有后端时，都收敛到同一个桩：工具仍可识别但运行时隐藏。
#[cfg(all(feature = "desktop-control", any(windows, target_os = "linux")))]
mod enabled {
    pub use super::super::desktop_control_impl::*;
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

    pub const TOOL_DESKTOP_CONTROL: &str = "桌面控制";
    pub const TOOL_DESKTOP_CONTROL_ALIAS: &str = "desktop_control";
    pub const TOOL_DESKTOP_CONTROL_ALIAS_SHORT: &str = "desktop";

    pub fn is_desktop_control_tool_name(name: &str) -> bool {
        let cleaned = name.trim();
        if matches!(cleaned, TOOL_DESKTOP_CONTROL | "桌面控制器" | "桌面监视器") {
            return true;
        }
        matches!(
            cleaned.to_ascii_lowercase().as_str(),
            TOOL_DESKTOP_CONTROL_ALIAS
                | TOOL_DESKTOP_CONTROL_ALIAS_SHORT
                | "desktop_controller"
                | "desktop_monitor"
        )
    }

    pub fn desktop_tools_enabled(_config: &Config) -> bool {
        false
    }

    pub fn desktop_control_tool_spec(language: &str) -> ToolSpec {
        let t = |key: &str| crate::i18n::t_in_language(key, language);
        let description = t("tool.spec.desktop_control.description");
        let bbox = json!({
            "type": "array", "items": {"type": "integer", "minimum": 0, "maximum": 10000},
            "anyOf": [
                {"type": "array", "items": {"type": "integer", "minimum": 0, "maximum": 10000}, "minItems": 2, "maxItems": 2},
                {"type": "array", "items": {"type": "integer", "minimum": 0, "maximum": 10000}, "minItems": 4, "maxItems": 4}
            ],
            "description": t("tool.spec.desktop_control.args.bbox")
        });
        let reference = |name: &str| json!({"$ref": format!("#/$defs/{name}")});
        // Same flat action object as the live backend: one root properties map
        // plus required=["action"], never a top-level oneOf.
        let input_schema = json!({
            "type": "object",
            "$defs": {
                "bbox": bbox,
                "scroll_steps": {"type": "integer", "minimum": 1, "maximum": 100, "description": t("tool.spec.desktop_control.args.scroll_steps")},
                "key": {"type": "string", "minLength": 1, "maxLength": 128, "description": t("tool.spec.desktop_control.args.key")},
                "repeat": {"type": "integer", "minimum": 1, "maximum": 100, "description": t("tool.spec.desktop_control.args.repeat")},
                "text": {"type": "string", "minLength": 1, "maxLength": 16384, "description": t("tool.spec.desktop_control.args.text")},
                "delay_ms": {"type": "integer", "minimum": 0, "maximum": 30000, "description": t("tool.spec.desktop_control.args.delay_ms")},
                "duration_ms": {"type": "integer", "minimum": 0, "maximum": 30000, "description": t("tool.spec.desktop_control.args.duration_ms")},
                "shapes": {
                    "type": "array", "minItems": 1, "maxItems": 12,
                    "description": t("tool.spec.desktop_control.args.shapes"),
                    "items": {
                        "type": "object",
                        "properties": {
                            "shape": {"enum": ["rect", "ellipse", "arrow"], "description": t("tool.spec.desktop_control.args.shape")},
                            "bbox": reference("bbox"),
                            "to_bbox": reference("bbox"),
                            "label": {"type": "string", "minLength": 1, "maxLength": 60, "description": t("tool.spec.desktop_control.args.label")}
                        },
                        "required": ["shape", "bbox"],
                        "additionalProperties": false
                    }
                },
                "ttl_ms": {"type": "integer", "minimum": 1000, "maximum": 30000, "description": t("tool.spec.desktop_control.args.ttl_ms")}
            },
            "properties": {
                "action": {
                    "type": "string",
                    "enum": [
                        "left_click", "left_double_click", "right_click", "middle_click",
                        "left_hold", "right_hold", "middle_hold", "left_release",
                        "right_release", "middle_release", "scroll_down", "scroll_up",
                        "press_key", "type_text", "wait", "move_mouse", "drag_drop",
                        "annotate", "clear_annotations", "zoom"
                    ],
                    "description": t("tool.spec.desktop_control.args.action")
                },
                "bbox": reference("bbox"),
                "key": reference("key"),
                "text": reference("text"),
                "delay_ms": reference("delay_ms"),
                "duration_ms": reference("duration_ms"),
                "scroll_steps": reference("scroll_steps"),
                "to_bbox": reference("bbox"),
                "shapes": reference("shapes"),
                "ttl_ms": reference("ttl_ms")
            },
            "required": ["action"],
            "additionalProperties": false
        });
        ToolSpec {
            name: TOOL_DESKTOP_CONTROL.to_string(),
            title: None,
            description,
            input_schema,
        }
    }

    pub async fn tool_desktop_control(_context: &ToolContext<'_>, args: &Value) -> Result<Value> {
        Ok(disabled_result(
            TOOL_DESKTOP_CONTROL_ALIAS,
            args.get("action").and_then(Value::as_str),
        ))
    }

    pub async fn build_followup_user_message(_result_data: &Value) -> Result<Option<Value>> {
        Ok(None)
    }

    fn disabled_result(tool: &str, request: Option<&str>) -> Value {
        // feature 已编译但平台没有后端（例如 macOS）时，提示要指向平台，
        // 而不是让人反复重编译。
        let (code, summary, hint) = if cfg!(feature = "desktop-control") {
            (
                "TOOL_DESKTOP_CONTROL_UNSUPPORTED_PLATFORM",
                "desktop control needs a Windows or Linux/X11 host; this platform has no backend",
                "Run the desktop or CLI form on Windows or a Linux X11 session.",
            )
        } else {
            (
                "TOOL_DESKTOP_CONTROL_FEATURE_DISABLED",
                "desktop-control feature is disabled; rebuild with --features desktop-control",
                "Enable the desktop-control Cargo feature for local desktop screenshots and input control.",
            )
        };
        build_failed_tool_result(
            summary,
            json!({
                "tool": tool,
                "request": request.unwrap_or_default(),
                "phase": "feature_gate",
                "failure_summary": summary,
                "next_step_hint": hint
            }),
            ToolErrorMeta::new(code, Some(hint.to_string()), false, None),
            false,
        )
    }
}

#[cfg(not(all(feature = "desktop-control", any(windows, target_os = "linux"))))]
pub use disabled::*;

#[cfg(all(
    test,
    not(all(feature = "desktop-control", any(windows, target_os = "linux")))
))]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn disabled_desktop_control_keeps_alias_but_hides_runtime_tool() {
        assert!(is_desktop_control_tool_name(TOOL_DESKTOP_CONTROL));
        assert!(is_desktop_control_tool_name(TOOL_DESKTOP_CONTROL_ALIAS));
        assert!(!desktop_tools_enabled(&Config::default()));
    }
}
