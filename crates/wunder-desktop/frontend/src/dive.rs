//! Dive 桌面快操输入条控制器。
//!
//! 独立浮窗（`ui/dive_bar.slint`）只负责输入、状态与确认；真正的执行
//! 仍走 `NativeDesktop` 的线程事件流与运行时工具（桌面控制、桌面计划、
//! 桌面定位、桌面循环点击）。开关、热键与工具上限来自 `tools.automation`
//! （`AutomationSettings`），由设置页「自动化」分类保存。

use crate::{MainWindow, DiveBar};
use slint::{ComponentHandle, Model};
use std::cell::RefCell;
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
    hotkey: Option<crate::global_hotkey::HotkeyHandle>,
    hotkey_name: String,
    settings: AutomationSettings,
    session_id: Option<String>,
    stream: Option<NativeStream>,
    running: bool,
    answer: String,
    tool_calls: usize,
    approval_id: String,
    started: Instant,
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
    status: String,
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
    let new_state = Rc::new(RefCell::new(State {
        api,
        main: app.as_weak(),
        bar: None,
        bar_visible: false,
        bar_placed: false,
        hotkey: None,
        hotkey_name: String::new(),
        settings: AutomationSettings {
            enabled: false,
            hotkey: "Ctrl+Shift+Space".into(),
            brain_model: String::new(),
            speech_model: String::new(),
            execution_mode: "standard".into(),
            voice_auto_submit: true,
            full_duplex: true,
            voice_reply: false,
            pause_on_user_input: true,
            hide_bar_while_running: true,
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
        started: Instant::now(),
        voice: None,
        duplex: None,
        duplex_failed: false,
        duplex_retry_at: None,
        voice_paused: false,
        playback: None,
        tts_rx: None,
        last_escape: None,
        poll: poll.clone(),
        status: String::new(),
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
    let speech_model = app.get_automation_speech_model().to_string();
    let execution_mode = app.get_automation_execution_mode().to_string();
    let voice_auto_submit = app.get_automation_voice_auto_submit();
    let full_duplex = app.get_automation_full_duplex();
    let voice_reply = app.get_automation_voice_reply();
    let pause_on_user_input = app.get_automation_pause_on_user_input();
    let hide_bar = app.get_automation_hide_bar();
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
            speech_model: &speech_model,
            execution_mode: &execution_mode,
            voice_auto_submit,
            full_duplex,
            voice_reply,
            pause_on_user_input,
            hide_bar_while_running: hide_bar,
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
                crate::native_pages::apply_settings(&app, settings);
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
    app.set_automation_speech_model(automation.speech_model.clone().into());
    app.set_automation_execution_mode(automation.execution_mode.clone().into());
    app.set_automation_voice_auto_submit(automation.voice_auto_submit);
    app.set_automation_full_duplex(automation.full_duplex);
    app.set_automation_voice_reply(automation.voice_reply);
    app.set_automation_pause_on_user_input(automation.pause_on_user_input);
    app.set_automation_hide_bar(automation.hide_bar_while_running);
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
    state.borrow_mut().settings = automation.clone();
    state.borrow_mut().duplex_failed = false;
    state.borrow_mut().duplex_retry_at = None;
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
    refresh_hotkey(app, &state, automation);
}

/// 把角色路由的模型下拉选项投影到界面：brain 来自 LLM 模型，speech 来自
/// ASR 模型，并在首项保留「继承默认 / 自动 / 禁用」等内置模式。
pub fn refresh_role_options(app: &MainWindow) {
    let i18n = app.global::<crate::I18n>();
    let brain_default = i18n.get_st_auto_role_brain_default().to_string();
    let speech_auto = i18n.get_st_auto_role_speech_auto().to_string();
    let speech_disabled = i18n.get_st_auto_role_speech_disabled().to_string();
    let mut brain_labels: Vec<slint::SharedString> = vec![brain_default.into()];
    let mut brain_values: Vec<slint::SharedString> = vec![String::new().into()];
    let mut speech_labels: Vec<slint::SharedString> =
        vec![speech_auto.into(), speech_disabled.into()];
    let mut speech_values: Vec<slint::SharedString> =
        vec![String::new().into(), "disabled".into()];
    for item in app.get_models().iter() {
        if item.disabled {
            continue;
        }
        let key = item.key.to_string();
        if item.model_type.eq_ignore_ascii_case("llm") {
            brain_labels.push(key.clone().into());
            brain_values.push(key.into());
        } else if item.model_type.eq_ignore_ascii_case("asr") {
            speech_labels.push(key.clone().into());
            speech_values.push(key.into());
        }
    }
    app.set_automation_brain_model_labels(crate::native_pages::model_from(brain_labels));
    app.set_automation_brain_model_values(crate::native_pages::model_from(brain_values));
    app.set_automation_speech_model_labels(crate::native_pages::model_from(speech_labels));
    app.set_automation_speech_model_values(crate::native_pages::model_from(speech_values));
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
            app.set_automation_status("已就绪，按热键唤出输入条".into());
        }
        Err(error) => {
            app.set_automation_status(format!("全局热键不可用：{error}").into());
        }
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

fn start_from_settings(app: &MainWindow) {
    let Some(state) = state() else { return };
    if !state.borrow().settings.enabled {
        app.set_status("请先开启堕落模式".into());
        return;
    }
    if let Some(main) = state.borrow().main.upgrade() {
        if !crate::tray::hide(&main) {
            let _ = main.hide();
        }
    }
    show_bar(app, &state, false);
}

fn show_bar(app: &MainWindow, state: &Rc<RefCell<State>>, _from_hotkey: bool) {
    let bar = match ensure_bar(state) {
        Ok(bar) => bar,
        Err(error) => {
            app.set_automation_status(format!("输入条创建失败：{error}").into());
            return;
        }
    };
    project(&state.borrow());
    if bar.show().is_err() {
        app.set_automation_status("输入条显示失败".into());
        return;
    }
    // Slint 的 window 属性在主窗之上并不总会落到窗口管理器：显式请求置顶
    // 并把键盘焦点交给输入条，这样热键在主窗可见时也能直接在条里打字。
    // 首次 show 时 X11 窗口可能还没真正映射，立即请求会被丢弃，所以稍后再
    // 补一次。
    pin_and_focus(&bar);
    for delay_ms in [120u64, 320] {
        let weak = bar.as_weak();
        slint::Timer::single_shot(Duration::from_millis(delay_ms), move || {
            if let Some(bar) = weak.upgrade() {
                pin_and_focus(&bar);
            }
        });
    }
    state.borrow_mut().bar_visible = true;
    state.borrow_mut().duplex_failed = false;
    state.borrow_mut().duplex_retry_at = None;
    state.borrow_mut().voice_paused = false;
    project(&state.borrow());
    sync_dive_cursor(state);
    if !state.borrow().bar_placed {
        state.borrow_mut().bar_placed = true;
        let weak = bar.as_weak();
        slint::Timer::single_shot(Duration::from_millis(80), move || {
            if let Some(bar) = weak.upgrade() {
                place_top_center(&bar);
            }
        });
    }
}

fn pin_and_focus(bar: &DiveBar) {
    use slint::winit_030::WinitWindowAccessor;
    let _ = crate::native_window::set_always_on_top(&bar.window(), true);
    let _ = bar.window().with_winit_window(|native| {
        native.focus_window();
        true
    });
    bar.invoke_focus_input();
}

fn hide_bar(state: &Rc<RefCell<State>>) {
    if let Some(bar) = state.borrow().bar.as_ref() {
        let _ = bar.hide();
    }
    state.borrow_mut().bar_visible = false;
    if !state.borrow().running {
        let duplex = state.borrow_mut().duplex.take();
        if let Some(mut duplex) = duplex {
            duplex.stop();
        }
    }
    sync_dive_cursor(state);
}

fn place_top_center(bar: &DiveBar) {
    use slint::winit_030::WinitWindowAccessor;
    let _ = bar.window().with_winit_window(|native| {
        let Some(monitor) = native.current_monitor().or_else(|| native.available_monitors().next()) else {
            return;
        };
        let scale = f64::from(monitor.scale_factor());
        let origin = monitor.position();
        let size = monitor.size();
        let window = native.outer_size();
        let x = origin.x + ((size.width as i32 - window.width as i32) / 2).max(0);
        let y = origin.y + (24.0 * scale) as i32;
        native.set_outer_position(winit::dpi::PhysicalPosition::new(x, y));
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
    let Some(bar) = state.bar.as_ref() else { return };
    bar.set_status_text(state.status.clone().into());
    bar.set_full_duplex(state.settings.full_duplex);
    bar.set_voice_paused(state.voice_paused);
}

/// Dive 模式是否应显示自定义指针：输入条可见或任务执行中都算在 Dive 模式内。
fn dive_cursor_active(bar_visible: bool, running: bool) -> bool {
    bar_visible || running
}

/// 全双工持续监听条件：开关打开、处在 Dive 模式且未手动暂停。
fn duplex_monitor_enabled(
    bar_visible: bool,
    running: bool,
    full_duplex: bool,
    paused: bool,
) -> bool {
    full_duplex && (bar_visible || running) && !paused
}

/// 与 `dive_bar.slint` 保持一致：全双工下任务执行中仍可输入/发送以改口，
/// 半双工下执行期间禁用输入。
#[cfg(test)]
fn dive_input_enabled(phase: &str, full_duplex: bool) -> bool {
    phase != "listening"
        && phase != "transcribing"
        && (phase != "running" || full_duplex)
}

/// 与 `dive_bar.slint` 保持一致：全双工下任务执行中仍可用麦克风暂停/恢复监听。
#[cfg(test)]
fn dive_mic_enabled(phase: &str, full_duplex: bool) -> bool {
    full_duplex || (phase != "running" && phase != "transcribing")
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
    bar.on_hide_bar(move || {
        hide_bar(&state_ref);
    });
    let state_ref = state.clone();
    bar.on_quit_dive(move || {
        let Some(bar) = state_ref.borrow().bar.as_ref().map(|b| b.clone_strong()) else { return };
        stop_current(&bar, &state_ref, "已退出堕落");
        if let Some(voice) = state_ref.borrow_mut().voice.take() {
            voice.stop.store(true, Ordering::Release);
        }
        let duplex = state_ref.borrow_mut().duplex.take();
        if let Some(mut duplex) = duplex {
            duplex.stop();
        }
        hide_bar(&state_ref);
        if let Some(main) = state_ref.borrow().main.upgrade() {
            crate::tray::show_main(&main);
            main.invoke_refresh_settings();
        }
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
    use slint::winit_030::WinitWindowAccessor;
    let _ = bar.window().with_winit_window(|native| {
        let scale = native.scale_factor() as f32;
        let Ok(pos) = native.outer_position() else { return };
        let x = pos.x + (dx * scale).round() as i32;
        let y = pos.y + (dy * scale).round() as i32;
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
    bar.set_status_text(text.clone().into());
    if let Some(state) = state() {
        state.borrow_mut().status = text;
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
    if let Some(voice) = state.borrow_mut().voice.take() {
        voice.stop.store(true, Ordering::Release);
        bar.set_recording(false);
    }
    start_task(bar, state, text);
}

/// Dive 固定关闭模型思考（对齐 DeskDive 的 Fast 模式）：单次请求覆盖模型与
/// 会话默认的思考等级，保证桌面快操的速度；普通聊天不受影响。
fn dive_reasoning_effort() -> Option<String> {
    Some("none".to_string())
}

fn start_task(bar: &DiveBar, state: &Rc<RefCell<State>>, text: String) {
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
    let existing_session = state.borrow().session_id.clone();
    let session = match existing_session {
        Some(id) => id,
        None => match api.create_session(None) {
            Ok(session) => {
                state.borrow_mut().session_id = Some(session.id.clone());
                session.id
            }
            Err(error) => {
                set_phase(bar, "error");
                set_status(bar, format!("无法创建堕落线程：{error}"));
                return;
            }
        },
    };
    let input = NativeChatInput {
        session_id: session,
        content: text,
        client_message_id: None,
        reasoning_effort: dive_reasoning_effort(),
        dive: true,
        inquiry_turn_id: None,
        attachments: Vec::new(),
    };
    match api.send_chat(input) {
        Ok(stream) => {
            {
                let mut s = state.borrow_mut();
                s.stream = Some(stream);
                s.running = true;
                s.answer.clear();
                s.tool_calls = 0;
                s.approval_id.clear();
                s.started = Instant::now();
            }
            bar.set_answer_text("".into());
            bar.set_step_text("".into());
            bar.set_approval_visible(false);
            bar.set_approval_id("".into());
            bar.set_approval_summary("".into());
            bar.set_draft("".into());
            bar.set_elapsed_seconds(0);
            set_phase(bar, "running");
            set_status(bar, "执行中…");
            sync_dive_cursor(state);
            let hide = state.borrow().settings.hide_bar_while_running;
            if hide {
                hide_bar(state);
            }
        }
        Err(error) => {
            let message = error.to_string();
            if message.contains("THREAD_IN_USE") || message.contains("会话") {
                state.borrow_mut().session_id = None;
            }
            set_phase(bar, "error");
            set_status(bar, format!("发送失败：{message}"));
        }
    }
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
        (stream, session, was, api)
    };
    if let Some(stream) = stream {
        stream.cancel();
    }
    if was_running {
        if let Some(session) = session {
            let _ = api.cancel_chat(&session);
        }
    }
    if let Some(voice) = state.borrow_mut().voice.take() {
        voice.stop.store(true, Ordering::Release);
        bar.set_recording(false);
    }
    let playback = state.borrow_mut().playback.take();
    if let Some(mut playback) = playback {
        playback.stop();
    }
    state.borrow_mut().tts_rx = None;
    crate::dive_hud::clear();
    bar.set_approval_visible(false);
    bar.set_step_text("".into());
    if was_running || bar.get_phase() != "idle" {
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
    if state.borrow().voice.is_some() {
        if let Some(voice) = state.borrow().voice.as_ref() {
            voice.stop.store(true, Ordering::Release);
        }
        set_phase(bar, "transcribing");
        set_status(bar, "正在识别…");
        return;
    }
    if state.borrow().running {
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
    set_status(bar, "正在聆听，再次点击结束");
}

fn should_auto_submit(text: &str) -> bool {
    let cjk = text
        .chars()
        .filter(|ch| ('\u{4e00}'..='\u{9fff}').contains(ch))
        .count();
    if cjk > 0 {
        return cjk > 2;
    }
    let words = text.split_whitespace().count();
    words > 1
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
            bar.set_draft(trimmed.clone().into());
            set_phase(bar, "idle");
            let auto = state.borrow().settings.voice_auto_submit && should_auto_submit(&trimmed);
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

fn preview_answer(answer: &str) -> String {
    let trimmed = answer.trim();
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 600 {
        return trimmed.to_string();
    }
    let tail: String = chars[chars.len() - 600..].iter().collect();
    format!("…{tail}")
}

fn handle_event(bar: &DiveBar, state: &Rc<RefCell<State>>, event: &serde_json::Value) -> bool {
    let raw_kind = event.get("event").and_then(|value| value.as_str()).unwrap_or("");
    let envelope = event.get("data").unwrap_or(event);
    let data = if envelope.get("tool").is_some() || envelope.get("tool_name").is_some() {
        envelope
    } else {
        envelope.get("data").unwrap_or(envelope)
    };
    let kind = if raw_kind == "thread_item_delta" {
        data.get("source_event").and_then(|value| value.as_str()).unwrap_or(raw_kind)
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
            bar.set_step_text(line.into());
            let mut s = state.borrow_mut();
            s.tool_calls += 1;
            let limit = s.settings.max_model_calls.max(1);
            return s.tool_calls > limit;
        }
        "tool_result" => {
            crate::dive_hud::clear_cue();
        }
        "dive_hud" => {
            crate::dive_hud::apply_event(data);
        }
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
                    let tail: String = s.answer.chars().rev().take(4000).collect::<Vec<_>>().into_iter().rev().collect();
                    s.answer = tail;
                }
                let preview = preview_answer(&s.answer);
                drop(s);
                bar.set_answer_text(preview.into());
            }
        }
        "llm_output" => {
            if let Some(content) = data.get("content").and_then(|value| value.as_str()) {
                let mut s = state.borrow_mut();
                if !content.trim().is_empty() {
                    s.answer = content.to_string();
                }
                let preview = preview_answer(&s.answer);
                drop(s);
                bar.set_answer_text(preview.into());
            }
        }
        "approval_request" => {
            let id = data.get("approval_id").and_then(|value| value.as_str()).unwrap_or("");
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
                bar.set_approval_summary(summary.into());
                bar.set_approval_visible(true);
                if !state.borrow().bar_visible {
                    set_status(bar, "需要确认，按热键唤出输入条");
                }
            }
        }
        "approval_result" | "approval_resolved" => {
            let id = data.get("approval_id").and_then(|value| value.as_str()).unwrap_or("");
            let current = state.borrow().approval_id.clone();
            if id.is_empty() || id == current {
                state.borrow_mut().approval_id.clear();
                bar.set_approval_visible(false);
            }
        }
        _ => {}
    }
    false
}

fn queue_tts(state: &Rc<RefCell<State>>) {
    let (enabled, text, api) = {
        let s = state.borrow();
        let text: String = s.answer.trim().chars().take(600).collect();
        (s.settings.voice_reply, text, s.api.clone())
    };
    if !enabled || text.trim().is_empty() || !api.has_tts_model() {
        return;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    state.borrow_mut().tts_rx = Some(rx);
    std::thread::spawn(move || {
        let result = api.synthesize_speech(text).map_err(|error| error.to_string());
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
        Ok(bytes) => match crate::audio_playback::play_wav(bytes) {
            Ok(playback) => state.borrow_mut().playback = Some(playback),
            Err(error) => set_status(bar, format!("语音播报失败：{error}")),
        },
        Err(error) => set_status(bar, format!("语音合成失败：{error}")),
    }
}

fn tick_duplex(bar: &DiveBar, state: &Rc<RefCell<State>>) {
    let (bar_visible, running, full_duplex, paused) = {
        let s = state.borrow();
        (
            s.bar_visible,
            s.running,
            s.settings.full_duplex,
            s.voice_paused,
        )
    };
    bar.set_full_duplex(full_duplex);
    bar.set_voice_paused(paused);
    if !duplex_monitor_enabled(bar_visible, running, full_duplex, paused) {
        let duplex = state.borrow_mut().duplex.take();
        if let Some(mut duplex) = duplex {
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
                state.borrow_mut().duplex = Some(voice);
                set_status(bar, "持续监听中…");
            }
            Err(error) => {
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
        s.playback
            .as_ref()
            .map(|p| (p.is_playing(), p.level()))
    };
    let events = {
        let mut s = state.borrow_mut();
        let Some(voice) = s.duplex.as_mut() else { return };
        voice.poll(playback, false)
    };
    for event in events {
        match event {
            crate::voice_duplex::DuplexEvent::SpeechOnset => {
                let playback = state.borrow_mut().playback.take();
                if let Some(mut playback) = playback {
                    playback.stop();
                }
                // 输入条被自动收起时先召回：持续监听与随后的转写都依赖
                // Dive 模式保持激活（bar_visible || running）。
                if !state.borrow().bar_visible {
                    let main = state.borrow().main.clone();
                    if let Some(main) = main.upgrade() {
                        show_bar(&main, state, false);
                    }
                }
                if state.borrow().running {
                    stop_current(bar, state, "检测到语音，已停止当前任务");
                    set_status(bar, "正在聆听…");
                } else {
                    set_status(bar, "正在聆听…");
                }
            }
            crate::voice_duplex::DuplexEvent::Text(text) => {
                let trimmed = text.trim().to_string();
                if trimmed.is_empty() {
                    continue;
                }
                bar.set_draft(trimmed.clone().into());
                let auto = state.borrow().settings.voice_auto_submit && should_auto_submit(&trimmed);
                if auto {
                    if state.borrow().running {
                        stop_current(bar, state, "正在切换新指令…");
                    }
                    start_task(bar, state, trimmed);
                } else {
                    set_status(bar, "语音已转写到输入框，可编辑后发送");
                }
            }
            crate::voice_duplex::DuplexEvent::Error(error) => {
                set_status(bar, format!("语音识别失败：{error}"));
            }
        }
    }
}

fn tick(state: &Rc<RefCell<State>>) {
    let bar = state.borrow().bar.as_ref().map(|bar| bar.clone_strong());
    let Some(bar) = bar else { return };
    tick_tts(&bar, state);
    let playback_done = {
        let s = state.borrow();
        s.tts_rx.is_none() && s.playback.as_ref().is_some_and(|p| !p.is_playing())
    };
    if playback_done {
        let _ = state.borrow_mut().playback.take();
    }
    tick_duplex(&bar, state);
    let voice_result = state.borrow().voice.as_ref().and_then(|voice| match voice.rx.try_recv() {
        Ok(result) => Some(result),
        Err(std::sync::mpsc::TryRecvError::Empty) => None,
        Err(std::sync::mpsc::TryRecvError::Disconnected) => {
            Some(Err("转写线程已退出".to_string()))
        }
    });
    if let Some(result) = voice_result {
        handle_voice_result(&bar, state, result);
    }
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
                if handle_event(&bar, state, &event) {
                    hit_limit = true;
                    break;
                }
            }
            NativeChatEvent::Queued => set_status(&bar, "排队中…"),
            NativeChatEvent::Finished => {
                finished = Some(Ok(()));
                break;
            }
            NativeChatEvent::Failed(error) => {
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
        {
            let mut s = state.borrow_mut();
            s.stream = None;
            s.running = false;
            s.approval_id.clear();
        }
        bar.set_approval_visible(false);
        bar.set_step_text("".into());
        match result {
            Ok(()) => {
                let summary = preview_answer(&state.borrow().answer);
                let summary: String = summary.chars().take(160).collect();
                set_phase(&bar, "done");
                set_status(
                    &bar,
                    if summary.is_empty() {
                        "已完成".to_string()
                    } else {
                        summary
                    },
                );
                queue_tts(state);
            }
            Err(error) => {
                set_phase(&bar, "error");
                set_status(&bar, format!("执行失败：{error}"));
            }
        }
        crate::dive_hud::clear();
        if !state.borrow().bar_visible {
            let main = state.borrow().main.clone();
            if let Some(main) = main.upgrade() {
                show_bar(&main, state, false);
            }
        }
        sync_dive_cursor(state);
    }
    if state.borrow().running {
        let elapsed = state.borrow().started.elapsed().as_secs() as i32;
        bar.set_elapsed_seconds(elapsed);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn dive_requests_disable_thinking() {
        assert_eq!(super::dive_reasoning_effort(), Some("none".to_string()));
    }

    #[test]
    fn dive_cursor_tracks_bar_visibility_and_running_task() {
        assert!(!super::dive_cursor_active(false, false));
        assert!(super::dive_cursor_active(true, false));
        assert!(super::dive_cursor_active(false, true));
        assert!(super::dive_cursor_active(true, true));
    }

    #[test]
    fn full_duplex_keeps_listening_and_allows_barge_in_while_running() {
        use super::{dive_input_enabled, dive_mic_enabled, duplex_monitor_enabled};
        // 全双工：输入条可见或任务执行中都持续监听，除非手动暂停。
        assert!(duplex_monitor_enabled(true, false, true, false));
        assert!(duplex_monitor_enabled(false, true, true, false));
        assert!(!duplex_monitor_enabled(false, true, true, true));
        // 执行中仍可输入改口、点击麦克风暂停/恢复。
        assert!(dive_input_enabled("running", true));
        assert!(dive_mic_enabled("running", true));
        // 非全双工（半双工）：执行期间禁用输入与麦克风。
        assert!(!duplex_monitor_enabled(true, true, false, false));
        assert!(!dive_input_enabled("running", false));
        assert!(!dive_mic_enabled("running", false));
        assert!(dive_input_enabled("idle", false));
        assert!(dive_mic_enabled("idle", false));
        // 半双工一次性录音的聆听/识别阶段仍禁用输入。
        assert!(!dive_input_enabled("listening", false));
        assert!(!dive_input_enabled("transcribing", false));
    }

    use super::should_auto_submit;

    #[test]
    fn short_voice_phrases_stay_in_the_input_box() {
        assert!(!should_auto_submit("好"));
        assert!(!should_auto_submit("打开"));
        assert!(should_auto_submit("打开设置页面"));
        assert!(!should_auto_submit("hello"));
        assert!(should_auto_submit("open settings"));
    }
}
