//! Native system tray. Keeping the generated tray object in UI-thread TLS is
//! required so its Win32 Drop implementation can issue NIM_DELETE before the
//! event loop disappears (the Win7 stale-icon workaround).

use slint::ComponentHandle;
use std::cell::RefCell;
use std::sync::Arc;

use wunder_desktop::NativeDesktop;

use crate::{AppTray, MainWindow, TrayNotice};

const DEFAULT_TOOLTIP: &str = "wunder 桌面版";
const HIDDEN_TOOLTIP: &str = "wunder 桌面版仍在后台运行；点击恢复，右键菜单可截图或退出";

thread_local! {
    static TRAY: RefCell<Option<AppTray>> = const { RefCell::new(None) };
    static NOTICE: RefCell<Option<TrayNotice>> = const { RefCell::new(None) };
    static NOTICE_TIMER: slint::Timer = slint::Timer::default();
    /// Set while the notice component is being built. The platform hook reads
    /// it once to keep the notice out of the taskbar/pager, like the other
    /// auxiliary top-levels.
    static NOTICE_WINDOW_PENDING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Whether the post-minimize notice should be shown. Mirrors the persisted
    /// preference so the close path can decide synchronously.
    static NOTICE_ENABLED: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
    /// Runtime handle for persisting the notice preference from the notice
    /// window, which has no direct access to the settings-page wiring.
    static API: RefCell<Option<Arc<NativeDesktop>>> = const { RefCell::new(None) };
}

/// Claim the pending notice window for the backend's window-attributes hook.
pub(crate) fn take_notice_window() -> bool {
    NOTICE_WINDOW_PENDING.with(|pending| pending.replace(false))
}

/// Let the tray notice persist its "don't show again" choice through the same
/// native façade as the settings page.
pub fn attach_runtime(runtime: Arc<NativeDesktop>) {
    API.with(|slot| *slot.borrow_mut() = Some(runtime));
}

/// Update the in-memory notice preference; `apply_settings` calls this on
/// startup and after every preference projection.
pub fn set_notice_enabled(enabled: bool) {
    NOTICE_ENABLED.with(|slot| slot.set(enabled));
}

pub fn install(app: &MainWindow) {
    let tray = match AppTray::new() {
        Ok(tray) => tray,
        Err(error) => {
            app.set_status(format!("系统托盘不可用：{error:?}").into());
            return;
        }
    };
    tray.set_tray_icon(tray_icon());
    let weak = app.as_weak();
    tray.on_show_main_requested(move || {
        if let Some(app) = weak.upgrade() {
            show_main(&app);
        }
    });
    let weak = app.as_weak();
    tray.on_dive_requested(move || {
        if let Some(app) = weak.upgrade() {
            crate::dive::tray_entry_clicked(&app);
        }
    });
    let weak = app.as_weak();
    tray.on_screenshot_requested(move || {
        // TrackPopupMenu has just returned, but Explorer may still be painting
        // the dismissing menu. Capture on the next quarter-second tick so the
        // tray menu itself never becomes part of the user attachment.
        slint::Timer::single_shot(std::time::Duration::from_millis(240), {
            let weak = weak.clone();
            move || crate::screenshot::capture(weak, false)
        });
    });
    let weak = app.as_weak();
    tray.on_fullscreen_screenshot_requested(move || {
        // Keep the same delay as the region action so the native menu is no
        // longer part of the captured frame after TrackPopupMenu returns.
        slint::Timer::single_shot(std::time::Duration::from_millis(240), {
            let weak = weak.clone();
            move || crate::screenshot::capture_fullscreen(weak, false)
        });
    });
    // This callback is entered from the Win32 tray window's modal
    // `TrackPopupMenu` stack. On Win7, asking winit to unwind that same stack
    // can leave the hidden tray/message thread resident. Use the Windows
    // process-exit boundary for this one native-menu action; the OS then reclaims
    // the tray HWND, hotkey queue and any detached worker threads in one
    // operation. Window-close exit shares the same boundary.
    let quit_weak = app.as_weak();
    tray.on_quit_requested(move || {
        // The debounced placement save may not have fired yet when the user
        // quits from this menu; write the last position before the exit path.
        if let Some(app) = quit_weak.upgrade() {
            crate::window_placement::save_now(&app);
        }
        crate::shutdown::request_exit();
    });
    TRAY.with(|slot| *slot.borrow_mut() = Some(tray));
    set_dive_state(crate::dive::tray_state());
}

