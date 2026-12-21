use super::desktop_frame_gate;
use super::{build_model_tool_success, ToolContext};
use crate::config::{Config, DesktopControlConfig};
use crate::core::blocking;
use crate::schemas::ToolSpec;
use crate::storage::USER_PRIVATE_CONTAINER_ID;
use anyhow::{anyhow, Result};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;
use tokio::time::{sleep, Duration};
use tracing::warn;

mod desktop_zoom;

pub const TOOL_DESKTOP_CONTROL: &str = "桌面控制";
pub const TOOL_DESKTOP_CONTROL_ALIAS: &str = "desktop_control";
pub const TOOL_DESKTOP_CONTROL_ALIAS_SHORT: &str = "desktop";

const MAX_WAIT_MS: u64 = 30_000;
const MAX_MOVE_DURATION_MS: u64 = 30_000;
const MAX_SCROLL_STEPS: i32 = 100;
pub(crate) const MAX_KEY_REPEAT: u64 = 100;
const MAX_INPUT_TEXT_CHARS: usize = 16 * 1024;
const MAX_KEY_CHARS: usize = 128;
const MAX_NORMALIZED_COORD: i32 = 10_000;
const MAX_ANNOTATE_SHAPES: usize = 12;
const MAX_ANNOTATE_LABEL_CHARS: usize = 60;
const MIN_ANNOTATE_TTL_MS: u64 = 1_000;
const MAX_ANNOTATE_TTL_MS: u64 = 60_000;
const DEFAULT_ANNOTATE_TTL_MS: u64 = 20_000;
/// 覆盖层首次映射后需几帧才上屏：annotate 轮询确认描边颜色出现后再截图。
const ANNOTATION_PAINT_TIMEOUT_MS: u64 = 1_500;
const ANNOTATION_PAINT_POLL_MS: u64 = 60;
const ANNOTATION_PROBE_MIN_PIXELS: usize = 12;
const MAX_SCREENSHOT_BYTES: u64 = 8 * 1024 * 1024;
// Give native menus and window state time to settle before the observation
// screenshot. The first delay is deliberately bounded; we then compare a
// small number of consecutive frames and stop as soon as the pixels settle.
// This avoids returning a stale frame while avoiding an unconditional long
// sleep for every action.
const MIN_OBSERVATION_SETTLE_MS: u64 = 320;
const OBSERVATION_PROBE_INTERVAL_MS: u64 = 120;
const OBSERVATION_QUIET_WINDOW_MS: u64 = 320;
const MAX_OBSERVATION_PROBES: usize = 10;
const MAX_OBSERVATION_DURATION_MS: u64 = 2_000;
/// One flat action object for model calls. Shared field types live in `$defs`
/// so every parameter is declared once with its description instead of being
/// repeated across nine `oneOf` branches. Keeping the root flat (instead of a
/// top-level `oneOf` with no root `properties`) is what schema-constrained tool
/// decoders need to emit real arguments rather than an empty `{}`.
/// Action-specific requirements and allowed fields are enforced again by
/// [`parse_desktop_control_args`] before native input is sent.
pub fn desktop_control_tool_spec(language: &str) -> ToolSpec {
    let t = |key: &str| crate::i18n::t_in_language(key, language);
    let bbox = json!({
        "type": "array",
        "items": {"type": "integer", "minimum": 0, "maximum": MAX_NORMALIZED_COORD},
        "anyOf": [
            {"type": "array", "items": {"type": "integer", "minimum": 0, "maximum": MAX_NORMALIZED_COORD}, "minItems": 2, "maxItems": 2},
            {"type": "array", "items": {"type": "integer", "minimum": 0, "maximum": MAX_NORMALIZED_COORD}, "minItems": 4, "maxItems": 4}
        ],
        "description": t("tool.spec.desktop_control.args.bbox")
    });
    let mut defs = serde_json::Map::new();
    defs.insert("bbox".to_string(), bbox);
    defs.insert(
        "scroll_steps".to_string(),
        json!({
            "type": "integer", "minimum": 1, "maximum": MAX_SCROLL_STEPS,
            "description": t("tool.spec.desktop_control.args.scroll_steps")
        }),
    );
    defs.insert(
        "key".to_string(),
        json!({
            "type": "string", "minLength": 1, "maxLength": MAX_KEY_CHARS,
            "description": t("tool.spec.desktop_control.args.key")
        }),
    );
    defs.insert(
        "repeat".to_string(),
        json!({
            "type": "integer", "minimum": 1, "maximum": MAX_KEY_REPEAT,
            "description": t("tool.spec.desktop_control.args.repeat")
        }),
    );
    defs.insert(
        "text".to_string(),
        json!({
            "type": "string", "minLength": 1, "maxLength": MAX_INPUT_TEXT_CHARS,
            "description": t("tool.spec.desktop_control.args.text")
        }),
    );
    defs.insert(
        "delay_ms".to_string(),
        json!({
            "type": "integer", "minimum": 0, "maximum": MAX_WAIT_MS,
            "description": t("tool.spec.desktop_control.args.delay_ms")
        }),
    );
    defs.insert(
        "duration_ms".to_string(),
        json!({
            "type": "integer", "minimum": 0, "maximum": MAX_MOVE_DURATION_MS,
            "description": t("tool.spec.desktop_control.args.duration_ms")
        }),
    );
    defs.insert(
        "shapes".to_string(),
        json!({
            "type": "array",
            "minItems": 1,
            "maxItems": MAX_ANNOTATE_SHAPES,
            "description": t("tool.spec.desktop_control.args.shapes"),
            "items": {
                "type": "object",
                "properties": {
                    "shape": {
                        "enum": ["rect", "ellipse", "arrow"],
                        "description": t("tool.spec.desktop_control.args.shape")
                    },
                    "bbox": {"$ref": "#/$defs/bbox"},
                    "to_bbox": {"$ref": "#/$defs/bbox"},
                    "label": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": MAX_ANNOTATE_LABEL_CHARS,
                        "description": t("tool.spec.desktop_control.args.label")
                    }
                },
                "required": ["shape", "bbox"],
                "additionalProperties": false
            }
        }),
    );
    defs.insert(
        "ttl_ms".to_string(),
        json!({
            "type": "integer", "minimum": MIN_ANNOTATE_TTL_MS, "maximum": MAX_ANNOTATE_TTL_MS,
            "description": t("tool.spec.desktop_control.args.ttl_ms")
        }),
    );
    let reference = |name: &str| json!({"$ref": format!("#/$defs/{name}")});
    // All fields live on one flat object; `parse_desktop_control_args` rejects
    // fields that do not belong to the selected action.
    let properties = json!({
        "action": {
            "type": "string",
            "enum": [
                "left_click",
                "left_double_click",
                "right_click",
                "middle_click",
                "left_hold",
                "right_hold",
                "middle_hold",
                "left_release",
                "right_release",
                "middle_release",
                "scroll_down",
                "scroll_up",
                "press_key",
                "type_text",
                "wait",
                "move_mouse",
                "drag_drop",
                "annotate",
                "clear_annotations",
                "zoom"
            ],
            "description": t("tool.spec.desktop_control.args.action")
        },
        // bbox stays optional: type_text without bbox types into whatever
        // control already has focus, without a synthetic click that can move the
        // caret, select existing text or dismiss a menu.
        "bbox": reference("bbox"),
        "key": reference("key"),
        "repeat": reference("repeat"),
        "text": reference("text"),
        "delay_ms": reference("delay_ms"),
        "duration_ms": reference("duration_ms"),
        "scroll_steps": reference("scroll_steps"),
        "to_bbox": reference("bbox"),
        "shapes": reference("shapes"),
        "ttl_ms": reference("ttl_ms")
    });

    ToolSpec {
        name: TOOL_DESKTOP_CONTROL.to_string(),
        title: None,
        description: t("tool.spec.desktop_control.description"),
        input_schema: json!({
            "type": "object",
            "$defs": defs,
            "properties": properties,
            "required": ["action"],
            "additionalProperties": false
        }),
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct BBox {
    pub(crate) x1: i32,
    pub(crate) y1: i32,
    pub(crate) x2: i32,
    pub(crate) y2: i32,
}

impl BBox {
    pub(crate) fn center(&self) -> (i32, i32) {
        let mut x1 = self.x1;
        let mut y1 = self.y1;
        let mut x2 = self.x2;
        let mut y2 = self.y2;
        if x1 > x2 {
            std::mem::swap(&mut x1, &mut x2);
        }
        if y1 > y2 {
            std::mem::swap(&mut y1, &mut y2);
        }
        ((x1 + x2) / 2, (y1 + y2) / 2)
    }

    /// A coordinate past the current normalized extent used to be silently
    /// clamped to the edge, which turned a wrong guess into a click on the
    /// screen border. Reject it instead, so the model can re-read
    /// `normalized_width`/`normalized_height` and retry.
    pub(crate) fn out_of_bounds(&self, norm_width: i32, norm_height: i32) -> bool {
        [self.x1, self.x2]
            .into_iter()
            .any(|value| value < 0 || value > norm_width)
            || [self.y1, self.y2]
                .into_iter()
                .any(|value| value < 0 || value > norm_height)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AnnotateShapeKind {
    Rect,
    Ellipse,
    Arrow,
}

impl AnnotateShapeKind {
    pub(crate) fn from_raw(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "rect" | "box" | "rectangle" => Some(Self::Rect),
            "ellipse" | "circle" | "oval" => Some(Self::Ellipse),
            "arrow" => Some(Self::Arrow),
            _ => None,
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Rect => "rect",
            Self::Ellipse => "ellipse",
            Self::Arrow => "arrow",
        }
    }
}

/// One temporary instruction drawn on the desktop by the Corrupt HUD overlay.
/// Coordinates are normalized like every other desktop tool bbox.
#[derive(Clone, Debug)]
pub(crate) struct AnnotateShape {
    pub(crate) kind: AnnotateShapeKind,
    pub(crate) bbox: BBox,
    pub(crate) to_bbox: Option<BBox>,
    pub(crate) label: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DesktopAction {
    LeftClick,
    LeftDoubleClick,
    RightClick,
    MiddleClick,
    LeftHold,
    RightHold,
    MiddleHold,
    LeftRelease,
    RightRelease,
    MiddleRelease,
    ScrollDown,
    ScrollUp,
    PressKey,
    TypeText,
    Wait,
    MoveMouse,
    DragDrop,
    Annotate,
    ClearAnnotations,
    /// 把最新截图的一块区域放大并叠加坐标刻度，只观察不发送输入。
    Zoom,
}

impl DesktopAction {
    pub(crate) fn from_raw(raw: &str) -> Option<Self> {
        match raw.trim() {
            "left_click" => Some(Self::LeftClick),
            "left_double_click" => Some(Self::LeftDoubleClick),
            "right_click" => Some(Self::RightClick),
            "middle_click" => Some(Self::MiddleClick),
            "left_hold" => Some(Self::LeftHold),
            "right_hold" => Some(Self::RightHold),
            "middle_hold" => Some(Self::MiddleHold),
            "left_release" => Some(Self::LeftRelease),
            "right_release" => Some(Self::RightRelease),
            "middle_release" => Some(Self::MiddleRelease),
            "scroll_down" => Some(Self::ScrollDown),
            "scroll_up" => Some(Self::ScrollUp),
            "press_key" => Some(Self::PressKey),
            "type_text" => Some(Self::TypeText),
            "wait" => Some(Self::Wait),
            "move_mouse" => Some(Self::MoveMouse),
            "drag_drop" => Some(Self::DragDrop),
            "annotate" => Some(Self::Annotate),
            "clear_annotations" => Some(Self::ClearAnnotations),
            "zoom" => Some(Self::Zoom),
            _ => None,
        }
    }
}

/// Every action name accepted by the tool schema. Used to find which actions
/// own a given field when building corrective error messages.
const DESKTOP_ACTION_NAMES: &[&str] = &[
    "left_click",
    "left_double_click",
    "right_click",
    "middle_click",
    "left_hold",
    "right_hold",
    "middle_hold",
    "left_release",
    "right_release",
    "middle_release",
    "scroll_down",
    "scroll_up",
    "press_key",
    "type_text",
    "wait",
    "move_mouse",
    "drag_drop",
    "annotate",
    "clear_annotations",
    "zoom",
];

/// Top-level fields each action accepts. Single source of truth for both
/// runtime validation and the corrective hint so the two can never drift.
fn action_allowed_fields(action: DesktopAction) -> &'static [&'static str] {
    match action {
        DesktopAction::PressKey => &["bbox", "action", "key", "repeat"],
        DesktopAction::TypeText => &["bbox", "action", "text"],
        DesktopAction::Wait => &["bbox", "action", "delay_ms"],
        DesktopAction::MoveMouse => &["bbox", "action", "duration_ms"],
        DesktopAction::DragDrop => &["bbox", "action", "to_bbox", "duration_ms"],
        DesktopAction::Annotate => &["action", "shapes", "ttl_ms"],
        DesktopAction::ClearAnnotations => &["action"],
        DesktopAction::ScrollDown | DesktopAction::ScrollUp => &["bbox", "action", "scroll_steps"],
        _ => &["bbox", "action"],
    }
}

fn actions_accepting_field(field: &str) -> Vec<&'static str> {
    DESKTOP_ACTION_NAMES
        .iter()
        .copied()
        .filter(|name| {
            DesktopAction::from_raw(name)
                .is_some_and(|action| action_allowed_fields(action).contains(&field))
        })
        .collect()
}

/// Rejected-field error that tells the model exactly how to fix the call:
/// which actions do accept the stray field (if any), and which fields the
/// chosen action allows. Actionable on the next attempt without guessing.
fn invalid_field_error(extra: &str, action_raw: &str, action: DesktopAction) -> String {
    let allowed = action_allowed_fields(action).join(", ");
    let owners = actions_accepting_field(extra);
    if owners.is_empty() {
        let suggestion = closest_field_name(extra)
            .map(|name| format!("; did you mean '{name}'?"))
            .unwrap_or_default();
        return format!(
            "field '{extra}' is not valid for desktop action '{action_raw}'{suggestion}; action '{action_raw}' accepts: {allowed}"
        );
    }
    format!(
        "field '{extra}' is not valid for desktop action '{action_raw}'; '{extra}' only applies to action {}; action '{action_raw}' accepts: {allowed}",
        owners
            .iter()
            .map(|name| format!("'{name}'"))
            .collect::<Vec<_>>()
            .join(" / ")
    )
}

/// Closest known top-level field name within a small edit distance, for typo
/// hints such as `dalay_ms` -> `delay_ms`.
fn closest_field_name(field: &str) -> Option<&'static str> {
    const KNOWN: &[&str] = &[
        "action",
        "bbox",
        "delay_ms",
        "duration_ms",
        "key",
        "scroll_steps",
        "shapes",
        "text",
        "to_bbox",
        "ttl_ms",
    ];
    let lowered = field.trim().to_ascii_lowercase();
    KNOWN
        .iter()
        .copied()
        .map(|name| (name, edit_distance(&lowered, name)))
        .filter(|(_, distance)| *distance <= 2)
        .min_by_key(|(_, distance)| *distance)
        .map(|(name, _)| name)
}

fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    let mut current = vec![0usize; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        current[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            current[j + 1] = (previous[j + 1] + 1)
                .min(current[j] + 1)
                .min(previous[j] + cost);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[b.len()]
}

pub(crate) struct DesktopControlArgs {
    /// `wait` and `press_key` never move the pointer. Scrolling without a
    /// coordinate uses the current pointer position.
    pub(crate) bbox: Option<BBox>,
    pub(crate) action: DesktopAction,
    pub(crate) action_raw: String,
    pub(crate) key: Option<String>,
    pub(crate) repeat: u64,
    pub(crate) text: Option<String>,
    pub(crate) delay_ms: u64,
    pub(crate) duration_ms: u64,
    pub(crate) scroll_steps: i32,
    pub(crate) to_bbox: Option<BBox>,
    /// `annotate` payload: temporary shapes drawn on the desktop overlay.
    pub(crate) shapes: Vec<AnnotateShape>,
    pub(crate) ttl_ms: u64,
}

/// 内存中的归一化截帧：尚未编码、未落盘。稳定性探测、定位与帧门控都只在
/// 这一层流转，避免每抓一帧就编码 PNG 并写磁盘。
pub(crate) struct CapturedFrame {
    pub(crate) rgba: Vec<u8>,
    pub(crate) width: i32,
    pub(crate) height: i32,
    pub(crate) norm_width: i32,
    pub(crate) norm_height: i32,
    pub(crate) signature: FrameSignature,
}

/// 最终要展示给模型/用户的截帧：模型图与产物文件共用同一份 JPEG 编码字节，
/// 不再落盘 PNG 后再读回解码重编码。
pub(crate) struct DesktopScreenshot {
    pub(crate) path: PathBuf,
    pub(crate) download_url: String,
    pub(crate) norm_width: i32,
    pub(crate) norm_height: i32,
    pub(crate) size_bytes: usize,
    pub(crate) signature: FrameSignature,
    pub(crate) mime: &'static str,
    pub(crate) encoded: Arc<Vec<u8>>,
    pub(crate) frame_token: u64,
}

/// 工具结果只带一个短 token；紧随其后的 follow-up 构造从内存取已编码的
/// data URL，避免再把图片写盘、读盘、解码一遍。容量有界，按最早写入淘汰。
struct FrameDataCache {
    entries: std::collections::HashMap<u64, Arc<str>>,
    order: std::collections::VecDeque<u64>,
    next: u64,
}

const FRAME_DATA_CACHE_CAP: usize = 8;

fn frame_data_cache() -> &'static Mutex<FrameDataCache> {
    static CACHE: OnceLock<Mutex<FrameDataCache>> = OnceLock::new();
    CACHE.get_or_init(|| {
        Mutex::new(FrameDataCache {
            entries: std::collections::HashMap::new(),
            order: std::collections::VecDeque::new(),
            next: 1,
        })
    })
}

fn store_frame_data_url(data_url: String) -> u64 {
    let Ok(mut cache) = frame_data_cache().lock() else {
        return 0;
    };
    let token = cache.next;
    cache.next = cache.next.wrapping_add(1).max(1);
    cache.entries.insert(token, Arc::from(data_url));
    cache.order.push_back(token);
    while cache.order.len() > FRAME_DATA_CACHE_CAP {
        if let Some(oldest) = cache.order.pop_front() {
            cache.entries.remove(&oldest);
        }
    }
    token
}

fn get_frame_data_url(token: u64) -> Option<Arc<str>> {
    if token == 0 {
        return None;
    }
    let cache = frame_data_cache().lock().ok()?;
    cache.entries.get(&token).cloned()
}

/// A screen-space rectangle owned by this process. The agent window itself
/// continuously repaints while a turn is streaming; comparing those pixels
/// would report every observation as unsettled even when the controlled
/// application has finished redrawing.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PixelRect {
    pub(crate) x: i32,
    pub(crate) y: i32,
    pub(crate) width: i32,
    pub(crate) height: i32,
}

impl PixelRect {
    pub(crate) fn normalized(
        self,
        screen_width: i32,
        screen_height: i32,
        norm_width: usize,
        norm_height: usize,
    ) -> Option<(usize, usize, usize, usize)> {
        if screen_width <= 0 || screen_height <= 0 || self.width <= 0 || self.height <= 0 {
            return None;
        }
        let left = i64::from(self.x);
        let top = i64::from(self.y);
        let right = left + i64::from(self.width);
        let bottom = top + i64::from(self.height);
        let left = left.max(0);
        let top = top.max(0);
        let right = right.min(i64::from(screen_width));
        let bottom = bottom.min(i64::from(screen_height));
        if right <= left || bottom <= top {
            return None;
        }
        let scale_x = |value: i64| {
            (value * norm_width as i64 / i64::from(screen_width)).clamp(0, norm_width as i64)
                as usize
        };
        let scale_y = |value: i64| {
            (value * norm_height as i64 / i64::from(screen_height)).clamp(0, norm_height as i64)
                as usize
        };
        let x0 = scale_x(left).saturating_sub(2);
        let y0 = scale_y(top).saturating_sub(2);
        let x1 = scale_x(right).saturating_add(2).min(norm_width);
        let y1 = scale_y(bottom).saturating_add(2).min(norm_height);
        (x1 > x0 && y1 > y0).then_some((x0, y0, x1, y1))
    }
}

/// Coarse signature of one frame: the picture is cut into 16x16 cells and each
/// cell keeps its average colour.
///
/// Exact fingerprint equality looked correct but made every desktop that blinks
/// a caret, spins a progress indicator or ticks a clock report
/// `observation_stable: false` forever, and the model dutifully answered
/// "still changing, call wait" on a screen that was already settled. Comparing
/// cells tolerates those sub-percent animations while still catching a real
/// redraw.
const FRAME_CELL_PX: usize = 16;
/// Per-channel difference that still counts as the same cell; absorbs
/// antialiasing and lossy downscaling.
const FRAME_CELL_CHANNEL_TOLERANCE: i16 = 12;
/// Share of compared cells that may change while the frame still counts as
/// settled. 0.4% of a 1280x720 frame is about 14 cells.
const FRAME_STABLE_CHANGED_RATIO: f64 = 0.004;
/// 变化帧流使用的低分辨率亮度网格：画面按归一化尺寸切成 128x72 格，只用于
/// 本地判断“画面是否真的变了”（参考 DeskDive 的变化帧门控），不进入模型上下文。
const LUMA_COLS: usize = 128;
const LUMA_ROWS: usize = 72;
/// 亮度格差值不超过该阈值时视为同一格，吸收缩放与抗锯齿噪声。
const LUMA_DIFF_TOLERANCE: i16 = 4;

#[derive(Clone, Default, PartialEq)]
pub(crate) struct FrameSignature {
    cols: usize,
    rows: usize,
    cells: Vec<Option<[u8; 3]>>,
    luma_cols: usize,
    luma_rows: usize,
    luma: Vec<Option<u8>>,
}

/// 亮度网格差异的汇总：变化比例、脏矩形（归一化 0..10000 坐标）以及是否只是
/// 光标/输入光标闪烁导致的单列窄条变化。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct FrameLumaDelta {
    pub(crate) changed_cells: usize,
    pub(crate) compared_cells: usize,
    pub(crate) changed_ratio: f64,
    pub(crate) dirty_rect: Option<[i32; 4]>,
    pub(crate) cursor_only: bool,
}

impl FrameSignature {
    /// 亮度网格差异：容忍通道差 <= `LUMA_DIFF_TOLERANCE`，并识别光标闪烁。
    pub(crate) fn luma_delta(&self, other: &Self) -> FrameLumaDelta {
        if self.luma_cols == 0
            || self.luma_cols != other.luma_cols
            || self.luma_rows != other.luma_rows
            || self.luma.len() != other.luma.len()
        {
            return FrameLumaDelta {
                changed_cells: 0,
                compared_cells: 0,
                changed_ratio: 1.0,
                dirty_rect: None,
                cursor_only: false,
            };
        }
        let mut compared = 0usize;
        let mut changed = 0usize;
        let (mut min_col, mut min_row) = (usize::MAX, usize::MAX);
        let (mut max_col, mut max_row) = (0usize, 0usize);
        for row in 0..self.luma_rows {
            let row_offset = row * self.luma_cols;
            for col in 0..self.luma_cols {
                let index = row_offset + col;
                let (Some(left), Some(right)) = (self.luma[index], other.luma[index]) else {
                    continue;
                };
                compared += 1;
                if (i16::from(left) - i16::from(right)).abs() > LUMA_DIFF_TOLERANCE {
                    changed += 1;
                    min_col = min_col.min(col);
                    min_row = min_row.min(row);
                    max_col = max_col.max(col);
                    max_row = max_row.max(row);
                }
            }
        }
        let dirty_rect = (changed > 0).then(|| {
            [
                (min_col * 10_000 / self.luma_cols) as i32,
                (min_row * 10_000 / self.luma_rows) as i32,
                ((max_col + 1) * 10_000 / self.luma_cols) as i32,
                ((max_row + 1) * 10_000 / self.luma_rows) as i32,
            ]
        });
        let bbox_cols = if changed > 0 {
            max_col - min_col + 1
        } else {
            0
        };
        // 单列窄竖条（输入光标、文本选择柄）不当作可见画面变化。
        let cursor_only = changed > 0 && bbox_cols <= 1;
        let changed_ratio = if compared == 0 {
            1.0
        } else {
            changed as f64 / compared as f64
        };
        FrameLumaDelta {
            changed_cells: changed,
            compared_cells: compared,
            changed_ratio,
            dirty_rect,
            cursor_only,
        }
    }

    /// Share of comparable cells that differ. Masked cells are skipped, so the
    /// agent's own window cannot make the ratio meaningless.
    pub(crate) fn changed_ratio(&self, other: &Self) -> f64 {
        if self.cols != other.cols || self.rows != other.rows {
            return 1.0;
        }
        let mut compared = 0usize;
        let mut changed = 0usize;
        for (left, right) in self.cells.iter().zip(other.cells.iter()) {
            let (Some(left), Some(right)) = (left, right) else {
                continue;
            };
            compared += 1;
            if (0..3).any(|index| {
                (i16::from(left[index]) - i16::from(right[index])).abs()
                    > FRAME_CELL_CHANNEL_TOLERANCE
            }) {
                changed += 1;
            }
        }
        if compared == 0 {
            // Nothing is comparable (the agent window covers the whole screen):
            // never call a masked-out view settled.
            return 1.0;
        }
        changed as f64 / compared as f64
    }
}

