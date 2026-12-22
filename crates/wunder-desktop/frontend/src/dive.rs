//! Dive 桌面快操输入条控制器。
//!
//! 独立浮窗（`ui/dive_bar.slint`）只负责输入、状态与确认；真正的执行
//! 仍走 `NativeDesktop` 的线程事件流与运行时工具（桌面控制、桌面计划、
//! 桌面定位、桌面循环点击）。开关、热键与工具上限来自 `tools.automation`
//! （`AutomationSettings`），由设置页「自动化」分类保存。

use crate::{DiveBar, DiveLogRow, MainWindow, Theme};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::{Duration, Instant};
use wunder_desktop::{
    AutomationSettings, NativeChatEvent, NativeChatInput, NativeDesktop, NativeStream,
};

thread_local! {
    static DIVE: RefCell<Option<Rc<RefCell<State>>>> = const { RefCell::new(None) };
}

static EXPORT_PICKING: AtomicBool = AtomicBool::new(false);

/// 手动单次语音识别（关闭全双工后由语音按钮或 F3 触发）。
struct Voice {
    stop: Arc<AtomicBool>,
    rx: Receiver<Result<String, String>>,
}

struct State {
    api: Arc<NativeDesktop>,
    main: slint::Weak<MainWindow>,
    bar: Option<DiveBar>,
    bar_visible: bool,
    bar_placed: bool,
    /// 用户亲手拖动过输入条：后续唤出保留用户放下的位置。
    bar_user_positioned: bool,
    /// 用户拖动后的窗口外框位置；重新显示时若窗口管理器重新摆放，用它恢复。
    bar_position: Option<(i32, i32)>,
    hotkey: Option<crate::global_hotkey::HotkeyHandle>,
    hotkey_name: String,
    /// 手动语音识别的全局 F3 快捷键（仅总开关与手动语音开关都开启时注册）。
    manual_hotkey: Option<crate::global_hotkey::HotkeyHandle>,
    manual_hotkey_name: String,
    last_manual_hotkey: Option<Instant>,
    settings: AutomationSettings,
    session_id: Option<String>,
    stream: Option<NativeStream>,
    running: bool,
    answer: String,
    tool_calls: usize,
    approval_id: String,
    voice: Option<Voice>,
    duplex: Option<crate::voice_duplex::DuplexVoice>,
    duplex_failed: bool,
    duplex_retry_at: Option<Instant>,
    voice_paused: bool,
    playback: Option<crate::audio_playback::Playback>,
    tts_rx: Option<Receiver<Result<Vec<u8>, String>>>,
    last_escape: Option<Instant>,
    #[allow(dead_code)]
    poll: Rc<slint::Timer>,
    /// 设置页「运行日志」只读投影：有界的最近执行记录（新的在后）。
    logs: Vec<DiveLogRow>,
    /// 与 `logs` 同步的增量模型：新增/淘汰单条日志时只改这一行，避免每次
    /// 事件都重建整份 200 行 VecModel 让设置页列表抖动。
    logs_model: Rc<VecModel<DiveLogRow>>,
    /// 本次进程内的完整结构化诊断事件；重启自然重置，导出前不落盘。
    detail_log: crate::dive_log::DiveLog,
    /// 输入条首次显示后的圆角区域与防截屏标记只需应用一次。
    bar_protected: bool,
    /// Dive 会话当前上下文占用与模型窗口容量（token），用于信息条百分比。
    context_used: Option<f64>,
    context_capacity: Option<f64>,
    /// Dive 会话累计消耗的额度（模型请求次数）。
    credits: i64,
    /// 任务执行期间收到、尚未交付给模型的语音指令（按到达顺序，完成后合并发送）。
    pending_voice: VecDeque<String>,
    /// 最近的指令与模型回复摘要，供任务中语音可寻址性复核参考。
    recent_dialogue: VecDeque<String>,
    /// 已提前执行的幂等快动作；定稿用 utterance ID 与动作指纹去重。
    early_fast: Option<EarlyFastAction>,
    /// 进行中的语音语义复核；新语音开口或任务切换时丢弃旧结果。
    voice_check: Option<VoiceCheck>,
    voice_check_seq: u64,
    /// 监听图标声波动画相位，由 40ms 时钟推进；未监听时归零。
    voice_anim: f32,
}

const MAX_RECENT_DIALOGUE: usize = 6;

/// 后台语音复核请求：序号用于丢弃过时结果，`transcript` 为待复核文本。
struct VoiceCheck {
    seq: u64,
    transcript: String,
    rx: Receiver<Result<String, String>>,
}

struct EarlyFastAction {
    utterance_id: u64,
    fingerprint: String,
}

fn early_matches_commit(early: &EarlyFastAction, id: u64, text: &str) -> bool {
    early.utterance_id == id
        && wunder_server::dive_fast::parse_dive_fast_action(text)
            .is_some_and(|action| action.fingerprint() == early.fingerprint)
}

fn state() -> Option<Rc<RefCell<State>>> {
    DIVE.with(|slot| slot.borrow().clone())
}

pub fn install(app: &MainWindow, api: Arc<NativeDesktop>) {
    let poll = Rc::new(slint::Timer::default());
    {
        let weak = Rc::downgrade(&poll);
        let _ = weak;
    }
    let logs_model = Rc::new(VecModel::from(Vec::<DiveLogRow>::new()));
    app.set_dive_logs(ModelRc::from(logs_model.clone()));
    let new_state = Rc::new(RefCell::new(State {
        api,
        main: app.as_weak(),
        bar: None,
        bar_visible: false,
        bar_placed: false,
        bar_user_positioned: false,
        bar_position: None,
        hotkey: None,
        hotkey_name: String::new(),
        manual_hotkey: None,
        manual_hotkey_name: String::new(),
        last_manual_hotkey: None,
        settings: AutomationSettings {
            enabled: false,
            hotkey: "Ctrl+Shift+Space".into(),
            brain_model: String::new(),
            brain_reasoning_effort: String::new(),
            speech_model: String::new(),
            voice_check_model: String::new(),
            execution_mode: "standard".into(),
            voice_auto_submit: true,
            full_duplex: true,
            manual_voice: false,
            voice_reply: false,
            extra_prompt: String::new(),
            wake_word: String::new(),
            voice_address_check: false,
            pause_on_user_input: true,
            max_model_calls: 40,
            max_plan_steps: 12,
            step_settle_ms: 120,
            locator_base_url: String::new(),
            locator_model: String::new(),
            locator_api_key_set: false,
            locator_timeout_ms: 4_000,
            ocr_base_url: String::new(),
            ocr_model: String::new(),
            ocr_api_key_set: false,
            watch_max_ms: 30_000,
            watch_max_clicks: 300,
        },
        session_id: None,
        stream: None,
        running: false,
        answer: String::new(),
        tool_calls: 0,
        approval_id: String::new(),
        voice: None,
        duplex: None,
        duplex_failed: false,
        duplex_retry_at: None,
        voice_paused: false,
        playback: None,
        tts_rx: None,
        last_escape: None,
        poll: poll.clone(),
        logs: Vec::new(),
        logs_model,
        detail_log: crate::dive_log::DiveLog::new(),
        bar_protected: false,
        context_used: None,
        context_capacity: None,
        credits: 0,
        pending_voice: VecDeque::new(),
        recent_dialogue: VecDeque::new(),
        early_fast: None,
        voice_check: None,
        voice_check_seq: 0,
        voice_anim: 0.0,
    }));
    {
        let state_ref = new_state.clone();
        poll.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(40),
            move || tick(&state_ref),
        );
    }
    DIVE.with(|slot| *slot.borrow_mut() = Some(new_state));
    let weak = app.as_weak();
    app.on_save_automation(move || {
        let Some(app) = weak.upgrade() else { return };
        save_automation(&app);
    });
    let weak = app.as_weak();
    app.on_start_dive(move || {
        let Some(app) = weak.upgrade() else { return };
        start_from_settings(&app);
    });
    let weak = app.as_weak();
    app.on_run_dive_bench(move || {
        let Some(app) = weak.upgrade() else { return };
        run_bench(&app);
    });
    app.on_clear_dive_logs(move || {
        let Some(state) = state() else { return };
        {
            let mut s = state.borrow_mut();
            s.logs.clear();
            s.logs_model.clear();
            s.detail_log.clear();
        }
        project(&state.borrow());
    });
    let weak = app.as_weak();
    app.on_export_dive_logs(move || {
        let Some(app) = weak.upgrade() else { return };
        export_dive_logs(&app);
    });
}

fn export_dive_logs(app: &MainWindow) {
    if EXPORT_PICKING.swap(true, Ordering::AcqRel) {
        return;
    }
    let weak = app.as_weak();
    crate::file_dialog::pick_directory_async(
        &app.window(),
        "导出堕落日志",
        move |directory| {
            EXPORT_PICKING.store(false, Ordering::Release);
            let Some(directory) = directory else {
                if let Some(state) = state() {
                    state.borrow_mut().detail_log.record(
                        "system",
                        "log_export_cancelled",
                        "",
                        serde_json::json!({}),
                    );
                }
                return;
            };
            let Some(app) = weak.upgrade() else { return };
            let Some(log_state) = state() else { return };
            let content = {
                let mut s = log_state.borrow_mut();
                s.detail_log
                    .record("system", "log_export_started", "", serde_json::json!({}));
                s.detail_log.export_jsonl()
            };
            let path = std::path::Path::new(&directory).join(format!(
                "wunder-corrupt-{}.jsonl",
                chrono::Local::now().format("%Y%m%d-%H%M%S")
            ));
            let weak_done = app.as_weak();
            std::thread::spawn(move || {
                let result = std::fs::write(&path, content);
                let path_text = path.to_string_lossy().into_owned();
                let _ = weak_done.upgrade_in_event_loop(move |app| {
                    if let Some(state) = state() {
                        state.borrow_mut().detail_log.record(
                            "system",
                            if result.is_ok() {
                                "log_export_finished"
                            } else {
                                "log_export_failed"
                            },
                            &path_text,
                            serde_json::json!({
                                "path": path_text,
                                "error": result.as_ref().err().map(ToString::to_string),
                            }),
                        );
                    }
                    match result {
                        Ok(()) => {
                            app.set_status(format!("堕落日志已导出：{path_text}").into());
                            crate::native_pages::show_toast(
                                &app,
                                format!("堕落日志已导出：{path_text}"),
                                1,
                            );
                        }
                        Err(error) => app.set_status(format!("导出堕落日志失败：{error}").into()),
                    }
                });
            });
        },
    );
}

const MAX_DIVE_LOGS: usize = 200;
const LOG_TONE_STATUS: i32 = 0;
const LOG_TONE_USER: i32 = 1;
const LOG_TONE_MODEL: i32 = 2;
const LOG_TONE_TOOL: i32 = 3;
const LOG_TONE_ERROR: i32 = 4;
const LOG_TONE_VOICE: i32 = 5;

/// 通知界面刷新最新日志。不再重建整份日志模型：模型由 `push_log` 增量维护，
/// 这里只把最新一条投影到输入条下方。调用方需避免持有 RefCell 借用。
fn publish_logs(state: &Rc<RefCell<State>>) {
    project(&state.borrow());
}

/// 将日志正文压成单行：连续空白/换行折叠为一个空格，界面再按宽度省略。
fn single_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 追加一条运行日志（设置页每条只占一行）。
fn push_log(state: &Rc<RefCell<State>>, tone: i32, kind: &str, text: impl Into<String>) {
    let raw: String = text.into();
    let text = single_line(&raw);
    if text.is_empty() {
        return;
    }
    let row = DiveLogRow {
        time: chrono::Local::now().format("%H:%M:%S").to_string().into(),
        kind: kind.into(),
        tone,
        text: text.clone().into(),
    };
    {
        let Ok(mut s) = state.try_borrow_mut() else {
            return;
        };
        s.detail_log.record(
            "ui",
            kind,
            &text,
            serde_json::json!({"tone": tone, "raw_text": raw}),
        );
        if let Some(last) = s.logs.last() {
            // 失败重试等节拍可能反复写入同一状态；连续重复行只保留一条。
            if last.kind == row.kind && last.tone == row.tone && last.text == row.text {
                return;
            }
        }
        // 只增量改动尾部和被淘汰的旧行，设置页列表不再整表重绘。
        while s.logs.len() >= MAX_DIVE_LOGS {
            s.logs.remove(0);
            s.logs_model.remove(0);
        }
        s.logs.push(row.clone());
        s.logs_model.push(row);
    }
    publish_logs(state);
}

/// 自动化设置页「运行自测」：在后台线程执行与 `wunder-cli dive-bench` 相同的本地自测，
/// 结果文本回到界面，期间不阻塞事件循环。
fn run_bench(app: &MainWindow) {
    if app.get_automation_bench_running() {
        return;
    }
    let Some(state) = state() else { return };
    let api = state.borrow().api.clone();
    app.set_automation_bench_running(true);
    app.set_automation_bench_result("".into());
    let weak = app.as_weak();
    std::thread::spawn(move || {
        let result = api.run_dive_bench(6);
        let _ = weak.upgrade_in_event_loop(move |app| {
            app.set_automation_bench_running(false);
            match result {
                Ok(view) => {
                    app.set_automation_bench_result(view.summary_text.into());
                    app.set_status("堕落自测已完成".into());
                }
                Err(error) => {
                    app.set_automation_bench_result(format!("自测失败：{error}").into());
                    app.set_status(format!("堕落自测失败：{error}").into());
                }
            }
        });
    });
}

