mod activity_indicator;
mod app;
mod background_task_footer;
mod command_center;
pub(crate) mod context_compaction;
pub(crate) mod context_map;
pub(crate) mod context_window;
mod frame_scheduler;
mod highlight;
mod line_utils;
mod markdown_render;
mod plain_text_stream;
mod pointer;
mod text_tabs;
mod theme;
mod thread_registry;
mod transcript;
mod ui;
mod wrapping;

use anyhow::Result;
use app::TuiApp;
use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture, Event,
    EventStream, KeyEventKind, KeyboardEnhancementFlags, MouseEventKind,
    PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, BeginSynchronizedUpdate, EndSynchronizedUpdate,
};
use frame_scheduler::spawn_frame_scheduler;
use frame_scheduler::FrameNotifications;
use futures::StreamExt;
use ratatui::backend::CrosstermBackend;
use ratatui::{Terminal, TerminalOptions, Viewport};
use std::io::{self, Write};

use crate::args::GlobalArgs;
use crate::runtime::CliRuntime;

pub async fn run_main(
    runtime: &CliRuntime,
    global: &GlobalArgs,
    first_prompt: Option<String>,
    session_override: Option<String>,
) -> Result<()> {
    crate::runtime::cli_ui_startup_point("tui_begin");
    let (frame_requester, frame_notifications) = spawn_frame_scheduler();
    let (mut terminal, keyboard_enhancement) = setup_terminal()?;
    crate::runtime::cli_ui_startup_point("tui_terminal_ready");
    let mut app = match TuiApp::new(
        runtime.clone(),
        global.clone(),
        session_override,
        frame_requester,
    )
    .await
    {
        Ok(app) => app,
        Err(error) => {
            let _ = restore_terminal(&mut terminal, keyboard_enhancement);
            return Err(error);
        }
    };
    crate::runtime::cli_ui_startup_point("tui_app_ready");

    // The TUI is the only resident 命令行 form. Scheduled deliveries, the thread
    // queue and the durable change feeder all need a live consumer inside the
    // process that owns the open session, otherwise a job claimed by the
    // scheduler is admitted but never executed. One-shot subcommands stay out
    // of this path, so `tool run` never steals a job it cannot finish.
    runtime.state.control.cron.start();
    runtime.state.kernel.thread_runtime.clone().start();
    app.ensure_durable_follow().await;

    // Interlink tunnel (互通方案 I9): the TUI is the only resident 命令行 form, so
    // it is the only place a node may open its outbound link. One-shot
    // subcommands never reach here, and the same exit path always closes it.
    // Start before the first frame when the session already carries explicit
    // sharing consent; otherwise the idle loop keeps checking so a login or
    // `cloud share` in another terminal takes effect without a TUI restart.
    let _tunnel_guard = TunnelExitGuard;
    let tunnel_open = crate::interlink_tunnel::start(runtime).await;
    crate::runtime::cli_ui_startup_point("tui_tunnel_scheduled");
    app.set_tunnel_open(tunnel_open);
    app.poll_tunnel();

    if let Some(prompt) = first_prompt
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
    {
        if let Err(error) = app.submit_line(prompt).await {
            let _ = restore_terminal(&mut terminal, keyboard_enhancement);
            return Err(error);
        }
    }

    app.request_redraw();

    let run_result = run_loop(&mut terminal, &mut app, frame_notifications).await;
    crate::interlink_tunnel::stop();
    let restore_result = restore_terminal(&mut terminal, keyboard_enhancement);

    run_result?;
    restore_result?;
    println!();
    // The shell sees the same closing shape codex prints: whether a round was
    // stopped, and the exact command that brings this thread back.
    for line in app.exit_summary() {
        println!("{line}");
    }
    Ok(())
}

