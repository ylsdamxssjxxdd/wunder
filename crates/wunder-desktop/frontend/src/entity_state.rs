//! Shared view projections for live data and the in-memory preview.
use crate::{AgentCard, MainWindow, ModelCard};
use slint::{ComponentHandle, Model};

/// The editor drafts projected onto a card. The key is kept exactly as typed
/// (empty included): silently falling back to the stored key would let a save
/// with a cleared name succeed against the old entry without telling anyone.
pub(crate) fn draft_model_card(app: &MainWindow) -> ModelCard {
    let key = app.get_model_key_draft().trim().to_string();
    let provider = app.get_model_provider_draft();
    let base_url = app.get_model_base_url_draft();
    let model = app.get_model_name_draft();
    ModelCard {
        key: key.into(),
        provider: provider.clone(),
        // 草稿也立刻换图标：通用接入按 base_url / 模型名补成真实厂商。
        vendor: wunder_server::stable_core::model_vendor::resolve_vendor(
            Some(provider.as_str()),
            Some(base_url.as_str()),
            Some(model.as_str()),
        )
        .into(),
        model,
        base_url,
        model_type: app.get_model_type_draft(),
        is_default: false,
        is_cloud: false,
        temperature: app.get_model_temperature_draft(),
        timeout_s: app.get_model_timeout_draft(),
        max_output: app.get_model_max_output_draft(),
        thinking_token_budget: app.get_model_thinking_budget_draft(),
        max_rounds: app.get_model_max_rounds_draft(),
        max_context: app.get_model_max_context_draft(),
        history_compaction_ratio: app.get_model_history_compaction_ratio_draft(),
        reasoning_effort: app.get_model_reasoning_effort_draft(),
        simulation_speed: app.get_model_simulation_speed_draft(),
        support_vision: app.get_model_support_vision_draft(),
        support_hearing: app.get_model_support_hearing_draft(),
        stream_include_usage: app.get_model_stream_include_usage_draft(),
        api_mode: app.get_model_api_mode_draft(),
        // 工具调用方式以草稿里的选择为准：`api_mode` 只负责在切换时给出
        // 默认值，用户之后手动选的 `tool_call` / `freeform_call` 不能被
        // 保存时又按 `api_mode` 覆盖掉。
        tool_call_mode: app.get_model_tool_call_mode_draft(),
        tts_voice: app.get_model_tts_voice_draft(),
        tts_response_format: app.get_model_tts_format_draft(),
        tts_speed: app.get_model_tts_speed_draft(),
        tts_instructions: app.get_model_tts_instructions_draft(),
        asr_language: app.get_model_asr_language_draft(),
        asr_response_format: app.get_model_asr_format_draft(),
        asr_temperature: app.get_model_asr_temperature_draft(),
        asr_prompt: app.get_model_asr_prompt_draft(),
        image_default_size: app.get_model_image_default_size_draft(),
        image_max_size: app.get_model_image_max_size_draft(),
        image_output_format: app.get_model_image_format_draft(),
        image_steps: app.get_model_image_steps_draft(),
        image_guidance_scale: app.get_model_image_guidance_draft(),
        image_negative_prompt: app.get_model_image_negative_draft(),
        video_size: app.get_model_video_size_draft(),
        video_seconds: app.get_model_video_seconds_draft(),
        video_fps: app.get_model_video_fps_draft(),
        video_num_frames: app.get_model_video_num_frames_draft(),
        video_negative_prompt: app.get_model_video_negative_draft(),
        video_steps: app.get_model_video_steps_draft(),
        video_guidance_scale: app.get_model_video_guidance_scale_draft(),
        video_guidance_scale_2: app.get_model_video_guidance_scale_2_draft(),
        video_boundary_ratio: app.get_model_video_boundary_ratio_draft(),
        video_flow_shift: app.get_model_video_flow_shift_draft(),
        video_frame_interpolation: app.get_model_video_frame_interpolation_draft(),
        video_sync_mode: app.get_model_video_sync_mode_draft(),
        subagent_enabled: app.get_model_subagent_enabled_draft(),
        subagent_max_concurrent: app.get_model_subagent_max_draft(),
        ..Default::default()
    }
}