pub(crate) fn frame_signature(
    rgba: &[u8],
    width: usize,
    height: usize,
    masks: &[(usize, usize, usize, usize)],
) -> FrameSignature {
    if width == 0 || height == 0 {
        return FrameSignature::default();
    }
    let cols = (width + FRAME_CELL_PX - 1) / FRAME_CELL_PX;
    let rows = (height + FRAME_CELL_PX - 1) / FRAME_CELL_PX;
    let inside = |x: usize, y: usize| {
        masks
            .iter()
            .any(|&(x0, y0, x1, y1)| x >= x0 && x < x1 && y >= y0 && y < y1)
    };
    let mut cells = Vec::with_capacity(cols.saturating_mul(rows));
    for row in 0..rows {
        for col in 0..cols {
            let x0 = col * FRAME_CELL_PX;
            let y0 = row * FRAME_CELL_PX;
            let x1 = (x0 + FRAME_CELL_PX).min(width);
            let y1 = (y0 + FRAME_CELL_PX).min(height);
            if inside((x0 + x1) / 2, (y0 + y1) / 2) {
                cells.push(None);
                continue;
            }
            let mut sums = [0u64; 3];
            let mut count = 0u64;
            for y in y0..y1 {
                let row_offset = y * width;
                for x in x0..x1 {
                    let offset = (row_offset + x) * 4;
                    sums[0] += u64::from(rgba[offset]);
                    sums[1] += u64::from(rgba[offset + 1]);
                    sums[2] += u64::from(rgba[offset + 2]);
                    count += 1;
                }
            }
            if count == 0 {
                cells.push(None);
                continue;
            }
            cells.push(Some([
                (sums[0] / count) as u8,
                (sums[1] / count) as u8,
                (sums[2] / count) as u8,
            ]));
        }
    }
    // 低分辨率亮度网格：每个格取块内亮度均值（77R+150G+29B >> 8），
    // 用于变化帧门控与 ROI 比较；被自身窗口遮罩的格记为 None。
    let luma_cols = LUMA_COLS.min(width.max(1));
    let luma_rows = LUMA_ROWS.min(height.max(1));
    let mut luma = Vec::with_capacity(luma_cols.saturating_mul(luma_rows));
    for row in 0..luma_rows {
        let y0 = row * height / luma_rows;
        let y1 = ((row + 1) * height / luma_rows).max(y0 + 1).min(height);
        for col in 0..luma_cols {
            let x0 = col * width / luma_cols;
            let x1 = ((col + 1) * width / luma_cols).max(x0 + 1).min(width);
            if inside((x0 + x1) / 2, (y0 + y1) / 2) {
                luma.push(None);
                continue;
            }
            let mut sum = 0u64;
            let mut count = 0u64;
            for y in y0..y1 {
                let row_offset = y * width;
                for x in x0..x1 {
                    let offset = (row_offset + x) * 4;
                    let r = u64::from(rgba[offset]);
                    let g = u64::from(rgba[offset + 1]);
                    let b = u64::from(rgba[offset + 2]);
                    sum += (77 * r + 150 * g + 29 * b) >> 8;
                    count += 1;
                }
            }
            luma.push((count > 0).then(|| (sum / count) as u8));
        }
    }
    FrameSignature {
        cols,
        rows,
        cells,
        luma_cols,
        luma_rows,
        luma,
    }
}

/// Paint over rectangles owned by this process so the model never sees the
/// workbench or the Dive input bar in an observation frame.
fn mask_own_windows(
    rgba: &mut [u8],
    width: usize,
    height: usize,
    masks: &[(usize, usize, usize, usize)],
) {
    if width == 0 || height == 0 {
        return;
    }
    for &(x0, y0, x1, y1) in masks {
        let x1 = x1.min(width);
        let y1 = y1.min(height);
        for y in y0..y1 {
            let row_offset = y * width;
            for x in x0..x1 {
                let offset = (row_offset + x) * 4;
                if offset + 3 < rgba.len() {
                    rgba[offset] = 36;
                    rgba[offset + 1] = 36;
                    rgba[offset + 2] = 36;
                    rgba[offset + 3] = 255;
                }
            }
        }
    }
}

/// 从 `rect` 中减去 `cut`，返回剩余的至多四块矩形。
fn subtract_pixel_rect(rect: PixelRect, cut: PixelRect) -> Vec<PixelRect> {
    let (rx0, ry0) = (rect.x, rect.y);
    let (rx1, ry1) = (rect.x + rect.width, rect.y + rect.height);
    let cx0 = cut.x.max(rx0);
    let cy0 = cut.y.max(ry0);
    let cx1 = (cut.x + cut.width).min(rx1);
    let cy1 = (cut.y + cut.height).min(ry1);
    if cx1 <= cx0 || cy1 <= cy0 {
        return vec![rect];
    }
    let mut out = Vec::with_capacity(4);
    if cy0 > ry0 {
        out.push(PixelRect {
            x: rx0,
            y: ry0,
            width: rx1 - rx0,
            height: cy0 - ry0,
        });
    }
    if cy1 < ry1 {
        out.push(PixelRect {
            x: rx0,
            y: cy1,
            width: rx1 - rx0,
            height: ry1 - cy1,
        });
    }
    if cx0 > rx0 {
        out.push(PixelRect {
            x: rx0,
            y: cy0,
            width: cx0 - rx0,
            height: cy1 - cy0,
        });
    }
    if cx1 < rx1 {
        out.push(PixelRect {
            x: cx1,
            y: cy0,
            width: rx1 - cx1,
            height: cy1 - cy0,
        });
    }
    out
}

/// 依次减去所有遮挡矩形；用于只遮住本进程窗口仍露出的部分，避免把叠在
/// 本进程窗口之上的其他应用窗口一并涂掉。
fn subtract_pixel_rects(mut rects: Vec<PixelRect>, cuts: &[PixelRect]) -> Vec<PixelRect> {
    for cut in cuts {
        let mut next = Vec::new();
        for rect in rects {
            next.extend(subtract_pixel_rect(rect, *cut));
        }
        rects = next;
        if rects.is_empty() {
            break;
        }
    }
    rects
}

#[derive(Default)]
struct FrameStabilityTracker {
    previous: Option<FrameSignature>,
    quiet_since_ms: u64,
    last_changed_ratio: f64,
}

impl FrameStabilityTracker {
    fn observe(&mut self, signature: &FrameSignature, elapsed_ms: u64) -> bool {
        let changed_ratio = match self.previous.as_ref() {
            Some(previous) => previous.changed_ratio(signature),
            None => 1.0,
        };
        self.last_changed_ratio = changed_ratio;
        if changed_ratio > FRAME_STABLE_CHANGED_RATIO {
            self.quiet_since_ms = elapsed_ms;
        }
        self.previous = Some(signature.clone());
        elapsed_ms.saturating_sub(self.quiet_since_ms) >= OBSERVATION_QUIET_WINDOW_MS
    }
}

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

/// 桌面控制属于本地形态（桌面版 / 命令行）的能力：它操作的是用户这台机器
/// 的真实屏幕，服务端与云端版永远没有这个前提。这里与 `is_local_mode` 用同
/// 一套判定，避免 CLI 的 `cli` 模式被误判成"非本地"而拿不到工具。
pub fn desktop_tools_enabled(config: &Config) -> bool {
    crate::services::prompting::is_local_runtime_mode(&config.server.mode)
        && config.tools.desktop_control.enabled
}

/// Dive 模式下的 HUD 反馈：在动作真正执行前把归一化目标框与点击标记
/// 通过事件流送给桌面端覆盖层（`dive_hud` 事件）。非 Dive 请求不产生事件。
pub(crate) fn emit_dive_hud_cue(
    context: &ToolContext<'_>,
    action: &str,
    bbox: Option<&BBox>,
    to_bbox: Option<&BBox>,
    norm: (i32, i32),
    screen: (i32, i32),
) {
    if !crate::services::dive::is_dive_request(context.request_config_overrides) {
        return;
    }
    let Some(emitter) = context.event_emitter.as_ref() else {
        return;
    };
    let corners = |b: &BBox| {
        let (x1, x2) = if b.x1 <= b.x2 {
            (b.x1, b.x2)
        } else {
            (b.x2, b.x1)
        };
        let (y1, y2) = if b.y1 <= b.y2 {
            (b.y1, b.y2)
        } else {
            (b.y2, b.y1)
        };
        json!([x1, y1, x2, y2])
    };
    let Some(bbox_json) = bbox.map(corners) else {
        return;
    };
    let ripple = matches!(
        action,
        "left_click"
            | "left_double_click"
            | "right_click"
            | "middle_click"
            | "type_text"
            | "drag_drop"
    );
    let mut data = json!({
        "kind": "cue",
        "action": action,
        "bbox": bbox_json,
        "ripple": ripple,
        "norm": [norm.0, norm.1],
        "screen": [screen.0, screen.1],
    });
    if let Some(to) = to_bbox {
        data["to_bbox"] = corners(to);
    }
    emitter.emit("dive_hud", data);
}

/// 清除当前桌面临时标注（`clear_annotations` 动作）。
pub(crate) fn emit_dive_hud_clear_annotations(context: &ToolContext<'_>) {
    let Some(emitter) = context.event_emitter.as_ref() else {
        return;
    };
    emitter.emit("dive_hud", json!({ "kind": "clear_annotations" }));
}

/// 桌面临时标注：把模型要求画出的框、椭圆、箭头与文字通过 `dive_hud`
/// 事件（`kind=annotate`）送给桌面端覆盖层。普通桌面聊天与 Dive 请求都
/// 生效（标注是模型主动给用户看的提示，不依赖 Dive 模式）；是否显示由
/// 桌面端决定，标注按 TTL 自动消失。
pub(crate) fn emit_dive_hud_annotate(
    context: &ToolContext<'_>,
    shapes: &[AnnotateShape],
    ttl_ms: u64,
    norm: (i32, i32),
    screen: (i32, i32),
) {
    if shapes.is_empty() {
        return;
    }
    let Some(emitter) = context.event_emitter.as_ref() else {
        return;
    };
    emitter.emit(
        "dive_hud",
        annotate_event_payload(shapes, ttl_ms, norm, screen),
    );
}

/// 构造 `dive_hud` 的 `annotate` 事件载荷（归一化坐标 + 归一化空间 + 屏幕尺寸）。
pub(crate) fn annotate_event_payload(
    shapes: &[AnnotateShape],
    ttl_ms: u64,
    norm: (i32, i32),
    screen: (i32, i32),
) -> Value {
    let corners = |b: &BBox| {
        let (x1, x2) = if b.x1 <= b.x2 {
            (b.x1, b.x2)
        } else {
            (b.x2, b.x1)
        };
        let (y1, y2) = if b.y1 <= b.y2 {
            (b.y1, b.y2)
        } else {
            (b.y2, b.y1)
        };
        json!([x1, y1, x2, y2])
    };
    let items: Vec<Value> = shapes
        .iter()
        .map(|shape| {
            let mut item = json!({
                "shape": shape.kind.as_str(),
                "bbox": corners(&shape.bbox),
            });
            if let Some(to) = shape.to_bbox.as_ref() {
                item["to_bbox"] = corners(to);
            }
            if let Some(label) = shape.label.as_ref() {
                item["label"] = json!(label);
            }
            item
        })
        .collect();
    json!({
        "kind": "annotate",
        "shapes": items,
        "ttl_ms": ttl_ms,
        "norm": [norm.0, norm.1],
        "screen": [screen.0, screen.1],
    })
}

/// 一条待验证的标注描边区域：归一化截图坐标下的矩形与描边颜色。
/// 覆盖层描边是不透明纯色，在新鲜截图里找到这些颜色即说明标注已上屏。
#[derive(Clone, Debug)]
struct AnnotationProbe {
    rect: [u32; 4],
    color: [u8; 3],
}

const HUD_MARK_CYAN: [u8; 3] = [0x38, 0xBD, 0xF8];
const HUD_MARK_AMBER: [u8; 3] = [0xFF, 0xD1, 0x66];

fn shape_corners(bbox: &BBox) -> (i32, i32, i32, i32) {
    (
        bbox.x1.min(bbox.x2),
        bbox.y1.min(bbox.y2),
        bbox.x1.max(bbox.x2),
        bbox.y1.max(bbox.y2),
    )
}

fn annotation_probes(shapes: &[AnnotateShape], norm: (i32, i32)) -> Vec<AnnotationProbe> {
    let (nw, nh) = (norm.0.max(1), norm.1.max(1));
    let clamp_rect = |x1: i32, y1: i32, x2: i32, y2: i32| -> Option<[u32; 4]> {
        let x1 = x1.clamp(0, nw);
        let y1 = y1.clamp(0, nh);
        let x2 = x2.clamp(0, nw);
        let y2 = y2.clamp(0, nh);
        (x2 > x1 && y2 > y1).then_some([x1 as u32, y1 as u32, x2 as u32, y2 as u32])
    };
    let mut probes = Vec::new();
    for shape in shapes {
        let (x1, y1, x2, y2) = shape_corners(&shape.bbox);
        if shape.kind == AnnotateShapeKind::Arrow {
            let Some(to) = shape.to_bbox.as_ref() else {
                continue;
            };
            let (tx1, ty1, tx2, ty2) = shape_corners(to);
            // 箭翼最大 22px，探测区多留一点包住整个箭头。
            if let Some(rect) = clamp_rect(
                x1.min(tx1) - 28,
                y1.min(ty1) - 28,
                x2.max(tx2) + 28,
                y2.max(ty2) + 28,
            ) {
                probes.push(AnnotationProbe {
                    rect,
                    color: HUD_MARK_AMBER,
                });
            }
        } else if let Some(rect) = clamp_rect(x1 - 6, y1 - 6, x2 + 6, y2 + 6) {
            probes.push(AnnotationProbe {
                rect,
                color: HUD_MARK_CYAN,
            });
        }
    }
    probes
}

/// 在内存截帧里查找每条标注的描边颜色；全部找到才算已上屏（抗锯齿/混色按
/// ±24 容差）。不经过文件解码。
fn annotation_pixels_present(
    rgba: &[u8],
    width: u32,
    height: u32,
    probes: &[AnnotationProbe],
) -> bool {
    if probes.is_empty() {
        return false;
    }
    let pixel = |x: u32, y: u32| -> [u8; 4] {
        let offset = ((y * width + x) * 4) as usize;
        [
            rgba[offset],
            rgba[offset + 1],
            rgba[offset + 2],
            rgba[offset + 3],
        ]
    };
    probes.iter().all(|probe| {
        let [x1, y1, x2, y2] = probe.rect;
        let x2 = x2.min(width);
        let y2 = y2.min(height);
        let mut hits = 0usize;
        for y in y1..y2 {
            for x in x1..x2 {
                let value = pixel(x, y);
                if value[0].abs_diff(probe.color[0]) <= 24
                    && value[1].abs_diff(probe.color[1]) <= 24
                    && value[2].abs_diff(probe.color[2]) <= 24
                {
                    hits += 1;
                    if hits >= ANNOTATION_PROBE_MIN_PIXELS {
                        return true;
                    }
                }
            }
        }
        false
    })
}

/// 轮询新鲜截图，直到覆盖层把标注画到屏幕上（首次映射可能慢于一个合成帧）。
async fn wait_for_annotation_paint(
    config: &DesktopControlConfig,
    shapes: &[AnnotateShape],
    norm: (i32, i32),
    screen: (i32, i32),
) -> bool {
    let probes = annotation_probes(shapes, norm);
    if probes.is_empty() {
        return false;
    }
    let started = Instant::now();
    loop {
        let mut shot = match capture_screenshot(
            config.capture_timeout_ms.max(100),
            Some(screen),
            norm,
        )
        .await
        {
            Ok(shot) => shot,
            Err(_) => return false,
        };
        let probes_for_cpu = probes.clone();
        let rgba = std::mem::take(&mut shot.rgba);
        let width = shot.width.max(0) as u32;
        let height = shot.height.max(0) as u32;
        let painted = blocking::run_cpu("desktop_annotation_probe", move || {
            Ok(annotation_pixels_present(
                &rgba,
                width,
                height,
                &probes_for_cpu,
            ))
        })
        .await
        .unwrap_or(false);
        if painted {
            return true;
        }
        if started.elapsed().as_millis() as u64 >= ANNOTATION_PAINT_TIMEOUT_MS {
            return false;
        }
        sleep(Duration::from_millis(ANNOTATION_PAINT_POLL_MS)).await;
    }
}