async fn run_loop(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    app: &mut TuiApp,
    mut frame_notifications: FrameNotifications,
) -> Result<()> {
    let mut mouse_capture_enabled = None;
    let mut events = EventStream::new();
    // Startup fills are owned here, not by the app, so polling them does not
    // borrow the app the key branch is about to use.
    let mut startup_rx = app.take_startup_receiver();
    let mut first_frame_pending = true;
    // A delivery nobody typed (timer, queue promotion, another client of the
    // same local store) only becomes visible through the durable feed, so the
    // idle loop wakes on feed depth instead of waiting for a keystroke.
    let mut feed_tick = tokio::time::interval(std::time::Duration::from_millis(400));
    feed_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // Tunnel consent/login can change from another process while the TUI sits
    // idle; one bounded tick reconciles it on the same cadence as the poll.
    let mut tunnel_tick = tokio::time::interval(crate::interlink_tunnel::POLL_INTERVAL);
    tunnel_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        sync_mouse_mode(terminal, app, &mut mouse_capture_enabled)?;

        let mut should_draw = false;
        tokio::select! {
            _ = tunnel_tick.tick() => {
                should_draw = app.reconcile_tunnel().await;
            }
            _ = feed_tick.tick() => {
                app.ensure_engine_queue_follow().await;
                app.ensure_durable_follow().await;
                // A follow-up typed mid-turn waits here, not in the engine: the
                // first tick after the turn settles sends the oldest one, so a
                // queue advances even when the user never touches the keyboard.
                app.flush_queued_prompts().await;
                should_draw = app.idle_tick_pending();
            }
            fill = recv_startup_fill(&mut startup_rx) => {
                if let Some(fill) = fill {
                    app.apply_startup_fill(fill).await;
                    should_draw = true;
                }
            }
            maybe_draw = frame_notifications.recv() => {
                if maybe_draw.is_none() {
                    break;
                }
                should_draw = true;
            }
            maybe_event = events.next() => {
                let Some(event) = maybe_event else {
                    break;
                };
                let mut redraw = true;
                match event? {
                    Event::Key(key) if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) => {
                        app.on_key(key).await?;
                    }
                    Event::Mouse(mouse) => {
                        // Capture mode reports every pointer move and every drag
                        // record. A blanket redraw repaints a full frame per
                        // record, which is the main reason a drag selection feels
                        // sticky. The drag handler asks for a frame only when the
                        // marked range actually changed.
                        redraw = !matches!(
                            mouse.kind,
                            MouseEventKind::Moved | MouseEventKind::Drag(_)
                        );
                        app.on_mouse(mouse);
                    }
                    Event::Paste(text) => {
                        app.on_paste(text);
                    }
                    Event::FocusGained => {
                        app.set_terminal_focus(true);
                    }
                    Event::FocusLost => {
                        app.set_terminal_focus(false);
                    }
                    Event::Resize(_, _) => {
                        resize_inline_terminal(
                            terminal,
                            CrosstermBackend::new(io::stdout()),
                        )?;
                    }
                    _ => {}
                }
                if redraw {
                    app.request_redraw();
                }
            }
        }

        if app.should_quit() {
            break;
        }

        if !should_draw {
            continue;
        }

        app.drain_stream_events().await;
        app.poll_tunnel();

        sync_mouse_mode(terminal, app, &mut mouse_capture_enabled)?;
        app.tick_transcript_selection_autoscroll();

        render_frame(terminal, app)?;
        if first_frame_pending {
            first_frame_pending = false;
            // draw() has flushed its output; terminal emulators may display it
            // later, so this is a submitted frame rather than a paint callback.
            crate::runtime::cli_ui_startup_point("tui_first_frame_submitted");
        }

        if app.should_quit() {
            break;
        }

        app.schedule_periodic_redraw_if_needed();
    }
    Ok(())
}

fn render_frame<B: ratatui::backend::Backend + io::Write>(
    terminal: &mut Terminal<B>,
    app: &mut TuiApp,
) -> io::Result<()> {
    // The markers are only an anti-tearing hint; a console without a VT parser
    // would print them as literal text instead of interpreting them.
    let synchronized = console_parses_ansi();
    if synchronized {
        execute!(terminal.backend_mut(), BeginSynchronizedUpdate)?;
    }
    let result = (|| {
        terminal.draw(|frame| ui::draw(frame, app))?;
        Ok(())
    })();
    let finish = if synchronized {
        execute!(terminal.backend_mut(), EndSynchronizedUpdate)
    } else {
        Ok(())
    };
    let outcome = result.and(finish);
    if outcome.is_ok() {
        // The OS window is named after the thread on screen. It is synced after
        // the frame closes so the escape cannot land inside the synchronized
        // block, and the module skips both the repeat and a redirected stdout.
        crate::terminal_title::set(app.window_title().as_str());
    }
    outcome
}

