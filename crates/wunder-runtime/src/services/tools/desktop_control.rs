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
    use super::super::tool_error::{ToolErrorMeta, build_failed_tool_result};
    use crate::config::Config;
    use crate::schemas::ToolSpec;
    use anyhow::Result;
    use serde_json::{Value, json};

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
        let description =
            crate::i18n::t_in_language("tool.spec.desktop_control.description", language);
        let bbox = json!({
            "type": "array", "items": {"type": "integer", "minimum": 0, "maximum": 10000},
            "anyOf": [
                {"type": "array", "items": {"type": "integer", "minimum": 0, "maximum": 10000}, "minItems": 2, "maxItems": 2},
                {"type": "array", "items": {"type": "integer", "minimum": 0, "maximum": 10000}, "minItems": 4, "maxItems": 4}
            ]
        });
        let branch = |action: Value,
                      mut properties: serde_json::Map<String, Value>,
                      required: &[&str]| {
            properties.insert("action".to_string(), action);
            json!({"type":"object","properties":properties,"required":required,"additionalProperties":false})
        };
        let reference = |name: &str| json!({"$ref": format!("#/$defs/{name}")});
        let base = || {
            let mut properties = serde_json::Map::new();
            properties.insert("bbox".to_string(), reference("bbox"));
            properties
        };
        let mut scroll = base();
        scroll.insert("scroll_steps".to_string(), reference("scroll_steps"));
        let mut press = base();
        press.insert("key".to_string(), reference("key"));
        let mut typing = base();
        typing.insert("text".to_string(), reference("text"));
        let mut wait = base();
        wait.insert("delay_ms".to_string(), reference("delay_ms"));
        let mut move_mouse = base();
        move_mouse.insert("duration_ms".to_string(), reference("duration_ms"));
        let mut drag = base();
        drag.insert("to_bbox".to_string(), reference("bbox"));
        drag.insert("duration_ms".to_string(), reference("duration_ms"));
        let mut annotate = serde_json::Map::new();
        annotate.insert("shapes".to_string(), reference("shapes"));
        annotate.insert("ttl_ms".to_string(), reference("ttl_ms"));
        ToolSpec {
            name: TOOL_DESKTOP_CONTROL.to_string(),
            title: None,
            description,
            input_schema: json!({"type":"object","$defs":{
                "bbox": bbox, "scroll_steps":{"type":"integer","minimum":1,"maximum":100},
                "key":{"type":"string","minLength":1,"maxLength":128}, "text":{"type":"string","minLength":1,"maxLength":16384},
                "delay_ms":{"type":"integer","minimum":0,"maximum":30000}, "duration_ms":{"type":"integer","minimum":0,"maximum":30000},
                "shapes":{"type":"array","minItems":1,"maxItems":12,"items":{"type":"object","properties":{"shape":{"enum":["rect","ellipse","arrow"]},"bbox":reference("bbox"),"to_bbox":reference("bbox"),"label":{"type":"string","minLength":1,"maxLength":60}},"required":["shape","bbox"],"additionalProperties":false}},
                "ttl_ms":{"type":"integer","minimum":1000,"maximum":30000}
            },"oneOf":[
                branch(json!({"enum":["left_click","left_double_click","right_click","middle_click","left_hold","right_hold","middle_hold","left_release","right_release","middle_release"]}), base(), &["action","bbox"]),
                branch(json!({"enum":["scroll_down","scroll_up"]}), scroll, &["action","bbox"]),
                branch(json!({"const":"press_key"}), press, &["action","bbox","key"]),
                branch(json!({"const":"type_text"}), typing, &["action","text"]),
                branch(json!({"const":"wait"}), wait, &["action","bbox"]),
                branch(json!({"const":"move_mouse"}), move_mouse, &["action","bbox"]),
                branch(json!({"const":"drag_drop"}), drag, &["action","bbox","to_bbox"]),
                branch(json!({"const":"annotate"}), annotate, &["action","shapes"])
            ]}),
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
