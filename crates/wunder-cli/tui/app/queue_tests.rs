//! Follow-ups typed while a turn is still running.
//!
//! The TUI holds them itself (codex's queued prompt), so the message the user
//! just typed is never dropped and the running card's state is never rewritten.
//! These tests pin the three facts a queue has to keep: the text is kept, the
//! transcript says so, and pulling it back gives the draft back.

use super::*;
use crate::args::Cli;
use clap::Parser;

async fn queue_fixture(tag: &str) -> (super::snapshot_tests::TempRoot, TuiApp) {
    let root = super::snapshot_tests::TempRoot::new(tag);
    let global = Cli::parse_from([
        "wunder-cli",
        "--lang",
        "en-US",
        "--user",
        "queue_user",
        "--temp-root",
        root.path().to_string_lossy().as_ref(),
    ])
    .global;
    let runtime = super::snapshot_tests::fixture_runtime(root.path());
    let (requester, _notifications) = crate::tui::frame_scheduler::spawn_frame_scheduler();
    let mut app = TuiApp::new(runtime, global, Some("queue-thread".to_string()), requester)
        .await
        .expect("queue fixture app");
    app.complete_startup_fills().await;
    (root, app)
}

/// A thread is mid-turn exactly when `thread_is_running` says so; the fixture
/// marks the visible thread busy and registers its live stream, which is the
/// same pair production sets before it admits the request.
fn mark_running(app: &mut TuiApp) {
    app.busy = true;
    app.active_stream_sessions.insert(app.session_id.clone());
}

fn tool_log_count(app: &TuiApp) -> usize {
    app.logs
        .iter()
        .filter(|entry| matches!(entry.kind, LogKind::Tool))
        .count()
}

fn last_log_text(app: &TuiApp) -> String {
    app.logs
        .last()
        .map(|entry| entry.text.clone())
        .unwrap_or_default()
}

#[tokio::test]
async fn a_prompt_typed_mid_turn_is_queued_instead_of_dropped() {
    let (_root, mut app) = queue_fixture("queue_enqueue").await;
    mark_running(&mut app);
    let tools_before = tool_log_count(&app);
    let logs_before = app.logs.len();

    app.submit_line("second question".to_string())
        .await
        .expect("submit");

    assert_eq!(app.queued_prompts.len(), 1, "the follow-up is held");
    assert!(app.queued_prompts[0].prompt.contains("second question"));
    let notice = last_log_text(&app);
    assert!(
        notice.contains("waiting to send #1"),
        "the transcript names the queued message: {notice}"
    );
    // A queued prompt is announced, not echoed as a user turn: the echo belongs
    // to the moment it is actually sent, otherwise the same text lands twice.
    assert!(
        !app.logs
            .iter()
            .any(|entry| matches!(entry.kind, LogKind::User)),
        "a held message must not print a user turn yet"
    );
    // Holding input must not touch the cards the running turn already drew.
    assert_eq!(tool_log_count(&app), tools_before);
    assert_eq!(
        app.logs.len(),
        logs_before + 1,
        "exactly one notice is added"
    );
}

#[tokio::test]
async fn the_queue_keeps_order_and_its_cap() {
    let (_root, mut app) = queue_fixture("queue_cap").await;
    mark_running(&mut app);

    for index in 1..=8 {
        app.submit_line(format!("follow-up {index}"))
            .await
            .expect("submit");
    }
    assert_eq!(app.queued_prompts.len(), 8);
    assert!(app.queued_prompts[0].prompt.contains("follow-up 1"));
    assert!(app.queued_prompts[7].prompt.contains("follow-up 8"));

    // The ninth is refused with a notice instead of silently growing the queue.
    app.submit_line("follow-up 9".to_string())
        .await
        .expect("submit");
    assert_eq!(app.queued_prompts.len(), 8, "the cap holds");
    assert!(
        last_log_text(&app).contains("queue is full"),
        "the refusal is visible: {}",
        last_log_text(&app)
    );
}

#[tokio::test]
async fn up_pulls_the_newest_queued_prompt_back_into_the_draft() {
    let (_root, mut app) = queue_fixture("queue_edit").await;
    mark_running(&mut app);
    app.submit_line("first follow-up".to_string())
        .await
        .expect("submit");
    app.submit_line("second follow-up".to_string())
        .await
        .expect("submit");
    assert_eq!(app.queued_prompts.len(), 2);

    app.input.clear();
    app.input_cursor = 0;
    app.on_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE))
        .await
        .expect("pull the queued prompt back");

    assert_eq!(app.queued_prompts.len(), 1, "one entry left the queue");
    assert!(
        app.input.contains("second follow-up"),
        "the draft now holds it: {}",
        app.input
    );
    assert!(app.queued_prompts[0].prompt.contains("first follow-up"));
}

