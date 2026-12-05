//! 修改模型类型时，旧类型的默认位既不能悬空，也不能把用户卡死：唯一一条
//! 该类型模型必须允许改类型；还有同类型模型时默认位交给其中一条。离开 LLM
//! 的配置还要交还内置智能体与线程钉选。

use std::sync::{Mutex, OnceLock};
use wunder_desktop::{args::DesktopArgs, ModelEdit, NativeDesktop};

/// One runtime per home at a time: the second initializer in the same home
/// races the default-user seed.
static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Never touch the developer's real model list: config and database live under
/// a throw-away `WUNDER_HOME`.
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

fn save<'a>(key: &'a str, kind: &'a str) -> ModelEdit<'a> {
    ModelEdit {
        key,
        provider: "openai",
        model: "upstream-model",
        base_url: "http://127.0.0.1:9/v1",
        model_type: kind,
        timeout_s: "5",
        ..ModelEdit::default()
    }
}

fn is_default(settings: &wunder_desktop::DesktopSettings, key: &str) -> bool {
    settings
        .models
        .iter()
        .find(|model| model.key == key)
        .is_some_and(|model| model.is_default)
}

/// Pin the built-in agent onto a model, the way the settings page does when
/// the user saves the agent form.
fn pin_builtin_agent(
    runtime: &NativeDesktop,
    model: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let agent = runtime.default_agent()?;
    runtime.update_agent_settings(
        "__default__",
        wunder_desktop::AgentSettingsEdit {
            name: agent.name,
            description: agent.description,
            system_prompt: agent.system_prompt,
            model_name: model.to_string(),
            icon_name: agent.icon_name,
            icon_color: agent.icon_color,
            icon: None,
            tool_names: agent.tool_names,
            preset_questions: agent.preset_questions,
            approval_mode: agent.approval_mode,
            preview_skill: agent.preview_skill,
            silent: agent.silent,
            prefer_mother: agent.prefer_mother,
        },
    )?;
    Ok(())
}

#[test]
fn a_type_change_hands_the_old_default_seat_on_or_clears_it() {
    let _serial = serial();
    let runtime = start_isolated().expect("isolated runtime");

    // 唯一一条图像模型改成 LLM：不能被拒绝，旧图像默认位直接清空。
    let settings = runtime
        .save_model(save("only-image", "image"))
        .expect("save image");
    assert!(
        is_default(&settings, "only-image"),
        "the first image model must take the image default seat"
    );
    let settings = runtime
        .save_model(save("only-image", "llm"))
        .expect("the only image model must be changeable");
    assert!(
        !settings
            .models
            .iter()
            .any(|model| model.model_type == "image" && model.is_default),
        "the vacated image seat must not stay on a model that left the type"
    );

    // 两条图像模型：默认那条改类型后，另一条接住默认位。
    runtime
        .save_model(save("image-a", "image"))
        .expect("save image a");
    runtime
        .save_model(save("image-b", "image"))
        .expect("save image b");
    runtime
        .set_default_model("image-a")
        .expect("make image a default");
    let settings = runtime
        .save_model(save("image-a", "llm"))
        .expect("image a leaves the type");
    assert!(
        is_default(&settings, "image-b"),
        "the remaining image model must take the vacated seat"
    );
    assert!(
        !settings
            .models
            .iter()
            .any(|model| model.model_type == "image" && model.key == "image-a" && model.is_default),
        "the model that left the type must not keep the seat"
    );

    // LLM 默认位同理：改类型后交给另一条 LLM，而不是留在已经变成 TTS 的配置上。
    runtime
        .set_default_model("only-image")
        .expect("make the only-image LLM default");
    runtime
        .save_model(save("chat-a", "llm"))
        .expect("save chat a");
    let settings = runtime
        .save_model(save("only-image", "tts"))
        .expect("llm -> tts");
    assert!(
        settings
            .models
            .iter()
            .any(|model| model.model_type == "llm" && model.is_default),
        "the conversational default must move to another LLM"
    );
}

#[test]
fn leaving_llm_moves_the_builtin_agent_and_drops_thread_pins() {
    let _serial = serial();
    let runtime = start_isolated().expect("isolated runtime");
    runtime
        .save_model(save("chat-default", "llm"))
        .expect("chat model");
    runtime
        .save_model(save("chat-spare", "llm"))
        .expect("spare model");
    runtime
        .set_default_model("chat-default")
        .expect("make default");
    pin_builtin_agent(&runtime, "chat-default").expect("pin agent");
    let session = runtime.create_session(None).expect("create session");
    runtime
        .set_session_model(&session.id, "chat-default")
        .expect("pin model");

    let settings = runtime
        .save_model(save("chat-default", "tts"))
        .expect("llm -> tts");
    let promoted = settings
        .models
        .iter()
        .find(|model| model.model_type == "llm" && model.is_default)
        .map(|model| model.key.to_string())
        .expect("another LLM must take the default seat");
    assert_eq!(
        runtime.default_agent().expect("agent").model,
        promoted,
        "the built-in agent must follow the new default LLM"
    );
    assert_eq!(
        runtime
            .get_session_info(&session.id)
            .expect("reload session")
            .session_model_name,
        None,
        "a thread pinned to a model that left LLM must be unpinned"
    );
}
