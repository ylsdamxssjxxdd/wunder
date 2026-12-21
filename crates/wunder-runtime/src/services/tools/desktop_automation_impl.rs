//! Dive 桌面快操的运行时工具：批量计划、界面定位与循环点击。
//!
//! 三个工具都建立在 `desktop_control_impl` 的截屏与原生输入之上：
//! - `桌面计划`（`desktop_plan`）：一次模型调用执行同屏多步，只在首尾和
//!   显式验证步骤抓帧；失败、取消、用户接管或人工输入即停。
//! - `桌面定位`（`desktop_locate`）：调用可选的兼容视觉端点，按描述返回
//!   归一化坐标与（可选）OCR 文本。
//! - `桌面循环点击`（`desktop_watch_click`）：定位 + 点击的本地闭环，带
//!   硬上限，用户动键鼠/失败/超时即停。
//!
//! 是否可用由 `tools.automation.enabled`（以及定位端点配置）控制；未配置
//! 定位端点时后两个工具完全不可见，不留报错入口。

use super::desktop_control_impl as dc;
use super::desktop_frame_gate;
use super::{build_model_tool_success, ToolContext};
use crate::config::{AutomationConfig, Config, DesktopControlConfig};
use crate::core::blocking;
use crate::schemas::ToolSpec;
use anyhow::{anyhow, Result};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tokio::time::sleep;

pub const TOOL_DESKTOP_PLAN: &str = "桌面计划";
pub const TOOL_DESKTOP_PLAN_ALIAS: &str = "desktop_plan";
pub const TOOL_DESKTOP_LOCATE: &str = "桌面定位";
pub const TOOL_DESKTOP_LOCATE_ALIAS: &str = "desktop_locate";
pub const TOOL_DESKTOP_WATCH_CLICK: &str = "桌面循环点击";
pub const TOOL_DESKTOP_WATCH_CLICK_ALIAS: &str = "desktop_watch_click";

const MAX_NORMALIZED_COORD: i32 = 10_000;
const MAX_PLAN_STEPS_LIMIT: usize = 24;
/// 用户动键鼠判定：自己合成输入结束后要等这么久，才把系统空闲计时归给用户。
const USER_INPUT_GRACE_MS: u64 = 550;
const USER_INPUT_IDLE_MS: u64 = 350;
const USER_CURSOR_TOLERANCE_PX: i32 = 6;
/// 鼠标移动后到该位置残留的像素变化低于此比例时，视为画面没有变化。
const FRAME_CHANGED_EPSILON: f64 = 0.0005;
const WATCH_MIN_INTERVAL_MS: u64 = 150;
const WATCH_MAX_INTERVAL_MS: u64 = 5_000;
/// 连续多少次点击后画面仍未变化就停止循环（避免无意义的重复点击）。
const WATCH_MAX_IDLE_CLICKS: usize = 3;
/// 连续相同动作且画面没有变化时的重复拦截阈值。
const REPEAT_BLOCK_LIMIT: usize = 3;
/// 连续指针动作的最小事件间隔；应用级等待由显式验证与批末观测承担。
const CALM_BEFORE_POINTER_MS: u64 = 30;

pub fn automation_tools_enabled(config: &Config) -> bool {
    dc::desktop_tools_enabled(config) && config.tools.automation.enabled
}

pub fn locator_tools_enabled(config: &Config) -> bool {
    automation_tools_enabled(config) && config.tools.automation.locator_configured()
}

pub fn is_desktop_automation_tool_name(name: &str) -> bool {
    matches!(
        name.trim().to_ascii_lowercase().as_str(),
        TOOL_DESKTOP_PLAN_ALIAS | TOOL_DESKTOP_LOCATE_ALIAS | TOOL_DESKTOP_WATCH_CLICK_ALIAS
    ) || matches!(
        name.trim(),
        TOOL_DESKTOP_PLAN | TOOL_DESKTOP_LOCATE | TOOL_DESKTOP_WATCH_CLICK
    )
}

fn t(language: &str, key: &str) -> String {
    crate::i18n::t_in_language(key, language)
}

fn bbox_schema(description: &str) -> Value {
    json!({
        "type": "array",
        "items": {"type": "integer", "minimum": 0, "maximum": MAX_NORMALIZED_COORD},
        "anyOf": [
            {"type": "array", "items": {"type": "integer", "minimum": 0, "maximum": MAX_NORMALIZED_COORD}, "minItems": 2, "maxItems": 2},
            {"type": "array", "items": {"type": "integer", "minimum": 0, "maximum": MAX_NORMALIZED_COORD}, "minItems": 4, "maxItems": 4}
        ],
        "description": description
    })
}

pub fn desktop_plan_tool_spec(language: &str) -> ToolSpec {
    let step = json!({
        "type": "object",
        "properties": {
            "action": {
                "type": "string",
                "enum": [
                    "left_click", "left_double_click", "right_click", "middle_click",
                    "scroll_down", "scroll_up", "press_key", "type_text", "wait",
                    "move_mouse", "drag_drop"
                ],
                "description": t(language, "tool.spec.desktop_plan.args.action")
            },
            "bbox": bbox_schema(&t(language, "tool.spec.desktop_control.args.bbox")),
            "to_bbox": bbox_schema(&t(language, "tool.spec.desktop_control.args.to_bbox")),
            "key": {"type": "string", "minLength": 1, "maxLength": 128, "description": t(language, "tool.spec.desktop_control.args.key")},
            "repeat": {"type": "integer", "minimum": 1, "maximum": dc::MAX_KEY_REPEAT, "description": t(language, "tool.spec.desktop_control.args.repeat")},
            "text": {"type": "string", "minLength": 1, "maxLength": 16384, "description": t(language, "tool.spec.desktop_control.args.text")},
            "scroll_steps": {"type": "integer", "minimum": 1, "maximum": 100, "description": t(language, "tool.spec.desktop_control.args.scroll_steps")},
            "delay_ms": {"type": "integer", "minimum": 0, "maximum": 30000, "description": t(language, "tool.spec.desktop_control.args.delay_ms")},
            "duration_ms": {"type": "integer", "minimum": 0, "maximum": 30000, "description": t(language, "tool.spec.desktop_control.args.duration_ms")},
            "verify": {
                "type": "object",
                "properties": {
                    "requires_change": {"type": "boolean"},
                    "expect_text": {"type": "string", "minLength": 1, "maxLength": 512},
                    "expect_title": {"type": "string", "minLength": 1, "maxLength": 512},
                    "expect_window_change": {"type": "boolean"}
                },
                "additionalProperties": false,
                "description": t(language, "tool.spec.desktop_plan.args.verify")
            }
        },
        "required": ["action"],
        "additionalProperties": false
    });
    ToolSpec {
        name: TOOL_DESKTOP_PLAN.to_string(),
        title: None,
        description: t(language, "tool.spec.desktop_plan.description"),
        input_schema: json!({
            "type": "object",
            "properties": {
                "steps": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": MAX_PLAN_STEPS_LIMIT,
                    "items": step,
                    "description": t(language, "tool.spec.desktop_plan.args.steps")
                }
            },
            "required": ["steps"],
            "additionalProperties": false
        }),
    }
}

