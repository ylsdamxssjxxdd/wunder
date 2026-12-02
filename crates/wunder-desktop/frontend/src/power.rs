use crate::MainWindow;
use slint::ComponentHandle;
use std::cell::{Cell, RefCell};

thread_local! {
    static APP: RefCell<Option<slint::Weak<MainWindow>>> = const { RefCell::new(None) };
    static RESUME_QUEUED: Cell<bool> = const { Cell::new(false) };
}

pub fn install(app: &MainWindow) {
    APP.with(|slot| *slot.borrow_mut() = Some(app.as_weak()));
}

/// Coalesce power-resume and focus/occlusion signals into one event-loop turn.
pub fn request_resume() {
    let should_queue = RESUME_QUEUED.with(|queued| {
        if queued.get() {
            false
        } else {
            queued.set(true);
            true
        }
    });
    if !should_queue {
        return;
    }
    slint::Timer::single_shot(std::time::Duration::ZERO, || {
        RESUME_QUEUED.with(|queued| queued.set(false));
        APP.with(|slot| {
            if let Some(app) = slot.borrow().as_ref().and_then(|weak| weak.upgrade()) {
                crate::native_chat::resume_rendering(&app);
            }
        });
    });
}

pub fn event_loop_builder() -> i_slint_backend_winit::EventLoopBuilder {
    let builder = winit::event_loop::EventLoop::with_user_event();
    #[cfg(windows)]
    {
        use std::ffi::c_void;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            MSG, PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMECRITICAL, PBT_APMRESUMESUSPEND,
            WM_POWERBROADCAST,
        };
        use winit::platform::windows::EventLoopBuilderExtWindows;

        let mut builder = builder;
        builder.with_msg_hook(|raw: *const c_void| {
            let message = unsafe { &*(raw as *const MSG) };
            if message.message == WM_POWERBROADCAST
                && matches!(
                    message.wParam as u32,
                    PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMECRITICAL | PBT_APMRESUMESUSPEND
                )
            {
                request_resume();
            }
            false
        });
        builder
    }
    #[cfg(not(windows))]
    builder
}