pub async fn tool_desktop_control(context: &ToolContext<'_>, args: &Value) -> Result<Value> {
    ensure_desktop_enabled(context.config)?;
    let payload = parse_desktop_control_args(args)?;
    if context.config.tools.automation.is_dry_run() {
        return Ok(build_model_tool_success(
            "desktop_control",
            "dry_run",
            format!(
                "Dry run: would perform desktop action {}. No input was sent.",
                payload.action_raw
            ),
            json!({
                "action": payload.action_raw,
                "action_applied": false,
                "dry_run": true,
            }),
        ));
    }
    let started_at = Instant::now();
    let config = context.config.tools.desktop_control.clone();

    let (screen_width, screen_height) = screen_size()?;
    // The configured width/height pair is a bounding box, not a target aspect
    // ratio: the observation keeps the screen aspect and never enlarges a
    // smaller screen. A 1920x1080 desktop therefore stays 1920x1080 (1:1 with
    // the screen), so a 24px taskbar icon remains 24px for the model instead
    // of being shrunk to 16px by an intermediate normalization step. Larger
    // screens scale down into the box, and the reported normalized size is
    // still exactly the attached screenshot's pixel size.
    let (norm_width, norm_height) = fit_normalized_size(
        screen_width,
        screen_height,
        config.norm_width.max(1),
        config.norm_height.max(1),
    );

    if payload
        .bbox
        .as_ref()
        .is_some_and(|bbox| bbox.out_of_bounds(norm_width, norm_height))
    {
        return Err(anyhow!(format!(
            "{} (normalized {norm_width}x{norm_height})",
            crate::i18n::prompt_t("tool.desktop_control.bbox_out_of_range")
        )));
    }
    if payload
        .to_bbox
        .as_ref()
        .is_some_and(|target| target.out_of_bounds(norm_width, norm_height))
    {
        return Err(anyhow!(format!(
            "{} (normalized {norm_width}x{norm_height})",
            crate::i18n::prompt_t("tool.desktop_control.bbox_out_of_range")
        )));
    }
    for shape in &payload.shapes {
        let out = shape.bbox.out_of_bounds(norm_width, norm_height)
            || shape
                .to_bbox
                .as_ref()
                .is_some_and(|target| target.out_of_bounds(norm_width, norm_height));
        if out {
            return Err(anyhow!(format!(
                "{} (normalized {norm_width}x{norm_height})",
                crate::i18n::prompt_t("tool.desktop_control.bbox_out_of_range")
            )));
        }
    }
    if payload.action == DesktopAction::Annotate {
        emit_dive_hud_annotate(
            context,
            &payload.shapes,
            payload.ttl_ms,
            (norm_width, norm_height),
            (screen_width, screen_height),
        );
        // 覆盖层首次映射后要过几帧才上屏；先轮询确认标注已画出来，再截稳定帧，
        // 否则返回的截图是标注出现前的旧画面，模型无法核对位置。
        let overlay_confirmed = wait_for_annotation_paint(
            &config,
            &payload.shapes,
            (norm_width, norm_height),
            (screen_width, screen_height),
        )
        .await;
        let observation = capture_stable_screenshot(
            &config,
            false,
            Some((screen_width, screen_height)),
            (norm_width, norm_height),
        )
        .await;
        let drawn = annotate_event_payload(
            &payload.shapes,
            payload.ttl_ms,
            (norm_width, norm_height),
            (screen_width, screen_height),
        );
        let mut data = json!({
            "action": payload.action_raw,
            "action_applied": true,
            "annotated": payload.shapes.len(),
            "ttl_ms": payload.ttl_ms,
            "normalized_width": norm_width,
            "normalized_height": norm_height,
            "overlay_confirmed": overlay_confirmed,
            "drawn": drawn["shapes"],
        });
        match observation {
            Ok((frame, settled_ms, stable, change_ratio)) => match finalize_screenshot(frame).await
            {
                Ok(screenshot) => {
                    cleanup_old_frames(&screenshot.path, config.max_frames.max(2));
                    persist_screenshot_to_user_container(context, &screenshot).await;
                    data["observation_stable"] = json!(stable);
                    data["observation_settled_ms"] = json!(settled_ms);
                    if !stable {
                        data["observation_change_ratio"] =
                            json!((change_ratio * 1000.0).round() / 1000.0);
                    }
                    data["screenshot_path"] = json!(screenshot.path.to_string_lossy().to_string());
                    data["screenshot_artifact"] = json!({
                        "id": screenshot.download_url,
                        "mime": screenshot.mime,
                        "bytes": screenshot.size_bytes,
                    });
                    data["frame_token"] = json!(screenshot.frame_token);
                    data["followup_prompt"] = json!(build_followup_prompt(
                        crate::i18n::prompt_t("tool.desktop_control.followup_prompt"),
                        screenshot.norm_width,
                        screenshot.norm_height,
                    ));
                }
                Err(err) => {
                    warn!("desktop annotate screenshot finalize failed: {err}");
                    data["observation_error"] = json!(err.to_string());
                }
            },
            Err(err) => {
                warn!("desktop observation failed after annotate: {err}");
                data["observation_error"] = json!(err.to_string());
            }
        }
        return Ok(build_model_tool_success(
            "desktop_control",
            "completed",
            if overlay_confirmed {
                format!(
                    "Drew {} temporary annotation shape(s) on the desktop for {} ms; verify in the screenshot that the marks sit on the intended target.",
                    payload.shapes.len(),
                    payload.ttl_ms
                )
            } else {
                format!(
                    "Drew {} temporary annotation shape(s) for {} ms, but the overlay paint was not confirmed within {ANNOTATION_PAINT_TIMEOUT_MS} ms; the screenshot may not show them.",
                    payload.shapes.len(),
                    payload.ttl_ms
                )
            },
            data,
        ));
    }
    if payload.action == DesktopAction::ClearAnnotations {
        emit_dive_hud_clear_annotations(context);
        return Ok(build_model_tool_success(
            "desktop_control",
            "completed",
            "Cleared temporary desktop annotations.",
            json!({
                "action": payload.action_raw,
                "action_applied": true,
                "normalized_width": norm_width,
                "normalized_height": norm_height,
            }),
        ));
    }
    // zoom 只观察不发送输入：放大最新截图的一块区域并叠加原截图像素刻度，
    // 小目标在放大图里量出精确像素 bbox 后，再用同一个坐标系去点击。
    if payload.action == DesktopAction::Zoom {
        let bbox = payload
            .bbox
            .as_ref()
            .ok_or_else(|| anyhow!(crate::i18n::prompt_t("tool.desktop_control.bbox_required")))?;
        let plan = desktop_zoom::plan_zoom(bbox, norm_width, norm_height)?;
        if !desktop_zoom::adds_information(&plan, norm_width, norm_height) {
            return Ok(build_model_tool_success(
                "desktop_control",
                "no_op",
                "The requested zoom covers the full screenshot at 1x and adds no information. Use the latest full screenshot, zoom a smaller target region, or use desktop_locate when available.",
                json!({
                    "action": payload.action_raw,
                    "action_applied": false,
                    "no_op": true,
                    "reason": "zoom_no_new_information",
                    "normalized_width": norm_width,
                    "normalized_height": norm_height,
                    "next_step": "Use the latest full screenshot, zoom a smaller target region, or use desktop_locate when available."
                }),
            ));
        }
        let norm = (norm_width, norm_height);
        let (full, settled_ms, stable, change_ratio) =
            capture_stable_screenshot(&config, false, Some((screen_width, screen_height)), norm)
                .await?;
        let full_width = full.width;
        let full_height = full.height;
        let signature = full.signature;
        let full_rgba = full.rgba;
        let zoom_frame =
            blocking::run_cpu("desktop_zoom_render", move || -> Result<CapturedFrame> {
                let source =
                    image::RgbaImage::from_raw(full_width as u32, full_height as u32, full_rgba)
                        .ok_or_else(|| anyhow!("open screenshot failed"))?;
                let rgba = desktop_zoom::render_zoom_rgba(&source, &plan)?;
                Ok(CapturedFrame {
                    rgba,
                    width: plan.out_width as i32,
                    height: plan.out_height as i32,
                    norm_width,
                    norm_height,
                    signature,
                })
            })
            .await?;
        let screenshot = finalize_screenshot(zoom_frame).await?;
        cleanup_old_frames(&screenshot.path, config.max_frames.max(2));
        persist_screenshot_to_user_container(context, &screenshot).await;
        let followup_prompt = crate::i18n::prompt_t_with_params(
            "tool.desktop_control.followup_prompt_zoom",
            &std::collections::HashMap::from([
                ("screen_w".to_string(), norm_width.to_string()),
                ("screen_h".to_string(), norm_height.to_string()),
                ("x1".to_string(), plan.x1.to_string()),
                ("y1".to_string(), plan.y1.to_string()),
                ("x2".to_string(), plan.x2.to_string()),
                ("y2".to_string(), plan.y2.to_string()),
                ("scale".to_string(), plan.scale.to_string()),
                ("out_w".to_string(), plan.out_width.to_string()),
                ("out_h".to_string(), plan.out_height.to_string()),
                (
                    "ruler_left".to_string(),
                    desktop_zoom::RULER_LEFT.to_string(),
                ),
                ("ruler_top".to_string(), desktop_zoom::RULER_TOP.to_string()),
            ]),
        );
        let mut data = json!({
            "action": payload.action_raw,
            "action_applied": true,
            "observation_stable": stable,
            "observation_settled_ms": settled_ms,
            "normalized_width": norm_width,
            "normalized_height": norm_height,
            "zoom": {
                "region": [plan.x1, plan.y1, plan.x2, plan.y2],
                "scale": plan.scale,
                "grid_step": plan.grid_step,
                "image_size": [plan.out_width, plan.out_height],
                "ruler_margins": [desktop_zoom::RULER_LEFT, desktop_zoom::RULER_TOP],
                "content_origin": [desktop_zoom::RULER_LEFT, desktop_zoom::RULER_TOP],
                "coordinate_transform": {
                    "from": "zoom_output_pixels",
                    "to": "original_screenshot_pixels",
                    "region_origin": [plan.x1, plan.y1],
                    "content_origin": [desktop_zoom::RULER_LEFT, desktop_zoom::RULER_TOP],
                    "scale": plan.scale,
                    "x_original": format!("{} + (zoom_x - {}) / {}", plan.x1, desktop_zoom::RULER_LEFT, plan.scale),
                    "y_original": format!("{} + (zoom_y - {}) / {}", plan.y1, desktop_zoom::RULER_TOP, plan.scale),
                    "exact": true
                }
            },
            "screenshot_path": screenshot.path.to_string_lossy().to_string(),
            "screenshot_artifact": {
                "id": screenshot.download_url,
                "mime": screenshot.mime,
                "bytes": screenshot.size_bytes,
            },
            "frame_token": screenshot.frame_token,
            "followup_prompt": followup_prompt,
        });
        if !stable {
            data["observation_change_ratio"] = json!((change_ratio * 1000.0).round() / 1000.0);
        }
        return Ok(build_model_tool_success(
            "desktop_control",
            "completed",
            format!(
                "Zoomed region x {}..{}, y {}..{} by {}x (image {}x{}); read the target bbox from the ruler.",
                plan.x1, plan.x2, plan.y1, plan.y2, plan.scale, plan.out_width, plan.out_height
            ),
            data,
        ));
    }
    let screen_max_x = (screen_width - 1).max(0);
    let screen_max_y = (screen_height - 1).max(0);
    let (cx, cy) = match payload.bbox.as_ref() {
        Some(bbox) => {
            let (cx_norm, cy_norm) = bbox.center();
            (
                map_coord(cx_norm, (norm_width - 1).max(0), screen_max_x),
                map_coord(cy_norm, (norm_height - 1).max(0), screen_max_y),
            )
        }
        None if matches!(
            payload.action,
            DesktopAction::ScrollDown | DesktopAction::ScrollUp
        ) =>
        {
            cursor_pos().unwrap_or((0, 0))
        }
        None => (0, 0),
    };
    let wait_action = matches!(payload.action, DesktopAction::Wait);
    let wait_ms = payload.delay_ms.min(MAX_WAIT_MS);
    if !wait_action {
        emit_dive_hud_cue(
            context,
            &payload.action_raw,
            payload.bbox.as_ref(),
            payload.to_bbox.as_ref(),
            (norm_width, norm_height),
            (screen_width, screen_height),
        );
    }
    if wait_action {
        if wait_ms > 0 {
            sleep(Duration::from_millis(wait_ms)).await;
        }
    }

    match payload.action {
        DesktopAction::LeftClick => {
            mouse_click(MouseButton::Left, cx, cy)?;
        }
        DesktopAction::LeftDoubleClick => {
            mouse_double_click(MouseButton::Left, cx, cy)?;
        }
        DesktopAction::RightClick => {
            mouse_click(MouseButton::Right, cx, cy)?;
        }
        DesktopAction::MiddleClick => {
            mouse_click(MouseButton::Middle, cx, cy)?;
        }
        DesktopAction::LeftHold => {
            mouse_down(MouseButton::Left, cx, cy)?;
        }
        DesktopAction::RightHold => {
            mouse_down(MouseButton::Right, cx, cy)?;
        }
        DesktopAction::MiddleHold => {
            mouse_down(MouseButton::Middle, cx, cy)?;
        }
        DesktopAction::LeftRelease => {
            mouse_up(MouseButton::Left, cx, cy)?;
        }
        DesktopAction::RightRelease => {
            mouse_up(MouseButton::Right, cx, cy)?;
        }
        DesktopAction::MiddleRelease => {
            mouse_up(MouseButton::Middle, cx, cy)?;
        }
        DesktopAction::ScrollDown => {
            mouse_scroll(cx, cy, -payload.scroll_steps)?;
        }
        DesktopAction::ScrollUp => {
            mouse_scroll(cx, cy, payload.scroll_steps)?;
        }
        DesktopAction::PressKey => {
            let key = payload
                .key
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| {
                    anyhow!(crate::i18n::prompt_t("tool.desktop_control.key_required"))
                })?;
            for index in 0..payload.repeat {
                if index > 0 {
                    sleep(Duration::from_millis(10)).await;
                }
                send_key_sequence(key)?;
            }
        }
        DesktopAction::TypeText => {
            let text = payload.text.as_deref().unwrap_or("").to_string();
            if text.trim().is_empty() {
                return Err(anyhow!(crate::i18n::prompt_t(
                    "tool.desktop_control.text_required"
                )));
            }
            // Only an explicit bbox clicks to focus. Most callers have just
            // clicked the field in a previous action; clicking it again moves
            // the caret to the bbox centre and can select or replace the text
            // that is already there.
            if payload.bbox.is_some() {
                mouse_click(MouseButton::Left, cx, cy)?;
                sleep(Duration::from_millis(30)).await;
            }
            // A long unicode typing run opens the X display or builds input
            // arrays for every character; keep it off the async workers.
            let text_to_send = text.clone();
            blocking::run_cpu("desktop_type_text", move || {
                send_unicode_text(&text_to_send)
            })
            .await?;
        }
        DesktopAction::Wait => {}
        DesktopAction::MoveMouse => {
            smooth_move(cx, cy, payload.duration_ms).await?;
        }
        DesktopAction::DragDrop => {
            let to_bbox = payload.to_bbox.ok_or_else(|| {
                anyhow!(crate::i18n::prompt_t(
                    "tool.desktop_control.to_bbox_required"
                ))
            })?;
            let (to_cx_norm_raw, to_cy_norm_raw) = to_bbox.center();
            let to_cx = map_coord(to_cx_norm_raw, (norm_width - 1).max(0), screen_max_x);
            let to_cy = map_coord(to_cy_norm_raw, (norm_height - 1).max(0), screen_max_y);
            mouse_down(MouseButton::Left, cx, cy)?;
            let drag_duration = if payload.duration_ms > 0 {
                payload.duration_ms
            } else {
                400
            };
            smooth_move(to_cx, to_cy, drag_duration).await?;
            mouse_up(MouseButton::Left, to_cx, to_cy)?;
        }
        // Handled above, before any screenshot or native input is involved.
        DesktopAction::Annotate | DesktopAction::ClearAnnotations => {}
        // Handled above: zoom returns a magnified crop and never reaches input.
        DesktopAction::Zoom => {}
    }

    // Even an explicit wait may end while the application is still updating.
    // It skips only the initial action delay; the same quiet-window check
    // still prevents a fresh but unsettled frame from being called stable.
    let observation = capture_stable_screenshot(
        &config,
        !wait_action,
        Some((screen_width, screen_height)),
        (norm_width, norm_height),
    )
    .await;
    // Native input has already been delivered when the capture fails. Turning
    // that into a tool error would hide the applied action and invite the model
    // to repeat a click on a screen it never saw, so the two outcomes are
    // reported separately and the action stays truthful.
    let (
        screenshot,
        observation_settled_ms,
        observation_stable,
        observation_change_ratio,
        observation_error,
    ) = match observation {
        Ok((screenshot, settled_ms, stable, changed_ratio)) => {
            (Some(screenshot), settled_ms, stable, changed_ratio, None)
        }
        Err(err) => {
            warn!(
                "desktop observation failed after {}: {err}",
                payload.action_raw
            );
            (None, 0, false, 0.0, Some(err.to_string()))
        }
    };
    let elapsed_ms = started_at.elapsed().as_millis() as u64;
    // 变化帧门控：与上一张已发给模型的截图比较。输入类动作即便画面差异很小
    // 也可能改变控件状态（勾选框、开关、焦点），不能对模型说“没变”，所以
    // 一律附上新截图；纯观察的 wait 在画面未变时省掉附图，只报告
    // observation_id 与 frame_unchanged，避免在长会话里堆积重复截图。
    let gate_os = active_window_snapshot();
    let mut observation_id: Option<u64> = None;
    let mut frame_unchanged = false;
    let mut change_reason: Option<String> = None;
    let mut dirty_rect_px: Option<[i32; 4]> = None;
    if let Some(shot) = screenshot.as_ref() {
        let delta = desktop_frame_gate::observe(&context.session_id, &shot.signature, &gate_os);
        change_reason = Some(delta.reason.as_str().to_string());
        dirty_rect_px = delta
            .dirty_rect
            .map(|rect| scale_dirty_rect(rect, norm_width, norm_height));
        let (attach, id) =
            observation_attachment(wait_action, delta.send_frame, delta.observation_id);
        observation_id = Some(id);
        if attach {
            // 输入类动作持续附图时，门控编号也要随实际附图递增，保持
            // observation_id 与模型见过的帧一一对应。
            desktop_frame_gate::mark_sent(&context.session_id, id, &shot.signature, &gate_os);
        } else {
            frame_unchanged = true;
            // 未变化的帧只停留在内存里，不写盘也不入上下文。
        }
    }
    let (summary, prompt) = if frame_unchanged {
        (
            format!("Waited {wait_ms}ms: the screen is unchanged."),
            crate::i18n::prompt_t_with_params(
                "tool.desktop_control.frame_unchanged",
                &std::collections::HashMap::from([(
                    "observation_id".to_string(),
                    observation_id.unwrap_or(0).to_string(),
                )]),
            ),
        )
    } else {
        match screenshot.as_ref() {
            Some(_) => {
                let prompt_key = if !observation_stable {
                    "tool.desktop_control.followup_prompt_unsettled"
                } else if wait_action {
                    "tool.desktop_control.followup_prompt_wait"
                } else {
                    "tool.desktop_control.followup_prompt"
                };
                let summary = if wait_action {
                    format!("Waited {wait_ms}ms and captured a desktop screenshot.")
                } else {
                    format!("Completed desktop action {}.", payload.action_raw)
                };
                (summary, crate::i18n::prompt_t(prompt_key))
            }
            None => (
                format!(
                    "Desktop action {} was applied, but the screenshot failed.",
                    payload.action_raw
                ),
                crate::i18n::prompt_t("tool.desktop_control.followup_prompt_no_frame"),
            ),
        }
    };
    let mut data = json!({
        "action": payload.action_raw,
        "action_applied": true,
        "observation_stable": observation_stable,
        "observation_settled_ms": observation_settled_ms,
        "normalized_width": norm_width,
        "normalized_height": norm_height,
        "elapsed_ms": elapsed_ms,
    });
    if let Some(id) = observation_id {
        data["observation_id"] = json!(id);
    }
    if let Some(reason) = change_reason {
        data["change_reason"] = json!(reason);
    }
    if frame_unchanged {
        data["frame_unchanged"] = json!(true);
    }
    if let Some(rect) = dirty_rect_px {
        data["dirty_rect"] = json!(rect);
    }
    if !observation_stable {
        // Tell the model how much actually moved: a caret flicker and a busy
        // progress bar both land here, but only one of them is worth a retry.
        data["observation_change_ratio"] =
            json!((observation_change_ratio * 1000.0).round() / 1000.0);
    }
    if let Some(error) = observation_error.as_deref() {
        data["observation_error"] = json!(error);
        // Without a frame there is no followup message, so the model only sees
        // this tool result: the recovery instruction has to travel inside it.
        data["next_step"] = json!(prompt);
    }
    if frame_unchanged {
        // 没有附图就没有 follow-up 消息，未变化的说明要随工具结果一起带给模型。
        data["next_step"] = json!(prompt);
    }
    if !frame_unchanged {
        if let Some(frame) = screenshot {
            // Intermediate stability probes have already been discarded. The
            // model receives only this latest post-action frame; encode once
            // in memory and reuse the same bytes for the artifact copy.
            match finalize_screenshot(frame).await {
                Ok(screenshot) => {
                    cleanup_old_frames(&screenshot.path, config.max_frames.max(2));
                    persist_screenshot_to_user_container(context, &screenshot).await;
                    data["screenshot_path"] = json!(screenshot.path.to_string_lossy().to_string());
                    data["screenshot_artifact"] = json!({
                        "id": screenshot.download_url,
                        "mime": screenshot.mime,
                        "bytes": screenshot.size_bytes,
                    });
                    data["frame_token"] = json!(screenshot.frame_token);
                    data["followup_prompt"] = json!(build_followup_prompt(
                        prompt.clone(),
                        screenshot.norm_width,
                        screenshot.norm_height,
                    ));
                }
                Err(err) => {
                    warn!("desktop screenshot finalize failed: {err}");
                    data["observation_error"] = json!(err.to_string());
                    data["next_step"] = json!(crate::i18n::prompt_t(
                        "tool.desktop_control.followup_prompt_no_frame"
                    ));
                }
            }
        }
    }
    Ok(build_model_tool_success(
        "desktop_control",
        "completed",
        summary,
        data,
    ))
}

pub async fn build_followup_user_message(result_data: &Value) -> Result<Option<Value>> {
    // An action can be applied without producing a frame (capture failure);
    // there is nothing visual to attach and the tool result already says so.
    let Some(payload) = parse_followup_payload(result_data)? else {
        return Ok(None);
    };
    let current_data_url = match payload.frame_token.and_then(get_frame_data_url) {
        Some(url) => url.to_string(),
        None => read_screenshot_data_url(&payload.current_path).await?,
    };
    let mut content = vec![json!({ "type": "text", "text": payload.prompt })];
    content.push(json!({
        "type": "text",
        "text": crate::i18n::prompt_t_with_params(
            "tool.read_image.followup_path_hint",
            &std::collections::HashMap::from([(
                "path".to_string(),
                payload.current_path.to_string_lossy().to_string(),
            )]),
        )
    }));
    content.push(json!({
        "type": "image_url",
        "image_url": { "url": current_data_url, "detail": "high" }
    }));
    Ok(Some(json!({
        "role": "user",
        "content": content
    })))
}

fn parse_followup_payload(result_data: &Value) -> Result<Option<FollowupPayload>> {
    let obj = result_data
        .as_object()
        .ok_or_else(|| anyhow!(crate::i18n::prompt_t("tool.desktop_control.capture_failed")))?;
    let Some(current_path) = obj
        .get("screenshot_path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return Ok(None);
    };
    let prompt = obj
        .get("followup_prompt")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| crate::i18n::prompt_t("tool.desktop_control.followup_prompt"));
    Ok(Some(FollowupPayload {
        current_path: PathBuf::from(current_path),
        prompt,
        frame_token: obj.get("frame_token").and_then(Value::as_u64),
    }))
}

pub(crate) async fn read_screenshot_data_url(path: &Path) -> Result<String> {
    let bytes = tokio::fs::read(path)
        .await
        .map_err(|_| anyhow!(crate::i18n::prompt_t("tool.desktop_control.capture_failed")))?;
    if bytes.len() as u64 > MAX_SCREENSHOT_BYTES {
        return Err(anyhow!(crate::i18n::prompt_t(
            "tool.desktop_control.capture_too_large"
        )));
    }
    let (bytes, mime) = crate::core::blocking::run_cpu("desktop_screenshot_view", move || {
        crate::services::chat_media::encode_model_ready_image_bytes(&bytes, "image/png")
    })
    .await?;
    Ok(format!("data:{mime};base64,{}", STANDARD.encode(bytes)))
}

struct FollowupPayload {
    current_path: PathBuf,
    prompt: String,
    frame_token: Option<u64>,
}

pub(crate) fn parse_desktop_control_args(args: &Value) -> Result<DesktopControlArgs> {
    let obj = args
        .as_object()
        .ok_or_else(|| anyhow!(crate::i18n::prompt_t("tool.desktop_control.invalid_args")))?;
    let action_raw = obj
        .get("action")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            anyhow!(crate::i18n::prompt_t(
                "tool.desktop_control.action_required"
            ))
        })?;
    let action = DesktopAction::from_raw(action_raw)
        .ok_or_else(|| anyhow!(crate::i18n::prompt_t("tool.desktop_control.unknown_action")))?;
    let allowed = action_allowed_fields(action);
    if let Some(extra) = obj.keys().find(|key| !allowed.contains(&key.as_str())) {
        return Err(anyhow!(invalid_field_error(extra, action_raw, action)));
    }
    let bbox = obj.get("bbox").map(parse_bbox).transpose()?;
    let delay_ms = optional_u64_field(obj, "delay_ms")?.unwrap_or(0);
    let duration_ms = optional_u64_field(obj, "duration_ms")?.unwrap_or(0);
    let scroll_steps = optional_i32_field(obj, "scroll_steps")?.unwrap_or(1);
    let repeat = optional_u64_field(obj, "repeat")?.unwrap_or(1);
    if delay_ms > MAX_WAIT_MS {
        return Err(anyhow!("delay_ms is outside its allowed range"));
    }
    if duration_ms > MAX_MOVE_DURATION_MS {
        return Err(anyhow!("duration_ms is outside its allowed range"));
    }
    if !(1..=MAX_SCROLL_STEPS).contains(&scroll_steps) {
        return Err(anyhow!("scroll_steps is outside its allowed range"));
    }
    if !(1..=MAX_KEY_REPEAT).contains(&repeat) {
        return Err(anyhow!("repeat is outside its allowed range"));
    }
    let to_bbox = obj.get("to_bbox").map(parse_bbox).transpose()?;
    let shapes = match action {
        DesktopAction::Annotate => parse_annotate_shapes(obj)?,
        _ => Vec::new(),
    };
    let ttl_ms = optional_u64_field(obj, "ttl_ms")?
        .unwrap_or(DEFAULT_ANNOTATE_TTL_MS)
        .clamp(MIN_ANNOTATE_TTL_MS, MAX_ANNOTATE_TTL_MS);
    match action {
        DesktopAction::Annotate if shapes.is_empty() => {
            return Err(anyhow!("annotate requires at least one shape"));
        }
        DesktopAction::PressKey if required_text(obj, "key").is_none() => {
            return Err(anyhow!(crate::i18n::prompt_t(
                "tool.desktop_control.key_required"
            )));
        }
        DesktopAction::TypeText if required_text(obj, "text").is_none() => {
            return Err(anyhow!(crate::i18n::prompt_t(
                "tool.desktop_control.text_required"
            )));
        }
        DesktopAction::DragDrop if to_bbox.is_none() => {
            return Err(anyhow!(crate::i18n::prompt_t(
                "tool.desktop_control.to_bbox_required"
            )));
        }
        DesktopAction::Wait
        | DesktopAction::PressKey
        | DesktopAction::ScrollDown
        | DesktopAction::ScrollUp
        | DesktopAction::TypeText
        | DesktopAction::Annotate
        | DesktopAction::ClearAnnotations => {}
        _ if bbox.is_none() => {
            return Err(anyhow!(crate::i18n::prompt_t(
                "tool.desktop_control.bbox_required"
            )));
        }
        _ => {}
    }
    Ok(DesktopControlArgs {
        bbox,
        action,
        action_raw: action_raw.to_string(),
        key: obj
            .get("key")
            .and_then(Value::as_str)
            .map(|value| value.trim().to_string()),
        repeat,
        text: obj
            .get("text")
            .and_then(Value::as_str)
            .map(ToString::to_string),
        delay_ms,
        duration_ms,
        scroll_steps,
        to_bbox,
        shapes,
        ttl_ms,
    })
}

fn parse_annotate_shapes(obj: &serde_json::Map<String, Value>) -> Result<Vec<AnnotateShape>> {
    let raw = obj
        .get("shapes")
        .ok_or_else(|| anyhow!("annotate requires shapes"))?
        .as_array()
        .ok_or_else(|| anyhow!("shapes must be an array"))?;
    if raw.is_empty() || raw.len() > MAX_ANNOTATE_SHAPES {
        return Err(anyhow!(
            "shapes must contain 1..{MAX_ANNOTATE_SHAPES} items"
        ));
    }
    let mut shapes = Vec::with_capacity(raw.len());
    for item in raw {
        let item = item
            .as_object()
            .ok_or_else(|| anyhow!("each shape must be an object"))?;
        if let Some(extra) = item
            .keys()
            .find(|key| !matches!(key.as_str(), "shape" | "bbox" | "to_bbox" | "label"))
        {
            return Err(anyhow!(
                "field '{extra}' is not valid for an annotate shape; a shape accepts: shape, bbox, to_bbox, label"
            ));
        }
        let kind = item
            .get("shape")
            .and_then(Value::as_str)
            .and_then(AnnotateShapeKind::from_raw)
            .ok_or_else(|| anyhow!("shape must be rect, ellipse or arrow"))?;
        let bbox = parse_bbox(
            item.get("bbox")
                .ok_or_else(|| anyhow!("each shape requires bbox"))?,
        )?;
        let to_bbox = item.get("to_bbox").map(parse_bbox).transpose()?;
        if kind == AnnotateShapeKind::Arrow && to_bbox.is_none() {
            return Err(anyhow!("arrow requires to_bbox"));
        }
        if kind != AnnotateShapeKind::Arrow && to_bbox.is_some() {
            return Err(anyhow!("to_bbox is only valid for arrow"));
        }
        let label = item
            .get("label")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        if label
            .as_ref()
            .is_some_and(|value| value.chars().count() > MAX_ANNOTATE_LABEL_CHARS)
        {
            return Err(anyhow!("shape label is too long"));
        }
        shapes.push(AnnotateShape {
            kind,
            bbox,
            to_bbox,
            label,
        });
    }
    Ok(shapes)
}

fn required_text<'a>(obj: &'a serde_json::Map<String, Value>, key: &str) -> Option<&'a str> {
    let value = obj
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())?;
    if key == "key" && value.chars().count() > MAX_KEY_CHARS {
        return None;
    }
    if key == "text" && value.chars().count() > MAX_INPUT_TEXT_CHARS {
        return None;
    }
    Some(value)
}

fn optional_u64_field(obj: &serde_json::Map<String, Value>, key: &str) -> Result<Option<u64>> {
    let Some(value) = obj.get(key) else {
        return Ok(None);
    };
    value
        .as_u64()
        .map(Some)
        .ok_or_else(|| anyhow!("{key} must be a non-negative integer"))
}

fn optional_i32_field(obj: &serde_json::Map<String, Value>, key: &str) -> Result<Option<i32>> {
    let Some(value) = obj.get(key) else {
        return Ok(None);
    };
    value
        .as_i64()
        .and_then(|number| i32::try_from(number).ok())
        .map(Some)
        .ok_or_else(|| anyhow!("{key} must be an integer"))
}

pub(crate) fn parse_bbox(value: &Value) -> Result<BBox> {
    // Some function-call transports stringify non-scalar JSON arguments
    // before they reach the runtime. Keep the public schema strict (bbox is
    // an array), but recover this transport representation here so a valid
    // model call can still reach the native action dispatcher. Only a JSON
    // array is accepted: a free-form string never becomes a coordinate value.
    let decoded: Vec<Value>;
    let arr: &[Value] = match value {
        Value::Array(items) => items.as_slice(),
        Value::String(raw) => {
            decoded = serde_json::from_str::<Value>(raw.trim())
                .ok()
                .and_then(|parsed| match parsed {
                    Value::Array(items) => Some(items),
                    _ => None,
                })
                .ok_or_else(|| {
                    anyhow!(crate::i18n::prompt_t("tool.desktop_control.invalid_bbox"))
                })?;
            decoded.as_slice()
        }
        _ => {
            return Err(anyhow!(crate::i18n::prompt_t(
                "tool.desktop_control.invalid_bbox"
            )));
        }
    };
    if arr.len() == 4 {
        let x1 = parse_i32(arr.first())
            .ok_or_else(|| anyhow!(crate::i18n::prompt_t("tool.desktop_control.invalid_bbox")))?;
        let y1 = parse_i32(arr.get(1))
            .ok_or_else(|| anyhow!(crate::i18n::prompt_t("tool.desktop_control.invalid_bbox")))?;
        let x2 = parse_i32(arr.get(2))
            .ok_or_else(|| anyhow!(crate::i18n::prompt_t("tool.desktop_control.invalid_bbox")))?;
        let y2 = parse_i32(arr.get(3))
            .ok_or_else(|| anyhow!(crate::i18n::prompt_t("tool.desktop_control.invalid_bbox")))?;
        return bounded_bbox(x1, y1, x2, y2);
    }
    if arr.len() == 2 {
        let cx = parse_i32(arr.first())
            .ok_or_else(|| anyhow!(crate::i18n::prompt_t("tool.desktop_control.invalid_bbox")))?;
        let cy = parse_i32(arr.get(1))
            .ok_or_else(|| anyhow!(crate::i18n::prompt_t("tool.desktop_control.invalid_bbox")))?;
        return bounded_bbox(cx, cy, cx, cy);
    }
    Err(anyhow!(crate::i18n::prompt_t(
        "tool.desktop_control.invalid_bbox"
    )))
}

fn bounded_bbox(x1: i32, y1: i32, x2: i32, y2: i32) -> Result<BBox> {
    if [x1, y1, x2, y2]
        .into_iter()
        .any(|value| !(0..=MAX_NORMALIZED_COORD).contains(&value))
    {
        return Err(anyhow!(crate::i18n::prompt_t(
            "tool.desktop_control.invalid_bbox"
        )));
    }
    Ok(BBox { x1, y1, x2, y2 })
}

fn parse_i32(value: Option<&Value>) -> Option<i32> {
    let value = value?;
    value.as_i64().and_then(|num| i32::try_from(num).ok())
}

fn ensure_desktop_enabled(config: &Config) -> Result<()> {
    if desktop_tools_enabled(config) {
        return Ok(());
    }
    Err(anyhow!(crate::i18n::prompt_t(
        "tool.desktop_control.disabled"
    )))
}

/// 决定本次观测是否附图：发送输入的动作始终附图（像素差异很小也可能是
/// 勾选框、开关等控件状态变化）；纯观察的 wait 在门控判定未变化时省掉
/// 附图，并把同一 observation_id 继续交给模型引用旧截图。
pub(crate) fn observation_attachment(
    wait_action: bool,
    send_frame: bool,
    observation_id: u64,
) -> (bool, u64) {
    match (wait_action, send_frame) {
        (_, true) => (true, observation_id),
        (true, false) => (false, observation_id),
        (false, false) => (true, observation_id + 1),
    }
}

/// 变化帧门控输出的脏矩形是 0..10000 归一化坐标；模型的 bbox 契约是截图
/// 像素坐标，这里统一换算到最新截图的像素网格，避免同一结果里混用两套坐标。
pub(crate) fn scale_dirty_rect(rect: [i32; 4], norm_width: i32, norm_height: i32) -> [i32; 4] {
    let scale = |value: i32, extent: i32| value.clamp(0, 10_000) * extent.max(0) / 10_000;
    [
        scale(rect[0], norm_width),
        scale(rect[1], norm_height),
        scale(rect[2], norm_width),
        scale(rect[3], norm_height),
    ]
}

