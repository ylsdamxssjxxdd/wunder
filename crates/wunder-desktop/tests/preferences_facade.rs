//! Preferences, diagnostics and work-state reset contract tests
//! against an isolated SQLite runtime (desktop N5 gates).

use std::sync::{Mutex, OnceLock};
use wunder_desktop::{args::DesktopArgs, NativeDesktop};

/// One runtime per home at a time: the second initializer in the same home
/// races the default-user seed.
static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Config, settings and the database all live under `WUNDER_HOME`; point it at
/// a throw-away directory so these tests never touch the developer's real
/// home. The engine config file is the source of truth for the model
/// catalogue; JSON is valid YAML so the fixture keeps a single document.
fn isolated_home() -> &'static std::path::Path {
    static HOME: OnceLock<std::path::PathBuf> = OnceLock::new();
    HOME.get_or_init(|| {
        let directory = tempfile::tempdir().expect("temp home");
        let path = directory.path().to_path_buf();
        std::env::set_var("WUNDER_HOME", &path);
        std::mem::forget(directory);
        path
    })
}

fn start_isolated() -> Result<NativeDesktop, Box<dyn std::error::Error>> {
    let home = isolated_home();
    let config = home.join("config");
    std::fs::create_dir_all(&config)?;
    let engine_config = serde_json::json!({
        "llm": {"default": "test-model", "models": {
            "test-model": {"provider": "openai", "model": "test-model", "model_type": "llm",
                           "base_url": "http://127.0.0.1:9/v1", "timeout_s": 5,
                           "support_vision": false, "api_key": "contract-secret"}}}
    });
    std::fs::write(
        config.join("wunder.yaml"),
        serde_json::to_vec(&engine_config)?,
    )?;
    let settings = serde_json::json!({
        "workspace_root": "", "desktop_token": "", "updated_at": 0,
        "lan_mesh": {"enabled": false}
    });
    std::fs::write(
        config.join("desktop.settings.json"),
        serde_json::to_vec(&settings)?,
    )?;
    let mut args = DesktopArgs::native_defaults();
    args.temp_root = Some(home.join("temp"));
    args.workspace = Some(home.join("workspace"));
    Ok(NativeDesktop::start_with_args(args)?)
}

#[test]
fn preferences_validate_and_persist() {
    let _serial = serial();
    let runtime = start_isolated().expect("isolated runtime");
    // 首次启动没有 update_source / close_action / tray_notice_enabled 字段：
    // 默认走 GitHub 源、关闭窗口最小化到托盘、显示驻留提示。
    let fresh = runtime.get_desktop_settings().expect("fresh settings");
    assert_eq!(fresh.update_source, "github");
    assert_eq!(fresh.close_action, "tray");
    assert!(fresh.tray_notice_enabled);
    assert!(!fresh.autostart_enabled, "autostart must default to off");
    assert!(
        runtime
            .save_preferences("dark", "enter", 14, "cloud", "tray")
            .is_err(),
        "unknown theme"
    );
    assert!(
        runtime
            .save_preferences("light", "space", 14, "cloud", "tray")
            .is_err(),
        "unknown send key"
    );
    assert!(
        runtime
            .save_preferences("light", "enter", 9, "cloud", "tray")
            .is_err(),
        "font size out of range"
    );
    let settings = runtime
        .save_preferences("mountain", "none", 18, "github", "exit")
        .expect("save");
    assert_eq!(settings.theme, "mountain");
    assert_eq!(settings.send_key, "none");
    assert_eq!(settings.font_size, 18);
    assert_eq!(settings.update_source, "github");
    assert_eq!(settings.close_action, "exit");
    // The 桌面版 theme card writes these four ids; a rejected save leaves the
    // accent applied live but lost on the next start.
    for theme in ["terracotta", "forest", "mountain", "deep-sea"] {
        let saved = runtime
            .save_preferences(theme, "none", 18, "cloud", "tray")
            .unwrap_or_else(|error| panic!("save {theme}: {error}"));
        assert_eq!(saved.theme, theme);
        let reloaded = runtime.get_desktop_settings().expect("reload");
        assert_eq!(reloaded.theme, theme);
        assert_eq!(reloaded.close_action, "tray");
    }
    let reloaded = runtime.get_desktop_settings().expect("reload");
    assert_eq!(reloaded.send_key, "none");
    assert_eq!(reloaded.font_size, 18);
    assert_eq!(reloaded.update_source, "cloud", "last save wins");
    // Unknown values normalize to their defaults instead of poisoning the
    // settings file.
    runtime
        .save_preferences("deep-sea", "enter", 14, "  ", "  ")
        .expect("blank source and close action save");
    let normalized = runtime.get_desktop_settings().expect("reload");
    assert_eq!(normalized.update_source, "github");
    assert_eq!(normalized.close_action, "tray");
    // The notice checkbox toggles only its own flag; later preference saves
    // must preserve it.
    runtime
        .set_tray_notice_enabled(false)
        .expect("disable tray notice");
    runtime
        .save_preferences("mountain", "enter", 16, "github", "exit")
        .expect("save unrelated preferences");
    let after = runtime.get_desktop_settings().expect("reload");
    assert!(!after.tray_notice_enabled);
    assert_eq!(after.close_action, "exit");
    runtime
        .set_tray_notice_enabled(true)
        .expect("re-enable tray notice");
    assert!(runtime
        .get_desktop_settings()
        .expect("reload")
        .tray_notice_enabled);
}

