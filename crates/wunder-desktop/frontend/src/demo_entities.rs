//! Entity actions in preview mode never persist configuration or credentials.
use crate::{LocalBackupRow, MainWindow, ModelCard};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::{cell::RefCell, rc::Rc};

thread_local! {
    /// The preview's model catalogue; the composer's picker renders exactly
    /// this list, mirroring the native shell's single-source projection.
    static DEMO_MODELS: Rc<RefCell<Vec<ModelCard>>> = Rc::new(RefCell::new(Vec::new()));
}

/// Models the preview starts with. Names stay generic on purpose: fixtures must
/// not carry a real provider, endpoint or credential.
fn seed_models() -> Vec<ModelCard> {
    vec![
        ModelCard {
            key: "demo-local".into(),
            provider: "本地".into(),
            vendor: "openai_compatible".into(),
            model: "演示模型·本地".into(),
            base_url: "".into(),
            model_type: "llm".into(),
            is_default: true,
            max_context: "32768".into(),
            ..Default::default()
        },
        ModelCard {
            key: "demo-remote".into(),
            provider: "远端".into(),
            vendor: "openai_compatible".into(),
            model: "演示模型·远端".into(),
            base_url: "".into(),
            model_type: "llm".into(),
            is_default: false,
            max_context: "131072".into(),
            ..Default::default()
        },
        ModelCard {
            key: "demo-voice".into(),
            provider: "本地".into(),
            vendor: "openai_compatible".into(),
            model: "演示语音·转写".into(),
            base_url: "".into(),
            model_type: "asr".into(),
            is_default: false,
            ..Default::default()
        },
    ]
}

/// Projects the catalogue and mirrors its size for the picker's "empty list"
/// versus "nothing configured" distinction.
fn project_models(app: &MainWindow) {
    DEMO_MODELS.with(|models| {
        let models = models.borrow();
        let selectable = models
            .iter()
            .filter(|model| model.model_type == "llm" && !model.model.is_empty())
            .cloned()
            .collect::<Vec<_>>();
        app.set_model_catalogue_count(selectable.len() as i32);
        app.set_composer_models(ModelRc::new(VecModel::from(selectable)));
        app.set_models(ModelRc::new(VecModel::from(models.clone())));
    });
}

/// Replaces the preview catalogue; the model editor and the delete action both
/// go through here so the picker never sees a stale list.
fn store_models(app: &MainWindow, models: Vec<ModelCard>) {
    DEMO_MODELS.with(|slot| *slot.borrow_mut() = models);
    project_models(app);
}

/// The personal build ships exactly one built-in agent. The preview seeds the
/// same shape so the settings category and the shell contract both have
/// something real to render; nothing here is persisted.
fn seed_agent() -> crate::AgentCard {
    crate::AgentCard {
        id: "demo-default".into(),
        name: "内置智能体".into(),
        description: "本地演示用内置智能体".into(),
        model: "演示模型·本地".into(),
        system_prompt: "演示用系统提示词：线程首次确定后保持冻结。".into(),
        status: "ready".into(),
        approval_mode: "full_auto".into(),
        ..Default::default()
    }
}