pub(crate) fn build_followup_prompt(base: String, norm_width: i32, norm_height: i32) -> String {
    if norm_width > 0 && norm_height > 0 {
        format!(
            "{base} The attached screenshot is exactly {norm_width}x{norm_height} pixels. Locate targets on a 0-1000 grid, then convert to this screenshot's pixels: x_px = x/1000*{norm_width}, y_px = y/1000*{norm_height}; pass the pixel bbox, never raw 0-1000 values. For a small target (roughly under 40 px, such as a tray icon or toolbar button), call action=zoom with a rough bbox first and read the exact pixel box off the zoomed ruler instead of guessing from the full frame."
        )
    } else {
        base
    }
}

pub(crate) fn map_coord(value: i32, src_max: i32, dst_max: i32) -> i32 {
    if dst_max <= 0 {
        return 0;
    }
    if src_max <= 0 {
        return value.clamp(0, dst_max);
    }
    let clamped = value.clamp(0, src_max);
    let numerator = i64::from(clamped) * i64::from(dst_max) + i64::from(src_max) / 2;
    let mapped = (numerator / i64::from(src_max)) as i32;
    mapped.clamp(0, dst_max)
}

/// Fit the screen aspect into the configured normalization box without
/// upscaling smaller screens.
///
/// The old behaviour stretched every screen into `norm_width x norm_height`,
/// so a 16:9 desktop arrived as a vertically stretched square: the model had
/// to judge positions on a distorted picture while paying for 1.78x the pixels
/// it needed. Keeping the aspect and staying at native resolution up to the
/// box makes a 1920x1080 desktop arrive as 1920x1080 — the coordinate space is
/// the screenshot's own pixel grid, not a reduced proxy. Screens larger than
/// the box still scale down proportionally (4K becomes 1920x1080).
pub fn fit_normalized_size(
    screen_width: i32,
    screen_height: i32,
    box_width: i32,
    box_height: i32,
) -> (i32, i32) {
    let box_width = box_width.max(1);
    let box_height = box_height.max(1);
    if screen_width <= 0 || screen_height <= 0 {
        return (box_width, box_height);
    }
    // Integer cross-multiplication compares screen_w/box_w with screen_h/box_h
    // without floating point, so the result is exact for every resolution.
    let screen_landscape_ratio = i64::from(screen_width) * i64::from(box_height);
    let box_ratio = i64::from(screen_height) * i64::from(box_width);
    let (fitted_width, fitted_height) = if screen_landscape_ratio >= box_ratio {
        let height = (i64::from(box_width) * i64::from(screen_height)
            + i64::from(screen_width) / 2)
            / i64::from(screen_width);
        let height = i32::try_from(height.max(1)).unwrap_or(box_height);
        (box_width, height.min(box_height))
    } else {
        let width = (i64::from(box_height) * i64::from(screen_width)
            + i64::from(screen_height) / 2)
            / i64::from(screen_height);
        let width = i32::try_from(width.max(1)).unwrap_or(box_width);
        (width.min(box_width), box_height)
    };
    // Never upscale: a 1366x768 desktop is already at its sharpest at native
    // resolution, and upscaling would only hide whether coordinates are 1:1.
    (
        fitted_width.min(screen_width).max(1),
        fitted_height.min(screen_height).max(1),
    )
}

pub(crate) async fn capture_screenshot(
    timeout_ms: u64,
    expected_screen: Option<(i32, i32)>,
    norm: (i32, i32),
) -> Result<CapturedFrame> {
    let (norm_width, norm_height) = norm;
    let screenshot = match blocking::run_external_with_timeout(
        "tools.desktop_control.capture_screenshot",
        Duration::from_millis(timeout_ms.max(1)),
        move || {
            capture_screenshot_blocking(norm_width, norm_height, expected_screen)
                .map_err(anyhow::Error::msg)
        },
    )
    .await
    {
        Ok(value) => value,
        Err(err) if err.to_string().contains("timed out") => {
            return Err(anyhow!(crate::i18n::prompt_t(
                "tool.desktop_control.capture_timeout"
            )));
        }
        Err(err) => return Err(err),
    };
    Ok(screenshot)
}

/// Require a quiet interval rather than accepting the first identical pair:
/// applications can briefly keep an old frame before a delayed update begins.
/// Animated desktops still return the newest frame after bounded probes, with
/// a truthful unsettled flag so the caller waits instead of replaying input.
pub(crate) async fn capture_stable_screenshot(
    config: &DesktopControlConfig,
    delay_after_action: bool,
    expected_screen: Option<(i32, i32)>,
    norm: (i32, i32),
) -> Result<(CapturedFrame, u64, bool, f64)> {
    let started = Instant::now();
    if delay_after_action {
        sleep(Duration::from_millis(MIN_OBSERVATION_SETTLE_MS)).await;
    }
    // At least one frame is required to report an observation. Later probes
    // share one wall-clock budget instead of multiplying capture_timeout_ms
    // by the probe count on a slow desktop.
    let capture_timeout_ms = config.capture_timeout_ms.max(100);
    let mut previous = capture_screenshot(capture_timeout_ms, expected_screen, norm).await?;
    let mut tracker = FrameStabilityTracker::default();
    tracker.observe(&previous.signature, started.elapsed().as_millis() as u64);
    let mut stable = false;
    for _ in 0..MAX_OBSERVATION_PROBES {
        let Some(probe_timeout_ms) =
            observation_probe_timeout_ms(started.elapsed().as_millis() as u64, capture_timeout_ms)
        else {
            break;
        };
        sleep(Duration::from_millis(OBSERVATION_PROBE_INTERVAL_MS)).await;
        let current = match tokio::time::timeout(
            Duration::from_millis(probe_timeout_ms),
            capture_screenshot(probe_timeout_ms, expected_screen, norm),
        )
        .await
        {
            Ok(Ok(screenshot)) => screenshot,
            Ok(Err(err)) => {
                warn!("desktop observation probe skipped: {err}");
                break;
            }
            Err(_) => break,
        };
        stable = tracker.observe(&current.signature, started.elapsed().as_millis() as u64);
        // Probe frames only feed settling detection and stay in memory: the
        // newest one is returned, discarded probes never touch disk.
        let _ = previous;
        previous = current;
        if stable {
            break;
        }
    }
    Ok((
        previous,
        started.elapsed().as_millis() as u64,
        stable,
        tracker.last_changed_ratio,
    ))
}

fn observation_probe_timeout_ms(elapsed_ms: u64, capture_timeout_ms: u64) -> Option<u64> {
    MAX_OBSERVATION_DURATION_MS
        .checked_sub(elapsed_ms)?
        .checked_sub(OBSERVATION_PROBE_INTERVAL_MS)
        .filter(|remaining| *remaining > 0)
        .map(|remaining| remaining.min(capture_timeout_ms))
}

pub(crate) async fn persist_screenshot_to_user_container(
    context: &ToolContext<'_>,
    screenshot: &DesktopScreenshot,
) {
    let workspace_id = context
        .workspace
        .scoped_user_id_by_container(context.user_id, USER_PRIVATE_CONTAINER_ID);
    if let Err(err) = context.workspace.ensure_user_root(&workspace_id) {
        warn!(
            "desktop screenshot persist skipped: ensure user root failed user_id={} error={err}",
            context.user_id
        );
        return;
    }
    let safe_session = sanitize_session_id(context.session_id);
    // 工作区里只留一份可回看的帧，且和其它运行时中间产物一样收在 temp/ 下，
    // 不在用户工作区根上长出一个 desktop_control/。
    let relative = crate::services::workspace_temp::session_dir("desktop_control", &safe_session);
    let directory = match context.workspace.resolve_path(&workspace_id, &relative) {
        Ok(path) => path,
        Err(err) => {
            warn!(
                "desktop screenshot persist skipped: resolve path failed user_id={} error={err}",
                context.user_id
            );
            return;
        }
    };
    // Copy the already encoded bytes into the session directory with the same
    // readable serial as the process temp frame; no re-encoding or re-reading.
    let encoded = Arc::clone(&screenshot.encoded);
    let ext = if screenshot.mime == "image/png" {
        "png"
    } else {
        "jpg"
    };
    let target_dir = directory.clone();
    let saved = blocking::run_cpu("desktop_screenshot_persist", move || -> Result<PathBuf> {
        Ok(crate::services::workspace_temp::write_sequenced_file(
            &target_dir,
            "desktop_shot_",
            ext,
            &encoded,
        )?)
    })
    .await;
    if let Err(err) = saved {
        warn!(
            "desktop screenshot persist skipped: copy failed user_id={} error={err}",
            context.user_id
        );
        return;
    }
    // The user container keeps a copy so a picture stays reachable after the
    // temp frames rotate, but nothing ever pruned this directory: one file per
    // action grows without bound across a long session. Apply the same
    // newest-N policy the temp frames already use.
    let keep = context.config.tools.desktop_control.max_frames.max(2);
    prune_dir_frames(&directory, keep);
}

pub(crate) fn cleanup_old_frames(path: &Path, max_frames: usize) {
    let Some(dir) = path.parent() else {
        return;
    };
    prune_dir_frames(dir, max_frames);
}

/// Keep only the newest `max_frames` files in `dir`.
fn prune_dir_frames(dir: &Path, max_frames: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(PathBuf, std::time::SystemTime)> = entries
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| {
            let path = entry.path();
            let meta = entry.metadata().ok()?;
            if !meta.is_file() {
                return None;
            }
            let modified = meta.modified().ok()?;
            Some((path, modified))
        })
        .collect();
    if files.len() <= max_frames {
        return;
    }
    files.sort_by_key(|(_, modified)| *modified);
    let excess = files.len().saturating_sub(max_frames);
    for (path, _) in files.into_iter().take(excess) {
        let _ = std::fs::remove_file(path);
    }
}

pub(crate) fn capture_screenshot_blocking(
    norm_width: i32,
    norm_height: i32,
    expected_screen: Option<(i32, i32)>,
) -> Result<CapturedFrame> {
    let (screen_width, screen_height, rgba) = capture_screen_rgba()?;
    // The action coordinates were mapped against the screen size sampled
    // before the action. If the desktop changed in between (resolution
    // switch, monitor hot-plug), that mapping is stale; fail fast instead of
    // returning a screenshot whose normalized space no longer matches the
    // click that was just sent.
    if let Some((expected_width, expected_height)) = expected_screen {
        if screen_width != expected_width || screen_height != expected_height {
            return Err(anyhow!(crate::i18n::prompt_t(
                "tool.desktop_control.screen_changed"
            )));
        }
    }
    let mut resized = if screen_width == norm_width && screen_height == norm_height {
        // Native resolution: keep the captured pixels untouched (no resample)
        // so 1:1 coordinates and small icons stay exact.
        rgba
    } else {
        resize_rgba(
            &rgba,
            screen_width as u32,
            screen_height as u32,
            norm_width as u32,
            norm_height as u32,
        )?
    };
    // The agent's own windows (workbench, Dive input bar, notices) are
    // painted over with a neutral block before the frame reaches the model.
    // Stability hashing already ignored them, but they still covered the real
    // application underneath and could be mistaken for a clickable target.
    let masks: Vec<_> = own_window_rects()
        .into_iter()
        .filter_map(|rect| {
            rect.normalized(
                screen_width,
                screen_height,
                norm_width as usize,
                norm_height as usize,
            )
        })
        .collect();
    mask_own_windows(
        &mut resized,
        norm_width as usize,
        norm_height as usize,
        &masks,
    );
    let signature = frame_signature(&resized, norm_width as usize, norm_height as usize, &masks);
    Ok(CapturedFrame {
        rgba: resized,
        width: norm_width,
        height: norm_height,
        norm_width,
        norm_height,
        signature,
    })
}

/// 把内存截帧编码成一次模型图（JPEG，落盘产物复用同一份字节），并登记
/// 短 token 供紧随其后的 follow-up 直接取 data URL。只在最终要发给模型的帧上调用。
pub(crate) fn finalize_screenshot_blocking(frame: CapturedFrame) -> Result<DesktopScreenshot> {
    let (encoded, mime) = crate::services::chat_media::encode_model_ready_rgba(
        frame.rgba,
        frame.width as u32,
        frame.height as u32,
    )?;
    if encoded.len() as u64 > MAX_SCREENSHOT_BYTES {
        return Err(anyhow!(crate::i18n::prompt_t(
            "tool.desktop_control.capture_too_large"
        )));
    }
    let ext = if mime == "image/png" { "png" } else { "jpg" };
    let dir = resolve_temp_dir()?.join("desktop_control");
    let path =
        crate::services::workspace_temp::write_sequenced_file(&dir, "desktop_shot_", ext, &encoded)
            .map_err(|err| anyhow!(format!("write screenshot failed: {err}")))?;
    let filename = path
        .file_name()
        .and_then(|value| value.to_str())
        .ok_or_else(|| anyhow!("write screenshot failed: invalid name"))?
        .to_string();
    let download_url = format!("/wunder/temp_dir/download?filename=desktop_control/{filename}");
    let data_url = format!("data:{mime};base64,{}", STANDARD.encode(&encoded));
    let frame_token = store_frame_data_url(data_url);
    let encoded = Arc::new(encoded);
    Ok(DesktopScreenshot {
        path,
        download_url,
        norm_width: frame.norm_width,
        norm_height: frame.norm_height,
        size_bytes: encoded.len(),
        signature: frame.signature,
        mime,
        encoded,
        frame_token,
    })
}

pub(crate) async fn finalize_screenshot(frame: CapturedFrame) -> Result<DesktopScreenshot> {
    blocking::run_cpu("desktop_screenshot_finalize", move || {
        finalize_screenshot_blocking(frame)
    })
    .await
}

/// 直接用内存截帧产出模型可用的 data URL，不写盘也不经过 PNG 二次编解码。
pub(crate) async fn frame_data_url(frame: &CapturedFrame) -> Result<String> {
    let (encoded, mime) = blocking::run_cpu("desktop_screenshot_encode", {
        let rgba = frame.rgba.clone();
        let width = frame.width as u32;
        let height = frame.height as u32;
        move || crate::services::chat_media::encode_model_ready_rgba(rgba, width, height)
    })
    .await?;
    Ok(format!("data:{mime};base64,{}", STANDARD.encode(&encoded)))
}

pub(crate) fn resolve_temp_dir() -> Result<PathBuf> {
    const TEMP_DIR_ROOT_ENV: &str = "WUNDER_TEMP_DIR_ROOT";
    if let Ok(value) = std::env::var(TEMP_DIR_ROOT_ENV) {
        let trimmed = value.trim();
        if !trimmed.is_empty() {
            let candidate = PathBuf::from(trimmed);
            if candidate.is_absolute() {
                return Ok(candidate);
            }
            let root = std::env::current_dir().map_err(|err| anyhow!(err))?;
            return Ok(root.join(candidate));
        }
    }
    let root = std::env::current_dir().map_err(|err| anyhow!(err))?;
    Ok(root.join("config").join("data").join("temp_dir"))
}

#[cfg(test)]
mod temp_dir_tests {
    use super::*;
    use std::sync::Mutex;
    use uuid::Uuid;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn resolve_temp_dir_uses_shared_runtime_root() {
        let _guard = ENV_LOCK.lock().expect("environment lock");
        let root = std::env::temp_dir().join(format!(
            "wunder-desktop-temp-root-{}",
            Uuid::new_v4().simple()
        ));
        std::env::set_var("WUNDER_TEMP_DIR_ROOT", &root);
        assert_eq!(resolve_temp_dir().expect("resolve temp root"), root);
        std::env::remove_var("WUNDER_TEMP_DIR_ROOT");
    }
}

pub(crate) fn sanitize_session_id(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return "default".to_string();
    }
    let sanitized = trimmed
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .collect::<String>();
    if sanitized.trim().is_empty() {
        "default".to_string()
    } else {
        sanitized
    }
}

pub(crate) fn resize_rgba(
    rgba: &[u8],
    width: u32,
    height: u32,
    norm_width: u32,
    norm_height: u32,
) -> Result<Vec<u8>> {
    let image = image::ImageBuffer::<image::Rgba<u8>, _>::from_raw(width, height, rgba.to_vec())
        .ok_or_else(|| anyhow!(crate::i18n::prompt_t("tool.desktop_control.capture_failed")))?;
    let resized = image::imageops::resize(
        &image,
        norm_width,
        norm_height,
        image::imageops::FilterType::Triangle,
    );
    Ok(resized.into_raw())
}

pub(crate) fn screen_size() -> Result<(i32, i32)> {
    let (width, height) = screen_metrics()?;
    if width <= 0 || height <= 0 {
        return Err(anyhow!(crate::i18n::prompt_t(
            "tool.desktop_control.capture_failed"
        )));
    }
    Ok((width, height))
}

#[cfg(windows)]
fn screen_metrics() -> Result<(i32, i32)> {
    crate::core::dpi::init_process_dpi_awareness();
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};
    let width = unsafe { GetSystemMetrics(SM_CXSCREEN) };
    let height = unsafe { GetSystemMetrics(SM_CYSCREEN) };
    Ok((width, height))
}

#[cfg(target_os = "linux")]
fn screen_metrics() -> Result<(i32, i32)> {
    with_x11(|xlib, display, screen| unsafe {
        Ok((
            (xlib.XDisplayWidth)(display, screen),
            (xlib.XDisplayHeight)(display, screen),
        ))
    })
}

#[cfg(not(any(windows, target_os = "linux")))]
fn screen_metrics() -> Result<(i32, i32)> {
    Err(anyhow!(crate::i18n::prompt_t(
        "tool.desktop_control.unsupported_platform"
    )))
}

#[cfg(windows)]
unsafe fn win32_class_name(hwnd: windows_sys::Win32::Foundation::HWND) -> String {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetClassNameW;
    let mut buffer = [0u16; 64];
    let len = GetClassNameW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32);
    if len <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buffer[..len as usize])
}

/// 64 位用 SetWindowLongPtrW，32 位（Win7 x86）用 SetWindowLongW；两者都
/// 读写的是扩展窗口样式 GWL_EXSTYLE。
#[cfg(windows)]
unsafe fn win32_ex_style(hwnd: windows_sys::Win32::Foundation::HWND) -> isize {
    use windows_sys::Win32::UI::WindowsAndMessaging::GWL_EXSTYLE;
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    {
        windows_sys::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(hwnd, GWL_EXSTYLE)
    }
    #[cfg(target_arch = "x86")]
    {
        windows_sys::Win32::UI::WindowsAndMessaging::GetWindowLongW(hwnd, GWL_EXSTYLE) as isize
    }
}

#[cfg(windows)]
unsafe fn win32_set_ex_style(hwnd: windows_sys::Win32::Foundation::HWND, value: isize) {
    use windows_sys::Win32::UI::WindowsAndMessaging::GWL_EXSTYLE;
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    {
        let _ = windows_sys::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
            hwnd,
            GWL_EXSTYLE,
            value,
        );
    }
    #[cfg(target_arch = "x86")]
    {
        let _ = windows_sys::Win32::UI::WindowsAndMessaging::SetWindowLongW(
            hwnd,
            GWL_EXSTYLE,
            value as i32,
        );
    }
}

#[cfg(windows)]
fn own_window_rects() -> Vec<PixelRect> {
    crate::core::dpi::init_process_dpi_awareness();
    use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, RECT};
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowDisplayAffinity, GetWindowRect, GetWindowThreadProcessId, IsIconic,
        IsWindowVisible,
    };

    // EnumWindows 按 Z 序自顶向下枚举：先遇到的外部窗口在本进程窗口之上，
    // 这些区域不能被遮罩覆盖；本进程窗口只遮住尚未被上方外部窗口盖住的部分。
    struct Context {
        pid: u32,
        occluders: Vec<PixelRect>,
        rects: Vec<PixelRect>,
    }

    unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let context = &mut *(lparam as *mut Context);
        if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 {
            return 1;
        }
        // Dive HUD 是整屏透明覆盖层且不接收鼠标，不属于“被智能体看到/点到”
        // 的障碍；若把它当普通本进程窗口涂黑会把整个模型截图罩成灰屏。
        // 桌宠浮窗同理：它是用户可见的桌面内容，应出现在截图里。
        let class_name = win32_class_name(hwnd);
        if class_name == "WunderDiveHud" || class_name.starts_with("WunderCompanionPet") {
            return 1;
        }
        // 已用 SetWindowDisplayAffinity 从屏幕捕获中排除的窗口（如 Dive 输入
        // 条）：捕获本身看不到它，再涂遮罩反而会盖住它下面的真实界面。
        let mut affinity = 0u32;
        if GetWindowDisplayAffinity(hwnd, &mut affinity) != 0 && affinity != 0 {
            return 1;
        }
        let mut rect = std::mem::zeroed::<RECT>();
        if GetWindowRect(hwnd, &mut rect) == 0 {
            return 1;
        }
        let width = rect.right.saturating_sub(rect.left);
        let height = rect.bottom.saturating_sub(rect.top);
        if width <= 0 || height <= 0 {
            return 1;
        }
        let pixel = PixelRect {
            x: rect.left,
            y: rect.top,
            width,
            height,
        };
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == context.pid {
            context
                .rects
                .extend(subtract_pixel_rects(vec![pixel], &context.occluders));
        } else {
            context.occluders.push(pixel);
        }
        1
    }

    let mut context = Context {
        pid: unsafe { GetCurrentProcessId() },
        occluders: Vec::new(),
        rects: Vec::new(),
    };
    unsafe {
        EnumWindows(Some(collect), &mut context as *mut Context as LPARAM);
    }
    context.rects
}

#[cfg(target_os = "linux")]
fn own_window_rects() -> Vec<PixelRect> {
    with_x11(|xlib, display, screen| unsafe {
        let pid = std::process::id() as std::ffi::c_ulong;
        let pid_atom = (xlib.XInternAtom)(
            display,
            b"_NET_WM_PID\0".as_ptr() as *const std::ffi::c_char,
            0,
        );
        if pid_atom == 0 {
            return Ok(Vec::new());
        }
        let root = (xlib.XRootWindow)(display, screen);
        let mut root_return = 0 as x11_dl::xlib::Window;
        let mut parent_return = 0 as x11_dl::xlib::Window;
        let mut children: *mut x11_dl::xlib::Window = std::ptr::null_mut();
        let mut child_count = 0u32;
        if (xlib.XQueryTree)(
            display,
            root,
            &mut root_return,
            &mut parent_return,
            &mut children,
            &mut child_count,
        ) == 0
            || children.is_null()
        {
            return Ok(Vec::new());
        }
        // XQueryTree 的 children 自底向上；逆序处理即自顶向下：先出现的
        // 外部顶层窗口在本进程窗口之上，需从本进程窗口的遮罩里扣掉，避免
        // 把叠在自身窗口上的其他应用窗口一起涂黑。
        let mut occluders: Vec<PixelRect> = Vec::new();
        let mut masks: Vec<PixelRect> = Vec::new();
        for index in (0..child_count as usize).rev() {
            let top = *children.add(index);
            let mut attributes: x11_dl::xlib::XWindowAttributes = std::mem::zeroed();
            if (xlib.XGetWindowAttributes)(display, top, &mut attributes) == 0
                || attributes.map_state != x11_dl::xlib::IsViewable
                || attributes.width <= 0
                || attributes.height <= 0
            {
                continue;
            }
            let mut x = 0i32;
            let mut y = 0i32;
            let mut child = 0 as x11_dl::xlib::Window;
            if (xlib.XTranslateCoordinates)(display, top, root, 0, 0, &mut x, &mut y, &mut child)
                == 0
            {
                continue;
            }
            let top_rect = PixelRect {
                x,
                y,
                width: attributes.width,
                height: attributes.height,
            };
            let mut clients = Vec::new();
            collect_own_x11_windows(xlib, display, top, root, pid, pid_atom, 0, &mut clients);
            if clients.is_empty() {
                occluders.push(top_rect);
            } else {
                for (_window, client) in clients {
                    masks.extend(subtract_pixel_rects(vec![client], &occluders));
                }
            }
        }
        (xlib.XFree)(children as *mut std::ffi::c_void);
        Ok(masks)
    })
    .unwrap_or_default()
}

