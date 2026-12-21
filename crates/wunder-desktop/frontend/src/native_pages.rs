//! Native entity-page callbacks. All storage and configuration work runs off the UI thread.
use crate::{AgentCard, MainWindow};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    sync::Arc,
};
use wunder_desktop::{AgentRecord, CloudStatusView, DesktopSettings, NativeDesktop, NativeProfile};

thread_local! {
    static MODEL_PROVIDER_BASE_URLS: RefCell<HashMap<(String, String), String>> =
        RefCell::new(HashMap::new());
    /// 最近一次探测到的模型名称候选（上游原顺序）。输入变化时在本地重排，
    /// 不必每敲一个字都重新请求上游。
    static MODEL_CANDIDATE_SOURCE: RefCell<Vec<slint::SharedString>> =
        const { RefCell::new(Vec::new()) };
}

/// 把与输入匹配的候选排到前面：前缀命中优先，其次包含命中，其余保持上游
/// 原顺序。稳定排序，只调次序不删候选。
fn rank_candidate_options(
    options: &[slint::SharedString],
    typed: &str,
) -> Vec<slint::SharedString> {
    let typed = typed.trim().to_lowercase();
    if typed.is_empty() {
        return options.to_vec();
    }
    let mut ranked = options
        .iter()
        .map(|option| {
            let text = option.to_lowercase();
            let score = if text.starts_with(&typed) {
                0
            } else if text.contains(&typed) {
                1
            } else {
                2
            };
            (score, option.clone())
        })
        .collect::<Vec<_>>();
    ranked.sort_by_key(|(score, _)| *score);
    ranked.into_iter().map(|(_, option)| option).collect()
}

/// 清空候选（含原始顺序）：切换或投影模型时必须一起清，旧提供方的候选
/// 不能在新模型上复活。
pub(crate) fn clear_model_candidates(app: &MainWindow) {
    MODEL_CANDIDATE_SOURCE.with(|source| source.borrow_mut().clear());
    app.set_model_candidate_options(slint::ModelRc::default());
}

/// 清空探测到的音色候选：切换/投影模型时旧模型的音色不能留在新表单里。
pub(crate) fn clear_model_voice_options(app: &MainWindow) {
    app.set_model_voice_options(slint::ModelRc::default());
}

/// 名称输入变化后重排候选：匹配项提前，其余顺序不变。
fn rank_model_candidates(app: &MainWindow) {
    let ranked = MODEL_CANDIDATE_SOURCE.with(|source| {
        rank_candidate_options(
            source.borrow().as_slice(),
            app.get_model_name_draft().as_str(),
        )
    });
    app.set_model_candidate_options(model_from(ranked));
}

pub fn install(app: &MainWindow, api: Arc<NativeDesktop>) {
    // The signed-in identity is the first thing the shell shows (sidebar
    // avatar, settings row), so its projection starts before the panels an
    // idle user does not need yet.
    bind_profile(app, api.clone());
    app.invoke_refresh_profile();
    crate::agent_editor::install(app);
    crate::agent_editor::install_save_handler(app, api.clone());
    crate::entity_state::bind_selection(app);
    crate::avatar_ui::install(app, api.clone());
    crate::pet_settings::install(app, api.clone());
    bind_agents(app, api.clone());
    bind_model_probes(app, api.clone());
    bind_model_candidates(app, api.clone());
    bind_model_provider_cache(app);
    bind_preferences(app, api.clone());
    crate::tools_ui::install(app, api.clone());
    bind_settings(app, api.clone());
    bind_cloud(app, api.clone());
    crate::native_interlink::install(app, api.clone());
    crate::cloud_threads::install(app, api.clone());
    crate::cron_ui::install(app, api.clone());
    crate::channel_ui::install(app, api.clone());
    crate::expert_ui::install(app, api.clone());
    crate::runtime_settings::install(app, api);
    // 第二波：设置要立刻拉（主题、语言、模型列表都是外壳的一部分），但智能体
    // 与工具目录是二级投影，等会话列表和最近线程落地后再拉；老机器上它们
    // 会和首屏抢同一块盘。
    app.invoke_refresh_settings();
    schedule_deferred_warmup(app);
}

/// 启动第二波的空闲预热：等会话列表和最近线程不再加载后再同步智能体。
/// 定时器 250ms 一跳，最多等 10 秒，保证异常情况下也会加载一次。
fn schedule_deferred_warmup(app: &MainWindow) {
    thread_local! {
        static DEFERRED_WARMUP: std::cell::RefCell<Option<std::rc::Rc<slint::Timer>>> =
            const { std::cell::RefCell::new(None) };
    }
    let weak = app.as_weak();
    let attempts = std::rc::Rc::new(std::cell::Cell::new(0u32));
    let timer = std::rc::Rc::new(slint::Timer::default());
    let timer_handle = timer.clone();
    timer.start(
        slint::TimerMode::Repeated,
        std::time::Duration::from_millis(250),
        move || {
            let Some(app) = weak.upgrade() else {
                timer_handle.stop();
                return;
            };
            let elapsed_attempts = attempts.get() + 1;
            attempts.set(elapsed_attempts);
            let busy =
                app.get_chat_loading() || app.get_session_loading() || app.get_creating_session();
            if (!app.get_threads_ready() || busy) && elapsed_attempts < 40 {
                return;
            }
            timer_handle.stop();
            if !app.get_agents_loading() {
                app.invoke_refresh_agents();
            }
        },
    );
    DEFERRED_WARMUP.with(|slot| *slot.borrow_mut() = Some(timer));
}

fn bind_model_provider_cache(app: &MainWindow) {
    let weak = app.as_weak();
    app.on_provider_changed(move |previous, provider| {
        let Some(app) = weak.upgrade() else { return };
        // 编辑中的标识为空（用户正在改名）时仍按已选配置记缓存，否则切
        // 提供方会静默不改地址。
        let model_key = {
            let draft = app.get_model_key_draft().trim().to_string();
            if draft.is_empty() {
                app.get_settings_model_key().trim().to_string()
            } else {
                draft
            }
        };
        // 上一提供方由下拉在切换前显式带过来：缓存与已存配置都可能滞后于
        // 草稿（类型切换也会改提供方），靠它们猜会拿错旧地址。
        let previous_provider = previous.trim().to_string();
        let provider = provider.to_string();
        if model_key.is_empty() || previous_provider.is_empty() || previous_provider == provider {
            return;
        }
        let current_base_url = app.get_model_base_url_draft().to_string();
        MODEL_PROVIDER_BASE_URLS.with(|cache| {
            let mut cache = cache.borrow_mut();
            cache.insert(
                (model_key.clone(), previous_provider.clone()),
                current_base_url.clone(),
            );
            if let Some(remembered) = cache.get(&(model_key.clone(), provider.clone())) {
                app.set_model_base_url_draft(remembered.clone().into());
                return;
            }
            // 切到没记录过的提供方时直接填它的预设地址：用户切供应商就是想
            // 换端点，不能因为旧地址是手填的就留在那里。没有预设的通用接入
            // 保留当前地址（用户接下来自己填），切回时再从上面的缓存恢复。
            if let Some(next_default) = wunder_server::llm::provider_default_base_url(&provider) {
                app.set_model_base_url_draft(next_default.into());
            }
        });
    });
}

pub(crate) fn seed_model_provider_cache(model_key: &str, provider: &str, base_url: &str) {
    if model_key.trim().is_empty() || provider.trim().is_empty() {
        return;
    }
    MODEL_PROVIDER_BASE_URLS.with(|cache| {
        cache.borrow_mut().insert(
            (model_key.trim().to_string(), provider.trim().to_string()),
            base_url.trim().to_string(),
        );
    });
}

fn bind_model_candidates(app: &MainWindow, api: Arc<NativeDesktop>) {
    let weak = app.as_weak();
    app.on_probe_model_candidates(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_saving() || app.get_model_type_draft() != "llm" {
            return;
        }
        let provider = app.get_model_provider_draft().trim().to_string();
        let base_url = app.get_model_base_url_draft().trim().to_string();
        let model_key = app.get_model_key_draft().trim().to_string();
        let token = app.get_model_token_draft().trim().to_string();
        let token = (!token.is_empty()).then_some(token);
        let api = api.clone();
        let weak = app.as_weak();
        app.set_status("正在获取模型候选…".into());
        run_background(move || {
            let result = api.probe_model_candidates_for_model(
                Some(&model_key),
                &provider,
                &base_url,
                token.as_deref(),
            );
            let _ = weak.upgrade_in_event_loop(move |app| match result {
                Ok(candidates) => {
                    let selected = candidates
                        .iter()
                        .find(|candidate| {
                            candidate
                                .model
                                .eq_ignore_ascii_case(app.get_model_name_draft().trim())
                        })
                        .map(|candidate| {
                            (
                                candidate.api_mode.clone(),
                                candidate.tool_call_mode.clone(),
                                candidate.reasoning_effort.clone(),
                                candidate.support_vision,
                            )
                        });
                    let values = candidates
                        .into_iter()
                        .map(|candidate| candidate.model.into())
                        .collect::<Vec<slint::SharedString>>();
                    MODEL_CANDIDATE_SOURCE.with(|source| *source.borrow_mut() = values.clone());
                    app.set_model_candidate_options(model_from(rank_candidate_options(
                        &values,
                        app.get_model_name_draft().as_str(),
                    )));
                    if let Some((api_mode, tool_call_mode, reasoning_effort, support_vision)) =
                        selected
                    {
                        app.set_model_api_mode_draft(api_mode.into());
                        app.set_model_tool_call_mode_draft(tool_call_mode.into());
                        if let Some(reasoning_effort) = reasoning_effort {
                            app.set_model_reasoning_effort_draft(reasoning_effort.into());
                        }
                        if support_vision {
                            app.set_model_support_vision_draft(true);
                        }
                    }
                    app.set_status("已获取模型候选".into());
                }
                Err(error) => show_error(&app, format!("无法获取模型候选：{error}")),
            });
        });
    });

    let weak = app.as_weak();
    app.on_select_model_candidate(move |model| {
        let Some(app) = weak.upgrade() else { return };
        let model = model.to_string();
        if model.trim().is_empty() {
            return;
        }
        app.set_model_name_draft(model.clone().into());
        let metadata = wunder_server::llm::model_candidate_for(
            &app.get_model_provider_draft(),
            &model,
            "manual",
        );
        app.set_model_api_mode_draft(metadata.api_mode.into());
        app.set_model_tool_call_mode_draft(metadata.tool_call_mode.into());
        if let Some(reasoning_effort) = metadata.reasoning_effort {
            app.set_model_reasoning_effort_draft(reasoning_effort.into());
        }
        if metadata.support_vision {
            app.set_model_support_vision_draft(true);
        }
        app.set_status("已应用模型预置".into());
    });

    let weak = app.as_weak();
    app.on_rank_model_candidates(move || {
        if let Some(app) = weak.upgrade() {
            rank_model_candidates(&app);
        }
    });
}