pub fn bind_selection(app: &MainWindow) {
    let weak = app.as_weak();
    app.on_select_agent(move |index| {
        let Some(app) = weak.upgrade() else { return };
        if app.get_saving() {
            return;
        }
        // Re-applying the loaded agent (post-save/refresh projection) keeps
        // the editor clean baseline; switching agents with pending edits asks
        // before discarding, mirroring the web settings panel.
        if index != app.get_selected_agent() && app.get_agent_dirty() {
            crate::agent_editor::request_leave(
                &app,
                crate::agent_editor::LeaveAction::SelectAgent(index),
            );
            return;
        }
        let Some(agent) = usize::try_from(index)
            .ok()
            .and_then(|i| app.get_agents().row_data(i))
        else {
            return;
        };
        app.set_selected_agent(index);
        apply_agent(&app, agent);
        app.set_expert_archive_page(0);
        app.set_expert_category("全部标签".into());
        app.set_expert_query("".into());
        app.set_expert_date("".into());
        app.set_expert_memories(slint::ModelRc::default());
        app.set_expert_archives(slint::ModelRc::default());
        app.set_memory_editor_open(false);
        app.invoke_refresh_expert();
    });
    let weak = app.as_weak();
    app.on_select_model(move |index| {
        let Some(app) = weak.upgrade() else { return };
        let Some(model) = usize::try_from(index)
            .ok()
            .and_then(|i| app.get_models().row_data(i))
        else {
            return;
        };
        if !app.get_model_projecting() && model.key == app.get_settings_model_key() {
            return;
        }
        if !app.get_model_projecting()
            && crate::model_editor::defer_selection(&app, model.key.to_string())
        {
            return;
        }
        app.set_selected_model(index);
        apply_model(&app, model);
    });
}

pub fn restore_agent(app: &MainWindow, id: &str) {
    let index = app.get_agents().iter().position(|agent| agent.id == id);
    if app.get_agents().row_count() > 0 {
        app.invoke_select_agent(index.unwrap_or(0) as i32);
    } else {
        app.set_selected_agent(-1);
        apply_agent(app, AgentCard::default());
    }
}

/// The complete template for a new model. The catalogue card and its editor
/// draft are both projected from this value, so an earlier model selection
/// cannot leak its provider or parameters into a new card.
pub(crate) fn new_model_card(key: String) -> ModelCard {
    let capability = crate::model_subagent::SubagentCapability::default();
    ModelCard {
        key: key.into(),
        provider: "openai_compatible".into(),
        vendor: "openai_compatible".into(),
        model: "".into(),
        base_url: "".into(),
        model_type: "llm".into(),
        is_default: false,
        is_cloud: false,
        temperature: "0.7".into(),
        timeout_s: "120".into(),
        max_output: "32768".into(),
        thinking_token_budget: "32768".into(),
        max_rounds: "1000".into(),
        max_context: "262144".into(),
        history_compaction_ratio: "0.9".into(),
        reasoning_effort: "".into(),
        simulation_speed: "fast".into(),
        support_vision: true,
        support_hearing: false,
        stream_include_usage: true,
        api_mode: "chat_completions".into(),
        tool_call_mode: "function_call".into(),
        tts_voice: "".into(),
        tts_response_format: "".into(),
        tts_speed: "1".into(),
        tts_instructions: "".into(),
        asr_language: "".into(),
        asr_response_format: "".into(),
        asr_temperature: "0".into(),
        asr_prompt: "".into(),
        image_default_size: "".into(),
        image_max_size: "1440x1440".into(),
        image_output_format: "".into(),
        image_steps: "30".into(),
        image_guidance_scale: "7.5".into(),
        image_negative_prompt: "".into(),
        video_size: "".into(),
        video_seconds: "4".into(),
        video_fps: "24".into(),
        video_num_frames: "".into(),
        video_negative_prompt: "".into(),
        video_steps: "".into(),
        video_guidance_scale: "".into(),
        video_guidance_scale_2: "".into(),
        video_boundary_ratio: "".into(),
        video_flow_shift: "".into(),
        video_frame_interpolation: false,
        video_sync_mode: false,
        // 新模型的能力组从「未启用默认子智能体 / 4」起步，与旧模型的读取
        // 回落值一致，用户可以在高级设置里改。
        subagent_enabled: capability.enabled,
        subagent_max_concurrent: capability.max_text().into(),
        ..Default::default()
    }
}

fn tool_call_mode_for_api_mode(api_mode: &str) -> String {
    if api_mode.trim().eq_ignore_ascii_case("responses") {
        "freeform_call".into()
    } else {
        "function_call".into()
    }
}

pub fn restore_model(app: &MainWindow, key: &str) {
    let index = app.get_models().iter().position(|model| model.key == key);
    if app.get_models().row_count() > 0 {
        app.invoke_select_model(index.unwrap_or(0) as i32);
    } else {
        app.set_selected_model(-1);
        apply_model(app, ModelCard::default());
    }
}