/// Walk the X11 window tree and collect visible client windows whose
/// `_NET_WM_PID` matches this process. Top-level windows are usually WM
/// frames, so a bounded recursion is required to reach the client window.
#[cfg(target_os = "linux")]
unsafe fn collect_own_x11_windows(
    xlib: &x11_dl::xlib::Xlib,
    display: *mut x11_dl::xlib::Display,
    window: x11_dl::xlib::Window,
    root: x11_dl::xlib::Window,
    pid: std::ffi::c_ulong,
    pid_atom: x11_dl::xlib::Atom,
    depth: u8,
    windows: &mut Vec<(x11_dl::xlib::Window, PixelRect)>,
) {
    let mut actual_type = 0 as x11_dl::xlib::Atom;
    let mut actual_format = 0i32;
    let mut item_count = 0 as std::ffi::c_ulong;
    let mut bytes_after = 0 as std::ffi::c_ulong;
    let mut property: *mut u8 = std::ptr::null_mut();
    let status = (xlib.XGetWindowProperty)(
        display,
        window,
        pid_atom,
        0,
        1,
        0,
        0,
        &mut actual_type,
        &mut actual_format,
        &mut item_count,
        &mut bytes_after,
        &mut property,
    );
    let mut owned = false;
    if status == 0
        && actual_type != 0
        && actual_format == 32
        && item_count >= 1
        && !property.is_null()
    {
        owned = *(property as *const std::ffi::c_ulong) == pid;
    }
    if !property.is_null() {
        (xlib.XFree)(property as *mut std::ffi::c_void);
    }
    if owned {
        // Dive HUD 是整屏透明覆盖层（输入区域为空），不应参与遮罩：
        // 否则整块屏幕会被涂黑，模型什么也看不到。
        let mut title: *mut std::ffi::c_char = std::ptr::null_mut();
        if (xlib.XFetchName)(display, window, &mut title) != 0 && !title.is_null() {
            let name = std::ffi::CStr::from_ptr(title)
                .to_string_lossy()
                .into_owned();
            (xlib.XFree)(title as *mut std::ffi::c_void);
            if name == "Corrupt HUD" || name == "Corrupt Pet" {
                return;
            }
        }
        let mut attributes: x11_dl::xlib::XWindowAttributes = std::mem::zeroed();
        if (xlib.XGetWindowAttributes)(display, window, &mut attributes) != 0
            && attributes.map_state == x11_dl::xlib::IsViewable
            && attributes.width > 0
            && attributes.height > 0
        {
            let mut absolute_x = 0i32;
            let mut absolute_y = 0i32;
            let mut child = 0 as x11_dl::xlib::Window;
            if (xlib.XTranslateCoordinates)(
                display,
                window,
                root,
                0,
                0,
                &mut absolute_x,
                &mut absolute_y,
                &mut child,
            ) != 0
            {
                windows.push((
                    window,
                    PixelRect {
                        x: absolute_x,
                        y: absolute_y,
                        width: attributes.width,
                        height: attributes.height,
                    },
                ));
            }
        }
        return;
    }
    if depth >= 4 {
        return;
    }
    let mut root_return = 0 as x11_dl::xlib::Window;
    let mut parent_return = 0 as x11_dl::xlib::Window;
    let mut children: *mut x11_dl::xlib::Window = std::ptr::null_mut();
    let mut child_count = 0u32;
    if (xlib.XQueryTree)(
        display,
        window,
        &mut root_return,
        &mut parent_return,
        &mut children,
        &mut child_count,
    ) != 0
        && !children.is_null()
    {
        for index in 0..child_count as usize {
            collect_own_x11_windows(
                xlib,
                display,
                *children.add(index),
                root,
                pid,
                pid_atom,
                depth + 1,
                windows,
            );
        }
        (xlib.XFree)(children as *mut std::ffi::c_void);
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
fn own_window_rects() -> Vec<PixelRect> {
    Vec::new()
}

/// 读取活动窗口的轻量快照（窗口 id、标题、几何与屏幕尺寸），供变化帧门控判断
/// 焦点/标题/几何是否变化；拿不到时返回空快照，不影响截屏本身。
#[cfg(target_os = "linux")]
unsafe fn read_x11_property(
    xlib: &x11_dl::xlib::Xlib,
    display: *mut x11_dl::xlib::Display,
    window: x11_dl::xlib::Window,
    atom: x11_dl::xlib::Atom,
    req_type: x11_dl::xlib::Atom,
) -> Option<(Vec<u8>, i32, usize)> {
    if atom == 0 {
        return None;
    }
    let mut actual_type = 0 as x11_dl::xlib::Atom;
    let mut actual_format = 0i32;
    let mut nitems = 0 as std::ffi::c_ulong;
    let mut bytes_after = 0 as std::ffi::c_ulong;
    let mut property: *mut u8 = std::ptr::null_mut();
    let status = (xlib.XGetWindowProperty)(
        display,
        window,
        atom,
        0,
        1024,
        0,
        req_type,
        &mut actual_type,
        &mut actual_format,
        &mut nitems,
        &mut bytes_after,
        &mut property,
    );
    let mut out = None;
    if status == 0 && !property.is_null() {
        let bytes = match actual_format {
            32 => nitems as usize * std::mem::size_of::<std::ffi::c_ulong>(),
            16 => nitems as usize * 2,
            _ => nitems as usize,
        };
        let slice = std::slice::from_raw_parts(property as *const u8, bytes);
        out = Some((slice.to_vec(), actual_format, nitems as usize));
    }
    if !property.is_null() {
        (xlib.XFree)(property as *mut std::ffi::c_void);
    }
    out
}

#[cfg(target_os = "linux")]
pub(crate) fn active_window_snapshot() -> super::desktop_frame_gate::OsSnapshot {
    use super::desktop_frame_gate::OsSnapshot;
    with_x11(|xlib, display, screen| unsafe {
        let mut snapshot = OsSnapshot {
            screen_width: (xlib.XDisplayWidth)(display, screen),
            screen_height: (xlib.XDisplayHeight)(display, screen),
            ..Default::default()
        };
        let root = (xlib.XRootWindow)(display, screen);
        let active_atom = (xlib.XInternAtom)(
            display,
            b"_NET_ACTIVE_WINDOW\0".as_ptr() as *const std::ffi::c_char,
            0,
        );
        let mut window = 0 as x11_dl::xlib::Window;
        if let Some((bytes, format, items)) = read_x11_property(xlib, display, root, active_atom, 0)
        {
            if format == 32 && items >= 1 && bytes.len() >= std::mem::size_of::<std::ffi::c_ulong>()
            {
                window = *(bytes.as_ptr() as *const std::ffi::c_ulong) as x11_dl::xlib::Window;
            }
        }
        if window == 0 {
            let mut focus = 0 as x11_dl::xlib::Window;
            let mut revert = 0i32;
            (xlib.XGetInputFocus)(display, &mut focus, &mut revert);
            window = focus;
        }
        if window == 0 {
            return Ok(snapshot);
        }
        snapshot.window_id = Some(window as u64);
        let name_atom = (xlib.XInternAtom)(
            display,
            b"_NET_WM_NAME\0".as_ptr() as *const std::ffi::c_char,
            0,
        );
        let utf8_atom = (xlib.XInternAtom)(
            display,
            b"UTF8_STRING\0".as_ptr() as *const std::ffi::c_char,
            0,
        );
        if let Some((bytes, format, _)) =
            read_x11_property(xlib, display, window, name_atom, utf8_atom)
        {
            if format == 8 {
                let text = String::from_utf8_lossy(&bytes)
                    .trim_end_matches('\0')
                    .to_string();
                if !text.is_empty() {
                    snapshot.window_title = Some(text);
                }
            }
        }
        if snapshot.window_title.is_none() {
            let mut name: *mut std::ffi::c_char = std::ptr::null_mut();
            if (xlib.XFetchName)(display, window, &mut name) != 0 && !name.is_null() {
                let text = std::ffi::CStr::from_ptr(name).to_string_lossy().to_string();
                if !text.is_empty() {
                    snapshot.window_title = Some(text);
                }
                (xlib.XFree)(name as *mut std::ffi::c_void);
            }
        }
        let mut attributes: x11_dl::xlib::XWindowAttributes = std::mem::zeroed();
        if (xlib.XGetWindowAttributes)(display, window, &mut attributes) != 0
            && attributes.width > 0
            && attributes.height > 0
        {
            let mut x = 0i32;
            let mut y = 0i32;
            let mut child = 0 as x11_dl::xlib::Window;
            if (xlib.XTranslateCoordinates)(display, window, root, 0, 0, &mut x, &mut y, &mut child)
                != 0
            {
                snapshot.window_rect = Some((x, y, attributes.width, attributes.height));
            }
        }
        Ok(snapshot)
    })
    .unwrap_or_default()
}

#[cfg(windows)]
pub(crate) fn active_window_snapshot() -> super::desktop_frame_gate::OsSnapshot {
    use super::desktop_frame_gate::OsSnapshot;
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowRect, GetWindowTextW,
    };
    let (screen_width, screen_height) = screen_metrics().unwrap_or((0, 0));
    let mut snapshot = OsSnapshot {
        screen_width,
        screen_height,
        ..Default::default()
    };
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd != 0 {
            snapshot.window_id = Some(hwnd as u64);
            let mut buffer = [0u16; 512];
            let len = GetWindowTextW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32);
            if len > 0 {
                snapshot.window_title = Some(String::from_utf16_lossy(&buffer[..len as usize]));
            }
            let mut rect: RECT = std::mem::zeroed();
            if GetWindowRect(hwnd, &mut rect) != 0 {
                snapshot.window_rect = Some((
                    rect.left,
                    rect.top,
                    rect.right - rect.left,
                    rect.bottom - rect.top,
                ));
            }
        }
    }
    snapshot
}

#[cfg(not(any(windows, target_os = "linux")))]
pub(crate) fn active_window_snapshot() -> super::desktop_frame_gate::OsSnapshot {
    Default::default()
}

#[cfg(windows)]
pub(crate) fn capture_screen_rgba() -> Result<(i32, i32, Vec<u8>)> {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush, GetDC,
        ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CAPTUREBLT, DIB_RGB_COLORS,
        HDC, RGBQUAD, SRCCOPY,
    };

    let (width, height) = screen_metrics()?;
    if width <= 0 || height <= 0 {
        return Err(anyhow!(crate::i18n::prompt_t(
            "tool.desktop_control.capture_failed"
        )));
    }
    let len = (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .filter(|len| *len > 0 && *len <= i32::MAX as usize)
        .ok_or_else(|| anyhow!(crate::i18n::prompt_t("tool.desktop_control.capture_failed")))?;
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        },
        bmiColors: [RGBQUAD {
            rgbBlue: 0,
            rgbGreen: 0,
            rgbRed: 0,
            rgbReserved: 0,
        }; 1],
    };

    unsafe {
        let screen_dc: HDC = GetDC(HWND::default());
        if screen_dc == 0 {
            return Err(anyhow!(crate::i18n::prompt_t(
                "tool.desktop_control.capture_failed"
            )));
        }
        let mem_dc: HDC = CreateCompatibleDC(screen_dc);
        if mem_dc == 0 {
            ReleaseDC(HWND::default(), screen_dc);
            return Err(anyhow!(crate::i18n::prompt_t(
                "tool.desktop_control.capture_failed"
            )));
        }
        // 与 DeskDive 相同：直接创建 32 位 top-down DIB 段并 BitBlt，省掉
        // CreateCompatibleBitmap + GetDIBits 的二次拷贝。全部是 Win7 已有 GDI API。
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let bitmap = CreateDIBSection(screen_dc, &info, DIB_RGB_COLORS, &mut bits, 0, 0);
        if bitmap == 0 || bits.is_null() {
            DeleteDC(mem_dc);
            ReleaseDC(HWND::default(), screen_dc);
            return Err(anyhow!(crate::i18n::prompt_t(
                "tool.desktop_control.capture_failed"
            )));
        }
        let previous = SelectObject(mem_dc, bitmap as _);
        let ok = if previous == 0 {
            0
        } else {
            BitBlt(
                mem_dc,
                0,
                0,
                width,
                height,
                screen_dc,
                0,
                0,
                SRCCOPY | CAPTUREBLT,
            )
        };
        // GdiFlush 保证 blit 完成后 CPU 才能安全读取 DIB 像素。
        let flushed = ok != 0 && GdiFlush() != 0;
        let mut buffer = if flushed {
            std::slice::from_raw_parts(bits.cast::<u8>(), len).to_vec()
        } else {
            Vec::new()
        };
        if previous != 0 {
            SelectObject(mem_dc, previous);
        }
        DeleteObject(bitmap as _);
        DeleteDC(mem_dc);
        ReleaseDC(HWND::default(), screen_dc);
        if !flushed {
            return Err(anyhow!(crate::i18n::prompt_t(
                "tool.desktop_control.capture_failed"
            )));
        }
        for pixel in buffer.chunks_exact_mut(4) {
            pixel.swap(0, 2);
            pixel[3] = 255;
        }
        Ok((width, height, buffer))
    }
}
#[cfg(target_os = "linux")]
type XCompositeQueryFn =
    unsafe extern "C" fn(*mut x11_dl::xlib::Display, *mut i32, *mut i32) -> i32;
#[cfg(target_os = "linux")]
type XCompositeGetOverlayFn =
    unsafe extern "C" fn(*mut x11_dl::xlib::Display, x11_dl::xlib::Window) -> x11_dl::xlib::Window;
#[cfg(target_os = "linux")]
type XCompositeReleaseOverlayFn =
    unsafe extern "C" fn(*mut x11_dl::xlib::Display, x11_dl::xlib::Window);

/// 进程内只加载一次 libXcomposite 并保持常驻：Xlib 会把扩展的
/// close_display 钩子登记在显示连接上，若 dlclose 后再 XCloseDisplay 会跳进
/// 已卸载的代码而崩溃。
#[cfg(target_os = "linux")]
fn x11_composite_api() -> Option<(
    XCompositeQueryFn,
    XCompositeGetOverlayFn,
    XCompositeReleaseOverlayFn,
)> {
    static API: std::sync::OnceLock<
        Option<(
            XCompositeQueryFn,
            XCompositeGetOverlayFn,
            XCompositeReleaseOverlayFn,
        )>,
    > = std::sync::OnceLock::new();
    *API.get_or_init(|| unsafe {
        let handle = libc::dlopen(b"libXcomposite.so.1\0".as_ptr().cast(), libc::RTLD_LAZY);
        if handle.is_null() {
            return None;
        }
        let query = libc::dlsym(handle, b"XCompositeQueryExtension\0".as_ptr().cast());
        let get_overlay = libc::dlsym(handle, b"XCompositeGetOverlayWindow\0".as_ptr().cast());
        let release = libc::dlsym(handle, b"XCompositeReleaseOverlayWindow\0".as_ptr().cast());
        if query.is_null() || get_overlay.is_null() || release.is_null() {
            return None;
        }
        Some((
            std::mem::transmute::<*mut std::ffi::c_void, XCompositeQueryFn>(query),
            std::mem::transmute::<*mut std::ffi::c_void, XCompositeGetOverlayFn>(get_overlay),
            std::mem::transmute::<*mut std::ffi::c_void, XCompositeReleaseOverlayFn>(release),
        ))
    })
}

/// 动态加载 libXcomposite 并获取 Composite Overlay Window。扩展或库缺失
/// （例如无合成器的 Xorg）时返回 None，调用方回退到直接读 root 窗口。
#[cfg(target_os = "linux")]
unsafe fn x11_composite_overlay(
    display: *mut x11_dl::xlib::Display,
    root: x11_dl::xlib::Window,
) -> Option<x11_dl::xlib::Window> {
    let (query, get_overlay, _) = x11_composite_api()?;
    let mut event_base = 0i32;
    let mut error_base = 0i32;
    if query(display, &mut event_base, &mut error_base) == 0 {
        return None;
    }
    let overlay = get_overlay(display, root);
    (overlay != 0).then_some(overlay)
}

/// 释放 `x11_composite_overlay` 取得的引用，避免同一客户端反复截图累积引用。
#[cfg(target_os = "linux")]
unsafe fn x11_release_composite_overlay(
    display: *mut x11_dl::xlib::Display,
    overlay: x11_dl::xlib::Window,
) {
    if let Some((_, _, release)) = x11_composite_api() {
        release(display, overlay);
    }
}

#[cfg(target_os = "linux")]
#[repr(C)]
struct XShmSegmentInfo {
    shmaddr: *mut std::ffi::c_char,
    shmseg: std::ffi::c_int,
    shmdt: std::ffi::c_ulong,
    shmattached: std::ffi::c_int,
}

#[cfg(target_os = "linux")]
type XShmQueryExtensionFn = unsafe extern "C" fn(*mut x11_dl::xlib::Display) -> std::ffi::c_int;
#[cfg(target_os = "linux")]
type XShmAttachFn =
    unsafe extern "C" fn(*mut x11_dl::xlib::Display, *mut XShmSegmentInfo) -> std::ffi::c_int;
#[cfg(target_os = "linux")]
type XShmDetachFn =
    unsafe extern "C" fn(*mut x11_dl::xlib::Display, *mut XShmSegmentInfo) -> std::ffi::c_int;
#[cfg(target_os = "linux")]
type XShmCreateImageFn = unsafe extern "C" fn(
    *mut x11_dl::xlib::Display,
    *mut x11_dl::xlib::Visual,
    std::ffi::c_uint,
    std::ffi::c_int,
    *mut std::ffi::c_char,
    *mut XShmSegmentInfo,
    std::ffi::c_uint,
    std::ffi::c_uint,
) -> *mut x11_dl::xlib::XImage;
#[cfg(target_os = "linux")]
type XShmGetImageFn = unsafe extern "C" fn(
    *mut x11_dl::xlib::Display,
    x11_dl::xlib::Drawable,
    *mut x11_dl::xlib::XImage,
    std::ffi::c_int,
    std::ffi::c_int,
    std::ffi::c_ulong,
) -> std::ffi::c_int;

#[cfg(target_os = "linux")]
type XShmApi = (
    XShmQueryExtensionFn,
    XShmAttachFn,
    XShmDetachFn,
    XShmCreateImageFn,
    XShmGetImageFn,
);

#[cfg(target_os = "linux")]
fn x11_shm_api() -> Option<XShmApi> {
    static API: OnceLock<Option<XShmApi>> = OnceLock::new();
    *API.get_or_init(|| unsafe {
        let mut handle = std::ptr::null_mut();
        for name in [b"libXext.so.6\0".as_slice(), b"libXext.so\0".as_slice()] {
            handle = libc::dlopen(name.as_ptr().cast(), libc::RTLD_LAZY | libc::RTLD_LOCAL);
            if !handle.is_null() {
                break;
            }
        }
        if handle.is_null() {
            return None;
        }
        let query = libc::dlsym(handle, b"XShmQueryExtension\0".as_ptr().cast());
        let attach = libc::dlsym(handle, b"XShmAttach\0".as_ptr().cast());
        let detach = libc::dlsym(handle, b"XShmDetach\0".as_ptr().cast());
        let create = libc::dlsym(handle, b"XShmCreateImage\0".as_ptr().cast());
        let get = libc::dlsym(handle, b"XShmGetImage\0".as_ptr().cast());
        if query.is_null()
            || attach.is_null()
            || detach.is_null()
            || create.is_null()
            || get.is_null()
        {
            return None;
        }
        Some((
            std::mem::transmute::<*mut std::ffi::c_void, XShmQueryExtensionFn>(query),
            std::mem::transmute::<*mut std::ffi::c_void, XShmAttachFn>(attach),
            std::mem::transmute::<*mut std::ffi::c_void, XShmDetachFn>(detach),
            std::mem::transmute::<*mut std::ffi::c_void, XShmCreateImageFn>(create),
            std::mem::transmute::<*mut std::ffi::c_void, XShmGetImageFn>(get),
        ))
    })
}

#[cfg(target_os = "linux")]
static X11_SHM_GUARD: Mutex<()> = Mutex::new(());
#[cfg(target_os = "linux")]
static X11_TRAP_ERROR: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(target_os = "linux")]
unsafe extern "C" fn x11_trap_error_handler(
    _: *mut x11_dl::xlib::Display,
    _: *mut x11_dl::xlib::XErrorEvent,
) -> std::ffi::c_int {
    X11_TRAP_ERROR.store(true, std::sync::atomic::Ordering::SeqCst);
    0
}

#[cfg(target_os = "linux")]
unsafe fn x11_image_pixels_to_rgba(
    image: &x11_dl::xlib::XImage,
    width: i32,
    height: i32,
) -> Option<Vec<u8>> {
    let bytes_per_pixel = (image.bits_per_pixel / 8) as usize;
    if bytes_per_pixel != 3 && bytes_per_pixel != 4 {
        return None;
    }
    let bytes = std::slice::from_raw_parts(
        image.data as *const u8,
        image.bytes_per_line as usize * height as usize,
    );
    let little_endian = image.byte_order == x11_dl::xlib::LSBFirst;
    let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
    for row in 0..height as usize {
        let line_start = row * image.bytes_per_line as usize;
        for pixel in bytes[line_start..line_start + width as usize * bytes_per_pixel]
            .chunks_exact(bytes_per_pixel)
        {
            let value = if bytes_per_pixel == 4 {
                if little_endian {
                    u32::from_le_bytes([pixel[0], pixel[1], pixel[2], pixel[3]])
                } else {
                    u32::from_be_bytes([pixel[0], pixel[1], pixel[2], pixel[3]])
                }
            } else if little_endian {
                u32::from(pixel[0]) | u32::from(pixel[1]) << 8 | u32::from(pixel[2]) << 16
            } else {
                u32::from(pixel[2]) | u32::from(pixel[1]) << 8 | u32::from(pixel[0]) << 16
            };
            rgba.push(x11_color(value, image.red_mask));
            rgba.push(x11_color(value, image.green_mask));
            rgba.push(x11_color(value, image.blue_mask));
            rgba.push(255);
        }
    }
    Some(rgba)
}
#[cfg(target_os = "linux")]
unsafe fn x11_capture_shm(
    xlib: &x11_dl::xlib::Xlib,
    display: *mut x11_dl::xlib::Display,
    screen: i32,
    drawable: x11_dl::xlib::Drawable,
    width: i32,
    height: i32,
) -> Option<(i32, i32, Vec<u8>)> {
    use std::sync::atomic::Ordering;
    let (query, attach, detach, create_image, get_image) = x11_shm_api()?;
    if query(display) == 0 {
        return None;
    }
    let depth = (xlib.XDefaultDepth)(display, screen);
    let visual = (xlib.XDefaultVisual)(display, screen);
    if visual.is_null() || depth <= 0 {
        return None;
    }
    let bytes = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    let shmid = libc::shmget(libc::IPC_PRIVATE, bytes.max(1), libc::IPC_CREAT | 0o600);
    if shmid < 0 {
        return None;
    }
    let addr = libc::shmat(shmid, std::ptr::null(), 0);
    if addr == (-1isize) as *mut std::ffi::c_void {
        libc::shmctl(shmid, libc::IPC_RMID, std::ptr::null_mut());
        return None;
    }
    let mut info = XShmSegmentInfo {
        shmaddr: addr.cast(),
        shmseg: shmid,
        shmdt: 0,
        shmattached: 0,
    };
    let image = create_image(
        display,
        visual,
        depth as std::ffi::c_uint,
        x11_dl::xlib::ZPixmap,
        addr.cast::<std::ffi::c_char>(),
        &mut info,
        width as std::ffi::c_uint,
        height as std::ffi::c_uint,
    );
    if image.is_null() {
        libc::shmdt(addr);
        libc::shmctl(shmid, libc::IPC_RMID, std::ptr::null_mut());
        return None;
    }
    let attach_ok = {
        let _guard = X11_SHM_GUARD.lock().unwrap_or_else(|err| err.into_inner());
        X11_TRAP_ERROR.store(false, Ordering::SeqCst);
        let previous = (xlib.XSetErrorHandler)(Some(x11_trap_error_handler));
        let attached = attach(display, &mut info);
        (xlib.XSync)(display, 0);
        let trapped = X11_TRAP_ERROR.swap(false, Ordering::SeqCst);
        (xlib.XSetErrorHandler)(previous);
        attached != 0 && !trapped && info.shmattached != 0
    };
    if !attach_ok {
        (xlib.XDestroyImage)(image);
        libc::shmdt(addr);
        libc::shmctl(shmid, libc::IPC_RMID, std::ptr::null_mut());
        return None;
    }
    let got = get_image(display, drawable, image, 0, 0, !0 as std::ffi::c_ulong) != 0;
    let result = if got {
        x11_image_pixels_to_rgba(&*image, width, height).map(|rgba| (width, height, rgba))
    } else {
        None
    };
    (xlib.XDestroyImage)(image);
    {
        let _guard = X11_SHM_GUARD.lock().unwrap_or_else(|err| err.into_inner());
        X11_TRAP_ERROR.store(false, Ordering::SeqCst);
        let previous = (xlib.XSetErrorHandler)(Some(x11_trap_error_handler));
        detach(display, &mut info);
        (xlib.XSync)(display, 0);
        X11_TRAP_ERROR.store(false, Ordering::SeqCst);
        (xlib.XSetErrorHandler)(previous);
    }
    libc::shmdt(addr);
    libc::shmctl(shmid, libc::IPC_RMID, std::ptr::null_mut());
    result
}

#[cfg(target_os = "linux")]
pub(crate) fn capture_screen_rgba() -> Result<(i32, i32, Vec<u8>)> {
    with_x11(|xlib, display, screen| unsafe {
        let width = (xlib.XDisplayWidth)(display, screen);
        let height = (xlib.XDisplayHeight)(display, screen);
        if width <= 0 || height <= 0 {
            return Err(anyhow!(crate::i18n::prompt_t(
                "tool.desktop_control.capture_failed"
            )));
        }
        let root = (xlib.XRootWindow)(display, screen);
        // 有合成器时优先读 Composite Overlay Window：它包含最终合成结果，
        // 透明覆盖层（桌宠、HUD 标注）的 alpha 才会被正确混合；直接读 root
        // 会把 ARGB 窗口的透明像素当成不透明黑块，甚至整屏变黑。
        let overlay = x11_composite_overlay(display, root);
        let drawable = overlay.unwrap_or(root);
        if let Some(frame) = x11_capture_shm(xlib, display, screen, drawable, width, height) {
            if let Some(overlay) = overlay {
                x11_release_composite_overlay(display, overlay);
            }
            return Ok(frame);
        }
        let mut image = std::ptr::null_mut();
        if let Some(overlay) = overlay {
            image = (xlib.XGetImage)(
                display,
                overlay,
                0,
                0,
                width as u32,
                height as u32,
                !0 as std::ffi::c_ulong,
                x11_dl::xlib::ZPixmap,
            );
        }
        if image.is_null() {
            image = (xlib.XGetImage)(
                display,
                root,
                0,
                0,
                width as u32,
                height as u32,
                !0 as std::ffi::c_ulong,
                x11_dl::xlib::ZPixmap,
            );
        }
        if let Some(overlay) = overlay {
            x11_release_composite_overlay(display, overlay);
        }
        if image.is_null() {
            return Err(anyhow!(crate::i18n::prompt_t(
                "tool.desktop_control.capture_failed"
            )));
        }
        let rgba = x11_image_pixels_to_rgba(&*image, width, height);
        (xlib.XDestroyImage)(image);
        let Some(rgba) = rgba else {
            return Err(anyhow!(crate::i18n::prompt_t(
                "tool.desktop_control.capture_failed"
            )));
        };
        Ok((width, height, rgba))
    })
}

#[cfg(target_os = "linux")]
fn with_x11<T>(
    operation: impl FnOnce(&x11_dl::xlib::Xlib, *mut x11_dl::xlib::Display, i32) -> Result<T>,
) -> Result<T> {
    let xlib = x11_dl::xlib::Xlib::open().map_err(|error| anyhow!("无法加载 X11：{error}"))?;
    unsafe {
        let display = (xlib.XOpenDisplay)(std::ptr::null());
        if display.is_null() {
            return Err(anyhow!(crate::i18n::prompt_t(
                "tool.desktop_control.unsupported_platform"
            )));
        }
        let screen = (xlib.XDefaultScreen)(display);
        let result = operation(&xlib, display, screen);
        (xlib.XCloseDisplay)(display);
        result
    }
}