/// 设置页保存回调：把页面字段交给原生 façade，成功后由投影回到界面。
fn save_automation(app: &MainWindow) {
    let Some(state) = state() else { return };
    let api = state.borrow().api.clone();
    let enabled = app.get_automation_enabled();
    let hotkey = app.get_automation_hotkey().to_string();
    let brain_model = app.get_automation_brain_model().to_string();
    let brain_reasoning_effort = app.get_automation_brain_reasoning_effort().to_string();
    let speech_model = app.get_automation_speech_model().to_string();
    let voice_check_model = app.get_automation_voice_check_model().to_string();
    let execution_mode = app.get_automation_execution_mode().to_string();
    let voice_auto_submit = app.get_automation_voice_auto_submit();
    let full_duplex = app.get_automation_full_duplex();
    let manual_voice = app.get_automation_manual_voice();
    let voice_reply = app.get_automation_voice_reply();
    let extra_prompt = app.get_automation_extra_prompt().to_string();
    let wake_word = app.get_automation_wake_word().to_string();
    let voice_address_check = app.get_automation_voice_address_check();
    let pause_on_user_input = app.get_automation_pause_on_user_input();
    let max_model_calls = app.get_automation_max_model_calls().to_string();
    let max_plan_steps = app.get_automation_max_plan_steps().to_string();
    let step_settle_ms = app.get_automation_step_settle_ms().to_string();
    let locator_url = app.get_automation_locator_url().to_string();
    let locator_model = app.get_automation_locator_model().to_string();
    let locator_key = app.get_automation_locator_key_draft().to_string();
    let locator_timeout = app.get_automation_locator_timeout_ms().to_string();
    let ocr_url = app.get_automation_ocr_url().to_string();
    let ocr_model = app.get_automation_ocr_model().to_string();
    let ocr_key = app.get_automation_ocr_key_draft().to_string();
    let watch_max_ms = app.get_automation_watch_max_ms().to_string();
    let watch_max_clicks = app.get_automation_watch_max_clicks().to_string();
    let weak = app.as_weak();
    std::thread::spawn(move || {
        let edit = wunder_desktop::AutomationEdit {
            enabled,
            hotkey: &hotkey,
            brain_model: &brain_model,
            brain_reasoning_effort: &brain_reasoning_effort,
            speech_model: &speech_model,
            voice_check_model: &voice_check_model,
            execution_mode: &execution_mode,
            voice_auto_submit,
            full_duplex,
            manual_voice,
            voice_reply,
            extra_prompt: &extra_prompt,
            wake_word: &wake_word,
            voice_address_check,
            pause_on_user_input,
            max_model_calls: &max_model_calls,
            max_plan_steps: &max_plan_steps,
            step_settle_ms: &step_settle_ms,
            locator_base_url: &locator_url,
            locator_model: &locator_model,
            locator_api_key: &locator_key,
            locator_api_key_clear: false,
            locator_timeout_ms: &locator_timeout,
            ocr_base_url: &ocr_url,
            ocr_model: &ocr_model,
            ocr_api_key: &ocr_key,
            ocr_api_key_clear: false,
            watch_max_ms: &watch_max_ms,
            watch_max_clicks: &watch_max_clicks,
        };
        let result = api.save_automation(&edit);
        let _ = weak.upgrade_in_event_loop(move |app| match result {
            Ok(settings) => {
                // 这里只改了自动化设置：只回填 automation 一段，避免顺带
                // 重建模型下拉、主题与运行时设置等整份设置页状态造成卡顿。
                apply_settings(&app, &settings.automation);
                app.set_status("堕落设置已保存".into());
            }
            Err(error) => {
                app.set_automation_status(format!("保存失败：{error}").into());
                app.set_status(format!("堕落设置保存失败：{error}").into());
            }
        });
    });
}

/// 设置投影入口：字段回填界面，并按需重新注册全局热键。
pub fn apply_settings(app: &MainWindow, automation: &AutomationSettings) {
    app.set_automation_enabled(automation.enabled);
    app.set_automation_hotkey(automation.hotkey.clone().into());
    app.set_automation_brain_model(automation.brain_model.clone().into());
    app.set_automation_brain_reasoning_effort(automation.brain_reasoning_effort.clone().into());
    app.set_automation_speech_model(automation.speech_model.clone().into());
    app.set_automation_voice_check_model(automation.voice_check_model.clone().into());
    app.set_automation_execution_mode(automation.execution_mode.clone().into());
    app.set_automation_voice_auto_submit(automation.voice_auto_submit);
    app.set_automation_full_duplex(automation.full_duplex);
    app.set_automation_manual_voice(automation.manual_voice);
    app.set_automation_voice_reply(automation.voice_reply);
    app.set_automation_extra_prompt(automation.extra_prompt.clone().into());
    app.set_automation_wake_word(automation.wake_word.clone().into());
    app.set_automation_voice_address_check(automation.voice_address_check);
    app.set_automation_pause_on_user_input(automation.pause_on_user_input);
    app.set_automation_max_model_calls(automation.max_model_calls.to_string().into());
    app.set_automation_max_plan_steps(automation.max_plan_steps.to_string().into());
    app.set_automation_step_settle_ms(automation.step_settle_ms.to_string().into());
    app.set_automation_locator_url(automation.locator_base_url.clone().into());
    app.set_automation_locator_model(automation.locator_model.clone().into());
    app.set_automation_locator_key_set(automation.locator_api_key_set);
    app.set_automation_locator_key_draft("".into());
    app.set_automation_locator_timeout_ms(automation.locator_timeout_ms.to_string().into());
    app.set_automation_ocr_url(automation.ocr_base_url.clone().into());
    app.set_automation_ocr_model(automation.ocr_model.clone().into());
    app.set_automation_ocr_key_set(automation.ocr_api_key_set);
    app.set_automation_ocr_key_draft("".into());
    app.set_automation_watch_max_ms(automation.watch_max_ms.to_string().into());
    app.set_automation_watch_max_clicks(automation.watch_max_clicks.to_string().into());
    let Some(state) = state() else { return };
    let was_enabled = state.borrow().settings.enabled;
    let prompt_changed = state.borrow().settings.extra_prompt != automation.extra_prompt;
    state.borrow_mut().settings = automation.clone();
    state.borrow_mut().duplex_failed = false;
    state.borrow_mut().duplex_retry_at = None;
    // 退出或重新开启堕落模式都丢弃旧线程：下次指令自动落到新线程，
    // 不再沿用可能已被归档的旧线程。正在执行的任务保留线程以便停止。
    // 额外提示词属于线程初始化时冻结的系统提示词，空闲时改动同样换新线程，
    // 保证下一次指令立即用上新的提示词。
    if !was_enabled
        || (prompt_changed && !state.borrow().running)
        || (!automation.enabled && !state.borrow().running)
    {
        reset_session_identity(&state);
    }
    if !automation.full_duplex
        || state
            .borrow()
            .settings
            .speech_model
            .eq_ignore_ascii_case("disabled")
    {
        state.borrow_mut().voice_paused = false;
    }
    project(&state.borrow());
    sync_tray_state(&state);
    refresh_hotkey(app, &state, automation);
    refresh_manual_hotkey(app, &state, automation);
    if automation.full_duplex || !automation.manual_voice {
        let bar = state.borrow().bar.as_ref().map(|bar| bar.clone_strong());
        if let Some(bar) = bar {
            cancel_manual_voice(&bar, &state);
        }
    }
    if !automation.enabled {
        // 设置页关闭总开关：停止持续监听并收起仍然显示的输入条。
        let duplex = state.borrow_mut().duplex.take();
        if let Some(mut duplex) = duplex {
            duplex.stop();
        }
        if state.borrow().bar_visible {
            hide_bar(&state);
        }
    }
    // 首次载入时如果已是堕落模式，或用户在设置页刚刚开启总开关，
    // 都直接呼出顶部输入条，不必再点一次「启动输入条」。
    if automation.enabled && !was_enabled && !state.borrow().bar_visible {
        show_bar(app, &state, false);
    }
}

// 上次投影到界面的角色下拉选项签名：模型目录未变时跳过重建四个模型，
// 避免每次保存设置都触发下拉列表整体刷新的卡顿。
thread_local! {
    static ROLE_OPTIONS_KEY: RefCell<String> = const { RefCell::new(String::new()) };
}

/// 把角色路由的模型下拉选项投影到界面：brain 来自 LLM 模型，speech 来自
/// ASR 模型，语义复核来自决策模型，并在首项保留“继承默认 / 自动 / 禁用”等内置模式。
pub fn refresh_role_options(app: &MainWindow) {
    let i18n = app.global::<crate::I18n>();
    let brain_default = i18n.get_st_auto_role_brain_default().to_string();
    let speech_auto = i18n.get_st_auto_role_speech_auto().to_string();
    let speech_disabled = i18n.get_st_auto_role_speech_disabled().to_string();
    let voice_check_default = i18n.get_st_auto_role_voice_check_default().to_string();
    let mut brain_labels: Vec<slint::SharedString> = vec![brain_default.clone().into()];
    let mut brain_values: Vec<slint::SharedString> = vec![String::new().into()];
    let mut speech_labels: Vec<slint::SharedString> =
        vec![speech_auto.clone().into(), speech_disabled.clone().into()];
    let mut speech_values: Vec<slint::SharedString> = vec![String::new().into(), "disabled".into()];
    let mut voice_check_labels: Vec<slint::SharedString> = vec![voice_check_default.clone().into()];
    let mut voice_check_values: Vec<slint::SharedString> = vec![String::new().into()];
    let mut key =
        format!("{brain_default}\x1f{speech_auto}\x1f{speech_disabled}\x1f{voice_check_default}");
    for item in app.get_models().iter() {
        if item.disabled {
            continue;
        }
        let key_name = item.key.to_string();
        key.push('\x1f');
        key.push_str(key_name.as_str());
        key.push(':');
        key.push_str(item.model_type.as_str());
        if item.model_type.eq_ignore_ascii_case("llm") {
            brain_labels.push(key_name.clone().into());
            brain_values.push(key_name.into());
        } else if item.model_type.eq_ignore_ascii_case("asr") {
            speech_labels.push(key_name.clone().into());
            speech_values.push(key_name.into());
        } else if item.model_type.eq_ignore_ascii_case("decision") {
            voice_check_labels.push(key_name.clone().into());
            voice_check_values.push(key_name.into());
        }
    }
    if ROLE_OPTIONS_KEY.with(|cached| cached.borrow().as_str() == key) {
        return;
    }
    ROLE_OPTIONS_KEY.with(|cached| *cached.borrow_mut() = key);
    app.set_automation_brain_model_labels(crate::native_pages::model_from(brain_labels));
    app.set_automation_brain_model_values(crate::native_pages::model_from(brain_values));
    app.set_automation_speech_model_labels(crate::native_pages::model_from(speech_labels));
    app.set_automation_speech_model_values(crate::native_pages::model_from(speech_values));
    app.set_automation_voice_check_model_labels(crate::native_pages::model_from(
        voice_check_labels,
    ));
    app.set_automation_voice_check_model_values(crate::native_pages::model_from(
        voice_check_values,
    ));
}

fn refresh_hotkey(app: &MainWindow, state: &Rc<RefCell<State>>, automation: &AutomationSettings) {
    let desired = if automation.enabled {
        automation.hotkey.trim().to_string()
    } else {
        String::new()
    };
    let current = state.borrow().hotkey_name.clone();
    if current == desired {
        return;
    }
    state.borrow_mut().hotkey = None;
    state.borrow_mut().hotkey_name.clear();
    if desired.is_empty() {
        app.set_automation_status("未运行".into());
        return;
    }
    let weak = app.as_weak();
    match crate::global_hotkey::register(&desired, move || {
        let weak = weak.clone();
        let _ = weak.upgrade_in_event_loop(|app| toggle_from_entry(&app));
    }) {
        Ok(handle) => {
            state.borrow_mut().hotkey = Some(handle);
            state.borrow_mut().hotkey_name = desired;
            app.set_automation_status("正在注册全局热键…".into());
        }
        Err(error) => {
            app.set_automation_status(format!("全局热键不可用：{error}").into());
        }
    }
}

fn refresh_manual_hotkey(
    app: &MainWindow,
    state: &Rc<RefCell<State>>,
    automation: &AutomationSettings,
) {
    let desired = if automation.enabled && automation.manual_voice {
        "F3".to_string()
    } else {
        String::new()
    };
    let current = state.borrow().manual_hotkey_name.clone();
    if current == desired {
        return;
    }
    state.borrow_mut().manual_hotkey = None;
    state.borrow_mut().manual_hotkey_name.clear();
    if desired.is_empty() {
        return;
    }
    let weak = app.as_weak();
    match crate::global_hotkey::register_unmodified(&desired, move || {
        let weak = weak.clone();
        let _ = weak.upgrade_in_event_loop(|app| manual_voice_hotkey(&app));
    }) {
        Ok(handle) => {
            state.borrow_mut().manual_hotkey = Some(handle);
            state.borrow_mut().manual_hotkey_name = desired;
        }
        Err(error) => {
            push_log(
                state,
                LOG_TONE_ERROR,
                "状态",
                format!("F3 快捷键不可用：{error}"),
            );
        }
    }
}

/// F3 全局快捷键：显示输入条并触发语音按钮的动作（暂停/恢复持续监听，
/// 或关闭全双工时开始/结束单次手动识别）。
fn manual_voice_hotkey(app: &MainWindow) {
    let Some(state) = state() else { return };
    let (enabled, manual_voice) = {
        let s = state.borrow();
        (s.settings.enabled, s.settings.manual_voice)
    };
    if !enabled || !manual_voice {
        return;
    }
    {
        let mut s = state.borrow_mut();
        let now = Instant::now();
        if s.last_manual_hotkey
            .is_some_and(|at| now.duration_since(at) < Duration::from_millis(400))
        {
            return;
        }
        s.last_manual_hotkey = Some(now);
    }
    if !state.borrow().bar_visible {
        show_bar(app, &state, false);
    }
    let bar = state.borrow().bar.as_ref().map(|bar| bar.clone_strong());
    let Some(bar) = bar else { return };
    toggle_mic(&bar, &state);
}

fn poll_hotkey(state: &Rc<RefCell<State>>) {
    let result = state
        .borrow_mut()
        .hotkey
        .as_mut()
        .and_then(crate::global_hotkey::HotkeyHandle::poll_ready);
    if let Some(result) = result {
        let main = state.borrow().main.upgrade();
        match result {
            Ok(()) => {
                if let Some(app) = main {
                    app.set_automation_status("已就绪，按热键唤出输入条".into());
                }
            }
            Err(error) => {
                state.borrow_mut().hotkey = None;
                if let Some(app) = main {
                    app.set_automation_status(format!("全局热键不可用：{error}").into());
                }
            }
        }
    }
    let manual = state
        .borrow_mut()
        .manual_hotkey
        .as_mut()
        .and_then(crate::global_hotkey::HotkeyHandle::poll_ready);
    if let Some(Err(error)) = manual {
        state.borrow_mut().manual_hotkey = None;
        push_log(
            state,
            LOG_TONE_ERROR,
            "状态",
            format!("F3 快捷键不可用：{error}"),
        );
    }
}

/// 托盘、设置页按钮与全局热键共用的入口：显示或隐藏输入条。
pub fn toggle_from_entry(app: &MainWindow) {
    let Some(state) = state() else { return };
    let enabled = state.borrow().settings.enabled;
    if !enabled {
        app.set_status("请先在 设置 → 堕落 中开启堕落模式".into());
        app.set_settings_open(true);
        app.set_settings_home(false);
        app.set_settings_active_panel(17);
        return;
    }
    if state.borrow().bar_visible {
        hide_bar(&state);
    } else {
        show_bar(app, &state, true);
    }
}

/// 托盘堕落模式项点击：开启时退出堕落模式；未开启时打开设置里的堕落页。
pub fn tray_entry_clicked(app: &MainWindow) {
    let Some(state) = state() else { return };
    if !state.borrow().settings.enabled {
        // 主窗口可能已经收进托盘：先恢复主窗口，再把设置页切到堕落分类。
        crate::tray::show_main(app);
        toggle_from_entry(app);
        return;
    }
    exit_from_tray(app);
}

/// 托盘状态项点击：处于堕落模式时直接退出。
pub fn exit_from_tray(app: &MainWindow) {
    let Some(state) = state() else { return };
    if !state.borrow().settings.enabled {
        return;
    }
    // 先取出强引用再停任务：`if let` 的条件临时量会活到整个分支结束，
    // 若在其中借用 `state`，`stop_current` 的 `borrow_mut` 会直接 panic。
    let bar = state.borrow().bar.as_ref().map(|bar| bar.clone_strong());
    if let Some(bar) = bar {
        // 与输入条 × 一致：先停掉正在执行的任务/语音，再关总开关。
        stop_current(&bar, &state, "");
    }
    exit_dive_mode(Some(app.clone_strong()), &state);
}