#[tokio::test]
async fn ctrl_s_interjects_without_discarding_the_queued_prompt() {
    let (_root, mut app) = queue_fixture("queue_send_now").await;
    mark_running(&mut app);
    app.submit_line("send this next".to_string())
        .await
        .expect("queue the follow-up");
    let session = app.session_id.clone();
    app.runtime.state.monitor.register(
        &session,
        &app.runtime.user_id,
        "",
        "running command",
        false,
    );

    app.on_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL))
        .await
        .expect("interject");

    assert_eq!(app.queued_prompts.len(), 1, "the successor stays queued");
    assert!(!app.turn_was_interrupted, "this is not an Esc rollback");
    assert!(
        app.runtime.state.monitor.is_cancelled(&session),
        "the old execution is asked to stop"
    );
    assert!(
        last_log_text(&app).contains("oldest queued message"),
        "the immediate dispatch is visible: {}",
        last_log_text(&app)
    );
}

#[tokio::test]
async fn an_engine_queued_turn_keeps_its_live_busy_state() {
    let (_root, mut app) = queue_fixture("queue_live_state").await;
    mark_running(&mut app);

    app.finish_queued_turn(2);

    assert!(app.busy, "queued work is not finished");
    assert!(app.thread_is_running(&app.session_id.clone()));
    assert!(app.active_stream_sessions.contains(&app.session_id));
}