#[cfg(target_os = "linux")]
fn with_xtest<T>(
    operation: impl FnOnce(
        &x11_dl::xlib::Xlib,
        &x11_dl::xtest::Xf86vmode,
        *mut x11_dl::xlib::Display,
        i32,
    ) -> Result<T>,
) -> Result<T> {
    let xlib = x11_dl::xlib::Xlib::open().map_err(|error| anyhow!("无法加载 X11：{error}"))?;
    let xtest = x11_dl::xtest::Xf86vmode::open()
        .map_err(|error| anyhow!("当前 X11 会话没有 XTest 扩展：{error}"))?;
    unsafe {
        let display = (xlib.XOpenDisplay)(std::ptr::null());
        if display.is_null() {
            return Err(anyhow!(crate::i18n::prompt_t(
                "tool.desktop_control.unsupported_platform"
            )));
        }
        let screen = (xlib.XDefaultScreen)(display);
        let result = operation(&xlib, &xtest, display, screen);
        (xlib.XCloseDisplay)(display);
        result
    }
}

#[cfg(target_os = "linux")]
fn x11_color(value: u32, mask: std::ffi::c_ulong) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let field = (value as u64 & mask) >> shift;
    let max = mask >> shift;
    ((field * 255 + max / 2) / max) as u8
}

#[cfg(not(any(windows, target_os = "linux")))]
pub(crate) fn capture_screen_rgba() -> Result<(i32, i32, Vec<u8>)> {
    Err(anyhow!(crate::i18n::prompt_t(
        "tool.desktop_control.unsupported_platform"
    )))
}

#[derive(Clone, Copy)]
pub(crate) enum MouseButton {
    Left,
    Right,
    Middle,
}

thread_local! {
    static OWN_PASSTHROUGH_ACTIVE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// 本进程顶层窗口在合成指针输入期间的临时点击穿透。输入条始终悬浮在屏幕
/// 顶部；当模型要点的坐标落在它（或本进程其他窗口）上时，这一下按下/抬起
/// 必须落到下面的真实应用，而不是被输入条截走。只在注入前后短暂放宽命中
/// 测试，结束后立即恢复，因此不影响用户手动操作输入条。
struct OwnWindowsPassthrough {
    owns_lock: bool,
    #[cfg(windows)]
    windows: Vec<(windows_sys::Win32::Foundation::HWND, isize, bool)>,
    #[cfg(target_os = "linux")]
    x11: Option<X11Passthrough>,
}

#[cfg(target_os = "linux")]
struct X11Passthrough {
    xlib: x11_dl::xlib::Xlib,
    fixes: x11_dl::xfixes::Xlib,
    display: *mut x11_dl::xlib::Display,
    region: x11_dl::xfixes::XserverRegion,
    windows: Vec<x11_dl::xlib::Window>,
}

impl OwnWindowsPassthrough {
    fn none() -> Self {
        Self {
            owns_lock: false,
            #[cfg(windows)]
            windows: Vec::new(),
            #[cfg(target_os = "linux")]
            x11: None,
        }
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
impl OwnWindowsPassthrough {
    fn at(_x: i32, _y: i32) -> Self {
        Self::none()
    }
}

#[cfg(windows)]
impl OwnWindowsPassthrough {
    fn at(x: i32, y: i32) -> Self {
        use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, RECT};
        use windows_sys::Win32::System::Threading::GetCurrentProcessId;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            EnumWindows, GetWindowRect, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
            SetLayeredWindowAttributes, SetWindowPos, LWA_ALPHA, SWP_FRAMECHANGED, SWP_NOACTIVATE,
            SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, WS_EX_LAYERED, WS_EX_TRANSPARENT,
        };
        if OWN_PASSTHROUGH_ACTIVE.with(|flag| flag.get()) {
            return Self::none();
        }
        struct Context {
            pid: u32,
            x: i32,
            y: i32,
            hits: Vec<HWND>,
        }
        unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> BOOL {
            let context = &mut *(lparam as *mut Context);
            if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 {
                return 1;
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid != context.pid {
                return 1;
            }
            let mut rect = std::mem::zeroed::<RECT>();
            if GetWindowRect(hwnd, &mut rect) == 0 {
                return 1;
            }
            if context.x < rect.left
                || context.x >= rect.right
                || context.y < rect.top
                || context.y >= rect.bottom
            {
                return 1;
            }
            // 已经是穿透窗口（Dive HUD）就不用再改。
            if win32_ex_style(hwnd) & WS_EX_TRANSPARENT as isize != 0 {
                return 1;
            }
            context.hits.push(hwnd);
            1
        }
        let mut context = Context {
            pid: unsafe { GetCurrentProcessId() },
            x,
            y,
            hits: Vec::new(),
        };
        unsafe {
            EnumWindows(Some(collect), &mut context as *mut Context as LPARAM);
        }
        if context.hits.is_empty() {
            return Self::none();
        }
        let mut windows = Vec::with_capacity(context.hits.len());
        for hwnd in context.hits {
            unsafe {
                let old = win32_ex_style(hwnd);
                let was_layered = old & WS_EX_LAYERED as isize != 0;
                win32_set_ex_style(
                    hwnd,
                    old | WS_EX_TRANSPARENT as isize | WS_EX_LAYERED as isize,
                );
                // 从非 layered 切到 layered 后必须显式给 alpha=255，
                // 否则窗口会因为默认全透明而看不到。
                if !was_layered {
                    SetLayeredWindowAttributes(hwnd, 0, 255, LWA_ALPHA);
                }
                SetWindowPos(
                    hwnd,
                    0,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                );
                windows.push((hwnd, old, was_layered));
            }
        }
        OWN_PASSTHROUGH_ACTIVE.with(|flag| flag.set(true));
        Self {
            owns_lock: true,
            windows,
        }
    }
}

#[cfg(windows)]
impl Drop for OwnWindowsPassthrough {
    fn drop(&mut self) {
        if !self.owns_lock {
            return;
        }
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SetWindowPos, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
        };
        for &(hwnd, old, _was_layered) in &self.windows {
            unsafe {
                win32_set_ex_style(hwnd, old);
                SetWindowPos(
                    hwnd,
                    0,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                );
            }
        }
        OWN_PASSTHROUGH_ACTIVE.with(|flag| flag.set(false));
    }
}

#[cfg(target_os = "linux")]
impl OwnWindowsPassthrough {
    fn at(x: i32, y: i32) -> Self {
        if OWN_PASSTHROUGH_ACTIVE.with(|flag| flag.get()) {
            return Self::none();
        }
        let Ok(xlib) = x11_dl::xlib::Xlib::open() else {
            return Self::none();
        };
        let Ok(fixes) = x11_dl::xfixes::Xlib::open() else {
            return Self::none();
        };
        unsafe {
            let display = (xlib.XOpenDisplay)(std::ptr::null());
            if display.is_null() {
                return Self::none();
            }
            let screen = (xlib.XDefaultScreen)(display);
            let root = (xlib.XRootWindow)(display, screen);
            let pid_atom = (xlib.XInternAtom)(
                display,
                b"_NET_WM_PID\0".as_ptr() as *const std::ffi::c_char,
                0,
            );
            if pid_atom == 0 {
                (xlib.XCloseDisplay)(display);
                return Self::none();
            }
            let pid = std::process::id() as std::ffi::c_ulong;
            let mut windows: Vec<x11_dl::xlib::Window> = Vec::new();
            let mut root_return = 0 as x11_dl::xlib::Window;
            let mut parent_return = 0 as x11_dl::xlib::Window;
            let mut children: *mut x11_dl::xlib::Window = std::ptr::null_mut();
            let mut child_count = 0u32;
            if (xlib.XQueryTree)(
                display,
                root,
                &mut root_return,
                &mut parent_return,
                &mut children,
                &mut child_count,
            ) != 0
                && !children.is_null()
            {
                for index in 0..child_count as usize {
                    let top = *children.add(index);
                    let mut attributes: x11_dl::xlib::XWindowAttributes = std::mem::zeroed();
                    if (xlib.XGetWindowAttributes)(display, top, &mut attributes) == 0
                        || attributes.map_state != x11_dl::xlib::IsViewable
                        || attributes.width <= 0
                        || attributes.height <= 0
                    {
                        continue;
                    }
                    let mut top_x = 0i32;
                    let mut top_y = 0i32;
                    let mut child = 0 as x11_dl::xlib::Window;
                    if (xlib.XTranslateCoordinates)(
                        display, top, root, 0, 0, &mut top_x, &mut top_y, &mut child,
                    ) == 0
                    {
                        continue;
                    }
                    let mut clients = Vec::new();
                    collect_own_x11_windows(
                        &xlib,
                        display,
                        top,
                        root,
                        pid,
                        pid_atom,
                        0,
                        &mut clients,
                    );
                    for (window, rect) in clients {
                        if x >= rect.x
                            && x < rect.x + rect.width
                            && y >= rect.y
                            && y < rect.y + rect.height
                        {
                            windows.push(window);
                        }
                    }
                }
                (xlib.XFree)(children as *mut std::ffi::c_void);
            }
            if windows.is_empty() {
                (xlib.XCloseDisplay)(display);
                return Self::none();
            }
            let region = (fixes.XFixesCreateRegion)(display, std::ptr::null_mut(), 0);
            if region == 0 {
                (xlib.XCloseDisplay)(display);
                return Self::none();
            }
            for &window in &windows {
                // XFixes ShapeInput = 2：置为空输入区域即点击穿透。
                (fixes.XFixesSetWindowShapeRegion)(display, window, 2, 0, 0, region);
            }
            (xlib.XFlush)(display);
            OWN_PASSTHROUGH_ACTIVE.with(|flag| flag.set(true));
            Self {
                owns_lock: true,
                x11: Some(X11Passthrough {
                    xlib,
                    fixes,
                    display,
                    region,
                    windows,
                }),
            }
        }
    }
}

#[cfg(target_os = "linux")]
impl Drop for OwnWindowsPassthrough {
    fn drop(&mut self) {
        if !self.owns_lock {
            return;
        }
        if let Some(state) = self.x11.as_ref() {
            unsafe {
                for &window in &state.windows {
                    // region 传 0 恢复默认的整窗输入区域。
                    (state.fixes.XFixesSetWindowShapeRegion)(state.display, window, 2, 0, 0, 0);
                }
                (state.xlib.XFlush)(state.display);
                (state.fixes.XFixesDestroyRegion)(state.display, state.region);
                (state.xlib.XCloseDisplay)(state.display);
            }
        }
        OWN_PASSTHROUGH_ACTIVE.with(|flag| flag.set(false));
    }
}

pub(crate) fn mouse_click(button: MouseButton, x: i32, y: i32) -> Result<()> {
    let _passthrough = OwnWindowsPassthrough::at(x, y);
    mouse_down(button, x, y)?;
    mouse_up(button, x, y)?;
    Ok(())
}

pub(crate) fn mouse_double_click(button: MouseButton, x: i32, y: i32) -> Result<()> {
    let _passthrough = OwnWindowsPassthrough::at(x, y);
    mouse_click(button, x, y)?;
    std::thread::sleep(std::time::Duration::from_millis(80));
    mouse_click(button, x, y)?;
    Ok(())
}

pub(crate) fn mouse_down(button: MouseButton, x: i32, y: i32) -> Result<()> {
    let _passthrough = OwnWindowsPassthrough::at(x, y);
    set_cursor_pos(x, y)?;
    match button {
        MouseButton::Left => send_mouse_event(MouseEvent::LeftDown),
        MouseButton::Right => send_mouse_event(MouseEvent::RightDown),
        MouseButton::Middle => send_mouse_event(MouseEvent::MiddleDown),
    }
}

pub(crate) fn mouse_up(button: MouseButton, x: i32, y: i32) -> Result<()> {
    let _passthrough = OwnWindowsPassthrough::at(x, y);
    set_cursor_pos(x, y)?;
    match button {
        MouseButton::Left => send_mouse_event(MouseEvent::LeftUp),
        MouseButton::Right => send_mouse_event(MouseEvent::RightUp),
        MouseButton::Middle => send_mouse_event(MouseEvent::MiddleUp),
    }
}

pub(crate) fn mouse_scroll(x: i32, y: i32, steps: i32) -> Result<()> {
    let _passthrough = OwnWindowsPassthrough::at(x, y);
    set_cursor_pos(x, y)?;
    send_mouse_wheel(steps)
}

pub(crate) async fn smooth_move(x: i32, y: i32, duration_ms: u64) -> Result<()> {
    if duration_ms == 0 {
        return set_cursor_pos(x, y);
    }
    let (sx, sy) = cursor_pos().unwrap_or((x, y));
    let steps = ((duration_ms as f64 / 1000.0) * 60.0).max(1.0) as i32;
    let step_ms = (duration_ms / steps.max(1) as u64).max(1);
    for i in 1..=steps {
        let t = i as f64 / steps as f64;
        let nx = (sx as f64 + (x - sx) as f64 * t).round() as i32;
        let ny = (sy as f64 + (y - sy) as f64 * t).round() as i32;
        set_cursor_pos(nx, ny)?;
        sleep(Duration::from_millis(step_ms)).await;
    }
    Ok(())
}

pub(crate) fn send_key_sequence(keys: &str) -> Result<()> {
    let parts: Vec<&str> = keys
        .split('+')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if parts.is_empty() {
        return Err(anyhow!(crate::i18n::prompt_t(
            "tool.desktop_control.key_required"
        )));
    }
    let mut modifiers = Vec::new();
    let mut main = None;
    for part in parts {
        if let Some(modifier) = parse_modifier(part) {
            modifiers.push(modifier);
        } else if main.is_none() {
            main = Some(part);
        }
    }
    if let Some(main_key) = main {
        for m in &modifiers {
            key_down(*m)?;
        }
        send_key(main_key)?;
        for m in modifiers.iter().rev() {
            key_up(*m)?;
        }
        return Ok(());
    }
    if modifiers.is_empty() {
        return Err(anyhow!(crate::i18n::prompt_t(
            "tool.desktop_control.key_required"
        )));
    }
    for modifier in modifiers {
        key_down(modifier)?;
        key_up(modifier)?;
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TextSegment {
    Char(char),
    Enter,
    Tab,
}

/// Text fields receive newlines and tabs as key presses, not as Unicode
/// characters. Sending U+000A through a keysym lookup used to fail on X11 and
/// silently drop line breaks on Windows; splitting them out also collapses
/// CRLF into one Enter so pasted multi-line text does not double-submit.
fn text_input_segments(text: &str) -> Vec<TextSegment> {
    let mut segments = Vec::with_capacity(text.chars().count());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                segments.push(TextSegment::Enter);
            }
            '\n' => segments.push(TextSegment::Enter),
            '\t' => segments.push(TextSegment::Tab),
            _ => segments.push(TextSegment::Char(ch)),
        }
    }
    segments
}

