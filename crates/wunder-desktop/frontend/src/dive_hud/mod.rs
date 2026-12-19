//! Dive 模式 HUD 覆盖层：目标引导框、点击波纹与临时标注。
//!
//! `show()`/`hide()` 跟随 Dive 模式（输入条可见或任务执行中）。目标与点击
//! 位置、模型要求的标注都来自运行时 `dive_hud` 事件（归一化坐标 + 归一化
//! 空间 + 屏幕尺寸）。非 Windows 平台使用全屏透明 Slint 窗口；Windows 使用
//! 原生分层窗口，避免软件渲染窗口在 Win32 上不保留 alpha 通道的问题。

use serde_json::Value;
use std::cell::Cell;

thread_local! {
    static HUD_PENDING: Cell<bool> = const { Cell::new(false) };
}

/// 供平台窗口属性钩子读取：标记下一个创建的是 Dive HUD 窗口。
pub(crate) fn take_hud_window() -> bool {
    HUD_PENDING.with(|pending| pending.replace(false))
}

pub fn show() {
    platform::show();
}

pub fn hide() {
    platform::hide();
}

/// 只清掉当前动作的引导框与波纹，保留模型标注直到 TTL 到期。
pub fn clear_cue() {
    platform::clear_cue();
}

/// 清掉全部覆盖内容（离开 Dive 或任务结束）。
pub fn clear() {
    platform::clear();
}

/// 分发 `dive_hud` 事件：`kind=annotate` 画临时标注，`kind=clear_annotations`
/// 收起标注，其余按动作提示处理。
pub fn apply_event(data: &Value) {
    match data.get("kind").and_then(Value::as_str).unwrap_or("cue") {
        "annotate" => platform::apply_annotate(data),
        "clear_annotations" => platform::clear_annotations(),
        _ => platform::apply_cue(data),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MarkKind {
    Rect,
    Ellipse,
    Arrow,
}

/// 一条已映射到物理屏幕像素的标注。
/// 矩形/椭圆：`(x1,y1)-(x2,y2)` 为排序后的外接框；箭头：`(x1,y1)` 为起点，
/// `(x2,y2)` 为箭头尖端。
#[derive(Clone, Debug)]
pub(crate) struct HudMark {
    pub(crate) kind: MarkKind,
    pub(crate) x1: i32,
    pub(crate) y1: i32,
    pub(crate) x2: i32,
    pub(crate) y2: i32,
    pub(crate) label: Option<String>,
}

const DEFAULT_TTL_MS: u64 = 20_000;
const MIN_TTL_MS: u64 = 1_000;
const MAX_TTL_MS: u64 = 60_000;

fn parse_pair(data: &Value, key: &str) -> Option<[i64; 2]> {
    let arr = data.get(key)?.as_array()?;
    if arr.len() != 2 {
        return None;
    }
    Some([arr[0].as_i64()?, arr[1].as_i64()?])
}

fn parse_bbox(value: &Value) -> Option<[i64; 4]> {
    let arr = value.as_array()?;
    match arr.len() {
        2 => {
            let x = arr[0].as_i64()?;
            let y = arr[1].as_i64()?;
            Some([x, y, x, y])
        }
        4 => Some([
            arr[0].as_i64()?,
            arr[1].as_i64()?,
            arr[2].as_i64()?,
            arr[3].as_i64()?,
        ]),
        _ => None,
    }
}

/// 解析 `kind=annotate` 事件，把归一化坐标映射到物理屏幕像素。
fn parse_annotate(data: &Value) -> Option<(Vec<HudMark>, u64)> {
    let norm = parse_pair(data, "norm")?;
    let screen = parse_pair(data, "screen")?;
    if norm[0] <= 0 || norm[1] <= 0 || screen[0] <= 0 || screen[1] <= 0 {
        return None;
    }
    let (nw, nh, sw, sh) = (norm[0], norm[1], screen[0], screen[1]);
    let map_x = |v: i64| ((v * sw) / nw) as i32;
    let map_y = |v: i64| ((v * sh) / nh) as i32;
    let mut marks = Vec::new();
    for shape in data.get("shapes")?.as_array()? {
        let kind = match shape
            .get("shape")
            .and_then(Value::as_str)?
            .to_ascii_lowercase()
            .as_str()
        {
            "rect" | "box" | "rectangle" => MarkKind::Rect,
            "ellipse" | "circle" | "oval" => MarkKind::Ellipse,
            "arrow" => MarkKind::Arrow,
            _ => continue,
        };
        let bbox = parse_bbox(shape.get("bbox")?)?;
        let label = shape
            .get("label")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned);
        if kind == MarkKind::Arrow {
            let Some(to) = shape.get("to_bbox").and_then(parse_bbox) else {
                continue;
            };
            let sx = map_x((bbox[0] + bbox[2]) / 2);
            let sy = map_y((bbox[1] + bbox[3]) / 2);
            let tx = map_x((to[0] + to[2]) / 2);
            let ty = map_y((to[1] + to[3]) / 2);
            if (tx - sx).abs() < 2 && (ty - sy).abs() < 2 {
                continue;
            }
            marks.push(HudMark {
                kind,
                x1: sx,
                y1: sy,
                x2: tx,
                y2: ty,
                label,
            });
        } else {
            let x1 = map_x(bbox[0].min(bbox[2]));
            let x2 = map_x(bbox[0].max(bbox[2]));
            let y1 = map_y(bbox[1].min(bbox[3]));
            let y2 = map_y(bbox[1].max(bbox[3]));
            marks.push(HudMark {
                kind,
                x1,
                y1,
                x2: x2.max(x1 + 1),
                y2: y2.max(y1 + 1),
                label,
            });
        }
    }
    if marks.is_empty() {
        return None;
    }
    let ttl_ms = data
        .get("ttl_ms")
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_TTL_MS)
        .clamp(MIN_TTL_MS, MAX_TTL_MS);
    Some((marks, ttl_ms))
}