fn bind_model_probes(app: &MainWindow, api: Arc<NativeDesktop>) {
    let weak = app.as_weak();
    let context_api = api.clone();
    app.on_probe_model_context(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_saving() || app.get_model_name_draft().trim().is_empty() {
            return;
        }
        // 探测一律用表单草稿：刚「添加模型」或改了地址/模型名但还没点保存时，
        // 回读落库配置会拿到占位值（地址为空），明明填了却说没配。落库标识只
        // 用于回退表单里不投影的已存密钥与空地址。
        let stored_key = app.get_settings_model_key().trim().to_string();
        let provider = app.get_model_provider_draft().trim().to_string();
        let model = app.get_model_name_draft().trim().to_string();
        let base_url = app.get_model_base_url_draft().trim().to_string();
        let token = app.get_model_token_draft().trim().to_string();
        let token_override = (!token.is_empty()).then(|| token.clone());
        let weak = app.as_weak();
        let api = context_api.clone();
        app.set_status("正在探测上下文…".into());
        run_background(move || {
            let stored_key = (!stored_key.is_empty()).then_some(stored_key.as_str());
            let result = api.probe_model_window(
                stored_key,
                &provider,
                &model,
                &base_url,
                token_override.as_deref(),
            );
            let _ = weak.upgrade_in_event_loop(move |app| match result {
                Ok(outcome) => {
                    // 探测成功时把上下文长度直接写回编辑草稿，免得用户再手动抄写；
                    // 探测不落库，用户点「保存」后生效。
                    if let Some(value) = outcome.max_context {
                        app.set_model_max_context_draft(value.to_string().into());
                    }
                    app.set_status(outcome.message.clone().into());
                    show_toast(&app, outcome.message, 1);
                }
                Err(error) => show_error(&app, format!("无法探测上下文：{error}")),
            });
        });
    });
    let weak = app.as_weak();
    let voice_api = api.clone();
    app.on_probe_model_voices(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_saving() || app.get_model_name_draft().trim().is_empty() {
            return;
        }
        if app.get_model_type_draft().trim() != "tts" {
            show_error(&app, "只有语音合成模型支持语音列表探测".into());
            return;
        }
        let stored_key = app.get_settings_model_key().trim().to_string();
        let provider = app.get_model_provider_draft().trim().to_string();
        let model = app.get_model_name_draft().trim().to_string();
        let base_url = app.get_model_base_url_draft().trim().to_string();
        let token = app.get_model_token_draft().trim().to_string();
        let token_override = (!token.is_empty()).then(|| token.clone());
        let weak = app.as_weak();
        let api = voice_api.clone();
        app.set_status("正在探测语音列表…".into());
        run_background(move || {
            let stored_key = (!stored_key.is_empty()).then_some(stored_key.as_str());
            let result = api.probe_model_voice_list(
                stored_key,
                &provider,
                &model,
                &base_url,
                token_override.as_deref(),
            );
            let _ = weak.upgrade_in_event_loop(move |app| match result {
                Ok(voices) => {
                    if voices.is_empty() {
                        clear_model_voice_options(&app);
                        app.set_status("提供方未返回语音列表".into());
                        show_toast(&app, "提供方未返回语音列表。".into(), 1);
                    } else {
                        let preview = voices
                            .iter()
                            .take(12)
                            .cloned()
                            .collect::<Vec<_>>()
                            .join("、");
                        let more = if voices.len() > 12 {
                            format!(" 等 {} 项", voices.len())
                        } else {
                            String::new()
                        };
                        app.set_model_voice_options(string_model(voices.clone()));
                        app.set_status(format!("语音列表探测成功：{} 项", voices.len()).into());
                        show_toast(&app, format!("{preview}{more}"), 1);
                    }
                }
                Err(error) => show_error(&app, format!("无法探测语音列表：{error}")),
            });
        });
    });
}

fn bind_preferences(app: &MainWindow, api: Arc<NativeDesktop>) {
    let weak = app.as_weak();
    let prefs_api = api.clone();
    app.on_save_preferences(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_saving() {
            return;
        }
        app.set_saving(true);
        let theme = app.get_runtime_theme().trim().to_string();
        let send_key = app.get_runtime_send_key().trim().to_string();
        let font_size = app.get_runtime_font_size().round() as i32;
        let update_source = app.get_update_source().trim().to_string();
        let close_action = app.get_close_action().trim().to_string();
        let weak = app.as_weak();
        let api = prefs_api.clone();
        run_background(move || {
            let result =
                api.save_preferences(&theme, &send_key, font_size, &update_source, &close_action);
            let _ = weak.upgrade_in_event_loop(move |app| {
                app.set_saving(false);
                match result {
                    Ok(settings) => {
                        apply_settings(&app, settings);
                        app.set_status("偏好已保存".into());
                    }
                    Err(error) => show_error(&app, format!("无法保存偏好：{error}")),
                }
            });
        });
    });

    let weak = app.as_weak();
    let autostart_api = api.clone();
    app.on_set_autostart(move |enabled| {
        let Some(app) = weak.upgrade() else { return };
        if app.get_saving() || app.get_settings_loading() {
            return;
        }
        // The switch already flipped locally; persist the OS entry and fall
        // back to the old position if registration fails.
        app.set_saving(true);
        let weak = app.as_weak();
        let api = autostart_api.clone();
        run_background(move || {
            let result = api.set_autostart_enabled(enabled);
            let _ = weak.upgrade_in_event_loop(move |app| {
                app.set_saving(false);
                match result {
                    Ok(settings) => {
                        apply_settings(&app, settings);
                        app.set_status(if enabled {
                            "开机自启已开启".into()
                        } else {
                            "开机自启已关闭".into()
                        });
                    }
                    Err(error) => {
                        app.set_autostart_enabled(!enabled);
                        show_error(&app, format!("无法设置开机自启：{error}"));
                    }
                }
            });
        });
    });
}

/// Re-project only the model catalogue (used when background cloud synthesis
/// adds or removes `cloud/<id>` entries). Keeps any in-progress editor draft
/// untouched instead of running the full settings reload.
pub(crate) fn apply_model_catalogue(app: &MainWindow, settings: DesktopSettings) {
    let projecting = app.get_model_projecting();
    app.set_model_projecting(true);
    let selected = app.get_settings_model_key().to_string();
    let cards: Vec<crate::ModelCard> = settings.models.into_iter().map(to_model_card).collect();
    let selected_index = cards
        .iter()
        .position(|model| model.key == selected)
        .map(|index| index as i32);
    let dirty = crate::model_editor::has_unsaved(app);
    model_catalogue().set(app, cards);
    if !selected.is_empty() {
        if let Some(index) = selected_index {
            app.set_selected_model(index);
        } else if !dirty {
            crate::entity_state::restore_model(app, &selected);
        }
    }
    let current = app.get_selected_model_key().to_string();
    let inherited = app.get_selected_agent_model().to_string();
    let models = app.get_composer_models();
    if !current.is_empty() && models.iter().any(|model| model.key == current) {
        select_model_key(app, &current);
    } else if current.is_empty() && !models.iter().any(|model| model.key == inherited) {
        let fallback = models
            .iter()
            .find(|model| model.is_default)
            .or_else(|| models.iter().find(|model| !model.is_cloud));
        app.set_selected_agent_model(fallback.map(|model| model.key).unwrap_or_default());
    }
    app.set_model_projecting(projecting);
}

/// Compare the picker's cloud entries with the ones stored in the config and
/// reload the catalogue when background synthesis changed them. Runs on the
/// UI thread; the settings read happens on a worker.
fn reconcile_cloud_catalogue(app: &MainWindow, expected: Vec<String>, api: Arc<NativeDesktop>) {
    let mut shown: Vec<String> = app
        .get_composer_models()
        .iter()
        .filter(|model| model.is_cloud)
        .map(|model| model.key.to_string())
        .collect();
    let mut expected = expected;
    shown.sort();
    expected.sort();
    if shown == expected {
        return;
    }
    let weak = app.as_weak();
    run_background(move || {
        if let Ok(settings) = api.get_desktop_settings() {
            let _ = weak.upgrade_in_event_loop(move |app| {
                apply_model_catalogue(&app, settings);
            });
        }
    });
}