/// 退出堕落：× 按钮会停掉语音/输入条并把持久化总开关关掉（设置页若开着
/// 会同步看到开关关闭）；否则设置页仍显示开启、热键也还能把输入条唤回来。
fn exit_dive_mode(app: Option<MainWindow>, state: &Rc<RefCell<State>>) {
    let duplex = state.borrow_mut().duplex.take();
    if let Some(mut duplex) = duplex {
        duplex.stop();
    }
    if let Some(voice) = state.borrow_mut().voice.take() {
        voice.stop.store(true, Ordering::Release);
    }
    if let Some(bar) = state.borrow().bar.as_ref() {
        bar.set_recording(false);
    }
    hide_bar(state);
    push_log(state, LOG_TONE_STATUS, "状态", "已退出堕落模式");
    {
        let mut s = state.borrow_mut();
        s.settings.enabled = false;
        s.hotkey = None;
        s.hotkey_name.clear();
        s.manual_hotkey = None;
        s.manual_hotkey_name.clear();
        s.recent_dialogue.clear();
        s.voice_check = None;
        s.voice_check_seq = s.voice_check_seq.wrapping_add(1);
    }
    // 退出即结束本次堕落会话；下次开启走新线程。
    reset_session_identity(state);
    project(&state.borrow());
    sync_tray_state(state);
    let weak_app = app.as_ref().map(|main| main.as_weak());
    if let Some(main) = app.as_ref() {
        main.set_automation_enabled(false);
        main.set_automation_status("未运行".into());
        crate::tray::show_main(main);
    }
    // 只持久化总开关，不回填整份设置，避免把设置页尚未保存的草稿一起写盘。
    let api = state.borrow().api.clone();
    std::thread::spawn(move || {
        let result = api.set_automation_enabled(false);
        if let Err(error) = result {
            if let Some(weak) = weak_app {
                let _ = weak.upgrade_in_event_loop(move |app| {
                    app.set_automation_status(format!("保存失败：{error}").into());
                });
            }
        }
    });
}

fn start_from_settings(app: &MainWindow) {
    let Some(state) = state() else { return };
    // 设置页保存是异步落盘的；拨开开关后立刻点「启动输入条」时，后台线程
    // 可能还没把新设置投回 state。先读界面当前值，避免把已开启误判成未开启。
    sync_automation_draft(app, &state);
    if !state.borrow().settings.enabled {
        app.set_status("请先开启堕落模式".into());
        return;
    }
    show_bar(app, &state, false);
    if !state.borrow().bar_visible {
        return;
    }
    // 输入条的原生窗口真正创建后再把主窗收进托盘：先藏主窗会在输入条
    // 首帧创建/渲染期间留下一段空桌面，看起来像点了启动却迟迟不出来。
    hide_main_when_bar_ready(&state);
}

/// 把设置页当前草稿同步进内存状态（见 `start_from_settings`）。非法数值保持
/// 原值，避免还没落盘校验的输入把内存设置改坏。
fn sync_automation_draft(app: &MainWindow, state: &Rc<RefCell<State>>) {
    let execution_mode = match app
        .get_automation_execution_mode()
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "standard" => "standard",
        "confirm_all" | "confirm-all" => "confirm_all",
        "dry_run" | "dry-run" => "dry_run",
        _ => "",
    };
    let mut s = state.borrow_mut();
    let settings = &mut s.settings;
    settings.enabled = app.get_automation_enabled();
    settings.hotkey = app.get_automation_hotkey().trim().to_string();
    settings.brain_model = app.get_automation_brain_model().trim().to_string();
    settings.brain_reasoning_effort = app
        .get_automation_brain_reasoning_effort()
        .trim()
        .to_string();
    settings.speech_model = app.get_automation_speech_model().trim().to_string();
    settings.voice_check_model = app.get_automation_voice_check_model().trim().to_string();
    if !execution_mode.is_empty() {
        settings.execution_mode = execution_mode.to_string();
    }
    settings.voice_auto_submit = app.get_automation_voice_auto_submit();
    settings.full_duplex = app.get_automation_full_duplex();
    settings.manual_voice = app.get_automation_manual_voice();
    settings.voice_reply = app.get_automation_voice_reply();
    settings.extra_prompt = app.get_automation_extra_prompt().trim().to_string();
    settings.wake_word = app.get_automation_wake_word().trim().to_string();
    settings.voice_address_check = app.get_automation_voice_address_check();
    settings.pause_on_user_input = app.get_automation_pause_on_user_input();
    if let Ok(value) = app.get_automation_max_model_calls().trim().parse::<usize>() {
        settings.max_model_calls = value.clamp(1, 200);
    }
    if let Ok(value) = app.get_automation_max_plan_steps().trim().parse::<usize>() {
        settings.max_plan_steps = value.clamp(1, 24);
    }
    if let Ok(value) = app.get_automation_step_settle_ms().trim().parse::<u64>() {
        settings.step_settle_ms = value.clamp(20, 2_000);
    }
    if let Ok(value) = app
        .get_automation_locator_timeout_ms()
        .trim()
        .parse::<u64>()
    {
        settings.locator_timeout_ms = value.clamp(500, 60_000);
    }
    if let Ok(value) = app.get_automation_watch_max_ms().trim().parse::<u64>() {
        settings.watch_max_ms = value.clamp(1_000, 300_000);
    }
    if let Ok(value) = app
        .get_automation_watch_max_clicks()
        .trim()
        .parse::<usize>()
    {
        settings.watch_max_clicks = value.clamp(1, 2_000);
    }
    settings.locator_base_url = app
        .get_automation_locator_url()
        .trim()
        .trim_end_matches('/')
        .to_string();
    settings.locator_model = app.get_automation_locator_model().trim().to_string();
    settings.ocr_base_url = app
        .get_automation_ocr_url()
        .trim()
        .trim_end_matches('/')
        .to_string();
    settings.ocr_model = app.get_automation_ocr_model().trim().to_string();
}

fn hide_main_when_bar_ready(state: &Rc<RefCell<State>>) {
    use slint::winit_030::WinitWindowAccessor;
    let hidden = Rc::new(std::cell::Cell::new(false));
    for delay_ms in [16u64, 60, 140, 320, 640] {
        let state_ref = state.clone();
        let hidden = hidden.clone();
        slint::Timer::single_shot(Duration::from_millis(delay_ms), move || {
            if hidden.get() || !state_ref.borrow().bar_visible {
                return;
            }
            let ready = state_ref
                .borrow()
                .bar
                .as_ref()
                .is_some_and(|bar| bar.window().with_winit_window(|_| ()).is_some());
            if !ready {
                return;
            }
            hidden.set(true);
            if let Some(main) = state_ref.borrow().main.upgrade() {
                if !crate::tray::hide(&main) {
                    let _ = main.hide();
                }
            }
        });
    }
}

fn show_bar(app: &MainWindow, state: &Rc<RefCell<State>>, _from_hotkey: bool) {
    let bar = match ensure_bar(state) {
        Ok(bar) => bar,
        Err(error) => {
            app.set_automation_status(format!("输入条创建失败：{error}").into());
            return;
        }
    };
    if bar.show().is_err() {
        app.set_automation_status("输入条显示失败".into());
        return;
    }
    {
        let mut s = state.borrow_mut();
        s.bar_visible = true;
        s.duplex_failed = false;
        s.duplex_retry_at = None;
        s.voice_paused = false;
    }
    project(&state.borrow());
    sync_dive_cursor(state);
    // Slint 的 window 属性在主窗之上并不总会落到窗口管理器：显式请求置顶
    // 并把键盘焦点交给输入条，这样热键在主窗可见时也能直接在条里打字。
    // 首次 show 时原生窗口要到下一轮事件循环才创建，立即定位/聚焦都会落空；
    // 分几拍补做，直到定位成功一次才把 bar_placed 置真（以前只在 80ms 试
    // 一次且先置真，窗口创建稍慢就永远停在系统默认位置）。
    pin_and_focus(&bar);
    for delay_ms in [16u64, 60, 140, 320, 640] {
        let weak = bar.as_weak();
        let state_ref = state.clone();
        slint::Timer::single_shot(Duration::from_millis(delay_ms), move || {
            if !state_ref.borrow().bar_visible {
                return;
            }
            let Some(bar) = weak.upgrade() else { return };
            // 圆角 region 与防截屏标记只在窗口原生句柄就绪后应用一次；后续
            // 高度变化由 Resized 事件维护，不再每个重试拍都全量重算。
            let ready = {
                use slint::winit_030::WinitWindowAccessor;
                bar.window().with_winit_window(|_| ()).is_some()
            };
            if ready && !state_ref.borrow().bar_protected {
                shape_bar(&bar);
                protect_bar_from_capture(&bar);
                state_ref.borrow_mut().bar_protected = true;
            }
            let should_place = {
                let s = state_ref.borrow();
                !s.bar_user_positioned && !s.bar_placed
            };
            let saved_position = {
                let s = state_ref.borrow();
                if s.bar_user_positioned {
                    s.bar_position
                } else {
                    None
                }
            };
            if let Some((x, y)) = saved_position {
                // 某些窗口管理器（如 Openbox）会在窗口重新映射时按自己的策略
                // 重新摆放；用户亲手放的位置在每次重试拍里重申一次，直到落定。
                use slint::winit_030::WinitWindowAccessor;
                let _ = bar.window().with_winit_window(|native| {
                    native.set_outer_position(slint::winit_030::winit::dpi::PhysicalPosition::new(
                        x, y,
                    ));
                });
            }
            if should_place && place_top_center(&bar) {
                state_ref.borrow_mut().bar_placed = true;
                pin_and_focus(&bar);
            }
        });
    }
}

fn pin_and_focus(bar: &DiveBar) {
    let window = bar.window();
    let _ = crate::native_window::set_always_on_top(&window, true);
    // 与托盘恢复同一套前台抢占逻辑：winit 的 focus_window 在 Windows
    // 前台锁下会被拒绝，窗口未激活时第一次点击只会被用来激活窗口。
    let _ = crate::native_window::restore_and_focus(&window);
    bar.invoke_focus_input();
}

fn hide_bar(state: &Rc<RefCell<State>>) {
    if let Some(bar) = state.borrow().bar.as_ref() {
        let _ = bar.hide();
    }
    let manual_active = {
        let mut s = state.borrow_mut();
        match s.voice.take() {
            Some(voice) => {
                voice.stop.store(true, Ordering::Release);
                true
            }
            None => false,
        }
    };
    if let Some(bar) = state.borrow().bar.as_ref() {
        if manual_active {
            bar.set_recording(false);
            let phase = bar.get_phase();
            if phase.as_str() == "listening" || phase.as_str() == "transcribing" {
                set_phase(bar, "idle");
            }
        }
    }
    state.borrow_mut().bar_visible = false;
    state.borrow_mut().bar_placed = false;
    if !state.borrow().running {
        let duplex = state.borrow_mut().duplex.take();
        if let Some(mut duplex) = duplex {
            duplex.stop();
        }
    }
    sync_dive_cursor(state);
}

/// Logical-to-physical placement math kept pure so the multi-monitor/DPI
/// behavior is testable without a native window.
fn top_center_position(
    origin: (i32, i32),
    monitor: (u32, u32),
    window: (u32, u32),
    scale: f64,
) -> (i32, i32) {
    let x = origin.0 + ((monitor.0 as i32 - window.0 as i32) / 2).max(0);
    let y = origin.1 + (24.0 * scale) as i32;
    (x, y)
}

fn place_top_center(bar: &DiveBar) -> bool {
    use slint::winit_030::WinitWindowAccessor;
    bar.window()
        .with_winit_window(|native| {
            let Some(monitor) = native
                .current_monitor()
                .or_else(|| native.available_monitors().next())
            else {
                return false;
            };
            let window = native.outer_size();
            // 窗口还没拿到首帧尺寸时算出的位置会偏，留给下一拍重试。
            if window.width == 0 || window.height == 0 {
                return false;
            }
            let origin = monitor.position();
            let size = monitor.size();
            let (x, y) = top_center_position(
                (origin.x, origin.y),
                (size.width, size.height),
                (window.width, window.height),
                f64::from(monitor.scale_factor()),
            );
            native.set_outer_position(winit::dpi::PhysicalPosition::new(x, y));
            true
        })
        .unwrap_or(false)
}

/// 把输入条窗口的客户区裁成与卡片一致的原生圆角。Windows 软件渲染的
/// 顶层窗口不保留 alpha，圆角外若不裁切会露出黑色直角；GDI region 同时
/// 让四角不参与命中测试。半径与 `Theme.radius-lg` 同源，避免和 Slint
/// 绘制的卡片圆角漂移。
/// Windows 10 2004+：把输入条从屏幕捕获中排除（WDA_EXCLUDEFROMCAPTURE），
/// 使桌面控制的截图能看到输入条下面的真实界面，而不是被输入条挡住。旧版
/// Windows 等不支持该调用的平台仍由运行时 `own_window_rects` 的遮罩兜底。
fn protect_bar_from_capture(bar: &DiveBar) {
    #[cfg(windows)]
    {
        use slint::winit_030::WinitWindowAccessor;
        let _ = bar.window().with_winit_window(|native| {
            native.set_content_protected(true);
        });
    }
    #[cfg(not(windows))]
    let _ = bar;
}

fn shape_bar(bar: &DiveBar) {
    let scale = f64::from(bar.window().scale_factor().max(1.0));
    let radius = bar.global::<Theme>().get_radius_lg() * scale as f32;
    crate::native_window::apply_rounded_region(bar.window(), radius);
}

fn install_bar_shape_tracking(bar: &DiveBar) {
    use slint::winit_030::{winit, EventResult, WinitWindowAccessor};
    use std::cell::Cell;
    use std::rc::Rc;
    let weak = bar.as_weak();
    let over_close_button = Rc::new(Cell::new(false));
    let hover_focused = Rc::new(Cell::new(false));
    bar.window().on_winit_window_event(move |window, event| {
        match event {
            // 输入条未激活时，指针进入就把窗口激活，随后的点击直接落到控件上。
            winit::event::WindowEvent::CursorMoved { position, .. } => {
                let focused = window
                    .with_winit_window(|native| native.has_focus())
                    .unwrap_or(true);
                if !focused && !hover_focused.replace(true) {
                    let _ = crate::native_window::restore_and_focus(window);
                }
                let scale = window.scale_factor().max(0.001) as f64;
                let logical_width = window.size().width as f64 / scale;
                let logical_x = position.x / scale;
                let logical_y = position.y / scale;
                // 关闭按钮在右侧：内容区右内边距 10px + 按钮宽 30px，留 6px 余量。
                let in_close = logical_x >= logical_width - 46.0 && logical_y <= 56.0;
                if in_close && !over_close_button.replace(true) {
                    let focused = window
                        .with_winit_window(|native| native.has_focus())
                        .unwrap_or(true);
                    if !focused {
                        let _ = crate::native_window::restore_and_focus(window);
                    }
                } else if !in_close {
                    over_close_button.set(false);
                }
            }
            winit::event::WindowEvent::CursorLeft { .. } => {
                over_close_button.set(false);
                hover_focused.set(false);
            }
            // 状态行/结果卡/确认区出现或消失都会改变窗口高度；region 必须
            // 跟随新的客户区大小，否则圆角只裁到旧轮廓。
            winit::event::WindowEvent::Resized(_) => {
                if let Some(bar) = weak.upgrade() {
                    shape_bar(&bar);
                }
            }
            winit::event::WindowEvent::ScaleFactorChanged { .. } => {
                // 派发期间 scale_factor 仍是旧值，下一拍再按新 DPI 计算。
                let weak = weak.clone();
                slint::Timer::single_shot(Duration::ZERO, move || {
                    if let Some(bar) = weak.upgrade() {
                        shape_bar(&bar);
                    }
                });
            }
            // X11/compositor 只认 ShapeNotify；首帧 push 可能落在映射过程中，
            // 聚焦或重新可见时再推一次（同主窗 refresh_main_window_shape）。
            winit::event::WindowEvent::Focused(true)
            | winit::event::WindowEvent::Occluded(false) => {
                if let Some(bar) = weak.upgrade() {
                    shape_bar(&bar);
                }
            }
            _ => {}
        }
        EventResult::Propagate
    });
}