#[cfg(not(windows))]
mod platform {
    use super::{HUD_PENDING, HudMark, MarkKind, parse_annotate};
    use crate::{DiveHud, HudAnnotation};
    use serde_json::Value;
    use slint::winit_030::WinitWindowAccessor;
    use slint::{
        ComponentHandle, ModelRc, PhysicalPosition, PhysicalSize, Timer, TimerMode, VecModel,
        WindowPosition,
    };
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    const RIPPLE_MS: f32 = 320.0;

    struct State {
        hud: DiveHud,
        ripple_started: Rc<RefCell<Option<Instant>>>,
        marks_deadline: Rc<RefCell<Option<Instant>>>,
        /// Dive 模式（输入条可见或任务执行中）持有覆盖层；普通聊天里的
        /// 临时标注只在 TTL 内显示，到期后若 Dive 不活跃则隐藏窗口。
        dive_active: Rc<Cell<bool>>,
        timer: Rc<Timer>,
        /// 首次显示时刻：窗口管理器会把无边框窗口挪进工作区（例如顶栏
        /// 下方 32px），位置异步生效；短时间内按真实窗口原点延迟落标注。
        mapped_at: Cell<Option<Instant>>,
        /// 标注唤醒覆盖层时原生窗口尚未创建，几何/穿透/置顶要等窗口出现后补做。
        geometry_pending: Rc<Cell<bool>>,
        /// 当前显示的标注与落标注时的窗口原点；窗口被 WM 挪动后据此重算。
        marks: Rc<RefCell<Vec<HudMark>>>,
        marks_origin: Rc<RefCell<Option<(f32, f32)>>>,
    }

    thread_local! {
        static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
    }

    fn empty_annotations() -> ModelRc<HudAnnotation> {
        ModelRc::new(VecModel::<HudAnnotation>::from(Vec::<HudAnnotation>::new()))
    }