/// Project the façade's `CloudStatusView` onto the shell properties the
/// settings card and the sidebar quota badge bind to. Signed-in drafts show
/// the session values; signed-out drafts keep whatever the user typed.
fn push_cloud_status(app: &MainWindow, status: CloudStatusView) {
    let CloudStatusView {
        inbound_enabled,
        full_shadow,
        logged_in,
        expired,
        server,
        username,
        balance,
        daily_grant,
        max_concurrent_calls,
        concurrency_active,
        preferences_sync_enabled,
        connection,
        last_error,
        last_success_at,
        next_retry_at,
    } = status;
    let was_logged_in = app.get_cloud_logged_in();
    crate::cloud_threads::account_status(app, logged_in, &server, &username);
    app.set_cloud_logged_in(logged_in);
    app.set_cloud_inbound_enabled(inbound_enabled);
    app.set_cloud_full_shadow(full_shadow);
    // The sidebar pins a "cloud workspace" row while signed in; rebuild it on
    // the sign-in flip so the row appears/disappears with the account.
    if was_logged_in != logged_in {
        crate::navigation_ui::project_sidebar(app, None);
    }
    app.set_cloud_expired(expired);
    app.set_cloud_username(username.clone().into());
    app.set_cloud_balance(balance.to_string().into());
    app.set_cloud_concurrency(format!("{}/{}", concurrency_active, max_concurrent_calls).into());
    // The badge warns at or below 10% of the daily grant.
    app.set_cloud_quota_warn(logged_in && balance * 10 <= daily_grant);
    app.set_cloud_sync_enabled(preferences_sync_enabled);
    app.set_cloud_connection(connection.into());
    app.set_cloud_last_error(last_error.into());
    app.set_cloud_last_success(last_success_at.into());
    app.set_cloud_next_retry(next_retry_at.into());
    if logged_in && (!expired || !was_logged_in) {
        app.set_cloud_server_draft(server.into());
        app.set_cloud_user_draft(username.into());
    }
    if logged_in != was_logged_in {
        app.set_cloud_pass_draft("".into());
        app.set_cloud_error("".into());
    }
}

// One bounded background read keeps the settings card and sidebar synchronized
// even when settings are closed. No network request is issued by cloud_status.
thread_local! {
    static CLOUD_POLL_TIMER: slint::Timer = slint::Timer::default();
}

fn restart_cloud_status_poll(app_weak: slint::Weak<MainWindow>, api: Arc<NativeDesktop>) {
    let in_flight = Arc::new(std::sync::atomic::AtomicBool::new(false));
    // `cloud_status` is intentionally a local, lock-free projection so the
    // sidebar remains responsive while offline.  Every fifth tick performs a
    // bounded account fetch as well: the web client reads the authoritative
    // server snapshot, while the desktop otherwise only has its session-file
    // cache.  Without this calibration another client can spend quota and the
    // desktop badge would stay stale until the next sign-in.
    // Start with a refresh rather than waiting for the first five lightweight
    // ticks.  This makes a restored desktop converge with the web account
    // view as soon as the shell is ready, while subsequent refreshes remain
    // rate-limited to one request per fifty seconds.
    let refresh_tick = Arc::new(std::sync::atomic::AtomicU8::new(0));
    CLOUD_POLL_TIMER.with(|timer| {
        timer.start(
            slint::TimerMode::Repeated,
            // Account state is cached locally and changes are applied directly
            // after login/logout.  This is only a reconnect/backstop read;
            // polling it every two seconds kept the idle desktop waking even
            // when no cloud account was configured.
            std::time::Duration::from_secs(10),
            move || {
                let Some(app) = app_weak.upgrade() else {
                    return;
                };
                if app.get_cloud_busy() || in_flight.swap(true, std::sync::atomic::Ordering::AcqRel)
                {
                    return;
                }
                let weak = app_weak.clone();
                let api = api.clone();
                let pending = in_flight.clone();
                let refresh_account =
                    refresh_tick.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % 5 == 0;
                run_background(move || {
                    // Keep the synthesized `cloud/<id>` entries present so the
                    // local device can pick cloud models, and hand the config
                    // keys to the UI thread to detect a stale picker list.
                    let _ = api.cloud_sync_models();
                    let cloud_keys = api.cloud_model_keys().unwrap_or_default();
                    let status = if refresh_account {
                        // Keep projecting the cached state when the network is
                        // unavailable.  A 401 still marks the service
                        // expired, so the fallback status makes that state
                        // visible without replacing the balance with zero.
                        match api.cloud_refresh_account() {
                            Ok(status) => Ok(status),
                            Err(_) => api.cloud_status(),
                        }
                    } else {
                        api.cloud_status()
                    };
                    let api_ui = api.clone();
                    let _ = weak.upgrade_in_event_loop(move |app| {
                        if !app.get_cloud_busy() {
                            if let Ok(status) = status {
                                push_cloud_status(&app, status);
                            }
                        }
                        reconcile_cloud_catalogue(&app, cloud_keys, api_ui);
                        pending.store(false, std::sync::atomic::Ordering::Release);
                    });
                });
            },
        );
    });
}

/// Cloud account façade wiring (§6.1): login/logout/refresh/preference-sync
/// all run on background threads through the `NativeDesktop` façade, then
/// land their result back on the UI thread. The password draft only travels
/// from the shell into the call; it is never logged nor persisted.
fn bind_cloud(app: &MainWindow, api: Arc<NativeDesktop>) {
    restart_cloud_status_poll(app.as_weak(), api.clone());
    // Converge the picker with a persisted cloud session as soon as the shell
    // starts instead of waiting for the first poll tick. When the startup probe
    // adopts a shared login asynchronously the poll below picks the entries up.
    {
        let weak = app.as_weak();
        let api = api.clone();
        run_background(move || {
            let _ = api.cloud_sync_models();
            let keys = api.cloud_model_keys().unwrap_or_default();
            let _ = weak.upgrade_in_event_loop(move |app| {
                reconcile_cloud_catalogue(&app, keys, api);
            });
        });
    }
    let weak = app.as_weak();
    let browser_api = api.clone();
    let opening = Arc::new(std::sync::atomic::AtomicBool::new(false));
    app.on_open_wunder_model(move || {
        let Some(app) = weak.upgrade() else { return };
        if opening.swap(true, std::sync::atomic::Ordering::AcqRel) {
            return;
        }
        let server = app.get_cloud_server_draft().to_string();
        let api = browser_api.clone();
        let opening = opening.clone();
        let weak = app.as_weak();
        run_background(move || {
            let result = api.open_bridge_model(&server);
            opening.store(false, std::sync::atomic::Ordering::Release);
            let _ = weak.upgrade_in_event_loop(move |app| match result {
                Ok(()) => app.set_status("已在系统浏览器打开眺望心舰".into()),
                Err(error) => show_error(&app, error.to_string()),
            });
        });
    });
    let weak = app.as_weak();
    let backend = api.clone();
    app.on_cloud_toggle_sharing(move |enabled, full| {
        let Some(app) = weak.upgrade() else { return };
        if app.get_cloud_busy() {
            return;
        }
        app.set_cloud_busy(true);
        app.set_cloud_error("".into());
        let weak = app.as_weak();
        let backend = backend.clone();
        run_background(move || {
            let result = backend.cloud_set_local_sharing(enabled, full);
            let previous = result
                .is_err()
                .then(|| backend.cloud_status().ok())
                .flatten();
            let _ = weak.upgrade_in_event_loop(move |app| {
                app.set_cloud_busy(false);
                match result {
                    Ok(status) => push_cloud_status(&app, status),
                    Err(error) => {
                        if let Some(status) = previous {
                            push_cloud_status(&app, status);
                        }
                        app.set_cloud_error(error.to_string().into());
                    }
                }
            });
        });
    });
    let weak = app.as_weak();
    let login_api = api.clone();
    app.on_cloud_login(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_cloud_busy() {
            return;
        }
        let server = app.get_cloud_server_draft().trim().to_string();
        let username = app.get_cloud_user_draft().trim().to_string();
        let password = app.get_cloud_pass_draft().to_string();
        // Slint-side guard: an obviously invalid address never leaves the shell.
        if server.is_empty() || username.is_empty() || password.is_empty() {
            app.set_cloud_error("请填写服务地址、用户名和密码".into());
            return;
        }
        if let Err(error) = wunder_desktop::validate_cloud_password(&password) {
            app.set_cloud_error(error.to_string().into());
            app.set_status("密码只能使用 ASCII 字符，请勿输入中文或控制字符".into());
            return;
        }
        app.set_cloud_busy(true);
        app.set_cloud_error("".into());
        let weak = weak.clone();
        let api = login_api.clone();
        app.set_cloud_pass_draft("".into());
        run_background(move || {
            let result = api.cloud_login(&server, &username, &password);
            let _ = weak.upgrade_in_event_loop(move |app| {
                app.set_cloud_busy(false);
                match result {
                    Ok(status) => {
                        push_cloud_status(&app, status);
                        app.set_status("已登录云端".into());
                        // The engine just synthesized cloud/<id> models; the
                        // settings projection picks them up here.
                        app.invoke_refresh_settings();
                    }
                    Err(error) => {
                        app.set_cloud_error(error.to_string().into());
                        app.set_status(format!("云端登录失败：{error}").into());
                    }
                }
            });
        });
    });
    let weak = app.as_weak();
    app.on_cloud_password_edited(move |value| {
        let Some(app) = weak.upgrade() else { return };
        let filtered: String = value
            .chars()
            .filter(|ch| ch.is_ascii() && !ch.is_control())
            .collect();
        if value.as_str() != filtered {
            app.set_cloud_pass_draft(filtered.into());
            app.set_cloud_error("密码只能使用 ASCII 字符".into());
        }
    });
    let weak = app.as_weak();
    let logout_api = api.clone();
    app.on_cloud_logout(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_cloud_busy() {
            return;
        }
        app.set_cloud_busy(true);
        app.set_cloud_error("".into());
        let weak = weak.clone();
        let api = logout_api.clone();
        run_background(move || {
            let result = api.cloud_logout();
            let _ = weak.upgrade_in_event_loop(move |app| {
                app.set_cloud_busy(false);
                match result {
                    Ok(status) => {
                        push_cloud_status(&app, status);
                        app.set_status("已断开云端".into());
                        app.invoke_refresh_settings();
                    }
                    Err(error) => {
                        app.set_cloud_error(error.to_string().into());
                        app.set_status(format!("云端登出失败：{error}").into());
                    }
                }
            });
        });
    });
    let weak = app.as_weak();
    let refresh_api = api.clone();
    app.on_cloud_refresh_account(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_cloud_busy() {
            return;
        }
        app.set_cloud_busy(true);
        app.set_cloud_error("".into());
        let weak = weak.clone();
        let api = refresh_api.clone();
        run_background(move || {
            let result = api.cloud_refresh_account();
            let _ = weak.upgrade_in_event_loop(move |app| {
                app.set_cloud_busy(false);
                match result {
                    Ok(status) => {
                        push_cloud_status(&app, status);
                        app.set_status("云端额度已刷新".into());
                    }
                    Err(error) => {
                        app.set_cloud_error(error.to_string().into());
                        // A 401 lands as "登录已过期，请重新登录" from the
                        // façade; refresh the badge anyway so the shell knows.
                        let status = api.cloud_status().ok();
                        if let Some(status) = status {
                            push_cloud_status(&app, status);
                        }
                    }
                }
            });
        });
    });
    let weak = app.as_weak();
    let sync_api = api.clone();
    app.on_cloud_toggle_sync(move |enabled| {
        let Some(app) = weak.upgrade() else { return };
        if app.get_cloud_busy() {
            return;
        }
        app.set_cloud_busy(true);
        app.set_cloud_error("".into());
        let weak = weak.clone();
        let api = sync_api.clone();
        run_background(move || {
            let result = api.cloud_set_sync_preferences(enabled);
            let _ = weak.upgrade_in_event_loop(move |app| {
                app.set_cloud_busy(false);
                match result {
                    Ok(status) => {
                        push_cloud_status(&app, status);
                        app.set_status(if enabled {
                            "已开启基础设置同步".into()
                        } else {
                            "已关闭基础设置同步".into()
                        });
                    }
                    Err(error) => {
                        app.set_cloud_error(error.to_string().into());
                    }
                }
            });
        });
    });
}