/// Whether this console actually parses escape sequences. Windows 7's conhost
/// has no VT parser and cannot gain one, yet crossterm always writes the
/// synchronized-update markers as raw ANSI on Windows, so every frame would
/// leak a literal `?2026` fragment into the viewport. The same answer decides
/// whether an SGR mouse-mode request is safe to send and whether the pointer
/// can be captured without stealing the console's own wheel scrolling.
/// `supports_ansi` also tries to enable VT processing first, so on a console
/// that can interpret the sequences they are kept.
pub(crate) fn console_parses_ansi() -> bool {
    static SUPPORTED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *SUPPORTED.get_or_init(|| {
        #[cfg(windows)]
        {
            crossterm::ansi_support::supports_ansi()
        }
        #[cfg(not(windows))]
        {
            true
        }
    })
}

fn resize_inline_terminal<B: ratatui::backend::Backend>(
    terminal: &mut Terminal<B>,
    mut backend: B,
) -> io::Result<()> {
    let size = backend.size()?;
    terminal.show_cursor()?;
    backend.set_cursor_position((0, 0))?;
    *terminal = Terminal::with_options(
        backend,
        TerminalOptions {
            viewport: Viewport::Inline(size.height.max(1)),
        },
    )?;
    terminal.clear()
}

/// Receive one startup fill, or never resolve once the producer is gone. A
/// closed channel must not turn the select into a busy loop.
async fn recv_startup_fill(
    rx: &mut Option<tokio::sync::mpsc::Receiver<app::StartupFill>>,
) -> Option<app::StartupFill> {
    let item = match rx.as_mut() {
        Some(receiver) => receiver.recv().await,
        None => return std::future::pending().await,
    };
    if item.is_none() {
        *rx = None;
    }
    item
}

fn setup_terminal() -> Result<(Terminal<CrosstermBackend<io::Stdout>>, bool)> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    enable_bracketed_paste_if_supported(&mut stdout)?;
    let keyboard_enhancement = enable_keyboard_enhancement(&mut stdout);

    // Use an inline viewport so the transcript stays in normal scrollback,
    // matching Codex-style wheel scrolling and native text selection.
    let (_, rows) = crossterm::terminal::size()?;
    let viewport = Viewport::Inline(rows.max(1));
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::with_options(backend, TerminalOptions { viewport })?;
    terminal.clear()?;
    Ok((terminal, keyboard_enhancement))
}

fn restore_terminal(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    keyboard_enhancement: bool,
) -> Result<()> {
    disable_raw_mode()?;
    disable_bracketed_paste_if_supported(terminal.backend_mut())?;
    disable_keyboard_enhancement_if_enabled(terminal.backend_mut(), keyboard_enhancement);
    if let Err(error) = execute!(terminal.backend_mut(), DisableMouseCapture) {
        if !looks_like_missing_saved_console_mode(&error) {
            return Err(error.into());
        }
    }
    terminal.show_cursor()?;
    Ok(())
}

/// Ask the terminal to report modified keys unambiguously (kitty keyboard
/// protocol). Without it most terminals fold Shift+Enter into a plain CR, so the
/// composer cannot tell a newline from a submit. A terminal that does not
/// implement the protocol ignores the request and keeps legacy input, so the
/// push is sent unconditionally: probing it first is exactly what fails on the
/// terminals that do support it, because the query has to wait for a reply and a
/// late or lost reply silently leaves Shift+Enter folded into CR again.
fn enable_keyboard_enhancement<W: io::Write>(writer: &mut W) -> bool {
    execute!(
        writer,
        PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
    )
    .is_ok()
}

fn disable_keyboard_enhancement_if_enabled<W: io::Write>(writer: &mut W, enabled: bool) {
    if enabled {
        let _ = execute!(writer, PopKeyboardEnhancementFlags);
    }
}

/// Whether this console can tell a modified Enter from a bare one.
///
/// VTE-based consoles (GNOME Terminal, Terminator, Tilix, Xfce4-terminal) never
/// speak the kitty keyboard protocol: their line discipline turns Shift+Enter
/// into the same CR as Enter before the app sees a byte, so no escape request
/// can recover the difference. The shortcut list has to name a key those
/// consoles can actually send — Alt+Enter arrives as `ESC CR` and Ctrl+J as LF,
/// which the composer already turns into a newline.
pub(crate) fn console_reports_modified_enter() -> bool {
    std::env::var_os("VTE_VERSION").is_none()
}

