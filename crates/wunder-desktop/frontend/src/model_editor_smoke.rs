use crate::MainWindow;
use slint::{ComponentHandle, Model, Timer, TimerMode};
use std::{
    cell::RefCell,
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

pub fn run(
    app: &MainWindow,
    directory: PathBuf,
    api: Arc<wunder_desktop::NativeDesktop>,
) -> Result<(), Box<dyn std::error::Error>> {
    let result = Rc::new(RefCell::new(None));
    let output = result.clone();
    let weak = app.as_weak();
    let timer = Timer::default();
    let started = Instant::now();
    let mut phase = 0;
    // Catalogue size before this probe adds/removes its own rows; the engine
    // may seed extra models (e.g. the virtual replay entry), so the count is
    // relative rather than a fixed one.
    let mut baseline_models = 0;
    // 运行前是否已有默认模型：全新运行时默认位是空的，新增的第一条真实配置
    // 接管它是预期行为。
    let mut had_default = false;
    timer.start(TimerMode::Repeated, Duration::from_millis(40), move || {
        let Some(app) = weak.upgrade() else { return };
        let saved = app.get_models().iter().find(|model| model.key == "extra-model");
        let checked = (|| -> Result<bool, Box<dyn std::error::Error>> {
            if started.elapsed() > Duration::from_secs(60) {
                return Err(format!("model smoke timed out in phase {phase}: {}", app.get_model_save_error()).into());
            }
            if app.get_chat_loading() || app.get_saving() || app.get_settings_loading() || app.get_agents_loading() || app.get_creating_session() || app.get_session_loading() {
                return Ok(false);
            }
            match phase {
                0 => {
                    app.set_settings_open(true);
                    app.set_settings_active_panel(1);
                    baseline_models = app.get_composer_models().row_count();
                    // 预置的「虚拟模型」占着默认位不算真实默认：第一条真实配置
                    // 接管它是预期行为。
                    had_default = app
                        .get_models()
                        .iter()
                        .any(|model| model.is_default && model.provider != "virtual_replay");
                    // 「添加模型」立即写出一条完整配置；接下来只需改名并保存。
                    app.invoke_create_model();
                    // 线程模型钉选需要一条真实会话。
                    app.invoke_new_thread();
                    phase = 1;
                }
                1 => {
                    let created = app
                        .get_models()
                        .iter()
                        .find(|model| model.key.starts_with("新模型"))
                        .map(|model| model.key.to_string());
                    let Some(created) = created else { return Ok(false) };
                    assert_state(
                        app.get_settings_model_key() == created,
                        "the added model was not selected in the editor",
                    )?;
                    // 新增配置排在列表最上面：刚点完「添加模型」不该让人滚到底部找。
                    assert_state(
                        app.get_models()
                            .iter()
                            .next()
                            .is_some_and(|model| model.key == created),
                        "the added model did not land at the top of the list",
                    )?;
                    app.set_model_key_draft("extra-model".into());
                    app.set_model_name_draft("sample-model".into());
                    app.set_model_temperature_draft("0.6".into());
                    app.invoke_save_model();
                    assert_state(app.get_saving(), "save did not begin")?;
                    phase = 2;
                }
                2 => {
                    if !saved.as_ref().is_some_and(|model| model.temperature == "0.6") { return Ok(false) }
                    if app.get_settings_model_key() != "extra-model" { return Ok(false) }
                    assert_state(
                        saved.as_ref().is_some_and(|model| model.is_default) == !had_default,
                        "a saved model took over an existing default seat",
                    )?;
                    assert_state(app.get_composer_models().iter().any(|model| model.key == "extra-model"), "new model missing from composer")?;
                    app.invoke_select_thread_model("extra-model".into());
                    // 未保存的改动不再自动落库：切到另一行会被拦下并提示保存。
                    app.set_model_temperature_draft("0.8".into());
                    let other = app
                        .get_models()
                        .iter()
                        .find(|model| model.key != "extra-model")
                        .map(|model| model.key.to_string());
                    if let Some(other) = other {
                        crate::entity_state::restore_model(&app, &other);
                        assert_state(
                            app.get_settings_model_key() == "extra-model",
                            "switching rows silently dropped the unsaved edit",
                        )?;
                        assert_state(
                            !app.get_model_save_error().is_empty(),
                            "blocked switch did not explain what to do",
                        )?;
                    }
                    app.invoke_save_model();
                    assert_state(app.get_saving(), "save did not begin")?;
                    phase = 3;
                }
                3 => {
                    if !saved.as_ref().is_some_and(|model| model.temperature == "0.8") { return Ok(false) }
                    assert_state(app.get_model_temperature_draft() == "0.8", "save acknowledgement overwrote newer input")?;
                    let session = api.get_session(app.get_active_session_id().as_str())?.0;
                    assert_state(session.session_model_name.as_deref() == Some("extra-model"), "nondefault model was not selectable for the thread")?;
                    assert_state(app.get_model_save_error().is_empty(), "successful save retained an error")?;
                    app.set_model_max_output_draft("invalid".into());
                    app.invoke_save_model();
                    phase = 4;
                }
                4 => {
                    if app.get_model_save_error().is_empty() { return Ok(false) }
                    assert_state(app.get_model_max_output_draft() == "invalid", "failed save discarded input")?;
                    app.set_model_max_output_draft("4096".into());
                    app.invoke_save_model();
                    phase = 5;
                }
                5 => {
                    if !saved.as_ref().is_some_and(|model| model.max_output == "4096") { return Ok(false) }
                    assert_state(app.get_model_save_error().is_empty(), "successful retry retained an error")?;
                    // 再添加一条：它就是后文的「默认位被删后该由谁接管」的被删方。
                    app.invoke_create_model();
                    phase = 6;
                }
                6 => {
                    let created = app
                        .get_models()
                        .iter()
                        .find(|model| model.key.starts_with("新模型"))
                        .map(|model| model.key.to_string());
                    let Some(created) = created else { return Ok(false) };
                    assert_state(
                        app.get_settings_model_key() == created,
                        "the second added model was not selected",
                    )?;
                    // 不能叫 test-model：隔离运行时本身就预置了同名的
                    // 本地模型，改名会撞上「配置名称已存在」。
                    app.set_model_key_draft("alt-model".into());
                    app.set_model_name_draft("sample-other".into());
                    app.invoke_save_model();
                    assert_state(app.get_saving(), "second model save did not begin")?;
                    phase = 7;
                }
                7 => {
                    let other = app.get_models().iter().find(|model| model.key == "alt-model");
                    if other.is_none() { return Ok(false) }
                    app.invoke_set_default_model("alt-model".into());
                    assert_state(
                        app.get_saving(),
                        &format!(
                            "set-default did not begin (unsaved {:?}, error {:?}, loading {}/{}/{})",
                            crate::model_editor::has_unsaved(&app),
                            app.get_model_save_error(),
                            app.get_saving(),
                            app.get_settings_loading(),
                            app.get_agents_loading(),
                        ),
                    )?;
                    phase = 8;
                }
                8 => {
                    let other = app.get_models().iter().find(|model| model.key == "alt-model");
                    let Some(other) = other else { return Ok(false) };
                    if !other.is_default { return Ok(false) }
                    assert_state(!saved.as_ref().is_some_and(|model| model.is_default), "old default survived the switch")?;
                    crate::entity_state::restore_model(&app, "alt-model");
                    app.invoke_delete_model("alt-model".into());
                    phase = 9;
                }
                9 => {
                    if app.get_models().iter().any(|model| model.key == "alt-model") { return Ok(false) }
                    assert_state(saved.as_ref().is_some_and(|model| model.is_default), "default was not promoted")?;
                    assert_state(app.get_composer_models().iter().any(|model| model.key == "extra-model"), "composer lost the surviving model")?;
                    assert_state(!app.get_composer_models().iter().any(|model| model.key == "alt-model"), "composer retained the deleted model")?;
                    // 改名只能在选中该行时提交。
                    crate::entity_state::restore_model(&app, "extra-model");
                    app.set_model_key_draft("renamed-extra".into());
                    app.invoke_commit_model_key();
                    phase = 10;
                }
                10 => {
                    let renamed = app.get_models().iter().find(|model| model.key == "renamed-extra");
                    if renamed.is_none() { return Ok(false) }
                    assert_state(!app.get_models().iter().any(|model| model.key == "extra-model"), "old key survived the rename")?;
                    assert_state(app.get_settings_model_key() == "renamed-extra", "editor kept the old key")?;
                    assert_state(
                        app.get_selected_model_key() == "renamed-extra",
                        &format!(
                            "composer kept the old key (selected {:?}, composer {:?})",
                            app.get_selected_model_key(),
                            app.get_composer_models()
                                .iter()
                                .map(|model| model.key.to_string())
                                .collect::<Vec<_>>()
                        ),
                    )?;
                    assert_state(renamed.as_ref().is_some_and(|model| model.is_default), "rename dropped the default badge")?;
                    let session = api.get_session(app.get_active_session_id().as_str())?.0;
                    assert_state(session.session_model_name.as_deref() == Some("renamed-extra"), "thread pin lost on rename")?;
                    // A second model makes the picker's row click meaningful:
                    // the pinned row and this one are different keys.
                    app.invoke_create_model();
                    phase = 11;
                }
                11 => {
                    let created = app
                        .get_models()
                        .iter()
                        .find(|model| model.key.starts_with("新模型"))
                        .map(|model| model.key.to_string());
                    let Some(created) = created else { return Ok(false) };
                    assert_state(
                        app.get_settings_model_key() == created,
                        "the third added model was not selected",
                    )?;
                    app.set_model_key_draft("threadless-model".into());
                    app.set_model_name_draft("sample-alt".into());
                    app.invoke_save_model();
                    assert_state(app.get_saving(), "third model save did not begin")?;
                    phase = 12;
                }
                12 => {
                    let alt = app.get_models().iter().find(|model| model.key == "threadless-model");
                    let Some(alt) = alt else { return Ok(false) };
                    assert_state(!alt.is_default, "an added model unexpectedly became the default")?;
                    // 新增后仍停在设置页：留一张编辑器截图（保存/默认/删除三个
                    // 常驻按钮与当前配置）。
                    crate::smoke::snapshot(&app, &directory.join("model-editor.png"))?;
                    // Close the settings overlay on its own tick so the next
                    // pointer press cannot land on the panel that still owns
                    // the window this frame.
                    app.set_settings_open(false);
                    phase = 13;
                }
                13 => {
                    let x = app.get_composer_model_trigger_x() + app.get_composer_model_trigger_width() / 2.0;
                    let y = app.get_composer_model_trigger_y() + app.get_composer_model_trigger_height() / 2.0;
                    crate::smoke::click(&app, x, y)?;
                    phase = 14;
                }
                14 => {
                    assert_state(app.get_composer_model_open(), "composer model trigger did not open the picker")?;
                    let menu_x = app.get_composer_model_menu_x();
                    let menu_y = app.get_composer_model_menu_y();
                    assert_state(
                        app.get_composer_model_menu_width() > 0.0
                            && app.get_composer_model_menu_height() > 0.0
                            && menu_x >= 0.0
                            && menu_y >= 0.0,
                        "model popover geometry is not usable for pointer input",
                    )?;
                    // Row geometry mirrors composer.slint: 8px popover padding
                    // above row 0 (the context readout row was removed), then
                    // 40px per row.
                    let index = app.get_composer_models().iter()
                        .position(|model| model.key == "threadless-model")
                        .ok_or("second model missing from the composer catalogue")?;
                    crate::smoke::click(&app, menu_x + 150.0, menu_y + 28.0 + 40.0 * index as f32)?;
                    phase = 15;
                }
                15 => {
                    assert_state(!app.get_composer_model_open(), "model picker stayed open after selecting a row")?;
                    let session = api.get_session(app.get_active_session_id().as_str())?.0;
                    if session.session_model_name.as_deref() != Some("threadless-model") { return Ok(false) }
                    assert_state(app.get_selected_model_key() == "threadless-model", "row click did not reach the composer label")?;
                    // Without an active thread the picker must still switch:
                    // the local agent follows the global default, so the pick
                    // lands there instead of dying silently.
                    app.set_active_session_id("".into());
                    app.set_selected_model_key("".into());
                    phase = 16;
                }
                16 => {
                    let x = app.get_composer_model_trigger_x() + app.get_composer_model_trigger_width() / 2.0;
                    let y = app.get_composer_model_trigger_y() + app.get_composer_model_trigger_height() / 2.0;
                    crate::smoke::click(&app, x, y)?;
                    phase = 17;
                }
                17 => {
                    assert_state(app.get_composer_model_open(), "threadless model trigger did not open the picker")?;
                    let menu_x = app.get_composer_model_menu_x();
                    let menu_y = app.get_composer_model_menu_y();
                    let index = app.get_composer_models().iter()
                        .position(|model| model.key == "threadless-model")
                        .ok_or("second model missing from the composer catalogue")?;
                    crate::smoke::click(&app, menu_x + 150.0, menu_y + 28.0 + 40.0 * index as f32)?;
                    phase = 18;
                }
                18 => {
                    let alt = app.get_models().iter().find(|model| model.key == "threadless-model");
                    if !alt.as_ref().is_some_and(|model| model.is_default) { return Ok(false) }
                    assert_state(app.get_selected_model_key() == "", "threadless switch left a thread pin in the label")?;
                    if app.get_selected_agent_model() != "threadless-model" { return Ok(false) }
                    crate::smoke::snapshot(&app, &directory.join("model-composer.png"))?;
                    phase = 19;
                }
                19 => {
                    // 复原：草稿有改动时按钮可用，复原回退到已保存配置。
                    app.set_settings_open(true);
                    app.set_settings_active_panel(1);
                    let before_provider = app.get_model_provider_draft().to_string();
                    assert_state(
                        before_provider == "openai_compatible",
                        &format!("provider draft started at {before_provider:?}"),
                    )?;
                    let saved_temperature = app.get_model_temperature_draft().to_string();
                    app.set_model_temperature_draft("1.23".into());
                    // 直接写属性不会走 Slint 的 changed 分发（真实输入在 UI
                    // 线程内进行），这里显式触发等价的编辑回调。
                    app.invoke_model_edited();
                    let dirty = app.get_model_draft_dirty();
                    assert_state(
                        dirty,
                        &format!(
                            "editing a draft field did not mark the editor dirty (projecting={}, key={:?}, temp={:?})",
                            app.get_model_projecting(),
                            app.get_settings_model_key(),
                            app.get_model_temperature_draft(),
                        ),
                    )?;
                    app.invoke_revert_model();
                    assert_state(
                        !app.get_model_draft_dirty()
                            && app.get_model_temperature_draft() == saved_temperature,
                        "revert did not restore the saved draft",
                    )?;
                    // 提供方切换：地址自动换成新提供方预设；切回时恢复之前
                    // 填过的地址（这里先模拟类型对齐写入的 vllm_omni 地址）。
                    app.set_model_provider_draft("vllm_omni".into());
                    app.set_model_base_url_draft("http://127.0.0.1:8000/v1".into());
                    app.set_model_provider_draft("deepseek".into());
                    app.invoke_provider_changed("vllm_omni".into(), "deepseek".into());
                    let expected = wunder_server::llm::provider_default_base_url("deepseek")
                        .unwrap_or_default();
                    assert_state(
                        app.get_model_base_url_draft() == expected,
                        &format!(
                            "provider switch left base url {:?}, expected {expected:?}",
                            app.get_model_base_url_draft()
                        ),
                    )?;
                    app.set_model_provider_draft("vllm_omni".into());
                    app.invoke_provider_changed("deepseek".into(), "vllm_omni".into());
                    assert_state(
                        app.get_model_base_url_draft() == "http://127.0.0.1:8000/v1",
                        &format!(
                            "switching back did not restore the remembered url, got {:?}",
                            app.get_model_base_url_draft()
                        ),
                    )?;
                    phase = 20;
                }
                20 => {
                    // 回调检查走完再演示图像模型：它的提供方下拉只有 vllm_omni，
                    // 基础区也会出现尺寸上限。
                    app.set_settings_open(true);
                    app.set_settings_active_panel(1);
                    app.set_model_type_draft("image".into());
                    app.set_model_provider_draft("vllm_omni".into());
                    app.set_model_base_url_draft("http://127.0.0.1:8000/v1".into());
                    phase = 21;
                }
                21 => {
                    crate::smoke::snapshot(&app, &directory.join("model-editor-image.png"))?;
                    // 删除确认框的文案：说「模型」，不是「智能体」。
                    app.set_model_delete_open(true);
                    phase = 22;
                }
                22 => {
                    crate::smoke::snapshot(&app, &directory.join("model-delete-dialog.png"))?;
                    app.set_model_delete_open(false);
                    // 前面的阶段给草稿留了未保存的类型改动，先复原再测输入校验。
                    app.invoke_revert_model();
                    phase = 23;
                }
                23 => {
                    // 有未保存改动时点「添加模型」：不能悄悄丢掉当前编辑。
                    let count = app.get_models().row_count();
                    app.set_model_temperature_draft("0.11".into());
                    app.invoke_model_edited();
                    app.invoke_create_model();
                    assert_state(
                        app.get_models().row_count() == count,
                        "an unsaved edit allowed adding another model",
                    )?;
                    assert_state(
                        !app.get_model_save_error().is_empty(),
                        "blocked add did not explain what to do",
                    )?;
                    // 有未保存改动时切换默认模型：同样先拦下要求保存。
                    app.invoke_set_default_model("renamed-extra".into());
                    assert_state(
                        !app.get_saving()
                            && !app
                                .get_models()
                                .iter()
                                .find(|model| model.key == "renamed-extra")
                                .is_some_and(|model| model.is_default),
                        "an unsaved edit allowed switching the default model",
                    )?;
                    assert_state(
                        !app.get_model_save_error().is_empty(),
                        "blocked default switch did not explain what to do",
                    )?;
                    app.invoke_revert_model();
                    // API 模式单独放在这一阶段：切换它会由界面回填工具调用
                    // 方式，和保存挤在同一 tick 会被回填覆盖。
                    app.set_model_api_mode_draft("responses".into());
                    phase = 24;
                }
                24 => {
                    // LLM 字段整组往返：同一份草稿写入所有字段，保存后逐项核对。
                    app.set_model_temperature_draft("0.35".into());
                    app.set_model_timeout_draft("77".into());
                    app.set_model_max_output_draft("8192".into());
                    app.set_model_thinking_budget_draft("2048".into());
                    app.set_model_max_rounds_draft("42".into());
                    app.set_model_max_context_draft("32768".into());
                    app.set_model_history_compaction_ratio_draft("0.42".into());
                    app.set_model_reasoning_effort_draft("minimal".into());
                    app.set_model_simulation_speed_draft("slow".into());
                    app.set_model_support_vision_draft(false);
                    app.set_model_support_hearing_draft(true);
                    app.set_model_stream_include_usage_draft(false);
                    // 手动选择的工具调用方式必须原样落库，不能被 `api_mode`
                    // 推导值覆盖（表单里这一项本来就是可改的）。
                    app.set_model_tool_call_mode_draft("tool_call".into());
                    app.set_model_subagent_enabled_draft(true);
                    app.set_model_subagent_max_draft("6".into());
                    app.set_model_token_draft("sk-smoke-token".into());
                    app.invoke_model_edited();
                    app.invoke_save_model();
                    assert_state(app.get_saving(), "field round-trip save did not begin")?;
                    phase = 25;
                }
                25 => {
                    let model = app.get_models().iter().find(|model| model.key == "threadless-model");
                    let Some(model) = model else { return Ok(false) };
                    if model.timeout_s != "77" { return Ok(false) }
                    assert_state(model.temperature == "0.35", "temperature was not persisted")?;
                    assert_state(model.max_output == "8192", "max output was not persisted")?;
                    assert_state(
                        model.thinking_token_budget == "2048",
                        "thinking budget was not persisted",
                    )?;
                    assert_state(model.max_rounds == "42", "max rounds was not persisted")?;
                    assert_state(model.max_context == "32768", "max context was not persisted")?;
                    assert_state(
                        model.history_compaction_ratio == "0.42",
                        "history compaction ratio was not persisted",
                    )?;
                    assert_state(
                        model.reasoning_effort == "minimal",
                        "reasoning effort was not persisted",
                    )?;
                    assert_state(
                        model.simulation_speed == "slow",
                        "simulation speed was not persisted",
                    )?;
                    assert_state(!model.support_vision, "vision toggle was not persisted")?;
                    assert_state(model.support_hearing, "hearing toggle was not persisted")?;
                    assert_state(
                        !model.stream_include_usage,
                        "stream usage toggle was not persisted",
                    )?;
                    assert_state(model.api_mode == "responses", "api mode was not persisted")?;
                    assert_state(
                        model.tool_call_mode == "tool_call",
                        &format!(
                            "a manual tool call mode was overwritten: {:?}",
                            model.tool_call_mode
                        ),
                    )?;
                    assert_state(model.subagent_enabled, "subagent toggle was not persisted")?;
                    assert_state(
                        model.subagent_max_concurrent == "6",
                        "subagent concurrency was not persisted",
                    )?;
                    assert_state(
                        model.has_api_key && app.get_model_token_set(),
                        "the saved secret did not project its masked state",
                    )?;
                    assert_state(
                        app.get_model_token_draft() == "sk-smoke-token",
                        "the masked secret was cleared after saving",
                    )?;
                    assert_state(
                        !app.get_model_draft_dirty(),
                        "a successful save left the editor dirty",
                    )?;
                    crate::smoke::snapshot(&app, &directory.join("model-secret-saved.png"))?;
                    app.invoke_revert_model();
                    assert_state(
                        app.get_model_token_draft().is_empty() && app.get_model_token_set(),
                        "reloading did not show the saved-secret placeholder state",
                    )?;
                    let revealed = app.invoke_reveal_model_token();
                    assert_state(
                        revealed == "sk-smoke-token",
                        "the eye callback did not return the stored secret",
                    )?;
                    app.set_model_token_draft(revealed);
                    app.invoke_model_edited();
                    assert_state(
                        !app.get_model_draft_dirty(),
                        "revealing the stored secret marked the editor dirty",
                    )?;
                    // 必填项缺失、保留前缀、非法子智能体上限都必须拒绝保存，
                    // 既不落库也不丢用户输入。
                    let count = app.get_models().row_count();
                    app.set_model_key_draft("".into());
                    app.invoke_save_model();
                    assert_state(
                        app.get_model_save_error().contains("补全"),
                        &format!(
                            "an empty model key was not explained: {:?}",
                            app.get_model_save_error()
                        ),
                    )?;
                    assert_state(
                        app.get_models().row_count() == count,
                        "an empty key created a model row",
                    )?;
                    app.set_model_key_draft("threadless-model".into());
                    app.set_model_name_draft("".into());
                    app.invoke_save_model();
                    assert_state(
                        app.get_model_save_error().contains("补全"),
                        "an empty model name was accepted",
                    )?;
                    assert_state(
                        app.get_models()
                            .iter()
                            .find(|model| model.key == "threadless-model")
                            .is_some_and(|model| model.model == "sample-alt"),
                        "an empty model name overwrote the stored name",
                    )?;
                    app.set_model_name_draft("sample-alt".into());
                    // `cloud/` 是云端投影条目的保留前缀，本地配置不能占用。
                    app.set_model_key_draft("cloud/local-model".into());
                    app.invoke_save_model();
                    assert_state(
                        app.get_model_save_error().contains("cloud/"),
                        &format!(
                            "a reserved cloud key was not explained: {:?}",
                            app.get_model_save_error()
                        ),
                    )?;
                    assert_state(
                        app.get_models().row_count() == count
                            && !app
                                .get_models()
                                .iter()
                                .any(|model| model.key == "cloud/local-model"),
                        "a reserved cloud key created a model row",
                    )?;
                    // 子智能体上限只接受 1–64 的整数。
                    app.set_model_key_draft("threadless-model".into());
                    app.set_model_subagent_max_draft("0".into());
                    app.invoke_save_model();
                    assert_state(
                        app.get_model_save_error().contains("1–64"),
                        &format!(
                            "an invalid subagent limit was not explained: {:?}",
                            app.get_model_save_error()
                        ),
                    )?;
                    app.set_model_subagent_max_draft("6".into());
                    app.invoke_revert_model();
                    phase = 26;
                }
                26 => {
                    // 重名：保存必须失败且保留用户输入，不能覆盖已有配置。
                    // 引擎校验是异步的，下一阶段再读结果。
                    app.set_model_key_draft("renamed-extra".into());
                    app.invoke_save_model();
                    assert_state(app.get_saving(), "duplicate key save did not begin")?;
                    phase = 27;
                }
                27 => {
                    assert_state(
                        app.get_model_save_error().contains("已存在"),
                        &format!(
                            "duplicate key was not rejected: {:?}",
                            app.get_model_save_error()
                        ),
                    )?;
                    assert_state(
                        app.get_model_key_draft() == "renamed-extra",
                        "failed duplicate save discarded the typed key",
                    )?;
                    app.invoke_revert_model();
                    // 数值越界：保存必须失败并保留输入。
                    app.set_model_temperature_draft("3.0".into());
                    app.invoke_save_model();
                    assert_state(app.get_saving(), "out-of-range temperature save did not begin")?;
                    phase = 28;
                }
                28 => {
                    assert_state(
                        !app.get_model_save_error().is_empty(),
                        "an out-of-range temperature was accepted",
                    )?;
                    assert_state(
                        app.get_model_temperature_draft() == "3.0",
                        "failed validation discarded the typed value",
                    )?;
                    app.invoke_revert_model();
                    app.set_model_max_context_draft("0".into());
                    app.invoke_save_model();
                    assert_state(app.get_saving(), "zero context window save did not begin")?;
                    phase = 29;
                }
                29 => {
                    assert_state(
                        !app.get_model_save_error().is_empty(),
                        "a zero context window was accepted",
                    )?;
                    app.invoke_revert_model();
                    // 准备一条非默认模型做各类型专属字段的往返。
                    app.invoke_create_model();
                    phase = 30;
                }
                30 => {
                    // 新增的配置已自动选中；直接把它改名成固定标识。
                    if !app.get_settings_model_key().starts_with("新模型") {
                        return Ok(false);
                    }
                    app.set_model_key_draft("image-model".into());
                    app.set_model_name_draft("sample-image".into());
                    app.invoke_save_model();
                    assert_state(app.get_saving(), "typed model save did not begin")?;
                    phase = 31;
                }
                31 => {
                    if !app.get_models().iter().any(|model| model.key == "image-model") {
                        return Ok(false)
                    }
                    app.set_model_type_draft("image".into());
                    app.set_model_provider_draft("vllm_omni".into());
                    app.set_model_base_url_draft("http://127.0.0.1:8000/v1".into());
                    app.set_model_image_default_size_draft("512x512".into());
                    app.set_model_image_max_size_draft("1024x1024".into());
                    app.set_model_image_format_draft("webp".into());
                    app.set_model_image_steps_draft("12".into());
                    app.set_model_image_guidance_draft("3.5".into());
                    app.set_model_image_negative_draft("blurry".into());
                    app.invoke_save_model();
                    assert_state(app.get_saving(), "image model save did not begin")?;
                    phase = 32;
                }
                32 => {
                    let model = app.get_models().iter().find(|model| model.key == "image-model");
                    let Some(model) = model else { return Ok(false) };
                    if model.image_steps != "12" { return Ok(false) }
                    assert_state(model.model_type == "image", "image type was not persisted")?;
                    assert_state(
                        model.image_default_size == "512x512",
                        "image default size was not persisted",
                    )?;
                    assert_state(
                        model.image_max_size == "1024x1024",
                        "image max size was not persisted",
                    )?;
                    assert_state(
                        model.image_output_format == "webp",
                        "image output format was not persisted",
                    )?;
                    assert_state(
                        model.image_guidance_scale == "3.5",
                        "image guidance was not persisted",
                    )?;
                    assert_state(
                        model.image_negative_prompt == "blurry",
                        "image negative prompt was not persisted",
                    )?;
                    app.set_model_type_draft("video".into());
                    app.set_model_video_size_draft("640x480".into());
                    app.set_model_video_seconds_draft("2".into());
                    app.set_model_video_fps_draft("8".into());
                    app.set_model_video_num_frames_draft("16".into());
                    app.set_model_video_negative_draft("none".into());
                    app.set_model_video_steps_draft("6".into());
                    app.set_model_video_guidance_scale_draft("1.5".into());
                    app.set_model_video_guidance_scale_2_draft("2.5".into());
                    app.set_model_video_boundary_ratio_draft("0.5".into());
                    app.set_model_video_flow_shift_draft("3".into());
                    app.set_model_video_frame_interpolation_draft(true);
                    app.set_model_video_sync_mode_draft(true);
                    app.invoke_save_model();
                    assert_state(app.get_saving(), "video model save did not begin")?;
                    phase = 33;
                }
                33 => {
                    let model = app.get_models().iter().find(|model| model.key == "image-model");
                    let Some(model) = model else { return Ok(false) };
                    if model.video_steps != "6" { return Ok(false) }
                    assert_state(model.model_type == "video", "video type was not persisted")?;
                    assert_state(model.video_size == "640x480", "video size was not persisted")?;
                    assert_state(model.video_seconds == "2", "video seconds were not persisted")?;
                    assert_state(model.video_fps == "8", "video fps was not persisted")?;
                    assert_state(
                        model.video_num_frames == "16",
                        "video frame count was not persisted",
                    )?;
                    assert_state(
                        model.video_negative_prompt == "none",
                        "video negative prompt was not persisted",
                    )?;
                    assert_state(
                        model.video_guidance_scale == "1.5",
                        "video guidance was not persisted",
                    )?;
                    assert_state(
                        model.video_guidance_scale_2 == "2.5",
                        "video guidance 2 was not persisted",
                    )?;
                    assert_state(
                        model.video_boundary_ratio == "0.5",
                        "video boundary ratio was not persisted",
                    )?;
                    assert_state(
                        model.video_flow_shift == "3",
                        "video flow shift was not persisted",
                    )?;
                    assert_state(
                        model.video_frame_interpolation,
                        "video frame interpolation was not persisted",
                    )?;
                    assert_state(model.video_sync_mode, "video sync mode was not persisted")?;
                    app.set_model_type_draft("tts".into());
                    app.set_model_provider_draft("openai".into());
                    app.set_model_base_url_draft("https://api.openai.com/v1".into());
                    app.set_model_tts_voice_draft("alloy".into());
                    app.set_model_tts_format_draft("mp3".into());
                    app.set_model_tts_speed_draft("1.2".into());
                    app.set_model_tts_instructions_draft("calm".into());
                    app.invoke_save_model();
                    assert_state(app.get_saving(), "tts model save did not begin")?;
                    phase = 34;
                }
                34 => {
                    let model = app.get_models().iter().find(|model| model.key == "image-model");
                    let Some(model) = model else { return Ok(false) };
                    if model.tts_voice != "alloy" { return Ok(false) }
                    assert_state(model.model_type == "tts", "tts type was not persisted")?;
                    assert_state(
                        model.tts_response_format == "mp3",
                        "tts format was not persisted",
                    )?;
                    assert_state(model.tts_speed == "1.2", "tts speed was not persisted")?;
                    assert_state(
                        model.tts_instructions == "calm",
                        "tts instructions were not persisted",
                    )?;
                    app.set_model_type_draft("asr".into());
                    app.set_model_provider_draft("openai".into());
                    app.set_model_asr_language_draft("zh".into());
                    app.set_model_asr_format_draft("verbose_json".into());
                    app.set_model_asr_temperature_draft("0.1".into());
                    app.set_model_asr_prompt_draft("hello".into());
                    app.invoke_save_model();
                    assert_state(app.get_saving(), "asr model save did not begin")?;
                    phase = 35;
                }
                35 => {
                    let model = app.get_models().iter().find(|model| model.key == "image-model");
                    let Some(model) = model else { return Ok(false) };
                    if model.asr_language != "zh" { return Ok(false) }
                    assert_state(model.model_type == "asr", "asr type was not persisted")?;
                    assert_state(
                        model.asr_response_format == "verbose_json",
                        "asr format was not persisted",
                    )?;
                    assert_state(
                        model.asr_temperature == "0.1",
                        "asr temperature was not persisted",
                    )?;
                    assert_state(model.asr_prompt == "hello", "asr prompt was not persisted")?;
                    // 删除正在编辑且有未保存改动的模型：删除优先，草稿随之丢弃。
                    crate::entity_state::restore_model(&app, "image-model");
                    app.set_model_temperature_draft("1.9".into());
                    app.invoke_model_edited();
                    app.invoke_delete_model("image-model".into());
                    phase = 36;
                }
                36 => {
                    if app.get_models().iter().any(|model| model.key == "image-model") {
                        return Ok(false)
                    }
                    assert_state(
                        app.get_settings_model_key() != "image-model",
                        "deleted model stayed in the editor",
                    )?;
                    assert_state(
                        app.get_model_save_error().is_empty(),
                        &format!(
                            "deleting a dirty model left an error: {:?}",
                            app.get_model_save_error()
                        ),
                    )?;
                    // 候选排序：选中预置的本地模型（地址指向冒烟里的 mock
                    // 服务），真实探测一次名称候选。
                    crate::entity_state::restore_model(&app, "test-model");
                    phase = 37;
                }
                37 => {
                    if app.get_settings_model_key() != "test-model" {
                        return Ok(false)
                    }
                    app.invoke_probe_model_candidates();
                    phase = 38;
                }
                38 => {
                    let options = app.get_model_candidate_options();
                    let upstream = options
                        .iter()
                        .map(|option| option.to_string())
                        .collect::<Vec<_>>();
                    if upstream.is_empty() {
                        // 探测在后台线程跑；失败原因写在状态栏。
                        assert_state(
                            !app.get_status().contains("无法获取模型候选"),
                            &format!("candidate probe failed: {}", app.get_status()),
                        )?;
                        return Ok(false);
                    }
                    assert_state(
                        upstream.iter().any(|option| option == "zeta-large"),
                        &format!("remote candidates missing from the probe: {upstream:?}"),
                    )?;
                    // 输入等价：名称草稿变化后触发同一个排序回调（真实打字由
                    // Slint 的 changed 处理器调用它）。
                    app.set_model_name_draft("zeta".into());
                    app.invoke_rank_model_candidates();
                    let ranked = app
                        .get_model_candidate_options()
                        .iter()
                        .map(|option| option.to_string())
                        .collect::<Vec<_>>();
                    assert_state(
                        ranked.first().is_some_and(|option| option == "zeta-large"),
                        &format!("a matching candidate did not move to the front: {ranked:?}"),
                    )?;
                    assert_state(
                        ranked.len() == upstream.len(),
                        "candidate ranking dropped options",
                    )?;
                    // 清空输入后恢复上游原顺序。
                    app.set_model_name_draft("".into());
                    app.invoke_rank_model_candidates();
                    let restored = app
                        .get_model_candidate_options()
                        .iter()
                        .map(|option| option.to_string())
                        .collect::<Vec<_>>();
                    assert_state(
                        restored == upstream,
                        &format!(
                            "clearing the input did not restore the probe order: {restored:?}"
                        ),
                    )?;
                    app.set_model_name_draft("test-model".into());
                    return Ok(true);
                }
                _ => unreachable!(),
            }
            Ok(false)
        })();
        if matches!(checked, Ok(false)) { return; }
        let report = match &checked {
            Ok(_) => "PASS: model add-persists/catalogue/unsaved-guard/validation/required-fields/reserved-key/subagent-limit/default-promotion/rename/picker-click/threadless-default/revert/provider-url/field-roundtrip/typed-fields/type-default-move/delete-dirty/candidate-rank\n".to_owned(),
            Err(error) => format!("FAIL: {error}\n"),
        };
        *output.borrow_mut() = Some(std::fs::write(directory.join("smoke.txt"), report)
            .map_err(|error| error.to_string())
            .and(checked.map(|_| ()).map_err(|error| error.to_string())));        let _ = slint::quit_event_loop();
    });
    app.run()?;
    timer.stop();
    result
        .borrow_mut()
        .take()
        .ok_or("model smoke did not run")??;
    Ok(())
}

fn assert_state(condition: bool, message: &str) -> Result<(), Box<dyn std::error::Error>> {
    crate::native_smoke::ensure(condition, message)
}
