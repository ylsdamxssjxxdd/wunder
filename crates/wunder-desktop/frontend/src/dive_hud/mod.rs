//! Dive 模式 HUD 覆盖层：显示目标引导框与点击波纹。
//!
//! `show()`/`hide()` 跟随 Dive 模式（输入条可见或任务执行中）。目标与点击
//! 位置来自运行时 `dive_hud` 事件（归一化坐标 + 归一化空间 + 屏幕尺寸）。
//! 非 Windows 平台使用全屏透明 Slint 窗口；Windows 使用原生分层窗口，避免
//! 软件渲染窗口在 Win32 上不保留 alpha 通道的问题。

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

pub fn clear() {
    platform::clear();
}

pub fn apply_cue(data: &Value) {
    platform::apply_cue(data);
}

#[cfg(not(windows))]
mod platform {
    use super::HUD_PENDING;
    use crate::DiveHud;
    use serde_json::Value;
    use slint::winit_030::WinitWindowAccessor;
    use slint::{ComponentHandle, PhysicalPosition, PhysicalSize, Timer, TimerMode, WindowPosition};
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    const RIPPLE_MS: f32 = 320.0;

    struct State {
        hud: DiveHud,
        ripple_started: Rc<RefCell<Option<Instant>>>,
        timer: Rc<Timer>,
    }

    thread_local! {
        static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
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
        let timer = Rc::new(Timer::default());
        let ripple_for_timer = Rc::clone(&ripple_started);
        let weak = hud.as_weak();
        timer.start(TimerMode::Repeated, Duration::from_millis(16), move || {
            let Some(hud) = weak.upgrade() else { return };
            let started = ripple_for_timer.borrow().clone();
            let Some(started) = started else {
                hud.set_ripple_visible(false);
                return;
            };
            let elapsed = started.elapsed().as_secs_f32() * 1000.0;
            if elapsed >= RIPPLE_MS {
                hud.set_ripple_visible(false);
                *ripple_for_timer.borrow_mut() = None;
                return;
            }
            let progress = elapsed / RIPPLE_MS;
            hud.set_ripple_radius((6.0 + 28.0 * progress) as f32);
            hud.set_ripple_opacity(((1.0 - progress) * 0.85) as f32);
        });
        STATE.with(|slot| {
            *slot.borrow_mut() = Some(State {
                hud,
                ripple_started,
                timer,
            });
        });
        true
    }

    pub(super) fn show() {
        if !ensure() {
            return;
        }
        STATE.with(|slot| {
            let slot = slot.borrow();
            let Some(state) = slot.as_ref() else { return };
            let window = state.hud.window();
            let _ = state.hud.show();
            let _ = window.with_winit_window(|native| {
                if let Some(monitor) = native.primary_monitor().or_else(|| native.current_monitor()) {
                    let pos = monitor.position();
                    let size = monitor.size();
                    native.set_outer_position(pos);
                    let _ = native.request_inner_size(size);
                    window.set_position(WindowPosition::Physical(PhysicalPosition::new(pos.x, pos.y)));
                    window.set_size(PhysicalSize::new(size.width, size.height));
                }
                let _ = native.set_cursor_hittest(false);
                true
            });
            let _ = crate::native_window::set_always_on_top(&window, true);
        });
    }

    pub(super) fn hide() {
        clear();
        STATE.with(|slot| {
            if let Some(state) = slot.borrow().as_ref() {
                let _ = state.hud.hide();
            }
        });
    }

    pub(super) fn clear() {
        STATE.with(|slot| {
            if let Some(state) = slot.borrow().as_ref() {
                let _ = state.timer;
                state.hud.set_guide_visible(false);
                state.hud.set_ripple_visible(false);
                *state.ripple_started.borrow_mut() = None;
            }
        });
    }

    pub(super) fn apply_cue(data: &Value) {
        if !ensure() || !STATE.with(|slot| slot.borrow().is_some()) {
            return;
        }
        let (bbox, norm, screen) = match parse_cue(data) {
            Some(values) => values,
            None => return,
        };
        STATE.with(|slot| {
            let slot = slot.borrow();
            let Some(state) = slot.as_ref() else { return };
            let scale = state.hud.window().scale_factor().max(0.01);
            let sx = screen[0] as f32 / norm[0].max(1) as f32;
            let sy = screen[1] as f32 / norm[1].max(1) as f32;
            let x1 = bbox[0] as f32 * sx / scale;
            let y1 = bbox[1] as f32 * sy / scale;
            let x2 = bbox[2] as f32 * sx / scale;
            let y2 = bbox[3] as f32 * sy / scale;
            state.hud.set_guide_x(x1);
            state.hud.set_guide_y(y1);
            state.hud.set_guide_w((x2 - x1).max(1.0));
            state.hud.set_guide_h((y2 - y1).max(1.0));
            state.hud.set_guide_visible(true);
            if data
                .get("ripple")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                state
                    .hud
                    .set_ripple_x((x1 + x2) * 0.5);
                state
                    .hud
                    .set_ripple_y((y1 + y2) * 0.5);
                state.hud.set_ripple_radius(6.0);
                state.hud.set_ripple_opacity(0.85);
                state.hud.set_ripple_visible(true);
                *state.ripple_started.borrow_mut() = Some(Instant::now());
            }
        });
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
        let norm = [
            norm[0].as_i64()? as i32,
            norm[1].as_i64()? as i32,
        ];
        let screen = [
            screen[0].as_i64()? as i32,
            screen[1].as_i64()? as i32,
        ];
        if norm[0] <= 0 || norm[1] <= 0 || screen[0] <= 0 || screen[1] <= 0 {
            return None;
        }
        Some(([values[0], values[1], values[2], values[3]], norm, screen))
    }
}

#[cfg(windows)]
mod platform {
    use serde_json::Value;

    pub(super) fn show() {
        win32::send(HudCommand::Show);
    }

    pub(super) fn hide() {
        win32::send(HudCommand::Hide);
    }

    pub(super) fn clear() {
        win32::send(HudCommand::Clear);
    }

    pub(super) fn apply_cue(data: &Value) {
        let Some(cue) = parse_cue(data) else {
            return;
        };
        win32::send(HudCommand::Cue(cue));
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
            ripple: data
                .get("ripple")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        })
    }

    #[derive(Debug)]
    pub(super) enum HudCommand {
        Show,
        Hide,
        Clear,
        Cue(Cue),
    }

    pub(super) fn command(command: HudCommand) {
        win32::send(command);
    }

    mod win32;
}