/// 放弃草稿里的未保存修改，恢复成当前选中模型已落库的配置。
pub(crate) fn revert_model_draft(app: &MainWindow) {
    let key = app.get_settings_model_key().to_string();
    let Some(model) = app.get_models().iter().find(|model| model.key == key) else {
        return;
    };
    apply_model(app, model);
}

/// Project an agent record over the editor drafts. Equal-value writes are
/// no-ops for Slint, so re-applying the saved record after a live-save never
/// repaints the form; only genuinely normalized fields update. The callers
/// are `select-agent` and the save handler's in-place projection.
pub(crate) fn apply_agent(app: &MainWindow, agent: AgentCard) {
    app.set_selected_agent_name(agent.name);
    app.set_selected_agent_description(agent.description);
    app.set_selected_agent_model(agent.model);
    app.set_selected_agent_system_prompt(agent.system_prompt);
    app.set_selected_agent_status(agent.status);
    app.set_selected_agent_icon_config(agent.icon_config.clone());
    app.set_selected_agent_tool_names(agent.tool_names);
    app.set_selected_agent_preset_questions(agent.preset_questions);
    app.set_selected_agent_approval_mode(agent.approval_mode);
    app.set_selected_agent_preview_skill(agent.preview_skill);
    app.set_selected_agent_silent(agent.silent);
    app.set_selected_agent_prefer_mother(agent.prefer_mother);
    sync_tool_selection(app);
    crate::agent_editor::refresh_agent_snapshot(app);
}

pub(crate) fn sync_tool_selection(app: &MainWindow) {
    let selected = app
        .get_selected_agent_tool_names()
        .iter()
        .map(|name| name.to_string())
        .collect::<std::collections::HashSet<_>>();
    let tools = app.get_tools();
    for index in 0..tools.row_count() {
        if let Some(mut tool) = tools.row_data(index) {
            let enabled = selected.contains(tool.name.as_str());
            if tool.enabled != enabled {
                tool.enabled = enabled;
                tools.set_row_data(index, tool);
            }
        }
    }
    crate::expert_ui::sync_tool_group_selection(app);
}