fn ensure_bar(state: &Rc<RefCell<State>>) -> Result<DiveBar, slint::PlatformError> {
    if let Some(bar) = state.borrow().bar.as_ref() {
        return Ok(bar.clone_strong());
    }
    BAR_WINDOW_PENDING.with(|pending| pending.set(true));
    let created = DiveBar::new();
    BAR_WINDOW_PENDING.with(|pending| pending.set(false));
    let bar = created?;
    // Windows 软件渲染走 GDI，不保留 alpha：整窗不透明 + 原生圆角 region。
    bar.set_opaque_surface(cfg!(windows));
    install_bar_shape_tracking(&bar);
    wire_bar(&bar, state);
    state.borrow_mut().bar = Some(bar.clone_strong());
    Ok(bar)
}

thread_local! {
    static BAR_WINDOW_PENDING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// 供平台窗口属性钩子读取：标记下一个创建的是 Dive 输入条。
pub(crate) fn take_bar_window() -> bool {
    BAR_WINDOW_PENDING.with(|pending| pending.replace(false))
}

fn project(state: &State) {
    let Some(bar) = state.bar.as_ref() else {
        return;
    };
    // 输入条未显示且没有任务执行时，写隐藏窗口的属性只会白白触发 Slint
    // 失效与重新布局；下次显示时 show_bar 会统一投影一次。
    if !state.bar_visible && !state.running {
        return;
    }
    bar.set_full_duplex(state.settings.full_duplex);
    bar.set_voice_paused(state.voice_paused);
    bar.set_manual_voice(state.settings.manual_voice);
    bar.set_recording(state.voice.is_some());
    bar.set_context_percent(context_percent_text(state).into());
    bar.set_context_usage(context_usage_ratio(state));
    bar.set_credits_text(if state.credits > 0 {
        crate::subagent_dock::format_compact_count(state.credits).into()
    } else {
        "".into()
    });
    match state.logs.iter().rev().find(|row| !is_phase_echo_log(row)) {
        Some(row) => {
            bar.set_log_visible(true);
            bar.set_last_log(DiveLogRow {
                time: row.time.clone(),
                kind: row.kind.clone(),
                tone: row.tone,
                text: row.text.clone(),
            });
        }
        None => bar.set_log_visible(false),
    }
}

/// 纯阶段回显（执行中/已完成）只保留在设置页完整日志里，不占输入条下方
/// 信息区；否则指令与模型回答会被它们瞬间顶掉，用户永远看不到。
fn is_phase_echo_log(row: &DiveLogRow) -> bool {
    row.kind == "状态" && (row.text == "执行中…" || row.text == "已完成")
}

/// 信息条上的上下文占用百分比；未知时为空串（不显示）。
fn context_percent_text(state: &State) -> String {
    match (state.context_used, state.context_capacity) {
        (Some(used), Some(capacity)) if capacity > 0.0 && used >= 0.0 => {
            let ratio = (used / capacity).clamp(0.0, 1.0);
            format!("{}%", (ratio * 100.0).round() as i64)
        }
        _ => String::new(),
    }
}

fn context_usage_ratio(state: &State) -> f32 {
    match (state.context_used, state.context_capacity) {
        (Some(used), Some(capacity)) if capacity > 0.0 && used >= 0.0 => {
            (used / capacity).clamp(0.0, 1.0) as f32
        }
        _ => 0.0,
    }
}

/// 额度消耗的推进方式：会话累计值（优先）或单次请求累加。
#[derive(Debug, PartialEq, Eq)]
enum CreditUpdate {
    SessionTotal(i64),
    Increment(i64),
}

fn parse_credit_update(event: &serde_json::Value) -> Option<CreditUpdate> {
    let kind = event.get("event").and_then(|value| value.as_str())?;
    if kind != "model_request_usage" {
        return None;
    }
    let envelope = event.get("data").unwrap_or(event);
    let data = envelope.get("data").unwrap_or(envelope);
    if let Some(total) = data
        .get("session_request_count")
        .and_then(serde_json::Value::as_i64)
        .filter(|value| *value >= 0)
    {
        return Some(CreditUpdate::SessionTotal(total));
    }
    data.get("request_count")
        .and_then(serde_json::Value::as_i64)
        .filter(|value| *value > 0)
        .map(CreditUpdate::Increment)
}

/// 从聊天事件里提取 Dive 会话的上下文占用与额度消耗。
/// 上下文优先读 `context_usage`/`llm_output`/`final` 携带的占用与 max_context；
/// 额度按 `model_request_usage` 的会话累计请求数（或逐次累加）统计。
fn update_session_metrics(state: &Rc<RefCell<State>>, event: &serde_json::Value) -> bool {
    let mut changed = false;
    let usage = wunder_desktop::NativeContextUsage::from_value(event);
    let credit = parse_credit_update(event);
    let mut s = state.borrow_mut();
    if let Some(used) = usage.used {
        if s.context_used != Some(used) {
            s.context_used = Some(used);
            changed = true;
        }
    }
    if let Some(capacity) = usage.capacity {
        if s.context_capacity != Some(capacity) {
            s.context_capacity = Some(capacity);
            changed = true;
        }
    }
    match credit {
        Some(CreditUpdate::SessionTotal(total)) => {
            if total > s.credits {
                s.credits = total;
                changed = true;
            }
        }
        Some(CreditUpdate::Increment(count)) => {
            s.credits += count;
            changed = true;
        }
        None => {}
    }
    changed
}

/// Dive 模式是否应显示自定义指针：输入条可见或任务执行中都算在 Dive 模式内。
fn dive_cursor_active(bar_visible: bool, running: bool) -> bool {
    bar_visible || running
}

/// 全双工持续监听条件：总开关开启、处于 Dive 模式且未手动暂停。
fn duplex_monitor_enabled(
    enabled: bool,
    bar_visible: bool,
    running: bool,
    full_duplex: bool,
    paused: bool,
) -> bool {
    enabled && full_duplex && (bar_visible || running) && !paused
}

/// 与 `dive_bar.slint` 保持一致：全双工下任务执行中仍可输入/发送以改口，
/// 半双工下执行期间禁用输入。
#[cfg(test)]
fn dive_input_enabled(phase: &str, full_duplex: bool) -> bool {
    phase != "listening" && phase != "transcribing" && (phase != "running" || full_duplex)
}

/// 监听状态图标的三根声波柱高度（0..1）。raw 来自麦克风归一化音量，
/// phase 由 40ms 时钟推进，静音时也保留轻微呼吸，表示仍在收集声音。
fn voice_bar_levels(raw: f32, phase: f32) -> [f32; 3] {
    let raw = raw.clamp(0.0, 1.0);
    let breathe = 0.08 + 0.05 * (phase * 1.1).sin();
    let energy = (raw * 0.92 + breathe).clamp(0.12, 1.0);
    [
        (energy * (0.58 + 0.42 * (phase * 1.8).sin().abs())).clamp(0.12, 1.0),
        (energy * (0.72 + 0.28 * (phase * 2.4 + 1.3).sin().abs())).clamp(0.12, 1.0),
        (energy * (0.52 + 0.48 * (phase * 1.5 + 2.6).sin().abs())).clamp(0.12, 1.0),
    ]
}

fn sync_dive_cursor(state: &Rc<RefCell<State>>) {
    let active = {
        let s = state.borrow();
        dive_cursor_active(s.bar_visible, s.running)
    };
    crate::dive_cursor::set_active(active);
    if active {
        crate::dive_hud::show();
    } else {
        crate::dive_hud::hide();
    }
    sync_tray_state(state);
}

/// 托盘状态项取值：0 未开启（灰）、1 已开启（绿）、2 执行中（橙）。
fn dive_tray_state(enabled: bool, running: bool) -> i32 {
    if !enabled {
        0
    } else if running {
        2
    } else {
        1
    }
}

fn sync_tray_state(state: &Rc<RefCell<State>>) {
    let value = {
        let s = state.borrow();
        dive_tray_state(s.settings.enabled, s.running)
    };
    crate::tray::set_dive_state(value);
}

/// 供托盘安装时读取当前状态（尚未载入设置时为未开启）。
pub fn tray_state() -> i32 {
    state().map_or(0, |state| {
        let s = state.borrow();
        dive_tray_state(s.settings.enabled, s.running)
    })
}

fn wire_bar(bar: &DiveBar, state: &Rc<RefCell<State>>) {
    let weak = bar.as_weak();
    let state_ref = state.clone();
    bar.on_submit(move |text| {
        let Some(bar) = weak.upgrade() else { return };
        submit(&bar, &state_ref, text.as_str());
    });
    let weak = bar.as_weak();
    let state_ref = state.clone();
    bar.on_toggle_mic(move || {
        let Some(bar) = weak.upgrade() else { return };
        toggle_mic(&bar, &state_ref);
    });
    let weak = bar.as_weak();
    let state_ref = state.clone();
    bar.on_stop_task(move || {
        let Some(bar) = weak.upgrade() else { return };
        stop_current(&bar, &state_ref, "已停止");
    });
    let state_ref = state.clone();
    bar.on_quit_dive(move || {
        if !state_ref.borrow().bar_visible {
            return;
        }
        let Some(bar) = state_ref.borrow().bar.as_ref().map(|b| b.clone_strong()) else {
            return;
        };
        // 状态日志由 exit_dive_mode 统一写一条，这里不再重复记「已退出堕落」。
        stop_current(&bar, &state_ref, "");
        let main = state_ref.borrow().main.upgrade();
        exit_dive_mode(main, &state_ref);
    });
    let weak = bar.as_weak();
    let state_ref = state.clone();
    bar.on_decide_approval(move |decision| {
        let Some(bar) = weak.upgrade() else { return };
        decide_approval(&bar, &state_ref, decision.as_str());
    });
    let weak = bar.as_weak();
    let state_ref = state.clone();
    bar.on_escape_pressed(move || {
        let Some(bar) = weak.upgrade() else { return };
        let now = Instant::now();
        let double = state_ref
            .borrow()
            .last_escape
            .is_some_and(|at| now.duration_since(at) < Duration::from_millis(700));
        if double {
            state_ref.borrow_mut().last_escape = None;
            if state_ref.borrow().running {
                stop_current(&bar, &state_ref, "已停止");
            } else {
                hide_bar(&state_ref);
            }
        } else {
            state_ref.borrow_mut().last_escape = Some(now);
            bar.set_draft("".into());
        }
    });
    bar.on_drag_move(|dx, dy| {
        move_bar_by(dx as f32, dy as f32);
    });
}

fn move_bar_by(dx: f32, dy: f32) {
    let Some(state) = state() else { return };
    let bar = state.borrow().bar.as_ref().map(|b| b.clone_strong());
    let Some(bar) = bar else { return };
    // 用户亲手拖过就以他放下的位置为准，后续唤出不再吸回顶部居中。
    state.borrow_mut().bar_placed = true;
    state.borrow_mut().bar_user_positioned = true;
    use slint::winit_030::WinitWindowAccessor;
    let _ = bar.window().with_winit_window(|native| {
        let scale = native.scale_factor() as f32;
        let Ok(pos) = native.outer_position() else {
            return;
        };
        let x = pos.x + (dx * scale).round() as i32;
        let y = pos.y + (dy * scale).round() as i32;
        state.borrow_mut().bar_position = Some((x, y));
        native.set_outer_position(winit::dpi::PhysicalPosition::new(x, y));
    });
}

// ---------------------------------------------------------------------------
// 指令、语音与事件投影
// ---------------------------------------------------------------------------

fn set_phase(bar: &DiveBar, phase: &str) {
    bar.set_phase(phase.into());
}

fn set_status(bar: &DiveBar, text: impl Into<String>) {
    let text = text.into();
    if let Some(state) = state() {
        let failed = bar.get_phase().as_str() == "error"
            || text.contains("失败")
            || text.contains("错误")
            || text.contains("异常")
            || text.contains("不可用")
            || text.contains("中断")
            || text.contains("超时");
        push_log(
            &state,
            if failed {
                LOG_TONE_ERROR
            } else {
                LOG_TONE_STATUS
            },
            if failed { "错误" } else { "状态" },
            text,
        );
    }
}

fn submit(bar: &DiveBar, state: &Rc<RefCell<State>>, raw: &str) {
    let text = raw.trim().to_string();
    if text.is_empty() {
        return;
    }
    if state.borrow().running {
        // 任务中改口：先取消当前轮次，再立刻按新指令发送。
        stop_current(bar, state, "正在切换新指令…");
    }
    cancel_manual_voice(bar, state);
    start_task(bar, state, text);
}

/// 当前 Dive 线程已归档或被删除时，原生发送会同步返回这两个稳定标记；
/// 直接换新线程重试，不再把旧线程一直当作可用会话反复报错。
fn stale_session_error(message: &str) -> bool {
    message.contains("THREAD_ARCHIVED") || message.contains("THREAD_NOT_FOUND")
}

/// 清空当前 Dive 会话身份与上下文/额度投影；下次发送会创建新线程。
fn reset_session_identity(state: &Rc<RefCell<State>>) {
    let mut s = state.borrow_mut();
    let previous = s.session_id.take();
    s.detail_log.set_session(None);
    s.detail_log.record(
        "system",
        "session_reset",
        "",
        serde_json::json!({"previous_session_id": previous}),
    );
    s.approval_id.clear();
    s.context_used = None;
    s.context_capacity = None;
    s.credits = 0;
}

fn create_dive_session(state: &Rc<RefCell<State>>) -> Result<String, String> {
    let api = state.borrow().api.clone();
    let session = match api.create_session(None) {
        Ok(session) => session,
        Err(error) => return Err(format!("无法创建堕落线程：{error}")),
    };
    let mut s = state.borrow_mut();
    s.session_id = Some(session.id.clone());
    s.detail_log.set_session(Some(session.id.clone()));
    let data = serde_json::json!({
        "session_id": session.id,
        "brain_model": s.settings.brain_model,
        "brain_reasoning_effort": s.settings.brain_reasoning_effort,
        "speech_model": s.settings.speech_model,
        "voice_check_model": s.settings.voice_check_model,
        "execution_mode": s.settings.execution_mode,
        "max_model_calls": s.settings.max_model_calls,
        "max_plan_steps": s.settings.max_plan_steps,
    });
    s.detail_log.record("system", "session_created", "", data);
    s.approval_id.clear();
    s.context_used = None;
    s.context_capacity = None;
    s.credits = 0;
    drop(s);
    project(&state.borrow());
    Ok(session.id)
}

fn start_task(bar: &DiveBar, state: &Rc<RefCell<State>>, text: String) {
    {
        let mut s = state.borrow_mut();
        let data = serde_json::json!({
            "instruction": text,
            "enabled": s.settings.enabled,
            "running": s.running,
            "brain_model": s.settings.brain_model,
            "brain_reasoning_effort": s.settings.brain_reasoning_effort,
            "speech_model": s.settings.speech_model,
            "execution_mode": s.settings.execution_mode,
            "voice_auto_submit": s.settings.voice_auto_submit,
            "full_duplex": s.settings.full_duplex,
            "manual_voice": s.settings.manual_voice,
            "voice_reply": s.settings.voice_reply,
        });
        s.detail_log
            .record("task", "instruction_received", &text, data);
    }
    let (api, enabled) = {
        let s = state.borrow();
        (s.api.clone(), s.settings.enabled)
    };
    if !enabled {
        set_phase(bar, "idle");
        set_status(bar, "堕落模式未开启，请先在 设置 → 堕落 中启用");
        return;
    }
    let playback = state.borrow_mut().playback.take();
    if let Some(mut playback) = playback {
        playback.stop();
    }
    state.borrow_mut().tts_rx = None;
    let instruction = text.clone();
    {
        let mut s = state.borrow_mut();
        s.voice_check = None;
        s.voice_check_seq = s.voice_check_seq.wrapping_add(1);
    }
    push_recent_dialogue(state, format!("user: {}", clip_chars(&instruction, 200)));
    match api.try_dive_fast_action(instruction.clone()) {
        Ok(Some(outcome)) => {
            bar.set_draft("".into());
            bar.set_approval_visible(false);
            push_log(state, LOG_TONE_USER, "指令", instruction);
            push_log(
                state,
                LOG_TONE_TOOL,
                "快路",
                format!(
                    "{} · 0 次模型调用 · {}ms",
                    outcome.action, outcome.elapsed_ms
                ),
            );
            {
                let mut s = state.borrow_mut();
                s.running = false;
                s.answer = outcome.summary.clone();
                s.tool_calls = 0;
                s.approval_id.clear();
            }
            set_phase(bar, "idle");
            set_status(bar, outcome.summary);
            sync_dive_cursor(state);
            return;
        }
        Ok(None) => {}
        Err(error) => {
            push_log(state, LOG_TONE_USER, "指令", instruction);
            set_phase(bar, "error");
            set_status(bar, format!("快指令执行失败：{error}"));
            return;
        }
    }
    let input = |session: String| NativeChatInput {
        session_id: session,
        content: text.clone(),
        client_message_id: None,
        // 思考等级由运行时按 tools.automation.brain_reasoning_effort 解析；
        // 这里不强行覆盖，留空即沿用模型默认（与主聊天一致）。
        reasoning_effort: None,
        dive: true,
        inquiry_turn_id: None,
        attachments: Vec::new(),
    };
    // 先把旧线程 ID 拷出来再进入 match：match 的临时借用会活到分支结束，
    // 若在分支里调用 create_dive_session 再借用 state 会触发 RefCell panic。
    let existing_session = {
        let s = state.borrow();
        s.session_id.clone()
    };
    let mut session = match existing_session {
        Some(id) => id,
        None => match create_dive_session(state) {
            Ok(id) => id,
            Err(message) => {
                set_phase(bar, "error");
                set_status(bar, message);
                return;
            }
        },
    };
    // 旧 Dive 线程可能刚被用户在侧栏归档：同步发送会返回归档标记。
    // 丢弃旧线程并切到新线程重试一次，避免此后每条指令都卡在同一错误上。
    let mut retried = false;
    let stream = loop {
        match api.send_chat(input(session.clone())) {
            Ok(stream) => break stream,
            Err(error) => {
                let message = error.to_string();
                if !retried && stale_session_error(&message) {
                    retried = true;
                    reset_session_identity(state);
                    session = match create_dive_session(state) {
                        Ok(id) => id,
                        Err(create_error) => {
                            set_phase(bar, "error");
                            set_status(bar, create_error);
                            return;
                        }
                    };
                    continue;
                }
                if message.contains("THREAD_IN_USE") || message.contains("会话") {
                    reset_session_identity(state);
                    project(&state.borrow());
                }
                set_phase(bar, "error");
                set_status(bar, format!("发送失败：{message}"));
                return;
            }
        }
    };
    // 堕落模式有自己的输入条与信息区，完成后不弹系统「已完成」提示，
    // 也不唤醒伴随宠物。
    crate::completion_notice::suppress_session(&session);
    {
        let mut s = state.borrow_mut();
        s.stream = Some(stream);
        s.running = true;
        s.answer.clear();
        s.tool_calls = 0;
        s.approval_id.clear();
    }
    bar.set_approval_visible(false);
    bar.set_approval_id("".into());
    bar.set_approval_summary("".into());
    bar.set_draft("".into());
    push_log(state, LOG_TONE_USER, "指令", instruction);
    set_phase(bar, "running");
    set_status(bar, "执行中…");
    sync_dive_cursor(state);
}

fn stop_current(bar: &DiveBar, state: &Rc<RefCell<State>>, message: &str) {
    let (stream, session, was_running, api) = {
        let mut s = state.borrow_mut();
        let stream = s.stream.take();
        let session = s.session_id.clone();
        let was = s.running;
        let api = s.api.clone();
        s.running = false;
        s.approval_id.clear();
        s.pending_voice.clear();
        s.early_fast = None;
        s.voice_check = None;
        s.voice_check_seq = s.voice_check_seq.wrapping_add(1);
        (stream, session, was, api)
    };
    state.borrow_mut().detail_log.record(
        "task",
        "stop_requested",
        message,
        serde_json::json!({
            "was_running": was_running,
            "session_id": session,
            "had_stream": stream.is_some(),
        }),
    );
    if let Some(stream) = stream {
        stream.cancel();
    }
    if was_running {
        if let Some(session) = session {
            let _ = api.cancel_chat(&session);
        }
    }
    let playback = state.borrow_mut().playback.take();
    if let Some(mut playback) = playback {
        playback.stop();
    }
    state.borrow_mut().tts_rx = None;
    let had_manual_voice = state.borrow().voice.is_some();
    cancel_manual_voice(bar, state);
    crate::dive_hud::clear();
    bar.set_approval_visible(false);
    if was_running || had_manual_voice || bar.get_phase() != "idle" {
        set_phase(bar, "idle");
        set_status(bar, message);
    }
    sync_dive_cursor(state);
}

fn decide_approval(bar: &DiveBar, state: &Rc<RefCell<State>>, decision: &str) {
    let (api, session, approval_id) = {
        let s = state.borrow();
        (s.api.clone(), s.session_id.clone(), s.approval_id.clone())
    };
    let Some(session) = session else { return };
    if approval_id.is_empty() {
        return;
    }
    match api.decide_chat_approval(&session, &approval_id, decision) {
        Ok(()) => {
            state.borrow_mut().approval_id.clear();
            bar.set_approval_visible(false);
            push_log(
                state,
                LOG_TONE_STATUS,
                "确认",
                format!("用户选择：{decision}"),
            );
            set_status(
                bar,
                if decision == "deny" {
                    "已跳过该操作"
                } else {
                    "已允许该操作"
                },
            );
        }
        Err(error) => set_status(bar, format!("确认失败：{error}")),
    }
}

/// 语音按钮与 F3 共用的入口：全双工时暂停/恢复持续监听；关闭全双工时
/// 在手动语音开关打开后开始或结束一次单次识别。
fn toggle_mic(bar: &DiveBar, state: &Rc<RefCell<State>>) {
    if state.borrow().settings.full_duplex {
        let paused = !state.borrow().voice_paused;
        state.borrow_mut().voice_paused = paused;
        if paused {
            // 暂停时释放麦克风设备；恢复后由 tick 重新打开。
            let duplex = state.borrow_mut().duplex.take();
            if let Some(mut duplex) = duplex {
                duplex.stop();
            }
        }
        bar.set_recording(false);
        bar.set_voice_paused(paused);
        if !state.borrow().running {
            set_phase(bar, "idle");
        }
        set_status(
            bar,
            if paused {
                "已暂停持续语音监听"
            } else {
                "持续监听中…"
            },
        );
        return;
    }
    if !state.borrow().settings.manual_voice {
        set_status(bar, "手动语音识别已关闭（设置 → 堕落）");
        return;
    }
    if state.borrow().voice.is_some() {
        if let Some(voice) = state.borrow().voice.as_ref() {
            voice.stop.store(true, Ordering::Release);
        }
        set_phase(bar, "transcribing");
        set_status(bar, "正在识别…");
        return;
    }
    if state.borrow().running {
        set_status(bar, "任务执行中，暂不能开始手动语音识别");
        return;
    }
    let api = state.borrow().api.clone();
    if state
        .borrow()
        .settings
        .speech_model
        .eq_ignore_ascii_case("disabled")
    {
        set_phase(bar, "idle");
        set_status(bar, "语音识别已禁用（设置 → 堕落 → speech）");
        return;
    }
    if !api.has_asr_model() {
        set_phase(bar, "idle");
        set_status(bar, "未配置语音识别模型，请先在 设置 → 模型 中添加");
        return;
    }
    let stop = Arc::new(AtomicBool::new(false));
    let stop_worker = stop.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let result = crate::audio_recording::spawn_until_silence(stop_worker, 1200)
            .join()
            .map_err(|_| "录音线程异常退出".to_string())
            .and_then(|result| result)
            .and_then(|audio| {
                api.transcribe_audio(audio.filename, audio.content_type, audio.bytes)
                    .map_err(|error| error.to_string())
            });
        let _ = tx.send(result);
    });
    state.borrow_mut().voice = Some(Voice { stop, rx });
    bar.set_recording(true);
    set_phase(bar, "listening");
    set_status(bar, "正在聆听，再次点击或按 F3 结束");
}