pub fn install(app: &MainWindow) {
    let weak = app.as_weak();
    app.on_model_edited(move || {
        let Some(app) = weak.upgrade() else { return };
        // 与真实后端同一条规则：模型配置只在显式保存时落库，
        // 输入过程中只清掉上一次的错误提示。
        app.set_model_save_error("".into());
    });
    crate::entity_state::bind_selection(app);
    app.set_agents(ModelRc::new(VecModel::from(vec![seed_agent()])));
    app.set_selected_agent(0);
    crate::entity_state::restore_agent(app, "");
    store_models(app, seed_models());
    crate::entity_state::restore_model(app, "demo-local");
    app.set_workspace_root("本地演示".into());
    app.set_runtime_language("zh-CN".into());
    // 数据与恢复页的演示数据：三份归档 + 一段崩溃日志，刷新按钮在演示里
    // 不读真实目录（由 demo 的 refresh 回调覆盖），布局照旧可核对。
    app.set_data_backups(ModelRc::new(VecModel::from(vec![
        LocalBackupRow {
            path: "/home/user/.wunder/backups/wunder-backup-1763694000000.zip".into(),
            name: "今天 09:41".into(),
            detail: "1.2 MB · wunder-backup-1763694000000.zip".into(),
        },
        LocalBackupRow {
            path: "/home/user/.wunder/backups/wunder-backup-1763607600000.zip".into(),
            name: "昨天 18:07".into(),
            detail: "1.1 MB · wunder-backup-1763607600000.zip".into(),
        },
        LocalBackupRow {
            path: "/home/user/.wunder/backups/wunder-backup-1763380800000.zip".into(),
            name: "2026-11-16 21:52".into(),
            detail: "1.0 MB · wunder-backup-1763380800000.zip".into(),
        },
    ])));
    app.set_data_restore_path(
        "/home/user/.wunder/backups/wunder-backup-1763694000000.zip".into(),
    );
    app.set_data_backup_status("共 3 份备份，最近一份 今天 09:41".into());
    app.on_refresh_backups(|| {});
    app.on_refresh_profile(|| {});
    app.on_save_profile_avatar(|_, _| {});
    let weak = app.as_weak();
    app.on_filter_settings_categories(move |query| {
        let Some(app) = weak.upgrade() else { return };
        app.set_settings_category_flags(ModelRc::new(VecModel::from(
            crate::settings_search::category_flags(&query),
        )));
    });
    let weak = app.as_weak();
    app.on_save_agent(
        move |name,
              description,
              system_prompt,
              model,
              _icon_config,
              tool_names,
              preset_questions,
              _sandbox_container_id,
              approval_mode,
              preview_skill,
              silent,
              prefer_mother| {
            let Some(app) = weak.upgrade() else { return };
            let Ok(index) = usize::try_from(app.get_selected_agent()) else {
                return;
            };
            let Some(mut agent) = app.get_agents().row_data(index) else {
                return;
            };
            if name.trim().is_empty() {
                return;
            }
            agent.name = name;
            agent.description = description;
            agent.system_prompt = system_prompt;
            agent.model = model;
            agent.tool_names = tool_names;
            agent.tool_count = agent.tool_names.row_count() as i32;
            agent.preset_questions = preset_questions;
            agent.preset_question_count = agent.preset_questions.row_count() as i32;
            agent.approval_mode = approval_mode;
            agent.preview_skill = preview_skill;
            agent.silent = silent;
            agent.prefer_mother = prefer_mother;
            app.get_agents().set_row_data(index, agent);
            crate::agent_editor::refresh_agent_snapshot(&app);
            app.invoke_select_agent(index as i32);
            app.set_status("配置已保存 · 仅本次演示有效".into());
        },
    );
    let weak = app.as_weak();
    app.on_toggle_agent_tool(move |name| {
        if let Some(app) = weak.upgrade() {
            // Same in-place toggle as the native build: mutating the backing
            // VecModel keeps the selection model's identity.
            let selection = app.get_selected_agent_tool_names();
            if let Some(names) = selection
                .as_any()
                .downcast_ref::<VecModel<slint::SharedString>>()
            {
                if let Some(index) = names
                    .iter()
                    .position(|value| value.as_str() == name.as_str())
                {
                    names.remove(index);
                } else {
                    names.push(name.into());
                }
            } else {
                let mut names = selection.iter().map(|v| v.to_string()).collect::<Vec<_>>();
                if let Some(index) = names.iter().position(|value| value == name.as_str()) {
                    names.remove(index);
                } else {
                    names.push(name.to_string());
                }
                app.set_selected_agent_tool_names(ModelRc::new(VecModel::from(
                    names
                        .into_iter()
                        .map(Into::into)
                        .collect::<Vec<slint::SharedString>>(),
                )));
            }
            crate::entity_state::sync_tool_selection(&app);
        }
    });
    let weak = app.as_weak();
    app.on_add_agent_question(move || {
        if let Some(app) = weak.upgrade() {
            let draft = app.get_agent_question_draft().trim().to_string();
            if !draft.is_empty() {
                let mut values = app
                    .get_selected_agent_preset_questions()
                    .iter()
                    .map(|v| v.to_string())
                    .collect::<Vec<_>>();
                values.push(draft);
                app.set_selected_agent_preset_questions(ModelRc::new(VecModel::from(
                    values
                        .into_iter()
                        .map(Into::into)
                        .collect::<Vec<slint::SharedString>>(),
                )));
                app.set_agent_question_draft("".into());
            }
        }
    });
    let weak = app.as_weak();
    app.on_remove_agent_question(move |index| {
        if let Some(app) = weak.upgrade() {
            let mut values = app
                .get_selected_agent_preset_questions()
                .iter()
                .map(|v| v.to_string())
                .collect::<Vec<_>>();
            if let Ok(index) = usize::try_from(index) {
                if index < values.len() {
                    values.remove(index);
                    app.set_selected_agent_preset_questions(ModelRc::new(VecModel::from(
                        values
                            .into_iter()
                            .map(Into::into)
                            .collect::<Vec<slint::SharedString>>(),
                    )));
                }
            }
        }
    });
    let weak = app.as_weak();
    app.on_save_runtime(move || {
        if let Some(app) = weak.upgrade() {
            crate::help_browser::sync_language(&app);
            app.set_status("设置已保存 · 仅本次演示有效".into());
        }
    });
    let weak = app.as_weak();
    app.on_import_supplement(move || {
        if let Some(app) = weak.upgrade() {
            app.set_supplement_status("演示模式不支持导入补充包".into());
        }
    });
    app.on_pick_python_path(|| {});
    app.on_pick_git_path(|| {});
    app.on_pick_rg_path(|| {});
    app.on_pick_ffmpeg_path(|| {});
    app.on_pick_browser_path(|| {});
    app.on_pick_shell_path(|| {});
    let weak = app.as_weak();
    app.on_create_model(move || {
        let Some(app) = weak.upgrade() else { return };
        // 演示目录是纯内存列表：新增即插入一条完整配置，与真实界面一样
        // 不存在「未保存的草稿行」。
        let mut models: Vec<_> = app.get_models().iter().collect();
        let key =
            crate::model_editor::next_model_key(models.iter().map(|entry| entry.key.as_str()));
        let mut entry = crate::entity_state::new_model_card(key.clone());
        entry.model = "new-model".into();
        models.insert(0, entry);
        store_models(&app, models);
        crate::entity_state::restore_model(&app, &key);
        app.set_status("已添加模型配置 · 仅本次演示有效".into());
    });
    let weak = app.as_weak();
    app.on_save_model(move || {
        let Some(app) = weak.upgrade() else { return };
        let key = app.get_model_key_draft().trim().to_string();
        let provider = app.get_model_provider_draft().trim().to_string();
        let model = app.get_model_name_draft().trim().to_string();
        let base_url = app.get_model_base_url_draft().trim().to_string();
        let kind = app.get_model_type_draft().trim().to_string();
        if key.is_empty()
            || model.is_empty()
            || provider.is_empty()
            || !matches!(
                kind.as_str(),
                "llm" | "embedding" | "asr" | "tts" | "image" | "video" | "decision"
            )
        {
            app.set_status("请填写模型配置，并选择有效的模型类型".into());
            return;
        }
        // 保存时改了标识就是改名：替换原行而不是新增一条。
        let stored = app.get_settings_model_key().to_string();
        let mut models: Vec<_> = app.get_models().iter().collect();
        let index = models
            .iter()
            .position(|entry| entry.key == key)
            .or_else(|| models.iter().position(|entry| entry.key == stored));
        let entry = ModelCard {
            key: key.clone().into(),
            provider: provider.clone().into(),
            vendor: wunder_server::stable_core::model_vendor::resolve_vendor(
                Some(provider.as_str()),
                Some(base_url.as_str()),
                Some(model.as_str()),
            )
            .into(),
            model: model.into(),
            base_url: base_url.into(),
            model_type: kind.into(),
            is_default: index.is_some_and(|i| models[i].is_default),
            // 演示目录同样保留子智能体能力组，切换模型再回来不会丢。
            subagent_enabled: app.get_model_subagent_enabled_draft(),
            subagent_max_concurrent: app.get_model_subagent_max_draft(),
            ..Default::default()
        };
        if let Some(index) = index {
            models[index] = entry;
        } else {
            models.insert(0, entry);
        }
        models.truncate(200);
        store_models(&app, models);
        crate::entity_state::restore_model(&app, &key);
        app.set_model_token_draft("".into());
        app.set_status("模型已保存 · 仅本次演示有效".into());
    });
    let weak = app.as_weak();
    app.on_delete_model(move |key| {
        let Some(app) = weak.upgrade() else { return };
        let key = key.trim().to_string();
        let models: Vec<_> = app
            .get_models()
            .iter()
            .filter(|entry| entry.key != key)
            .collect();
        if models.len() == app.get_models().row_count() {
            return;
        }
        store_models(&app, models);
        crate::entity_state::restore_model(&app, "");
        app.set_status("模型已删除 · 仅本次演示有效".into());
    });
    let weak = app.as_weak();
    app.on_set_default_model(move |key| {
        let Some(app) = weak.upgrade() else { return };
        let mut models: Vec<_> = app.get_models().iter().collect();
        let Some(selected) = models.iter().find(|entry| entry.key == key) else {
            return;
        };
        let kind = selected.model_type.clone();
        for model in &mut models {
            if model.model_type == kind {
                model.is_default = model.key == key;
            }
        }
        store_models(&app, models);
        crate::entity_state::restore_model(&app, &key);
        app.set_status("默认模型已更新 · 仅本次演示有效".into());
    });
    let weak = app.as_weak();
    app.on_move_model(move |from, delta| {
        let Some(app) = weak.upgrade() else { return };
        let Ok(from) = usize::try_from(from) else {
            return;
        };
        let mut models: Vec<_> = app.get_models().iter().collect();
        if from >= models.len() || models.is_empty() {
            return;
        }
        let to = (from as i64 + i64::from(delta)).clamp(0, models.len() as i64 - 1) as usize;
        if to == from {
            return;
        }
        let selected_key = app.get_selected_model_key().to_string();
        let row = models.remove(from);
        models.insert(to, row);
        let selected = models
            .iter()
            .position(|entry| entry.key == selected_key)
            .map(|index| index as i32)
            .unwrap_or(-1);
        app.set_selected_model(selected);
        store_models(&app, models);
    });
    let weak = app.as_weak();
    app.on_refresh_agents(move || {
        if let Some(app) = weak.upgrade() {
            app.set_status("本地演示 · 未连接后端".into());
        }
    });
    let weak = app.as_weak();
    app.on_refresh_tools(move || {
        if let Some(app) = weak.upgrade() {
            app.set_status("本地演示 · 未连接后端".into());
        }
    });
    let weak = app.as_weak();
    app.on_refresh_settings(move || {
        if let Some(app) = weak.upgrade() {
            app.set_status("本地演示 · 未连接后端".into());
        }
    });
}