/// Match the tray HICON to the shell's notification-area metric. Handing
/// Windows a 32px bitmap made Win7 resize it into its 16/20/24px slot, which
/// smears the pixel-art halo and outline; each DPI bucket ships its own frame.
fn tray_icon() -> slint::Image {
    const FRAMES: &[(u32, &[u8])] = &[
        (16, include_bytes!("../assets/app-icon-16.rgba")),
        (20, include_bytes!("../assets/app-icon-20.rgba")),
        (24, include_bytes!("../assets/app-icon-24.rgba")),
        (32, include_bytes!("../assets/app-icon-32.rgba")),
    ];
    #[cfg(windows)]
    let target = unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSMICON};
        GetSystemMetrics(SM_CXSMICON)
    };
    #[cfg(not(windows))]
    let target = 32;
    let target = target.max(1) as u32;
    let (size, bytes) = FRAMES
        .iter()
        .min_by_key(|(size, _)| size.abs_diff(target))
        .map(|(size, bytes)| (*size, *bytes))
        .expect("at least one tray icon frame");
    slint::Image::from_rgba8(slint::SharedPixelBuffer::clone_from_slice(bytes, size, size))
}

pub fn uninstall() {
    hide_notice();
    TRAY.with(|slot| {
        let _ = slot.borrow_mut().take();
    });
}

pub fn show_main(app: &MainWindow) {
    // Use the same chrome setup as a normal launch: an autostart session may
    // have kept the window hidden from process start until now.
    let _ = crate::show_main_window(app);
    // Slint remembers a shown window and skips the mapping command when asked
    // again, so a window unmapped behind its back (hidden-window capture) would
    // stay off the desktop forever. Cycle the platform state before focusing:
    // this is the last resort that always brings the window back.
    if !crate::native_window::is_mapped(app.window()) {
        let _ = app.hide();
        let _ = app.show();
    }
    crate::native_window::restore_and_focus(app.window());
    app.window().request_redraw();
    hide_notice();
    if crate::window_placement::take_deferred_initial_geometry() {
        crate::apply_initial_window_geometry(app);
    }
}

/// Hide the main window while retaining the live tray icon and event loop.
/// Returning a boolean lets the window-close handler fall back to a full exit
/// when a platform does not expose a usable system tray.
pub fn hide(app: &MainWindow) -> bool {
    if !TRAY.with(|slot| slot.borrow().is_some()) {
        return false;
    }
    // Linux shells keep the dock/taskbar button of a running app, but a window
    // the client unmapped is withdrawn from the WM: activating that button can
    // no longer map it, so only the tray icon brought the workbench back.
    // Iconify instead and let the window manager own both restore paths.
    #[cfg(not(windows))]
    if crate::native_window::minimize(app.window()) {
        app.set_status("已最小化到系统托盘；点击任务栏或托盘图标可恢复窗口".into());
        announce(HIDDEN_TOOLTIP);
        show_notice(app);
        return true;
    }
    match app.hide() {
        Ok(()) => {
            app.set_status("已最小化到系统托盘；点击托盘图标可恢复窗口".into());
            announce(HIDDEN_TOOLTIP);
            show_notice(app);
            true
        }
        Err(error) => {
            app.set_status(format!("无法最小化到系统托盘：{error}").into());
            false
        }
    }
}

/// Update the tray tooltip while the main window is hidden. This remains
/// useful on shells that suppress notification balloons, and returns to the
/// normal application name after a short period.
pub fn announce(message: &str) {
    let tray = TRAY.with(|slot| slot.borrow().as_ref().map(|tray| tray.clone_strong()));
    let Some(tray) = tray else { return };
    tray.set_tray_tooltip(message.into());
    let weak = tray.as_weak();
    slint::Timer::single_shot(std::time::Duration::from_secs(6), move || {
        if let Some(tray) = weak.upgrade() {
            tray.set_tray_tooltip(DEFAULT_TOOLTIP.into());
        }
    });
}

// 上一次写入托盘菜单的堕落状态：状态未变时跳过属性写入，避免每次
// 显隐输入条都触发原生日志菜单重建与图标位图转换。
thread_local! {
    static LAST_DIVE_STATE: std::cell::Cell<i32> = const { std::cell::Cell::new(-1) };
}

