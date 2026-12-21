//! Keep the workbench window where the user left it.
//!
//! The saved frame is read before the engine starts, so a relaunch reopens at
//! the same place instead of re-centering. Moves and resizes are folded into
//! the store after a short idle period; the maximized flag is tracked apart
//! from the normal frame, so unmaximizing after a restart still lands on the
//! size the user actually used.
//!
//! The chrome's pin (always-on-top) toggle lives in the same file: it is window
//! state, so it is written the moment the window manager accepts it and
//! re-applied to the native window at the first map of the next session.

use crate::MainWindow;
use slint::winit_030::{winit, WinitWindowAccessor};
use slint::ComponentHandle;
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use wunder_desktop::window_state;
pub use wunder_desktop::window_state::WindowGeometry;

/// Moves and resizes arrive per frame while dragging; writing each one would
/// keep the placement file churning for the whole gesture.
const SAVE_DEBOUNCE: Duration = Duration::from_millis(400);

thread_local! {
    /// Probes that never call [`install`] keep the pure fit-and-center
    /// behavior and never touch the user's saved placement.
    static ENABLED: Cell<bool> = const { Cell::new(false) };
    static SAVED: Cell<Option<WindowGeometry>> = const { Cell::new(None) };
    /// Normal (non-maximized) frame last seen, so maximizing and quitting
    /// still leaves the size the user can restore to.
    static LAST_NORMAL: Cell<Option<WindowGeometry>> = const { Cell::new(None) };
    /// Always-on-top as the chrome last reported it. Kept apart from the frame
    /// because every save path rebuilds the geometry from the live window; the
    /// pin is not observable from the frame, so it has to survive those copies.
    static PINNED: Cell<bool> = const { Cell::new(false) };
    static SAVE_TIMER: slint::Timer = slint::Timer::default();
}

/// Set when a login launch keeps the window hidden; the saved placement is
/// deferred until the window is first shown from the tray.
static DEFERRED_INITIAL_GEOMETRY: AtomicBool = AtomicBool::new(false);

pub fn defer_initial_geometry() {
    DEFERRED_INITIAL_GEOMETRY.store(true, Ordering::Release);
}

/// Claim the pending initial placement request on the first show.
pub fn take_deferred_initial_geometry() -> bool {
    DEFERRED_INITIAL_GEOMETRY.swap(false, Ordering::AcqRel)
}

/// Start tracking the workbench window; must run before the window is shown.
pub fn install() {
    let loaded = window_state::load();
    ENABLED.with(|enabled| enabled.set(true));
    SAVED.with(|saved| saved.set(loaded));
    LAST_NORMAL.with(|normal| normal.set(loaded));
    PINNED.with(|pinned| pinned.set(loaded.is_some_and(|geometry| geometry.pinned)));
}

/// Placement restored at startup, if the last session left one.
pub fn initial_geometry() -> Option<WindowGeometry> {
    if !ENABLED.with(Cell::get) {
        return None;
    }
    SAVED.with(Cell::get)
}

/// Whether the last session left the workbench pinned above other windows.
/// The caller re-applies it to the native window once it is mapped.
pub fn initial_pinned() -> bool {
    ENABLED.with(Cell::get) && PINNED.with(Cell::get)
}

/// Record a pin toggle and write it together with the current frame.
///
/// The chrome only reports pin changes the window manager accepted, so this is
/// also the durability point: quitting right after toggling must relaunch with
/// the same stacking.
pub fn record_pinned(app: &MainWindow, pinned: bool) {
    PINNED.with(|slot| slot.set(pinned));
    save_now(app);
}

/// Called from the window event filter for every winit event. Slint keeps a
/// single filter slot per window, so the one installed in `main` forwards
/// every event here instead of this module installing its own.
pub fn observe(app: &MainWindow, event: &winit::event::WindowEvent) {
    if !ENABLED.with(Cell::get) {
        return;
    }
    match event {
        winit::event::WindowEvent::Moved(_)
        | winit::event::WindowEvent::Resized(_)
        | winit::event::WindowEvent::ScaleFactorChanged { .. } => schedule(app),
        winit::event::WindowEvent::CloseRequested => save_now(app),
        _ => {}
    }
}

fn schedule(app: &MainWindow) {
    let weak = app.as_weak();
    SAVE_TIMER.with(|timer| {
        timer.start(slint::TimerMode::SingleShot, SAVE_DEBOUNCE, move || {
            if let Some(app) = weak.upgrade() {
                save_now(&app);
            }
        });
    });
}

/// Write the current placement immediately (window closing / quitting).
pub fn save_now(app: &MainWindow) {
    if !ENABLED.with(Cell::get) || DEFERRED_INITIAL_GEOMETRY.load(Ordering::Acquire) {
        return;
    }
    SAVE_TIMER.with(slint::Timer::stop);
    let Some(frame) = current_frame(app) else {
        return;
    };
    // While minimized the position belongs to the window manager's iconified
    // state; the frame saved before minimizing already describes the window.
    if frame.minimized {
        return;
    }
    let pinned = PINNED.with(Cell::get);
    let mut placement = if frame.maximized {
        // A maximized frame reports the screen rectangle; keep the last normal
        // frame and only flip the flag.
        let normal = LAST_NORMAL.with(Cell::get).unwrap_or(WindowGeometry {
            x: frame.x,
            y: frame.y,
            width: 0,
            height: 0,
            maximized: false,
            pinned,
        });
        WindowGeometry {
            maximized: true,
            ..normal
        }
    } else {
        let normal = WindowGeometry {
            x: frame.x,
            y: frame.y,
            width: frame.width,
            height: frame.height,
            maximized: false,
            pinned,
        };
        LAST_NORMAL.with(|slot| slot.set(Some(normal)));
        normal
    };
    // The pin is tracked apart from the frame: every branch above may rebuild
    // the geometry from a stale copy, so stamp the live value last.
    placement.pinned = pinned;
    if SAVED.with(Cell::get) == Some(placement) {
        return;
    }
    SAVED.with(|slot| slot.set(Some(placement)));
    window_state::save(&placement);
}

struct Frame {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    maximized: bool,
    minimized: bool,
}

fn current_frame(app: &MainWindow) -> Option<Frame> {
    app.window()
        .with_winit_window(|native| {
            let position = native.outer_position().ok()?;
            let size = native.inner_size();
            Some(Frame {
                x: position.x,
                y: position.y,
                width: size.width,
                height: size.height,
                maximized: native.is_maximized(),
                minimized: native.is_minimized().unwrap_or(false),
            })
        })
        .flatten()
}