#[cfg(test)]
mod tests {
    use slint::Model;

    /// 回归：查看既有模型后再点「添加模型」，新卡片的配置必须是默认模板，
    /// 不得沿用上一个打开/查看过的模型的配置（提供方、工具调用方式、参数）。
    #[test]
    fn created_model_does_not_inherit_the_viewed_model() {
        let _ui = crate::test_support::lock();
        crate::register_bundled_font().expect("注册内嵌字体");
        let app = crate::MainWindow::new().expect("创建主窗口");
        super::install(&app);
        // 打开既有模型查看：编辑器草稿投影为该模型的配置。
        let viewed = app
            .get_models()
            .iter()
            .position(|entry| entry.key == "demo-voice")
            .expect("演示目录缺少 asr 模型");
        app.invoke_select_model(viewed as i32);
        assert_eq!(app.get_model_type_draft().as_str(), "asr");
        assert_eq!(app.get_model_provider_draft().as_str(), "本地");

        app.invoke_create_model();

        // 新增即是一条完整配置：直接选中它，不需要再保存。
        assert_eq!(app.get_settings_model_key().as_str(), "新模型");
        assert_eq!(app.get_model_key_draft().as_str(), "新模型");
        assert_eq!(app.get_model_provider_draft().as_str(), "openai_compatible");
        assert_eq!(app.get_model_type_draft().as_str(), "llm");
        assert_eq!(
            app.get_model_tool_call_mode_draft().as_str(),
            "function_call"
        );
        assert_eq!(app.get_model_name_draft().as_str(), "new-model");
        assert_eq!(app.get_model_temperature_draft().as_str(), "0.7");
        assert_eq!(app.get_model_max_output_draft().as_str(), "32768");
        assert_eq!(app.get_model_tts_speed_draft().as_str(), "1");
        assert_eq!(app.get_model_asr_temperature_draft().as_str(), "0");
        assert_eq!(app.get_model_image_steps_draft().as_str(), "30");
        assert_eq!(app.get_model_video_seconds_draft().as_str(), "4");
        let first = app.get_models().row_data(0).expect("新卡片缺席");
        assert_eq!(first.key.as_str(), "新模型");
        assert_eq!(first.model.as_str(), "new-model");
        assert_eq!(first.provider.as_str(), "openai_compatible");
        assert_eq!(first.model_type.as_str(), "llm");
        assert_eq!(first.tool_call_mode.as_str(), "function_call");
    }