fn bind_profile(app: &MainWindow, api: Arc<NativeDesktop>) {
    let weak = app.as_weak();
    let refresh_api = api.clone();
    app.on_refresh_profile(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_profile_loading() {
            return;
        }
        app.set_profile_loading(true);
        let weak = weak.clone();
        let api = refresh_api.clone();
        run_background(move || {
            let result = api.get_profile();
            let _ = weak.upgrade_in_event_loop(move |app| {
                app.set_profile_loading(false);
                match result {
                    Ok(profile) => apply_profile(&app, profile),
                    Err(error) => {
                        // Keep the startup gate from staying closed: the avatar
                        // shows an empty identity and the status line explains
                        // the failure instead.
                        app.set_profile_ready(true);
                        show_error(&app, format!("无法读取个人概况：{error}"))
                    }
                }
            });
        });
    });
    let weak = app.as_weak();
    let avatar_api = api.clone();
    app.on_save_profile_avatar(move |icon, color| {
        let Some(_app) = weak.upgrade() else { return };
        let weak = weak.clone();
        let api = avatar_api.clone();
        run_background(move || {
            let result = api.save_profile_avatar(&icon, &color);
            let _ = weak.upgrade_in_event_loop(move |app| match result {
                Ok(profile) => apply_profile(&app, profile),
                Err(error) => show_error(&app, format!("无法保存头像：{error}")),
            });
        });
    });
    let weak = app.as_weak();
    let profile_api = api.clone();
    app.on_save_profile(move |username, email, unit| {
        let Some(app) = weak.upgrade() else { return };
        if app.get_profile_loading() {
            return;
        }
        app.set_profile_loading(true);
        let weak = app.as_weak();
        let api = profile_api.clone();
        run_background(move || {
            let result = api.update_profile(&username, &email, &unit);
            let _ = weak.upgrade_in_event_loop(move |app| {
                app.set_profile_loading(false);
                match result {
                    Ok(profile) => {
                        apply_profile(&app, profile);
                        app.set_status("个人资料已保存".into());
                    }
                    Err(error) => show_error(&app, format!("无法保存个人资料：{error}")),
                }
            });
        });
    });
}

fn apply_profile(app: &MainWindow, profile: NativeProfile) {
    let avatar_brush = profile_brush(&profile.avatar_color);
    let avatar_glyph: slint::SharedString = profile_glyph(&profile.username).into();
    app.set_profile(crate::ProfileCard {
        user_id: profile.user_id.into(),
        username: profile.username.into(),
        email: profile.email.into(),
        unit: profile.unit.into(),
        unit_id: profile.unit_id.into(),
        sessions: profile.sessions.to_string().into(),
        sessions_last_7d: profile.sessions_last_7d.to_string().into(),
        tool_calls: profile.tool_calls.to_string().into(),
        tokens: profile.consumed_tokens.to_string().into(),
        agents: profile.agents.to_string().into(),
        last_active: profile.last_active_at.into(),
        avatar_glyph,
        avatar_icon: profile.avatar_icon.into(),
        avatar_color: profile.avatar_color.into(),
        avatar_brush,
    });
    // The sidebar avatar and the settings row now hold a real identity; until
    // this point they show a neutral placeholder rather than a wrong glyph.
    app.set_profile_ready(true);
    crate::startup_point("profile_ready");
}

// `avatar_color` is a `#rrggbb` preference string and Slint has no string→color
// cast, so the shell resolves the brush once here; avatar surfaces then paint a
// real color instead of re-parsing on every property change. Unknown values
// keep the backend default (`DEFAULT_AVATAR_COLOR` in `wunder-desktop`).
fn profile_brush(color: &str) -> slint::Color {
    let hex = color.trim().strip_prefix('#').unwrap_or_default();
    if hex.len() == 6 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        if let Ok(value) = u32::from_str_radix(hex, 16) {
            return slint::Color::from_rgb_u8((value >> 16) as u8, (value >> 8) as u8, value as u8);
        }
    }
    slint::Color::from_rgb_u8(0x3b, 0x82, 0xf6)
}

// The mark printed on the profile avatar bubble. The desktop ships no avatar
// artwork: `avatar_icon` is either `initial` or a `qq-avatar-NNNN` key whose web
// image set has no desktop counterpart. The Unicode symbols the old mapping
// chose (✦ ◉ ❖) had no glyph in the face the shell then bundled and rendered as
// tofu; the bundled DejaVu Sans fallback now covers them, but the signed-in
// name's first character stays the mark because it is the one glyph that is
// always distinct per user. An empty name leaves the bubble to the Slint side,
// which shows a neutral placeholder until the profile has loaded and the shared
// "me" label only once an identity is actually known.
fn profile_glyph(username: &str) -> String {
    match username.trim().chars().next() {
        Some(first) => first.to_uppercase().collect(),
        None => String::new(),
    }
}

/// Toggle one name inside the backing `VecModel` in place, keeping the model
/// identity so repeaters and snapshots see a row change instead of a list
/// swap. Returns `false` when the model is not a `VecModel` and the caller
/// must rebuild it.
fn toggle_name_in_model(selection: &ModelRc<slint::SharedString>, name: &str) -> bool {
    let Some(names) = selection
        .as_any()
        .downcast_ref::<VecModel<slint::SharedString>>()
    else {
        return false;
    };
    if let Some(position) = names.iter().position(|value| value.as_str() == name) {
        names.remove(position);
    } else {
        names.push(name.into());
    }
    true
}

/// Add or remove one tool name from the agent's selection model in place.
fn toggle_agent_tool_selection(app: &MainWindow, name: &str) {
    let selection = app.get_selected_agent_tool_names();
    if toggle_name_in_model(&selection, name) {
        return;
    }
    let mut names = selection
        .iter()
        .map(|value| value.to_string())
        .collect::<Vec<_>>();
    if let Some(position) = names.iter().position(|value| value == name) {
        names.remove(position);
    } else {
        names.push(name.to_string());
    }
    app.set_selected_agent_tool_names(string_model(names));
}

