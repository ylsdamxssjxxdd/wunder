//! 模型候选回填编辑器的默认值必须直接满足保存契约。
//!
//! DeepSeek 的候选曾把 `api_mode` 标成 `messages`（配置字段只接受
//! `chat_completions`/`responses`），用户选中候选再点保存就会收到
//! 「API 模式 无效」。这里守住「候选默认值 → 保存」这条链路。

use std::sync::OnceLock;
use wunder_desktop::{args::DesktopArgs, ModelEdit, NativeDesktop};

/// Config, settings and the database all live under `WUNDER_HOME`; point it at
/// a throw-away directory so a model save never edits the developer's real
/// model list.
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
fn provider_candidate_defaults_are_saveable() {
    let runtime = start_isolated().expect("isolated runtime");
    let candidate = wunder_desktop::model_candidate_for("deepseek", "deepseek-flash", "preset");
    let settings = runtime
        .save_model(ModelEdit {
            key: "deepseek-model",
            provider: "deepseek",
            model: &candidate.model,
            base_url: "https://api.deepseek.com/anthropic",
            api_mode: &candidate.api_mode,
            tool_call_mode: &candidate.tool_call_mode,
            model_type: "llm",
            timeout_s: "5",
            ..ModelEdit::default()
        })
        .expect("candidate defaults must save");
    let saved = settings
        .models
        .iter()
        .find(|model| model.key == "deepseek-model")
        .expect("the saved model is listed");
    assert_eq!(saved.api_mode, "chat_completions");
}