pub fn desktop_locate_tool_spec(language: &str) -> ToolSpec {
    ToolSpec {
        name: TOOL_DESKTOP_LOCATE.to_string(),
        title: None,
        description: t(language, "tool.spec.desktop_locate.description"),
        input_schema: json!({
            "type": "object",
            "properties": {
                "description": {
                    "type": "string", "minLength": 1, "maxLength": 512,
                    "description": t(language, "tool.spec.desktop_locate.args.description")
                },
                "bbox": bbox_schema(&t(language, "tool.spec.desktop_locate.args.bbox"))
            },
            "required": ["description"],
            "additionalProperties": false
        }),
    }
}

pub fn desktop_watch_click_tool_spec(language: &str) -> ToolSpec {
    ToolSpec {
        name: TOOL_DESKTOP_WATCH_CLICK.to_string(),
        title: None,
        description: t(language, "tool.spec.desktop_watch_click.description"),
        input_schema: json!({
            "type": "object",
            "properties": {
                "description": {
                    "type": "string", "minLength": 1, "maxLength": 512,
                    "description": t(language, "tool.spec.desktop_watch_click.args.description")
                },
                "bbox": bbox_schema(&t(language, "tool.spec.desktop_watch_click.args.bbox")),
                "max_clicks": {"type": "integer", "minimum": 1, "maximum": 1000},
                "max_ms": {"type": "integer", "minimum": 1000, "maximum": 120000},
                "interval_ms": {"type": "integer", "minimum": 150, "maximum": 5000}
            },
            "required": ["description"],
            "additionalProperties": false
        }),
    }
}

/// 归一化坐标 + 屏幕尺寸上下文，供三种动作复用。
struct ScreenContext {
    screen_width: i32,
    screen_height: i32,
    norm_width: i32,
    norm_height: i32,
}

impl ScreenContext {
    fn detect(control: &DesktopControlConfig) -> Result<Self> {
        let (screen_width, screen_height) = dc::screen_size()?;
        let (norm_width, norm_height) = dc::fit_normalized_size(
            screen_width,
            screen_height,
            control.norm_width.max(1),
            control.norm_height.max(1),
        );
        Ok(Self {
            screen_width,
            screen_height,
            norm_width,
            norm_height,
        })
    }

    fn screen_size(&self) -> (i32, i32) {
        (self.screen_width, self.screen_height)
    }

    fn normalized(&self) -> (i32, i32) {
        (self.norm_width, self.norm_height)
    }

    /// 归一化坐标（即返回截图的像素坐标）→ 屏幕像素坐标。
    fn to_screen(&self, point: (i32, i32)) -> (i32, i32) {
        let max_x = (self.screen_width - 1).max(0);
        let max_y = (self.screen_height - 1).max(0);
        (
            dc::map_coord(point.0, (self.norm_width - 1).max(0), max_x),
            dc::map_coord(point.1, (self.norm_height - 1).max(0), max_y),
        )
    }
}

/// Detect manual mouse/keyboard activity while the agent is working.
/// Synthetic input from this process also resets the OS idle clock, so the
/// first grace window after each agent action is ignored and the cursor
/// position we left behind is used as the anchor.
struct UserWatch {
    enabled: bool,
    last_agent_action: Option<Instant>,
    expected_cursor: Option<(i32, i32)>,
}

impl UserWatch {
    fn new(enabled: bool) -> Self {
        Self {
            enabled,
            last_agent_action: None,
            expected_cursor: None,
        }
    }

    fn note_agent_action(&mut self) {
        self.last_agent_action = Some(Instant::now());
        self.expected_cursor = dc::cursor_pos();
    }

    fn interrupted(&self) -> bool {
        if !self.enabled {
            return false;
        }
        let Some(last) = self.last_agent_action else {
            return false;
        };
        if last.elapsed() < Duration::from_millis(USER_INPUT_GRACE_MS) {
            return false;
        }
        if let (Some(current), Some(expected)) = (dc::cursor_pos(), self.expected_cursor) {
            if (current.0 - expected.0).abs() > USER_CURSOR_TOLERANCE_PX
                || (current.1 - expected.1).abs() > USER_CURSOR_TOLERANCE_PX
            {
                return true;
            }
        }
        os_idle_ms().is_some_and(|idle| idle < USER_INPUT_IDLE_MS)
    }
}

#[cfg(windows)]
fn os_idle_ms() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::GetTickCount;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    let mut info = LASTINPUTINFO {
        cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    if unsafe { GetLastInputInfo(&mut info) } == 0 {
        return None;
    }
    let now = unsafe { GetTickCount() };
    Some(u64::from(now.wrapping_sub(info.dwTime)))
}