#[test]
fn last_open_session_survives_preference_writes() {
    let _serial = serial();
    let runtime = start_isolated().expect("isolated runtime");
    let first = runtime.create_session(None).expect("first session");
    let second = runtime.create_session(None).expect("second session");
    runtime.remember_open_session(&second.id).expect("remember");
    assert_eq!(
        runtime.last_open_session().as_deref(),
        Some(second.id.as_str())
    );
    runtime
        .save_preferences("mountain", "enter", 16, "github", "tray")
        .expect("save unrelated preferences");
    assert_eq!(
        runtime.last_open_session().as_deref(),
        Some(second.id.as_str())
    );
    runtime
        .remember_open_session(&first.id)
        .expect("remember switch");
    assert_eq!(
        runtime.last_open_session().as_deref(),
        Some(first.id.as_str())
    );
}

/// 本地运行时页把 node / bash 的探测结论直接填进输入框：结论必须是绝对路径，
/// 不能只是一个 PATH 里的裸命令名。
#[test]
fn syntax_hosts_project_absolute_paths() {
    let _serial = serial();
    let runtime = start_isolated().expect("isolated runtime");
    let settings = runtime.get_desktop_settings().expect("settings");
    let mut seen = 0;
    for entry in settings
        .tool_status
        .iter()
        .filter(|entry| entry.tool == "node" || entry.tool == "bash")
    {
        if entry.effective.is_empty() {
            continue;
        }
        seen += 1;
        assert!(
            std::path::Path::new(&entry.effective).is_absolute(),
            "{} should be absolute: {}",
            entry.tool,
            entry.effective
        );
    }
    assert!(seen > 0, "the test host should provide a shell and/or node");
}

#[test]
fn session_reasoning_effort_persists_through_the_native_facade() {
    let _serial = serial();
    let runtime = start_isolated().expect("isolated runtime");
    let session = runtime.create_session(None).expect("create session");

    assert_eq!(session.reasoning_effort, "default");
    assert_eq!(
        runtime
            .save_session_reasoning_effort(&session.id, "high")
            .expect("save reasoning effort"),
        "high"
    );
    assert_eq!(
        runtime
            .get_session_info(&session.id)
            .expect("reload session")
            .reasoning_effort,
        "high"
    );
    assert!(runtime
        .save_session_reasoning_effort("missing-session", "low")
        .is_err());
}