    fn ensure() -> bool {
        if STATE.with(|slot| slot.borrow().is_some()) {
            return true;
        }
        HUD_PENDING.with(|pending| pending.set(true));
        let created = DiveHud::new();
        HUD_PENDING.with(|pending| pending.set(false));
        let Ok(hud) = created else {
            return false;
        };
        let _ = hud.window().with_winit_window(|native| {
            let _ = native.set_cursor_hittest(false);
            true
        });
        let ripple_started: Rc<RefCell<Option<Instant>>> = Rc::new(RefCell::new(None));
        let marks_deadline: Rc<RefCell<Option<Instant>>> = Rc::new(RefCell::new(None));
        let marks: Rc<RefCell<Vec<HudMark>>> = Rc::new(RefCell::new(Vec::new()));
        let marks_origin: Rc<RefCell<Option<(f32, f32)>>> = Rc::new(RefCell::new(None));
        let dive_active = Rc::new(Cell::new(false));
        let geometry_pending: Rc<Cell<bool>> = Rc::new(Cell::new(false));
        let timer = Rc::new(Timer::default());
        let ripple_for_timer = Rc::clone(&ripple_started);
        let deadline_for_timer = Rc::clone(&marks_deadline);
        let state_marks = Rc::clone(&marks);
        let state_origin = Rc::clone(&marks_origin);
        let marks_for_timer = Rc::clone(&marks);
        let origin_for_timer = Rc::clone(&marks_origin);
        let active_for_timer = Rc::clone(&dive_active);
        let pending_for_timer = Rc::clone(&geometry_pending);
        let weak = hud.as_weak();
        let mut origin_probe_tick: u32 = 0;
        timer.start(TimerMode::Repeated, Duration::from_millis(16), move || {
            let Some(hud) = weak.upgrade() else { return };
            // 首次 show() 时原生 winit 窗口还没创建，几何设置会落空；
            // 心跳里一旦窗口就绪先确认合成器，再补做几何，并按新原点重算标注。
            if pending_for_timer.get() {
                let window = hud.window();
                match x11_has_compositor(&window) {
                    Some(false) => {
                        pending_for_timer.set(false);
                        let _ = hud.hide();
                    }
                    Some(true) => {
                        if apply_overlay_geometry(&hud) {
                            pending_for_timer.set(false);
                            if deadline_for_timer.borrow().is_some()
                                && !marks_for_timer.borrow().is_empty()
                            {
                                let origin = hud_window_origin(&hud.window());
                                let scale = hud.window().scale_factor().max(0.01) as f32;
                                apply_annotations(&hud, &marks_for_timer.borrow(), origin, scale);
                                *origin_for_timer.borrow_mut() = Some(origin);
                            }
                        }
                    }
                    // 原生窗口仍未就绪（首次 show 后通常 1-2 帧内出现）。
                    None => {}
                }
            }
            // 标注显示期间窗口可能被 WM 重新定位（首次上屏最常见），原点变了
            // 就按新原点重算一遍，避免整批标注停在旧原点对应的位置。
            if deadline_for_timer.borrow().is_some() && !marks_for_timer.borrow().is_empty() {
                origin_probe_tick = origin_probe_tick.wrapping_add(1);
                if origin_probe_tick % 4 == 0 {
                    let origin = hud_window_origin(&hud.window());
                    let moved = origin_for_timer.borrow().map_or(true, |(x, y)| {
                        (x - origin.0).abs() > 0.5 || (y - origin.1).abs() > 0.5
                    });
                    if moved {
                        let scale = hud.window().scale_factor().max(0.01) as f32;
                        apply_annotations(&hud, &marks_for_timer.borrow(), origin, scale);
                        *origin_for_timer.borrow_mut() = Some(origin);
                    }
                }
            }
            let started = *ripple_for_timer.borrow();
            if let Some(started) = started {
                let elapsed = started.elapsed().as_secs_f32() * 1000.0;
                if elapsed >= RIPPLE_MS {
                    hud.set_ripple_visible(false);
                    *ripple_for_timer.borrow_mut() = None;
                } else {
                    let progress = elapsed / RIPPLE_MS;
                    hud.set_ripple_radius((6.0 + 28.0 * progress) as f32);
                    hud.set_ripple_opacity(((1.0 - progress) * 0.85) as f32);
                }
            } else {
                hud.set_ripple_visible(false);
            }
            let expired = deadline_for_timer
                .borrow()
                .is_some_and(|deadline| Instant::now() >= deadline);
            if expired {
                *deadline_for_timer.borrow_mut() = None;
                marks_for_timer.borrow_mut().clear();
                *origin_for_timer.borrow_mut() = None;
                let _ = hud.set_annotations(empty_annotations());
                if !active_for_timer.get()
                    && !hud.get_guide_visible()
                    && !hud.get_ripple_visible()
                {
                    let _ = hud.hide();
                }
            }
        });
        STATE.with(|slot| {
            *slot.borrow_mut() = Some(State {
                hud,
                ripple_started,
                marks_deadline,
                dive_active,
                timer,
                mapped_at: Cell::new(None),
                geometry_pending: Rc::clone(&geometry_pending),
                marks: Rc::clone(&state_marks),
                marks_origin: Rc::clone(&state_origin),
            });
        });
        true
    }