fn bind_agents(app: &MainWindow, api: Arc<NativeDesktop>) {
    let weak = app.as_weak();
    app.on_toggle_agent_tool(move |name| {
        let Some(app) = weak.upgrade() else { return };
        toggle_agent_tool_selection(&app, name.as_str());
        crate::entity_state::sync_tool_selection(&app);
        crate::agent_editor::refresh_agent_dirty(&app);
        app.invoke_queue_agent_save();
    });
    let weak = app.as_weak();
    app.on_add_agent_question(move || {
        let Some(app) = weak.upgrade() else { return };
        let mut questions = app
            .get_selected_agent_preset_questions()
            .iter()
            .map(|v| v.to_string())
            .collect::<Vec<_>>();
        if questions.len() < 12 && !app.get_agent_question_draft().trim().is_empty() {
            questions.push(app.get_agent_question_draft().trim().to_string());
            app.set_selected_agent_preset_questions(string_model(questions));
            app.set_agent_question_draft("".into());
            app.invoke_queue_agent_save();
        }
    });
    let weak = app.as_weak();
    app.on_remove_agent_question(move |index| {
        let Some(app) = weak.upgrade() else { return };
        let mut questions = app
            .get_selected_agent_preset_questions()
            .iter()
            .map(|v| v.to_string())
            .collect::<Vec<_>>();
        if let Ok(index) = usize::try_from(index) {
            if index < questions.len() {
                questions.remove(index);
                app.set_selected_agent_preset_questions(string_model(questions));
                app.invoke_queue_agent_save();
            }
        }
    });
    // §9.3 agent form: the tool switches hand back a tool name. All selection
    // bookkeeping (model, enabled flags, dirty flag, live-save queue) lives in
    // `toggle-agent-tool`; this entry only forwards.
    let weak = app.as_weak();
    app.on_toggle_agent_tool_option(move |name| {
        let Some(app) = weak.upgrade() else { return };
        app.invoke_toggle_agent_tool(name);
    });
    let weak = app.as_weak();
    let refresh_api = api.clone();
    app.on_refresh_agents(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_agents_loading() || app.get_saving() {
            return;
        }
        // Refreshing re-projects the loaded agent over the editor drafts, so
        // pending edits need the same discard confirmation as leaving.
        if app.get_agent_dirty() {
            crate::agent_editor::request_leave(
                &app,
                crate::agent_editor::LeaveAction::RefreshAgents,
            );
            return;
        }
        app.set_agents_loading(true);
        let weak = weak.clone();
        let api = refresh_api.clone();
        run_background(move || {
            let result = api.list_agents();
            let _ = weak.upgrade_in_event_loop(move |app| {
                app.set_agents_loading(false);
                match result {
                    Ok(agents) => {
                        apply_agents(&app, agents);
                        crate::startup_point("agents_ready");
                        if app.get_agents().row_count() > 0 && app.get_selected_agent() < 0 {
                            app.invoke_select_agent(0);
                        }
                        // 智能体只是被重新投影：模型的新增/保存/删除、默认模型
                        // 切换都会顺带刷新一次，这里写状态会盖掉用户刚触发的
                        // 那条结果提示（toast 由 status 桥接），所以保持安静。
                    }
                    Err(error) => show_error(&app, format!("无法同步智能体：{error}")),
                }
            });
        });
    });
}

fn bind_settings(app: &MainWindow, api: Arc<NativeDesktop>) {
    // 线程渲染压测：解析规模和个数后由 facade 顺序写入。每个完整线程提交后才会
    // 出现在当前工作区，进度更新留在工作线程之外以保持 Slint 流畅。
    let create_api = api.clone();
    let weak = app.as_weak();
    app.on_create_model(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_saving() || app.get_settings_loading() {
            return;
        }
        // 添加即落盘：生成一条完整配置并保存，成功后再选中它。新模型
        // 从第一条起就是真实配置，能正常保存/删除，不存在前端草稿行。
        crate::model_editor::create_model_now(&app, &create_api);
    });
    let weak = app.as_weak();
    app.on_setup_first_model(move || {
        let Some(app) = weak.upgrade() else { return };
        app.set_settings_active_panel(1);
        app.set_settings_open(true);
        // on_create_model refuses to run while the settings pull is loading,
        // so a request that lands mid-pull is parked and replayed by the
        // refresh completion.
        if app.get_settings_loading() {
            FIRST_MODEL_PENDING.with(|flag| flag.set(true));
            return;
        }
        app.invoke_refresh_settings();
        if app.get_settings_loading() {
            FIRST_MODEL_PENDING.with(|flag| flag.set(true));
        } else {
            // 首次引导就是一次「添加模型」：立即落库一条完整配置。若刷新
            // 被未保存的改动拦下，这里只留下页面，用户保存后再点。
            app.invoke_create_model();
        }
    });
    let weak = app.as_weak();
    let stress_api = api.clone();
    app.on_generate_stress_thread(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_stress_running() || app.get_saving() || app.get_settings_loading() {
            return;
        }
        let Ok(user_rounds) = app.get_stress_user_rounds().trim().parse::<i64>() else {
            app.set_stress_status("⚠ 用户轮次必须是正整数".into());
            return;
        };
        let Ok(model_rounds) = app.get_stress_model_rounds().trim().parse::<i64>() else {
            app.set_stress_status("⚠ 每轮模型轮次必须是正整数".into());
            return;
        };
        let Ok(count) = app.get_stress_count().trim().parse::<i64>() else {
            app.set_stress_status("⚠ 个数必须是正整数".into());
            return;
        };
        if count <= 0 {
            app.set_stress_status("⚠ 个数必须是正整数".into());
            return;
        }
        let workspace_id = usize::try_from(app.get_selected_workspace())
            .ok()
            .and_then(|index| app.get_workspaces().row_data(index))
            .map(|workspace| workspace.workspace_id.to_string());
        app.set_stress_running(true);
        app.set_stress_status(format!("正在生成 {count} 个 {user_rounds}×{model_rounds} 压测线程…").into());
        let weak = app.as_weak();
        let api = stress_api.clone();
        std::thread::spawn(move || {
            let total = user_rounds;
            let progress_app = weak.clone();
            let mut last_report = std::time::Instant::now();
            let result = api.generate_stress_threads(
                user_rounds,
                model_rounds,
                count,
                workspace_id.as_deref(),
                move |current, done, items| {
                    // 节流到约每 300ms 一次；批量写入在两次报告之间全速进行。
                    let now = std::time::Instant::now();
                    if done >= total || now.duration_since(last_report).as_millis() >= 300 {
                        last_report = now;
                        let weak = progress_app.clone();
                        let _ = weak.upgrade_in_event_loop(move |app| {
                            app.set_stress_status(
                                format!(
                                    "正在生成第 {current}/{count} 个… 已完成 {done}/{total} 轮次，写入 {items} 条消息"
                                )
                                .into(),
                            );
                        });
                    }
                },
            );
            let _ = weak.upgrade_in_event_loop(move |app| {
                app.set_stress_running(false);
                match result {
                    Ok(stats) => {
                        let user_turns = stats.iter().map(|entry| entry.user_turns).sum::<i64>();
                        let items = stats.iter().map(|entry| entry.items).sum::<i64>();
                        let tool_calls = stats.iter().map(|entry| entry.tool_calls).sum::<i64>();
                        let text = format!(
                            "已生成 {} 个线程，共 {user_turns} 轮用户轮次、{items} 条消息、{tool_calls} 次工具调用。",
                            stats.len(),
                        );
                        app.set_stress_status(text.clone().into());
                        app.set_dialog_title("压测线程已生成".into());
                        app.set_dialog_text(
                            format!("{text}\n\n线程已写入当前工作区，可在会话列表中打开。").into(),
                        );
                        app.set_dialog_open(true);
                        app.invoke_refresh_chat();
                        // A catalogue read can already be in flight when the
                        // final bulk transaction makes these sessions visible.
                        // Schedule one bounded follow-up after it has settled
                        // so a generated thread appears in the current work
                        // area without requiring manual navigation.
                        let refresh = app.as_weak();
                        slint::Timer::single_shot(std::time::Duration::from_millis(350), move || {
                            if let Some(app) = refresh.upgrade() {
                                app.invoke_refresh_chat();
                            }
                        });
                    }
                    Err(error) => {
                        app.set_stress_status(format!("⚠ 生成失败：{error}").into());
                    }
                }
            });
        });
    });
    // §9.1 settings search. Slint 1.18 has neither substring tests nor bitwise
    // operators, so the query is matched here and the result comes back as one
    // boolean per §9.2 category.
    let weak = app.as_weak();
    app.on_filter_settings_categories(move |query| {
        let Some(app) = weak.upgrade() else { return };
        let flags = crate::settings_search::category_flags(&query);
        app.set_settings_category_flags(ModelRc::new(VecModel::from(flags)));
    });
    let weak = app.as_weak();
    let refresh_api = api.clone();
    app.on_refresh_settings(move || {
        let Some(app) = weak.upgrade() else { return };
        if crate::model_editor::defer_refresh(&app) {
            return;
        }
        if app.get_settings_loading() || app.get_saving() {
            return;
        }
        app.set_settings_loading(true);
        app.set_status("正在同步…".into());
        let weak = weak.clone();
        let api = refresh_api.clone();
        run_background(move || {
            // The settings pull doubles as the cloud-status pull (§6.1): the
            // settings card and the sidebar quota badge stay in sync with one
            // refresh, and a cloud error never blocks the settings payload.
            let result = api.get_desktop_settings();
            let cloud = api.cloud_status();
            let _ = weak.upgrade_in_event_loop(move |app| {
                match result {
                    Ok(settings) => {
                        apply_settings(&app, settings);
                        crate::startup_point("settings_ready");
                    }
                    Err(error) => show_error(&app, format!("无法读取本地设置：{error}")),
                }
                match cloud {
                    Ok(status) => push_cloud_status(&app, status),
                    Err(_) => {}
                }
                app.set_settings_loading(false);
                // A first-run setup tap made during the pull lands here; the
                // page may have been closed again in the meantime.
                if FIRST_MODEL_PENDING.with(|flag| flag.replace(false)) && app.get_settings_open() {
                    app.invoke_create_model();
                }
            });
        });
    });
    crate::model_editor::install(app, api.clone());
    let weak = app.as_weak();
    let delete_api = api.clone();
    app.on_delete_model(move |key| {
        let Some(app) = weak.upgrade() else { return };
        let key = key.trim().to_string();
        if crate::model_editor::defer_delete(&app, key.clone()) {
            return;
        }
        if app.get_saving() || app.get_settings_loading() || app.get_agents_loading() {
            return;
        }
        if key.is_empty() {
            return;
        }
        app.set_saving(true);
        let weak = weak.clone();
        let api = delete_api.clone();
        run_background(move || {
            let result = api.delete_model(&key);
            let _ = weak.upgrade_in_event_loop(move |app| {
                app.set_saving(false);
                match result {
                    Ok(settings) => {
                        apply_settings(&app, settings);
                        // 删除语音/图像等模型会让对应工具从目录里消失。
                        crate::tools_ui::invalidate_catalog(&app);
                        app.set_status("模型配置已删除".into());
                        app.invoke_refresh_agents();
                    }
                    Err(error) => {
                        show_error(&app, format!("无法删除模型配置：{}", error));
                    }
                }
            });
        });
    });
    let weak = app.as_weak();
    let default_api = api.clone();
    app.on_set_default_model(move |key| {
        let Some(app) = weak.upgrade() else { return };
        if crate::model_editor::defer_default(&app, key.to_string()) {
            return;
        }
        if app.get_saving() || app.get_settings_loading() || app.get_agents_loading() {
            return;
        }
        // Optimistic switch: project the picked card into the composer label in
        // the same frame; persistence races behind and reverts on failure.
        let previous_key = app.get_settings_model_key().to_string();
        crate::entity_state::restore_model(&app, &key);
        app.set_saving(true);
        let weak = weak.clone();
        let api = default_api.clone();
        run_background(move || {
            let result = api.set_default_model(&key);
            let _ = weak.upgrade_in_event_loop(move |app| {
                app.set_saving(false);
                match result {
                    Ok(settings) => {
                        apply_settings(&app, settings);
                        crate::entity_state::restore_model(&app, &key);
                        let message = app
                            .global::<crate::I18n>()
                            .get_st_model_default_updated()
                            .to_string();
                        app.set_status(message.as_str().into());
                        show_toast(&app, message, 1);
                        app.invoke_refresh_agents();
                    }
                    Err(error) => {
                        crate::entity_state::restore_model(&app, &previous_key);
                        show_error(&app, format!("无法更新默认模型：{error}"));
                    }
                }
            });
        });
    });
    let weak = app.as_weak();
    let order_api = api.clone();
    app.on_move_model(move |from, delta| {
        let Some(app) = weak.upgrade() else { return };
        let Ok(from) = usize::try_from(from) else {
            return;
        };
        let count = app.get_models().iter().count();
        if from >= count || count == 0 {
            return;
        }
        let to = (from as i64 + i64::from(delta)).clamp(0, count as i64 - 1) as usize;
        reorder_models(&app, from, to, &order_api);
    });
}

