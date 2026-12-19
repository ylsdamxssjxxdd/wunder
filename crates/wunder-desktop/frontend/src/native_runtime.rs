//! Start the embedded runtime without delaying the first frame.
use slint::ComponentHandle;
use std::sync::{mpsc, Arc};
use wunder_desktop::NativeDesktop;

pub fn start() -> mpsc::Sender<slint::Weak<crate::MainWindow>> {
    let (window, attach) = mpsc::channel::<slint::Weak<crate::MainWindow>>();
    crate::startup_point("runtime_begin");
    std::thread::spawn(move || {
        // Restore finishes before opening SQLite. The shell can already paint
        // while a pending restore swaps configs and data into place.
        wunder_desktop::native_backup::apply_pending_restore();
        let result = NativeDesktop::start().map(Arc::new);
        crate::startup_point(if result.is_ok() {
            "runtime_initialized"
        } else {
            "runtime_failed"
        });
        let Ok(weak) = attach.recv() else { return };
        let _ = weak.upgrade_in_event_loop(move |app| {
            app.set_chat_loading(false);
            crate::backup_ui::install(&app);
            match result {
                Ok(runtime) => {
                    install_ready(&app, runtime);
                    crate::startup_point("runtime_ui_ready");
                }
                Err(error) => {
                    // Retire the startup gate so the failure is readable in the
                    // status line instead of sitting behind a preparation banner
                    // that can never finish.
                    app.set_profile_ready(true);
                    app.set_threads_ready(true);
                    app.set_status(format!("无法启动内嵌运行时：{error}").into());
                }
            }
        });
    });
    window
}

pub fn install(app: &crate::MainWindow, startup: mpsc::Sender<slint::Weak<crate::MainWindow>>) {
    app.set_conversations(slint::ModelRc::default());
    app.set_agents(slint::ModelRc::default());
    app.set_tools(slint::ModelRc::default());
    app.set_models(slint::ModelRc::default());
    app.set_chat_loading(true);
    app.set_startup_note("正在准备本地运行环境…".into());
    app.set_status("正在启动内嵌运行时…".into());
    let _ = startup.send(app.as_weak());
}

pub fn install_ready(app: &crate::MainWindow, runtime: Arc<NativeDesktop>) {
    app.set_startup_note("正在载入工作台…".into());
    crate::tray::attach_runtime(runtime.clone());
    crate::native_chat::install(app, runtime.clone());
    crate::native_pages::install(app, runtime.clone());
    crate::update_ui::install(app, runtime.clone());
    // 输入区「后台任务」格：读本线程的命令会话表，支撑悬停面板与单条终止。
    crate::command_tasks::install(app, runtime.clone());
    crate::subagent_dock::install(app, runtime.clone());
    // 线程状态：轮次结束后后台工作仍在跑时继续显示「后台运行中」。
    crate::thread_background::install(app, runtime.clone());
    crate::dive::install(app, runtime.clone());
    crate::companion_pet::install(app, runtime);
}

/// Same wiring without the OS overlay thread: the native smoke runs compare
/// screenshots of the main window, so no pet may float over them.
pub fn install_ready_without_pets(app: &crate::MainWindow, runtime: Arc<NativeDesktop>) {
    // Toast windows count as overlays for the screenshot comparisons.
    crate::completion_notice::set_enabled(false);
    crate::tray::attach_runtime(runtime.clone());
    crate::native_chat::install(app, runtime.clone());
    crate::native_pages::install(app, runtime.clone());
    crate::thread_background::install(app, runtime.clone());
    crate::update_ui::install(app, runtime);
}