fn apply_model(app: &MainWindow, model: ModelCard) {
    let projecting = app.get_model_projecting();
    app.set_model_projecting(true);
    app.set_selected_model_card(model.clone());
    app.set_settings_model_key(model.key.clone());
    app.set_settings_model_provider(model.provider.clone());
    app.set_settings_model_name(model.model.clone());
    app.set_settings_model_base_url(model.base_url.clone());
    app.set_settings_model_type(model.model_type.clone());
    app.set_settings_model_is_default(model.is_default);
    // The settings page edits the selected model in place, so every selection
    // projects straight into the editor drafts. The stored secret is read only
    // when the user asks to reveal it; an empty field keeps it on save.
    app.set_model_key_draft(model.key.clone());
    app.set_model_provider_draft(model.provider.clone());
    crate::native_pages::seed_model_provider_cache(
        model.key.as_str(),
        model.provider.as_str(),
        model.base_url.as_str(),
    );
    crate::native_pages::clear_model_candidates(app);
    crate::native_pages::clear_model_voice_options(app);
    app.set_model_name_draft(model.model.clone());
    app.set_model_base_url_draft(model.base_url.clone());
    app.set_model_token_draft("".into());
    app.set_model_token_set(model.has_api_key);
    app.set_model_type_draft(model.model_type.clone());
    app.set_model_temperature_draft(model.temperature.clone());
    app.set_model_timeout_draft(model.timeout_s.clone());
    app.set_model_max_output_draft(model.max_output.clone());
    app.set_model_thinking_budget_draft(model.thinking_token_budget.clone());
    app.set_model_max_rounds_draft(model.max_rounds.clone());
    app.set_model_max_context_draft(model.max_context.clone());
    app.set_model_history_compaction_ratio_draft(model.history_compaction_ratio.clone());
    app.set_model_reasoning_effort_draft(model.reasoning_effort.clone());
    app.set_model_simulation_speed_draft(model.simulation_speed.clone());
    app.set_model_support_vision_draft(model.support_vision);
    app.set_model_support_hearing_draft(model.support_hearing);
    app.set_model_stream_include_usage_draft(model.stream_include_usage);
    app.set_model_api_mode_draft(model.api_mode.clone());
    // 旧配置可能没存过工具调用方式，这时才按 `api_mode` 推导默认值；存过就
    // 原样回显，否则用户打开一次表单再保存就会悄悄丢掉手动选择。
    app.set_model_tool_call_mode_draft(if model.tool_call_mode.trim().is_empty() {
        tool_call_mode_for_api_mode(&model.api_mode).into()
    } else {
        model.tool_call_mode.clone()
    });
    app.set_model_tts_voice_draft(model.tts_voice.clone());
    app.set_model_tts_format_draft(model.tts_response_format.clone());
    app.set_model_tts_speed_draft(model.tts_speed.clone());
    app.set_model_tts_instructions_draft(model.tts_instructions.clone());
    app.set_model_asr_language_draft(model.asr_language.clone());
    app.set_model_asr_format_draft(model.asr_response_format.clone());
    app.set_model_asr_temperature_draft(model.asr_temperature.clone());
    app.set_model_asr_prompt_draft(model.asr_prompt.clone());
    app.set_model_image_default_size_draft(model.image_default_size.clone());
    app.set_model_image_max_size_draft(model.image_max_size.clone());
    app.set_model_image_format_draft(model.image_output_format.clone());
    app.set_model_image_steps_draft(model.image_steps.clone());
    app.set_model_image_guidance_draft(model.image_guidance_scale.clone());
    app.set_model_image_negative_draft(model.image_negative_prompt.clone());
    app.set_model_video_size_draft(model.video_size.clone());
    app.set_model_video_seconds_draft(model.video_seconds.clone());
    app.set_model_video_fps_draft(model.video_fps.clone());
    app.set_model_video_num_frames_draft(model.video_num_frames.clone());
    app.set_model_video_negative_draft(model.video_negative_prompt.clone());
    app.set_model_video_steps_draft(model.video_steps.clone());
    app.set_model_video_guidance_scale_draft(model.video_guidance_scale.clone());
    app.set_model_video_guidance_scale_2_draft(model.video_guidance_scale_2.clone());
    app.set_model_video_boundary_ratio_draft(model.video_boundary_ratio.clone());
    app.set_model_video_flow_shift_draft(model.video_flow_shift.clone());
    app.set_model_video_frame_interpolation_draft(model.video_frame_interpolation);
    app.set_model_video_sync_mode_draft(model.video_sync_mode);
    // 子智能体能力组：旧模型（存储里没有这一块）按「未启用 / 4」补齐，编辑器
    // 里总能看到一个合法的上限值；校验结论紧接着刷新，避免切换模型后仍挂着
    // 上一行的错误提示。
    let subagent = crate::model_subagent::SubagentCapability::from_record(
        model.subagent_enabled,
        model.subagent_max_concurrent.as_str(),
    );
    app.set_model_subagent_enabled_draft(subagent.enabled);
    app.set_model_subagent_max_draft(subagent.max_text().into());
    crate::model_subagent::sync_error(app);
    crate::model_editor::rebase(app);
    app.set_model_projecting(projecting);
    // Settings selection is intentionally separate from the composer's
    // per-thread model override. Opening a model row must not switch the
    // model shown below the composer.
}

#[cfg(test)]
mod tests {
    use super::new_model_card;

    #[test]
    fn new_model_card_uses_editor_defaults() {
        let card = new_model_card("新模型".into());
        assert_eq!(card.provider.as_str(), "openai_compatible");
        assert_eq!(card.model_type.as_str(), "llm");
        assert_eq!(card.tool_call_mode.as_str(), "function_call");
        assert_eq!(card.temperature.as_str(), "0.7");
        assert_eq!(card.timeout_s.as_str(), "120");
        assert_eq!(card.max_output.as_str(), "32768");
        assert_eq!(card.thinking_token_budget.as_str(), "32768");
        assert_eq!(card.max_rounds.as_str(), "1000");
        assert_eq!(card.max_context.as_str(), "262144");
        assert_eq!(card.history_compaction_ratio.as_str(), "0.9");
        assert_eq!(card.simulation_speed.as_str(), "fast");
        assert_eq!(card.tts_speed.as_str(), "1");
        assert_eq!(card.asr_temperature.as_str(), "0");
        assert_eq!(card.image_steps.as_str(), "30");
        assert_eq!(card.image_max_size.as_str(), "1440x1440");
        assert_eq!(card.image_guidance_scale.as_str(), "7.5");
        assert_eq!(card.video_seconds.as_str(), "4");
        assert_eq!(card.video_fps.as_str(), "24");
        assert!(card.stream_include_usage);
        assert!(card.support_vision);
        assert!(!card.support_hearing);
        // 子智能体能力组：新模型从「未启用默认子智能体 / 4」起步。
        assert!(!card.subagent_enabled);
        assert_eq!(card.subagent_max_concurrent.as_str(), "4");
    }
}
