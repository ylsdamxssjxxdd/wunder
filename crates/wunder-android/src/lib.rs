//! 安卓版 — the Android shell for wunder.
//!
//! The crate is a `cdylib` because Android loads it through NativeActivity.
//! `android_main` is the process entry; everything below the shell is the same
//! native engine 桌面版 uses (`wunder-desktop` → `wunder-runtime` → `wunder-core`).

slint::include_modules!();

mod activity;
#[cfg(target_os = "android")]
mod android_host;
mod app;
#[cfg(any(test, target_os = "android"))]
mod back;
#[cfg(target_os = "android")]
mod background;
#[cfg(target_os = "android")]
mod backup;
mod channels;
mod clipboard;
mod cloud;
#[cfg(target_os = "android")]
mod companion;
mod context_window;
#[cfg(target_os = "android")]
mod crash;
mod engine;
mod file_icons;
mod fonts;
mod help;
#[cfg(target_os = "android")]
mod intent;
mod md;
#[cfg(target_os = "android")]
mod notifications;
mod permissions;
#[cfg(target_os = "android")]
mod phone;
mod project;
mod trajectory;
#[cfg(target_os = "android")]
mod screen;
mod ubuntu;
mod update;
#[cfg(target_os = "android")]
mod webview;
#[cfg(target_os = "android")]
mod workspace_docs;

pub use app::{
    apply_projected_rows, build, build_preview, open_preview_page, preview_transcript_rows,
    preview_transcript_rows_named, TranscriptViewports, VisibleRow,
};

#[cfg(target_os = "android")]
#[no_mangle]
// android-activity declares this entry as extern "Rust". Matching its ABI
// also lets its panic boundary handle failures instead of aborting at C FFI.
pub fn android_main(app: slint::android::AndroidApp) {
    android_logger::init_once(
        android_logger::Config::default()
            .with_max_level(log::LevelFilter::Info)
            .with_tag("wunder"),
    );

    // Android has neither `$HOME` nor `/tmp` in the app sandbox. The engine
    // resolves every config/data/log path from `WUNDER_HOME`, so point it at
    // the app's private directory before anything touches the filesystem.
    if let Some(data) = app.internal_data_path() {
        let home = data.join("wunder");
        let _ = std::fs::create_dir_all(&home);
        std::env::set_var("WUNDER_HOME", &home);
        std::env::set_var("HOME", &home);
        let cache = data.join("cache");
        let _ = std::fs::create_dir_all(&cache);
        std::env::set_var("TMPDIR", &cache);
    }

    // Rust panics on engine and stream workers must leave a bounded report
    // under WUNDER_HOME/logs; there is no console on a release device.
    #[cfg(target_os = "android")]
    crash::install();
    // 原生信号（abort / 非法指令等）不经过 panic hook，单独落一行到崩溃目录。
    #[cfg(target_os = "android")]
    crash::install_native_signals();

    // `ndk_context` publishes the Application, not the Activity; JNI methods
    // such as requestPermissions need the Activity, which only the AndroidApp
    // borrows. Capture it before init consumes the app.
    let activity = app.activity_as_ptr();
    android_host::bind_window(&app);
    // init 失败后只要 return，`android-activity` 就会立刻 finish 掉 Activity，
    // 用户看到的就是“启动闪退”。它在 Android 上只有一个失败原因（本线程的
    // 平台槽已被占用），重试注定同样失败；能做的只有把原因写进 logcat 与
    // 崩溃目录——fd 2 在设备上指向 /dev/null，`eprintln!` 永远看不到。
    if let Err(error) = slint::android::init(app) {
        log::error!("slint android init failed, the window cannot start: {error}");
        return;
    }
    android_host::slint_ready();
    // The runtime host is process-scoped: it survives this activity, so a
    // background turn keeps its foreground service and wake lock when the
    // window goes away. Install it before the engine starts so the first turn
    // already has a device host and a notification.
    android_host::install(activity);
    let ui = app::build();
    if let Err(error) = ui.run() {
        log::error!("wunder android event loop failed: {error}");
    }
}

/// rustls verifies HTTPS through Android's trust store, but its JNI bridge is
/// inert until the shell hands it the activity context. The first model call
/// otherwise panics on a Tokio worker, and the turn ends with no reply and no
/// error. The verifier's 0.7 line uses jni 0.22; the phone bridge stays on
/// 0.21, so the two never share types.
#[cfg(target_os = "android")]
fn init_tls_verifier() {
    let context = ndk_context::android_context();
    // SAFETY: android-activity initializes the process JVM before android_main.
    let vm = unsafe { jni022::JavaVM::from_raw(context.vm().cast()) };
    let result = vm.attach_current_thread_for_scope(|env| {
        // SAFETY: the activity's global reference lives as long as the process.
        let activity = unsafe { jni022::objects::JObject::from_raw(env, context.context().cast()) };
        rustls_platform_verifier::android::init_with_env(env, activity)
    });
    if let Err(error) = result {
        log::error!("rustls platform verifier unavailable: {error:#}");
    }
}