/// 更新托盘菜单里的堕落模式状态项：0 未开启（灰）、1 已开启（绿）、2 执行中（橙）。
pub fn set_dive_state(state: i32) {
    if LAST_DIVE_STATE.with(|last| last.replace(state)) == state {
        return;
    }
    TRAY.with(|slot| {
        if let Some(tray) = slot.borrow().as_ref() {
            tray.set_dive_state(state);
        }
    });
}

/// Hide the transient tray notice and cancel its expiry timer.
fn hide_notice() {
    NOTICE_TIMER.with(slint::Timer::stop);
    NOTICE.with(|slot| {
        if let Some(notice) = slot.borrow().as_ref() {
            let _ = notice.hide();
        }
    });
}

/// Show a compact, actionable reminder after the main window is moved to the
/// tray. It is a normal Slint window so the behavior remains visible even when
/// the desktop shell suppresses native notification balloons.
fn show_notice(app: &MainWindow) {
    if !NOTICE_ENABLED.with(|slot| slot.get()) {
        return;
    }
    let notice = NOTICE.with(|slot| {
        if slot.borrow().is_none() {
            // The adapter — and the native window — is created inside `new()`,
            // so the platform hook must know before that call that this window
            // is the tray notice, not an application top-level.
            NOTICE_WINDOW_PENDING.with(|pending| pending.set(true));
            let created = TrayNotice::new();
            NOTICE_WINDOW_PENDING.with(|pending| pending.set(false));
            let Ok(notice) = created else {
                return None;
            };
            let weak = notice.as_weak();
            notice.on_acknowledged(move || {
                NOTICE_TIMER.with(slint::Timer::stop);
                if let Some(notice) = weak.upgrade() {
                    let _ = notice.hide();
                }
            });
            let app_weak = app.as_weak();
            notice.on_dont_ask_again_changed(move |dont_ask_again| {
                let enabled = !dont_ask_again;
                set_notice_enabled(enabled);
                let Some(runtime) = API.with(|slot| slot.borrow().clone()) else {
                    return;
                };
                let weak = app_weak.clone();
                std::thread::spawn(move || {
                    if let Err(error) = runtime.set_tray_notice_enabled(enabled) {
                        let _ = weak.upgrade_in_event_loop(move |app| {
                            set_notice_enabled(!enabled);
                            crate::native_pages::show_error(
                                &app,
                                format!("无法保存偏好：{error}"),
                            );
                        });
                    }
                });
            });
            notice.on_quit(crate::shutdown::request_exit);
            *slot.borrow_mut() = Some(notice);
        }
        slot.borrow().as_ref().map(|notice| notice.clone_strong())
    });
    let Some(notice) = notice else { return };
    notice.set_dont_ask_again(false);

    use slint::winit_030::WinitWindowAccessor;
    notice.window().with_winit_window(|native| {
        native.set_min_inner_size(Some(winit::dpi::LogicalSize::new(380.0, 168.0)));
    });
    notice
        .window()
        .set_size(slint::LogicalSize::new(420.0, 172.0));
    if notice.show().is_err() {
        return;
    }

    // Position it just above the taskbar on the monitor hosting the notice.
    // Mapping is asynchronous, so defer until the native size is available.
    let weak = notice.as_weak();
    slint::Timer::single_shot(std::time::Duration::from_millis(50), move || {
        if let Some(notice) = weak.upgrade() {
            notice.window().with_winit_window(|native| {
                if let Some(monitor) = native.current_monitor() {
                    let monitor_size = monitor.size();
                    let monitor_origin = monitor.position();
                    let window_size = native.outer_size();
                    native.set_outer_position(winit::dpi::PhysicalPosition::new(
                        monitor_origin.x + monitor_size.width as i32
                            - window_size.width as i32
                            - 24,
                        monitor_origin.y + monitor_size.height as i32
                            - window_size.height as i32
                            - 64,
                    ));
                }
            });
        }
    });

    let weak = notice.as_weak();
    NOTICE_TIMER.with(|timer| {
        timer.start(
            slint::TimerMode::SingleShot,
            std::time::Duration::from_secs(8),
            move || {
                if let Some(notice) = weak.upgrade() {
                    let _ = notice.hide();
                }
            },
        );
    });
}