fn enable_bracketed_paste_if_supported<W: io::Write>(writer: &mut W) -> Result<()> {
    match execute!(writer, EnableBracketedPaste) {
        Ok(()) => Ok(()),
        Err(error) if should_ignore_bracketed_paste_error(&error) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn disable_bracketed_paste_if_supported<W: io::Write>(writer: &mut W) -> Result<()> {
    match execute!(writer, DisableBracketedPaste) {
        Ok(()) => Ok(()),
        Err(error) if should_ignore_bracketed_paste_error(&error) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn should_ignore_bracketed_paste_error(error: &io::Error) -> bool {
    cfg!(windows) && looks_like_legacy_windows_bracketed_paste_error(&error.to_string())
}

fn looks_like_legacy_windows_bracketed_paste_error(message: &str) -> bool {
    let message = message.to_ascii_lowercase();
    (message.contains("bracketed paste") || message.contains("bracked paste"))
        && message.contains("legacy windows api")
}

fn sync_mouse_mode(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    app: &mut TuiApp,
    mouse_capture_enabled: &mut Option<bool>,
) -> Result<()> {
    let desired_mouse_capture = app.mouse_capture_enabled();
    if *mouse_capture_enabled == Some(desired_mouse_capture) {
        return Ok(());
    }
    if mouse_capture_enabled.is_none() && !desired_mouse_capture {
        // Nothing was ever taken from the console: leave its modes untouched so
        // its own wheel scrolling and selection stay fully intact.
        *mouse_capture_enabled = Some(false);
        return Ok(());
    }
    if desired_mouse_capture {
        if let Err(error) = execute!(terminal.backend_mut(), EnableMouseCapture) {
            // A half-applied console mode is the worst outcome: the console has
            // stopped scrolling its scrollback, but the app is not receiving the
            // wheel either. Restore the original mode explicitly before giving up.
            let _ = execute!(terminal.backend_mut(), DisableMouseCapture);
            app.give_up_mouse_capture(error.to_string());
            *mouse_capture_enabled = Some(false);
            return Ok(());
        }
        // On Windows the capture command goes through Win32, which does not ask
        // for SGR reports. ConPTY otherwise delivers legacy mouse records as key
        // events, so the wheel never reaches the event stream. Only write the
        // escape on a console that parses escapes; a legacy conhost would print
        // the literal characters into the viewport.
        if console_parses_ansi() {
            let backend = terminal.backend_mut();
            let _ = backend.write_all(b"\x1b[?1006h");
            let _ = backend.flush();
        }
    } else {
        if let Err(error) = execute!(terminal.backend_mut(), DisableMouseCapture) {
            // A console that never had capture enabled has no saved mode to restore.
            // That is not a reason to end the session.
            if !looks_like_missing_saved_console_mode(&error) {
                return Err(error.into());
            }
        }
    }
    *mouse_capture_enabled = Some(desired_mouse_capture);
    Ok(())
}

fn looks_like_missing_saved_console_mode(error: &io::Error) -> bool {
    cfg!(windows) && error.to_string().contains("Initial console modes not set")
}

/// Every exit path out of the TUI closes the tunnel, including an error while
/// submitting the first prompt. `stop` is idempotent when nothing was opened.
struct TunnelExitGuard;

impl Drop for TunnelExitGuard {
    fn drop(&mut self) {
        crate::interlink_tunnel::stop();
    }
}

#[cfg(test)]
mod tests {
    use super::looks_like_legacy_windows_bracketed_paste_error;

    #[test]
    fn detects_legacy_windows_bracketed_paste_errors() {
        assert!(looks_like_legacy_windows_bracketed_paste_error(
            "bracketed paste not implemented in the legacy windows api"
        ));
        assert!(looks_like_legacy_windows_bracketed_paste_error(
            "Bracketed Paste not implemented in the Legacy Windows API"
        ));
        assert!(looks_like_legacy_windows_bracketed_paste_error(
            "bracked paste not implemented in the legacy windows api"
        ));
        assert!(!looks_like_legacy_windows_bracketed_paste_error(
            "initial console modes not set"
        ));
    }
}