/// 中止进行中的手动单次识别并释放录音设备；不等待转写结果。
fn cancel_manual_voice(bar: &DiveBar, state: &Rc<RefCell<State>>) {
    let voice = state.borrow_mut().voice.take();
    let Some(voice) = voice else { return };
    voice.stop.store(true, Ordering::Release);
    bar.set_recording(false);
    let phase = bar.get_phase();
    if phase.as_str() == "listening" || phase.as_str() == "transcribing" {
        set_phase(bar, "idle");
    }
}

fn handle_voice_result(bar: &DiveBar, state: &Rc<RefCell<State>>, result: Result<String, String>) {
    bar.set_recording(false);
    state.borrow_mut().voice = None;
    match result {
        Ok(text) => {
            let trimmed = text.trim().to_string();
            if trimmed.is_empty() {
                set_phase(bar, "idle");
                set_status(bar, "未识别到语音内容");
                return;
            }
            // 手动触发不要求带唤醒词；但如果带了就顺手去掉，避免把它当指令内容。
            let wake_word = state.borrow().settings.wake_word.clone();
            let trimmed = match crate::voice_address::strip_wake_word(&trimmed, &wake_word) {
                Some(rest) => rest.trim().to_string(),
                None => trimmed,
            };
            if trimmed.is_empty() {
                set_phase(bar, "idle");
                set_status(bar, "已检测到唤醒词，等待指令");
                return;
            }
            bar.set_draft(trimmed.clone().into());
            set_phase(bar, "idle");
            push_log(
                state,
                LOG_TONE_VOICE,
                "语音",
                format!("识别结果：{trimmed}"),
            );
            let auto = voice_should_auto_submit(state.borrow().settings.voice_auto_submit, &trimmed);
            if auto {
                start_task(bar, state, trimmed);
            } else {
                set_status(bar, "语音已转写到输入框，可编辑后发送");
            }
        }
        Err(error) => {
            set_phase(bar, "error");
            set_status(bar, format!("语音识别失败：{error}"));
        }
    }
}

/// 语音转写后是否直接提交：设置开启时，除环境闲聊与填充词外的语音都自动
/// 提交；关闭时所有有效转写只放进输入框，由用户修改后手动发送。
fn voice_should_auto_submit(enabled: bool, text: &str) -> bool {
    enabled
        && !text.trim().is_empty()
        && crate::voice_address::classify(text) != crate::voice_address::Addressability::Ignore
}

/// 任务执行期间允许通过语音触发的动作（对齐 DeskDive 的 Running/Reviewing 处理）。
/// 只识别明确的停止/取消口令，其余语音按可寻址性判定处理。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RunningVoiceAction {
    Stop,
    Cancel,
}

fn running_voice_action(text: &str) -> Option<RunningVoiceAction> {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let cleaned = collapsed
        .trim_end_matches(['.', '!', '。', '！', ',', '，', ';', '；'])
        .trim()
        .to_lowercase();
    match cleaned.as_str() {
        "停止" | "停" | "停下" | "停一下" | "stop" | "emergency stop" => {
            Some(RunningVoiceAction::Stop)
        }
        "取消" | "cancel" => Some(RunningVoiceAction::Cancel),
        _ => None,
    }
}

fn push_recent_dialogue(state: &Rc<RefCell<State>>, line: String) {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return;
    }
    let mut s = state.borrow_mut();
    if s.recent_dialogue.len() >= MAX_RECENT_DIALOGUE {
        s.recent_dialogue.pop_front();
    }
    s.recent_dialogue.push_back(trimmed.to_string());
}

/// 任务执行中通过本地判定或模型复核的语音进入排队，等当前回合结束再合并提交。
fn queue_running_voice(bar: &DiveBar, state: &Rc<RefCell<State>>, text: String) {
    let trimmed = text.trim().to_string();
    if trimmed.is_empty() {
        return;
    }
    {
        let mut s = state.borrow_mut();
        queue_pending_voice(&mut s.pending_voice, &trimmed);
    }
    bar.set_draft("".into());
    push_log(
        state,
        LOG_TONE_STATUS,
        "语音",
        format!("已排队，待当前动作完成后执行：{trimmed}"),
    );
    set_status(bar, "语音已排队，当前任务继续…");
}

/// 本地规则无法确定的任务中语音，交给 brain 模型在后台做一次可寻址性复核。
fn start_voice_address_check(bar: &DiveBar, state: &Rc<RefCell<State>>, transcript: String) {
    let (api, recent, seq) = {
        let mut s = state.borrow_mut();
        s.voice_check_seq = s.voice_check_seq.wrapping_add(1);
        let seq = s.voice_check_seq;
        s.voice_check = None;
        (
            s.api.clone(),
            s.recent_dialogue.iter().cloned().collect::<Vec<_>>(),
            seq,
        )
    };
    let (tx, rx) = std::sync::mpsc::channel();
    let check_text = transcript.clone();
    std::thread::spawn(move || {
        let result = api.classify_voice_address(check_text, recent);
        let _ = tx.send(result);
    });
    state.borrow_mut().voice_check = Some(VoiceCheck {
        seq,
        transcript: transcript.clone(),
        rx,
    });
    push_log(
        state,
        LOG_TONE_VOICE,
        "语音",
        format!("正在复核语音：{transcript}"),
    );
    set_status(bar, "正在判断语音是否在对你说话…");
}