    /// X11 没有合成器（compositing manager）时，透明窗口的透明像素会被当成
    /// 不透明黑色，整屏铺满的 HUD 会把桌面和模型截图一起遮成一整块黑。此时
    /// 宁可不显示 HUD，也要保证智能体能看到并操作真实界面；有合成器时保持
    /// 原来的全屏透明覆盖层。
    #[cfg(target_os = "linux")]
    fn x11_has_compositor(window: &slint::Window) -> Option<bool> {
        use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use std::sync::atomic::{AtomicBool, Ordering};
        static NO_COMPOSITOR_LOGGED: AtomicBool = AtomicBool::new(false);

        let probe = window.with_winit_window(|native| {
            let handle = native.window_handle().ok()?;
            Some(match handle.as_raw() {
                RawWindowHandle::Xlib(handle) => Some(handle.window as u64),
                _ => None,
            })
        });
        // 原生窗口尚未创建时不能假定有合成器：无合成器的 X11 上会铺满
        // 不可穿透的透明窗口，挡住输入条点击与模型截图。
        let Some(maybe_xwindow) = probe else {
            return None;
        };
        // 不是 X11（例如 Wayland）时由合成器保证透明，不需要检查。
        let Some(_xwindow) = maybe_xwindow else {
            return Some(true);
        };
        let Ok(xlib) = x11_dl::xlib::Xlib::open() else {
            return Some(true);
        };
        let has = unsafe {
            let display = (xlib.XOpenDisplay)(std::ptr::null());
            if display.is_null() {
                true
            } else {
                let atom_name = b"_NET_WM_CM_S0\0";
                let atom = (xlib.XInternAtom)(display, atom_name.as_ptr().cast(), 0);
                let owner = if atom == 0 {
                    0
                } else {
                    (xlib.XGetSelectionOwner)(display, atom)
                };
                (xlib.XCloseDisplay)(display);
                owner != 0
            }
        };
        if !has && !NO_COMPOSITOR_LOGGED.swap(true, Ordering::Relaxed) {
            eprintln!(
                "[dive-hud] X11 无合成器，跳过全屏透明 HUD，避免遮挡屏幕与截图"
            );
        }
        Some(has)
    }

    #[cfg(not(target_os = "linux"))]
    fn x11_has_compositor(_window: &slint::Window) -> Option<bool> {
        Some(true)
    }