/// 把模型从 `from` 挪到 `to`：先投影（高亮跟着模型走），再按新顺序落库。
/// 「添加模型后排到首位」也走这里，列表顺序只有这一套写法。
pub(crate) fn reorder_models(app: &MainWindow, from: usize, to: usize, api: &Arc<NativeDesktop>) {
    let mut rows = app.get_models().iter().collect::<Vec<_>>();
    if from >= rows.len() || to >= rows.len() || from == to {
        return;
    }
    let row = rows.remove(from);
    rows.insert(to, row);
    // The highlight follows the model, not the slot it occupied.
    let selected_key = app.get_settings_model_key().to_string();
    let selected = rows
        .iter()
        .position(|entry| entry.key == selected_key)
        .map(|index| index as i32)
        .unwrap_or(-1);
    app.set_selected_model(selected);
    let keys: Vec<String> = rows.iter().map(|entry| entry.key.to_string()).collect();
    model_catalogue().set(app, rows);
    let weak = app.as_weak();
    let api = api.clone();
    run_background(move || {
        if let Err(error) = api.save_model_order(&keys) {
            let _ = weak.upgrade_in_event_loop(move |app| {
                show_error(&app, format!("无法保存模型排序：{error}"))
            });
        }
    });
}

/// 新加的模型排到列表最上面：用户刚点完「添加模型」，视线就在列表顶部。
pub(crate) fn promote_model(app: &MainWindow, key: &str, api: &Arc<NativeDesktop>) {
    let Some(from) = app.get_models().iter().position(|entry| entry.key == key) else {
        return;
    };
    if from > 0 {
        reorder_models(app, from, 0, api);
    }
}

fn apply_agents(app: &MainWindow, agents: Vec<AgentRecord>) {
    let selected = usize::try_from(app.get_selected_agent())
        .ok()
        .and_then(|index| app.get_agents().row_data(index))
        .map(|agent| agent.id)
        .unwrap_or_default();
    replace_agents(app, agents.into_iter().map(agent_record_to_card).collect());
    crate::entity_state::restore_agent(app, &selected);
    crate::navigation_ui::project(app);
}

/// Install a projected agent list. Shared with the save path so both routes
/// produce identical cards.
pub(crate) fn replace_agents(app: &MainWindow, cards: Vec<AgentCard>) {
    app.set_agents(model_from(cards));
}

pub(crate) fn agent_record_to_card(agent: AgentRecord) -> AgentCard {
    let tone = avatar_tone(&agent.icon_color);
    let icon_config = agent.icon_config.to_payload();
    let icon_image = crate::avatar_ui::avatar_visual(&agent.icon_config);
    AgentCard {
        goal_active: false,
        id: agent.id.into(),
        name: agent.name.into(),
        description: agent.description.into(),
        model: agent.model.into(),
        system_prompt: agent.system_prompt.into(),
        status: agent.status.into(),
        icon_glyph: agent.icon_glyph.into(),
        icon_tone: tone,
        icon_config: icon_config.into(),
        icon_image,
        tool_count: agent.tool_names.len() as i32,
        tool_names: string_model(agent.tool_names.clone()),
        preset_questions: string_model(agent.preset_questions.clone()),
        approval_mode: agent.approval_mode.into(),
        preview_skill: agent.preview_skill,
        silent: agent.silent,
        prefer_mother: agent.prefer_mother,
        preset_question_count: agent.preset_questions.len() as i32,
    }
}

fn avatar_tone(color: &str) -> i32 {
    match color.trim().to_ascii_lowercase().as_str() {
        "#f97316" | "#ef4444" | "#ec4899" | "#8b5cf6" => 1,
        "#3b82f6" => 3,
        "#10b981" => 2,
        _ => 1,
    }
}

pub(crate) fn apply_settings(app: &MainWindow, settings: DesktopSettings) {
    crate::dive::apply_settings(app, &settings.automation);
    let projecting = app.get_model_projecting();
    app.set_model_projecting(true);
    let selected = app.get_settings_model_key();
    app.set_workspace_root(settings.workspace_root.into());
    app.set_runtime_language(settings.language.into());
    // 界面语言：窗口的 `ui-zh` 由 `runtime-language` 派生，回调负责落到
    // `I18n.zh`。`apply_settings` 是启动加载、设置页保存、补充包导入的唯一
    // 投影入口，所以在这里显式推一次，不依赖 `changed` 的触发时序。
    crate::ui_language::apply(&app);
    // 帮助窗口独立持有一份手册语言，跟随这里的界面语言变化。
    crate::help_browser::sync_language(&app);
    app.set_runtime_theme(settings.theme.clone().into());
    app.set_runtime_send_key(settings.send_key.into());
    app.set_update_source(settings.update_source.into());
    app.set_close_action(settings.close_action.into());
    app.set_autostart_enabled(settings.autostart_enabled);
    crate::tray::set_notice_enabled(settings.tray_notice_enabled);
    app.set_runtime_font_size(settings.font_size as f32);
    // Theme tokens are bindings over the palette/font-scale globals, so the
    // whole shell re-renders in the new accent and chat font scale at once.
    let theme_global = app.global::<crate::Theme>();
    theme_global.set_palette(normalize_palette(&settings.theme).into());
    theme_global.set_font_scale(settings.font_size.clamp(12, 20) as f32 / 14.0);
    // One table drives both the editable field and its "effective" companion: a
    // field without an explicit override is pre-filled with the auto-detected
    // binary (supplement or system), so the real path is visible in place rather
    // than as a hint. The save path drops values equal to the effective one, so
    // merely viewing the resolved path never freezes it into a custom override.
    let effective = |tool: &str| {
        settings
            .tool_status
            .iter()
            .find(|entry| entry.tool == tool)
            .map(|entry| entry.effective.clone())
            .unwrap_or_default()
    };
    let display = |configured: String, tool: &str| {
        if configured.trim().is_empty() {
            effective(tool)
        } else {
            configured
        }
    };
    app.set_runtime_python(display(settings.python_path.clone(), "python").into());
    app.set_runtime_git(display(settings.git_path.clone(), "git").into());
    app.set_runtime_rg(display(settings.rg_path.clone(), "rg").into());
    app.set_runtime_ffmpeg(display(settings.ffmpeg_path.clone(), "ffmpeg").into());
    app.set_runtime_browser(display(settings.browser_path.clone(), "browser").into());
    app.set_runtime_node(display(settings.node_path.clone(), "node").into());
    app.set_runtime_bash(display(settings.bash_path.clone(), "bash").into());
    app.set_runtime_shell(display(settings.shell_path.clone(), "powershell").into());
    app.set_runtime_python_effective(effective("python").into());
    app.set_runtime_git_effective(effective("git").into());
    app.set_runtime_rg_effective(effective("rg").into());
    app.set_runtime_ffmpeg_effective(effective("ffmpeg").into());
    app.set_runtime_browser_effective(effective("browser").into());
    app.set_runtime_node_effective(effective("node").into());
    app.set_runtime_bash_effective(effective("bash").into());
    app.set_runtime_shell_effective(effective("powershell").into());
    // The catalogue object projects the composer's full model list and mirrors
    // its size for the picker's "empty list" versus "nothing configured" split.
    app.set_virtual_replay_logs(string_model(settings.virtual_replay_logs));
    model_catalogue().set(
        app,
        settings.models.into_iter().map(to_model_card).collect(),
    );
    crate::dive::refresh_role_options(&app);
    if !crate::model_editor::has_unsaved(app)
        || !app.get_models().iter().any(|model| model.key == selected)
    {
        crate::entity_state::restore_model(app, &selected);
    }
    let current = app.get_selected_model_key();
    let inherited = app.get_selected_agent_model();
    let models = app.get_composer_models();
    let fallback = models
        .iter()
        .find(|model| model.is_default)
        .or_else(|| models.iter().find(|model| !model.is_cloud));
    if current.is_empty() {
        if !models.iter().any(|model| model.key == inherited) {
            app.set_selected_agent_model(fallback.map(|model| model.key).unwrap_or_default());
        }
    } else if models.iter().any(|model| model.key == current) {
        select_model_key(app, &current);
    } else {
        select_model_key(
            app,
            fallback.map(|model| model.key).unwrap_or_default().as_str(),
        );
    }
    app.set_model_projecting(projecting);
}