fn poll_voice_check(bar: &DiveBar, state: &Rc<RefCell<State>>) {
    let ready = {
        let mut s = state.borrow_mut();
        let Some(check) = s.voice_check.take() else {
            return;
        };
        let seq = check.seq;
        match check.rx.try_recv() {
            Ok(result) => Some((seq, check.transcript, result)),
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                s.voice_check = Some(check);
                None
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Some((seq, check.transcript, Err("语音复核线程已退出".to_string())))
            }
        }
    };
    let Some((seq, transcript, result)) = ready else {
        return;
    };
    if seq != state.borrow().voice_check_seq {
        return;
    }
    match result {
        Ok(verdict) if verdict.eq_ignore_ascii_case("command") => {
            if state.borrow().running && state.borrow().approval_id.is_empty() {
                push_log(
                    state,
                    LOG_TONE_VOICE,
                    "语音",
                    format!("复核通过，语音已接受：{transcript}"),
                );
                queue_running_voice(bar, state, transcript);
            } else {
                push_log(
                    state,
                    LOG_TONE_VOICE,
                    "语音",
                    format!("任务状态已变化，已忽略语音：{transcript}"),
                );
            }
        }
        Ok(verdict) => push_log(
            state,
            LOG_TONE_VOICE,
            "语音",
            format!("复核未通过（{verdict}），已忽略语音：{transcript}"),
        ),
        Err(error) => push_log(
            state,
            LOG_TONE_VOICE,
            "语音",
            format!("语音复核失败，已忽略：{transcript}（{error}）"),
        ),
    }
}

/// 任务执行期间收到的语音不打断当前动作，按到达顺序暂存；上限内丢弃最早
/// 的旧补充，避免连续语音让待处理列表无界增长。
const MAX_PENDING_VOICE: usize = 8;

fn queue_pending_voice(queue: &mut VecDeque<String>, text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    if queue.len() >= MAX_PENDING_VOICE {
        queue.pop_front();
    }
    queue.push_back(trimmed.to_string());
    true
}

/// 当前回合结束后把暂存的语音合并成一条补充指令交给模型，保留到达顺序。
fn pending_voice_message(queue: &VecDeque<String>) -> Option<String> {
    let parts: Vec<&str> = queue
        .iter()
        .map(|text| text.trim())
        .filter(|text| !text.is_empty())
        .collect();
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("\n"))
    }
}

fn clip_chars(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut out: String = text.chars().take(limit).collect();
    out.push('…');
    out
}

/// 日志里的事件参数摘要：逐层限制预算，避免把截图 base64 或超长文本整段
/// 塞进设置页。只用于展示，不参与任何执行逻辑。
fn summarize_json_safe(value: &serde_json::Value, limit: usize) -> String {
    fn walk(value: &serde_json::Value, budget: &mut usize) -> String {
        match value {
            serde_json::Value::Null => "null".to_string(),
            serde_json::Value::Bool(flag) => flag.to_string(),
            serde_json::Value::Number(number) => number.to_string(),
            serde_json::Value::String(text) => format!("{:?}", clip_chars(text, 80)),
            serde_json::Value::Array(items) => {
                let mut out = String::from("[");
                for (index, item) in items.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    if *budget == 0 {
                        out.push('…');
                        break;
                    }
                    let part = walk(item, budget);
                    *budget = budget.saturating_sub(part.chars().count());
                    out.push_str(&part);
                }
                out.push(']');
                out
            }
            serde_json::Value::Object(map) => {
                let mut out = String::from("{");
                for (index, (key, item)) in map.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    if *budget == 0 {
                        out.push('…');
                        break;
                    }
                    let part = walk(item, budget);
                    *budget = budget.saturating_sub(part.chars().count() + key.chars().count());
                    out.push_str(key);
                    out.push(':');
                    out.push_str(&part);
                }
                out.push('}');
                out
            }
        }
    }
    let mut budget = limit.max(16);
    clip_chars(&walk(value, &mut budget), limit)
}

fn summarize_tool_args(args: Option<&serde_json::Value>) -> String {
    let Some(args) = args else {
        return String::new();
    };
    match args {
        serde_json::Value::Null => String::new(),
        serde_json::Value::Object(map) if map.is_empty() => String::new(),
        serde_json::Value::Object(map) => {
            let mut parts = Vec::with_capacity(map.len());
            for (key, value) in map {
                // action 已经写进标题行（工具名 · action），参数里不再重复。
                if key == "action" {
                    continue;
                }
                let rendered = match value {
                    serde_json::Value::String(text) => format!("{:?}", clip_chars(text, 120)),
                    other => summarize_json_safe(other, 120),
                };
                parts.push(format!("{key}={rendered}"));
            }
            clip_chars(&parts.join(" · "), 420)
        }
        other => clip_chars(&summarize_json_safe(other, 240), 240),
    }
}

fn summarize_tool_result(data: &serde_json::Value, display: &str) -> (i32, String) {
    let tool = data
        .get("tool")
        .or_else(|| data.get("tool_name"))
        .and_then(|value| value.as_str())
        .unwrap_or("工具");
    let ok = data
        .get("ok")
        .or_else(|| data.get("success"))
        .and_then(|value| value.as_bool());
    let error = data
        .get("error")
        .and_then(|value| value.as_str())
        .unwrap_or("")
        .trim();
    let mut head = tool.to_string();
    match ok {
        Some(true) => head.push_str(" · 成功"),
        Some(false) => head.push_str(" · 失败"),
        None => {}
    }
    if !error.is_empty() {
        return (
            LOG_TONE_ERROR,
            format!("{head} · {}", clip_chars(&single_line(error), 360)),
        );
    }
    // 主聊天同源的展示文本（native_stream 注入的 display_result）：首行是
    // 「工具 · 状态」，其余行才是结果摘要，跳过首行沿用，两处口径一致。
    let display_detail = display
        .lines()
        .skip(1)
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let detail = if display_detail.is_empty() {
        tool_result_payload_detail(data)
    } else {
        clip_chars(&single_line(&display_detail), 360)
    };
    let tone = if ok == Some(false) {
        LOG_TONE_ERROR
    } else {
        LOG_TONE_TOOL
    };
    if detail.is_empty() {
        (tone, head)
    } else {
        (tone, format!("{head} · {detail}"))
    }
}

/// 结果正文：优先取自然语言摘要；桌面控制没有摘要时只挑排查需要的执行事实，
/// 不把内部字段、截图地址和续跑提示整段 JSON 塞进设置页。
fn tool_result_payload_detail(data: &serde_json::Value) -> String {
    let payload = data.get("data").unwrap_or(data);
    let summary = ["summary", "display_result", "message", "text", "content"]
        .iter()
        .find_map(|key| payload.get(*key).and_then(|value| value.as_str()))
        .or_else(|| data.get("summary").and_then(|value| value.as_str()));
    if let Some(text) = summary {
        let text = single_line(text);
        if !text.is_empty() {
            return clip_chars(&text, 360);
        }
    }
    let Some(action) = payload.get("action").and_then(|value| value.as_str()) else {
        return String::new();
    };
    let mut parts = vec![action.to_string()];
    match payload
        .get("action_applied")
        .and_then(|value| value.as_bool())
    {
        Some(true) => parts.push("已生效".to_string()),
        Some(false) => parts.push("未生效".to_string()),
        None => {}
    }
    if let Some(ms) = payload.get("elapsed_ms").and_then(|value| value.as_u64()) {
        parts.push(format!("耗时 {ms}ms"));
    }
    if let Some(annotated) = payload.get("annotated").and_then(|value| value.as_u64()) {
        parts.push(format!("标注 {annotated} 处"));
    }
    match payload
        .get("observation_stable")
        .and_then(|value| value.as_bool())
    {
        Some(true) => parts.push("画面已稳定".to_string()),
        Some(false) => {
            let mut line = "画面仍在变化".to_string();
            if let Some(ratio) = payload
                .get("observation_change_ratio")
                .and_then(|value| value.as_f64())
            {
                line.push_str(&format!("（{:.0}%）", ratio * 100.0));
            }
            parts.push(line);
        }
        None => {}
    }
    if let (Some(width), Some(height)) = (
        payload
            .get("normalized_width")
            .and_then(|value| value.as_u64()),
        payload
            .get("normalized_height")
            .and_then(|value| value.as_u64()),
    ) {
        parts.push(format!("画面 {width}×{height}"));
    }
    clip_chars(&parts.join(" · "), 240)
}

fn handle_event(bar: &DiveBar, state: &Rc<RefCell<State>>, event: &serde_json::Value) -> bool {
    let raw_kind = event
        .get("event")
        .and_then(|value| value.as_str())
        .unwrap_or("");
    let envelope = event.get("data").unwrap_or(event);
    let data = if envelope.get("tool").is_some() || envelope.get("tool_name").is_some() {
        envelope
    } else {
        envelope.get("data").unwrap_or(envelope)
    };
    let kind = if raw_kind == "thread_item_delta" {
        data.get("source_event")
            .and_then(|value| value.as_str())
            .unwrap_or(raw_kind)
    } else {
        raw_kind
    };
    match kind {
        "tool_call" => {
            let tool = data
                .get("tool")
                .or_else(|| data.get("tool_name"))
                .or_else(|| data.get("name"))
                .and_then(|value| value.as_str())
                .unwrap_or("工具");
            let action = data
                .pointer("/args/action")
                .or_else(|| data.get("action"))
                .and_then(|value| value.as_str())
                .unwrap_or("");
            let line = if action.is_empty() {
                tool.to_string()
            } else {
                format!("{tool} · {action}")
            };
            let args = summarize_tool_args(data.get("args"));
            let log_text = if args.is_empty() {
                line
            } else {
                format!("{line} · {args}")
            };
            push_log(state, LOG_TONE_TOOL, "工具", log_text);
            let mut s = state.borrow_mut();
            s.tool_calls += 1;
            let limit = s.settings.max_model_calls.max(1);
            return s.tool_calls > limit;
        }
        "tool_result" => {
            crate::dive_hud::clear_cue();
            let display = event
                .get("display_result")
                .and_then(|value| value.as_str())
                .unwrap_or("");
            let (tone, text) = summarize_tool_result(data, display);
            push_log(state, tone, "工具", text);
        }
        "dive_hud" => {
            crate::dive_hud::apply_event(data);
        }
        // 堕落模式只接受工具调用，事件层已剥离模型正文；这里保留累积逻辑，
        // 防止上游恢复正文事件时丢掉回答。
        "llm_output_delta" => {
            let delta = data
                .get("delta")
                .or_else(|| data.get("content"))
                .and_then(|value| value.as_str())
                .unwrap_or("");
            if !delta.is_empty() {
                let mut s = state.borrow_mut();
                s.answer.push_str(delta);
                if s.answer.chars().count() > 8000 {
                    let tail: String = s
                        .answer
                        .chars()
                        .rev()
                        .take(4000)
                        .collect::<Vec<_>>()
                        .into_iter()
                        .rev()
                        .collect();
                    s.answer = tail;
                }
            }
        }
        "llm_output" => {
            if let Some(content) = data.get("content").and_then(|value| value.as_str()) {
                if !content.trim().is_empty() {
                    state.borrow_mut().answer = content.to_string();
                }
            }
        }
        "approval_request" => {
            let id = data
                .get("approval_id")
                .and_then(|value| value.as_str())
                .unwrap_or("");
            if !id.is_empty() {
                let summary = data
                    .get("summary")
                    .and_then(|value| value.as_str())
                    .unwrap_or("")
                    .trim()
                    .chars()
                    .take(320)
                    .collect::<String>();
                state.borrow_mut().approval_id = id.to_string();
                bar.set_approval_id(id.into());
                bar.set_approval_summary(summary.clone().into());
                bar.set_approval_visible(true);
                push_log(
                    state,
                    LOG_TONE_STATUS,
                    "确认",
                    if summary.is_empty() {
                        "需要用户确认".to_string()
                    } else {
                        format!("需要用户确认：{summary}")
                    },
                );
                if !state.borrow().bar_visible {
                    set_status(bar, "需要确认，按热键唤出输入条");
                }
            }
        }
        "approval_result" | "approval_resolved" => {
            let id = data
                .get("approval_id")
                .and_then(|value| value.as_str())
                .unwrap_or("");
            let current = state.borrow().approval_id.clone();
            if id.is_empty() || id == current {
                state.borrow_mut().approval_id.clear();
                bar.set_approval_visible(false);
            }
            let decision = data
                .get("decision")
                .or_else(|| data.get("result"))
                .and_then(|value| value.as_str())
                .unwrap_or("");
            let detail = if decision.is_empty() {
                summarize_json_safe(data, 160)
            } else {
                decision.to_string()
            };
            push_log(
                state,
                LOG_TONE_STATUS,
                "确认",
                format!("确认结果：{detail}"),
            );
        }
        _ => {}
    }
    false
}

fn queue_tts(state: &Rc<RefCell<State>>) {
    let (enabled, text, api) = {
        let s = state.borrow();
        // 先把 emoji、Markdown、代码块等清掉再截断，避免噪声占满 600 字额度。
        let cleaned = wunder_server::speech_text::sanitize_for_speech(&s.answer);
        let text: String = cleaned.chars().take(600).collect();
        (s.settings.voice_reply, text, s.api.clone())
    };
    let has_tts_model = api.has_tts_model();
    let skipped = if !enabled {
        Some("voice_reply_disabled")
    } else if text.trim().is_empty() {
        Some("empty_speech_text")
    } else if !has_tts_model {
        Some("tts_model_unavailable")
    } else {
        None
    };
    if let Some(reason) = skipped {
        state.borrow_mut().detail_log.record(
            "tts",
            "synthesis_skipped",
            reason,
            serde_json::json!({"reason": reason, "text_chars": text.chars().count()}),
        );
        return;
    }
    state.borrow_mut().detail_log.record(
        "tts",
        "synthesis_started",
        "",
        serde_json::json!({"text": text, "text_chars": text.chars().count()}),
    );
    let (tx, rx) = std::sync::mpsc::channel();
    state.borrow_mut().tts_rx = Some(rx);
    std::thread::spawn(move || {
        let result = api
            .synthesize_speech(text)
            .map_err(|error| error.to_string());
        let _ = tx.send(result);
    });
}