    /// 回归：连续两次「添加模型」得到两条独立的真实配置，标识不重复，
    /// 各自的编辑互不串味；删除任意一条都只影响它自己。
    #[test]
    fn adding_twice_creates_two_independent_rows() {
        let _ui = crate::test_support::lock();
        crate::register_bundled_font().expect("注册内嵌字体");
        let app = crate::MainWindow::new().expect("创建主窗口");
        super::install(&app);
        let baseline = app.get_models().row_count();

        app.invoke_create_model();
        app.set_model_provider_draft("deepseek".into());
        app.set_model_name_draft("draft-model".into());
        app.invoke_save_model();
        app.invoke_create_model();

        assert_eq!(app.get_settings_model_key().as_str(), "新模型1");
        assert_eq!(app.get_model_name_draft().as_str(), "new-model");
        assert_eq!(app.get_model_provider_draft().as_str(), "openai_compatible");
        assert_eq!(app.get_models().row_count(), baseline + 2);

        let saved = app
            .get_models()
            .iter()
            .find(|entry| entry.key == "新模型")
            .expect("第一条配置应保留");
        assert_eq!(saved.provider.as_str(), "deepseek");
        assert_eq!(saved.model.as_str(), "draft-model");

        app.invoke_delete_model("新模型".into());
        assert_eq!(app.get_models().row_count(), baseline + 1);
        assert!(app.get_models().iter().any(|entry| entry.key == "新模型1"));
    }
}