#[tokio::test]
async fn an_engine_queued_turn_streams_live_deltas_after_the_lock_releases() {
    let root = super::snapshot_tests::TempRoot::new("queue_live_deltas");
    let global = Cli::parse_from([
        "wunder-cli",
        "--lang",
        "en-US",
        "--user",
        "queue_user",
        "--temp-root",
        root.path().to_string_lossy().as_ref(),
    ])
    .global;
    let runtime = super::snapshot_tests::fixture_runtime(root.path());
    runtime
        .state
        .config_store
        .update(|config| {
            config.agent_queue.enabled = true;
            config.llm.default = "offline".to_string();
            config.llm.models.insert(
                "offline".to_string(),
                wunder_server::config::LlmModelConfig {
                    provider: Some("virtual_replay".to_string()),
                    max_context: Some(131_072),
                    max_output: Some(512),
                    ..Default::default()
                },
            );
        })
        .await
        .expect("virtual model");
    let (requester, _notifications) = crate::tui::frame_scheduler::spawn_frame_scheduler();
    let mut app = TuiApp::new(
        runtime.clone(),
        global,
        Some("queue-live".to_string()),
        requester,
    )
    .await
    .expect("queue app");
    let token = match runtime
        .state
        .storage
        .try_acquire_session_lock("queue-live", &runtime.user_id, "agent-a", 120.0, 8)
        .expect("hold execution lock")
    {
        wunder_server::storage::SessionLockStatus::Acquired { lock_token } => lock_token,
        other => panic!("expected execution lock: {other:?}"),
    };

    app.start_stream_request(
        "1轮 give a short reply".to_string(),
        "1轮 give a short reply".to_string(),
        None,
        None,
    )
    .await
    .expect("queue request");
    assert!(app.engine_queue_sessions.contains("queue-live"));
    assert!(app.thread_registry.has_stream("queue-live"));
    app.thread_registry.remove_stream("queue-live");
    app.active_stream_sessions.remove("queue-live");
    app.restore_engine_queue_follow().await;
    assert!(
        app.thread_registry.has_stream("queue-live"),
        "reopening a queued thread restores its live subscription"
    );
    runtime
        .state
        .storage
        .release_session_lock("queue-live", &token)
        .expect("release execution lock");
    runtime.state.kernel.thread_runtime.clone().start();

    let mut answered = false;
    for _ in 0..200 {
        app.drain_stream_events().await;
        app.ensure_engine_queue_follow().await;
        if app
            .logs
            .iter()
            .any(|entry| entry.kind == LogKind::Assistant && entry.text.contains("本轮处理已完成"))
        {
            answered = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let tasks = runtime
        .state
        .storage
        .list_agent_tasks_by_thread("thread_queue-live", None, 8)
        .expect("queued task state");
    assert!(
        answered,
        "the queued reply must reach the transcript: logs={:?} tasks={tasks:?}",
        app.logs
    );
    assert!(
        app.stream_received_content_delta,
        "the queued reply must include live token deltas"
    );
}

#[tokio::test]
async fn an_execution_not_submitted_by_this_tui_still_gets_a_live_subscription() {
    let (_root, mut app) = queue_fixture("queue_external_follow").await;
    app.runtime
        .state
        .config_store
        .update(|config| config.agent_queue.enabled = true)
        .await
        .expect("enable runtime queue");
    let session = app.session_id.clone();
    let request = crate::build_wunder_request(
        &app.runtime,
        &app.global,
        "runtime-owned execution",
        &session,
        None,
    )
    .await
    .expect("build request");
    let outcome = app
        .runtime
        .state
        .kernel
        .thread_runtime
        .submit_user_request(request)
        .await
        .expect("admit runtime execution");
    let wunder_server::ThreadSubmitOutcome::Run(_, lease) = outcome else {
        panic!("fixture should own a direct execution lease");
    };
    let _lease = lease;
    assert!(!app.engine_queue_sessions.contains(&session));
    assert!(!app.thread_registry.has_stream(&session));

    app.ensure_engine_queue_follow().await;

    assert!(app.thread_registry.has_stream(&session));
    assert!(app.thread_is_running(&session));
}

#[tokio::test]
async fn consecutive_runtime_owned_turns_stay_visible_until_the_last_one_settles() {
    let root = super::snapshot_tests::TempRoot::new("queue_consecutive_external");
    let global = Cli::parse_from([
        "wunder-cli",
        "--lang",
        "en-US",
        "--user",
        "queue_user",
        "--temp-root",
        root.path().to_string_lossy().as_ref(),
    ])
    .global;
    let runtime = super::snapshot_tests::fixture_runtime(root.path());
    runtime
        .state
        .config_store
        .update(|config| {
            config.agent_queue.enabled = true;
            config.llm.default = "offline".to_string();
            config.llm.models.insert(
                "offline".to_string(),
                wunder_server::config::LlmModelConfig {
                    provider: Some("virtual_replay".to_string()),
                    max_context: Some(131_072),
                    max_output: Some(512),
                    ..Default::default()
                },
            );
        })
        .await
        .expect("virtual model");
    let (requester, _notifications) = crate::tui::frame_scheduler::spawn_frame_scheduler();
    let mut app = TuiApp::new(
        runtime.clone(),
        global,
        Some("queue-consecutive".to_string()),
        requester,
    )
    .await
    .expect("queue app");
    let token = match runtime
        .state
        .storage
        .try_acquire_session_lock("queue-consecutive", &runtime.user_id, "agent-a", 120.0, 8)
        .expect("hold execution lock")
    {
        wunder_server::storage::SessionLockStatus::Acquired { lock_token } => lock_token,
        other => panic!("expected execution lock: {other:?}"),
    };
    for prompt in ["1轮 first reply", "1轮 second reply"] {
        let request = crate::build_wunder_request(
            &app.runtime,
            &app.global,
            prompt,
            "queue-consecutive",
            None,
        )
        .await
        .expect("build queued request");
        let outcome = runtime
            .state
            .kernel
            .thread_runtime
            .submit_user_request(request)
            .await
            .expect("queue runtime-owned turn");
        assert!(matches!(
            outcome,
            wunder_server::ThreadSubmitOutcome::Queued(_)
        ));
    }
    app.ensure_engine_queue_follow().await;
    assert!(app.thread_is_running("queue-consecutive"));
    runtime
        .state
        .storage
        .release_session_lock("queue-consecutive", &token)
        .expect("release execution lock");
    runtime.state.kernel.thread_runtime.clone().start();

    let mut answers = 0usize;
    for _ in 0..400 {
        app.drain_stream_events().await;
        app.ensure_engine_queue_follow().await;
        answers = app
            .logs
            .iter()
            .filter(|entry| {
                entry.kind == LogKind::Assistant && entry.text.contains("本轮处理已完成")
            })
            .count();
        if answers == 1 {
            assert!(
                app.thread_is_running("queue-consecutive"),
                "the second queued run must not look idle between streams"
            );
        }
        if answers == 2 && !app.thread_is_running("queue-consecutive") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_eq!(answers, 2, "both runtime-owned replies must be visible");
    assert!(!app.thread_is_running("queue-consecutive"));
    assert!(!app.thread_registry.has_stream("queue-consecutive"));
}

#[tokio::test]
async fn a_lagged_broadcast_rebinds_instead_of_ignoring_a_lost_terminal() {
    let (_root, mut app) = queue_fixture("queue_lagged_terminal").await;
    let session = app.session_id.clone();
    let (events, receiver) = tokio::sync::broadcast::channel(1);
    for event in ["llm_output_delta", "final", "llm_request"] {
        events
            .send(StreamEvent {
                event: event.to_string(),
                data: serde_json::json!({"data": {"delta": "x", "answer": "x"}}),
                id: None,
                timestamp: None,
            })
            .expect("publish fixture event");
    }
    app.attach_engine_stream(session.clone(), receiver);
    for _ in 0..20 {
        app.drain_stream_events().await;
        tokio::task::yield_now().await;
    }

    assert!(app.runtime_follow_sessions.contains(&session),);
    assert!(
        !app.thread_registry.has_stream(&session),
        "the lagged subscription must be rebound against runtime liveness"
    );
}

#[tokio::test]
async fn the_queue_waits_while_the_thread_is_busy() {
    let (_root, mut app) = queue_fixture("queue_hold").await;
    mark_running(&mut app);
    app.submit_line("held until idle".to_string())
        .await
        .expect("submit");

    app.flush_queued_prompts().await;

    assert_eq!(
        app.queued_prompts.len(),
        1,
        "a busy thread must not consume the queue"
    );
    assert!(app.queued_prompts[0].prompt.contains("held until idle"));
}

#[tokio::test]
async fn the_busy_row_reports_how_many_are_waiting() {
    let (_root, mut app) = queue_fixture("queue_row").await;
    mark_running(&mut app);
    app.submit_line("one".to_string()).await.expect("submit");
    app.submit_line("two".to_string()).await.expect("submit");

    // The status row keeps the round's own status; the queue is a second, right-hand
    // note on the same row, so the running clock is never pushed aside by a count.
    let row = app.activity_line();
    assert!(!row.contains("waiting"), "status only: {row}");
    let hint = app
        .queued_prompt_hint(true)
        .expect("two held messages have a hint");
    assert!(hint.contains("2 waiting"), "{hint}");
    assert!(
        hint.contains("↑ edit") && hint.contains("Ctrl+S send now"),
        "the note names the two keys that act on it: {hint}"
    );
    let short = app
        .queued_prompt_hint(false)
        .expect("the short note survives a narrow frame");
    assert_eq!(short, "2 waiting");
}

#[test]
fn a_preview_stays_on_one_short_line() {
    let flat = queued_prompt_preview("  first line\n second   line ");
    assert_eq!(flat, "first line second line");

    let long = queued_prompt_preview(&"点".repeat(80));
    assert!(long.ends_with('…'), "a long preview is clipped: {long}");
    assert_eq!(long.chars().count(), 49);
}

/// An interrupt means "hold on": the follow-ups typed during the stopped round come back
/// down into the composer (codex's `on_interrupted_turn`), and nothing is sent on the
/// strength of the stream closing.
#[tokio::test]
async fn an_interrupted_turn_hands_the_queue_back_to_the_composer() {
    let (_root, mut app) = queue_fixture("queue_interrupt").await;
    mark_running(&mut app);
    app.submit_line("first follow-up".to_string())
        .await
        .expect("submit");
    app.submit_line("second follow-up".to_string())
        .await
        .expect("submit");
    app.input = "draft in progress".to_string();
    app.input_cursor = app.input.len();

    app.turn_was_interrupted = true;
    let session_id = app.session_id.clone();
    app.handle_stream_message(StreamMessage::Done { session_id });

    assert!(
        app.queued_prompts.is_empty(),
        "the queue is drained into the draft, not kept for autosend"
    );
    assert_eq!(
        app.input, "first follow-up\nsecond follow-up\ndraft in progress",
        "queued order first, the draft last, joined by newlines"
    );
    assert_eq!(app.input_cursor, app.input.len(), "caret waits at the end");
    assert!(
        last_log_text(&app).contains("went back into the composer"),
        "the restore is visible: {}",
        last_log_text(&app)
    );
    assert!(
        !app.logs
            .iter()
            .any(|entry| matches!(entry.kind, LogKind::User)),
        "nothing was sent on the interrupted round"
    );
}

/// The queue still advances on its own when the round ended by itself, so the interrupt
/// handling above only applies to a turn the user actually stopped.
#[tokio::test]
async fn a_turn_that_ended_on_its_own_keeps_the_queue_for_autosend() {
    let (_root, mut app) = queue_fixture("queue_autosend").await;
    mark_running(&mut app);
    app.submit_line("sends on its own".to_string())
        .await
        .expect("submit");

    app.turn_was_interrupted = false;
    let session_id = app.session_id.clone();
    app.handle_stream_message(StreamMessage::Done { session_id });

    assert_eq!(
        app.queued_prompts.len(),
        1,
        "a natural end leaves the follow-up queued for the idle tick"
    );
    assert!(app.input.is_empty(), "the draft stays untouched");
}