fn tick_tts(bar: &DiveBar, state: &Rc<RefCell<State>>) {
    let result = {
        let s = state.borrow();
        let Some(rx) = s.tts_rx.as_ref() else { return };
        match rx.try_recv() {
            Ok(result) => Some(result),
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Some(Err("语音合成线程已退出".to_string()))
            }
        }
    };
    let Some(result) = result else { return };
    state.borrow_mut().tts_rx = None;
    match result {
        Ok(bytes) => {
            state.borrow_mut().detail_log.record(
                "tts",
                "synthesis_finished",
                "",
                serde_json::json!({"audio_bytes": bytes.len()}),
            );
            match crate::audio_playback::play_wav(bytes) {
                Ok(playback) => {
                    state.borrow_mut().detail_log.record(
                        "tts",
                        "playback_started",
                        "",
                        serde_json::json!({}),
                    );
                    state.borrow_mut().playback = Some(playback);
                }
                Err(error) => {
                    state.borrow_mut().detail_log.record(
                        "tts",
                        "playback_failed",
                        &error,
                        serde_json::json!({"error": error}),
                    );
                    set_status(bar, format!("语音播报失败：{error}"));
                }
            }
        }
        Err(error) => {
            state.borrow_mut().detail_log.record(
                "tts",
                "synthesis_failed",
                &error,
                serde_json::json!({"error": error}),
            );
            set_status(bar, format!("语音合成失败：{error}"));
        }
    }
}

fn tick_duplex(bar: &DiveBar, state: &Rc<RefCell<State>>) {
    let (enabled, bar_visible, running, full_duplex, paused) = {
        let s = state.borrow();
        (
            s.settings.enabled,
            s.bar_visible,
            s.running,
            s.settings.full_duplex,
            s.voice_paused,
        )
    };
    bar.set_full_duplex(full_duplex);
    bar.set_voice_paused(paused);
    if !duplex_monitor_enabled(enabled, bar_visible, running, full_duplex, paused) {
        let duplex = state.borrow_mut().duplex.take();
        if let Some(mut duplex) = duplex {
            state.borrow_mut().detail_log.record(
                "asr",
                "monitor_stopped",
                "",
                serde_json::json!({
                    "enabled": enabled,
                    "bar_visible": bar_visible,
                    "running": running,
                    "full_duplex": full_duplex,
                    "paused": paused,
                }),
            );
            duplex.stop();
        }
        return;
    }
    let dead = state
        .borrow()
        .duplex
        .as_ref()
        .is_some_and(|voice| !voice.is_alive());
    if dead {
        state.borrow_mut().detail_log.record(
            "asr",
            "monitor_interrupted",
            "Voice monitor thread stopped",
            serde_json::json!({}),
        );
        let duplex = state.borrow_mut().duplex.take();
        if let Some(mut duplex) = duplex {
            duplex.stop();
        }
        let mut s = state.borrow_mut();
        s.duplex_failed = true;
        s.duplex_retry_at = Some(Instant::now() + Duration::from_secs(3));
        drop(s);
        set_status(bar, "语音监听已中断，正在重试…");
    }
    if state.borrow().duplex.is_none() {
        if state.borrow().duplex_failed {
            let retry = state.borrow().duplex_retry_at;
            if retry.is_none_or(|at| Instant::now() < at) {
                return;
            }
            state.borrow_mut().duplex_failed = false;
            state.borrow_mut().duplex_retry_at = None;
        }
        let (api, speech_disabled) = {
            let s = state.borrow();
            (
                s.api.clone(),
                s.settings.speech_model.eq_ignore_ascii_case("disabled"),
            )
        };
        if speech_disabled || !api.has_asr_model() {
            state.borrow_mut().detail_log.record(
                "asr",
                "monitor_unavailable",
                "",
                serde_json::json!({
                    "speech_disabled": speech_disabled,
                    "has_asr_model": api.has_asr_model(),
                }),
            );
            let mut s = state.borrow_mut();
            s.duplex_failed = true;
            s.duplex_retry_at = None;
            drop(s);
            set_status(
                bar,
                if speech_disabled {
                    "语音识别已禁用（设置 → 堕落 → speech）"
                } else {
                    "未配置语音识别模型，请先在 设置 → 模型 中添加"
                },
            );
            return;
        }
        match crate::voice_duplex::DuplexVoice::start(api) {
            Ok(voice) => {
                state.borrow_mut().detail_log.record(
                    "asr",
                    "monitor_started",
                    "",
                    serde_json::json!({}),
                );
                state.borrow_mut().duplex = Some(voice);
                set_status(bar, "持续监听中…");
            }
            Err(error) => {
                state.borrow_mut().detail_log.record(
                    "asr",
                    "monitor_start_failed",
                    &error,
                    serde_json::json!({"error": error}),
                );
                let mut s = state.borrow_mut();
                s.duplex_failed = true;
                s.duplex_retry_at = Some(Instant::now() + Duration::from_secs(3));
                drop(s);
                set_status(bar, format!("语音监听启动失败：{error}"));
                return;
            }
        }
    }
    let playback = {
        let s = state.borrow();
        s.playback.as_ref().map(|p| (p.is_playing(), p.level()))
    };
    let events = {
        let mut s = state.borrow_mut();
        let Some(voice) = s.duplex.as_mut() else {
            return;
        };
        voice.poll(playback, false)
    };
    for event in events {
        match event {
            crate::voice_duplex::DuplexEvent::SpeechOnset => {
                let playback_active = state.borrow().playback.is_some();
                state.borrow_mut().detail_log.record(
                    "asr",
                    "speech_onset",
                    "",
                    serde_json::json!({"playback_stopped": playback_active}),
                );
                // 检测到开口只停掉播报，让麦克风听清人声；正在执行的任务
                // 继续跑，不因语音而取消。新的开口同时取消上一段未完成的复核。
                {
                    let mut s = state.borrow_mut();
                    s.early_fast = None;
                    s.voice_check = None;
                    s.voice_check_seq = s.voice_check_seq.wrapping_add(1);
                }
                let playback = state.borrow_mut().playback.take();
                if let Some(mut playback) = playback {
                    playback.stop();
                }
                // 输入条被自动收起时先召回：持续监听与随后的转写都依赖
                // Dive 模式保持激活（bar_visible || running）。
                if state.borrow().settings.enabled && !state.borrow().bar_visible {
                    let main = state.borrow().main.clone();
                    if let Some(main) = main.upgrade() {
                        show_bar(&main, state, false);
                    }
                }
                if state.borrow().running {
                    set_status(
                        bar,
                        "检测到语音，当前任务继续；说「停止」或「取消」可中断任务",
                    );
                } else {
                    set_status(bar, "正在聆听…");
                }
            }
            crate::voice_duplex::DuplexEvent::Stage { id, stage, detail } => {
                state.borrow_mut().detail_log.record(
                    "asr",
                    stage,
                    &detail,
                    serde_json::json!({"utterance_id": id, "detail": detail}),
                );
            }
            crate::voice_duplex::DuplexEvent::EarlyText { id, text } => {
                state.borrow_mut().detail_log.record(
                    "asr",
                    "early_transcript",
                    &text,
                    serde_json::json!({"utterance_id": id, "text": text}),
                );
                let eligible = {
                    let s = state.borrow();
                    s.settings.voice_auto_submit && !s.running && s.approval_id.is_empty()
                };
                if !eligible || state.borrow().early_fast.is_some() {
                    continue;
                }
                let spoken = text.trim().to_string();
                let wake_word = state.borrow().settings.wake_word.clone();
                let Some(addressed) = crate::voice_address::strip_wake_word(&spoken, &wake_word)
                else {
                    continue;
                };
                let trimmed = addressed.trim().to_string();
                if trimmed.is_empty()
                    || crate::voice_address::classify(&trimmed)
                        == crate::voice_address::Addressability::Ignore
                {
                    continue;
                }
                let api = state.borrow().api.clone();
                match api.try_dive_early_fast_action(trimmed.clone()) {
                    Ok(Some(outcome)) => {
                        state.borrow_mut().early_fast = Some(EarlyFastAction {
                            utterance_id: id,
                            fingerprint: outcome.fingerprint.clone(),
                        });
                        push_log(
                            state,
                            LOG_TONE_TOOL,
                            "提前快路",
                            format!(
                                "{} · 0 次模型调用 · {}ms",
                                outcome.action, outcome.elapsed_ms
                            ),
                        );
                        set_status(bar, format!("{}（提前执行）", outcome.summary));
                    }
                    Ok(None) => {}
                    Err(error) => {
                        push_log(
                            state,
                            LOG_TONE_ERROR,
                            "提前快路",
                            format!("未执行：{error}"),
                        );
                    }
                }
            }
            crate::voice_duplex::DuplexEvent::Text { id, text } => {
                state.borrow_mut().detail_log.record(
                    "asr",
                    "final_transcript",
                    &text,
                    serde_json::json!({"utterance_id": id, "text": text}),
                );
                let spoken = text.trim().to_string();
                if spoken.is_empty() {
                    continue;
                }
                let early_fast = state.borrow_mut().early_fast.take();
                let wake_word = state.borrow().settings.wake_word.clone();
                let addressed = crate::voice_address::strip_wake_word(&spoken, &wake_word);
                // 任务执行中先检查紧急口令：有唤醒词时去掉后再匹配，没有唤醒词时直接匹配。
                if state.borrow().running {
                    let stop_candidate = addressed.unwrap_or(spoken.as_str());
                    if let Some(action) = running_voice_action(stop_candidate) {
                        stop_current(
                            bar,
                            state,
                            match action {
                                RunningVoiceAction::Stop => "已停止",
                                RunningVoiceAction::Cancel => "已取消",
                            },
                        );
                        continue;
                    }
                }
                // 唤醒词（对齐 DeskDive 的 addressed）：设置为空时不启用；
                // 非空时只处理以唤醒词开头的语音，并把唤醒词从指令中去掉。
                let Some(addressed) = addressed else {
                    push_log(
                        state,
                        LOG_TONE_VOICE,
                        "语音",
                        format!("未包含唤醒词，已忽略：{spoken}"),
                    );
                    continue;
                };
                let trimmed = addressed.trim().to_string();
                if trimmed.is_empty() {
                    push_log(state, LOG_TONE_VOICE, "语音", "已检测到唤醒词，等待指令");
                    continue;
                }
                if state.borrow().running {
                    if !state.borrow().approval_id.is_empty() {
                        push_log(
                            state,
                            LOG_TONE_VOICE,
                            "语音",
                            format!("等待确认期间已忽略语音：{trimmed}"),
                        );
                        continue;
                    }
                    match crate::voice_address::classify(&trimmed) {
                        crate::voice_address::Addressability::Ignore => {
                            push_log(
                                state,
                                LOG_TONE_VOICE,
                                "语音",
                                format!("已忽略环境语音：{trimmed}"),
                            );
                        }
                        crate::voice_address::Addressability::Command => {
                            push_log(
                                state,
                                LOG_TONE_VOICE,
                                "语音",
                                format!("识别结果：{trimmed}"),
                            );
                            queue_running_voice(bar, state, trimmed);
                        }
                        crate::voice_address::Addressability::Uncertain => {
                            if state.borrow().settings.voice_address_check {
                                start_voice_address_check(bar, state, trimmed);
                            } else {
                                push_log(
                                    state,
                                    LOG_TONE_VOICE,
                                    "语音",
                                    format!(
                                        "任务执行中，无法确定是否在对你说话，已忽略：{trimmed}"
                                    ),
                                );
                            }
                        }
                    }
                    continue;
                }
                let address = crate::voice_address::classify(&trimmed);
                if address == crate::voice_address::Addressability::Ignore {
                    push_log(
                        state,
                        LOG_TONE_VOICE,
                        "语音",
                        format!("已忽略环境语音：{trimmed}"),
                    );
                    continue;
                }
                push_log(
                    state,
                    LOG_TONE_VOICE,
                    "语音",
                    format!("识别结果：{trimmed}"),
                );
                let auto =
                    voice_should_auto_submit(state.borrow().settings.voice_auto_submit, &trimmed);
                let duplicate_early = early_fast
                    .as_ref()
                    .is_some_and(|early| early_matches_commit(early, id, &trimmed));
                if auto && duplicate_early {
                    push_log(state, LOG_TONE_VOICE, "语音", "定稿与提前动作一致，已去重");
                    set_status(bar, "已完成（提前执行）");
                    continue;
                }
                if auto {
                    bar.set_draft(trimmed.clone().into());
                    start_task(bar, state, trimmed);
                } else {
                    bar.set_draft(trimmed.into());
                    set_status(bar, "语音已转写到输入框，可编辑后发送");
                }
            }
            crate::voice_duplex::DuplexEvent::Error(error) => {
                state.borrow_mut().detail_log.record(
                    "asr",
                    "transcription_failed",
                    &error,
                    serde_json::json!({"error": error}),
                );
                set_status(bar, format!("语音识别失败：{error}"));
            }
        }
    }
}

/// 把“正在收集声音”投影到输入条左侧状态图标：持续监听、录音或半双工
/// 聆听阶段亮蓝并播放随音量起伏的声波柱；其余阶段恢复普通拖拽把手。
fn update_listening_indicator(bar: &DiveBar, state: &Rc<RefCell<State>>) {
    let phase_name = bar.get_phase();
    let (enabled, bar_visible, running, full_duplex, paused, duplex_alive, duplex_level) = {
        let s = state.borrow();
        let duplex_alive = s.duplex.as_ref().is_some_and(|voice| voice.is_alive());
        let duplex_level = s.duplex.as_ref().map(|voice| voice.level()).unwrap_or(0.0);
        (
            s.settings.enabled,
            s.bar_visible,
            s.running,
            s.settings.full_duplex,
            s.voice_paused,
            duplex_alive,
            duplex_level,
        )
    };
    let duplex_listening =
        duplex_monitor_enabled(enabled, bar_visible, running, full_duplex, paused) && duplex_alive;
    let listening = duplex_listening || phase_name.as_str() == "listening";
    let raw = if duplex_listening { duplex_level } else { 0.0 };
    let levels = {
        let mut s = state.borrow_mut();
        if listening {
            s.voice_anim = (s.voice_anim + 0.34) % 1_000.0;
        } else {
            s.voice_anim = 0.0;
        }
        voice_bar_levels(raw, s.voice_anim)
    };
    if bar.get_listening() != listening {
        bar.set_listening(listening);
    }
    bar.set_voice_level_1(levels[0]);
    bar.set_voice_level_2(levels[1]);
    bar.set_voice_level_3(levels[2]);
}