#[cfg(windows)]
pub(crate) fn send_unicode_text(text: &str) -> Result<()> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE,
        VK_RETURN, VK_TAB,
    };
    let keyboard_input = |vk: u16, scan: u16, flags: u32| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: windows_sys::Win32::UI::Input::KeyboardAndMouse::INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let mut inputs = Vec::new();
    for segment in text_input_segments(text) {
        match segment {
            TextSegment::Enter | TextSegment::Tab => {
                let vk = match segment {
                    TextSegment::Enter => VK_RETURN,
                    TextSegment::Tab => VK_TAB,
                    TextSegment::Char(_) => unreachable!(),
                };
                inputs.push(keyboard_input(vk, 0, 0));
                inputs.push(keyboard_input(vk, 0, KEYEVENTF_KEYUP));
            }
            TextSegment::Char(ch) => {
                // SendInput accepts UTF-16 code units. A scalar above U+FFFF
                // therefore needs two press/release pairs; casting directly to
                // u16 would lose the upper surrogate.
                let mut units = [0u16; 2];
                for unit in ch.encode_utf16(&mut units).iter().copied() {
                    inputs.push(keyboard_input(0, unit, KEYEVENTF_UNICODE));
                    inputs.push(keyboard_input(0, unit, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
                }
            }
        }
    }
    for chunk in inputs.chunks(128) {
        let sent = unsafe {
            SendInput(
                chunk.len() as u32,
                chunk.as_ptr(),
                std::mem::size_of::<INPUT>() as i32,
            )
        };
        if sent != chunk.len() as u32 {
            return Err(anyhow!(crate::i18n::prompt_t(
                "tool.desktop_control.capture_failed"
            )));
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
unsafe fn x11_keysym_keycode(
    xlib: &x11_dl::xlib::Xlib,
    display: *mut x11_dl::xlib::Display,
    name: &str,
) -> Result<u32> {
    let name = std::ffi::CString::new(name)
        .map_err(|_| anyhow!(crate::i18n::prompt_t("tool.desktop_control.key_required")))?;
    let keysym = (xlib.XStringToKeysym)(name.as_ptr());
    let keycode = (xlib.XKeysymToKeycode)(display, keysym);
    if keysym == 0 || keycode == 0 {
        return Err(anyhow!(crate::i18n::prompt_t(
            "tool.desktop_control.capture_failed"
        )));
    }
    Ok(u32::from(keycode))
}

#[cfg(target_os = "linux")]
unsafe fn x11_fake_keycode(
    xtest: &x11_dl::xtest::Xf86vmode,
    display: *mut x11_dl::xlib::Display,
    keycode: u32,
    pressed: bool,
) -> Result<()> {
    if (xtest.XTestFakeKeyEvent)(display, keycode, i32::from(pressed), 0) == 0 {
        return Err(anyhow!(crate::i18n::prompt_t(
            "tool.desktop_control.capture_failed"
        )));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
unsafe fn x11_fake_key(
    xlib: &x11_dl::xlib::Xlib,
    xtest: &x11_dl::xtest::Xf86vmode,
    display: *mut x11_dl::xlib::Display,
    name: &str,
    pressed: bool,
) -> Result<()> {
    let keycode = x11_keysym_keycode(xlib, display, name)?;
    x11_fake_keycode(xtest, display, keycode, pressed)
}

/// XStringToKeysym is a direct mapping only for characters represented by the
/// active XKB layout. Returns the keycode and keysym when the layout has a
/// printable key for `ch`; layout mappings that need AltGr or a non-default
/// group are deliberately left to the Unicode fallback.
#[cfg(target_os = "linux")]
unsafe fn x11_char_mapping(
    xlib: &x11_dl::xlib::Xlib,
    display: *mut x11_dl::xlib::Display,
    ch: char,
) -> Option<(u32, std::ffi::c_ulong)> {
    if !ch.is_ascii() {
        return None;
    }
    let name = std::ffi::CString::new(ch.to_string()).ok()?;
    let keysym = (xlib.XStringToKeysym)(name.as_ptr());
    if keysym == 0 {
        return None;
    }
    let keycode = (xlib.XKeysymToKeycode)(display, keysym);
    if keycode == 0 {
        return None;
    }
    Some((u32::from(keycode), keysym))
}

/// Spacing between synthesized key events on X11.
///
/// XTest only queues events on our connection; slow clients and input methods
/// (fcitx/ibus/XIM) consume them asynchronously. Sending a whole string with
/// no pacing made them coalesce and reorder — `abcdefghij` arrived as
/// `abcdefjihg`. A 12 ms gap (xdotool's default) is enough for every client
/// we tested to keep both order and bytes.
#[cfg(target_os = "linux")]
const X11_TYPING_INTERVAL: std::time::Duration = std::time::Duration::from_millis(12);

/// Keycodes borrowed from the live X11 keymap so non-ASCII characters can be
/// typed as ordinary key presses.
///
/// The previous `Ctrl+Shift+U` + hex + Return sequence only works when the
/// focused client implements that input method (GTK and Qt do; xterm and
/// Chromium do not). Elsewhere it leaked the literal hex digits into the field
/// and the terminating Return activated whatever button had focus.
///
/// X clients resolve a key press against the mapping that is current *when they
/// process it*, so re-pointing a single keycode for every character makes a
/// lagging client render all pending characters with the last mapping (`ab中文`
/// arrived as `ab文文`). Every distinct character therefore keeps its own
/// keycode for the whole batch, and remapping only happens between batches.
#[cfg(target_os = "linux")]
struct X11BorrowedKeycodes {
    keysyms_per_keycode: i32,
    /// Borrowed keycode plus the symbols it had before we took it.
    owned: Vec<(u8, Vec<std::ffi::c_ulong>)>,
}

/// How long clients get to consume already queued key presses before borrowed
/// keycodes are pointed at a new set of characters or restored.
#[cfg(target_os = "linux")]
const X11_KEYMAP_SETTLE: std::time::Duration = std::time::Duration::from_millis(60);

/// Upper bound on borrowed keycodes, so a layout with many free slots does not
/// produce a huge keymap rewrite.
#[cfg(target_os = "linux")]
const X11_MAX_BORROWED_KEYCODES: usize = 64;

#[cfg(target_os = "linux")]
unsafe fn x11_borrow_keycodes(
    xlib: &x11_dl::xlib::Xlib,
    display: *mut x11_dl::xlib::Display,
) -> Option<X11BorrowedKeycodes> {
    let mut min_keycode = 0;
    let mut max_keycode = 0;
    (xlib.XDisplayKeycodes)(display, &mut min_keycode, &mut max_keycode);
    if max_keycode <= min_keycode {
        return None;
    }
    let count = max_keycode - min_keycode + 1;
    let mut per_keycode = 0;
    let map = (xlib.XGetKeyboardMapping)(display, min_keycode as u8, count, &mut per_keycode);
    if map.is_null() || per_keycode <= 0 {
        return None;
    }
    let mut owned: Vec<(u8, Vec<std::ffi::c_ulong>)> = Vec::new();
    for index in 0..count as usize {
        if owned.len() >= X11_MAX_BORROWED_KEYCODES {
            break;
        }
        let keycode = min_keycode + index as i32;
        // 键码 8 以下是核心键盘区，250 以上常被 XKB/输入法预留，避开。
        if keycode <= 8 || keycode >= 250 {
            continue;
        }
        let start = index * per_keycode as usize;
        let symbols: Vec<std::ffi::c_ulong> = (0..per_keycode as usize)
            .map(|offset| *map.add(start + offset))
            .collect();
        // 只借完全空闲的键位，占着真实按键的键位一律不碰。
        if symbols.iter().all(|symbol| *symbol == 0) {
            owned.push((keycode as u8, symbols));
        }
    }
    (xlib.XFree)(map as *mut std::ffi::c_void);
    if owned.is_empty() {
        return None;
    }
    Some(X11BorrowedKeycodes {
        keysyms_per_keycode: per_keycode,
        owned,
    })
}

#[cfg(target_os = "linux")]
fn x11_unicode_keysym(ch: char) -> std::ffi::c_ulong {
    let code = ch as u32;
    // Latin-1 字符的 keysym 与码位相同，其余字符使用 X11 的 Unicode keysym 区段。
    let keysym = if code <= 0xff {
        code
    } else {
        0x0100_0000 + code
    };
    keysym as std::ffi::c_ulong
}

#[cfg(target_os = "linux")]
unsafe fn x11_point_keycode_at(
    xlib: &x11_dl::xlib::Xlib,
    display: *mut x11_dl::xlib::Display,
    keycode: u8,
    keysyms_per_keycode: i32,
    ch: char,
) {
    let mut symbols = vec![x11_unicode_keysym(ch); keysyms_per_keycode as usize];
    (xlib.XChangeKeyboardMapping)(
        display,
        i32::from(keycode),
        keysyms_per_keycode,
        symbols.as_mut_ptr(),
        1,
    );
    (xlib.XSync)(display, 0);
}

#[cfg(target_os = "linux")]
unsafe fn x11_restore_keycodes(
    xlib: &x11_dl::xlib::Xlib,
    display: *mut x11_dl::xlib::Display,
    borrowed: &X11BorrowedKeycodes,
) {
    for (keycode, original) in &borrowed.owned {
        let mut symbols = original.clone();
        (xlib.XChangeKeyboardMapping)(
            display,
            i32::from(*keycode),
            borrowed.keysyms_per_keycode,
            symbols.as_mut_ptr(),
            1,
        );
    }
    (xlib.XSync)(display, 0);
}

/// Types `segments` in order, pacing every event.
///
/// Layout characters keep using their real keycodes. Every distinct character
/// that no keycode types gets its own borrowed keycode, so a client that
/// processes events late still resolves each press correctly. Borrowed keycodes
/// are re-pointed once per batch, up front: changing a keycode between presses
/// makes an already queued press resolve with the newer mapping (`ab中文`
/// arriving as `ab文文`), and pressing right after a change resolves with the
/// older one (`你` arriving as garbage).
#[cfg(target_os = "linux")]
unsafe fn x11_type_segments(
    xlib: &x11_dl::xlib::Xlib,
    xtest: &x11_dl::xtest::Xf86vmode,
    display: *mut x11_dl::xlib::Display,
    borrowed: Option<&X11BorrowedKeycodes>,
    segments: &[TextSegment],
) -> Result<()> {
    let mut index = 0usize;
    while index < segments.len() {
        // 先扫出这一批要用的不同字符，一次改完键位再发按键。
        let mut batch_chars: Vec<char> = Vec::new();
        let mut batch_end = segments.len();
        if let Some(borrowed) = borrowed {
            let mut cursor = index;
            while cursor < segments.len() {
                if let TextSegment::Char(ch) = segments[cursor] {
                    if x11_char_mapping(xlib, display, ch).is_none()
                        && !batch_chars.iter().any(|known| *known == ch)
                    {
                        if batch_chars.len() >= borrowed.owned.len() {
                            break;
                        }
                        batch_chars.push(ch);
                    }
                }
                cursor += 1;
            }
            batch_end = cursor.max(index + 1);
            if !batch_chars.is_empty() {
                // 上一批按键先让客户端消化完，再改键位。
                (xlib.XSync)(display, 0);
                std::thread::sleep(X11_KEYMAP_SETTLE);
                for (slot, ch) in batch_chars.iter().enumerate() {
                    x11_point_keycode_at(
                        xlib,
                        display,
                        borrowed.owned[slot].0,
                        borrowed.keysyms_per_keycode,
                        *ch,
                    );
                }
                (xlib.XSync)(display, 0);
                // 客户端处理 MappingNotify 需要时间，等它跟上再按键。
                std::thread::sleep(X11_KEYMAP_SETTLE);
            }
        }
        for segment in &segments[index..batch_end] {
            match segment {
                TextSegment::Enter => {
                    x11_fake_key(xlib, xtest, display, "Return", true)?;
                    x11_fake_key(xlib, xtest, display, "Return", false)?;
                }
                TextSegment::Tab => {
                    x11_fake_key(xlib, xtest, display, "Tab", true)?;
                    x11_fake_key(xlib, xtest, display, "Tab", false)?;
                }
                TextSegment::Char(ch) => {
                    if let Some((keycode, keysym)) = x11_char_mapping(xlib, display, *ch) {
                        // The unshifted and shifted level tell us whether a plain
                        // keycode would type the wrong character (e.g. uppercase
                        // letters and punctuation need Shift).
                        let unshifted = (xlib.XkbKeycodeToKeysym)(display, keycode as u8, 0, 0);
                        let shifted = (xlib.XkbKeycodeToKeysym)(display, keycode as u8, 0, 1);
                        let needs_shift = shifted == keysym && unshifted != keysym;
                        let shift = if needs_shift {
                            Some(x11_keysym_keycode(xlib, display, "Shift_L")?)
                        } else {
                            None
                        };
                        if let Some(shift_code) = shift {
                            x11_fake_keycode(xtest, display, shift_code, true)?;
                        }
                        x11_fake_keycode(xtest, display, keycode, true)?;
                        x11_fake_keycode(xtest, display, keycode, false)?;
                        if let Some(shift_code) = shift {
                            x11_fake_keycode(xtest, display, shift_code, false)?;
                        }
                    } else {
                        let borrowed = borrowed.ok_or_else(|| {
                            anyhow!("当前 X11 键位表没有空闲键位，无法输入非 ASCII 字符")
                        })?;
                        let slot = batch_chars
                            .iter()
                            .position(|known| known == ch)
                            .ok_or_else(|| {
                                anyhow!("当前 X11 键位表没有空闲键位，无法输入非 ASCII 字符")
                            })?;
                        let keycode = borrowed.owned[slot].0;
                        x11_fake_keycode(xtest, display, u32::from(keycode), true)?;
                        x11_fake_keycode(xtest, display, u32::from(keycode), false)?;
                    }
                }
            }
            (xlib.XSync)(display, 0);
            std::thread::sleep(X11_TYPING_INTERVAL);
        }
        index = batch_end;
    }
    (xlib.XSync)(display, 0);
    // 还原键位前留出解析时间，否则最后几个字符可能按原始映射解释。
    std::thread::sleep(X11_KEYMAP_SETTLE);
    Ok(())
}

#[cfg(target_os = "linux")]
pub(crate) fn send_unicode_text(text: &str) -> Result<()> {
    let segments = text_input_segments(text);
    with_xtest(|xlib, xtest, display, _| unsafe {
        let borrowed = x11_borrow_keycodes(xlib, display);
        let result = x11_type_segments(xlib, xtest, display, borrowed.as_ref(), &segments);
        // 借用键位必须在收尾时还原，失败路径同样要还原，否则会污染全局键盘映射。
        if let Some(borrowed) = borrowed.as_ref() {
            x11_restore_keycodes(xlib, display, borrowed);
        }
        result
    })
}

#[cfg(not(any(windows, target_os = "linux")))]
fn send_unicode_text(_text: &str) -> Result<()> {
    Err(anyhow!(crate::i18n::prompt_t(
        "tool.desktop_control.unsupported_platform"
    )))
}

fn build_vk_for_key(key: &str) -> Option<VkCode> {
    let key = key.trim().to_lowercase();
    if key.is_empty() {
        return None;
    }
    let named = match key.as_str() {
        "enter" | "return" => Some(0x0D),
        "tab" => Some(0x09),
        "esc" | "escape" => Some(0x1B),
        "backspace" | "back" => Some(0x08),
        "delete" | "del" => Some(0x2E),
        "insert" | "ins" => Some(0x2D),
        "home" => Some(0x24),
        "end" => Some(0x23),
        "pageup" | "pgup" => Some(0x21),
        "pagedown" | "pgdn" => Some(0x22),
        "left" | "arrowleft" => Some(0x25),
        "right" | "arrowright" => Some(0x27),
        "up" | "arrowup" => Some(0x26),
        "down" | "arrowdown" => Some(0x28),
        "space" => Some(0x20),
        "+" | "=" => Some(0xBB),
        "-" => Some(0xBD),
        "mute" => Some(0xAD),
        "volumedown" => Some(0xAE),
        "volumeup" => Some(0xAF),
        "medianext" => Some(0xB0),
        "mediaprevious" => Some(0xB1),
        "mediaplaypause" => Some(0xB3),
        "win" | "meta" | "super" => Some(0x5B),
        _ => None,
    };
    if let Some(vk) = named {
        return Some(VkCode::Raw(vk as u16));
    }
    if key.starts_with('f') && key.len() <= 3 {
        if let Ok(num) = key[1..].parse::<u8>() {
            if (1..=24).contains(&num) {
                return Some(VkCode::Raw(0x70 + (num as u16 - 1)));
            }
        }
    }
    if key.len() == 1 {
        let ch = key.chars().next().unwrap();
        if ch.is_ascii_alphanumeric() {
            return Some(VkCode::Raw(ch.to_ascii_uppercase() as u16));
        }
    }
    None
}

fn parse_modifier(key: &str) -> Option<VkCode> {
    match key.trim().to_lowercase().as_str() {
        "ctrl" | "control" => Some(VkCode::Control),
        "shift" => Some(VkCode::Shift),
        "alt" => Some(VkCode::Alt),
        "win" | "meta" | "super" => Some(VkCode::LWin),
        _ => None,
    }
}

fn send_key(key: &str) -> Result<()> {
    let vk = build_vk_for_key(key)
        .ok_or_else(|| anyhow!(crate::i18n::prompt_t("tool.desktop_control.key_required")))?;
    key_down(vk)?;
    key_up(vk)?;
    Ok(())
}

fn key_down(key: VkCode) -> Result<()> {
    send_key_event(key, false)
}

fn key_up(key: VkCode) -> Result<()> {
    send_key_event(key, true)
}

#[cfg(all(test, target_os = "linux"))]
mod x11_text_input_tests {
    use super::{text_input_segments, x11_unicode_keysym, TextSegment};

    #[test]
    fn unicode_keysyms_follow_the_x11_convention() {
        // Latin-1 keysyms equal the code point; everything else lives in the
        // 0x01000000 Unicode range so any X client can resolve it.
        assert_eq!(x11_unicode_keysym('A'), 0x41);
        assert_eq!(x11_unicode_keysym('é'), 0xe9);
        assert_eq!(x11_unicode_keysym('中'), 0x0100_4e2d);
        assert_eq!(x11_unicode_keysym('😀'), 0x0101_f600);
    }

    #[test]
    fn text_segments_split_control_characters() {
        assert_eq!(
            text_input_segments("a\r\nb\tc"),
            vec![
                TextSegment::Char('a'),
                TextSegment::Enter,
                TextSegment::Char('b'),
                TextSegment::Tab,
                TextSegment::Char('c'),
            ]
        );
    }

    /// 真实 X 会话里的端到端校验：由 xterm 承接输入，逐字节比对结果。
    ///
    /// 需要桌面会话、xterm 与 xdotool，默认跳过；设置
    /// `WUNDER_X11_TYPING_E2E=1` 时执行。它覆盖的是合成按键的真实链路：
    /// 顺序、中文字符，以及结尾回车不被重复或丢失。
    #[test]
    fn types_into_a_real_x_client_in_order() {
        if std::env::var_os("WUNDER_X11_TYPING_E2E").is_none() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("wunder-typing-e2e-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("创建临时目录失败");
        let out = dir.join("received.txt");
        let title = format!("wunder-type-e2e-{}", std::process::id());
        let script = format!(
            "IFS= read -r line; printf '%s' \"$line\" > '{}'",
            out.display()
        );
        let mut child = std::process::Command::new("xterm")
            .args([
                "-geometry",
                "40x6+240+240",
                "-title",
                title.as_str(),
                "-e",
                "sh",
                "-c",
                script.as_str(),
            ])
            // 测试只验证合成按键本身，不让输入法拦截，才能测出稳定结果。
            .env_remove("XMODIFIERS")
            .spawn()
            .expect("xterm 启动失败");

        let mut focused = false;
        for _ in 0..60 {
            let found = std::process::Command::new("xdotool")
                .args(["search", "--name", &title])
                .output();
            if let Ok(found) = found {
                let stdout = String::from_utf8_lossy(&found.stdout);
                if let Some(id) = stdout
                    .lines()
                    .next()
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                {
                    // `xdotool search` 返回的 id 不一定是承接键盘事件的客户端窗口，
                    // 对它调 windowfocus 时按键会落空；像用户那样点一下窗口中心才可靠。
                    let geometry = std::process::Command::new("xdotool")
                        .args(["getwindowgeometry", "--shell", id])
                        .output();
                    if let Ok(geometry) = geometry {
                        let text = String::from_utf8_lossy(&geometry.stdout).to_string();
                        let field = |name: &str| {
                            text.lines()
                                .find_map(|line| line.strip_prefix(&format!("{name}=")))
                                .and_then(|value| value.trim().parse::<i32>().ok())
                        };
                        if let (Some(x), Some(y), Some(w), Some(h)) =
                            (field("X"), field("Y"), field("WIDTH"), field("HEIGHT"))
                        {
                            let center_x = (x + w / 2).to_string();
                            let center_y = (y + h / 2).to_string();
                            let _ = std::process::Command::new("xdotool")
                                .args([
                                    "mousemove",
                                    center_x.as_str(),
                                    center_y.as_str(),
                                    "click",
                                    "1",
                                ])
                                .status();
                            std::thread::sleep(std::time::Duration::from_millis(300));
                            let active = std::process::Command::new("xdotool")
                                .args(["getwindowfocus", "getwindowname"])
                                .output()
                                .ok()
                                .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string());
                            if active.as_deref() == Some(title.as_str()) {
                                focused = true;
                                break;
                            }
                        }
                    }
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert!(focused, "没有找到 xterm 窗口，无法完成端到端校验");

        super::send_unicode_text("ab中文cd中文ef 心舰\n").expect("合成输入失败");

        let mut received = String::new();
        for _ in 0..50 {
            if let Ok(text) = std::fs::read_to_string(&out) {
                received = text;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        let _ = child.kill();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(received, "ab中文cd中文ef 心舰");
    }
}

#[derive(Clone, Copy)]
enum VkCode {
    Control,
    Shift,
    Alt,
    LWin,
    Raw(u16),
}

#[cfg(windows)]
fn send_key_event(key: VkCode, key_up: bool) -> Result<()> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP,
        VK_CONTROL, VK_LWIN, VK_MENU, VK_SHIFT,
    };
    let vk: u16 = match key {
        VkCode::Control => VK_CONTROL,
        VkCode::Shift => VK_SHIFT,
        VkCode::Alt => VK_MENU,
        VkCode::LWin => VK_LWIN,
        VkCode::Raw(value) => value,
    };
    let mut flags = if key_up { KEYEVENTF_KEYUP } else { 0 };
    if is_extended_key(vk) {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    let input = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: windows_sys::Win32::UI::Input::KeyboardAndMouse::INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let sent = unsafe { SendInput(1, &input, std::mem::size_of::<INPUT>() as i32) };
    if sent == 0 {
        return Err(anyhow!(crate::i18n::prompt_t(
            "tool.desktop_control.capture_failed"
        )));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn send_key_event(key: VkCode, key_up: bool) -> Result<()> {
    let name = match key {
        VkCode::Control => "Control_L".to_string(),
        VkCode::Shift => "Shift_L".to_string(),
        VkCode::Alt => "Alt_L".to_string(),
        VkCode::LWin => "Super_L".to_string(),
        VkCode::Raw(value) => x11_key_name(value)
            .ok_or_else(|| anyhow!(crate::i18n::prompt_t("tool.desktop_control.key_required")))?,
    };
    let name = std::ffi::CString::new(name)
        .map_err(|_| anyhow!(crate::i18n::prompt_t("tool.desktop_control.key_required")))?;
    with_xtest(|xlib, xtest, display, _| unsafe {
        let keysym = (xlib.XStringToKeysym)(name.as_ptr());
        let keycode = (xlib.XKeysymToKeycode)(display, keysym);
        if keysym == 0
            || keycode == 0
            || (xtest.XTestFakeKeyEvent)(display, keycode as u32, i32::from(!key_up), 0) == 0
        {
            return Err(anyhow!(crate::i18n::prompt_t(
                "tool.desktop_control.capture_failed"
            )));
        }
        (xlib.XFlush)(display);
        Ok(())
    })
}

#[cfg(target_os = "linux")]
fn x11_key_name(value: u16) -> Option<String> {
    let name = match value {
        0x0D => "Return".to_string(),
        0x09 => "Tab".to_string(),
        0x1B => "Escape".to_string(),
        0x08 => "BackSpace".to_string(),
        0x2E => "Delete".to_string(),
        0x2D => "Insert".to_string(),
        0x24 => "Home".to_string(),
        0x23 => "End".to_string(),
        0x21 => "Page_Up".to_string(),
        0x22 => "Page_Down".to_string(),
        0x25 => "Left".to_string(),
        0x27 => "Right".to_string(),
        0x26 => "Up".to_string(),
        0x28 => "Down".to_string(),
        0x20 => "space".to_string(),
        0xBB => "equal".to_string(),
        0xBD => "minus".to_string(),
        0xAD => "XF86AudioMute".to_string(),
        0xAE => "XF86AudioLowerVolume".to_string(),
        0xAF => "XF86AudioRaiseVolume".to_string(),
        0xB0 => "XF86AudioNext".to_string(),
        0xB1 => "XF86AudioPrev".to_string(),
        0xB3 => "XF86AudioPlay".to_string(),
        0x5B => "Super_L".to_string(),
        value if (0x70..=0x87).contains(&value) => format!("F{}", value - 0x70 + 1),
        value if matches!(value, 0x30..=0x39 | 0x41..=0x5A | 0x61..=0x7A) => {
            char::from_u32(u32::from(value)).map(|ch| ch.to_string())?
        }
        _ => return None,
    };
    Some(name)
}

#[cfg(not(any(windows, target_os = "linux")))]
fn send_key_event(key: VkCode, _key_up: bool) -> Result<()> {
    let _ = match key {
        VkCode::Raw(value) => value,
        VkCode::Control | VkCode::Shift | VkCode::Alt | VkCode::LWin => 0,
    };
    Err(anyhow!(crate::i18n::prompt_t(
        "tool.desktop_control.unsupported_platform"
    )))
}

#[cfg(windows)]
fn is_extended_key(vk: u16) -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        VK_DELETE, VK_DOWN, VK_END, VK_HOME, VK_INSERT, VK_LEFT, VK_NEXT, VK_PRIOR, VK_RIGHT, VK_UP,
    };
    matches!(
        vk,
        VK_INSERT
            | VK_DELETE
            | VK_HOME
            | VK_END
            | VK_PRIOR
            | VK_NEXT
            | VK_LEFT
            | VK_RIGHT
            | VK_UP
            | VK_DOWN
    )
}

pub(crate) fn move_pointer(x: i32, y: i32) -> Result<()> {
    set_cursor_pos(x, y)
}

#[cfg(windows)]
fn set_cursor_pos(x: i32, y: i32) -> Result<()> {
    use windows_sys::Win32::UI::WindowsAndMessaging::SetCursorPos;
    let ok = unsafe { SetCursorPos(x, y) };
    if ok == 0 {
        return Err(anyhow!(crate::i18n::prompt_t(
            "tool.desktop_control.capture_failed"
        )));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn set_cursor_pos(x: i32, y: i32) -> Result<()> {
    with_xtest(|xlib, xtest, display, screen| unsafe {
        if (xtest.XTestFakeMotionEvent)(display, screen, x, y, 0) == 0 {
            return Err(anyhow!(crate::i18n::prompt_t(
                "tool.desktop_control.capture_failed"
            )));
        }
        (xlib.XFlush)(display);
        Ok(())
    })
}

#[cfg(not(any(windows, target_os = "linux")))]
fn set_cursor_pos(_x: i32, _y: i32) -> Result<()> {
    Err(anyhow!(crate::i18n::prompt_t(
        "tool.desktop_control.unsupported_platform"
    )))
}

#[cfg(windows)]
pub(crate) fn cursor_pos() -> Option<(i32, i32)> {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;
    let mut point = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
    let ok = unsafe { GetCursorPos(&mut point) };
    if ok == 0 {
        return None;
    }
    Some((point.x, point.y))
}

#[cfg(target_os = "linux")]
pub(crate) fn cursor_pos() -> Option<(i32, i32)> {
    with_x11(|xlib, display, screen| unsafe {
        let root = (xlib.XRootWindow)(display, screen);
        let mut root_return = 0;
        let mut child_return = 0;
        let mut root_x = 0;
        let mut root_y = 0;
        let mut win_x = 0;
        let mut win_y = 0;
        let mut mask = 0;
        if (xlib.XQueryPointer)(
            display,
            root,
            &mut root_return,
            &mut child_return,
            &mut root_x,
            &mut root_y,
            &mut win_x,
            &mut win_y,
            &mut mask,
        ) == 0
        {
            return Err(anyhow!("X11 cursor unavailable"));
        }
        Ok((root_x, root_y))
    })
    .ok()
}

#[cfg(not(any(windows, target_os = "linux")))]
pub(crate) fn cursor_pos() -> Option<(i32, i32)> {
    None
}

enum MouseEvent {
    LeftDown,
    LeftUp,
    RightDown,
    RightUp,
    MiddleDown,
    MiddleUp,
}

#[cfg(windows)]
fn send_mouse_event(event: MouseEvent) -> Result<()> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_MOUSE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
        MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP,
        MOUSEINPUT,
    };
    let flags = match event {
        MouseEvent::LeftDown => MOUSEEVENTF_LEFTDOWN,
        MouseEvent::LeftUp => MOUSEEVENTF_LEFTUP,
        MouseEvent::RightDown => MOUSEEVENTF_RIGHTDOWN,
        MouseEvent::RightUp => MOUSEEVENTF_RIGHTUP,
        MouseEvent::MiddleDown => MOUSEEVENTF_MIDDLEDOWN,
        MouseEvent::MiddleUp => MOUSEEVENTF_MIDDLEUP,
    };
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: windows_sys::Win32::UI::Input::KeyboardAndMouse::INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let sent = unsafe { SendInput(1, &input, std::mem::size_of::<INPUT>() as i32) };
    if sent == 0 {
        return Err(anyhow!(crate::i18n::prompt_t(
            "tool.desktop_control.capture_failed"
        )));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn send_mouse_event(event: MouseEvent) -> Result<()> {
    let button = match event {
        MouseEvent::LeftDown | MouseEvent::LeftUp => 1,
        MouseEvent::MiddleDown | MouseEvent::MiddleUp => 2,
        MouseEvent::RightDown | MouseEvent::RightUp => 3,
    };
    let press = matches!(
        event,
        MouseEvent::LeftDown | MouseEvent::MiddleDown | MouseEvent::RightDown
    );
    with_xtest(|xlib, xtest, display, _| unsafe {
        if (xtest.XTestFakeButtonEvent)(display, button, i32::from(press), 0) == 0 {
            return Err(anyhow!(crate::i18n::prompt_t(
                "tool.desktop_control.capture_failed"
            )));
        }
        (xlib.XFlush)(display);
        Ok(())
    })
}

#[cfg(not(any(windows, target_os = "linux")))]
fn send_mouse_event(_event: MouseEvent) -> Result<()> {
    Err(anyhow!(crate::i18n::prompt_t(
        "tool.desktop_control.unsupported_platform"
    )))
}

#[cfg(windows)]
fn send_mouse_wheel(steps: i32) -> Result<()> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_MOUSE, MOUSEEVENTF_WHEEL, MOUSEINPUT,
    };
    let delta = steps * 120;
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: windows_sys::Win32::UI::Input::KeyboardAndMouse::INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: delta as u32,
                dwFlags: MOUSEEVENTF_WHEEL,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let sent = unsafe { SendInput(1, &input, std::mem::size_of::<INPUT>() as i32) };
    if sent == 0 {
        return Err(anyhow!(crate::i18n::prompt_t(
            "tool.desktop_control.capture_failed"
        )));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn send_mouse_wheel(steps: i32) -> Result<()> {
    if steps == 0 {
        return Ok(());
    }
    let button = if steps > 0 { 4 } else { 5 };
    with_xtest(|xlib, xtest, display, _| unsafe {
        for _ in 0..steps.unsigned_abs() {
            if (xtest.XTestFakeButtonEvent)(display, button, 1, 0) == 0
                || (xtest.XTestFakeButtonEvent)(display, button, 0, 0) == 0
            {
                return Err(anyhow!(crate::i18n::prompt_t(
                    "tool.desktop_control.capture_failed"
                )));
            }
        }
        (xlib.XFlush)(display);
        Ok(())
    })
}

#[cfg(not(any(windows, target_os = "linux")))]
fn send_mouse_wheel(_steps: i32) -> Result<()> {
    Err(anyhow!(crate::i18n::prompt_t(
        "tool.desktop_control.unsupported_platform"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageBuffer, Rgba};
    use uuid::Uuid;

    fn write_test_png(path: &Path, rgba: [u8; 4]) {
        let image = ImageBuffer::<Rgba<u8>, _>::from_pixel(2, 2, Rgba(rgba));
        image.save(path).expect("save test png");
    }

    fn signature_of(value: u8) -> FrameSignature {
        FrameSignature {
            cols: 2,
            rows: 1,
            cells: vec![Some([value, value, value]), Some([value, value, value])],
            luma_cols: 2,
            luma_rows: 1,
            luma: vec![Some(value), Some(value)],
        }
    }

    #[test]
    fn own_window_mask_is_clipped_by_windows_above() {
        let own = PixelRect {
            x: 0,
            y: 0,
            width: 100,
            height: 100,
        };
        let above = PixelRect {
            x: 20,
            y: 20,
            width: 30,
            height: 30,
        };
        let pieces = subtract_pixel_rects(vec![own], &[above]);
        let area: i64 = pieces
            .iter()
            .map(|rect| i64::from(rect.width) * i64::from(rect.height))
            .sum();
        assert_eq!(area, 100 * 100 - 30 * 30);
        for piece in pieces {
            let intersects = piece.x < above.x + above.width
                && piece.x + piece.width > above.x
                && piece.y < above.y + above.height
                && piece.y + piece.height > above.y;
            assert!(
                !intersects,
                "mask piece overlaps the window above: {piece:?}"
            );
        }
    }

    #[test]
    fn desktop_stability_waits_through_delayed_visual_change() {
        let mut tracker = FrameStabilityTracker::default();
        assert!(!tracker.observe(&signature_of(0), 320));
        assert!(!tracker.observe(&signature_of(0), 440));
        assert!(!tracker.observe(&signature_of(200), 560));
        assert!(!tracker.observe(&signature_of(200), 680));
        assert!(!tracker.observe(&signature_of(200), 800));
        assert!(tracker.observe(&signature_of(200), 920));
    }

    #[test]
    fn desktop_stability_reports_continuous_animation_as_unsettled() {
        let mut tracker = FrameStabilityTracker::default();
        for probe in 0..=MAX_OBSERVATION_PROBES {
            assert!(!tracker.observe(
                &signature_of(if probe % 2 == 0 { 0 } else { 200 }),
                MIN_OBSERVATION_SETTLE_MS + probe as u64 * OBSERVATION_PROBE_INTERVAL_MS,
            ));
        }
    }

    #[test]
    fn desktop_stability_requires_a_full_quiet_window() {
        let mut tracker = FrameStabilityTracker::default();
        assert!(!tracker.observe(&signature_of(200), 0));
        assert!(!tracker.observe(&signature_of(200), OBSERVATION_QUIET_WINDOW_MS - 1));
        assert!(tracker.observe(&signature_of(200), OBSERVATION_QUIET_WINDOW_MS));
    }

    /// 光标闪烁、秒级时钟、旋转指示器都会让整帧哈希失效，
    /// 于是每次动作都被判定成「画面仍在变化」。少量格子变化必须容忍。
    #[test]
    fn desktop_stability_tolerates_a_blinking_caret() {
        let width = 320usize;
        let height = 180usize;
        let mut frame = vec![0u8; width * height * 4];
        let mut tracker = FrameStabilityTracker::default();
        let base = frame_signature(&frame, width, height, &[]);
        assert!(!tracker.observe(&base, 0));

        // 每帧翻转一个格子（约 1/180 区域内的一小块），模拟闪烁光标。
        for (probe, elapsed) in [(1u64, 120u64), (2, 240), (3, 360)] {
            let offset = (20 * width + 20) * 4;
            let on = probe % 2 == 1;
            frame[offset..offset + 4].copy_from_slice(if on {
                &[255, 255, 255, 255]
            } else {
                &[0, 0, 0, 255]
            });
            let signature = frame_signature(&frame, width, height, &[]);
            let settled = tracker.observe(&signature, elapsed);
            assert_eq!(settled, elapsed >= OBSERVATION_QUIET_WINDOW_MS);
        }
    }

    #[test]
    fn desktop_observation_probe_uses_only_remaining_wall_clock_budget() {
        assert_eq!(observation_probe_timeout_ms(320, 5_000), Some(1_560));
        assert_eq!(observation_probe_timeout_ms(1_800, 5_000), Some(80));
        assert_eq!(observation_probe_timeout_ms(1_880, 5_000), None);
        assert_eq!(observation_probe_timeout_ms(5_000, 5_000), None);
        assert_eq!(observation_probe_timeout_ms(320, 200), Some(200));
    }

    #[tokio::test]
    async fn build_followup_user_message_includes_confirmed_current_frame_only() {
        let temp_dir = std::env::temp_dir().join(format!(
            "wunder-desktop-followup-{}",
            Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&temp_dir).expect("create temp dir");
        let current_path = temp_dir.join("current.png");
        write_test_png(&current_path, [0, 255, 0, 255]);

        let payload = json!({
            "screenshot_path": current_path.to_string_lossy().to_string(),
            "followup_prompt": "check desktop"
        });
        let message = build_followup_user_message(&payload)
            .await
            .expect("build followup")
            .expect("message");
        let content = message
            .get("content")
            .and_then(Value::as_array)
            .expect("content array");
        assert_eq!(content.len(), 3);
        assert_eq!(
            content[0]
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default(),
            "check desktop"
        );
        assert!(content[1]
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .contains(&format!("[image_path:{}]", current_path.display())));
        assert!(content[2]
            .get("image_url")
            .and_then(Value::as_object)
            .and_then(|obj| obj.get("url"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .starts_with("data:image/png;base64,"));
        let projection = crate::services::image_context::sent_inline_image_projection(
            std::slice::from_ref(&message),
        );
        assert_eq!(projection.len(), 1);
        assert_eq!(projection[0].path, current_path.to_string_lossy().as_ref());

        let _ = std::fs::remove_file(current_path);
        let _ = std::fs::remove_dir_all(temp_dir);
    }

    #[tokio::test]
    async fn build_followup_uses_in_memory_frame_token_without_disk() {
        let token = store_frame_data_url("data:image/jpeg;base64,AAAA".to_string());
        let payload = json!({
            "screenshot_path": "/nonexistent/frame.jpg",
            "frame_token": token,
            "followup_prompt": "check desktop"
        });
        let message = build_followup_user_message(&payload)
            .await
            .expect("build followup")
            .expect("message");
        let content = message["content"].as_array().expect("content array");
        assert_eq!(
            content[2]["image_url"]["url"],
            "data:image/jpeg;base64,AAAA"
        );
    }

    #[test]
    fn opaque_frame_encodes_as_jpeg_in_memory() {
        let rgba = vec![128u8; 32 * 32 * 4];
        let (encoded, mime) =
            crate::services::chat_media::encode_model_ready_rgba(rgba, 32, 32).expect("encode");
        assert_eq!(mime, "image/jpeg");
        assert_eq!(&encoded[..2], &[0xFF, 0xD8]);
    }

    #[test]
    fn parse_desktop_control_args_rejects_cross_action_fields() {
        let payload = parse_desktop_control_args(&json!({
            "bbox": [10, 20, 30, 40],
            "action": "left_click",
            "text": "unexpected"
        }));
        assert!(payload.is_err());
    }

    #[test]
    fn cross_action_field_error_names_owner_and_allowed_fields() {
        let error = match parse_desktop_control_args(&json!({
            "action": "wait",
            "ttl_ms": 5000
        })) {
            Ok(_) => panic!("ttl_ms must be rejected for wait"),
            Err(error) => error.to_string(),
        };
        assert!(
            error.contains("'ttl_ms' only applies to action 'annotate'"),
            "{error}"
        );
        assert!(
            error.contains("action 'wait' accepts: bbox, action, delay_ms"),
            "{error}"
        );
    }

    #[test]
    fn unknown_field_error_suggests_closest_field_name() {
        let error = match parse_desktop_control_args(&json!({
            "action": "wait",
            "dalay_ms": 500
        })) {
            Ok(_) => panic!("typo field must be rejected"),
            Err(error) => error.to_string(),
        };
        assert!(error.contains("did you mean 'delay_ms'?"), "{error}");
    }

    #[test]
    fn schema_action_enum_matches_allowed_field_table() {
        let spec = desktop_control_tool_spec("en-US");
        let actions = spec.input_schema["properties"]["action"]["enum"]
            .as_array()
            .expect("action enum");
        let names: Vec<&str> = actions.iter().filter_map(Value::as_str).collect();
        assert_eq!(names, DESKTOP_ACTION_NAMES);
        for name in DESKTOP_ACTION_NAMES {
            let action = DesktopAction::from_raw(name).expect("known action");
            assert!(!actions_accepting_field("action").is_empty());
            assert!(action_allowed_fields(action).contains(&"action"), "{name}");
        }
    }

    #[test]
    fn parse_desktop_control_args_accepts_action_specific_fields() {
        let payload = parse_desktop_control_args(&json!({
            "bbox": [10, 20, 30, 40],
            "action": "type_text",
            "text": "hello"
        }))
        .expect("parse desktop controller args");
        assert_eq!(payload.action_raw, "type_text");
        assert_eq!(payload.text.as_deref(), Some("hello"));
    }

    #[test]
    fn parse_desktop_control_args_accepts_annotate_shapes() {
        let payload = parse_desktop_control_args(&json!({
            "action": "annotate",
            "ttl_ms": 5000,
            "shapes": [
                {"shape": "ellipse", "bbox": [10, 20, 200, 120], "label": "登录按钮"},
                {"shape": "rect", "bbox": [300, 40]},
                {"shape": "arrow", "bbox": [210, 70], "to_bbox": [290, 60], "label": "点这里"}
            ]
        }))
        .expect("parse annotate args");
        assert_eq!(payload.action, DesktopAction::Annotate);
        assert_eq!(payload.ttl_ms, 5000);
        assert_eq!(payload.shapes.len(), 3);
        assert_eq!(payload.shapes[0].kind, AnnotateShapeKind::Ellipse);
        assert_eq!(payload.shapes[0].label.as_deref(), Some("登录按钮"));
        assert_eq!(payload.shapes[1].bbox.center(), (300, 40));
        assert_eq!(payload.shapes[2].kind, AnnotateShapeKind::Arrow);
        assert_eq!(
            payload.shapes[2].to_bbox.expect("to_bbox").center(),
            (290, 60)
        );
    }

    #[test]
    fn parse_desktop_control_args_validates_annotate_fields() {
        let arrow_without_target = parse_desktop_control_args(&json!({
            "action": "annotate",
            "shapes": [{"shape": "arrow", "bbox": [10, 10, 20, 20]}]
        }));
        assert!(arrow_without_target.is_err());
        let empty = parse_desktop_control_args(&json!({
            "action": "annotate",
            "shapes": []
        }));
        assert!(empty.is_err());
        let clamped_low = parse_desktop_control_args(&json!({
            "action": "annotate",
            "ttl_ms": 50,
            "shapes": [{"shape": "rect", "bbox": [10, 10, 20, 20]}]
        }))
        .expect("clamped ttl");
        assert_eq!(clamped_low.ttl_ms, MIN_ANNOTATE_TTL_MS);
        let clamped_high = parse_desktop_control_args(&json!({
            "action": "annotate",
            "ttl_ms": 999_999,
            "shapes": [{"shape": "rect", "bbox": [10, 10, 20, 20]}]
        }))
        .expect("clamped ttl");
        assert_eq!(clamped_high.ttl_ms, MAX_ANNOTATE_TTL_MS);
        let rect_with_target = parse_desktop_control_args(&json!({
            "action": "annotate",
            "shapes": [{"shape": "rect", "bbox": [10, 10, 20, 20], "to_bbox": [30, 30, 40, 40]}]
        }));
        assert!(rect_with_target.is_err());
        let default_ttl = parse_desktop_control_args(&json!({
            "action": "annotate",
            "shapes": [{"shape": "circle", "bbox": [10, 10, 20, 20]}]
        }))
        .expect("default ttl");
        assert_eq!(default_ttl.ttl_ms, DEFAULT_ANNOTATE_TTL_MS);
        assert_eq!(default_ttl.shapes[0].kind, AnnotateShapeKind::Ellipse);
    }

    #[test]
    fn annotate_event_payload_keeps_normalized_shapes() {
        let shapes = vec![
            AnnotateShape {
                kind: AnnotateShapeKind::Ellipse,
                bbox: BBox {
                    x1: 120,
                    y1: 80,
                    x2: 40,
                    y2: 20,
                },
                to_bbox: None,
                label: Some("确定".to_string()),
            },
            AnnotateShape {
                kind: AnnotateShapeKind::Arrow,
                bbox: BBox {
                    x1: 10,
                    y1: 10,
                    x2: 20,
                    y2: 20,
                },
                to_bbox: Some(BBox {
                    x1: 100,
                    y1: 50,
                    x2: 140,
                    y2: 90,
                }),
                label: None,
            },
        ];
        let payload = annotate_event_payload(&shapes, 8000, (1280, 720), (1920, 1080));
        assert_eq!(payload["kind"], "annotate");
        assert_eq!(payload["ttl_ms"], 8000);
        assert_eq!(payload["norm"], json!([1280, 720]));
        assert_eq!(payload["shapes"][0]["shape"], "ellipse");
        assert_eq!(payload["shapes"][0]["bbox"], json!([40, 20, 120, 80]));
        assert_eq!(payload["shapes"][0]["label"], "确定");
        assert_eq!(payload["shapes"][1]["shape"], "arrow");
        assert_eq!(payload["shapes"][1]["to_bbox"], json!([100, 50, 140, 90]));
        assert!(payload["shapes"][1].get("label").is_none());
    }

    #[test]
    fn annotation_probes_detect_painted_strokes() {
        let shapes = vec![
            AnnotateShape {
                kind: AnnotateShapeKind::Ellipse,
                bbox: BBox {
                    x1: 40,
                    y1: 20,
                    x2: 120,
                    y2: 80,
                },
                to_bbox: None,
                label: None,
            },
            AnnotateShape {
                kind: AnnotateShapeKind::Arrow,
                bbox: BBox {
                    x1: 10,
                    y1: 10,
                    x2: 20,
                    y2: 20,
                },
                to_bbox: Some(BBox {
                    x1: 100,
                    y1: 50,
                    x2: 140,
                    y2: 90,
                }),
                label: None,
            },
        ];
        let probes = annotation_probes(&shapes, (1280, 720));
        assert_eq!(probes.len(), 2);
        assert_eq!(probes[0].color, HUD_MARK_CYAN);
        assert_eq!(probes[0].rect, [34, 14, 126, 86]);
        assert_eq!(probes[1].color, HUD_MARK_AMBER);

        let mut image =
            ImageBuffer::<Rgba<u8>, Vec<u8>>::from_pixel(1280, 720, Rgba([0, 0, 0, 255]));
        for x in 40..120 {
            image.put_pixel(x, 20, Rgba([0x38, 0xBD, 0xF8, 255]));
        }
        assert!(
            annotation_pixels_present(image.as_raw(), 1280, 720, &probes[..1]),
            "cyan stroke must be detected inside the ellipse box"
        );
        assert!(
            !annotation_pixels_present(image.as_raw(), 1280, 720, &probes),
            "missing amber arrow must keep the set unconfirmed"
        );
        for x in 100..140 {
            image.put_pixel(x, 70, Rgba([0xFF, 0xD1, 0x66, 255]));
        }
        assert!(annotation_pixels_present(
            image.as_raw(),
            1280,
            720,
            &probes
        ));
    }

    #[test]
    fn parse_desktop_control_args_accepts_clear_annotations() {
        let payload = parse_desktop_control_args(&json!({ "action": "clear_annotations" }))
            .expect("parse clear_annotations");
        assert_eq!(payload.action, DesktopAction::ClearAnnotations);
        assert!(payload.bbox.is_none());
        assert!(parse_desktop_control_args(&json!({
            "action": "clear_annotations",
            "bbox": [10, 10]
        }))
        .is_err());
    }

    #[test]
    fn zoom_requires_a_region_and_accepts_only_bbox() {
        let payload = parse_desktop_control_args(&json!({
            "action": "zoom",
            "bbox": [1580, 0, 1620, 28]
        }))
        .expect("parse zoom");
        assert_eq!(payload.action, DesktopAction::Zoom);
        assert_eq!(payload.bbox.expect("bbox").center(), (1600, 14));
        assert!(parse_desktop_control_args(&json!({"action": "zoom"})).is_err());
        assert!(parse_desktop_control_args(&json!({
            "action": "zoom",
            "bbox": [1580, 0, 1620, 28],
            "delay_ms": 100
        }))
        .is_err());
    }

    #[test]
    fn parse_desktop_control_args_recovers_stringified_bbox_array() {
        let payload = parse_desktop_control_args(&json!({
            "bbox": "[50, 75]",
            "action": "left_click"
        }))
        .expect("recover serialized bbox array");
        assert_eq!(payload.bbox.expect("bbox").center(), (50, 75));
    }

    #[test]
    fn parse_desktop_control_args_recovers_stringified_drag_destination() {
        let payload = parse_desktop_control_args(&json!({
            "bbox": "[10, 20]",
            "to_bbox": "[80, 90]",
            "duration_ms": 100,
            "action": "drag_drop"
        }))
        .expect("recover serialized drag coordinates");
        assert_eq!(payload.bbox.expect("bbox").center(), (10, 20));
        assert_eq!(payload.to_bbox.expect("destination").center(), (80, 90));
    }

    #[test]
    fn parse_desktop_control_args_rejects_non_array_bbox_text() {
        let payload = parse_desktop_control_args(&json!({
            "bbox": "50, 75",
            "action": "left_click"
        }));
        assert!(payload.is_err());
    }

    #[test]
    fn frame_signature_ignores_agent_window_repaint() {
        let width = 64usize;
        let height = 64usize;
        let masks = [(0usize, 0usize, 32usize, 32usize)];
        let mut frame_a = vec![0u8; width * height * 4];
        let mut frame_b = frame_a.clone();
        for y in 0..32 {
            for x in 0..32 {
                let offset = (y * width + x) * 4;
                frame_a[offset..offset + 4].copy_from_slice(&[255, 0, 0, 255]);
                frame_b[offset..offset + 4].copy_from_slice(&[0, 255, 0, 255]);
            }
        }
        let a = frame_signature(&frame_a, width, height, &masks);
        let b = frame_signature(&frame_b, width, height, &masks);
        assert_eq!(a.changed_ratio(&b), 0.0);

        // 遮罩之外的真实重绘必须被检出（整格变化，而不是抗锯齿级别的单像素）。
        for y in 32..48 {
            for x in 32..48 {
                let offset = (y * width + x) * 4;
                frame_b[offset..offset + 4].copy_from_slice(&[255, 255, 255, 255]);
            }
        }
        let b = frame_signature(&frame_b, width, height, &masks);
        assert!(a.changed_ratio(&b) > FRAME_STABLE_CHANGED_RATIO);
    }

    #[test]
    fn frame_signature_never_calls_a_fully_masked_view_settled() {
        let width = 32usize;
        let height = 32usize;
        let masks = [(0usize, 0usize, 32usize, 32usize)];
        let a = frame_signature(&vec![0u8; width * height * 4], width, height, &masks);
        let b = frame_signature(&vec![255u8; width * height * 4], width, height, &masks);
        assert_eq!(a.changed_ratio(&b), 1.0);
    }

    #[test]
    fn pixel_rect_maps_screen_rect_to_normalized_mask() {
        let rect = PixelRect {
            x: 100,
            y: 50,
            width: 400,
            height: 200,
        };
        assert_eq!(rect.normalized(1000, 500, 100, 50), Some((8, 3, 52, 27)));
    }

    /// 越界坐标必须被拒绝，而不是被钳成屏幕边缘的一次误点击；
    /// 该约束与归一化空间的具体尺寸无关。
    #[test]
    fn bbox_out_of_bounds_rejects_coordinates_past_the_current_extent() {
        assert!(!BBox {
            x1: 0,
            y1: 0,
            x2: 1000,
            y2: 563
        }
        .out_of_bounds(1000, 563));
        assert!(BBox {
            x1: 0,
            y1: 0,
            x2: 1000,
            y2: 564
        }
        .out_of_bounds(1000, 563));
        assert!(BBox {
            x1: 1001,
            y1: 0,
            x2: 1001,
            y2: 0
        }
        .out_of_bounds(1000, 563));
        // 非默认尺寸的归一化空间同样适用。
        assert!(BBox {
            x1: 500,
            y1: 700,
            x2: 500,
            y2: 700
        }
        .out_of_bounds(800, 600));
    }

    /// 归一化空间必须保留屏幕长宽比：16:9 桌面不能被压成正方形，
    /// 否则模型要在变形的画面上判断位置，还多付 78% 的像素。
    #[test]
    fn normalized_space_keeps_the_screen_aspect() {
        assert_eq!(fit_normalized_size(1920, 1080, 1000, 1000), (1000, 563));
        assert_eq!(fit_normalized_size(2560, 1440, 1000, 1000), (1000, 563));
        assert_eq!(fit_normalized_size(3840, 1080, 1000, 1000), (1000, 281));
        // 竖屏反过来锁定高度。
        assert_eq!(fit_normalized_size(1080, 1920, 1000, 1000), (563, 1000));
        // 与归一化框同比例时尺寸不变。
        assert_eq!(fit_normalized_size(1280, 1280, 1000, 1000), (1000, 1000));
        // 退化输入不能产生 0 或负数。
        assert_eq!(fit_normalized_size(0, 0, 1000, 1000), (1000, 1000));
        assert_eq!(fit_normalized_size(-8, 600, 1000, 1000), (1000, 1000));
    }

    #[test]
    fn only_unchanged_wait_skips_the_attached_screenshot() {
        // 等待且画面未变：不附图，沿用原 observation_id 引用旧截图。
        assert_eq!(observation_attachment(true, false, 3), (false, 3));
        // 等待但画面变了：附图并使用新的 observation_id。
        assert_eq!(observation_attachment(true, true, 4), (true, 4));
        // 输入动作即使门控说未变也必须附图（微小差异也可能是控件状态变化），
        // 编号随实际附图递增。
        assert_eq!(observation_attachment(false, false, 4), (true, 5));
        assert_eq!(observation_attachment(false, true, 5), (true, 5));
    }

    /// 变化帧门控的脏矩形（0..10000 归一化）交给模型前必须换算成截图
    /// 像素坐标，和 bbox 用同一套坐标系。
    #[test]
    fn dirty_rect_scales_to_screenshot_pixels() {
        assert_eq!(
            scale_dirty_rect([0, 0, 10_000, 10_000], 1920, 1080),
            [0, 0, 1920, 1080]
        );
        assert_eq!(
            scale_dirty_rect([1000, 2000, 3000, 4000], 1920, 1080),
            [192, 216, 576, 432]
        );
        // 越界值钳回 0..10000，不会产出负坐标或超出截图。
        assert_eq!(
            scale_dirty_rect([-50, 9000, 20_000, 12_000], 1000, 500),
            [0, 450, 1000, 500]
        );
    }

    /// 1080p 桌面使用截图原生像素即坐标（1:1），大屏才等比缩小，小屏不放大；
    /// 坐标映射必须在首尾像素上精确对齐，避免 24px 小图标累积偏移。
    #[test]
    fn native_desktop_pixels_stay_one_to_one_with_coordinates() {
        assert_eq!(fit_normalized_size(1920, 1080, 1920, 1080), (1920, 1080));
        assert_eq!(fit_normalized_size(3840, 2160, 1920, 1080), (1920, 1080));
        assert_eq!(fit_normalized_size(1366, 768, 1920, 1080), (1366, 768));
        assert_eq!(fit_normalized_size(800, 600, 1920, 1080), (800, 600));

        // 1920x1080 屏幕原生截图：像素坐标原样落到屏幕。
        for value in [0, 1, 500, 1919] {
            assert_eq!(map_coord(value, 1919, 1919), value);
        }
        // 4K 缩到 1920x1080 后，首尾像素仍精确映射到 3840x2160 屏幕两端。
        assert_eq!(map_coord(0, 1919, 3839), 0);
        assert_eq!(map_coord(1919, 1919, 3839), 3839);
        // 超界输入钳到屏幕边缘，不会产生越界点击。
        assert_eq!(map_coord(9999, 1919, 1919), 1919);
        assert_eq!(map_coord(-5, 1919, 1919), 0);
    }

    /// 持久化到用户目录的截图同样要有界，否则一次会话里每个动作都会
    /// 留一张约 150 KB 的副本，越用越多。
    #[test]
    fn prune_dir_frames_bounds_the_persisted_copies() {
        let dir = std::env::temp_dir().join(format!("wunder-dc-prune-{}", Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).expect("create dir");
        for index in 0..5 {
            std::fs::write(dir.join(format!("desktop_shot_{index}.png")), b"x").expect("write");
        }
        prune_dir_frames(&dir, 3);
        let remaining = std::fs::read_dir(&dir)
            .expect("read dir")
            .filter_map(|entry| entry.ok())
            .count();
        assert_eq!(remaining, 3);
        // 目录里不足上限时不删任何文件。
        prune_dir_frames(&dir, 8);
        let remaining = std::fs::read_dir(&dir)
            .expect("read dir")
            .filter_map(|entry| entry.ok())
            .count();
        assert_eq!(remaining, 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 生产默认值（config 的 norm_width/norm_height 缺省）用于真机校验。
    const DEFAULT_NORM_WIDTH_FOR_TEST: i32 = 1920;

    /// 真机校验：截图的实际像素尺寸必须等于按屏幕长宽比推导出的归一化尺寸，
    /// 而不是被拉伸成正方形。
    /// 运行：cargo test -p wunder-runtime --lib --features desktop-control -- --ignored
    #[test]
    #[ignore = "requires a live desktop session"]
    fn live_capture_matches_fitted_normalized_size() {
        let (screen_w, screen_h) = screen_size().expect("screen size");
        let (norm_w, norm_h) = fit_normalized_size(
            screen_w,
            screen_h,
            DEFAULT_NORM_WIDTH_FOR_TEST,
            DEFAULT_NORM_WIDTH_FOR_TEST,
        );
        let shot = capture_screenshot_blocking(norm_w, norm_h, Some((screen_w, screen_h)))
            .expect("capture screenshot");
        println!(
            "screen {screen_w}x{screen_h} -> normalized {norm_w}x{norm_h}, rgba {} bytes",
            shot.rgba.len()
        );
        assert_eq!(shot.width, norm_w);
        assert_eq!(shot.height, norm_h);
        assert_eq!(shot.rgba.len(), (norm_w * norm_h * 4) as usize);
    }

    /// wait 与 press_key 不移动指针；滚动缺坐标时使用当前位置，其他指针动作
    /// 缺坐标必须报错，不能默认点到屏幕左上角。
    #[test]
    fn coordinate_is_optional_for_pointer_free_actions_and_current_position_scroll() {
        let wait = parse_desktop_control_args(&json!({"action": "wait", "delay_ms": 200}))
            .expect("wait without bbox");
        assert!(wait.bbox.is_none());
        assert_eq!(wait.delay_ms, 200);
        assert!(
            parse_desktop_control_args(&json!({"action": "press_key", "key": "enter"})).is_ok()
        );
        assert!(parse_desktop_control_args(&json!({"action": "left_click"})).is_err());
        // type_text targets the current focus when no bbox is given, so it no
        // longer forces a synthetic click on the text field.
        assert!(parse_desktop_control_args(&json!({"action": "type_text", "text": "hi"})).is_ok());
        assert!(parse_desktop_control_args(
            &json!({"action": "type_text", "bbox": [10, 20, 30, 40], "text": "hi"})
        )
        .is_ok());
        let scroll =
            parse_desktop_control_args(&json!({"action": "scroll_down", "scroll_steps": 3}))
                .expect("scroll at the current pointer");
        assert!(scroll.bbox.is_none());
        assert_eq!(scroll.scroll_steps, 3);
    }

    #[test]
    fn desktop_schema_is_a_flat_action_object() {
        let spec = desktop_control_tool_spec("en-US");
        let schema = &spec.input_schema;
        // A top-level oneOf with no root properties makes schema-constrained
        // tool decoders emit `{}`; the model surface must stay flat.
        assert!(schema.get("oneOf").is_none());
        assert_eq!(schema["type"], json!("object"));
        assert_eq!(schema["additionalProperties"], json!(false));
        assert_eq!(schema["required"], json!(["action"]));

        let properties = schema["properties"].as_object().expect("properties");
        let actions = properties["action"]["enum"]
            .as_array()
            .expect("action enum");
        assert_eq!(actions.len(), 20);
        for action in [
            "left_click",
            "scroll_down",
            "press_key",
            "type_text",
            "wait",
            "move_mouse",
            "drag_drop",
            "annotate",
            "clear_annotations",
            "zoom",
        ] {
            assert!(actions.iter().any(|value| value == action), "{action}");
        }
        assert!(properties["action"]["description"]
            .as_str()
            .is_some_and(
                |text| !text.trim().is_empty() && text != "tool.spec.desktop_control.args.action"
            ));
        // Every action field is declared once on the root object via $refs.
        for (field, def) in [
            ("bbox", "bbox"),
            ("key", "key"),
            ("text", "text"),
            ("delay_ms", "delay_ms"),
            ("duration_ms", "duration_ms"),
            ("scroll_steps", "scroll_steps"),
            ("to_bbox", "bbox"),
            ("shapes", "shapes"),
            ("ttl_ms", "ttl_ms"),
        ] {
            assert_eq!(
                properties[field]["$ref"],
                json!(format!("#/$defs/{def}")),
                "{field}"
            );
            assert!(schema["$defs"][def].is_object(), "{def}");
        }
        assert_eq!(schema["$defs"]["bbox"]["type"], json!("array"));
        assert!(schema["$defs"]["text"]["description"]
            .as_str()
            .is_some_and(|text| text.contains("type_text")));
    }

    #[test]
    fn text_input_segments_preserve_multiline_text() {
        assert_eq!(
            text_input_segments("a\r\nb\nc\td"),
            vec![
                TextSegment::Char('a'),
                TextSegment::Enter,
                TextSegment::Char('b'),
                TextSegment::Enter,
                TextSegment::Char('c'),
                TextSegment::Tab,
                TextSegment::Char('d'),
            ]
        );
        assert_eq!(
            text_input_segments("第一行\n第二行"),
            vec![
                TextSegment::Char('第'),
                TextSegment::Char('一'),
                TextSegment::Char('行'),
                TextSegment::Enter,
                TextSegment::Char('第'),
                TextSegment::Char('二'),
                TextSegment::Char('行'),
            ]
        );
    }
}