#[cfg(target_os = "linux")]
fn os_idle_ms() -> Option<u64> {
    let xlib = x11_dl::xlib::Xlib::open().ok()?;
    let xss = x11_dl::xss::Xss::open().ok()?;
    unsafe {
        let display = (xlib.XOpenDisplay)(std::ptr::null());
        if display.is_null() {
            return None;
        }
        let screen = (xlib.XDefaultScreen)(display);
        let root = (xlib.XRootWindow)(display, screen);
        let info = (xss.XScreenSaverAllocInfo)();
        if info.is_null() {
            (xlib.XCloseDisplay)(display);
            return None;
        }
        let ok = (xss.XScreenSaverQueryInfo)(display, root, info) != 0;
        let idle = if ok { Some((*info).idle as u64) } else { None };
        (xlib.XFree)(info as *mut std::ffi::c_void);
        (xlib.XCloseDisplay)(display);
        idle
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
fn os_idle_ms() -> Option<u64> {
    None
}

/// 指针动作之间的缓冲：上一动作刚发生不久时补足 CALM_BEFORE_POINTER_MS，
/// 避免连续点击/拖拽过快导致应用来不及响应。
fn is_pointer_action(action: &dc::DesktopAction) -> bool {
    matches!(
        action,
        dc::DesktopAction::LeftClick
            | dc::DesktopAction::LeftDoubleClick
            | dc::DesktopAction::RightClick
            | dc::DesktopAction::MiddleClick
            | dc::DesktopAction::ScrollDown
            | dc::DesktopAction::ScrollUp
            | dc::DesktopAction::LeftHold
            | dc::DesktopAction::RightHold
            | dc::DesktopAction::MiddleHold
            | dc::DesktopAction::LeftRelease
            | dc::DesktopAction::RightRelease
            | dc::DesktopAction::MiddleRelease
            | dc::DesktopAction::DragDrop
            | dc::DesktopAction::MoveMouse
    )
}

/// 动作指纹：用于识别连续重复的相同动作。
fn should_block_repeat(
    repeated: bool,
    previous_observed: bool,
    last_changed: bool,
    repeat_count: usize,
    action: &dc::DesktopAction,
) -> bool {
    repeated
        && ((previous_observed && !last_changed)
            || (!previous_observed
                && repeat_count >= REPEAT_BLOCK_LIMIT
                && is_pointer_action(action)))
}

fn action_fingerprint(action: &dc::DesktopControlArgs) -> String {
    let bbox = action
        .bbox
        .as_ref()
        .map(|bbox| {
            let (cx, cy) = bbox.center();
            format!("{cx},{cy}")
        })
        .unwrap_or_default();
    let to_bbox = action
        .to_bbox
        .as_ref()
        .map(|bbox| {
            let (cx, cy) = bbox.center();
            format!("{cx},{cy}")
        })
        .unwrap_or_default();
    format!(
        "{}|{bbox}|{to_bbox}|{}|{}|{}|{}|{}",
        action.action_raw,
        action.key.as_deref().unwrap_or(""),
        action.text.as_deref().unwrap_or(""),
        action.scroll_steps,
        action.delay_ms,
        action.duration_ms
    )
}

fn ensure_plan_enabled(config: &Config) -> Result<()> {
    if !automation_tools_enabled(config) {
        return Err(anyhow!(crate::i18n::prompt_t(
            "tool.desktop_automation.disabled"
        )));
    }
    Ok(())
}

fn ensure_locator_enabled(config: &Config) -> Result<()> {
    ensure_plan_enabled(config)?;
    if !config.tools.automation.locator_configured() {
        return Err(anyhow!(crate::i18n::prompt_t(
            "tool.desktop_automation.locator_unavailable"
        )));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// desktop_plan
// ---------------------------------------------------------------------------

struct PlanStep {
    action: dc::DesktopControlArgs,
    requires_change: bool,
    expect_text: Option<String>,
    expect_title: Option<String>,
    expect_window_change: bool,
}

fn parse_plan_steps(args: &Value, max_steps: usize) -> Result<Vec<PlanStep>> {
    let obj = args.as_object().ok_or_else(|| {
        anyhow!(crate::i18n::prompt_t(
            "tool.desktop_automation.invalid_args"
        ))
    })?;
    let steps = obj
        .get("steps")
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!(crate::i18n::prompt_t("tool.desktop_plan.steps_required")))?;
    if steps.is_empty() {
        return Err(anyhow!(crate::i18n::prompt_t(
            "tool.desktop_plan.steps_empty"
        )));
    }
    let limit = max_steps.clamp(1, MAX_PLAN_STEPS_LIMIT);
    if steps.len() > limit {
        return Err(anyhow!(crate::i18n::prompt_t_with_params(
            "tool.desktop_plan.too_many_steps",
            &std::collections::HashMap::from([("limit".to_string(), limit.to_string())]),
        )));
    }
    let mut parsed = Vec::with_capacity(steps.len());
    for step in steps {
        let mut object = step.as_object().cloned().ok_or_else(|| {
            anyhow!(crate::i18n::prompt_t(
                "tool.desktop_automation.invalid_args"
            ))
        })?;
        let verify = object.remove("verify");
        let requires_change = verify
            .as_ref()
            .and_then(|value| value.get("requires_change"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let expect_text = verify
            .as_ref()
            .and_then(|value| value.get("expect_text"))
            .and_then(Value::as_str)
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        let expect_title = verify
            .as_ref()
            .and_then(|value| value.get("expect_title"))
            .and_then(Value::as_str)
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        let expect_window_change = verify
            .as_ref()
            .and_then(|value| value.get("expect_window_change"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let clean = Value::Object(object);
        let action = dc::parse_desktop_control_args(&clean)?;
        if action.action == dc::DesktopAction::Zoom {
            return Err(anyhow!(
                "zoom cannot run inside a desktop_plan step; call desktop_control action=zoom first, then pass the measured bbox to the plan"
            ));
        }
        parsed.push(PlanStep {
            action,
            requires_change,
            expect_text,
            expect_title,
            expect_window_change,
        });
    }
    Ok(parsed)
}

fn step_needs_observation(steps: &[PlanStep], index: usize) -> bool {
    let Some(step) = steps.get(index) else {
        return false;
    };
    index + 1 == steps.len()
        || step.requires_change
        || step.expect_window_change
        || step.expect_title.is_some()
        || step.expect_text.is_some()
}

async fn execute_action(action: &dc::DesktopControlArgs, context: &ScreenContext) -> Result<()> {
    let to_pixel = |bbox: &dc::BBox| {
        let (cx_norm, cy_norm) = bbox.center();
        context.to_screen((cx_norm, cy_norm))
    };
    let (cx, cy) = action.bbox.as_ref().map(to_pixel).unwrap_or((0, 0));
    match action.action {
        dc::DesktopAction::LeftClick => dc::mouse_click(dc::MouseButton::Left, cx, cy),
        dc::DesktopAction::LeftDoubleClick => dc::mouse_double_click(dc::MouseButton::Left, cx, cy),
        dc::DesktopAction::RightClick => dc::mouse_click(dc::MouseButton::Right, cx, cy),
        dc::DesktopAction::MiddleClick => dc::mouse_click(dc::MouseButton::Middle, cx, cy),
        dc::DesktopAction::LeftHold => dc::mouse_down(dc::MouseButton::Left, cx, cy),
        dc::DesktopAction::RightHold => dc::mouse_down(dc::MouseButton::Right, cx, cy),
        dc::DesktopAction::MiddleHold => dc::mouse_down(dc::MouseButton::Middle, cx, cy),
        dc::DesktopAction::LeftRelease => dc::mouse_up(dc::MouseButton::Left, cx, cy),
        dc::DesktopAction::RightRelease => dc::mouse_up(dc::MouseButton::Right, cx, cy),
        dc::DesktopAction::MiddleRelease => dc::mouse_up(dc::MouseButton::Middle, cx, cy),
        dc::DesktopAction::ScrollDown => dc::mouse_scroll(cx, cy, -action.scroll_steps),
        dc::DesktopAction::ScrollUp => dc::mouse_scroll(cx, cy, action.scroll_steps),
        dc::DesktopAction::PressKey => {
            let key = action.key.as_deref().unwrap_or("").trim();
            if key.is_empty() {
                return Err(anyhow!(crate::i18n::prompt_t(
                    "tool.desktop_control.key_required"
                )));
            }
            for index in 0..action.repeat {
                if index > 0 {
                    sleep(Duration::from_millis(10)).await;
                }
                dc::send_key_sequence(key)?;
            }
            Ok(())
        }
        dc::DesktopAction::TypeText => {
            let text = action.text.clone().unwrap_or_default();
            if text.trim().is_empty() {
                return Err(anyhow!(crate::i18n::prompt_t(
                    "tool.desktop_control.text_required"
                )));
            }
            if action.bbox.is_some() {
                dc::mouse_click(dc::MouseButton::Left, cx, cy)?;
                sleep(Duration::from_millis(30)).await;
            }
            blocking::run_cpu("desktop_plan_type_text", move || {
                dc::send_unicode_text(&text)
            })
            .await
        }
        dc::DesktopAction::Wait => Ok(()),
        dc::DesktopAction::MoveMouse => dc::smooth_move(cx, cy, action.duration_ms).await,
        dc::DesktopAction::DragDrop => {
            let to_bbox = action.to_bbox.ok_or_else(|| {
                anyhow!(crate::i18n::prompt_t(
                    "tool.desktop_control.to_bbox_required"
                ))
            })?;
            let (to_cx, to_cy) = to_pixel(&to_bbox);
            dc::mouse_down(dc::MouseButton::Left, cx, cy)?;
            let duration = if action.duration_ms > 0 {
                action.duration_ms
            } else {
                400
            };
            dc::smooth_move(to_cx, to_cy, duration).await?;
            dc::mouse_up(dc::MouseButton::Left, to_cx, to_cy)
        }
        // Plan steps could carry annotate too; the overlay event is emitted by
        // the plan loop before execution, so the action itself is a no-op.
        dc::DesktopAction::Annotate
        | dc::DesktopAction::ClearAnnotations
        | dc::DesktopAction::Zoom => Ok(()),
    }
}

struct PlanOutcome {
    screenshot: Option<dc::CapturedFrame>,
    executed: usize,
    total: usize,
    stop_reason: &'static str,
    failed_step: Option<usize>,
    step_results: Vec<Value>,
    observation_id: u64,
    capture_count: usize,
}

pub async fn tool_desktop_plan(context: &ToolContext<'_>, args: &Value) -> Result<Value> {
    ensure_plan_enabled(context.config)?;
    let control = context.config.tools.desktop_control.clone();
    let automation = context.config.tools.automation.clone();
    let steps = parse_plan_steps(args, automation.max_plan_steps)?;
    if automation.is_dry_run() {
        let planned: Vec<Value> = steps
            .iter()
            .enumerate()
            .map(|(index, step)| {
                json!({
                    "index": index,
                    "action": step.action.action_raw,
                    "requires_change": step.requires_change,
                    "expect_title": step.expect_title,
                    "expect_window_change": step.expect_window_change,
                    "expect_text": step.expect_text,
                })
            })
            .collect();
        return Ok(build_model_tool_success(
            "desktop_plan",
            "dry_run",
            format!(
                "Dry run: planned {} desktop steps; nothing was executed.",
                steps.len()
            ),
            json!({
                "dry_run": true,
                "executed_steps": 0,
                "total_steps": steps.len(),
                "stop_reason": "dry_run",
                "planned_steps": planned,
            }),
        ));
    }
    let screen = ScreenContext::detect(&control)?;
    let started_at = Instant::now();
    let mut watch = UserWatch::new(automation.pause_on_user_input);
    let mut previous = dc::capture_screenshot(
        control.capture_timeout_ms.max(100),
        Some(screen.screen_size()),
        screen.normalized(),
    )
    .await?;
    let initial_os = dc::active_window_snapshot();
    let initial_delta =
        desktop_frame_gate::observe(&context.session_id, &previous.signature, &initial_os);
    desktop_frame_gate::mark_sent(
        &context.session_id,
        initial_delta.observation_id,
        &previous.signature,
        &initial_os,
    );
    let mut observation_id = initial_delta.observation_id;
    let mut capture_count = 1usize;
    let mut executed = 0usize;
    let mut stop_reason = "completed";
    let mut failed_step = None;
    let mut step_results = Vec::new();
    let mut last_fingerprint: Option<String> = None;
    let mut repeat_count = 0usize;
    let mut last_changed = true;
    let mut last_pointer_at: Option<Instant> = None;
    for (index, step) in steps.iter().enumerate() {
        if context
            .monitor
            .as_ref()
            .is_some_and(|monitor| monitor.is_cancelled(context.session_id))
        {
            stop_reason = "cancelled";
            break;
        }
        if watch.interrupted() {
            stop_reason = "user_input";
            break;
        }
        let fingerprint = action_fingerprint(&step.action);
        if last_fingerprint.as_deref() == Some(fingerprint.as_str()) {
            repeat_count += 1;
        } else {
            repeat_count = 1;
        }
        // 已观测到画面不变时，任何相同动作都停止。中间未抓帧时只限制指针
        // 连点；显式连续按键（如撤销、退格、方向键）允许执行，需要批量重复时
        // 优先使用 press_key.repeat，避免把每一步都变成一次模型调用。
        let repeated = last_fingerprint.as_deref() == Some(fingerprint.as_str());
        let previous_observed = index > 0 && step_needs_observation(&steps, index - 1);
        if should_block_repeat(
            repeated,
            previous_observed,
            last_changed,
            repeat_count,
            &step.action.action,
        ) {
            stop_reason = "repeat_blocked";
            failed_step = Some(index);
            step_results.push(json!({
                "index": index,
                "action": step.action.action_raw,
                "ok": false,
                "error": "repeat_blocked",
            }));
            break;
        }
        // 指针动作前的 Calm 缓冲：连续快速点击之间留出最短间隔。
        if is_pointer_action(&step.action.action) {
            if let Some(last) = last_pointer_at {
                let calm = Duration::from_millis(CALM_BEFORE_POINTER_MS);
                if let Some(remaining) = calm.checked_sub(last.elapsed()) {
                    if !remaining.is_zero() {
                        sleep(remaining).await;
                    }
                }
            }
        }
        let step_started = Instant::now();
        if step.action.action == dc::DesktopAction::Annotate {
            dc::emit_dive_hud_annotate(
                context,
                &step.action.shapes,
                step.action.ttl_ms,
                screen.normalized(),
                screen.screen_size(),
            );
        } else if step.action.action == dc::DesktopAction::ClearAnnotations {
            dc::emit_dive_hud_clear_annotations(context);
        } else {
            dc::emit_dive_hud_cue(
                context,
                &step.action.action_raw,
                step.action.bbox.as_ref(),
                step.action.to_bbox.as_ref(),
                screen.normalized(),
                screen.screen_size(),
            );
        }
        if let Err(error) = execute_action(&step.action, &screen).await {
            stop_reason = "action_failed";
            failed_step = Some(index);
            step_results.push(json!({
                "index": index,
                "action": step.action.action_raw,
                "ok": false,
                "error": error.to_string(),
            }));
            break;
        }
        if is_pointer_action(&step.action.action) {
            last_pointer_at = Some(Instant::now());
        }
        watch.note_agent_action();
        executed += 1;
        let observe_after = step_needs_observation(&steps, index);
        if !observe_after {
            if matches!(step.action.action, dc::DesktopAction::Wait) || step.action.delay_ms > 0 {
                let settle = if matches!(step.action.action, dc::DesktopAction::Wait) {
                    step.action.delay_ms
                } else {
                    step.action.delay_ms.max(automation.step_settle_ms)
                };
                sleep(Duration::from_millis(settle.max(20))).await;
            }
            step_results.push(json!({
                "index": index,
                "action": step.action.action_raw,
                "ok": true,
                "observation_skipped": true,
                "observation_id": observation_id,
                "elapsed_ms": step_started.elapsed().as_millis() as u64,
            }));
            last_fingerprint = Some(fingerprint);
            continue;
        }
        let settle = if matches!(step.action.action, dc::DesktopAction::Wait) {
            step.action.delay_ms
        } else if step.action.delay_ms > 0 {
            step.action.delay_ms.max(automation.step_settle_ms)
        } else {
            automation.step_settle_ms
        };
        sleep(Duration::from_millis(settle.max(20))).await;
        capture_count += 1;
        let current = match dc::capture_screenshot(
            control.capture_timeout_ms.max(100),
            Some(screen.screen_size()),
            screen.normalized(),
        )
        .await
        {
            Ok(screenshot) => screenshot,
            Err(error) => {
                stop_reason = "capture_failed";
                failed_step = Some(index);
                step_results.push(json!({
                    "index": index,
                    "action": step.action.action_raw,
                    "ok": false,
                    "error": error.to_string(),
                }));
                break;
            }
        };
        let os = dc::active_window_snapshot();
        let delta = desktop_frame_gate::observe(&context.session_id, &current.signature, &os);
        let changed = previous.signature.changed_ratio(&current.signature);
        let mut step_ok = true;
        let mut verify_note = serde_json::Map::new();
        verify_note.insert("reason".into(), json!(delta.reason.as_str()));
        if step.requires_change {
            verify_note.insert("requires_change".into(), json!(delta.send_frame));
            if !delta.send_frame {
                step_ok = false;
                stop_reason = "no_change";
                if delta.cursor_only {
                    verify_note.insert("cursor_only".into(), json!(true));
                }
            }
        }
        if step.expect_window_change {
            let window_changed = delta.title_changed || delta.focus_changed;
            verify_note.insert("expect_window_change".into(), json!(window_changed));
            if !window_changed && step_ok {
                step_ok = false;
                stop_reason = "verify_failed";
            }
        }
        if let Some(expected_title) = step.expect_title.as_deref() {
            let present = desktop_frame_gate::title_contains(&os, expected_title);
            verify_note.insert("expect_title".into(), json!(expected_title));
            verify_note.insert("title_present".into(), json!(present));
            if !present && step_ok {
                step_ok = false;
                stop_reason = "verify_failed";
            }
        }
        if let Some(expected) = step.expect_text.as_deref() {
            if !step_ok {
                // 便宜的本地谓词已经失败，不再花一次视觉 OCR 调用。
                verify_note.insert("expect_text_skipped".into(), json!(true));
            } else {
                match dc::frame_data_url(&current).await {
                    Ok(data_url) => match ocr_screenshot(&automation, &current, &data_url).await {
                        Ok(text) => {
                            let present = text.to_lowercase().contains(&expected.to_lowercase());
                            verify_note.insert("expect_text".into(), json!(expected));
                            verify_note.insert("present".into(), json!(present));
                            verify_note.insert("ocr_preview".into(), json!(preview_text(&text)));
                            if !present {
                                step_ok = false;
                                stop_reason = "verify_failed";
                            }
                        }
                        Err(error) => {
                            // OCR 校验是用户显式要求的步骤条件；端点不可用时不能
                            // 假称通过，直接停下并把原因交回模型。
                            step_ok = false;
                            stop_reason = "ocr_unavailable";
                            verify_note.insert("expect_text".into(), json!(expected));
                            verify_note.insert("error".into(), json!(error.to_string()));
                        }
                    },
                    Err(error) => {
                        step_ok = false;
                        stop_reason = "ocr_unavailable";
                        verify_note.insert("expect_text".into(), json!(expected));
                        verify_note.insert("error".into(), json!(error.to_string()));
                    }
                }
            }
        }
        verify_note.insert(
            "active_window".into(),
            json!(os.window_title.as_deref().map(preview_text)),
        );
        let mut result = json!({
            "index": index,
            "action": step.action.action_raw,
            "ok": step_ok,
            "changed_ratio": (changed * 1000.0).round() / 1000.0,
            "frame_reason": delta.reason.as_str(),
            "observation_id": delta.observation_id,
            "frame_unchanged": !delta.send_frame,
            "elapsed_ms": step_started.elapsed().as_millis() as u64,
            "verify": Value::Object(verify_note),
        });
        if let Some(rect) = delta.dirty_rect {
            // 门控脏矩形是 0..10000 归一化坐标，转成截图像素坐标再交给模型。
            let (norm_w, norm_h) = screen.normalized();
            result["dirty_rect"] = json!(dc::scale_dirty_rect(rect, norm_w, norm_h));
        }
        step_results.push(result);
        last_fingerprint = Some(fingerprint);
        last_changed = delta.send_frame;
        if delta.send_frame {
            desktop_frame_gate::mark_sent(
                &context.session_id,
                delta.observation_id,
                &current.signature,
                &os,
            );
            observation_id = delta.observation_id;
            previous = current;
        } else {
            // 画面未变：新截的内存帧直接丢弃，继续复用上一次观测。
        }
        if !step_ok {
            failed_step = Some(index);
            break;
        }
    }
    let outcome = PlanOutcome {
        screenshot: Some(previous),
        executed,
        total: steps.len(),
        stop_reason,
        failed_step,
        step_results,
        observation_id,
        capture_count,
    };
    finish_with_screenshot(context, &control, "desktop_plan", outcome, started_at).await
}

async fn finish_with_screenshot(
    context: &ToolContext<'_>,
    control: &DesktopControlConfig,
    tool: &str,
    outcome: PlanOutcome,
    started_at: Instant,
) -> Result<Value> {
    let prompt_key = if outcome.stop_reason == "completed" {
        "tool.desktop_plan.followup_prompt"
    } else {
        "tool.desktop_plan.followup_prompt_stopped"
    };
    let summary = match outcome.stop_reason {
        "completed" => format!("Executed {} planned desktop steps.", outcome.executed),
        "user_input" => format!(
            "Stopped after {} of {} steps: manual user input was detected.",
            outcome.executed, outcome.total
        ),
        "no_change" => format!(
            "Stopped at step {}: the screen did not change.",
            outcome.failed_step.unwrap_or(outcome.executed) + 1
        ),
        "repeat_blocked" => format!(
            "Stopped at step {}: the repeated-action safety limit was reached; the previous frame was unchanged or intermediate pointer frames were not observed.",
            outcome.failed_step.unwrap_or(outcome.executed) + 1
        ),
        "verify_failed" => format!(
            "Stopped at step {}: the expected text was not found.",
            outcome.failed_step.unwrap_or(outcome.executed) + 1
        ),
        "ocr_unavailable" => format!(
            "Stopped at step {}: the OCR verification endpoint is not available.",
            outcome.failed_step.unwrap_or(outcome.executed) + 1
        ),
        "action_failed" => format!(
            "Stopped at step {}: the desktop action failed.",
            outcome.failed_step.unwrap_or(outcome.executed) + 1
        ),
        other => format!(
            "Stopped after {} of {} steps ({other}).",
            outcome.executed, outcome.total
        ),
    };
    let elapsed_ms = started_at.elapsed().as_millis() as u64;
    let completed = outcome.stop_reason == "completed";
    let status = if completed { "completed" } else { "partial" };
    let mut data = json!({
        "status": status,
        "executed_steps": outcome.executed,
        "total_steps": outcome.total,
        "stop_reason": outcome.stop_reason,
        "failed_step": outcome.failed_step,
        "step_results": outcome.step_results,
        "observation_id": outcome.observation_id,
        "capture_count": outcome.capture_count,
        "elapsed_ms": elapsed_ms,
    });
    if let Some(frame) = outcome.screenshot {
        let base_prompt = crate::i18n::prompt_t(prompt_key);
        match dc::finalize_screenshot(frame).await {
            Ok(screenshot) => {
                cleanup_old_frame(&screenshot.path, control.max_frames.max(2), tool);
                dc::persist_screenshot_to_user_container(context, &screenshot).await;
                data["normalized_width"] = json!(screenshot.norm_width);
                data["normalized_height"] = json!(screenshot.norm_height);
                data["screenshot_path"] = json!(screenshot.path.to_string_lossy().to_string());
                data["screenshot_artifact"] = json!({
                    "id": screenshot.download_url,
                    "mime": screenshot.mime,
                    "bytes": screenshot.size_bytes,
                });
                data["frame_token"] = json!(screenshot.frame_token);
                data["followup_prompt"] = json!(dc::build_followup_prompt(
                    base_prompt,
                    screenshot.norm_width,
                    screenshot.norm_height,
                ));
            }
            Err(error) => {
                tracing::warn!("desktop plan screenshot finalize failed: {error}");
                data["next_step"] = json!(
                    "No screenshot was available; call wait or desktop_control to observe again."
                );
            }
        }
    } else {
        data["next_step"] =
            json!("No screenshot was available; call wait or desktop_control to observe again.");
    }
    let mut result = build_model_tool_success(tool, status, summary.clone(), data);
    result["ok"] = json!(completed);
    if !completed {
        result["error"] = json!(summary);
    }
    Ok(result)
}

fn cleanup_old_frame(path: &std::path::Path, max_frames: usize, tool: &str) {
    if tool == "desktop_plan" {
        dc::cleanup_old_frames(path, max_frames);
    }
}

fn preview_text(text: &str) -> String {
    let trimmed = text.trim();
    trimmed.chars().take(200).collect()
}

// ---------------------------------------------------------------------------
// 兼容视觉端点：定位与 OCR
// ---------------------------------------------------------------------------

async fn vision_chat(
    base_url: &str,
    api_key: &str,
    model: &str,
    timeout_ms: u64,
    prompt: &str,
    image_data_url: &str,
) -> Result<String> {
    let endpoint = format!("{}/chat/completions", base_url.trim().trim_end_matches('/'));
    let client = reqwest::Client::builder()
        .timeout(Duration::from_millis(timeout_ms.max(500)))
        .build()?;
    let body = json!({
        "model": model.trim(),
        "temperature": 0,
        "max_tokens": 256,
        "messages": [{
            "role": "user",
            "content": [
                {"type": "text", "text": prompt},
                {"type": "image_url", "image_url": {"url": image_data_url, "detail": "high"}}
            ]
        }]
    });
    let mut request = client.post(&endpoint).json(&body);
    if !api_key.trim().is_empty() {
        request = request.bearer_auth(api_key.trim());
    }
    let response = request.send().await?;
    let status = response.status();
    let value: Value = response.json().await.unwrap_or(Value::Null);
    if !status.is_success() {
        let detail = value
            .pointer("/error/message")
            .and_then(Value::as_str)
            .unwrap_or("request failed");
        return Err(anyhow!(format!(
            "vision endpoint returned HTTP {}: {}",
            status.as_u16(),
            preview_text(detail)
        )));
    }
    let content = value
        .pointer("/choices/0/message/content")
        .and_then(|content| match content {
            Value::String(text) => Some(text.clone()),
            Value::Array(parts) => {
                let joined = parts
                    .iter()
                    .filter_map(|part| part.get("text").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join("\n");
                (!joined.is_empty()).then_some(joined)
            }
            _ => None,
        })
        .ok_or_else(|| anyhow!("vision endpoint returned no message content"))?;
    Ok(content)
}

fn parse_point(text: &str, norm_width: i32, norm_height: i32) -> Option<(i32, i32)> {
    let parse_from_value = |value: &Value| -> Option<(i32, i32)> {
        let x = value
            .get("x")
            .or_else(|| value.get("cx"))
            .and_then(Value::as_f64)?;
        let y = value
            .get("y")
            .or_else(|| value.get("cy"))
            .and_then(Value::as_f64)?;
        Some((x.round() as i32, y.round() as i32))
    };
    if let (Some(start), Some(end)) = (text.find('{'), text.rfind('}')) {
        if end > start {
            if let Ok(value) = serde_json::from_str::<Value>(&text[start..=end]) {
                if let Some(point) = parse_from_value(&value) {
                    return Some((point.0.clamp(0, norm_width), point.1.clamp(0, norm_height)));
                }
            }
        }
    }
    // 兜底：取文本里前两个数字。
    let mut numbers = Vec::new();
    let mut current = String::new();
    for ch in text.chars() {
        if ch.is_ascii_digit() || (ch == '.' && !current.is_empty()) {
            current.push(ch);
        } else if !current.is_empty() {
            if let Ok(number) = current.parse::<f64>() {
                numbers.push(number);
            }
            current.clear();
            if numbers.len() == 2 {
                break;
            }
        }
    }
    if current.len() > 0 && numbers.len() < 2 {
        if let Ok(number) = current.parse::<f64>() {
            numbers.push(number);
        }
    }
    if numbers.len() == 2 {
        Some((
            (numbers[0].round() as i32).clamp(0, norm_width),
            (numbers[1].round() as i32).clamp(0, norm_height),
        ))
    } else {
        None
    }
}

pub(crate) async fn locate_point(
    automation: &AutomationConfig,
    screenshot: &dc::CapturedFrame,
    data_url: &str,
    description: &str,
    region: Option<&dc::BBox>,
) -> Result<(i32, i32)> {
    let mut prompt = format!(
        "You are a GUI grounding model. Locate the requested UI target in this {}x{} screenshot and reply with JSON only, e.g. {{\"x\": 640, \"y\": 360, \"confidence\": 0.9}} using pixel coordinates in the screenshot's own space. Target: {}",
        screenshot.norm_width, screenshot.norm_height, description
    );
    if let Some(region) = region {
        let (cx, cy) = region.center();
        prompt.push_str(&format!(
            " Restrict the search to the region around normalized center ({cx}, {cy}) spanning x={}..{}, y={}..{} in the {}x{} space.",
            region.x1.min(region.x2),
            region.x1.max(region.x2),
            region.y1.min(region.y2),
            region.y1.max(region.y2),
            screenshot.norm_width,
            screenshot.norm_height
        ));
    }
    let content = vision_chat(
        &automation.locator_base_url,
        &automation.locator_api_key,
        &automation.locator_model,
        automation.locator_timeout_ms,
        &prompt,
        data_url,
    )
    .await?;
    parse_point(&content, screenshot.norm_width, screenshot.norm_height)
        .ok_or_else(|| anyhow!("locator endpoint did not return usable coordinates"))
}

pub(crate) async fn ocr_screenshot(
    automation: &AutomationConfig,
    screenshot: &dc::CapturedFrame,
    data_url: &str,
) -> Result<String> {
    if !automation.ocr_configured() {
        return Err(anyhow!(crate::i18n::prompt_t(
            "tool.desktop_automation.ocr_unavailable"
        )));
    }
    let prompt = format!(
        "Read all visible text in this {}x{} screenshot and reply with plain text only, preserving line breaks. Do not describe the image.",
        screenshot.norm_width, screenshot.norm_height
    );
    vision_chat(
        &automation.ocr_base_url,
        &automation.ocr_api_key,
        &automation.ocr_model,
        automation.locator_timeout_ms,
        &prompt,
        data_url,
    )
    .await
}

// ---------------------------------------------------------------------------
// desktop_locate
// ---------------------------------------------------------------------------

pub async fn tool_desktop_locate(context: &ToolContext<'_>, args: &Value) -> Result<Value> {
    ensure_locator_enabled(context.config)?;
    let control = context.config.tools.desktop_control.clone();
    let automation = context.config.tools.automation.clone();
    let obj = args.as_object().ok_or_else(|| {
        anyhow!(crate::i18n::prompt_t(
            "tool.desktop_automation.invalid_args"
        ))
    })?;
    let description = obj
        .get("description")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            anyhow!(crate::i18n::prompt_t(
                "tool.desktop_locate.description_required"
            ))
        })?;
    let region = match obj.get("bbox") {
        Some(value) if !value.is_null() => Some(dc::parse_bbox(value)?),
        _ => None,
    };
    let screen = ScreenContext::detect(&control)?;
    if let Some(region) = region.as_ref() {
        if region.out_of_bounds(screen.norm_width, screen.norm_height) {
            return Err(anyhow!(crate::i18n::prompt_t(
                "tool.desktop_control.bbox_out_of_range"
            )));
        }
    }
    let started_at = Instant::now();
    let screenshot = dc::capture_screenshot(
        control.capture_timeout_ms.max(100),
        Some(screen.screen_size()),
        screen.normalized(),
    )
    .await?;
    let data_url = dc::frame_data_url(&screenshot).await?;
    let point = locate_point(
        &automation,
        &screenshot,
        &data_url,
        description,
        region.as_ref(),
    )
    .await?;
    let mut data = json!({
        "description": description,
        "point": [point.0, point.1],
        "bbox": [point.0, point.1],
        "screen_point": [screen.to_screen(point).0, screen.to_screen(point).1],
        "normalized_width": screenshot.norm_width,
        "normalized_height": screenshot.norm_height,
        "elapsed_ms": started_at.elapsed().as_millis() as u64,
    });
    if automation.ocr_configured() {
        if let Ok(text) = ocr_screenshot(&automation, &screenshot, &data_url).await {
            data["ocr_text"] = json!(preview_text(&text));
        }
    }
    let summary = format!(
        "Located '{}' at normalized point ({}, {}).",
        description, point.0, point.1
    );
    Ok(build_model_tool_success(
        "desktop_locate",
        "completed",
        summary,
        data,
    ))
}

// ---------------------------------------------------------------------------
// desktop_watch_click
// ---------------------------------------------------------------------------

pub async fn tool_desktop_watch_click(context: &ToolContext<'_>, args: &Value) -> Result<Value> {
    ensure_locator_enabled(context.config)?;
    let control = context.config.tools.desktop_control.clone();
    let automation = context.config.tools.automation.clone();
    let obj = args.as_object().ok_or_else(|| {
        anyhow!(crate::i18n::prompt_t(
            "tool.desktop_automation.invalid_args"
        ))
    })?;
    let description = obj
        .get("description")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            anyhow!(crate::i18n::prompt_t(
                "tool.desktop_locate.description_required"
            ))
        })?;
    let region = match obj.get("bbox") {
        Some(value) if !value.is_null() => Some(dc::parse_bbox(value)?),
        _ => None,
    };
    let max_clicks = obj
        .get("max_clicks")
        .and_then(Value::as_u64)
        .unwrap_or(automation.watch_max_clicks as u64)
        .clamp(1, automation.watch_max_clicks.max(1) as u64) as usize;
    let max_ms = obj
        .get("max_ms")
        .and_then(Value::as_u64)
        .unwrap_or(automation.watch_max_ms)
        .clamp(1_000, automation.watch_max_ms.max(1_000));
    let interval_ms = obj
        .get("interval_ms")
        .and_then(Value::as_u64)
        .unwrap_or(250)
        .clamp(WATCH_MIN_INTERVAL_MS, WATCH_MAX_INTERVAL_MS);
    let screen = ScreenContext::detect(&control)?;
    if let Some(region) = region.as_ref() {
        if region.out_of_bounds(screen.norm_width, screen.norm_height) {
            return Err(anyhow!(crate::i18n::prompt_t(
                "tool.desktop_control.bbox_out_of_range"
            )));
        }
    }
    if automation.is_dry_run() {
        return Ok(build_model_tool_success(
            "desktop_watch_click",
            "dry_run",
            format!(
                "Dry run: would repeatedly click '{}' up to {} times; nothing was clicked.",
                description, max_clicks
            ),
            json!({
                "dry_run": true,
                "description": description,
                "clicks": 0,
                "max_clicks": max_clicks,
                "max_ms": max_ms,
                "interval_ms": interval_ms,
                "stop_reason": "dry_run",
            }),
        ));
    }
    let started_at = Instant::now();
    let mut watch = UserWatch::new(automation.pause_on_user_input);
    let mut clicks = 0usize;
    let mut stop_reason = "max_clicks";
    let mut last_error: Option<String> = None;
    let mut last_point: Option<(i32, i32)> = None;
    let mut point_cache: Option<(i32, i32)> = None;
    let mut unchanged_clicks = 0usize;
    let mut locator_calls = 0usize;
    let mut observation_id = 0u64;
    let mut frame_unchanged_skips = 0usize;
    let mut current = match dc::capture_screenshot(
        control.capture_timeout_ms.max(100),
        Some(screen.screen_size()),
        screen.normalized(),
    )
    .await
    {
        Ok(shot) => Some(shot),
        Err(error) => {
            stop_reason = "capture_failed";
            last_error = Some(error.to_string());
            None
        }
    };
    if let Some(shot) = current.as_ref() {
        let os = dc::active_window_snapshot();
        let delta = desktop_frame_gate::observe(&context.session_id, &shot.signature, &os);
        desktop_frame_gate::mark_sent(
            &context.session_id,
            delta.observation_id,
            &shot.signature,
            &os,
        );
        observation_id = delta.observation_id;
    }
    while let Some(shot) = current.as_ref() {
        if clicks >= max_clicks {
            stop_reason = "max_clicks";
            break;
        }
        if started_at.elapsed() >= Duration::from_millis(max_ms) {
            stop_reason = "max_ms";
            break;
        }
        if watch.interrupted() {
            stop_reason = "user_input";
            break;
        }
        // 画面没变时复用上次坐标，不再重复调用定位端点（省一次视觉请求）。
        let point = if let Some(point) = point_cache {
            point
        } else {
            locator_calls += 1;
            let locate = match dc::frame_data_url(shot).await {
                Ok(data_url) => {
                    locate_point(&automation, shot, &data_url, description, region.as_ref()).await
                }
                Err(error) => Err(error),
            };
            match locate {
                Ok(point) => {
                    point_cache = Some(point);
                    point
                }
                Err(error) => {
                    stop_reason = "locate_failed";
                    last_error = Some(error.to_string());
                    break;
                }
            }
        };
        let (cx, cy) = screen.to_screen(point);
        let hud_box = region.unwrap_or(dc::BBox {
            x1: point.0 - 40,
            y1: point.1 - 40,
            x2: point.0 + 40,
            y2: point.1 + 40,
        });
        dc::emit_dive_hud_cue(
            context,
            "left_click",
            Some(&hud_box),
            None,
            screen.normalized(),
            screen.screen_size(),
        );
        if let Err(error) = dc::mouse_click(dc::MouseButton::Left, cx, cy) {
            stop_reason = "action_failed";
            last_error = Some(error.to_string());
            break;
        }
        watch.note_agent_action();
        clicks += 1;
        last_point = Some(point);
        if clicks >= max_clicks {
            stop_reason = "max_clicks";
            break;
        }
        if started_at.elapsed() >= Duration::from_millis(max_ms) {
            stop_reason = "max_ms";
            break;
        }
        sleep(Duration::from_millis(interval_ms)).await;
        if started_at.elapsed() >= Duration::from_millis(max_ms) {
            stop_reason = "max_ms";
            break;
        }
        if watch.interrupted() {
            stop_reason = "user_input";
            break;
        }
        let next = match dc::capture_screenshot(
            control.capture_timeout_ms.max(100),
            Some(screen.screen_size()),
            screen.normalized(),
        )
        .await
        {
            Ok(shot) => shot,
            Err(error) => {
                stop_reason = "capture_failed";
                last_error = Some(error.to_string());
                break;
            }
        };
        let os = dc::active_window_snapshot();
        let delta = desktop_frame_gate::observe(&context.session_id, &next.signature, &os);
        if delta.send_frame {
            desktop_frame_gate::mark_sent(
                &context.session_id,
                delta.observation_id,
                &next.signature,
                &os,
            );
            observation_id = delta.observation_id;
            unchanged_clicks = 0;
            // 画面已变化：目标位置可能移动，下一轮必须重新定位。
            point_cache = None;
            current = Some(next);
        } else {
            // 未变化的帧直接丢弃，复用上次观测；整个过程不触碰磁盘。
            unchanged_clicks += 1;
            frame_unchanged_skips += 1;
            if unchanged_clicks >= WATCH_MAX_IDLE_CLICKS {
                stop_reason = "no_change";
                break;
            }
        }
    }
    let elapsed_ms = started_at.elapsed().as_millis() as u64;
    let mut data = json!({
        "description": description,
        "clicks": clicks,
        "max_clicks": max_clicks,
        "max_ms": max_ms,
        "interval_ms": interval_ms,
        "stop_reason": stop_reason,
        "locator_calls": locator_calls,
        "observation_id": observation_id,
        "frame_unchanged_skips": frame_unchanged_skips,
        "elapsed_ms": elapsed_ms,
    });
    if let Some(point) = last_point {
        data["last_point"] = json!([point.0, point.1]);
    }
    if let Some(error) = last_error {
        data["error"] = json!(error);
    }
    let summary = format!(
        "Click loop '{}' finished after {} click(s) ({}).",
        description, clicks, stop_reason
    );
    Ok(build_model_tool_success(
        "desktop_watch_click",
        "completed",
        summary,
        data,
    ))
}

/// 测试与低层调用可复用的归一化点解析。
pub(crate) fn describe_frame_path(path: &PathBuf) -> String {
    path.to_string_lossy().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_point_reads_json_and_plain_numbers() {
        assert_eq!(
            parse_point(r#"{"x": 100, "y": 50}"#, 1280, 720),
            Some((100, 50))
        );
        assert_eq!(parse_point("point: 640, 360", 1280, 720), Some((640, 360)));
        assert_eq!(parse_point("no coordinates", 1280, 720), None);
        assert_eq!(
            parse_point(r#"{"x": 9999, "y": -3}"#, 1280, 720),
            Some((1280, 0))
        );
    }

    #[test]
    fn plan_rejects_unknown_actions_and_caps_steps() {
        let args = json!({"steps": [{"action": "left_click", "bbox": [10, 20]}]});
        assert!(parse_plan_steps(&args, 4).is_ok());
        let too_many = json!({"steps": [
            {"action": "left_click", "bbox": [10, 20]},
            {"action": "left_click", "bbox": [10, 20]},
            {"action": "left_click", "bbox": [10, 20]}
        ]});
        assert!(parse_plan_steps(&too_many, 2).is_err());
        let bad = json!({"steps": [{"action": "explode"}]});
        assert!(parse_plan_steps(&bad, 4).is_err());
        let empty = json!({"steps": []});
        assert!(parse_plan_steps(&empty, 4).is_err());
    }

    #[test]
    fn plan_step_verify_is_not_forwarded_to_action_parser() {
        let args = json!({"steps": [{
            "action": "left_click", "bbox": [10, 20],
            "verify": {"requires_change": true, "expect_text": "Saved"}
        }]});
        let steps = parse_plan_steps(&args, 4).expect("valid step");
        assert!(steps[0].requires_change);
        assert_eq!(steps[0].expect_text.as_deref(), Some("Saved"));
    }

    #[test]
    fn observation_is_kept_at_batch_end_and_explicit_verification() {
        let args = json!({"steps": [
            {"action": "move_mouse", "bbox": [10, 20]},
            {"action": "type_text", "text": "abc"},
            {"action": "left_click", "bbox": [30, 40], "verify": {"requires_change": true}},
            {"action": "press_key", "key": "ctrl+s"}
        ]});
        let steps = parse_plan_steps(&args, 4).expect("valid plan");
        assert!(!step_needs_observation(&steps, 0));
        assert!(!step_needs_observation(&steps, 1));
        assert!(step_needs_observation(&steps, 2));
        assert!(step_needs_observation(&steps, 3));
        assert!(!step_needs_observation(&steps, 4));
    }

    #[test]
    fn repeated_keys_are_allowed_while_blind_pointer_clicks_stay_bounded() {
        assert!(!should_block_repeat(
            true,
            false,
            true,
            12,
            &dc::DesktopAction::PressKey,
        ));
        assert!(should_block_repeat(
            true,
            false,
            true,
            3,
            &dc::DesktopAction::LeftClick,
        ));
        assert!(should_block_repeat(
            true,
            true,
            false,
            2,
            &dc::DesktopAction::PressKey,
        ));
    }

    #[test]
    fn press_key_repeat_is_bounded_and_parsed() {
        let args = json!({"steps": [{"action": "press_key", "key": "ctrl+z", "repeat": 12}]});
        let steps = parse_plan_steps(&args, 12).expect("repeated undo");
        assert_eq!(steps[0].action.repeat, 12);
        let invalid = json!({"steps": [{"action": "press_key", "key": "ctrl+z", "repeat": 101}]});
        assert!(parse_plan_steps(&invalid, 12).is_err());
    }
}