fn tick(state: &Rc<RefCell<State>>) {
    poll_hotkey(state);
    let bar = state.borrow().bar.as_ref().map(|bar| bar.clone_strong());
    let Some(bar) = bar else { return };
    tick_tts(&bar, state);
    let playback_done = {
        let s = state.borrow();
        s.tts_rx.is_none() && s.playback.as_ref().is_some_and(|p| !p.is_playing())
    };
    if playback_done {
        let _ = state.borrow_mut().playback.take();
        state
            .borrow_mut()
            .detail_log
            .record("tts", "playback_finished", "", serde_json::json!({}));
    }
    tick_duplex(&bar, state);
    let voice_result = state
        .borrow()
        .voice
        .as_ref()
        .and_then(|voice| match voice.rx.try_recv() {
            Ok(result) => Some(result),
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Some(Err("转写线程已退出".to_string()))
            }
        });
    if let Some(result) = voice_result {
        handle_voice_result(&bar, state, result);
    }
    poll_voice_check(&bar, state);
    update_listening_indicator(&bar, state);
    let mut finished: Option<Result<(), String>> = None;
    let mut events: Vec<NativeChatEvent> = Vec::new();
    {
        let mut s = state.borrow_mut();
        if let Some(stream) = s.stream.as_mut() {
            for _ in 0..64 {
                match stream.try_recv() {
                    Ok(Some(event)) => events.push(event),
                    Ok(None) => break,
                    Err(error) => {
                        finished = Some(Err(error.to_string()));
                        break;
                    }
                }
            }
        }
    }
    let mut hit_limit = false;
    for event in events {
        match event {
            NativeChatEvent::Event(event) => {
                state.borrow_mut().detail_log.record_native_event(&event);
                if update_session_metrics(state, &event) {
                    project(&state.borrow());
                }
                if handle_event(&bar, state, &event) {
                    hit_limit = true;
                    break;
                }
            }
            NativeChatEvent::Queued => {
                state.borrow_mut().detail_log.record(
                    "task",
                    "stream_queued",
                    "",
                    serde_json::json!({}),
                );
                set_status(&bar, "排队中…");
            }
            NativeChatEvent::Finished => {
                state.borrow_mut().detail_log.record(
                    "task",
                    "stream_finished",
                    "",
                    serde_json::json!({}),
                );
                finished = Some(Ok(()));
                break;
            }
            NativeChatEvent::Failed(error) => {
                state.borrow_mut().detail_log.record(
                    "task",
                    "stream_failed",
                    &error,
                    serde_json::json!({"error": error}),
                );
                finished = Some(Err(error));
                break;
            }
        }
    }
    if hit_limit {
        stop_current(&bar, state, "已达到模型调用上限");
        return;
    }
    if let Some(result) = finished {
        let queued_voice = {
            let mut s = state.borrow_mut();
            s.stream = None;
            s.running = false;
            s.approval_id.clear();
            s.voice_check = None;
            s.voice_check_seq = s.voice_check_seq.wrapping_add(1);
            let message = pending_voice_message(&s.pending_voice);
            s.pending_voice.clear();
            message
        };
        bar.set_approval_visible(false);
        match result {
            Ok(()) => {
                // 回复正文写入运行日志（设置页）和主聊天线程；输入条只保留
                // 输入行，不再在底部重复展示结果。
                let answer = state.borrow().answer.trim().to_string();
                set_phase(&bar, "done");
                if !answer.is_empty() {
                    push_recent_dialogue(state, format!("assistant: {}", clip_chars(&answer, 300)));
                    push_log(state, LOG_TONE_MODEL, "模型", answer);
                }
                set_status(&bar, "已完成");
                if queued_voice.is_none() {
                    queue_tts(state);
                }
            }
            Err(error) => {
                set_phase(&bar, "error");
                set_status(&bar, format!("执行失败：{error}"));
            }
        }
        crate::dive_hud::clear();
        if state.borrow().settings.enabled && !state.borrow().bar_visible {
            let main = state.borrow().main.clone();
            if let Some(main) = main.upgrade() {
                show_bar(&main, state, false);
            }
        }
        // 任务执行期间收到并排队的语音：本次动作完成后一并交给模型继续。
        if let Some(text) = queued_voice {
            push_log(
                state,
                LOG_TONE_STATUS,
                "语音",
                "当前动作已完成，继续执行排队的语音",
            );
            start_task(&bar, state, text);
        }
        sync_dive_cursor(state);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn archived_or_missing_dive_thread_requests_a_new_session() {
        assert!(super::stale_session_error("THREAD_ARCHIVED: 线程已归档"));
        assert!(super::stale_session_error("THREAD_NOT_FOUND: 线程不存在"));
        assert!(!super::stale_session_error("THREAD_IN_USE: 线程正在打开"));
        assert!(!super::stale_session_error(
            "聊天执行失败，请检查模型配置或运行时日志"
        ));
    }

    #[test]
    fn dive_cursor_tracks_bar_visibility_and_running_task() {
        assert!(!super::dive_cursor_active(false, false));
        assert!(super::dive_cursor_active(true, false));
        assert!(super::dive_cursor_active(false, true));
        assert!(super::dive_cursor_active(true, true));
    }

    #[test]
    fn tray_state_matches_dive_mode_and_running_task() {
        assert_eq!(super::dive_tray_state(false, false), 0);
        assert_eq!(super::dive_tray_state(false, true), 0);
        assert_eq!(super::dive_tray_state(true, false), 1);
        assert_eq!(super::dive_tray_state(true, true), 2);
    }

    #[test]
    fn session_metrics_read_context_usage_and_session_credits() {
        use serde_json::json;
        // 桌面流里 context_usage 带两层信封：占用与 max_context 都要能读到。
        let context = json!({
            "event": "context_usage",
            "data": {
                "session_id": "s",
                "data": {
                    "context_tokens": 0,
                    "context_occupancy_tokens": 24000,
                    "max_context": 96000
                }
            }
        });
        let usage = wunder_desktop::NativeContextUsage::from_value(&context);
        assert_eq!(usage.used, Some(24000.0));
        assert_eq!(usage.capacity, Some(96000.0));

        // 额度消耗优先取会话累计请求数，缺失时才按单次请求累加。
        let first = json!({
            "event": "model_request_usage",
            "data": {
                "session_id": "s",
                "data": {"request_count": 1, "session_request_count": 1}
            }
        });
        assert_eq!(
            super::parse_credit_update(&first),
            Some(super::CreditUpdate::SessionTotal(1))
        );
        let second = json!({
            "event": "model_request_usage",
            "data": {"session_id": "s", "data": {"session_request_count": 3}}
        });
        assert_eq!(
            super::parse_credit_update(&second),
            Some(super::CreditUpdate::SessionTotal(3))
        );
        let fallback = json!({
            "event": "model_request_usage",
            "data": {"session_id": "s", "data": {"request_count": 1}}
        });
        assert_eq!(
            super::parse_credit_update(&fallback),
            Some(super::CreditUpdate::Increment(1))
        );
        let other = json!({"event": "llm_output_delta", "data": {"delta": "x"}});
        assert_eq!(super::parse_credit_update(&other), None);
    }

    #[test]
    fn info_bar_skips_phase_echo_logs_so_instruction_and_reply_stay_visible() {
        use super::is_phase_echo_log;
        let row = |kind: &str, text: &str| crate::DiveLogRow {
            time: "10:00:00".into(),
            kind: kind.into(),
            tone: 0,
            text: text.into(),
        };
        assert!(is_phase_echo_log(&row("状态", "执行中…")));
        assert!(is_phase_echo_log(&row("状态", "已完成")));
        assert!(!is_phase_echo_log(&row("指令", "打开设置")));
        assert!(!is_phase_echo_log(&row("模型", "已经打开设置")));
        assert!(!is_phase_echo_log(&row("状态", "已停止")));
        assert!(!is_phase_echo_log(&row("工具", "desktop_control")));
    }

    #[test]
    fn voice_during_running_queues_in_order_and_merges() {
        use super::{pending_voice_message, queue_pending_voice, MAX_PENDING_VOICE};
        use std::collections::VecDeque;
        let mut queue = VecDeque::new();
        assert!(pending_voice_message(&queue).is_none());
        assert!(!queue_pending_voice(&mut queue, "   "));
        assert!(queue_pending_voice(&mut queue, " 把音量调高 "));
        assert!(queue_pending_voice(&mut queue, "然后保存"));
        assert_eq!(
            pending_voice_message(&queue).as_deref(),
            Some("把音量调高\n然后保存")
        );
        // 连续语音超过上限时丢弃最早一条，队列保持有界。
        for index in 0..MAX_PENDING_VOICE + 2 {
            assert!(queue_pending_voice(&mut queue, &format!("第{index}条")));
        }
        assert_eq!(queue.len(), MAX_PENDING_VOICE);
        assert_eq!(queue.front().map(String::as_str), Some("第2条"));
        let expected_last = format!("第{}条", MAX_PENDING_VOICE + 1);
        assert_eq!(
            queue.back().map(String::as_str),
            Some(expected_last.as_str())
        );
    }

    #[test]
    fn running_voice_only_accepts_stop_and_cancel() {
        use super::{running_voice_action, RunningVoiceAction};
        assert_eq!(running_voice_action("停止"), Some(RunningVoiceAction::Stop));
        assert_eq!(
            running_voice_action(" 停一下。 "),
            Some(RunningVoiceAction::Stop)
        );
        assert_eq!(
            running_voice_action("STOP!"),
            Some(RunningVoiceAction::Stop)
        );
        assert_eq!(
            running_voice_action("Emergency   stop."),
            Some(RunningVoiceAction::Stop)
        );
        assert_eq!(
            running_voice_action("取消"),
            Some(RunningVoiceAction::Cancel)
        );
        assert_eq!(
            running_voice_action("Cancel"),
            Some(RunningVoiceAction::Cancel)
        );
        assert_eq!(running_voice_action("今天下午三点开会"), None);
        assert_eq!(running_voice_action("帮我把窗口最大化"), None);
        assert_eq!(running_voice_action(""), None);
    }

    #[test]
    fn full_duplex_keeps_listening_and_allows_barge_in_while_running() {
        use super::{dive_input_enabled, duplex_monitor_enabled};
        // 全双工：总开关开启、输入条可见或任务执行中都持续监听，除非手动暂停。
        assert!(duplex_monitor_enabled(true, true, false, true, false));
        assert!(duplex_monitor_enabled(true, false, true, true, false));
        assert!(!duplex_monitor_enabled(true, false, true, true, true));
        // 关闭总开关后即使任务还在收尾也停止监听。
        assert!(!duplex_monitor_enabled(false, true, true, true, false));
        // 执行中仍可输入补充指令。
        assert!(dive_input_enabled("running", true));
        // 非全双工（半双工）：执行期间禁用输入。
        assert!(!duplex_monitor_enabled(true, true, true, false, false));
        assert!(!dive_input_enabled("running", false));
        assert!(dive_input_enabled("idle", false));
        // 半双工一次性录音的聆听/识别阶段仍禁用输入。
        assert!(!dive_input_enabled("listening", false));
        assert!(!dive_input_enabled("transcribing", false));
    }

    #[test]
    fn listening_bars_follow_volume_and_stay_alive_in_silence() {
        use super::voice_bar_levels;
        let quiet_a = voice_bar_levels(0.0, 0.0);
        let quiet_b = voice_bar_levels(0.0, 1.7);
        let loud = voice_bar_levels(1.0, 0.0);
        for value in quiet_a.iter().chain(quiet_b.iter()) {
            assert!(*value >= 0.12 && *value <= 1.0);
        }
        // 静音时仍有呼吸动画，但不应超过有声音时的幅度。
        assert_ne!(quiet_a, quiet_b);
        assert!(loud.iter().sum::<f32>() > quiet_a.iter().sum::<f32>());
        // 极端音量输入被夹紧到 0..1 的柱高范围。
        for value in voice_bar_levels(5.0, 2.3) {
            assert!((0.12..=1.0).contains(&value));
        }
    }

    #[test]
    fn voice_auto_submit_only_skips_chatter() {
        use super::voice_should_auto_submit;
        // 开启自动发送时，除环境闲聊与填充词外的转写都直接提交。
        assert!(!voice_should_auto_submit(true, "好"));
        assert!(voice_should_auto_submit(true, "打开"));
        assert!(voice_should_auto_submit(true, "打开设置页面"));
        assert!(voice_should_auto_submit(true, "今天下午三点开会"));
        assert!(!voice_should_auto_submit(false, "打开设置页面"));
        assert!(!voice_should_auto_submit(true, "   "));
    }

    #[test]
    fn early_action_deduplicates_only_the_same_utterance_and_fingerprint() {
        use super::{early_matches_commit, EarlyFastAction};
        let early = EarlyFastAction {
            utterance_id: 7,
            fingerprint: "key:ctrl+0:1".into(),
        };
        assert!(early_matches_commit(&early, 7, "重置缩放"));
        assert!(!early_matches_commit(&early, 8, "重置缩放"));
        assert!(!early_matches_commit(&early, 7, "放大页面"));
        assert!(!early_matches_commit(&early, 7, "重置缩放然后点击搜索"));
    }

    #[test]
    fn top_center_position_centers_on_the_active_monitor_at_any_scale() {
        use super::top_center_position;
        // 1080p 100%：480 宽输入条水平居中，距顶 24。
        assert_eq!(
            top_center_position((0, 0), (1920, 1080), (480, 160), 1.0),
            (720, 24)
        );
        // 150% DPI：物理宽 720，顶距 36。
        assert_eq!(
            top_center_position((0, 0), (1920, 1080), (720, 240), 1.5),
            (600, 36)
        );
        // 副屏在主屏右侧：位置按副屏原点平移。
        assert_eq!(
            top_center_position((1920, 0), (2560, 1440), (720, 240), 1.5),
            (2840, 36)
        );
        // 输入条比显示器还宽时贴左，不越出显示器左边界。
        assert_eq!(
            top_center_position((0, 0), (480, 800), (560, 160), 1.0),
            (0, 24)
        );
    }

    #[test]
    fn tool_result_log_reuses_chat_display_and_keeps_errors() {
        use super::{summarize_tool_result, LOG_TONE_ERROR, LOG_TONE_TOOL};
        let data = serde_json::json!({
            "tool": "执行命令",
            "ok": true,
            "data": {"stdout": "line1\nline2"}
        });
        let (tone, text) = summarize_tool_result(&data, "执行 · 完成\nline1\nline2");
        assert_eq!(tone, LOG_TONE_TOOL);
        assert_eq!(text, "执行命令 · 成功 · line1 line2");
        let failed = serde_json::json!({"tool": "桌面控制", "ok": false, "error": "坐标越界"});
        let (tone, text) = summarize_tool_result(&failed, "");
        assert_eq!(tone, LOG_TONE_ERROR);
        assert_eq!(text, "桌面控制 · 失败 · 坐标越界");
    }

    #[test]
    fn desktop_control_result_summarizes_facts_instead_of_raw_json() {
        use super::{summarize_tool_result, LOG_TONE_TOOL};
        let data = serde_json::json!({
            "tool": "桌面控制",
            "ok": true,
            "data": {
                "action": "wait",
                "action_applied": true,
                "elapsed_ms": 2262,
                "observation_stable": false,
                "observation_change_ratio": 1.0,
                "normalized_width": 1920,
                "normalized_height": 1080,
                "followup_prompt": "The action was applied, but the display is still changing.",
                "screenshot_artifact": {"id": "/wunder/temp_dir/download?filename=desktop_shot.png"}
            }
        });
        let (tone, text) = summarize_tool_result(&data, "桌面控制 · 完成");
        assert_eq!(tone, LOG_TONE_TOOL);
        assert_eq!(
            text,
            "桌面控制 · 成功 · wait · 已生效 · 耗时 2262ms · 画面仍在变化（100%） · 画面 1920×1080"
        );
        assert!(!text.contains("followup_prompt"));
        assert!(!text.contains("download"));
    }

    #[test]
    fn tool_call_args_do_not_repeat_action() {
        let args = serde_json::json!({"action": "wait", "delay_ms": 300});
        assert_eq!(super::summarize_tool_args(Some(&args)), "delay_ms=300");
    }
}