#[test]
fn session_model_override_persists_through_the_native_facade() {
    let _serial = serial();
    let runtime = start_isolated().expect("isolated runtime");
    let session = runtime.create_session(None).expect("create session");

    assert_eq!(session.session_model_name, None, "no override at birth");
    assert!(
        runtime
            .set_session_model(&session.id, "missing-model")
            .is_err(),
        "unknown model keys are rejected at the façade"
    );
    runtime
        .set_session_model(&session.id, "test-model")
        .expect("pin model");
    let reloaded = runtime
        .get_session_info(&session.id)
        .expect("reload session");
    assert_eq!(
        reloaded.session_model_name.as_deref(),
        Some("test-model"),
        "override round-trips"
    );
    runtime
        .set_session_model(&session.id, "")
        .expect("clear override");
    assert_eq!(
        runtime
            .get_session_info(&session.id)
            .expect("reload session")
            .session_model_name,
        None,
        "clearing falls back to the agent chain"
    );
    assert!(runtime
        .set_session_model("missing-session", "test-model")
        .is_err());
}

/// Opening a thread caches its snapshot for quick switches. A thread setting
/// written afterwards must invalidate that copy, or switching away and back
/// restores the pre-write model label and reasoning effort.
#[test]
fn cached_open_snapshot_does_not_resurrect_old_thread_settings() {
    let _serial = serial();
    let runtime = start_isolated().expect("isolated runtime");
    let session = runtime.create_session(None).expect("create session");

    let first = runtime
        .open_chat_snapshot(&session.id)
        .expect("initial open");
    assert_eq!(first.session.session_model_name, None);
    assert_eq!(first.session.reasoning_effort, "default");

    runtime
        .set_session_model(&session.id, "test-model")
        .expect("pin model");
    runtime
        .save_session_reasoning_effort(&session.id, "high")
        .expect("save reasoning effort");

    let reopened = runtime
        .open_chat_snapshot(&session.id)
        .expect("reopen after settings write");
    assert_eq!(
        reopened.session.session_model_name.as_deref(),
        Some("test-model"),
        "cached snapshot flipped the thread back to the default model"
    );
    assert_eq!(reopened.session.reasoning_effort, "high");
}

#[test]
fn model_secret_is_read_on_demand() {
    let _serial = serial();
    let runtime = start_isolated().expect("isolated runtime");
    let settings = runtime.get_desktop_settings().expect("settings");
    let model = settings
        .models
        .iter()
        .find(|model| model.key == "test-model")
        .expect("model");
    assert!(model.has_api_key);
    assert_eq!(
        runtime.model_api_key("test-model").expect("secret"),
        Some("contract-secret".into())
    );
    assert_eq!(runtime.model_api_key("missing").expect("missing"), None);
    assert_eq!(runtime.model_api_key("cloud/remote").expect("cloud"), None);
}

#[test]
fn diagnostics_export_is_secret_free() {
    let _serial = serial();
    let runtime = start_isolated().expect("isolated runtime");
    let directory = tempfile::tempdir().expect("tempdir");
    let path = runtime
        .export_diagnostics(directory.path())
        .expect("export");
    let text = std::fs::read_to_string(&path).expect("read bundle");
    assert!(text.contains("wunder-desktop-diagnostics"));
    let lowered = text.to_lowercase();
    assert!(
        !lowered.contains("contract-secret"),
        "api key leaked into bundle"
    );
    assert!(!lowered.contains("api_key"), "key field name leaked");
    assert!(lowered.contains("counts"));
}

#[test]
fn reset_work_state_preserves_assets_and_reports_summary() {
    let _serial = serial();
    let runtime = start_isolated().expect("isolated runtime");
    let summary = runtime.reset_work_state().expect("reset");
    assert_eq!(summary.cancelled_sessions, 0);
    assert!(
        runtime
            .list_agents()
            .expect("list")
            .iter()
            .any(|agent| agent.id == "__default__"),
        "the built-in agent must survive the reset"
    );
}