fn to_model_card(model: wunder_desktop::ModelRecord) -> crate::ModelCard {
    let is_cloud = model.key.starts_with("cloud/") || model.provider == "wunder_cloud";
    // 子智能体能力块：旧配置没有这一块，投影时按「未启用 / 4」补齐，编辑器
    // 不会因为缺省值而显示空上限。
    let subagent = crate::model_subagent::SubagentCapability::from_record(
        model.subagent_enabled,
        model.subagent_max_concurrent.as_str(),
    );
    crate::ModelCard {
        key: model.key.into(),
        provider: model.provider.into(),
        vendor: model.vendor.into(),
        model: model.model.into(),
        base_url: model.base_url.into(),
        model_type: model.model_type.into(),
        has_api_key: model.has_api_key,
        is_default: model.is_default,
        disabled: !model.enabled,
        // Synthesized cloud entries (`cloud/<id>`) carry the badge and stay
        // read-only in the editor; the shell also greys them in the picker
        // while the cloud session is missing or expired.
        is_cloud,
        temperature: model.temperature.into(),
        timeout_s: model.timeout_s.into(),
        max_output: model.max_output.into(),
        thinking_token_budget: model.thinking_token_budget.into(),
        max_rounds: model.max_rounds.into(),
        max_context: model.max_context.into(),
        history_compaction_ratio: model.history_compaction_ratio.into(),
        reasoning_effort: model.reasoning_effort.into(),
        simulation_speed: model.simulation_speed.into(),
        support_vision: model.support_vision,
        support_hearing: model.support_hearing,
        stream_include_usage: model.stream_include_usage,
        api_mode: model.api_mode.into(),
        tool_call_mode: model.tool_call_mode.into(),
        tts_voice: model.tts_voice.into(),
        tts_response_format: model.tts_response_format.into(),
        tts_speed: model.tts_speed.into(),
        tts_instructions: model.tts_instructions.into(),
        asr_language: model.asr_language.into(),
        asr_response_format: model.asr_response_format.into(),
        asr_temperature: model.asr_temperature.into(),
        asr_prompt: model.asr_prompt.into(),
        image_default_size: model.image_default_size.into(),
        image_max_size: model.image_max_size.into(),
        image_output_format: model.image_output_format.into(),
        image_steps: model.image_steps.into(),
        image_guidance_scale: model.image_guidance_scale.into(),
        image_negative_prompt: model.image_negative_prompt.into(),
        video_size: model.video_size.into(),
        video_seconds: model.video_seconds.into(),
        video_fps: model.video_fps.into(),
        video_num_frames: model.video_num_frames.into(),
        video_negative_prompt: model.video_negative_prompt.into(),
        video_steps: model.video_steps.into(),
        video_guidance_scale: model.video_guidance_scale.into(),
        video_guidance_scale_2: model.video_guidance_scale_2.into(),
        video_boundary_ratio: model.video_boundary_ratio.into(),
        video_flow_shift: model.video_flow_shift.into(),
        video_frame_interpolation: model.video_frame_interpolation,
        video_sync_mode: model.video_sync_mode,
        subagent_enabled: subagent.enabled,
        subagent_max_concurrent: subagent.max_text().into(),
    }
}

/// Map a persisted theme value onto a `Theme.palette` name. Only the accent
/// family is selectable: the settings card offers forest (森林, mint green),
/// mountain (山地, light grey), deep-sea (深海, the dark palette) and
/// terracotta (橙汁); the legacy "light"/"eva-orange" values, and anything
/// unrecognised, resolve to the 橙汁 default. 橙汁 的色值以本文件的
/// design_tokens.slint 为准。
fn normalize_palette(theme: &str) -> &'static str {
    match theme.trim() {
        "forest" => "forest",
        "mountain" => "mountain",
        "deep-sea" => "deep-sea",
        "minimal" => "minimal",
        "tech-blue" => "tech-blue",
        _ => "terracotta",
    }
}

pub(crate) fn select_model_key(app: &MainWindow, key: &str) {
    let models = app.get_composer_models();
    let model = models
        .iter()
        .find(|model| model.key == key)
        .unwrap_or_default();
    // `apply_settings` is the only catalogue projection, and it runs on its own
    // worker: on a slow disk the opened thread's snapshot can land first, when
    // the catalogue is still empty. The key is the composer label, so clearing
    // it here made a pinned thread read as the inherited/default model until the
    // user reopened it. Keep the pin while no catalogue is projected; the
    // settings projection re-enters this helper with the same key and fills the
    // remaining fields.
    if model.key.is_empty() && !key.is_empty() && models.row_count() == 0 {
        app.set_selected_model_key(key.into());
        return;
    }
    // This helper is used by the composer and session restore. Keep the
    // composer projection updated without routing through the settings
    // editor selection callback.
    app.set_selected_model_key(model.key);
    app.set_selected_model_provider(model.provider);
    app.set_selected_model_name(model.model);
    app.set_selected_model_base_url(model.base_url);
    app.set_selected_model_type(model.model_type);
    app.set_selected_model_is_default(model.is_default);
}

/// The model catalogue, kept natively so the settings projection and the
/// composer's picker always render the same list from one source.
pub(crate) struct ModelCatalogue;

thread_local! {
    /// One catalogue per UI thread. The native shell owns exactly one
    /// `MainWindow` on this thread, and `apply_settings` is reached from three
    /// modules that all already share that window; a thread-local keeps the
    /// list beside it instead of threading a handle through every settings
    /// callback.
    static MODEL_CATALOGUE: Rc<ModelCatalogue> = Rc::new(ModelCatalogue);
    /// A first-run setup request made while the settings pull was still in
    /// flight; the refresh completion opens the new-model draft once the
    /// loading guard clears.
    static FIRST_MODEL_PENDING: Cell<bool> = Cell::new(false);
}

/// The UI thread's model catalogue.
pub(crate) fn model_catalogue() -> Rc<ModelCatalogue> {
    MODEL_CATALOGUE.with(Rc::clone)
}

impl ModelCatalogue {
    /// Replaces the catalogue and projects the composer's full view. Every row
    /// here is a stored config: there is no front-end-only draft to keep.
    pub(crate) fn set(&self, app: &MainWindow, models: Vec<crate::ModelCard>) {
        let rows = models;
        let selectable = rows
            .iter()
            .filter(|model| {
                // Only the type and the disabled flag keep a row out of the
                // picker. A blank model name is still a usable chat entry —
                // the seeded 虚拟模型 carries no name and the runtime resolves
                // it from the provider.
                model.model_type.eq_ignore_ascii_case("llm") && !model.disabled
            })
            .cloned()
            .collect::<Vec<_>>();
        // The seeded 虚拟模型 (provider `virtual_replay`) is always present but
        // cannot reach a real LLM; while it is the only chat entry the composer
        // band offers the first-run setup path. The literal mirrors
        // services::virtual_llm::VIRTUAL_REPLAY_PROVIDER.
        app.set_needs_model_setup(
            !selectable.is_empty()
                && selectable
                    .iter()
                    .all(|model| model.provider == "virtual_replay"),
        );
        app.set_model_catalogue_count(selectable.len() as i32);
        app.set_composer_models(model_from(selectable));
        app.set_models(model_from(rows));
    }
}

pub(crate) fn model_from<T: Clone + 'static>(rows: Vec<T>) -> ModelRc<T> {
    ModelRc::from(Rc::new(VecModel::from(rows)))
}

fn string_model(rows: Vec<String>) -> ModelRc<slint::SharedString> {
    model_from(rows.into_iter().map(Into::into).collect())
}

pub(crate) fn run_background(task: impl FnOnce() + Send + 'static) {
    std::thread::spawn(task);
}

pub(crate) fn show_error(app: &MainWindow, error: String) {
    app.set_status(format!("错误：{}", error).into());
    // 状态栏在设置页打开时被遮住大半，错误必须走浮层才看得见。
    show_toast(app, error, 2);
}

/// Show short-lived feedback through the shell-owned toast layer. Unlike the
/// legacy info dialog this stays above the settings overlay and does not block
/// the editor while a probe result is being read.
pub(crate) fn show_toast(app: &MainWindow, message: String, kind: i32) {
    crate::feedback::notify(app, message, kind);
}

#[cfg(test)]
mod tests {
    use super::{
        normalize_palette, profile_brush, profile_glyph, rank_candidate_options,
        toggle_name_in_model,
    };

    /// The backend default (`DEFAULT_AVATAR_COLOR` in `wunder-desktop`), which
    /// every unreadable preference falls back to.
    const DEFAULT_BRUSH: slint::Color = slint::Color::from_rgb_u8(0x3b, 0x82, 0xf6);