    /// HUD 覆盖层在 X11 root 坐标系中的真实左上角（物理像素）。窗口管理器
    /// 可能把窗口从请求位置挪开（例如让出顶栏），标注和引导框都要按窗口
    /// 局部坐标绘制，所以先量出真实原点再换算。
    #[cfg(target_os = "linux")]
    fn hud_window_origin(window: &slint::Window) -> (f32, f32) {
        use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let probe = window.with_winit_window(|native| {
            let handle = native.window_handle().ok()?;
            match handle.as_raw() {
                RawWindowHandle::Xlib(handle) => Some(handle.window as u64),
                _ => None,
            }
        });
        let Some(Some(id)) = probe else {
            return (0.0, 0.0);
        };
        let Ok(xlib) = x11_dl::xlib::Xlib::open() else {
            return (0.0, 0.0);
        };
        unsafe {
            let display = (xlib.XOpenDisplay)(std::ptr::null());
            if display.is_null() {
                return (0.0, 0.0);
            }
            let root = (xlib.XDefaultRootWindow)(display);
            let mut x = 0i32;
            let mut y = 0i32;
            let mut child = 0 as x11_dl::xlib::Window;
            let ok = (xlib.XTranslateCoordinates)(
                display,
                id as x11_dl::xlib::Window,
                root,
                0,
                0,
                &mut x,
                &mut y,
                &mut child,
            ) != 0;
            (xlib.XCloseDisplay)(display);
            if ok { (x as f32, y as f32) } else { (0.0, 0.0) }
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn hud_window_origin(_window: &slint::Window) -> (f32, f32) {
        (0.0, 0.0)
    }

    /// 把覆盖层铺到主显示器：设定位置/尺寸、鼠标穿透并置顶。
    /// 首次 show() 时原生 winit 窗口要到下一轮事件循环才创建，
    /// with_winit_window 在此之前跑不到闭包；返回 false 时由心跳补做。
    fn apply_overlay_geometry(hud: &DiveHud) -> bool {
        let window = hud.window();
        let applied = window
            .with_winit_window(|native| {
                if let Some(monitor) = native
                    .primary_monitor()
                    .or_else(|| native.current_monitor())
                {
                    let pos = monitor.position();
                    let size = monitor.size();
                    native.set_outer_position(pos);
                    let _ = native.request_inner_size(size);
                    window.set_position(WindowPosition::Physical(PhysicalPosition::new(
                        pos.x, pos.y,
                    )));
                    window.set_size(PhysicalSize::new(size.width, size.height));
                }
                let _ = native.set_cursor_hittest(false);
                native.set_visible(true);
                true
            })
            .unwrap_or(false);
        if applied {
            let _ = crate::native_window::set_always_on_top(&window, true);
        }
        applied
    }

    /// 把覆盖层窗口铺到主显示器上并置顶（不改变 Dive 活跃标记）。
    fn reveal(state: &State) {
        let window = state.hud.window();
        let _ = state.hud.show();
        match x11_has_compositor(&window) {
            Some(false) => {
                let _ = state.hud.hide();
                state.geometry_pending.set(false);
                return;
            }
            Some(true) => {
                let applied = apply_overlay_geometry(&state.hud);
                state.geometry_pending.set(!applied);
            }
            None => {
                // 窗口刚 show 出来，原生句柄尚未创建：先隐藏，等心跳确认合成器
                // 后再铺满，避免在无合成器的 X11 上短暂挡住输入条。
                let _ = state.hud.hide();
                state.geometry_pending.set(true);
            }
        }
        if state.mapped_at.get().is_none() {
            state.mapped_at.set(Some(Instant::now()));
        }
    }

    pub(super) fn show() {
        // 已经在 Dive 活跃态时重复 show 会重复做全屏几何/置顶/显示，直接跳过。
        let already = STATE.with(|slot| {
            slot.borrow()
                .as_ref()
                .is_some_and(|state| state.dive_active.get())
        });
        if already {
            return;
        }
        if !ensure() {
            return;
        }
        STATE.with(|slot| {
            let slot = slot.borrow();
            let Some(state) = slot.as_ref() else { return };
            state.dive_active.set(true);
            reveal(state);
        });
    }

    pub(super) fn hide() {
        // 未激活且没有残留引导/标注/波纹时不碰窗口和模型。
        let needed = STATE.with(|slot| {
            slot.borrow().as_ref().is_some_and(|state| {
                state.dive_active.get()
                    || state.hud.get_guide_visible()
                    || state.hud.get_ripple_visible()
                    || !state.marks.borrow().is_empty()
            })
        });
        if !needed {
            return;
        }
        clear();
        STATE.with(|slot| {
            let slot = slot.borrow();
            if let Some(state) = slot.as_ref() {
                state.dive_active.set(false);
                let _ = state.hud.hide();
            }
        });
    }

    pub(super) fn clear_cue() {
        STATE.with(|slot| {
            if let Some(state) = slot.borrow().as_ref() {
                let _ = state.timer;
                state.hud.set_guide_visible(false);
                state.hud.set_ripple_visible(false);
                *state.ripple_started.borrow_mut() = None;
            }
        });
    }

    pub(super) fn clear() {
        clear_cue();
        STATE.with(|slot| {
            if let Some(state) = slot.borrow().as_ref() {
                let _ = state.hud.set_annotations(empty_annotations());
                *state.marks_deadline.borrow_mut() = None;
                state.marks.borrow_mut().clear();
                *state.marks_origin.borrow_mut() = None;
            }
        });
    }

    pub(super) fn clear_annotations() {
        STATE.with(|slot| {
            let slot = slot.borrow();
            let Some(state) = slot.as_ref() else { return };
            let _ = state.hud.set_annotations(empty_annotations());
            *state.marks_deadline.borrow_mut() = None;
            state.marks.borrow_mut().clear();
            *state.marks_origin.borrow_mut() = None;
            if !state.dive_active.get()
                && !state.hud.get_guide_visible()
                && !state.hud.get_ripple_visible()
            {
                let _ = state.hud.hide();
            }
        });
    }

    /// 首次显示后的短暂稳定窗口：WM 重定位窗口是异步的，此期间延后落标注。
    fn settle_delay(state: &State) -> Option<Duration> {
        state.mapped_at.get().and_then(|started| {
            Duration::from_millis(60)
                .checked_sub(started.elapsed())
                .filter(|remaining| !remaining.is_zero())
        })
    }

    fn apply_guide_now(
        state: &State,
        bbox: [i32; 4],
        norm: [i32; 2],
        screen: [i32; 2],
        ripple: bool,
    ) {
        let window = state.hud.window();
        let (ox, oy) = hud_window_origin(&window);
        let scale = window.scale_factor().max(0.01);
        let sx = screen[0] as f32 / norm[0].max(1) as f32;
        let sy = screen[1] as f32 / norm[1].max(1) as f32;
        let x1 = (bbox[0] as f32 * sx - ox) / scale;
        let y1 = (bbox[1] as f32 * sy - oy) / scale;
        let x2 = (bbox[2] as f32 * sx - ox) / scale;
        let y2 = (bbox[3] as f32 * sy - oy) / scale;
        state.hud.set_guide_x(x1);
        state.hud.set_guide_y(y1);
        state.hud.set_guide_w((x2 - x1).max(1.0));
        state.hud.set_guide_h((y2 - y1).max(1.0));
        state.hud.set_guide_visible(true);
        if ripple {
            state.hud.set_ripple_x((x1 + x2) * 0.5);
            state.hud.set_ripple_y((y1 + y2) * 0.5);
            state.hud.set_ripple_radius(6.0);
            state.hud.set_ripple_opacity(0.85);
            state.hud.set_ripple_visible(true);
            *state.ripple_started.borrow_mut() = Some(Instant::now());
        }
    }

    fn apply_annotations(hud: &DiveHud, marks: &[HudMark], origin: (f32, f32), scale: f32) {
        let model: Vec<HudAnnotation> = marks
            .iter()
            .map(|mark| to_slint_annotation(mark, scale, origin))
            .collect();
        let _ = hud.set_annotations(ModelRc::new(VecModel::from(model)));
    }

    fn apply_marks_now(state: &State, marks: &[HudMark], ttl_ms: u64) {
        let window = state.hud.window();
        let origin = hud_window_origin(&window);
        let scale = window.scale_factor().max(0.01) as f32;
        apply_annotations(&state.hud, marks, origin, scale);
        *state.marks.borrow_mut() = marks.to_vec();
        *state.marks_origin.borrow_mut() = Some(origin);
        *state.marks_deadline.borrow_mut() = Some(Instant::now() + Duration::from_millis(ttl_ms));
    }

    pub(super) fn apply_cue(data: &Value) {
        if !ensure() {
            return;
        }
        let (bbox, norm, screen) = match parse_cue(data) {
            Some(values) => values,
            None => return,
        };
        let ripple = data.get("ripple").and_then(Value::as_bool).unwrap_or(false);
        STATE.with(|slot| {
            let slot = slot.borrow();
            let Some(state) = slot.as_ref() else { return };
            if let Some(wait) = settle_delay(state) {
                let weak = state.hud.as_weak();
                Timer::single_shot(wait, move || {
                    if weak.upgrade().is_none() {
                        return;
                    }
                    STATE.with(|slot| {
                        let slot = slot.borrow();
                        if let Some(state) = slot.as_ref() {
                            apply_guide_now(state, bbox, norm, screen, ripple);
                        }
                    });
                });
            } else {
                apply_guide_now(state, bbox, norm, screen, ripple);
            }
        });
    }

    pub(super) fn apply_annotate(data: &Value) {
        if !ensure() {
            return;
        }
        let Some((marks, ttl_ms)) = parse_annotate(data) else {
            return;
        };
        STATE.with(|slot| {
            let slot = slot.borrow();
            let Some(state) = slot.as_ref() else { return };
            // 普通聊天里没有 Dive 的 show/hide 驱动，标注到达时自己把窗口
            // 铺到屏幕上；Dive 的活跃标记不变，到期后再决定是否隐藏。
            reveal(state);
            // 先立即落一次标注，再按窗口稳定延迟补一次：不把首屏显示押在
            // 单次延迟定时器上（首次 show 时原生窗口还在创建）。
            apply_marks_now(state, &marks, ttl_ms);
            if let Some(wait) = settle_delay(state) {
                let weak = state.hud.as_weak();
                let marks = marks.clone();
                Timer::single_shot(wait, move || {
                    if weak.upgrade().is_none() {
                        return;
                    }
                    STATE.with(|slot| {
                        let slot = slot.borrow();
                        if let Some(state) = slot.as_ref() {
                            apply_marks_now(state, &marks, ttl_ms);
                        }
                    });
                });
            }
        });
    }

    fn to_slint_annotation(mark: &HudMark, scale: f32, origin: (f32, f32)) -> HudAnnotation {
        let x1 = (mark.x1 as f32 - origin.0) / scale;
        let y1 = (mark.y1 as f32 - origin.1) / scale;
        let x2 = (mark.x2 as f32 - origin.0) / scale;
        let y2 = (mark.y2 as f32 - origin.1) / scale;
        let mut annotation = HudAnnotation {
            kind: match mark.kind {
                MarkKind::Rect => 0,
                MarkKind::Ellipse => 1,
                MarkKind::Arrow => 2,
            },
            x1,
            y1,
            x2,
            y2,
            hx1: 0.0,
            hy1: 0.0,
            hx2: 0.0,
            hy2: 0.0,
            label: mark.label.clone().unwrap_or_default().into(),
            label_x: 0.0,
            label_y: 0.0,
        };
        if mark.kind == MarkKind::Arrow {
            let (dx, dy) = (x2 - x1, y2 - y1);
            let len = (dx * dx + dy * dy).sqrt().max(1.0);
            let (ux, uy) = (dx / len, dy / len);
            let head = (len * 0.28).clamp(9.0, 22.0);
            let spread = 0.42f32;
            let (sin, cos) = spread.sin_cos();
            let bx = -ux;
            let by = -uy;
            annotation.hx1 = x2 + (bx * cos - by * sin) * head;
            annotation.hy1 = y2 + (bx * sin + by * cos) * head;
            // 另一侧箭翼是绕箭杆反向旋转 -spread，y 分量取负号；
            // 之前写反导致两翼重合、看起来只剩半个箭头。
            annotation.hx2 = x2 + (bx * cos + by * sin) * head;
            annotation.hy2 = y2 + (-bx * sin + by * cos) * head;
            annotation.label_x = ((x1 + x2) * 0.5).max(4.0);
            annotation.label_y = (y1.min(y2) - 28.0).max(2.0);
        } else {
            annotation.label_x = x1;
            annotation.label_y = if y1 >= 28.0 { y1 - 28.0 } else { y2 + 6.0 };
        }
        annotation
    }

    /// 解析归一化目标框、归一化空间与物理屏幕尺寸。
    fn parse_cue(data: &Value) -> Option<([i32; 4], [i32; 2], [i32; 2])> {
        let bbox = data.get("bbox")?.as_array()?;
        if bbox.len() != 4 {
            return None;
        }
        let values: Vec<i32> = bbox
            .iter()
            .map(|value| value.as_i64().map(|v| v as i32))
            .collect::<Option<Vec<_>>>()?;
        let norm = data.get("norm")?.as_array()?;
        let screen = data.get("screen")?.as_array()?;
        if norm.len() != 2 || screen.len() != 2 {
            return None;
        }
        let norm = [norm[0].as_i64()? as i32, norm[1].as_i64()? as i32];
        let screen = [screen[0].as_i64()? as i32, screen[1].as_i64()? as i32];
        if norm[0] <= 0 || norm[1] <= 0 || screen[0] <= 0 || screen[1] <= 0 {
            return None;
        }
        Some(([values[0], values[1], values[2], values[3]], norm, screen))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn arrow_head_has_two_symmetric_wings() {
            let mark = HudMark {
                kind: MarkKind::Arrow,
                x1: 0,
                y1: 100,
                x2: 120,
                y2: 100,
                label: None,
            };
            let arrow = to_slint_annotation(&mark, 1.0, (0.0, 0.0));
            assert_eq!(arrow.kind, 2);
            assert!(
                (arrow.hx1 - arrow.hx2).abs() < 0.01,
                "wings must mirror across the shaft"
            );
            assert!(arrow.hy1 < 100.0 - 4.0, "upper wing above the shaft");
            assert!(arrow.hy2 > 100.0 + 4.0, "lower wing below the shaft");
            assert!(
                ((100.0 - arrow.hy1) - (arrow.hy2 - 100.0)).abs() < 0.01,
                "wings must be equally far from the shaft"
            );
            assert!(arrow.hx1 < 120.0);
        }
    }
}

#[cfg(windows)]
mod platform {
    use super::{HudMark, parse_annotate};
    use serde_json::Value;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// 原生 HUD 当前是否处于 Dive 活跃态：重复 show/hide 不重复发消息。
    static ACTIVE: AtomicBool = AtomicBool::new(false);

    pub(super) fn show() {
        if ACTIVE.swap(true, Ordering::AcqRel) {
            return;
        }
        win32::send(HudCommand::Show);
    }

    pub(super) fn hide() {
        if !ACTIVE.swap(false, Ordering::AcqRel) {
            return;
        }
        win32::send(HudCommand::Hide);
    }

    pub(super) fn clear() {
        win32::send(HudCommand::Clear);
    }

    pub(super) fn clear_annotations() {
        win32::send(HudCommand::ClearMarks);
    }

    pub(super) fn clear_cue() {
        win32::send(HudCommand::ClearCue);
    }

    pub(super) fn apply_cue(data: &Value) {
        let Some(cue) = parse_cue(data) else {
            return;
        };
        ACTIVE.store(true, Ordering::Release);
        win32::send(HudCommand::Cue(cue));
    }

    pub(super) fn apply_annotate(data: &Value) {
        let Some((marks, ttl_ms)) = parse_annotate(data) else {
            return;
        };
        ACTIVE.store(true, Ordering::Release);
        win32::send(HudCommand::Annotate { marks, ttl_ms });
    }

    /// 物理像素坐标的 HUD 提示。
    #[derive(Clone, Copy, Debug)]
    pub(super) struct Cue {
        pub(super) x1: i32,
        pub(super) y1: i32,
        pub(super) x2: i32,
        pub(super) y2: i32,
        pub(super) ripple: bool,
    }

    fn parse_cue(data: &Value) -> Option<Cue> {
        let bbox = data.get("bbox")?.as_array()?;
        if bbox.len() != 4 {
            return None;
        }
        let values: Vec<i64> = bbox
            .iter()
            .map(|value| value.as_i64())
            .collect::<Option<Vec<_>>>()?;
        let norm = data.get("norm")?.as_array()?;
        let screen = data.get("screen")?.as_array()?;
        if norm.len() != 2 || screen.len() != 2 {
            return None;
        }
        let nw = norm[0].as_i64()?;
        let nh = norm[1].as_i64()?;
        let sw = screen[0].as_i64()?;
        let sh = screen[1].as_i64()?;
        if nw <= 0 || nh <= 0 || sw <= 0 || sh <= 0 {
            return None;
        }
        let map_x = |v: i64| ((v * sw) / nw) as i32;
        let map_y = |v: i64| ((v * sh) / nh) as i32;
        Some(Cue {
            x1: map_x(values[0]),
            y1: map_y(values[1]),
            x2: map_x(values[2]),
            y2: map_y(values[3]),
            ripple: data.get("ripple").and_then(Value::as_bool).unwrap_or(false),
        })
    }

    #[derive(Debug)]
    pub(super) enum HudCommand {
        Show,
        Hide,
        Clear,
        ClearCue,
        ClearMarks,
        Cue(Cue),
        Annotate { marks: Vec<HudMark>, ttl_ms: u64 },
    }

    mod win32;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_annotate_event_into_screen_pixels() {
        let data = json!({
            "kind": "annotate",
            "ttl_ms": 5000,
            "norm": [1280, 720],
            "screen": [1920, 1080],
            "shapes": [
                {"shape": "ellipse", "bbox": [640, 360, 320, 180], "label": " 这里 "},
                {"shape": "arrow", "bbox": [10, 20], "to_bbox": [100, 60, 140, 100]}
            ]
        });
        let (marks, ttl) = parse_annotate(&data).expect("parse annotate");
        assert_eq!(ttl, 5000);
        assert_eq!(marks.len(), 2);
        assert_eq!(marks[0].kind, MarkKind::Ellipse);
        assert_eq!((marks[0].x1, marks[0].y1), (480, 270));
        assert_eq!((marks[0].x2, marks[0].y2), (960, 540));
        assert_eq!(marks[0].label.as_deref(), Some("这里"));
        assert_eq!(marks[1].kind, MarkKind::Arrow);
        assert_eq!((marks[1].x1, marks[1].y1), (15, 30));
        assert_eq!((marks[1].x2, marks[1].y2), (180, 120));
    }

    #[test]
    fn annotate_ttl_defaults_and_clamps() {
        let base = json!({
            "kind": "annotate",
            "norm": [100, 100],
            "screen": [100, 100],
            "shapes": [{"shape": "rect", "bbox": [1, 1, 10, 10]}]
        });
        let (_, ttl) = parse_annotate(&base).expect("default ttl");
        assert_eq!(ttl, DEFAULT_TTL_MS);
        let mut too_big = base.clone();
        too_big["ttl_ms"] = json!(999_999);
        let (_, ttl) = parse_annotate(&too_big).expect("clamped ttl");
        assert_eq!(ttl, MAX_TTL_MS);
        let mut too_small = base;
        too_small["ttl_ms"] = json!(1);
        let (_, ttl) = parse_annotate(&too_small).expect("clamped ttl");
        assert_eq!(ttl, MIN_TTL_MS);
    }

    #[test]
    fn annotate_without_valid_shapes_is_ignored() {
        let data = json!({
            "kind": "annotate",
            "norm": [100, 100],
            "screen": [100, 100],
            "shapes": [{"shape": "arrow", "bbox": [1, 1, 10, 10]}]
        });
        assert!(parse_annotate(&data).is_none());
    }
}