    #[test]
    fn tool_toggle_mutates_the_backing_vecmodel_instead_of_swapping_it() {
        use slint::{Model, ModelExt, ModelRc, SharedString, VecModel};
        let selection = ModelRc::new(VecModel::from(vec![
            SharedString::from("read_file"),
            SharedString::from("run_shell"),
        ]));
        let identity = selection.clone();
        assert!(toggle_name_in_model(&selection, "web_search"));
        assert!(toggle_name_in_model(&selection, "read_file"));
        assert_eq!(
            selection.iter().map(|v| v.to_string()).collect::<Vec<_>>(),
            vec!["run_shell".to_string(), "web_search".to_string()]
        );
        // The model keeps its identity: a repeater bound to it must see row
        // changes, never a list swap. `ModelRc` equality is pointer equality.
        assert_eq!(selection, identity);
        // Removing an existing name also happens in place; the result reports
        // "mutated in place", not "the name is present".
        assert!(toggle_name_in_model(&selection, "run_shell"));
        assert_eq!(
            selection.iter().map(|v| v.to_string()).collect::<Vec<_>>(),
            vec!["web_search".to_string()]
        );
        // A non-VecModel cannot be mutated in place and asks for a rebuild.
        let filtered = slint::ModelRc::new(
            slint::VecModel::from(vec![SharedString::from("read_file")])
                .filter(Box::new(|v: &SharedString| v.as_str() != "run_shell")
                    as Box<dyn Fn(&SharedString) -> bool>),
        );
        assert!(!toggle_name_in_model(&filtered, "web_search"));
    }

    #[test]
    fn candidate_ranking_puts_prefix_hits_first_then_contains_hits() {
        use slint::SharedString;
        let options = vec![
            SharedString::from("gpt-4o-mini"),
            SharedString::from("o3-mini"),
            SharedString::from("gpt-4.1"),
            SharedString::from("mini-embed"),
        ];
        let order = |typed: &str| {
            rank_candidate_options(&options, typed)
                .iter()
                .map(|option| option.to_string())
                .collect::<Vec<_>>()
        };
        // 前缀命中（不区分大小写）排前，同档保持上游原顺序，其余留在末尾。
        assert_eq!(
            order("GPT"),
            vec!["gpt-4o-mini", "gpt-4.1", "o3-mini", "mini-embed"]
        );
        // 前缀命中优先于包含命中；两者都不命中的留在末尾并保持原序。
        assert_eq!(
            order("mini"),
            vec!["mini-embed", "gpt-4o-mini", "o3-mini", "gpt-4.1"]
        );
        // 未输入时不改动候选顺序，也不删候选。
        assert_eq!(
            order("  "),
            vec!["gpt-4o-mini", "o3-mini", "gpt-4.1", "mini-embed"]
        );
    }

    #[test]
    fn composer_catalogue_includes_nondefault_llms_and_excludes_disabled_models() {
        use slint::Model;
        let _ui = crate::test_support::lock();
        crate::register_bundled_font().expect("bundled font");
        let app = crate::MainWindow::new().expect("window");
        let card = |key: &str| crate::ModelCard {
            key: key.into(),
            model: "sample-model".into(),
            model_type: "llm".into(),
            ..Default::default()
        };
        let mut disabled = card("disabled-model");
        disabled.disabled = true;
        let mut embedding = card("embedding-model");
        embedding.model_type = "embedding".into();
        // The seeded 虚拟模型 has no model name; it is still a chat entry.
        let mut nameless = card("虚拟模型");
        nameless.model = "".into();
        let draft = card("draft-model");
        app.set_selected_model_card(draft);
        app.set_selected_model(0);
        app.set_models(super::model_from(vec![card("extra-model")]));
        super::model_catalogue().set(
            &app,
            vec![card("extra-model"), disabled, embedding, nameless],
        );
        assert_eq!(app.get_composer_models().row_count(), 2);
        assert_eq!(
            app.get_composer_models().row_data(0).unwrap().key,
            "extra-model"
        );
        assert_eq!(
            app.get_composer_models().row_data(1).unwrap().key,
            "虚拟模型",
            "a blank model name does not hide the entry"
        );
        assert_eq!(app.get_model_catalogue_count(), 2);
        assert_eq!(app.get_models().row_count(), 4);
        assert!(!app.get_needs_model_setup());
        // Only the seeded virtual replay model: the first-run setup banner
        // turns on; any real chat entry turns it back off.
        let mut virtual_only = card("虚拟模型");
        virtual_only.provider = "virtual_replay".into();
        super::model_catalogue().set(&app, vec![virtual_only]);
        assert!(app.get_needs_model_setup());
        super::model_catalogue().set(&app, vec![card("extra-model")]);
        assert!(!app.get_needs_model_setup());
        super::select_model_key(&app, "extra-model");
        assert_eq!(app.get_selected_model_key(), "extra-model");
        super::select_model_key(&app, "missing-model");
        assert!(app.get_selected_model_key().is_empty());
        // 启动竞态：线程快照可能先于设置投影到达，此时目录还是空的。线程钉选
        // 的 key 必须保留（它就是输入区标签），否则会先回落到默认模型，只有
        // 重新打开线程才恢复。
        super::model_catalogue().set(&app, Vec::new());
        super::select_model_key(&app, "thread-pinned");
        assert_eq!(app.get_selected_model_key(), "thread-pinned");
        assert!(app.get_selected_model_name().is_empty());
        // 目录补齐后，投影同一 key 会补全其余字段而不是继续显示缺失态。
        super::model_catalogue().set(&app, vec![card("thread-pinned")]);
        super::select_model_key(&app, "thread-pinned");
        assert_eq!(app.get_selected_model_key(), "thread-pinned");
        assert_eq!(app.get_selected_model_name(), "sample-model");
    }

    /// 模型页的提供方下拉按类型收敛（对齐 web/modules/llm.js 的
    /// PROVIDER_PRESETS_BY_TYPE）：图像/语音只剩 vllm_omni 与 gufo，ASR 额外
    /// 保留 whisper_cpp，语言模型保留 chat 提供方，切换到非语言模型时的兜底
    /// 提供方是 vllm_omni。
    #[test]
    fn provider_presets_follow_the_model_type() {
        use slint::{ComponentHandle, Model};
        let _ui = crate::test_support::lock();
        crate::register_bundled_font().expect("bundled font");
        let app = crate::MainWindow::new().expect("window");
        let presets = app.global::<crate::ModelPresets>();
        let names = |kind: &str| {
            presets
                .invoke_for_type(kind.into())
                .iter()
                .map(|name| name.to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            names("image"),
            vec!["vllm_omni".to_string(), "gufo".to_string()]
        );
        assert_eq!(names("video"), vec!["vllm_omni".to_string()]);
        assert_eq!(names("decision"), vec!["laya".to_string()]);
        assert_eq!(
            names("tts"),
            vec!["vllm_omni".to_string(), "gufo".to_string()]
        );
        assert_eq!(
            names("asr"),
            vec![
                "vllm_omni".to_string(),
                "gufo".to_string(),
                "whisper_cpp".to_string()
            ]
        );
        assert!(names("embedding").contains(&"vllm_omni".to_string()));
        assert!(names("embedding").contains(&"gufo".to_string()));
        assert!(!names("embedding").contains(&"anthropic".to_string()));
        assert!(names("llm").contains(&"deepseek".to_string()));
        assert!(names("llm").contains(&"gufo".to_string()));
        assert!(!names("llm").contains(&"vllm_omni".to_string()));
        assert_eq!(names(""), names("llm"), "an empty type reads as llm");
        assert_eq!(presets.invoke_default_provider("image".into()), "vllm_omni");
        assert_eq!(presets.invoke_default_provider("asr".into()), "vllm_omni");
        assert_eq!(presets.invoke_default_provider("decision".into()), "laya");
        assert_eq!(
            presets.invoke_base_url("laya".into()),
            "http://127.0.0.1:8000"
        );
        assert_eq!(
            presets.invoke_default_provider("llm".into()),
            "openai_compatible"
        );
        assert_eq!(
            presets.invoke_default_provider("".into()),
            "openai_compatible"
        );
    }

    #[test]
    fn profile_glyph_takes_the_first_name_character() {
        assert_eq!(profile_glyph("  示例用户 "), "示");
        assert_eq!(profile_glyph("ada"), "A");
        // An unknown name leaves the mark to the shared "me" label.
        assert_eq!(profile_glyph(""), "");
        assert_eq!(profile_glyph("   "), "");
    }

    #[test]
    fn profile_brush_reads_the_hex_preference() {
        assert_eq!(
            profile_brush("#6f6aed"),
            slint::Color::from_rgb_u8(0x6f, 0x6a, 0xed)
        );
        assert_eq!(profile_brush(" #3B82F6 "), DEFAULT_BRUSH);
    }

    #[test]
    fn profile_brush_keeps_the_default_for_unusable_values() {
        for value in ["", "  ", "red", "#12345", "#1234567", "#zzzzzz", "#12345g"] {
            assert_eq!(profile_brush(value), DEFAULT_BRUSH, "value {value:?}");
        }
    }

    /// Every palette id the settings card writes must survive the restart
    /// round trip; one that `normalize_palette` drops silently comes back
    /// terracotta.
    #[test]
    fn the_four_selectable_palettes_survive_a_restart() {
        for palette in ["terracotta", "forest", "mountain", "deep-sea"] {
            assert_eq!(normalize_palette(palette), palette);
            assert_eq!(normalize_palette(&format!(" {palette} ")), palette);
        }
        assert_eq!(normalize_palette("light"), "terracotta");
        assert_eq!(normalize_palette("nonsense"), "terracotta");
    }
}
