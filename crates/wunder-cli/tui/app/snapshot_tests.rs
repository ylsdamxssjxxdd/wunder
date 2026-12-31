//! Frame-level snapshots: the real `ui::draw` composed over a real `TuiApp`.
//!
//! The fixture builds `CliRuntime` directly instead of calling `CliRuntime::init`, because
//! that helper writes about a dozen process-global `WUNDER_*` environment variables which
//! would leak into every other test in this binary. Storage, sessions and the workspace all
//! point at a temp directory, and the session id is fixed.

use super::*;
use crate::args::Cli;
use crate::runtime::CliWorkspace;
use crate::tui::app::text_selection::SelectionUnit;
use crate::tui::frame_scheduler::spawn_frame_scheduler;
use crate::tui::ui::layout::CONTENT_GUTTER_COLS;
use clap::Parser;
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use std::path::Path;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use wunder_server::config::Config;
use wunder_server::config_store::ConfigStore;
use wunder_server::state::{AppState, AppStateInitOptions};

pub(super) struct TempRoot(PathBuf);

impl TempRoot {
    pub(super) fn new(tag: &str) -> Self {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let mut root = std::env::temp_dir();
        root.push(format!(
            "wunder_cli_frame_{tag}_{}_{}",
            std::process::id(),
            stamp
        ));
        fs::create_dir_all(root.join("sessions").as_path()).expect("create sessions dir");
        fs::create_dir_all(root.join("workspace").as_path()).expect("create workspace dir");
        Self(root)
    }

    pub(super) fn path(&self) -> &Path {
        self.0.as_path()
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(self.0.as_path());
    }
}

pub(super) fn fixture_runtime(root: &Path) -> CliRuntime {
    let mut config = Config::default();
    config.server.mode = "cli".to_string();
    config.storage.backend = "sqlite".to_string();
    config.storage.data_root = root.join("data").to_string_lossy().to_string();
    config.workspace.root = root.join("workspace").to_string_lossy().to_string();
    config.channels.enabled = false;
    config.gateway.enabled = false;
    config.agent_queue.enabled = false;
    config.cron.enabled = false;
    config.security.approval_mode = Some("suggest".to_string());

    // The store reads its file on construction, so the fixture writes what it just built;
    // the alternative would be a config error logged into every snapshot run.
    fs::write(
        root.join("config.yaml"),
        serde_yaml::to_string(&config).expect("serialize fixture config"),
    )
    .expect("write fixture config");
    let config_store = ConfigStore::new(root.join("config.yaml"));
    let state =
        AppState::new_with_options(config_store, config, AppStateInitOptions::cli_default())
            .expect("fixture state");
    let workspace_root = root.join("workspace");
    let workspace = CliWorkspace {
        workspace_id: "ws_snapshot".to_string(),
        root_path: workspace_root.clone(),
        name: "snapshot".to_string(),
    };
    state.workspace.register_workspace_root(
        workspace.workspace_id.as_str(),
        workspace_root.to_string_lossy().as_ref(),
    );
    CliRuntime {
        state: Arc::new(state),
        launch_dir: root.to_path_buf(),
        temp_root: root.to_path_buf(),
        wunder_home: root.to_path_buf(),
        repo_root: root.to_path_buf(),
        user_id: "snapshot_user".to_string(),
        workspace,
        user_config: Default::default(),
        instance_id: "snapshot_instance".to_string(),
        instance_guard: None,
    }
}

/// A fictional but representative transcript: a user turn, a long reasoning block, a
/// finished command card, a patch card with a real hunk, and the final answer.
pub(super) async fn fixture_app(root: &Path) -> TuiApp {
    let global = Cli::parse_from([
        "wunder-cli",
        "--lang",
        "en-US",
        "--user",
        "snapshot_user",
        "--temp-root",
        root.to_string_lossy().as_ref(),
    ])
    .global;
    let runtime = fixture_runtime(root);
    let (requester, _notifications) = spawn_frame_scheduler();
    let mut app = TuiApp::new(
        runtime,
        global,
        Some("snapshot-thread".to_string()),
        requester,
    )
    .await
    .expect("fixture app");
    // Production lets these land after the first frame; a snapshot needs them now.
    app.complete_startup_fills().await;

    app.push_log(LogKind::User, "summarise the flaky test".to_string());
    let reasoning = (1..=12)
        .map(|n| format!("reasoning line {n}"))
        .collect::<Vec<_>>()
        .join("\n");
    app.push_log(LogKind::Reasoning, reasoning);

    let command = build_completed_command_log(
        &json!({
            "result": {
                "ok": true,
                "data": {
                    "results": [{
                        "command": "cargo test -p demo",
                        "returncode": 0,
                        "stdout": "running 3 tests\ntest alpha ... ok\ntest beta ... ok\ntest gamma ... ok\ntest result: ok. 3 passed\n"
                    }]
                },
                "meta": { "duration_ms": 812 }
            }
        }),
        false,
    )
    .expect("command card");
    app.push_special_log(LogKind::Tool, command.summary_text(), command);

    let patch = build_pending_patch_log(
        &json!({
            "input": "*** Begin Patch\n*** Update File: src/demo.rs\n@@ -3,3 +3,3 @@\n let gate = 1;\n-let flaky = true;\n+let flaky = false;\n*** End Patch"
        }),
        false,
    )
    .expect("patch card");
    app.push_special_log(LogKind::Tool, patch.summary_text(), patch);

    app.push_log(
        LogKind::Assistant,
        "Three tests pass; the flaky gate is now disabled.".to_string(),
    );
    app
}

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ctrl(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::CONTROL)
}

#[tokio::test]
async fn plan_explanation_remeasures_the_same_card() {
    let root = TempRoot::new("plan_rows");
    let mut app = fixture_app(root.path()).await;
    app.logs.clear();
    app.transcript_rows.clear();
    app.set_transcript_viewport(80, 20);
    let plan = json!([{"step": "Sample", "status": "in_progress"}]);
    app.apply_plan_update(&json!({"plan": plan}));
    let initial = app.entry_visual_line_count(0, 80);
    app.apply_plan_update(&json!({"plan": plan, "explanation": "Sample note"}));
    assert_eq!(app.logs.len(), 1);
    let rendered = app.render_entry_lines(0, false, 80).len();
    assert!(rendered > initial);
    assert_eq!(app.entry_visual_line_count(0, 80), rendered);
    app.apply_plan_update(&json!({"plan": plan}));
    assert_eq!(app.entry_visual_line_count(0, 80), initial);
}

#[tokio::test]
async fn tool_round_preamble_survives_an_answer_that_arrives_in_one_piece() {
    let root = TempRoot::new("preamble_single_shot");
    let mut app = fixture_app(root.path()).await;
    app.logs.clear();
    app.active_stream_sessions.insert(app.session_id.clone());
    feed_stream_event(&mut app, "llm_request", json!({}), 1);
    // No delta frames for this round: the provider answered in one piece and the
    // round ends with a tool call. The spoken preamble is the only place the
    // reader learns what the call is for, so it must not be dropped with the stream.
    feed_stream_event(
        &mut app,
        "llm_output",
        json!({
            "content": "I'll locate the resume path first.",
            "tool_calls": [{"id": "c1", "name": "执行命令", "args": "{}"}]
        }),
        2,
    );
    assert_eq!(
        assistant_texts(&app),
        vec!["I'll locate the resume path first."]
    );
}

#[tokio::test]
async fn tool_round_preamble_streams_once_without_being_repeated_by_the_full_frame() {
    let root = TempRoot::new("preamble_streamed");
    let mut app = fixture_app(root.path()).await;
    app.logs.clear();
    app.active_stream_sessions.insert(app.session_id.clone());
    feed_stream_event(&mut app, "llm_request", json!({}), 1);
    for (seq, delta) in [(2, "I'll locate "), (3, "the resume path first.")] {
        feed_stream_event(&mut app, "llm_output_delta", json!({"delta": delta}), seq);
    }
    feed_stream_event(
        &mut app,
        "llm_output",
        json!({
            "content": "I'll locate the resume path first.",
            "tool_calls": [{"id": "c1", "name": "执行命令", "args": "{}"}]
        }),
        4,
    );
    assert_eq!(
        assistant_texts(&app),
        vec!["I'll locate the resume path first."]
    );
}

fn assistant_texts(app: &TuiApp) -> Vec<&str> {
    app.logs
        .iter()
        .filter(|entry| matches!(entry.kind, LogKind::Assistant))
        .map(|entry| entry.text.as_str())
        .collect()
}

#[tokio::test]
async fn resume_restores_tool_cards_from_durable_history() {
    let root = TempRoot::new("resume_tool_cards");
    let mut app = fixture_app(root.path()).await;
    app.logs.clear();
    // The record shape a durable tool item projects into on resume: a tool name
    // and the finished payload, never a plain `content` message.
    let restored = app.restore_transcript_from_history(vec![
        json!({"role":"user","content":"run the demo tests"}),
        json!({
            "role":"tool",
            "kind":"tool_result",
            "item_id":"thread:tool-call_1",
            "tool":"执行命令",
            "tool_call_id":"call_1",
            "status":"completed",
            "ok":true,
            "args":{"content":"cargo test -p demo"},
            "data":{"results":[{
                "command":"cargo test -p demo",
                "returncode":0,
                "stdout":"running 3 tests\ntest result: ok\n",
                "stderr":""
            }]}
        }),
        json!({
            "role":"tool",
            "kind":"tool_result",
            "tool":"读取文件",
            "tool_call_id":"call_2",
            "status":"completed",
            "ok":true,
            "args":{"path":"src/demo.rs"},
            "data":{"content":"fn demo() {}"}
        }),
        json!({"role":"assistant","content":"the tests pass"}),
    ]);
    assert_eq!(restored, 4, "every history record keeps a visible cell");
    let command = app
        .logs
        .iter()
        .find(|entry| matches!(entry.special, Some(SpecialLogEntry::Command(_))))
        .expect("the command call restores as a command card");
    assert_eq!(command.text, "cargo test -p demo");
    let tools: Vec<&str> = app
        .logs
        .iter()
        .filter(|entry| matches!(entry.special, Some(SpecialLogEntry::Tool(_))))
        .map(|entry| entry.text.as_str())
        .collect();
    assert_eq!(tools.len(), 1, "a non-command tool keeps its own card");
    assert!(
        tools[0].contains("src/demo.rs"),
        "the tool card still names what it ran on: {}",
        tools[0]
    );
    assert!(
        !app.logs
            .iter()
            .any(|entry| entry.text.contains("[history]")),
        "a tool item must never degrade to a raw history preview"
    );
}

#[tokio::test]
async fn live_acceptance_shortcuts_open_without_consuming_question_marks_in_a_draft() {
    let root = TempRoot::new("shortcut_input");
    let mut app = fixture_app(root.path()).await;
    app.on_key(key(KeyCode::Char('?')))
        .await
        .expect("open help");
    assert!(app.shortcuts_visible);
    assert!(app.input.is_empty());
    app.on_key(key(KeyCode::Esc)).await.expect("close help");
    assert!(!app.shortcuts_visible);
    app.input = "why".to_string();
    app.input_cursor = app.input.len();
    app.on_key(key(KeyCode::Char('?')))
        .await
        .expect("type punctuation");
    assert_eq!(app.input, "why?");
    assert!(!app.shortcuts_visible);
}

#[tokio::test]
async fn live_acceptance_key_event_paste_keeps_newlines_in_the_draft() {
    let root = TempRoot::new("paste_keys");
    let mut app = fixture_app(root.path()).await;
    for ch in "first line".chars() {
        app.on_key(key(KeyCode::Char(ch)))
            .await
            .expect("paste character");
    }
    app.on_key(key(KeyCode::Enter))
        .await
        .expect("pasted newline");
    for ch in "second line".chars() {
        app.on_key(key(KeyCode::Char(ch)))
            .await
            .expect("paste character");
    }
    assert_eq!(app.input, "first line\nsecond line");
    assert!(!app.busy);
    app.plain_char_burst_last_at = Some(Instant::now() - Duration::from_millis(100));
    assert!(
        !app.should_treat_enter_as_paste_newline(),
        "Enter sends once the paste has settled"
    );
    app.clear_input_draft();
    app.on_key(key(KeyCode::Char('x')))
        .await
        .expect("short line");
    app.on_key(ctrl(KeyCode::Enter))
        .await
        .expect("Windows pasted LF");
    app.on_key(key(KeyCode::Char('y')))
        .await
        .expect("next line");
    assert_eq!(app.input, "x\ny");
    assert!(!app.busy, "pasted LF must never submit a partial message");
}

#[tokio::test]
async fn live_acceptance_shift_enter_inserts_a_newline_instead_of_sending() {
    let root = TempRoot::new("shift_enter_newline");
    let mut app = fixture_app(root.path()).await;
    app.on_key(key(KeyCode::Char('x')))
        .await
        .expect("type the first line");
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT))
        .await
        .expect("Shift+Enter inserts a newline");
    app.on_key(key(KeyCode::Char('y')))
        .await
        .expect("type the second line");
    assert_eq!(app.input, "x\ny");
    assert!(!app.busy, "Shift+Enter must insert a newline, not submit");
}

#[tokio::test]
async fn live_acceptance_fallback_keys_insert_newlines_without_modified_enter() {
    let root = TempRoot::new("fallback_newlines");
    let mut app = fixture_app(root.path()).await;
    app.on_key(key(KeyCode::Char('x')))
        .await
        .expect("type the first line");
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT))
        .await
        .expect("Alt+Enter inserts a newline");
    app.on_key(key(KeyCode::Char('y')))
        .await
        .expect("type the second line");
    app.on_key(ctrl(KeyCode::Char('j')))
        .await
        .expect("Ctrl+J inserts a newline");
    app.on_key(key(KeyCode::Char('z')))
        .await
        .expect("type the third line");
    assert_eq!(app.input, "x\ny\nz");
    assert!(!app.busy, "newline fallbacks must never submit");
}

#[tokio::test]
async fn live_acceptance_delta_frames_preserve_whitespace_and_repeated_tokens() {
    let root = TempRoot::new("stream_bytes");
    let mut app = fixture_app(root.path()).await;
    app.active_assistant = None;
    app.active_reasoning = None;
    let chunks = [
        "let", " ", "text", " = ", "\"", "ha", "ha", "\"", ";", "\n", "\n", "    ", "示例", "例",
    ];
    let expected = chunks.concat();
    for chunk in chunks {
        app.apply_stream_event(StreamEvent {
            event: "llm_output_delta".to_string(),
            data: json!({"delta": chunk, "reasoning_delta": chunk}),
            id: None,
            timestamp: None,
        });
    }
    assert_eq!(
        app.logs[app.active_assistant.expect("assistant")].text,
        expected
    );
    assert_eq!(
        app.logs[app.active_reasoning.expect("reasoning")].text,
        expected
    );
}

#[tokio::test]
async fn live_acceptance_incomplete_reasoning_and_answer_deltas_are_visible_without_duplication() {
    let root = TempRoot::new("stream_pending_preview");
    let mut app = fixture_app(root.path()).await;
    app.logs.clear();
    app.transcript_rows.clear();
    app.set_transcript_viewport(80, 20);
    feed_stream_event(&mut app, "llm_request", json!({}), 10070);
    app.active_stream_sessions.insert(app.session_id.clone());

    app.merge_reasoning_delta("Checking");
    let reasoning = app.active_reasoning.expect("reasoning entry");
    let reasoning_lines = app.render_entry_lines(reasoning, false, 80);
    assert!(reasoning_lines
        .iter()
        .any(|line| line.to_string().contains("Checking")));
    assert_eq!(
        reasoning_lines.len(),
        app.entry_visual_line_count(reasoning, 80)
    );
    // The status row names the phase; the thinking text lives only in the card.
    // Echoing it above the card was the duplicate block readers reported.
    let activity = app.activity_line();
    assert!(!activity.contains("Checking"), "{activity}");
    assert!(
        activity.contains("Thinking") || activity.contains("思考中"),
        "{activity}"
    );

    app.merge_assistant_delta("Hello");
    let assistant = app.active_assistant.expect("assistant entry");
    assert!(app
        .render_entry_lines(assistant, false, 80)
        .iter()
        .any(|line| line.to_string().contains("Hello")));
    app.merge_assistant_delta(" world\n");
    let live = app
        .render_entry_lines(assistant, false, 80)
        .iter()
        .map(|line| line.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(live.matches("Hello world").count(), 1, "{live}");

    app.finalize_all_markdown_streams();
    let actual = app
        .render_entry_lines(assistant, false, 80)
        .iter()
        .map(|line| line.to_string())
        .collect::<Vec<_>>();
    let mut expected = render_markdown_lines(LogKind::Assistant, "Hello world\n", 80)
        .iter()
        .map(|line| line.to_string())
        .collect::<Vec<_>>();
    if assistant > 0 {
        expected.insert(0, String::new());
    }
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn final_assistant_table_uses_the_completed_markdown_layout() {
    let root = TempRoot::new("final_assistant_table");
    let mut app = fixture_app(root.path()).await;
    app.logs.clear();
    app.transcript_rows.clear();
    app.set_transcript_viewport(40, 20);

    let source = "| State | Result |\n| --- | --- |\n| **ready** | `ok` |\n";
    app.merge_assistant_delta("| State | Result |\n");
    app.merge_assistant_delta("| --- | --- |\n");
    app.merge_assistant_delta("| **ready** | `ok` |\n");
    app.merge_final_answer(source);

    let index = app.active_assistant.expect("assistant entry");
    let lines = app
        .render_entry_lines(index, false, 40)
        .iter()
        .map(|line| line.to_string())
        .collect::<Vec<_>>();
    let visible = lines.join("\n");
    assert!(
        visible.contains("State") && visible.contains("Result"),
        "{visible}"
    );
    assert!(
        visible.contains("ready") && visible.contains("ok"),
        "{visible}"
    );
    assert!(visible.contains('━'), "{visible}");
    assert!(!visible.contains("| ---"), "{visible}");
}

#[tokio::test]
async fn assistant_markdown_is_deferred_until_the_final_answer() {
    let root = TempRoot::new("assistant_markdown_deferred");
    let mut app = fixture_app(root.path()).await;
    app.logs.clear();
    app.transcript_rows.clear();
    app.set_transcript_viewport(80, 40);
    let source = "# Heading\n\n**bold** and `code`";
    app.merge_assistant_delta(source);
    let index = app.active_assistant.expect("assistant entry");

    let streaming = app
        .render_entry_lines(index, false, 80)
        .iter()
        .map(|line| line.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(streaming.contains("**bold** and `code`"), "{streaming}");
    assert!(app.assistant_markdown_stream.is_some());

    app.set_transcript_viewport(60, 40);
    let resized = app
        .render_entry_lines(index, false, 60)
        .iter()
        .map(|line| line.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(resized.contains("**bold** and `code`"), "{resized}");

    app.merge_final_answer(source);
    let finished = app.render_entry_lines(index, false, 60);
    let visible = finished
        .iter()
        .map(|line| line.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !visible.contains("**bold**") && !visible.contains("`code`"),
        "{visible}"
    );
    assert!(visible.contains("bold and code"), "{visible}");
    assert!(app.assistant_markdown_stream.is_none());
}

#[tokio::test]
async fn assistant_markdown_blocks_keep_codex_shape_after_streaming() {
    let root = TempRoot::new("assistant_markdown_blocks");
    let mut app = fixture_app(root.path()).await;
    app.logs.clear();
    app.transcript_rows.clear();
    app.set_transcript_viewport(80, 40);
    let source = "# Heading\n\n**bold** and *italic* with `code`\n\n> quoted\n\n\
                  - [ ] open\n- [x] done\n\n---\n\n| State | Result |\n| --- | --- |\n| ready | ok |\n";
    for line in source.split_inclusive('\n') {
        app.merge_assistant_delta(line);
    }
    app.merge_final_answer(source);

    let index = app.active_assistant.expect("assistant entry");
    let lines = app
        .render_entry_lines(index, false, 80)
        .iter()
        .map(|line| line.to_string())
        .collect::<Vec<_>>();
    let visible = lines.join("\n");
    assert!(visible.contains("# Heading"), "{visible}");
    assert!(visible.contains("> quoted"), "{visible}");
    assert!(
        visible.contains("☐ open") && visible.contains("☑ done"),
        "{visible}"
    );
    assert!(visible.contains("———"), "{visible}");
    assert!(visible.contains('━'), "{visible}");
    assert!(
        !visible.contains("[ ]") && !visible.contains("[x]"),
        "{visible}"
    );
    assert!(!visible.contains("```"), "{visible}");
}

#[tokio::test]
async fn complete_reasoning_frames_do_not_duplicate_the_streamed_block() {
    let root = TempRoot::new("reasoning_full_frame");
    let mut app = fixture_app(root.path()).await;
    app.logs.clear();
    app.transcript_rows.clear();
    app.set_transcript_viewport(80, 20);

    app.merge_reasoning_delta("First step\n");
    app.merge_reasoning_delta("Second step");
    let index = app.active_reasoning.expect("reasoning entry");

    // A complete frame closes the stream; a second one (llm_output then final)
    // must be idempotent, not another copy of the whole block.
    let full = "First step\nSecond step\nThird step";
    app.merge_reasoning_content(full);
    app.merge_reasoning_content(full);

    let text = app.logs[index].text.clone();
    assert_eq!(text, full);
    assert_eq!(text.matches("First step").count(), 1, "{text}");
    assert!(!app.entry_is_streaming(LogKind::Reasoning, index));

    // The rendered card must come from the authoritative text alone: no
    // leftover incremental lines appended under it.
    let rendered = app
        .render_entry_lines(index, false, 80)
        .iter()
        .map(|line| line.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(rendered.matches("First step").count(), 1, "{rendered}");
}

#[tokio::test]
async fn malformed_patch_arguments_use_one_tool_card_without_a_duplicate_marker() {
    let root = TempRoot::new("tool_fallback_card");
    let mut app = fixture_app(root.path()).await;
    app.logs.clear();
    app.transcript_rows.clear();
    feed_stream_event(
        &mut app,
        "tool_call",
        json!({"tool": "文本编辑", "args": {}, "tool_call_id": "call-invalid", "turn_id": "turn-invalid"}),
        10080,
    );
    assert_eq!(app.logs.len(), 1);
    let pending = app
        .render_entry_lines(0, false, 80)
        .iter()
        .map(|line| line.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!pending.contains("• •"), "{pending}");
    assert!(app.logs[0].special.is_some());

    feed_stream_event(
        &mut app,
        "tool_result",
        json!({"tool": "文本编辑", "tool_call_id": "call-invalid", "turn_id": "turn-invalid", "result": {"ok": false, "error": "missing file_path"}}),
        10081,
    );
    assert_eq!(app.logs.len(), 1, "the result settles the same card");
    assert!(app.logs[0]
        .special
        .as_ref()
        .is_some_and(|entry| !entry.is_pending()));
}

#[tokio::test]
async fn live_acceptance_new_thread_owns_a_lease_before_accepting_commands() {
    let root = TempRoot::new("new_thread_lease");
    let mut app = fixture_app(root.path()).await;
    let previous = app.session_id.clone();
    let owner = app.open_instance_id.clone();
    app.switch_to_new_session().await;
    assert_ne!(app.session_id, previous);
    app.validate_thread_lease()
        .expect("new thread owns its lease");
    assert!(app
        .runtime
        .state
        .storage
        .get_thread_open_lease(&previous, &app.runtime.user_id)
        .expect("read previous lease")
        .is_none());
    app.submit_line("/status".to_string())
        .await
        .expect("command in new thread");
    app.switch_to_existing_session(&previous)
        .await
        .expect("return to previous thread");
    assert_eq!(app.session_id, previous);
    assert_eq!(app.open_instance_id, owner);
    app.validate_thread_lease()
        .expect("resumed thread owns its lease");
}

#[tokio::test]
async fn ctrl_r_searches_the_composer_history_and_escape_restores_the_draft() {
    let root = TempRoot::new("history_search");
    let mut app = fixture_app(root.path()).await;
    app.history = vec![
        "cargo test -p alpha".to_string(),
        "explain the flaky gate".to_string(),
        "cargo test -p beta".to_string(),
    ];
    app.input = "draft in progress".to_string();
    app.input_cursor = app.input.len();

    // Ctrl+R starts a reverse search on the newest entry.
    app.on_key(ctrl(KeyCode::Char('r'))).await.expect("ctrl+r");
    assert_eq!(app.input, "cargo test -p beta");
    assert!(app.history_search.is_some());

    // Typing narrows by substring; the preview follows the query.
    app.on_key(key(KeyCode::Char('a'))).await.expect("type a");
    app.on_key(key(KeyCode::Char('l'))).await.expect("type l");
    app.on_key(key(KeyCode::Char('p'))).await.expect("type p");
    assert_eq!(app.input, "cargo test -p alpha");

    // Stepping in reverse keeps looking older; there is nothing older to find.
    app.on_key(ctrl(KeyCode::Char('r'))).await.expect("step");
    assert_eq!(app.input, "cargo test -p alpha");

    // Esc restores whatever was being typed before the search.
    app.on_key(key(KeyCode::Esc)).await.expect("cancel");
    assert!(app.history_search.is_none());
    assert_eq!(app.input, "draft in progress");
}

#[tokio::test]
async fn ctrl_r_accepts_the_match_with_enter() {
    let root = TempRoot::new("history_accept");
    let mut app = fixture_app(root.path()).await;
    app.history = vec!["first command".to_string(), "second command".to_string()];
    app.input.clear();
    app.input_cursor = 0;

    app.on_key(ctrl(KeyCode::Char('r'))).await.expect("ctrl+r");
    app.on_key(key(KeyCode::Char('f'))).await.expect("type f");
    app.on_key(key(KeyCode::Enter)).await.expect("accept");

    assert!(app.history_search.is_none());
    assert_eq!(app.input, "first command");
}

#[tokio::test]
async fn the_exit_summary_names_a_stopped_round_and_the_resume_command() {
    let root = TempRoot::new("exit_summary");
    let mut app = fixture_app(root.path()).await;

    // An idle session still tells the shell how to come back to this thread.
    let idle = app.exit_summary();
    assert_eq!(idle.len(), 1, "{idle:?}");
    assert!(idle[0].starts_with("wunder-cli resume "), "{idle:?}");
    assert!(idle[0].ends_with(&app.session_id), "{idle:?}");

    // A running round that the user asked to stop is named as stopped.
    app.active_stream_sessions.insert(app.session_id.clone());
    app.turn_was_interrupted = true;
    let stopped = app.exit_summary();
    assert!(stopped[0].contains("stopped"), "{stopped:?}");
    assert!(stopped[1].starts_with("wunder-cli resume "), "{stopped:?}");
}

pub(super) fn draw_rows(app: &mut TuiApp, width: u16, height: u16) -> Vec<String> {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
    terminal
        .draw(|frame| crate::tui::ui::draw(frame, app))
        .expect("draw");
    let buffer = terminal.backend().buffer().clone();
    (0..height)
        .map(|row| {
            (0..width)
                .map(|column| buffer[(column, row)].symbol().to_string())
                .collect::<String>()
                .trim_end()
                .to_string()
        })
        .collect()
}

#[tokio::test]
async fn enter_dispatches_the_highlighted_slash_completion() {
    let root = TempRoot::new("slash_completion_enter");
    let mut app = fixture_app(root.path()).await;
    app.input = "/".to_string();
    app.input_cursor = app.input.len();

    app.on_key(key(KeyCode::Down))
        .await
        .expect("highlight the second command");
    assert_eq!(app.popup_selected_index, 1);
    app.on_key(key(KeyCode::Enter))
        .await
        .expect("dispatch the highlighted command");

    assert!(app.input.is_empty());
    assert!(
        app.logs.iter().any(|entry| entry.text == "status"),
        "the second candidate is /status: {:?}",
        app.logs
            .iter()
            .map(|entry| entry.text.as_str())
            .collect::<Vec<_>>()
    );
    assert!(
        !app.logs
            .iter()
            .any(|entry| entry.text.contains("unknown command: /")),
        "the raw slash must not be submitted"
    );
}

#[tokio::test]
async fn an_absolute_path_is_sent_as_a_user_message_instead_of_an_unknown_command() {
    let root = TempRoot::new("slash_absolute_path");
    let mut app = fixture_app(root.path()).await;
    let path = root.path().join("xxx路径").to_string_lossy().to_string();

    app.submit_line(path.clone()).await.expect("submit path");

    assert!(app.history.iter().any(|entry| entry == &path));
    assert!(
        app.logs
            .iter()
            .any(|entry| entry.kind == LogKind::User && entry.text == path),
        "the path must reach the model as a user message: {:?}",
        app.logs
    );
    assert!(
        !app.logs
            .iter()
            .any(|entry| entry.text.contains("unknown command")),
        "an absolute path must not enter slash-command dispatch"
    );
}

#[tokio::test]
async fn live_reasoning_streams_inline_and_stays_available_in_the_transcript() {
    let root = TempRoot::new("reasoning_projection");
    let mut app = fixture_app(root.path()).await;
    app.logs.clear();
    app.transcript_rows.clear();
    feed_stream_event(&mut app, "llm_request", json!({}), 10101);
    for index in 0..60 {
        feed_stream_event(
            &mut app,
            "llm_output_delta",
            json!({
                "reasoning_delta": format!("private-thought-{index:03}\n")
            }),
            10102 + index,
        );
    }
    // The live view follows the newest thought; the complete transcript retains
    // the full stream for review after the round settles.
    let frame = draw_rows(&mut app, 60, 18).join("\n");
    assert!(
        frame.contains("private-thought-059"),
        "the latest live thought is on screen: {frame}"
    );
    app.finalize_all_markdown_streams();
    assert!(app.handle_transcript_view_key(ctrl(KeyCode::Char('t'))));
    let transcript = app
        .transcript_view_frame(60, 200)
        .iter()
        .map(|line| line.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(transcript.contains("private-thought-000"));
    assert!(transcript.contains("private-thought-059"));
}

#[tokio::test]
async fn resizing_the_inline_terminal_keeps_the_composer_at_the_bottom() {
    use crate::tui::resize_inline_terminal;
    use ratatui::{TerminalOptions, Viewport};

    let root = TempRoot::new("inline_resize");
    let mut app = fixture_app(root.path()).await;
    let mut terminal = Terminal::with_options(
        TestBackend::new(80, 24),
        TerminalOptions {
            viewport: Viewport::Inline(24),
        },
    )
    .expect("terminal");
    terminal
        .draw(|frame| crate::tui::ui::draw(frame, &mut app))
        .expect("draw");
    for (width, height) in [(60, 18), (120, 36), (45, 20), (100, 30)] {
        terminal.backend_mut().resize(width, height);
        let backend = terminal.backend().clone();
        resize_inline_terminal(&mut terminal, backend).expect("resize");
        terminal
            .draw(|frame| crate::tui::ui::draw(frame, &mut app))
            .expect("draw");
        assert_eq!(terminal.get_frame().area(), Rect::new(0, 0, width, height));
        assert_eq!(
            app.input_mouse_region.bottom(),
            height,
            "composer left a bottom gap"
        );
    }
}

#[tokio::test]
async fn tool_progress_never_becomes_an_assistant_message() {
    let root = TempRoot::new("tool_progress_projection");
    let mut app = fixture_app(root.path()).await;
    app.logs.clear();
    app.transcript_rows.clear();
    feed_stream_event(&mut app, "llm_request", json!({}), 11001);
    feed_stream_event(
        &mut app,
        "llm_output",
        json!({"tool_calls": [{"id": "fixture-call"}]}),
        11002,
    );
    feed_stream_event(
        &mut app,
        "tool_call",
        json!({
            "tool": "read_file", "args": {"path": "sample.txt"},
            "tool_call_id": "fixture-call", "turn_id": "fixture-turn"
        }),
        11003,
    );
    feed_stream_event(
        &mut app,
        "tool_result",
        json!({
            "tool": "read_file", "tool_call_id": "fixture-call", "turn_id": "fixture-turn",
            "result": {"ok": true, "data": {"content": "fixture value"}}
        }),
        11004,
    );
    feed_stream_event(&mut app, "llm_request", json!({}), 11005);
    feed_stream_event(
        &mut app,
        "llm_output_delta",
        json!({"delta": "fixture answer\n"}),
        11006,
    );
    feed_stream_event(
        &mut app,
        "final",
        json!({"answer": "fixture answer"}),
        11007,
    );
    app.handle_stream_message(StreamMessage::Done {
        session_id: app.session_id.clone(),
    });
    let frame = draw_rows(&mut app, 80, 24).join("\n");
    assert!(
        frame.contains("sample.txt") && frame.contains("fixture answer"),
        "{frame}"
    );
    assert!(!frame.contains("calling tools"), "stale progress: {frame}");
    assert!(app
        .logs
        .iter()
        .filter(|entry| entry.kind == LogKind::Assistant)
        .all(|entry| entry.text == "fixture answer\n" || entry.text == "fixture answer"));
}

#[tokio::test]
async fn a_reported_stream_error_does_not_add_an_empty_output_error_on_done() {
    let root = TempRoot::new("reported_error_done");
    let mut app = fixture_app(root.path()).await;
    app.logs.clear();
    app.transcript_rows.clear();
    feed_stream_event(&mut app, "llm_request", json!({}), 12001);
    feed_stream_event(
        &mut app,
        "error",
        json!({"message": "fixture request cancelled"}),
        12002,
    );
    feed_stream_event(
        &mut app,
        "turn_terminal",
        json!({"status": "cancelled"}),
        12003,
    );
    app.handle_stream_message(StreamMessage::Done {
        session_id: app.session_id.clone(),
    });
    assert_eq!(
        app.logs
            .iter()
            .filter(|entry| entry.kind == LogKind::Error)
            .count(),
        1
    );
    assert_eq!(
        app.live_thread_status(&app.session_id),
        Some(wunder_server::ThreadStatus::Failed)
    );
}

#[tokio::test]
async fn the_first_screen_of_a_long_transcript_stays_reachable() {
    let root = TempRoot::new("history_reach");
    let mut app = fixture_app(root.path()).await;
    app.logs.clear();
    app.transcript_rows.clear();
    app.set_transcript_viewport(60, 10);
    app.push_log(LogKind::User, "first-screen-marker".to_string());
    for index in 0..40 {
        app.push_log(LogKind::Info, format!("filler-{index}"));
    }
    let tail = app
        .transcript_rendered_view(60, 10, false)
        .lines
        .iter()
        .map(|line| line.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !tail.contains("first-screen-marker"),
        "the tail starts far below it: {tail}"
    );
    // Nothing is handed to the terminal any more: the oldest card is still in the
    // document, so the window can be walked all the way back to it.
    app.scroll_transcript_to_top();
    app.invalidate_transcript_metrics();
    let top = app
        .transcript_rendered_view(60, 10, false)
        .lines
        .iter()
        .map(|line| line.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        top.contains("first-screen-marker"),
        "the whole history is the document: {top}"
    );
}

#[tokio::test]
async fn resizing_a_stream_reprojects_all_text_without_losing_or_reordering_lines() {
    let root = TempRoot::new("stream_resize");
    let mut app = fixture_app(root.path()).await;
    app.logs.clear();
    app.transcript_rows.clear();
    app.set_transcript_viewport(80, 12);
    app.merge_assistant_delta("first-marker\n\nsecond-marker\n\n");
    app.set_transcript_viewport(24, 12);
    app.merge_assistant_delta("third-marker\n\n");
    app.finalize_all_markdown_streams();
    let actual = app
        .render_entry_lines(0, false, 24)
        .iter()
        .map(|line| line.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    let expected = render_markdown_lines(LogKind::Assistant, &app.logs[0].text, 24)
        .iter()
        .map(|line| line.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn the_frame_composes_every_card_at_forty_eighty_and_one_hundred_twenty_columns() {
    let root = TempRoot::new("widths");
    for width in [40u16, 80, 120] {
        let mut app = fixture_app(root.path()).await;
        let rows = draw_rows(&mut app, width, 24);
        let frame = rows.join("\n");
        assert!(
            rows.iter()
                .all(|row| row.chars().count() <= usize::from(width)),
            "no row may exceed the frame at {width} columns"
        );
        // The tail is what a narrow frame can always show: the newest cards and the
        // composer. Older entries scroll out, which is the transcript's job.
        assert!(
            frame.contains("cargo test -p demo"),
            "command head: {frame}"
        );
        assert!(
            frame.contains("running 3 tests"),
            "command output head: {frame}"
        );
        assert!(frame.contains("src/demo.rs"), "patch head: {frame}");
        assert!(
            frame.contains("Three tests pass"),
            "the answer is on screen: {frame}"
        );
        assert!(
            frame.contains("Type a message"),
            "the composer keeps its placeholder: {frame}"
        );
    }

    // Only a frame wide enough to hold the whole transcript can be checked for what the
    // folds hide and what the head entries look like.
    let mut app = fixture_app(root.path()).await;
    let frame = draw_rows(&mut app, 120, 40).join("\n");
    assert!(
        frame.contains("▌ summarise"),
        "user row keeps its bar: {frame}"
    );
    assert!(
        frame.contains("+ Show thinking (enter)"),
        "reasoning folds with a key hint: {frame}"
    );
    assert!(
        !frame.contains("reasoning line 12"),
        "a folded block must not leak its tail: {frame}"
    );
    assert!(
        !frame.contains("reasoning line 5"),
        "and keeps only the head: {frame}"
    );
}

/// Codex keeps thinking visible inline: a folded block shows its head as a dim italic
/// margin note, not a bare disclosure line that hides the whole thought.
#[tokio::test]
async fn folded_thinking_shows_its_head_in_dim_italic() {
    use ratatui::style::Modifier;

    let root = TempRoot::new("reasoning_inline");
    let mut app = fixture_app(root.path()).await;
    let index = app
        .logs
        .iter()
        .position(|entry| entry.kind == LogKind::Reasoning)
        .expect("reasoning entry");
    let lines = app.render_entry_lines(index, false, 80);
    let text = |line: &ratatui::text::Line<'_>| {
        line.spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect::<String>()
    };
    let rendered = lines.iter().map(text).collect::<Vec<_>>();
    assert!(
        rendered
            .iter()
            .any(|line| line.contains("reasoning line 1")),
        "the folded head stays visible: {rendered:?}"
    );
    assert!(
        !rendered
            .iter()
            .any(|line| line.contains("reasoning line 12")),
        "the tail stays folded: {rendered:?}"
    );
    let mut found_upright_marker = false;
    for line in &lines {
        let content = text(line);
        if content.contains("reasoning line") {
            for span in &line.spans {
                if span.content == log_prefix(LogKind::Reasoning) {
                    assert!(span.style.add_modifier.contains(Modifier::DIM));
                    assert!(!span.style.add_modifier.contains(Modifier::ITALIC));
                    found_upright_marker = true;
                    continue;
                }
                assert!(
                    span.style.add_modifier.contains(Modifier::DIM)
                        && span.style.add_modifier.contains(Modifier::ITALIC),
                    "thinking reads as a margin note: {span:?}"
                );
            }
        }
    }
    assert!(
        found_upright_marker,
        "the reasoning status dot stays upright"
    );
}

#[tokio::test]
async fn the_working_line_and_the_transcript_view_reach_the_real_frame() {
    let root = TempRoot::new("activity");
    let mut app = fixture_app(root.path()).await;

    app.busy = true;
    let frame = draw_rows(&mut app, 80, 24).join("\n");
    assert!(
        frame.contains("Working"),
        "the activity row draws for any running turn: {frame}"
    );
    assert!(!frame.contains("● Working"), "{frame}");
    assert!(
        ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏", "◌"]
            .iter()
            .any(|glyph| frame.contains(&format!("{glyph} Working"))),
        "the activity row uses a loading glyph rather than a card status dot: {frame}"
    );

    // The Ctrl+T overlay is a modal reader over the same entries: what the folded frame
    // hid must appear, and the folded hint must be gone.
    let reasoning_index = app
        .logs
        .iter()
        .position(|entry| entry.kind == LogKind::Reasoning)
        .expect("reasoning entry");
    assert!(
        app.handle_transcript_view_key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL))
    );
    let opened = draw_rows(&mut app, 80, 24).join("\n");
    assert!(opened.contains("reasoning line 12"), "{opened}");
    assert!(
        opened.contains("transcript "),
        "the view states its own extent: {opened}"
    );

    // Closing returns the frame to the folded measurement; the cache invalidation is the
    // part that used to be forgotten.
    assert!(app.handle_transcript_view_key(KeyCode::Esc.into()));
    assert!(!app.transcript_view_open());
    let closed = draw_rows(&mut app, 80, 24).join("\n");
    assert!(!closed.contains("reasoning line 12"), "{closed}");

    // Enter on a selected card opens just that card.
    app.transcript_selected = Some(reasoning_index);
    assert!(app.toggle_selected_card());
    let expanded = draw_rows(&mut app, 80, 24).join("\n");
    assert!(expanded.contains("reasoning line 12"), "{expanded}");
    assert!(
        expanded.contains("cargo test -p demo"),
        "the rest of the transcript stays put"
    );
}

fn feed_stream_event(app: &mut TuiApp, event: &str, mut data: Value, seq: i64) {
    data.as_object_mut()
        .expect("object payload")
        .insert("event_id".to_string(), json!(seq));
    app.apply_stream_event(StreamEvent {
        event: event.to_string(),
        data,
        id: None,
        timestamp: None,
    });
}

#[tokio::test]
async fn transport_failure_survives_the_stream_done_marker() {
    let root = TempRoot::new("status-transport");
    let mut app = fixture_app(root.path()).await;
    let session_id = app.session_id.clone();
    app.handle_stream_message(StreamMessage::Error {
        session_id: session_id.clone(),
        error: "fixture transport error".into(),
    });
    app.handle_stream_message(StreamMessage::Done {
        session_id: session_id.clone(),
    });
    assert_eq!(
        app.live_thread_status(&session_id),
        Some(wunder_server::ThreadStatus::Failed)
    );
    assert!(!app.busy);
}

#[tokio::test]
async fn semantic_failed_terminal_survives_the_stream_done_marker() {
    let root = TempRoot::new("status-terminal");
    let mut app = fixture_app(root.path()).await;
    let session_id = app.session_id.clone();
    app.busy = true;
    app.active_stream_sessions.insert(session_id.clone());
    feed_stream_event(&mut app, "turn_terminal", json!({"status":"failed"}), 9001);
    assert_eq!(
        app.live_thread_status(&session_id),
        Some(wunder_server::ThreadStatus::Failed)
    );
    app.handle_stream_message(StreamMessage::Done {
        session_id: session_id.clone(),
    });
    assert_eq!(
        app.live_thread_status(&session_id),
        Some(wunder_server::ThreadStatus::Failed)
    );
    assert!(!app.busy);
}

#[tokio::test]
async fn background_error_is_not_replaced_by_done_before_replay() {
    let root = TempRoot::new("status-background");
    let mut app = fixture_app(root.path()).await;
    let session_id = "fixture-background".to_string();
    app.handle_stream_message(StreamMessage::Error {
        session_id: session_id.clone(),
        error: "fixture transport error".into(),
    });
    app.handle_stream_message(StreamMessage::Done {
        session_id: session_id.clone(),
    });
    assert_eq!(
        app.live_thread_status(&session_id),
        Some(wunder_server::ThreadStatus::Failed)
    );
    assert!(matches!(
        app.pending_thread_terminals.get(&session_id),
        Some(StreamMessage::Error { .. })
    ));
    assert_ne!(
        app.live_thread_status(&app.session_id),
        Some(wunder_server::ThreadStatus::Failed)
    );
}

#[tokio::test]
async fn a_finished_terminal_does_not_hide_live_work_or_a_new_catalog_run() {
    let root = TempRoot::new("status-next-run");
    let mut app = fixture_app(root.path()).await;
    let session_id = app.session_id.clone();
    app.busy = true;
    app.active_stream_sessions.insert(session_id.clone());
    app.thread_registry.record_terminal(
        &session_id,
        super::super::thread_registry::ThreadRunState::Finished,
    );
    assert_eq!(
        app.live_thread_status(&session_id),
        Some(wunder_server::ThreadStatus::Working),
        "a terminal marker cannot settle events that are still being folded"
    );

    app.busy = false;
    app.active_stream_sessions.remove(&session_id);
    let row = wunder_server::ThreadSnapshot {
        session_id: session_id.clone(),
        title: "next run".to_string(),
        status: wunder_server::ThreadStatus::Working,
        agent_id: None,
        workspace_id: None,
        workspace_name: None,
        workspace_path: None,
        workspace_color: None,
        parent_session_id: None,
        spawn_label: None,
        spawned_by: None,
        updated_at: 2.0,
        last_message_at: 2.0,
        child_threads: 0,
        user_round: 2,
        turn_status: "running".to_string(),
        last_activity: None,
        context_tokens: 0,
        consumed_tokens: 0,
        tool_calls: 0,
        model_rounds: None,
        change_seq: 2,
        pending_reason: None,
    };
    app.command_center = Some(CommandCenterState::new(vec![row], &session_id));
    app.refresh_command_center_statuses();
    assert_eq!(
        app.command_center.as_ref().unwrap().sessions[0].status,
        wunder_server::ThreadStatus::Working,
        "the previous run's terminal must not mask the catalog's newer run"
    );
}

#[tokio::test]
async fn waiting_terminal_is_preserved_and_new_submission_clears_old_failure() {
    let root = TempRoot::new("status-restart");
    let mut app = fixture_app(root.path()).await;
    let session_id = app.session_id.clone();
    app.handle_stream_message(StreamMessage::Error {
        session_id: session_id.clone(),
        error: "fixture error".into(),
    });
    app.thread_registry.set_status(
        &session_id,
        super::super::thread_registry::ThreadRunState::Working,
    );
    feed_stream_event(
        &mut app,
        "turn_terminal",
        json!({"status":"waiting_input"}),
        9201,
    );
    app.handle_stream_message(StreamMessage::Done {
        session_id: session_id.clone(),
    });
    assert_eq!(
        app.live_thread_status(&session_id),
        Some(wunder_server::ThreadStatus::NeedsYou)
    );
    app.thread_registry.set_status(
        &session_id,
        super::super::thread_registry::ThreadRunState::Working,
    );
    app.handle_stream_message(StreamMessage::Done {
        session_id: session_id.clone(),
    });
    assert_eq!(
        app.live_thread_status(&session_id),
        Some(wunder_server::ThreadStatus::Finished)
    );
}

#[tokio::test]
async fn stream_end_never_leaves_tool_cards_running() {
    let root = TempRoot::new("status-tools");
    let mut app = fixture_app(root.path()).await;
    app.logs.clear();
    let session_id = app.session_id.clone();
    for (index, tool) in [
        "fixture_tool",
        "read_file",
        "execute_command",
        "apply_patch",
    ]
    .iter()
    .enumerate()
    {
        feed_stream_event(
            &mut app,
            "tool_call",
            json!({
                "tool":tool, "tool_call_id":format!("fixture-call-{index}"),
                "args":{"path":"fixture.txt","command":"fixture command",
                    "input":"*** Begin Patch\n*** Add File: fixture.txt\n+fixture text\n*** End Patch"}
            }),
            9100 + index as i64,
        );
    }
    app.handle_stream_message(StreamMessage::Done { session_id });
    let cards: Vec<_> = app
        .logs
        .iter()
        .filter(|entry| matches!(entry.kind, LogKind::Tool))
        .collect();
    assert!(!cards.is_empty());
    for card in cards {
        if let Some(special) = &card.special {
            let rendered = special.render_lines_for_width(100, true);
            let text = rendered
                .iter()
                .flat_map(|line| &line.spans)
                .map(|span| span.content.as_ref())
                .collect::<String>()
                .to_lowercase();
            // The outcome is the head's bullet: red for a card the stream never resolved.
            let failed_bullet = rendered
                .first()
                .and_then(|line| line.spans.first())
                .is_some_and(|span| span.style.fg == Some(ratatui::style::Color::Red));
            assert!(
                failed_bullet,
                "an unreported tool must show a non-success outcome: {text}"
            );
            assert!(
                !rendered
                    .iter()
                    .flat_map(|line| &line.spans)
                    .any(|span| span.content.trim()
                        == crate::tui::activity_indicator::RUNNING_INDICATOR
                        && (matches!(
                            span.style.fg,
                            Some(ratatui::style::Color::Rgb(..) | ratatui::style::Color::Cyan)
                        ) && span
                            .style
                            .add_modifier
                            .contains(ratatui::style::Modifier::BOLD))),
                "a settled turn must not keep a tool spinner: {special:?}"
            );
        }
    }
}

fn plain_lines(app: &mut TuiApp, index: usize, width: u16) -> String {
    app.render_entry_lines(index, false, width)
        .iter()
        .map(|line| {
            line.spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Every call owns one timeline entry, and a result settles that same entry even
/// after later calls have arrived.
#[tokio::test]
async fn workspace_reads_stay_individual_timeline_entries() {
    let root = TempRoot::new("tool_timeline");
    let mut app = fixture_app(root.path()).await;

    feed_stream_event(
        &mut app,
        "tool_call",
        json!({"tool": "read_file", "args": {"path": "src/alpha.rs"}, "tool_call_id": "call-1", "turn_id": "turn-1"}),
        101,
    );
    let read_index = app.logs.len() - 1;
    let base = app.logs.len();

    feed_stream_event(
        &mut app,
        "tool_call",
        json!({"tool": "list_files", "args": {"path": "src"}, "tool_call_id": "call-2", "turn_id": "turn-1"}),
        102,
    );
    assert_eq!(app.logs.len(), base + 1, "each read has its own entry");

    feed_stream_event(
        &mut app,
        "tool_result",
        json!({"tool": "list_files", "tool_call_id": "call-2", "turn_id": "turn-1",
               "result": {"ok": true, "data": {"entries": ["a.rs", "b.rs"]}}}),
        103,
    );
    feed_stream_event(
        &mut app,
        "tool_call",
        json!({"tool": "write_file", "args": {"path": "src/gamma.rs"}, "tool_call_id": "call-3", "turn_id": "turn-1"}),
        104,
    );
    assert_eq!(app.logs.len(), base + 2, "the write appends a third entry");
    assert!(plain_lines(&mut app, base + 1, 80).contains("src/gamma.rs"));

    feed_stream_event(
        &mut app,
        "tool_result",
        json!({"tool": "read_file", "tool_call_id": "call-1", "turn_id": "turn-1",
               "result": {"ok": false, "error": "file is too large to read"}}),
        105,
    );

    let read = plain_lines(&mut app, read_index, 80);
    assert!(read.contains("Read src/alpha.rs"), "{read}");
    assert!(read.contains("file is too large to read"), "{read}");
    assert!(plain_lines(&mut app, base, 80).contains("List src"));
    assert!(!plain_lines(&mut app, base, 80).contains("too large"));

    let frame = draw_rows(&mut app, 80, 40).join("\n");
    assert!(
        !frame.contains("Explored"),
        "no synthetic group header: {frame}"
    );
    assert!(frame.contains("• Read"), "{frame}");
}
#[tokio::test]
async fn the_warning_notice_and_its_panel_reach_the_frame() {
    let root = TempRoot::new("notices");
    let mut app = fixture_app(root.path()).await;

    let frame = draw_rows(&mut app, 80, 24).join("\n");
    assert!(!frame.contains('\u{26a0}'), "no signal, no bar: {frame}");

    app.note_session_warning("approval denied: write src/demo.rs");
    app.note_session_warning("approval denied: write src/demo.rs");
    let frame = draw_rows(&mut app, 80, 24).join("\n");
    assert!(
        frame.contains("\u{26a0} 2 warnings \u{b7} f2 to view"),
        "the notice states the count and the key: {frame}"
    );

    // Narrow frames keep the number and lose the sentence, in that order.
    let narrow = draw_rows(&mut app, 20, 24).join("\n");
    assert!(narrow.contains("\u{26a0}2"), "{narrow}");
    assert!(!narrow.contains("f2"), "{narrow}");

    // The real key path opens and closes the list, and the notice stays as the entry point.
    app.on_key(KeyEvent::new(KeyCode::F(2), KeyModifiers::NONE))
        .await
        .expect("f2 opens the panel");
    assert!(app.warning_panel_open());
    let panel = draw_rows(&mut app, 80, 24).join("\n");
    assert!(
        panel.contains("approval denied: write src/demo.rs \u{d7}2"),
        "{panel}"
    );
    assert!(panel.contains("f2 or esc to close"), "{panel}");

    app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
        .await
        .expect("esc closes the panel");
    assert!(!app.warning_panel_open());
    let closed = draw_rows(&mut app, 80, 24).join("\n");
    assert!(!closed.contains("\u{d7}2"), "{closed}");
    assert!(closed.contains("\u{26a0} 2 warnings"), "{closed}");

    // A notice costs a row inside the composer band; a short screen must still keep the
    // input and the footer beside it.
    let short = draw_rows(&mut app, 32, 12);
    assert_eq!(short.len(), 12);
    assert!(
        short.iter().any(|row| row.contains('\u{26a0}')),
        "{short:?}"
    );
    assert!(
        short.iter().any(|row| row.contains('\u{203a}')),
        "the composer prompt survives: {short:?}"
    );
}

#[tokio::test]
async fn the_footer_leaves_the_task_name_to_the_header() {
    let root = TempRoot::new("footer_title");
    let mut app = fixture_app(root.path()).await;

    let items = app.composer_footer_items();
    assert!(
        !items
            .iter()
            .any(|(_, label)| label.contains("summarise the flaky test")),
        "the footer no longer repeats the thread name: {items:?}"
    );

    // Even a wide footer keeps the left side down to where it runs plus the key,
    // so a redundant description never crowds out the shortcut.
    let wide = draw_rows(&mut app, 120, 24).join("\n");
    assert!(!wide.contains("summarise the flaky test"), "{wide}");
    assert!(wide.contains('←'), "the keys stay: {wide}");
}

/// The thread-center hint carries the action, not just the destination: the
/// arrow is the key itself, so the label has to say what pressing it does.
#[tokio::test]
async fn the_footer_says_what_the_left_arrow_opens() {
    let root = TempRoot::new("footer_thread_center_hint");
    let mut app = fixture_app(root.path()).await;

    let items = app.composer_footer_items();
    assert!(
        items
            .iter()
            .any(|(key, label)| key == "←" && label == "enter thread center"),
        "the hint reads as an instruction beside its key: {items:?}"
    );

    let rows = draw_rows(&mut app, 120, 24);
    let footer = rows.last().cloned().unwrap_or_default();
    assert!(footer.contains("← enter thread center"), "{footer:?}");
}

#[tokio::test]
async fn the_footer_shows_background_tasks_without_adding_a_row() {
    let root = TempRoot::new("footer_background_tasks");
    let mut app = fixture_app(root.path()).await;
    let before = draw_rows(&mut app, 120, 24);
    let session_id = app.session_id.clone();
    app.background_task_footer = BackgroundTaskFooter::new(&session_id);
    assert_eq!(
        app.background_task_footer
            .summary(&session_id, false, || (2, 0))
            .as_deref(),
        Some("2 background terminals running")
    );
    assert_eq!(
        app.background_task_summary().as_deref(),
        Some("2 background terminals running")
    );

    let rows = draw_rows(&mut app, 120, 24);
    let footer = rows.last().cloned().unwrap_or_default();
    assert!(
        footer.contains("2 background terminals running"),
        "{footer:?}"
    );
    assert_eq!(rows.len(), before.len());

    // Async subagents are background work too: a child run that outlives the
    // visible turn gets the same footer indicator as a background command.
    app.background_task_footer = BackgroundTaskFooter::new(&session_id);
    assert_eq!(
        app.background_task_footer
            .summary(&session_id, false, || (0, 1))
            .as_deref(),
        Some("1 subagent running")
    );
    assert_eq!(
        app.background_task_summary().as_deref(),
        Some("1 subagent running")
    );
    let rows = draw_rows(&mut app, 120, 24);
    let footer = rows.last().cloned().unwrap_or_default();
    assert!(footer.contains("1 subagent running"), "{footer:?}");
    assert_eq!(rows.len(), before.len());
}

/// The footer's right cluster qualifies the context figure with the model it
/// belongs to: model id first, then used over total.
#[tokio::test]
async fn the_footer_puts_the_model_beside_the_context_figure() {
    let root = TempRoot::new("footer_model");
    let mut app = fixture_app(root.path()).await;
    app.model_name = "demo-model".to_string();
    app.model_max_context = Some(1000);
    app.session_stats.context_used_tokens = 280;

    let rows = draw_rows(&mut app, 100, 24);
    let footer = rows.last().cloned().unwrap_or_default();
    assert!(
        footer.contains("demo-model \u{b7} 280/1k"),
        "model qualifies the context figure: {footer:?}"
    );

    // A model id wider than the terminal gives way to the figure itself.
    app.model_name = "an-extremely-long-model-identifier-2026".to_string();
    let rows = draw_rows(&mut app, 40, 24);
    let footer = rows.last().cloned().unwrap_or_default();
    assert!(footer.ends_with("280/1k"), "{footer:?}");
    assert!(!footer.contains("an-extremely"), "{footer:?}");
}

fn draw_buffer(app: &mut TuiApp, width: u16, height: u16) -> ratatui::buffer::Buffer {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
    terminal
        .draw(|frame| crate::tui::ui::draw(frame, app))
        .expect("draw");
    terminal.backend().buffer().clone()
}

/// `/context` opens as the 脑图: five coloured tiles laid out by share, then the
/// rows that make them up. The card has to stay readable when the terminal
/// cannot carry hue, and the part filter must leave one tile lit.
#[tokio::test]
async fn the_context_card_paints_a_treemap_and_keeps_the_rows() {
    use ratatui::style::Color;

    let root = TempRoot::new("context_treemap");
    let mut app = fixture_app(root.path()).await;
    app.context_panel = Some(crate::tui::app::context_panel::ContextPanelState {
        view: context_treemap_view(false),
        filter: 0,
        selected: 0,
        detail: None,
    });

    let (width, height) = (90u16, 26u16);
    let buffer = draw_buffer(&mut app, width, height);
    let frame = (0..height)
        .map(|row| {
            (0..width)
                .map(|column| buffer[(column, row)].symbol().to_string())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");

    assert!(frame.contains("Mind map · All"), "{frame}");
    assert!(frame.contains("System"), "{frame}");
    assert!(frame.contains("62%"), "{frame}");
    assert!(frame.contains("Measured"), "{frame}");
    assert!(frame.contains("Turn 1"), "{frame}");

    // The map is painted, not described: a field of cells carries a fill, and
    // the five parts are told apart by more than one tint.
    let mut tinted = 0;
    let mut tints = std::collections::HashSet::new();
    for row in 0..height {
        for column in 0..width {
            let background = buffer[(column, row)].bg;
            if background != Color::Reset {
                tinted += 1;
                tints.insert(format!("{background:?}"));
            }
        }
    }
    // `NO_COLOR` swaps the fill for a shaded texture on purpose; either way the
    // map has to carry the shape, so the assertion follows the same switch.
    if std::env::var_os("NO_COLOR").is_some() {
        assert!(
            frame.contains('▒'),
            "a colorless map keeps its texture: {frame}"
        );
    } else {
        assert!(
            tinted > 300,
            "expected a filled treemap, got {tinted}: {frame}"
        );
        assert!(tints.len() >= 3, "one tint per part: {tints:?}");
    }

    // Tab onto one part: the header follows, and the other tiles stay painted
    // so the map keeps its shape instead of collapsing to a single block.
    if let Some(panel) = app.context_panel.as_mut() {
        panel.filter = 2;
    }
    let buffer = draw_buffer(&mut app, width, height);
    let frame = (0..height)
        .map(|row| {
            (0..width)
                .map(|column| buffer[(column, row)].symbol().to_string())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(frame.contains("Mind map · Tools"), "{frame}");
    let dimmed = (0..height)
        .flat_map(|row| (0..width).map(move |column| (column, row)))
        .filter(|(column, row)| buffer[(*column, *row)].bg != Color::Reset)
        .count();
    if std::env::var_os("NO_COLOR").is_none() {
        assert!(dimmed > 300, "filtered map still paints: {dimmed}");
    }

    // A narrow terminal keeps the card legible: labels drop out of the slivers
    // rather than spilling over the tiles.
    if let Some(panel) = app.context_panel.as_mut() {
        panel.filter = 0;
    }
    let buffer = draw_buffer(&mut app, 48, 15);
    let frame = (0..15)
        .map(|row| {
            (0..48)
                .map(|column| buffer[(column, row)].symbol().to_string())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(frame.contains("Mind map · All"), "{frame}");
    assert!(frame.contains("System"), "{frame}");
}

#[tokio::test]
async fn context_card_call_rows_only_load_the_selected_arguments() {
    use wunder_server::context_window::{
        ContextCallEntry, ContextItem, ContextPart, ContextWindowSnapshot,
    };
    let root = TempRoot::new("context_call_rows");
    let mut app = fixture_app(root.path()).await;
    let snapshot = ContextWindowSnapshot {
        parts: vec![ContextPart {
            kind: "chat".into(),
            tokens: 20,
            items: vec![ContextItem {
                tag: "turn".into(),
                count: 1,
                tokens: 20,
                text: "sample conversation".into(),
                calls: (1..=2)
                    .map(|count| ContextCallEntry {
                        name: "sample".into(),
                        count,
                        key: format!("test-{count}"),
                        kind: Default::default(),
                        text_offset: 19,
                        matched: count == 1,
                    })
                    .collect(),
                call_args: vec!["argument-one".into(), "argument-two".into()],
                ..Default::default()
            }],
        }],
        ..Default::default()
    };
    app.runtime.state.workspace.remember_context_texts(
        &app.runtime.user_id,
        &app.session_id,
        &snapshot,
    );
    app.context_panel = Some(crate::tui::app::context_panel::ContextPanelState {
        view: context_treemap_view(false),
        filter: 5,
        selected: 0,
        detail: None,
    });
    app.handle_context_panel_key(key(KeyCode::Enter))
        .await
        .unwrap();
    let render = |app: &mut TuiApp| draw_rows(app, 90, 26).join("\n");
    let folded = render(&mut app);
    assert!(
        folded.contains("sample #1")
            && folded.contains("sample #2")
            && folded.contains("sample conversation")
    );
    assert!(!folded.contains("argument-"));
    app.handle_context_panel_key(key(KeyCode::Tab))
        .await
        .unwrap();
    app.handle_context_panel_key(key(KeyCode::Enter))
        .await
        .unwrap();
    assert!(render(&mut app).contains("argument-two"));
    app.handle_context_panel_key(key(KeyCode::Enter))
        .await
        .unwrap();
    assert!(!render(&mut app).contains("argument-"));
}

fn context_treemap_view(is_zh: bool) -> crate::tui::context_window::ContextWindowView {
    use crate::tui::context_window::{ContextState, ContextWindowView, ItemRow, PartRow};

    let name = |en: &str, zh: &str| {
        if is_zh {
            zh.to_string()
        } else {
            en.to_string()
        }
    };
    let part =
        |slot: i32, kind: &str, label: &str, tokens: i64, tokens_text: &str, pct: &str| PartRow {
            slot,
            kind: kind.to_string(),
            label: label.to_string(),
            tokens_text: tokens_text.to_string(),
            pct_text: pct.to_string(),
            tokens,
        };
    ContextWindowView {
        state: ContextState::Observed,
        model: "gpt-test".to_string(),
        provider: "vendor".to_string(),
        window: 128_000,
        used: 8_300,
        measured: true,
        turns: 2,
        parts: vec![
            part(1, "system", &name("System", "系统"), 5_146, "5.1K", "62%"),
            part(2, "tools", &name("Tools", "工具"), 2_490, "2.5K", "30%"),
            part(3, "files", &name("Images", "图片"), 120, "120", "1%"),
            part(4, "results", &name("Results", "结果"), 300, "300", "4%"),
            part(5, "chat", &name("Chat", "会话"), 244, "244", "3%"),
        ],
        items: vec![
            ItemRow {
                slot: 1,
                tag: "prompt".to_string(),
                name: String::new(),
                count: 0,
                order: 0,
                label: name("Prompt", "提示词"),
                tokens_text: "5.1K".to_string(),
                tokens: 5146,
            },
            ItemRow {
                slot: 5,
                tag: "turn".to_string(),
                name: String::new(),
                count: 1,
                order: 1,
                label: name("Turn 1", "第 1 轮"),
                tokens_text: "244".to_string(),
                tokens: 244,
            },
            ItemRow {
                slot: 2,
                tag: "tool".to_string(),
                name: "read_file".to_string(),
                count: 1,
                order: 2,
                label: name("read_file · Tool definition", "read_file · 工具定义"),
                tokens_text: "1.2K".to_string(),
                tokens: 1200,
            },
            ItemRow {
                slot: 4,
                tag: "result".to_string(),
                name: "read_file".to_string(),
                count: 1,
                order: 3,
                label: name("read_file · Result #1", "read_file · 结果 #1"),
                tokens_text: "860".to_string(),
                tokens: 860,
            },
            ItemRow {
                slot: 5,
                tag: "turn".to_string(),
                name: String::new(),
                count: 2,
                order: 4,
                label: name("Turn 2", "第 2 轮"),
                tokens_text: "320".to_string(),
                tokens: 320,
            },
            ItemRow {
                slot: 2,
                tag: "tool".to_string(),
                name: "bash".to_string(),
                count: 1,
                order: 5,
                label: name("bash · Tool definition", "bash · 工具定义"),
                tokens_text: "540".to_string(),
                tokens: 540,
            },
        ],
        has_compaction: false,
        has_compaction_summary: false,
        thread_compacted: false,
        display: None,
    }
}

/// The composer is the one editable region: codex paints its band and keeps the
/// prompt glyph bold in both focus states, so the eye lands there without reading.
#[tokio::test]
async fn the_composer_band_is_filled_and_the_prompt_keeps_its_weight() {
    use ratatui::style::Modifier;

    let root = TempRoot::new("composer_fill");
    let mut app = fixture_app(root.path()).await;
    let width_for_fill = 90u16;
    let buffer = draw_buffer(&mut app, width_for_fill, 24);

    let mut prompt_cell = None;
    for (index, cell) in buffer.content().iter().enumerate() {
        if cell.symbol() == "›" {
            prompt_cell = Some(index);
            assert!(
                cell.style().add_modifier.contains(Modifier::BOLD),
                "the prompt glyph keeps its weight"
            );
        }
    }
    let prompt_index = prompt_cell.expect("one prompt glyph on screen");
    // The band, not just the glyph: the whole composer row shares the surface tone.
    // Compared as one value so the assertion also holds on a NO_COLOR terminal, where
    // the theme degrades every hue to Reset.
    let prompt_row = prompt_index / usize::from(width_for_fill);
    let row_start = prompt_row * usize::from(width_for_fill);
    let band = buffer.content()[row_start..row_start + usize::from(width_for_fill)]
        .iter()
        .map(|cell| cell.style().bg)
        .collect::<Vec<_>>();
    assert_eq!(
        band[prompt_index - row_start],
        buffer.content()[prompt_index].style().bg,
        "the prompt sits on the same surface as the row"
    );
    assert!(
        band.windows(2).all(|pair| pair[0] == pair[1]),
        "the composer row is one filled band: {:?}",
        band.iter().flatten().next()
    );
    assert!(
        band[0].is_some(),
        "and the band is a surface, not an unpainted row of defaults"
    );
}

/// codex 用 Esc 中断当前轮次。命令行照做，但将「退出」仍只留给 Ctrl+C：按 Esc 永远不会
/// 关掉会话，也不会武装退出窗口。
#[tokio::test]
async fn esc_interrupts_the_running_round_and_never_closes_the_session() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    let root = TempRoot::new("esc_interrupt");
    let mut app = fixture_app(root.path()).await;
    let session = app.session_id.clone();
    // The visible thread is mid-round, but no cancellable round exists in the monitor,
    // which is the honest local case: the notice must say so instead of going silent.
    app.busy = true;
    app.active_stream_sessions.insert(session.clone());

    let logs_before = app.logs.len();
    app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
        .await
        .expect("esc is handled");
    assert_eq!(app.logs.len(), logs_before + 1, "the key answers back");
    assert!(
        app.logs[logs_before]
            .text
            .contains("no cancellable round found; the thread is finishing on its own"),
        "{}",
        app.logs[logs_before].text
    );
    assert!(!app.should_quit(), "esc never closes the session");
    assert!(
        app.ctrl_c_hint_deadline.is_none(),
        "esc never arms the exit window"
    );
    assert!(
        app.busy,
        "and the round keeps running until the engine stops it"
    );

    // The working line states the key it actually listens to, on screen.
    let frame = draw_rows(&mut app, 80, 24).join("\n");
    assert!(frame.contains("esc to interrupt"), "{frame}");
    assert!(!frame.contains("ctrl+c to interrupt"), "{frame}");

    // With nothing running, Esc goes back to clearing the draft.
    app.active_stream_sessions.remove(&session);
    app.busy = false;
    app.input = "half a thought".to_string();
    app.input_cursor = app.input.len();
    app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
        .await
        .expect("esc clears the draft");
    assert!(app.input.is_empty(), "esc yields the draft back when idle");

    // And the shortcuts panel names both keys honestly.
    let lines = app.shortcuts_lines().join("\n");
    assert!(lines.contains("esc to interrupt"), "{lines}");
    assert!(lines.contains("ctrl + c to exit"), "{lines}");
}

/// §11.2 呈现模板基线：一次帧里同时出现成功命令卡（头部 + `└` 尾行 + `…` 折叠 + 披露）、
/// 失败命令卡（`Failed (exit N)` 内联）、编辑卡（`(+n -m)` + 行号槽 + hunk 分隔）、运行行、
/// composer 与 footer。样张里的每一行都必须能在真实帧里找到，否则 §11 只是逐条自说自话。
#[tokio::test]
async fn the_acceptance_sample_composes_the_documented_template() {
    let root = TempRoot::new("template");
    let mut app = fixture_app(root.path()).await;
    app.logs.clear();
    app.invalidate_transcript_metrics();

    let long_stdout = (1..=200)
        .map(|index| format!("line {index}"))
        .collect::<Vec<_>>()
        .join("\n");
    let ran = build_completed_command_log(
        &json!({"result": {
            "ok": true,
            "data": {"results": [{
                "command": "cargo test --workspace",
                "returncode": 0,
                "stdout": format!("{long_stdout}\ntest result: ok. 176 passed")
            }]},
            "meta": {"duration_ms": 1_200}
        }}),
        false,
    )
    .expect("success command card");
    app.push_special_log(LogKind::Tool, ran.summary_text(), ran);

    let failed = build_completed_command_log(
        &json!({"result": {
            "ok": false,
            "data": {"results": [{
                "command": "npx playwright test --grep flaky",
                "returncode": 1,
                "stdout": "1 failed\nexpected true to be false"
            }]},
            "meta": {"duration_ms": 640}
        }}),
        false,
    )
    .expect("failed command card");
    app.push_special_log(LogKind::Tool, failed.summary_text(), failed);

    let hunks = (1..=12)
        .map(|index| format!("+  let added_{index} = true;"))
        .collect::<Vec<_>>()
        .join("\n");
    let removed = (1..=3)
        .map(|index| format!("-  let removed_{index} = false;"))
        .collect::<Vec<_>>()
        .join("\n");
    let patch = build_pending_patch_log(
        &json!({"input": format!(
            "*** Begin Patch\n*** Update File: src/main.rs\n@@ -10,6 +10,15 @@\n keep\n{removed}\n{hunks}\n@@ -40,2 +49,2 @@\n keep tail\n*** End Patch"
        )}),
        false,
    )
    .expect("pending patch card");
    // The applied line counts come from the tool result, and the completed card keeps
    // the diff the pending card already showed.
    let mut edited = build_completed_patch_log(
        &json!({"result": {"ok": true, "data": {
            "added_lines": 12,
            "deleted_lines": 3,
            "changed_files": 1,
            "hunks_applied": 2,
            "files": [{"action": "update", "path": "src/main.rs", "hunks": 2,
                       "added_lines": 12, "deleted_lines": 3}]
        }}}),
        false,
    );
    edited.inherit_pending_context_from(&patch);
    app.push_special_log(LogKind::Tool, edited.summary_text(), edited);

    app.push_log(
        LogKind::Assistant,
        "The flaky gate is now disabled.".to_string(),
    );
    app.busy = true;
    app.active_stream_sessions.insert(app.session_id.clone());

    let rows = draw_rows(&mut app, 80, 60);
    let frame = rows.join("\n");
    for expected in [
        "cargo test --workspace",
        "(exit 1)",
        "└ ",
        "lines",
        "lines (enter to expand)",
        "(exit 1)",
        "Edited src/main.rs (+12 -3 2 hunks)",
        "esc to interrupt",
        "›",
    ] {
        assert!(frame.contains(expected), "missing {expected:?}:\n{frame}");
    }

    // The hunk gutter is what makes a diff readable without color: the row number sits
    // in the gutter and the sign follows it, so both columns stay aligned per row. A folded
    // card previews three rows of its file, so the sample reads the removed row and the
    // context row where they sit.
    assert!(
        frame.contains("11 - "),
        "a removed row is numbered from the old file, before its sign: {frame}"
    );
    assert!(
        frame.contains("10   keep"),
        "a context row keeps the sign column empty instead of collapsing it: {frame}"
    );
    assert!(
        frame.contains('+') && frame.contains('-'),
        "diff markers survive: {frame}"
    );
    // The two fold marks stay distinct: `…` is output the stored window lost, the counted
    // disclosure row is what Enter brings back.
    assert!(
        frame.contains('\u{2026}'),
        "hidden output uses the sample's ellipsis: {frame}"
    );
    assert!(
        frame.contains("lines (enter to expand)"),
        "the diff's fold is counted on the row that opens it: {frame}"
    );

    // Same sample at a narrow frame: nothing may exceed the columns it was given, and the
    // fold disclosure stays reachable.
    let narrow_width = 40u16;
    let narrow = draw_rows(&mut app, narrow_width, 60);
    assert!(
        narrow
            .iter()
            .all(|row| row.chars().count() <= usize::from(narrow_width)),
        "narrow frame overflow: {narrow:?}"
    );
    let narrow_text = narrow.join("\n");
    assert!(narrow_text.contains("(exit 1)"), "{narrow_text}");
    assert!(
        narrow_text.contains("Edited src/main.rs"),
        "the edited file keeps its name when the summary is dropped: {narrow_text}"
    );
    assert!(narrow_text.contains("esc to interrupt"), "{narrow_text}");
}

/// The number column belongs to the tinted row: codex paints the whole diff line, so a
/// dim-only gutter would read as a stripe-shaped hole in the middle of the tint. The
/// assertion compares styles to each other instead of to a hue, so it also holds on a
/// NO_COLOR terminal where every hue degrades to Reset.
#[tokio::test]
async fn a_diff_row_keeps_its_tint_across_the_number_column() {
    let root = TempRoot::new("diff_tint");
    let mut app = fixture_app(root.path()).await;
    app.logs.clear();
    app.invalidate_transcript_metrics();

    let pending = build_pending_patch_log(
        &json!({"input": "*** Begin Patch\n*** Update File: src/main.rs\n@@ -10,6 +10,9 @@\n keep\n-gone\n-also\n-third\n+here\n+two\n+three\n*** End Patch"}),
        false,
    )
    .expect("pending patch card");
    let mut completed = build_completed_patch_log(
        &json!({"result": {"ok": true, "data": {
            "added_lines": 3, "deleted_lines": 3, "changed_files": 1, "hunks_applied": 1,
            "files": [{"action": "update", "path": "src/main.rs", "hunks": 1,
                       "added_lines": 3, "deleted_lines": 3}]
        }}}),
        false,
    );
    completed.inherit_pending_context_from(&pending);
    app.push_special_log(LogKind::Tool, completed.summary_text(), completed);

    // A folded card previews three rows of the file, which is not enough to hold both signs;
    // the tint is what an open card is for.
    let cell_id = app.logs[app.logs.len() - 1].cell_id;
    app.expanded_cards.insert(cell_id);

    let width = usize::from(80u16);
    let buffer = draw_buffer(&mut app, 80, 30);
    let colored = crate::tui::theme::color_permitted();
    let mut tinted_rows = 0usize;
    for y in 0..buffer.area.height as usize {
        let row = &buffer.content()[y * width..(y + 1) * width];
        let Some(sign) = row
            .iter()
            .position(|cell| matches!(cell.symbol(), "+" | "-") && (!colored || painted(cell)))
        else {
            continue;
        };
        // The margin the layout keeps on both sides is not part of the row: the tint has to
        // run from the first column of the card, not from the terminal edge.
        let start = usize::from(CONTENT_GUTTER_COLS);
        if colored && !painted(&row[start]) {
            continue;
        }
        tinted_rows += 1;
        let sign_bg = row[sign].style().bg;
        assert!(
            row[start..=sign]
                .iter()
                .all(|cell| cell.style().bg == sign_bg),
            "row {y} loses the tint between the prefix and the sign: {:?}",
            row[..=sign]
                .iter()
                .map(|cell| (cell.symbol(), cell.style().bg))
                .collect::<Vec<_>>()
        );
    }
    assert!(
        tinted_rows >= 2,
        "both an added and a deleted row should carry the tint, found {tinted_rows}"
    );
}

/// 任务中心宽屏停靠在左侧并保留右侧会话；窄屏聚焦时占用单栏，过窄时明确拒绝。
#[tokio::test]
async fn the_command_center_lays_out_for_every_sampled_terminal_width() {
    let root = TempRoot::new("command_center");
    let mut app = fixture_app(root.path()).await;
    let first = app.session_id.clone();
    crate::ensure_cli_session_record(&app.runtime, first.as_str(), Some("first observation"))
        .await
        .expect("seed first thread");
    let second = format!("{first}b");
    crate::ensure_cli_session_record(&app.runtime, second.as_str(), Some("second observation"))
        .await
        .expect("seed second thread");

    app.open_command_center()
        .await
        .expect("open command center");
    assert!(app.command_center_open());

    let wide = draw_rows(&mut app, 120, 30);
    assert!(
        wide.iter().all(|row| row.chars().count() <= 120),
        "wide overflow: {wide:?}"
    );
    let wide_text = wide.join("\n");
    assert!(
        wide_text.contains("Threads") || wide_text.contains("任务中心"),
        "{wide_text}"
    );
    assert!(
        wide_text.contains('│'),
        "the wide frame keeps its two-column divider: {wide_text}"
    );
    assert!(
        wide_text.contains("Three tests pass; the flaky gate is now disabled."),
        "the wide frame keeps the live chat beside the tasks: {wide_text}"
    );
    assert!(
        !wide_text.contains("Task details") && !wide_text.contains("线程详情"),
        "the dock spends its width on tasks rather than a separate detail pane: {wide_text}"
    );
    assert!(wide_text.contains('›'), "one row is selected: {wide_text}");
    assert!(
        wide_text.contains("Ready 2") && wide_text.contains("Inactive 0"),
        "all filters remain visible in the dock: {wide_text}"
    );

    let medium = draw_rows(&mut app, 60, 30);
    assert!(
        medium.iter().all(|row| row.chars().count() <= 60),
        "medium overflow: {medium:?}"
    );
    let medium_text = medium.join("\n");
    assert!(
        medium_text.contains("Threads") || medium_text.contains("任务中心"),
        "{medium_text}"
    );
    assert!(
        !medium_text.contains("Task details") && !medium_text.contains("线程详情"),
        "a 60-column frame drops the detail column instead of truncating both: {medium_text}"
    );

    let narrow = draw_rows(&mut app, 24, 30);
    assert!(
        narrow
            .iter()
            .all(|row| row.chars().count() <= usize::from(24u16)),
        "narrow overflow: {narrow:?}"
    );
    let narrow_text = narrow.join("\n");
    assert!(
        narrow_text.contains("Terminal too small") || narrow_text.contains("终端过窄"),
        "below the usable width it says so plainly: {narrow_text}"
    );
    assert!(
        !narrow_text.contains("Filter") && !narrow_text.contains("筛选"),
        "and does not draw the list anyway: {narrow_text}"
    );
}

#[tokio::test]
async fn selected_task_uses_codex_selection_fill_across_the_row() {
    let root = TempRoot::new("command_center_selection_fill");
    let mut app = fixture_app(root.path()).await;
    crate::ensure_cli_session_record(&app.runtime, app.session_id.as_str(), Some("selected task"))
        .await
        .expect("seed selected thread");
    app.open_command_center()
        .await
        .expect("open command center");
    let mut terminal = Terminal::new(TestBackend::new(120, 30)).expect("terminal");
    terminal
        .draw(|frame| crate::tui::ui::draw(frame, &mut app))
        .expect("draw selected task");
    let selected = app.command_center_view().unwrap().selected_session_id;
    let area = app
        .command_center_mouse_rows
        .iter()
        .find(|(id, _)| Some(id.as_str()) == selected.as_deref())
        .map(|(_, area)| *area)
        .expect("selected row area");
    let expected = crate::tui::theme::task_selection(true).bg;
    let buffer = terminal.backend().buffer();
    for y in area.y..area.bottom() {
        for x in area.x..area.right() {
            assert_eq!(
                buffer[(x, y)]
                    .style()
                    .bg
                    .unwrap_or(ratatui::style::Color::Reset),
                expected.unwrap_or(ratatui::style::Color::Reset),
                "cell {x},{y}"
            );
        }
    }
}

#[tokio::test]
async fn command_center_keeps_the_dock_open_after_switching_to_a_task() {
    let root = TempRoot::new("command_center_docked_switch");
    let mut app = fixture_app(root.path()).await;
    let target = format!("{}-next", app.session_id);
    crate::ensure_cli_session_record(&app.runtime, target.as_str(), Some("next task"))
        .await
        .expect("seed target thread");
    app.open_command_center()
        .await
        .expect("open command center");
    app.command_center.as_mut().unwrap().selected = app
        .command_center
        .as_ref()
        .unwrap()
        .sessions
        .iter()
        .position(|item| item.session_id == target)
        .expect("target row");

    app.handle_command_center_key(key(KeyCode::Enter))
        .await
        .expect("open selected task");

    assert_eq!(app.session_id, target);
    assert!(app.command_center_open());
    assert!(!app.command_center_focused());
    app.on_key(key(KeyCode::Char('x')))
        .await
        .expect("the chat owns typing after a switch");
    assert_eq!(app.input, "x");
    let frame = draw_rows(&mut app, 120, 30).join("\n");
    assert!(frame.contains("next task"), "{frame}");
    assert!(frame.contains('│'), "{frame}");

    app.close_command_center();
    assert!(!app.command_center_open());
}

#[tokio::test]
async fn narrow_command_center_switches_between_tasks_and_chat_by_focus() {
    let root = TempRoot::new("command_center_narrow_focus");
    let mut app = fixture_app(root.path()).await;
    crate::ensure_cli_session_record(&app.runtime, app.session_id.as_str(), Some("current task"))
        .await
        .expect("seed current thread");
    app.open_command_center()
        .await
        .expect("open command center");

    let tasks = draw_rows(&mut app, 60, 24).join("\n");
    assert!(tasks.contains("Group: Directory"), "{tasks}");
    assert!(!tasks.contains("Three tests pass"), "{tasks}");

    app.handle_command_center_key(key(KeyCode::Right))
        .await
        .expect("focus chat");
    assert!(app.command_center_open());
    assert!(!app.command_center_focused());
    let chat = draw_rows(&mut app, 60, 24).join("\n");
    assert!(chat.contains("Three tests pass"), "{chat}");
    assert!(!chat.contains("Group: Directory"), "{chat}");

    app.on_key(key(KeyCode::Left))
        .await
        .expect("focus tasks from the empty composer");
    assert!(app.command_center_focused());
    app.handle_command_center_key(key(KeyCode::Esc))
        .await
        .expect("Esc restores the full chat");
    assert!(!app.command_center_open());
    assert!(!app.command_center_focused());
    let restored = draw_rows(&mut app, 60, 24).join("\n");
    assert!(restored.contains("Three tests pass"), "{restored}");
    assert!(!restored.contains("Group: Directory"), "{restored}");
}

#[tokio::test]
async fn command_center_groups_tasks_by_workspace_directory() {
    let root = TempRoot::new("command_center_directories");
    let mut app = fixture_app(root.path()).await;
    app.runtime
        .state
        .storage
        .upsert_workspace(&wunder_server::storage::WorkspaceRecord {
            workspace_id: app.runtime.workspace.workspace_id.clone(),
            user_id: app.runtime.user_id.clone(),
            name: app.runtime.workspace.name.clone(),
            root_path: app
                .runtime
                .workspace
                .root_path
                .to_string_lossy()
                .to_string(),
            icon: "folder".to_string(),
            color: "blue".to_string(),
            sort_index: 0,
            created_at: 0.0,
            updated_at: 0.0,
        })
        .expect("persist current workspace");
    crate::ensure_cli_session_record(&app.runtime, app.session_id.as_str(), Some("current task"))
        .await
        .expect("seed current workspace");
    let other_root = root.path().join("other-workspace");
    fs::create_dir_all(&other_root).expect("create other workspace");
    fs::write(other_root.join("directory-marker.txt"), "fixture").expect("seed file index");
    app.runtime
        .state
        .workspace
        .register_workspace_root("ws_other", other_root.to_string_lossy().as_ref());
    let mut other_runtime = app.runtime.clone();
    other_runtime.workspace = CliWorkspace {
        workspace_id: "ws_other".to_string(),
        root_path: other_root.clone(),
        name: "other".to_string(),
    };
    other_runtime
        .state
        .storage
        .upsert_workspace(&wunder_server::storage::WorkspaceRecord {
            workspace_id: other_runtime.workspace.workspace_id.clone(),
            user_id: other_runtime.user_id.clone(),
            name: other_runtime.workspace.name.clone(),
            root_path: other_runtime
                .workspace
                .root_path
                .to_string_lossy()
                .to_string(),
            icon: "folder".to_string(),
            color: "green".to_string(),
            sort_index: 1,
            created_at: 0.0,
            updated_at: 0.0,
        })
        .expect("persist other workspace");
    crate::ensure_cli_session_record(&other_runtime, "other-thread", Some("other task"))
        .await
        .expect("seed other workspace");

    app.open_command_center()
        .await
        .expect("open command center");
    let grouped = draw_rows(&mut app, 120, 30);
    let frame = grouped.join("\n");
    assert!(frame.contains("Group: Directory"), "{frame}");
    assert!(frame.contains("other-workspace  1"), "{frame}");
    assert!(frame.contains("workspace  1"), "{frame}");
    let mut headings = ["other-workspace  1", "/workspace  1"]
        .iter()
        .map(|heading| {
            grouped
                .iter()
                .position(|row| row.contains(heading))
                .expect("directory heading")
        })
        .collect::<Vec<_>>();
    headings.sort_unstable();
    for index in headings.into_iter().skip(1) {
        let left = grouped[index - 1]
            .split('│')
            .next()
            .unwrap_or_default()
            .trim();
        assert!(index > 0 && left.is_empty(), "{grouped:?}");
    }

    let previous_root = app.runtime.launch_dir.clone();
    app.command_center.as_mut().unwrap().selected = app
        .command_center
        .as_ref()
        .unwrap()
        .sessions
        .iter()
        .position(|item| item.session_id == "other-thread")
        .expect("other task row");
    app.handle_command_center_key(key(KeyCode::Enter))
        .await
        .expect("switch workspace with the thread");

    assert_eq!(app.session_id, "other-thread");
    assert_eq!(app.runtime.workspace_id(), "ws_other");
    assert_eq!(app.runtime.launch_dir, other_root);
    assert_eq!(app.runtime.repo_root, other_root);
    assert_eq!(app.runtime.workspace_root(), other_root);
    let scoped = app
        .runtime
        .state
        .workspace
        .scoped_user_id_for_workspace(&app.runtime.user_id, "ws_other");
    assert_eq!(
        app.runtime.state.workspace.workspace_root(&scoped),
        other_root
    );
    assert!(app
        .workspace_files
        .iter()
        .any(|file| { file.path.ends_with("directory-marker.txt") }));
    let request = crate::build_wunder_request(
        &app.runtime,
        &app.global,
        "follow the selected directory",
        "other-thread",
        None,
    )
    .await
    .expect("build request in the selected workspace");
    assert_eq!(request.workspace_id.as_deref(), Some("ws_other"));
    #[cfg(unix)]
    {
        app.runtime
            .state
            .config_store
            .update(|config| {
                config.security.approval_mode = Some("full_auto".to_string());
                config.security.allow_commands = vec!["*".to_string()];
            })
            .await
            .expect("allow the directory probe");
        let result = crate::run_tool_outside_turn(
            &app.runtime,
            "other-thread",
            "execute_command",
            json!({"content": "pwd"}),
        )
        .await
        .expect("execute pwd in the selected workspace");
        let stdout = result
            .pointer("/data/results/0/stdout")
            .and_then(Value::as_str)
            .unwrap_or_default();
        assert!(
            stdout.contains(other_root.to_string_lossy().as_ref()),
            "{result}"
        );
    }
    assert!(app.logs.iter().any(|entry| {
        entry.kind == LogKind::Info
            && entry.text.contains("working directory changed")
            && entry
                .text
                .contains(previous_root.to_string_lossy().as_ref())
            && entry.text.contains(other_root.to_string_lossy().as_ref())
    }));
}

#[tokio::test]
async fn command_center_show_more_loads_the_next_catalog_page() {
    let root = TempRoot::new("command_center_show_more");
    let mut app = fixture_app(root.path()).await;
    for index in 0..25 {
        let id = format!("{}-page-{index:02}", app.session_id);
        let title = format!("page task {index:02}");
        crate::ensure_cli_session_record(&app.runtime, id.as_str(), Some(title.as_str()))
            .await
            .expect("seed paged thread");
    }

    app.open_command_center()
        .await
        .expect("open command center");
    let center = app.command_center.as_ref().expect("command center");
    assert_eq!(center.sessions.len(), 20);
    assert_eq!(center.total, 25);
    assert!(center.has_more());
    app.command_center.as_mut().unwrap().show_more_selected = true;
    let before = draw_rows(&mut app, 120, 30).join("\n");
    assert!(before.contains("›   Show more"), "{before}");

    app.handle_command_center_key(key(KeyCode::Enter))
        .await
        .expect("load the next page");

    let center = app.command_center.as_ref().expect("command center");
    assert_eq!(center.sessions.len(), 25);
    assert!(!center.has_more());
    assert!(!center.show_more_selected);
    let after = draw_rows(&mut app, 120, 30).join("\n");
    assert!(!after.contains("Show more"), "{after}");
}

#[tokio::test]
async fn command_center_mouse_selects_tasks_and_returns_to_chat() {
    let root = TempRoot::new("command_center_mouse");
    let mut app = fixture_app(root.path()).await;
    crate::ensure_cli_session_record(&app.runtime, app.session_id.as_str(), Some("current task"))
        .await
        .expect("seed current thread");
    let other = format!("{}-other", app.session_id);
    crate::ensure_cli_session_record(&app.runtime, other.as_str(), Some("other task"))
        .await
        .expect("seed other thread");
    app.open_command_center()
        .await
        .expect("open command center");
    let _ = draw_rows(&mut app, 120, 30);
    let (target, area) = app
        .command_center_mouse_rows
        .iter()
        .find(|(id, _)| id == &other)
        .cloned()
        .expect("painted target row");

    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: area.x + 1,
        row: area.y,
        modifiers: KeyModifiers::NONE,
    });
    assert_eq!(
        app.command_center
            .as_ref()
            .and_then(CommandCenterState::selected_session_id)
            .as_deref(),
        Some(target.as_str())
    );
    assert!(app.command_center_focused());

    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: app.transcript_mouse_region.x + 2,
        row: app.transcript_mouse_region.y + 1,
        modifiers: KeyModifiers::NONE,
    });
    assert!(!app.command_center_focused());
    assert!(app.command_center_open());
}

#[tokio::test]
async fn startup_resume_takes_over_the_original_busy_thread() {
    let root = TempRoot::new("startup_attach");
    let app = fixture_app(root.path()).await;
    let target = format!("{}-busy", app.session_id);
    crate::ensure_cli_session_record(&app.runtime, target.as_str(), Some("busy thread"))
        .await
        .expect("seed busy thread");
    let token = match app
        .runtime
        .state
        .storage
        .try_acquire_thread_open_lease(&target, &app.runtime.user_id, "foreign-cli", "cli", 300.0)
        .expect("foreign lease")
    {
        ThreadOpenLeaseStatus::Acquired { fencing_token } => fencing_token,
        ThreadOpenLeaseStatus::Busy => panic!("fixture lease should be acquired"),
    };
    app.runtime
        .state
        .storage
        .try_acquire_session_lock(&target, &app.runtime.user_id, "agent", 300.0, 8)
        .expect("foreign execution lock");

    let taken_over = TuiApp::new(
        app.runtime.clone(),
        app.global.clone(),
        Some(target.clone()),
        app.frame_requester.clone(),
    )
    .await
    .expect("take over on startup");

    assert_eq!(taken_over.session_id, target);
    assert!(taken_over.following_external_execution);
    assert!(taken_over.open_lease_token > token);
    assert!(taken_over.read_only_notice().is_none());
    assert!(!app
        .runtime
        .state
        .storage
        .touch_thread_open_lease(&target, "foreign-cli", token, 300.0)
        .unwrap());
    drop(taken_over);
    assert!(app
        .runtime
        .state
        .storage
        .get_thread_open_lease(&target, &app.runtime.user_id)
        .unwrap()
        .is_none());
    assert!(app
        .runtime
        .state
        .storage
        .list_session_locks_by_user(&app.runtime.user_id)
        .unwrap()
        .iter()
        .any(|lock| lock.session_id == target));
}

#[tokio::test]
async fn taken_over_thread_replays_progress_and_keeps_execution_alive() {
    let root = TempRoot::new("attach_takeover");
    let mut app = fixture_app(root.path()).await;
    let target = format!("{}-live", app.session_id);
    crate::ensure_cli_session_record(&app.runtime, target.as_str(), Some("live thread"))
        .await
        .expect("seed live thread");
    let foreign_token = match app
        .runtime
        .state
        .storage
        .try_acquire_thread_open_lease(&target, &app.runtime.user_id, "foreign-cli", "cli", 300.0)
        .expect("foreign lease")
    {
        ThreadOpenLeaseStatus::Acquired { fencing_token } => fencing_token,
        ThreadOpenLeaseStatus::Busy => panic!("fixture lease should be acquired"),
    };
    app.runtime
        .state
        .storage
        .try_acquire_session_lock(&target, &app.runtime.user_id, "agent", 300.0, 8)
        .expect("foreign execution lock");

    app.switch_to_existing_session(&target)
        .await
        .expect("take over live thread");
    assert!(app.following_external_execution);
    assert_eq!(app.session_id, target);
    assert!(app.busy);
    assert!(app.open_lease_token > foreign_token);
    assert!(app.read_only_notice().is_none());
    assert!(!app
        .runtime
        .state
        .storage
        .touch_thread_open_lease(&target, "foreign-cli", foreign_token, 300.0)
        .unwrap());
    assert!(app.hold_thread_lease_for_send().await.unwrap());
    let running_turn = app
        .runtime
        .state
        .storage
        .accept_thread_turn(
            &app.runtime.user_id,
            &target,
            &json!({"content":"progress from the previous process"}),
        )
        .expect("accept cross-process progress");
    freeze_fixture_instructions(&app).await;
    app.runtime
        .state
        .storage
        .append_thread_item(
            &app.runtime.user_id,
            &json!({"session_id": &target, "turn_id": running_turn["turn_id"].as_str().unwrap(),
                "item_id": "external-progress", "kind": "user_message", "role": "user",
                "visibility": "user", "status": "completed",
                "content": "progress from the previous process"}),
        )
        .expect("publish cross-process progress");
    app.handover_next_poll = Instant::now() - Duration::from_secs(1);
    app.poll_execution_handover().await;
    assert!(app
        .logs
        .iter()
        .any(|entry| entry.text.contains("progress from the previous process")));
    assert!(app
        .runtime
        .state
        .storage
        .list_session_locks_by_user(&app.runtime.user_id)
        .unwrap()
        .iter()
        .any(|lock| lock.session_id == target));

    app.runtime
        .state
        .storage
        .force_release_session_lock(&target)
        .expect("settle old execution lock");
    app.handover_next_poll = Instant::now() - Duration::from_secs(1);
    app.poll_execution_handover().await;

    assert!(!app.following_external_execution);
    assert!(app.read_only_notice().is_none());
    assert!(app.open_lease_token > 0);
    assert!(app
        .runtime
        .state
        .storage
        .get_thread_open_lease(&target, &app.runtime.user_id)
        .unwrap()
        .is_some_and(|lease| lease.owner_instance_id != "foreign-cli"));
    assert!(app.hold_thread_lease_for_send().await.unwrap());
}

#[tokio::test]
async fn previous_terminal_finishes_started_work_without_accepting_new_input() {
    let root = TempRoot::new("handover_previous_owner");
    let mut app = fixture_app(root.path()).await;
    let target = format!("{}-previous", app.session_id);
    crate::ensure_cli_session_record(&app.runtime, target.as_str(), Some("previous owner"))
        .await
        .expect("seed previous owner");
    let foreign_token = match app
        .runtime
        .state
        .storage
        .try_acquire_thread_open_lease(&target, &app.runtime.user_id, "foreign-cli", "cli", 300.0)
        .expect("foreign lease")
    {
        ThreadOpenLeaseStatus::Acquired { fencing_token } => fencing_token,
        ThreadOpenLeaseStatus::Busy => panic!("fixture lease should be acquired"),
    };
    app.session_id = target.clone();
    app.open_lease_token = foreign_token;
    app.busy = true;
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.lease_validation_rx = Some(rx);
    tx.send((target.clone(), foreign_token, Ok(false))).unwrap();

    app.poll_lease_validation();

    assert!(app.detached_after_handover);
    assert!(!app.should_quit());
    assert!(app.read_only_notice().is_some());
    assert!(!app.hold_thread_lease_for_send().await.unwrap());
    app.busy = false;
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.lease_validation_rx = Some(rx);
    tx.send((target, foreign_token, Ok(false))).unwrap();
    app.poll_lease_validation();
    assert!(app.should_quit());
}

#[tokio::test]
async fn command_center_force_stop_releases_the_thread_for_immediate_resume() {
    let root = TempRoot::new("command_center_force_stop");
    let mut app = fixture_app(root.path()).await;
    let target = format!("{}-occupied", app.session_id);
    crate::ensure_cli_session_record(&app.runtime, target.as_str(), Some("occupied thread"))
        .await
        .expect("seed occupied thread");
    let foreign_token = match app
        .runtime
        .state
        .storage
        .try_acquire_thread_open_lease(&target, &app.runtime.user_id, "foreign-cli", "cli", 300.0)
        .expect("acquire foreign lease")
    {
        ThreadOpenLeaseStatus::Acquired { fencing_token } => fencing_token,
        ThreadOpenLeaseStatus::Busy => panic!("fixture lease should be acquired"),
    };
    app.runtime
        .state
        .storage
        .try_acquire_session_lock(&target, &app.runtime.user_id, "agent", 300.0, 8)
        .expect("acquire foreign execution lock");

    app.open_command_center()
        .await
        .expect("open command center");
    app.command_center.as_mut().unwrap().selected = app
        .command_center
        .as_ref()
        .unwrap()
        .sessions
        .iter()
        .position(|item| item.session_id == target)
        .expect("target row");
    app.handle_command_center_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE))
        .await
        .expect("request confirmation");
    assert_eq!(
        app.command_center
            .as_ref()
            .unwrap()
            .force_terminate_pending
            .as_deref(),
        Some(target.as_str())
    );
    let confirmation = draw_rows(&mut app, 120, 30).join("\n");
    assert!(
        confirmation.contains("再次按 x") || confirmation.contains("Press x again"),
        "confirmation footer must be visible: {confirmation}"
    );
    assert!(app
        .runtime
        .state
        .storage
        .get_thread_open_lease(&target, &app.runtime.user_id)
        .unwrap()
        .is_some());

    app.handle_command_center_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE))
        .await
        .expect("confirm force stop");
    assert!(app
        .runtime
        .state
        .storage
        .get_thread_open_lease(&target, &app.runtime.user_id)
        .unwrap()
        .is_none());
    assert!(!app
        .runtime
        .state
        .storage
        .touch_thread_open_lease(&target, "foreign-cli", foreign_token, 300.0)
        .unwrap());
    assert!(app
        .runtime
        .state
        .storage
        .list_session_locks_by_user(&app.runtime.user_id)
        .unwrap()
        .iter()
        .all(|lock| lock.session_id != target));

    app.close_command_center();
    app.resume_to_session(&target)
        .await
        .expect("resume stopped thread");
    assert_eq!(app.session_id, target);
}

/// 空态也要有帧可查：没有可访问线程时，`←` 不开一层空列表，而是把原因落到转录里并留在
/// 画面上，同时整屏仍然守宽。
#[tokio::test]
async fn an_empty_thread_directory_says_why_it_did_not_open() {
    let root = TempRoot::new("command_center_empty");
    let mut app = fixture_app(root.path()).await;
    let logs_before = app.logs.len();
    app.open_command_center().await.expect("a soft stop");

    assert!(
        !app.command_center_open(),
        "nothing to pick, so nothing opens"
    );
    assert_eq!(app.logs.len(), logs_before + 1);
    assert!(
        app.logs[logs_before].text.contains("no tasks to show")
            || app.logs[logs_before].text.contains("没有可显示的任务"),
        "{}",
        app.logs[logs_before].text
    );

    let frame = draw_rows(&mut app, 100, 24);
    assert!(
        frame.iter().all(|row| row.chars().count() <= 100),
        "{frame:?}"
    );
    let text = frame.join("\n");
    assert!(
        text.contains("no tasks to show") || text.contains("没有可显示的任务"),
        "the reason stays on screen: {text}"
    );
}

/// §3.1: the first frame must not wait for the directory walk, the popup
/// catalogs, the model status or the session stats — the composer is editable
/// before any of them land, and they arrive afterwards.
#[tokio::test]
async fn the_first_frame_does_not_wait_for_background_fills() {
    let root = TempRoot::new("startup_fill");
    fs::write(root.path().join("probe.txt"), "x").expect("workspace file");
    let global = Cli::parse_from([
        "wunder-cli",
        "--lang",
        "en-US",
        "--user",
        "snapshot_user",
        "--temp-root",
        root.path().to_string_lossy().as_ref(),
    ])
    .global;
    let runtime = fixture_runtime(root.path());
    let (requester, _notifications) = spawn_frame_scheduler();
    let mut app = TuiApp::new(runtime, global, Some("thread".to_string()), requester)
        .await
        .expect("app");

    // The first frame already has its content and a live composer; only the
    // deferred facts are missing.
    assert!(
        !app.logs.is_empty(),
        "the banner is part of the first frame"
    );
    assert!(
        app.input_focus_active(),
        "the composer owns focus from the start"
    );
    assert!(
        app.workspace_files.is_empty(),
        "the file index must not be built on the first frame"
    );

    app.complete_startup_fills().await;
    assert!(
        app.workspace_files
            .iter()
            .any(|file| file.path.ends_with("probe.txt")),
        "the deferred walk still fills the mention index"
    );
    assert!(
        !app.app_hints.is_empty() || app.enabled_skill_names.is_empty(),
        "the catalog fill ran"
    );
}

/// §7 的矩阵还点名了帮助与确认流程：`?` 面板要在窄屏里仍然读得出键位，审批模态要把三个
/// 选项摆出来，两者都不许把行甩出画面。
#[tokio::test]
async fn the_help_panel_and_the_approval_modal_survive_a_narrow_screen() {
    use wunder_server::approval::{ApprovalRequest, ApprovalRequestKind};

    let root = TempRoot::new("modals");
    let mut app = fixture_app(root.path()).await;

    app.shortcuts_visible = true;
    // The shortcuts list is two columns per row; at 40 columns every entry wraps to two
    // screen rows, so the panel needs the height of a real terminal to show all of them.
    let help = draw_rows(&mut app, 40, 30);
    assert!(
        help.iter().all(|row| row.chars().count() <= 40),
        "help overflow: {help:?}"
    );
    let help_text = help.join("\n");
    assert!(help_text.contains("ctrl + t"), "{help_text}");
    assert!(help_text.contains("esc to interrupt"), "{help_text}");
    // A screen too short to hold the panel must still never spill outside its columns.
    let short = draw_rows(&mut app, 40, 16);
    assert!(
        short.iter().all(|row| row.chars().count() <= 40),
        "help overflow on a short screen: {short:?}"
    );
    app.shortcuts_visible = false;

    let (tx, _rx) = tokio::sync::oneshot::channel();
    app.active_approval = Some(ApprovalRequest {
        id: "req-frame-1".to_string(),
        kind: ApprovalRequestKind::Exec,
        tool: "execute_command".to_string(),
        args: json!({"command": "echo demo"}),
        summary: "run a demonstration command".to_string(),
        detail: json!({}),
        respond_to: tx,
    });
    let approval = draw_rows(&mut app, 40, 30);
    assert!(
        approval.iter().all(|row| row.chars().count() <= 40),
        "approval overflow: {approval:?}"
    );
    let approval_text = approval.join("\n");
    assert!(
        approval_text.contains("Yes, run it once"),
        "the options are on screen, not behind a key: {approval_text}"
    );
    assert!(approval_text.contains("No, and tell"), "{approval_text}");
}

fn seeded_answer(
    session: &str,
    turn_id: &str,
    content: &str,
    reasoning: &str,
    status: &str,
) -> Value {
    json!({
        "session_id": session, "turn_id": turn_id, "item_id": "answer-1",
        "kind": "assistant_message", "role": "assistant", "visibility": "user",
        "status": status, "content": content, "reasoning_content": reasoning
    })
}

fn conversation_texts(app: &TuiApp) -> Vec<String> {
    app.logs
        .iter()
        .filter(|entry| matches!(entry.kind, LogKind::Assistant | LogKind::Reasoning))
        .map(|entry| entry.text.clone())
        .collect()
}

pub(crate) async fn freeze_fixture_instructions(app: &TuiApp) {
    use wunder_server::stable_core::thread_store::{
        CreateThreadRequest, RolloutId, SessionMeta, ThreadId, ThreadMetadata, ThreadMetadataStore,
        ThreadStatus,
    };
    let root = app
        .runtime
        .state
        .config_store
        .get()
        .await
        .storage
        .data_root
        .clone();
    let store =
        wunder_server::storage::thread_store::LocalThreadStore::open(root).expect("thread store");
    let thread_id = ThreadId::new(app.session_id.clone()).expect("thread id");
    let rollout_id = RolloutId::new(format!("fixture-{}", app.session_id)).expect("rollout id");
    store
        .create_thread(CreateThreadRequest {
            metadata: ThreadMetadata {
                thread_id: thread_id.clone(),
                current_rollout_id: rollout_id.clone(),
                status: ThreadStatus::Active,
                created_at_ms: 1,
                updated_at_ms: 1,
                title: None,
                workspace_id: None,
                pinned: false,
            },
            session_meta: SessionMeta {
                thread_id,
                rollout_id,
                created_at_ms: 1,
                source: "fixture".into(),
                initial_system_prompt: "Frozen fixture instructions".into(),
                initial_memory: None,
                parent_thread_id: None,
                history_base: None,
                capabilities: Value::Null,
            },
        })
        .await
        .expect("freeze fixture instructions");
}

/// 根治方案 §10 完成定义：断线续传、去重、排序与快照恢复的结果，必须与该会话按
/// `change_seq` 重放的 durable 帧逐文本一致。测试自己从 change 帧读提交行，作为
/// 独立于被测折叠逻辑的参照。
#[tokio::test]
async fn durable_replay_and_snapshot_recovery_land_the_same_text() {
    let root = TempRoot::new("durable_parity");
    let mut app = fixture_app(root.path()).await;
    let session = app.session_id.clone();
    let owner = app.runtime.user_id.clone();
    let storage = app.runtime.state.storage.clone();
    let turn = storage
        .accept_thread_turn(&owner, &session, &json!({"content": "first observation"}))
        .expect("seed turn");
    let turn_id = turn["turn_id"].as_str().expect("turn id").to_string();
    freeze_fixture_instructions(&app).await;

    // The interrupted stream left a partly-filled reasoning cell and answer cell
    // behind; replay completes them in place instead of appending a second copy.
    app.logs.clear();
    app.invalidate_transcript_metrics();
    app.push_log(LogKind::Reasoning, "check".to_string());
    app.push_log(LogKind::Assistant, "partial".to_string());

    let revision_one = seeded_answer(&session, &turn_id, "partial", "checking the log", "running");
    storage
        .append_thread_item(&owner, &revision_one)
        .expect("seed answer revision 1");
    let revision_two = seeded_answer(
        &session,
        &turn_id,
        "partial answer: the retry gate",
        "checking the log",
        "completed",
    );
    storage
        .append_thread_item(&owner, &revision_two)
        .expect("seed answer revision 2");
    storage
        .append_thread_item(
            &owner,
            &json!({"session_id": &session, "turn_id": &turn_id, "item_id": "scratch-1",
                "kind": "assistant_message", "role": "assistant",
                "visibility": "model_internal", "status": "completed",
                "content": "private scratch"}),
        )
        .expect("seed private item");
    storage
        .append_thread_item(
            &owner,
            &json!({"session_id": &session, "turn_id": &turn_id, "item_id": "answer-2",
                "kind": "assistant_message", "role": "assistant", "visibility": "user",
                "status": "completed", "content": "the gate is fixed", "reasoning": ""}),
        )
        .expect("seed second answer");
    let catalog = wunder_server::ThreadCatalogService::new((*app.runtime.state).clone());
    let frames = catalog
        .changes(&session, 0, 200)
        .await
        .expect("durable frames");
    let watermark = app
        .runtime
        .state
        .workspace
        .latest_thread_change_seq(&session)
        .expect("watermark");

    // Reference transcript: fold the committed rows of the change frames, letting a
    // later revision of an item replace the earlier text at the same position.
    let mut expected: Vec<(String, LogKind, String)> = Vec::new();
    for frame in &frames {
        let data = &frame["data"];
        if data["change_type"] != json!("item_upsert") {
            continue;
        }
        let row = &data["payload"];
        if row["visibility"] != json!("user") || row["kind"] != json!("assistant_message") {
            continue;
        }
        let item_id = row["item_id"].as_str().unwrap_or_default().to_string();
        let body = &row["payload"];
        let mut lines: Vec<(LogKind, String)> = Vec::new();
        let reasoning = body["reasoning_content"]
            .as_str()
            .or_else(|| body["reasoning"].as_str())
            .unwrap_or_default();
        if !reasoning.trim().is_empty() {
            lines.push((LogKind::Reasoning, reasoning.trim().to_string()));
        }
        let content = body["content"].as_str().unwrap_or_default();
        if !content.trim().is_empty() {
            lines.push((LogKind::Assistant, content.trim().to_string()));
        }
        for (kind, text) in lines {
            match expected
                .iter_mut()
                .find(|(id, entry_kind, _)| *id == item_id && *entry_kind == kind)
            {
                Some(slot) => slot.2 = text,
                None => expected.push((item_id.clone(), kind, text)),
            }
        }
    }
    let expected_texts: Vec<String> = expected.iter().map(|(_, _, text)| text.clone()).collect();
    assert_eq!(
        expected_texts,
        vec![
            "checking the log".to_string(),
            "partial answer: the retry gate".to_string(),
            "the gate is fixed".to_string()
        ],
        "the fixture must cover revisions, a second item and a private item"
    );

    assert!(
        app.thread_registry.flag_durable_lag(&session, watermark),
        "the catalog watermark must demand one replay pass"
    );
    app.replay_thread_events_if_needed(&session).await;
    assert_eq!(app.thread_registry.durable_cursor(&session), watermark);
    assert_eq!(
        conversation_texts(&app),
        expected_texts,
        "断线续传须与 change_seq 重放逐文本一致"
    );

    // Folding the same frames again changes nothing (I6 幂等).
    app.apply_durable_heal_frames(&session, &frames);
    assert_eq!(
        conversation_texts(&app),
        expected_texts,
        "重复重放不得二次写入"
    );

    // Snapshot recovery (I5) of the same thread yields the same text.
    assert!(
        app.reload_transcript_from_snapshot(&session).await,
        "快照恢复可用"
    );
    assert_eq!(
        conversation_texts(&app),
        expected_texts,
        "快照恢复须与重放逐文本一致"
    );
    let users: Vec<&str> = app
        .logs
        .iter()
        .filter(|entry| matches!(entry.kind, LogKind::User))
        .map(|entry| entry.text.as_str())
        .collect();
    assert_eq!(
        users,
        vec!["first observation"],
        "用户轮次同样按 change_seq 落位"
    );
    assert!(
        !app.logs
            .iter()
            .any(|entry| entry.text.contains("private scratch")),
        "model-private items never reach the transcript"
    );
}

/// §3.2/§3.3：命令行直连 runtime 共享 feeder。基线之后的提交即使实时通道没送到，
/// durable 帧也会折叠进转录；一个线程只允许一个写者。
#[tokio::test]
async fn the_durable_feed_folds_commits_behind_the_start_baseline() {
    let root = TempRoot::new("durable_feed");
    let mut app = fixture_app(root.path()).await;
    let session = app.session_id.clone();
    let owner = app.runtime.user_id.clone();
    let storage = app.runtime.state.storage.clone();
    let turn = storage
        .accept_thread_turn(&owner, &session, &json!({"content": "first observation"}))
        .expect("seed turn");
    let turn_id = turn["turn_id"].as_str().expect("turn id").to_string();
    freeze_fixture_instructions(&app).await;
    let baseline = app.durable_watermark(&session).await;
    app.logs.clear();
    app.invalidate_transcript_metrics();
    // A feed only survives for a thread with live work; emulate the send.
    app.active_stream_sessions.insert(session.clone());

    app.follow_durable_thread(session.as_str(), baseline).await;
    assert!(app.thread_registry.durable_feed_attached(&session));
    app.follow_durable_thread(session.as_str(), baseline).await;
    assert_eq!(
        app.thread_registry.durable_feed_session_ids().len(),
        1,
        "a thread must never hold two durable writers"
    );

    storage
        .append_thread_item(
            &owner,
            &json!({"session_id": &session, "turn_id": &turn_id, "item_id": "answer-9",
                "kind": "assistant_message", "role": "assistant", "visibility": "user",
                "status": "completed", "content": "the feed delivered this", "reasoning": ""}),
        )
        .expect("seed commit");

    let mut arrived = false;
    for _ in 0..60 {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        app.drain_durable_feeds();
        if app
            .logs
            .iter()
            .any(|entry| entry.text == "the feed delivered this")
        {
            arrived = true;
            break;
        }
    }
    assert!(arrived, "durable frames must fold into the transcript");
    assert_eq!(
        app.thread_registry.durable_cursor(&session),
        app.durable_watermark(&session).await,
        "游标须跟到最后一条 durable change"
    );

    // The visible thread keeps its event-driven feed while idle so a scheduled
    // delivery can arrive without polling or user input.
    app.active_stream_sessions.remove(&session);
    app.drain_durable_feeds();
    assert!(
        app.thread_registry.durable_feed_attached(&session),
        "a caught-up visible thread keeps its feed for scheduled deliveries"
    );
}

/// §3.4 慢客户端：本帧预算跟不上水位时停止订阅，改为一次有界 durable 回放。
#[tokio::test]
async fn a_slow_client_stops_the_feed_and_catches_up_by_replay() {
    let root = TempRoot::new("durable_slow");
    let mut app = fixture_app(root.path()).await;
    let session = app.session_id.clone();
    let owner = app.runtime.user_id.clone();
    let storage = app.runtime.state.storage.clone();
    let turn = storage
        .accept_thread_turn(&owner, &session, &json!({"content": "first observation"}))
        .expect("seed turn");
    let turn_id = turn["turn_id"].as_str().expect("turn id").to_string();
    freeze_fixture_instructions(&app).await;
    for index in 0..300 {
        storage
            .append_thread_item(
                &owner,
                &json!({"session_id": &session, "turn_id": &turn_id,
                    "item_id": format!("slow-{index}"), "kind": "assistant_message",
                    "role": "assistant", "visibility": "user", "status": "completed",
                    "content": format!("durable {index}"), "reasoning": ""}),
            )
            .expect("seed durable commit");
    }
    let watermark = app.durable_watermark(&session).await;
    app.logs.clear();
    app.invalidate_transcript_metrics();
    app.active_stream_sessions.insert(session.clone());

    app.follow_durable_thread(session.as_str(), 0).await;
    // The feeder channel is 256 deep (根治方案 §3.3); a full channel means the
    // feeder itself is blocked on this client.
    let mut deep = false;
    for _ in 0..60 {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        if app.thread_registry.durable_feed_depth(&session) >= 256 {
            deep = true;
            break;
        }
    }
    assert!(deep, "the feed must fill before the client drains it");
    app.drain_durable_feeds();
    assert!(
        !app.thread_registry.durable_feed_attached(&session),
        "the slow side stops subscribing"
    );
    assert!(
        app.thread_registry.needs_replay(&session),
        "and demands one bounded replay pass"
    );

    app.replay_thread_events_if_needed(&session).await;
    assert!(
        !app.thread_registry.needs_replay(&session),
        "one pass closes the gap"
    );
    assert_eq!(
        app.thread_registry.durable_cursor(&session),
        watermark,
        "replay closes what the live feed could not"
    );
    app.active_stream_sessions.remove(&session);
}

/// Pointer parity with codex: a click on a card's disclosure row folds or unfolds that
/// card, and the row that opened it is the row that closes it.
#[tokio::test]
async fn a_click_on_the_disclosure_row_toggles_the_card_it_belongs_to() {
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

    let root = TempRoot::new("disclosure_click");
    let mut app = fixture_app(root.path()).await;
    let width = 80u16;
    let height = 30u16;

    let folded = draw_rows(&mut app, width, height);
    let disclosure_row = folded
        .iter()
        .position(|row| row.contains("+ Show thinking (enter)"))
        .unwrap_or_else(|| panic!("a folded card should offer details:\n{folded:?}"));
    assert!(
        !folded.iter().any(|row| row.contains("reasoning line 12")),
        "the folded frame must not already show the tail"
    );

    let mut press = |row: usize| {
        app.on_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 4,
            row: u16::try_from(row).expect("row fits"),
            modifiers: KeyModifiers::NONE,
        })
    };
    press(disclosure_row);

    let opened = draw_rows(&mut app, width, height);
    assert!(
        opened.iter().any(|row| row.contains("reasoning line 12")),
        "the click unfolded the card:\n{opened:?}"
    );
    let collapse_row = opened
        .iter()
        .position(|row| row.contains("\u{2212} Show less"))
        .unwrap_or_else(|| panic!("an open card offers to close itself:\n{opened:?}"));

    // And clicking that same row again folds it back.
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 4,
        row: u16::try_from(collapse_row).expect("row fits"),
        modifiers: KeyModifiers::NONE,
    });
    let refolded = draw_rows(&mut app, width, height);
    assert!(
        !refolded.iter().any(|row| row.contains("reasoning line 12")),
        "the second click folded the card back:\n{refolded:?}"
    );
}

/// 执行命令的结果较长时不再喊 ctrl+t：卡片自己折，点折叠行就地展开、再点收起，
/// 与思考块、编辑卡片同一套手势。
#[tokio::test]
async fn a_click_on_a_long_command_card_folds_and_unfolds_it_in_place() {
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

    let root = TempRoot::new("command_fold_click");
    let mut app = fixture_app(root.path()).await;
    app.logs.clear();
    app.invalidate_transcript_metrics();

    let stdout = (1..=12)
        .map(|index| format!("out {index}"))
        .collect::<Vec<_>>()
        .join("\n");
    let card = build_completed_command_log(
        &json!({"result": {"data": {"results": [{
            "command": "ls",
            "returncode": 0,
            "stdout": stdout
        }]}}}),
        false,
    )
    .expect("command card");
    app.push_special_log(LogKind::Tool, card.summary_text(), card);

    let width = 80u16;
    let height = 24u16;
    let folded = draw_rows(&mut app, width, height);
    let frame = folded.join("\n");
    assert!(frame.contains("out 1"), "{frame}");
    assert!(
        !frame.contains("out 9"),
        "the card folds its tail:\n{frame}"
    );
    assert!(
        !frame.contains("ctrl+t"),
        "the fold names no other screen:\n{frame}"
    );
    let fold_row = folded
        .iter()
        .position(|row| row.contains("+9 lines (enter to expand)"))
        .unwrap_or_else(|| panic!("a long command offers its own fold row:\n{frame}"));

    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 4,
        row: u16::try_from(fold_row).expect("row fits"),
        modifiers: KeyModifiers::NONE,
    });
    let opened = draw_rows(&mut app, width, height);
    let opened_frame = opened.join("\n");
    assert!(
        opened_frame.contains("out 12"),
        "the click opens the rest of the output in place:\n{opened_frame}"
    );
    let collapse_row = opened
        .iter()
        .position(|row| row.contains("\u{2212} Show less"))
        .unwrap_or_else(|| panic!("an open card offers to close itself:\n{opened_frame}"));

    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 4,
        row: u16::try_from(collapse_row).expect("row fits"),
        modifiers: KeyModifiers::NONE,
    });
    let refolded = draw_rows(&mut app, width, height).join("\n");
    assert!(
        !refolded.contains("out 12"),
        "the second click folds it back:\n{refolded}"
    );
}

/// The composer answers the pointer before the transcript does, the way codex routes the
/// textarea first: a click inside the draft puts the caret under the pointer.
#[tokio::test]
async fn a_click_in_the_composer_places_the_caret_under_the_pointer() {
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

    let root = TempRoot::new("composer_click");
    let mut app = fixture_app(root.path()).await;
    app.input = "summarise the flaky gate".to_string();
    app.input_cursor = 0;
    let _ = draw_rows(&mut app, 80, 24);

    let area = app.input_hit_area;
    assert!(area.width > 10, "the composer drew a text area: {area:?}");
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: area.x + 6,
        row: area.y,
        modifiers: KeyModifiers::NONE,
    });
    assert_eq!(app.input_cursor, 6, "six columns in is six chars in");
    assert!(matches!(app.focus_area, FocusArea::Input));
}

/// A tool event carries the name the engine resolved, never the alias the model typed, so
/// the canonical spellings are the only ones that prove a card opens in a real session.
#[tokio::test]
async fn canonical_tool_names_open_the_card_their_kind_promises() {
    let root = TempRoot::new("canonical_names");
    let mut app = fixture_app(root.path()).await;

    feed_stream_event(
        &mut app,
        "tool_call",
        json!({"tool": "文本编辑", "tool_call_id": "call-p", "turn_id": "turn-p",
               "args": {"input": "*** Begin Patch\n*** Update File: src/main.rs\n@@\n-old\n+new\n*** End Patch"}}),
        201,
    );
    let base = app.logs.len() - 1;
    assert!(
        matches!(app.logs[base].special, Some(SpecialLogEntry::Patch(_))),
        "the diff card must be reachable by the name the engine emits: {:?}",
        app.logs[base].special
    );

    feed_stream_event(
        &mut app,
        "tool_result",
        json!({"data": {"tool": "文本编辑", "tool_call_id": "call-p", "turn_id": "turn-p", "ok": true,
        "data": {"changed_files": 1, "added_lines": 1, "deleted_lines": 1,
                 "files": [{"action": "update", "path": "src/main.rs",
                            "added_lines": 1, "deleted_lines": 1,
                            "diff_blocks": [{"header": "",
                                "start_line_before": 3, "end_line_before": 3,
                                "start_line_after": 3, "end_line_after": 3,
                                "lines": [
                                    {"kind": "delete", "old_line": 3, "new_line": null, "text": "old"},
                                    {"kind": "add", "old_line": null, "new_line": 3, "text": "new"}
                                ]}]}]}}}),
        202,
    );
    let patch_index = app.logs.len() - 1;
    assert!(
        matches!(
            app.logs[patch_index].special,
            Some(SpecialLogEntry::Patch(_))
        ),
        "the finished change stays a diff card: {:?}",
        app.logs[patch_index].special
    );
    let patch_text = plain_lines(&mut app, patch_index, 80);
    assert!(
        patch_text.contains("src/main.rs") && patch_text.contains("new"),
        "the applied diff is drawn from the engine's blocks: {patch_text}"
    );

    // A write is the same family: it has no patch text to parse, only what was applied.
    feed_stream_event(
        &mut app,
        "tool_call",
        json!({"tool": "写入文件", "tool_call_id": "call-w", "turn_id": "turn-w",
               "args": {"path": "notes/a.md", "content": "# head"}}),
        203,
    );
    let write_index = app.logs.len() - 1;
    feed_stream_event(
        &mut app,
        "tool_result",
        json!({"data": {"tool": "写入文件", "tool_call_id": "call-w", "turn_id": "turn-w", "ok": true,
               "data": {"changed_files": 1, "added_lines": 1, "deleted_lines": 0,
                        "files": [{"action": "add", "path": "notes/a.md",
                                    "added_lines": 1, "deleted_lines": 0,
                                    "diff_blocks": [{"header": "",
                                        "start_line_before": 0, "end_line_before": 0,
                                        "start_line_after": 1, "end_line_after": 1,
                                        "lines": [{"kind": "add", "old_line": null,
                                                    "new_line": 1, "text": "# head"}]}]}]}}}),
        204,
    );
    assert!(
        matches!(
            app.logs[write_index].special,
            Some(SpecialLogEntry::Patch(_))
        ),
        "a finished write is a diff card: {:?}",
        app.logs[write_index].special
    );
    assert!(
        plain_lines(&mut app, write_index, 80).contains("# head"),
        "with the content it wrote"
    );

    // A remote call reads as the tool it reached, not as an unnamed call.
    feed_stream_event(
        &mut app,
        "tool_result",
        json!({"data": {"tool": "crm@lookup", "tool_call_id": "call-m", "turn_id": "turn-m", "ok": true,
               "args": {"customer": "42"},
               "data": {"server": "crm", "tool": "lookup",
                        "result": {"content": [{"type": "text", "text": "found"}]}}}}),
        205,
    );
    let remote_index = app.logs.len() - 1;
    let remote = plain_lines(&mut app, remote_index, 80);
    assert!(remote.contains("crm.lookup"), "{remote}");
    assert!(
        remote.contains("found"),
        "and previews its result: {remote}"
    );
}

/// Tool results share Codex's three-row preview; full output and arguments live in Ctrl+T.
#[tokio::test]
async fn a_tool_card_previews_three_rows_and_opens_the_full_result_in_the_transcript() {
    let root = TempRoot::new("tool_preview");
    let mut app = fixture_app(root.path()).await;
    app.logs.clear();
    let content = (1..=5)
        .map(|n| json!({ "type": "text", "text": format!("row {n}") }))
        .collect::<Vec<_>>();
    let card = build_completed_tool_log(
        "crm@lookup",
        &json!({ "result": { "ok": true, "args": { "customer": "42" }, "data": {
            "server": "crm", "tool": "lookup", "result": { "content": content }
        }} }),
        false,
        None,
    );
    let summary = card.summary_text();
    app.push_special_log(LogKind::Tool, summary, card);

    let preview = draw_rows(&mut app, 60, 16);
    assert!(
        preview.iter().any(|row| row.contains("row 1")),
        "{preview:?}"
    );
    assert!(
        preview.iter().any(|row| row.contains("row 3")),
        "{preview:?}"
    );
    assert!(
        !preview.iter().any(|row| row.contains("row 4")),
        "{preview:?}"
    );
    assert!(
        preview
            .iter()
            .any(|row| row.contains("+2 lines (ctrl+t to view transcript)")),
        "{preview:?}"
    );
    assert!(
        !preview.iter().any(|row| row.contains("Arguments:")),
        "{preview:?}"
    );

    app.transcript_selected = Some(app.logs.len() - 1);
    assert!(
        !app.toggle_selected_card(),
        "ordinary tools have no Enter fold"
    );
    assert!(
        app.handle_transcript_view_key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL,))
    );
    let opened = draw_rows(&mut app, 60, 16);
    assert!(opened.iter().any(|row| row.contains("row 5")), "{opened:?}");
    assert!(
        opened.iter().any(|row| row.contains("Arguments:"))
            && opened.iter().any(|row| row.contains("customer")),
        "{opened:?}"
    );
    assert!(
        !opened.iter().any(|row| row.contains("Show less")),
        "{opened:?}"
    );
}

/// Fold state is keyed to the card, not to its slot in the transcript: trimming older
/// cards must not silently move an opening onto a different one.
#[tokio::test]
async fn an_opened_card_stays_open_when_older_cards_are_trimmed() {
    let root = TempRoot::new("disclosure_identity");
    let mut app = fixture_app(root.path()).await;

    let index = app
        .logs
        .iter()
        .position(|entry| entry.kind == LogKind::Reasoning)
        .expect("the fixture has a thinking block");
    app.transcript_selected = Some(index);
    assert!(app.toggle_selected_card(), "the card opens");
    let cell_id = app.logs[index].cell_id;

    app.pop_oldest_log_entry();
    let shifted = index.saturating_sub(1);
    assert_eq!(
        app.logs[shifted].cell_id, cell_id,
        "same card, earlier slot"
    );
    assert!(
        app.card_is_expanded(shifted),
        "the fold state followed the card, not the slot"
    );
    assert_eq!(
        app.expanded_cards.len(),
        1,
        "trimming does not wipe every opening, and leaves nothing orphaned"
    );

    // Clearing the transcript is a different event and does drop them.
    app.clear_transcript();
    assert!(app.expanded_cards.is_empty());
}

/// A modal surface owns the screen: the click belongs to it, never to the cards it hides.
#[tokio::test]
async fn a_click_while_a_modal_is_up_does_not_reach_the_cards_behind_it() {
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

    let root = TempRoot::new("modal_click");
    let mut app = fixture_app(root.path()).await;
    let folded = draw_rows(&mut app, 80, 30);
    let disclosure_row = folded
        .iter()
        .position(|row| row.contains("+ Show thinking (enter)"))
        .expect("the fixture shows a folded thinking card");

    app.shortcuts_visible = true;
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 4,
        row: u16::try_from(disclosure_row).expect("row fits"),
        modifiers: KeyModifiers::NONE,
    });

    assert!(
        app.expanded_cards.is_empty(),
        "no card was unfolded behind the panel"
    );
    assert!(
        app.transcript_selected.is_none(),
        "no card was selected behind the panel"
    );
}

/// Clipboard writes a test triggers are recorded here instead of hitting the machine's
/// real clipboard.
static COPIED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// The sink is process-wide, so the tests that read it take turns: two of them in flight
/// would otherwise count each other's copies.
static CLIPBOARD_TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn record_clipboard_write(text: &str) -> anyhow::Result<()> {
    COPIED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push(text.to_string());
    Ok(())
}

struct ClipboardSeam;

impl ClipboardSeam {
    /// Hold the returned guard until the copy has been read back.
    fn arm() -> std::sync::MutexGuard<'static, ()> {
        let turn = CLIPBOARD_TURN
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *CLIPBOARD_WRITER
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(record_clipboard_write);
        Self::drain();
        turn
    }

    fn drain() {
        COPIED
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
    }

    fn copied() -> Vec<String> {
        COPIED
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

/// Finish a mark and copy it: the release only ends the drag, and the right click on the
/// mark is what puts it on the clipboard — the gesture a terminal reader already knows.
fn right_click(app: &mut TuiApp, row: usize, column: u16) {
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Right),
        column,
        row: u16::try_from(row).expect("row fits"),
        modifiers: KeyModifiers::NONE,
    });
}

/// Finish a mark and copy it: the release only ends the drag, and the right click on the
/// mark is what puts it on the clipboard -- the gesture a terminal reader already knows.
fn copy_mark(app: &mut TuiApp, row: usize, column: u16) {
    use crossterm::event::{MouseButton, MouseEventKind};
    mouse(app, MouseEventKind::Up(MouseButton::Left), row, column);
    right_click(app, row, column);
}

fn mouse(app: &mut TuiApp, kind: crossterm::event::MouseEventKind, row: usize, column: u16) {
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
    let _ = (MouseButton::Left, MouseEventKind::Up(MouseButton::Left));
    app.on_mouse(MouseEvent {
        kind,
        column,
        row: u16::try_from(row).expect("row fits"),
        modifiers: KeyModifiers::NONE,
    });
}

#[tokio::test]
async fn a_drag_across_the_transcript_marks_rows_and_the_release_copies_them() {
    use crossterm::event::{MouseButton, MouseEventKind};

    let root = TempRoot::new("drag_selection");
    let mut app = fixture_app(root.path()).await;
    let before = draw_rows(&mut app, 80, 24);
    let start = before
        .iter()
        .position(|row| row.contains("cargo test -p demo"))
        .expect("the command card is on screen");
    let _clipboard_turn = ClipboardSeam::arm();

    mouse(&mut app, MouseEventKind::Down(MouseButton::Left), start, 2);
    mouse(
        &mut app,
        MouseEventKind::Drag(MouseButton::Left),
        start + 1,
        20,
    );

    // The mark is a style, never a rewrite: every column of every row still reads the same.
    let marked = draw_rows(&mut app, 80, 24);
    assert_eq!(marked, before, "highlighting may not move a character");

    let mut terminal = Terminal::new(TestBackend::new(80, 24)).expect("terminal");
    terminal
        .draw(|frame| crate::tui::ui::draw(frame, &mut app))
        .expect("draw");
    let buffer = terminal.backend().buffer().clone();
    assert!(
        (0..24u16).any(|row| (0..80u16).any(|column| {
            let cell = &buffer[(column, row)];
            crate::tui::theme::carries_selection_mark(cell.bg, cell.modifier)
        })),
        "the drag left a visible mark"
    );

    copy_mark(&mut app, start + 1, 20);
    let copied = ClipboardSeam::copied();
    assert_eq!(copied.len(), 1, "one release copies once: {copied:?}");
    let lines = copied[0].lines().count();
    assert!(lines >= 2, "the drag covered two rows: {:?}", copied[0]);
    assert!(copied[0].contains("cargo test -p demo"), "{:?}", copied[0]);
}

#[tokio::test]
async fn a_drag_on_a_soft_wrapped_row_selects_only_its_own_text() {
    use crossterm::event::{MouseButton, MouseEventKind};

    let root = TempRoot::new("wrapped_selection");
    let mut app = fixture_app(root.path()).await;
    raw_single_line_cards(&mut app, &["alpha beta gamma delta epsilon zeta"]);
    let before = draw_rows(&mut app, 16, 12);
    let row = before
        .iter()
        .position(|line| line.contains("delta"))
        .unwrap_or_else(|| panic!("the second visual row is visible: {before:?}"));
    let column = before[row].find("delta").expect("the word is on that row") as u16;
    let _clipboard_turn = ClipboardSeam::arm();

    mouse(
        &mut app,
        MouseEventKind::Down(MouseButton::Left),
        row,
        column,
    );
    mouse(
        &mut app,
        MouseEventKind::Drag(MouseButton::Left),
        row,
        column + 5,
    );
    copy_mark(&mut app, row, column + 5);

    assert_eq!(
        ClipboardSeam::copied().as_slice(),
        &["delta".to_string()],
        "a soft wrap must not turn the gesture into a whole-line selection"
    );
    assert_eq!(app.focus_area, FocusArea::Input);
    assert_eq!(app.transcript_selected, None);

    app.on_key(key(KeyCode::Char('/')))
        .await
        .expect("type a slash after selecting");
    assert_eq!(app.input, "/");
    assert!(!app.transcript_search_is_editing());
    assert!(!app.popup_view().lines.is_empty());
}

/// Two clicks take the word under the pointer, three take the line, and each release
/// copies what it picked up, which is what copy-on-select means.
#[tokio::test]
async fn double_and_triple_clicks_take_the_word_and_the_line() {
    use crossterm::event::{MouseButton, MouseEventKind};

    let root = TempRoot::new("click_select");
    let mut app = fixture_app(root.path()).await;
    let before = draw_rows(&mut app, 80, 24);
    let row = before
        .iter()
        .position(|line| line.contains("cargo test -p demo"))
        .expect("the command card is on screen");
    let column = before[row].find("cargo").expect("the word is on that row") as u16 + 1;
    let _clipboard_turn = ClipboardSeam::arm();

    for _ in 0..2 {
        mouse(
            &mut app,
            MouseEventKind::Down(MouseButton::Left),
            row,
            column,
        );
        copy_mark(&mut app, row, column);
    }
    let copied = ClipboardSeam::copied();
    assert_eq!(
        copied.last().map(String::as_str),
        Some("cargo"),
        "{copied:?}"
    );

    mouse(
        &mut app,
        MouseEventKind::Down(MouseButton::Left),
        row,
        column,
    );
    copy_mark(&mut app, row, column);
    let copied = ClipboardSeam::copied();
    assert!(
        copied
            .last()
            .is_some_and(|text| text.contains("cargo test -p demo")),
        "the third click took the whole line: {copied:?}"
    );
}

/// The horizontal arrows enforce a card's fold state the way codex's list keys do, and
/// keep their scroll meaning on a card that has nothing to fold.
#[tokio::test]
async fn the_horizontal_arrows_open_and_close_the_selected_card() {
    let root = TempRoot::new("arrow_fold");
    let mut app = fixture_app(root.path()).await;
    let index = app
        .logs
        .iter()
        .position(|entry| entry.kind == LogKind::Reasoning)
        .expect("the fixture has a thinking block");
    app.focus_area = FocusArea::Transcript;
    app.transcript_selected = Some(index);

    let folded = draw_rows(&mut app, 80, 30);
    assert!(
        !folded.iter().any(|row| row.contains("reasoning line 12")),
        "the block starts folded: {folded:?}"
    );

    app.on_key(key(KeyCode::Right))
        .await
        .expect("right opens the card");
    let opened = draw_rows(&mut app, 80, 30);
    assert!(
        opened.iter().any(|row| row.contains("reasoning line 12")),
        "right expanded it: {opened:?}"
    );

    app.on_key(key(KeyCode::Left))
        .await
        .expect("left closes the card");
    let refolded = draw_rows(&mut app, 80, 30);
    assert!(
        !refolded.iter().any(|row| row.contains("reasoning line 12")),
        "left folded it back: {refolded:?}"
    );

    // A plain answer has no fold, so the arrows stay scroll keys there.
    let plain = app.logs.len() - 1;
    app.transcript_selected = Some(plain);
    assert!(
        !app.set_selected_card_expanded(true),
        "nothing to open on a card that hides nothing"
    );
}

/// A tab in a transcript row is drawn as projected text: the row that really renders at
/// eight-column stops, not one where the tab sits as a single 1-column cell.
#[tokio::test]
async fn a_tab_in_a_transcript_row_projects_to_the_next_eight_column_stop() {
    let root = TempRoot::new("tab_display");
    let mut app = fixture_app(root.path()).await;
    // Raw scrollback keeps the entry text verbatim, so the frame shows exactly this row.
    app.logs.clear();
    app.raw_output = true;
    app.push_log(LogKind::User, "gate\tvalue".to_string());

    let mut terminal = Terminal::new(TestBackend::new(40, 12)).expect("terminal");
    terminal
        .draw(|frame| crate::tui::ui::draw(frame, &mut app))
        .expect("draw");
    let buffer = terminal.backend().buffer().clone();
    let (row, base) = (0..12u16)
        .find_map(|row| {
            (0..40u16)
                .find(|&column| buffer[(column, row)].symbol() == "g")
                .map(|base| (row, base))
        })
        .expect("the tab row is on screen");

    assert_eq!(buffer[(base + 3, row)].symbol(), "e", "gate sits at 0..4");
    for column in base + 4..base + 8 {
        assert_eq!(
            buffer[(column, row)].symbol(),
            " ",
            "the tab pads its stop with spaces at column {column}"
        );
    }
    assert_eq!(
        buffer[(base + 8, row)].symbol(),
        "v",
        "value resumes at the next eight-column stop"
    );
}

/// The pointer answers in projected display columns: padding right of a tab belongs to
/// the tab, so a double click there is between words and takes the word to its left,
/// while the copy still carries the logical text with the tab inside it.
#[tokio::test]
async fn a_double_click_past_a_tab_hits_the_projected_columns() {
    use crossterm::event::{MouseButton, MouseEventKind};

    let root = TempRoot::new("tab_hit");
    let mut app = fixture_app(root.path()).await;
    app.logs.clear();
    app.raw_output = true;
    app.push_log(LogKind::User, "gate\tvalue".to_string());
    let before = draw_rows(&mut app, 40, 12);
    let row = before
        .iter()
        .position(|line| line.trim_start().starts_with("gate"))
        .expect("the tab row is on screen");
    let base = before[row].find("gate").expect("the row shows the text") as u16;
    let _clipboard_turn = ClipboardSeam::arm();

    // Column base+6 is tab padding (gate covers base..base+4, the tab covers base+4..base+8).
    // Counting the tab as one column would place it inside "value" instead.
    for _ in 0..2 {
        mouse(
            &mut app,
            MouseEventKind::Down(MouseButton::Left),
            row,
            base + 7,
        );
        copy_mark(&mut app, row, base + 7);
    }
    let copied = ClipboardSeam::copied();
    assert_eq!(
        copied.last().map(String::as_str),
        Some("gate"),
        "the padding double click takes the word to the left: {copied:?}"
    );

    // A third click on the same spot takes the whole line, and that copy keeps the tab.
    mouse(
        &mut app,
        MouseEventKind::Down(MouseButton::Left),
        row,
        base + 7,
    );
    copy_mark(&mut app, row, base + 7);
    let copied = ClipboardSeam::copied();
    assert_eq!(
        copied.last().map(String::as_str),
        Some("gate\tvalue"),
        "the whole-line copy is logical text, tab and all: {copied:?}"
    );
}

/// A pointer event that says which keys were down: shift+click is its own gesture, so a
/// test has to be able to ask for it.
fn mouse_held(
    app: &mut TuiApp,
    kind: crossterm::event::MouseEventKind,
    row: usize,
    column: u16,
    modifiers: KeyModifiers,
) {
    app.on_mouse(crossterm::event::MouseEvent {
        kind,
        column,
        row: u16::try_from(row).expect("row fits"),
        modifiers,
    });
}

/// The transcript as raw scrollback (`Alt+R`): one window line per card, text verbatim, so
/// a test can name a card by the text on its row and know which row is which card with no
/// renderer in between.
fn raw_single_line_cards(app: &mut TuiApp, texts: &[impl AsRef<str>]) {
    app.logs.clear();
    app.raw_output = true;
    for text in texts {
        app.push_log(LogKind::User, text.as_ref().to_string());
    }
    app.transcript_offset_from_bottom = 0;
    app.transcript_selected = None;
}

/// The screen rows carrying the selection mark — the fill `theme::selection_mark` puts on
/// the picked run, or its reversed-video fallback — with the text drawn on them. Naming a
/// mark by its text is what lets a test say "the same text is still marked" across a scroll
/// that moved the rows.
fn marked_rows(app: &mut TuiApp, width: u16, height: u16) -> Vec<(usize, String)> {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
    terminal
        .draw(|frame| crate::tui::ui::draw(frame, app))
        .expect("draw");
    let buffer = terminal.backend().buffer().clone();
    (0..height)
        .filter_map(|row| {
            let text: String = (0..width)
                .map(|column| buffer[(column, row)].symbol().to_string())
                .collect::<String>()
                .trim()
                .to_string();
            let marked = (0..width).any(|column| {
                let cell = &buffer[(column, row)];
                crate::tui::theme::carries_selection_mark(cell.bg, cell.modifier)
            });
            marked.then_some((usize::from(row), text))
        })
        .collect()
}

/// Only the rows this fixture drew, so a decoration elsewhere cannot be mistaken for a mark.
fn marked_cards(app: &mut TuiApp, width: u16, height: u16) -> Vec<(usize, String)> {
    marked_rows(app, width, height)
        .into_iter()
        .filter(|(_, text)| text.contains("item-"))
        .collect()
}

/// The rows inside the transcript band that show one of the fixture's cards, in order.
/// Only the band the layout recorded answers to the pointer and the wheel, and the footer
/// echoes a card's text too, so a row picked by content alone can be outside the band.
fn painted(cell: &ratatui::buffer::Cell) -> bool {
    matches!(cell.style().bg, Some(bg) if bg != ratatui::style::Color::Reset)
}

fn banded_card_rows(rows: &[String], region: Rect) -> Vec<(usize, String)> {
    let top = usize::from(region.y);
    let bottom = (top + usize::from(region.height)).min(rows.len());
    (top..bottom)
        .filter(|row| rows[*row].trim_start().starts_with("item-"))
        .map(|row| (row, rows[row].trim().to_string()))
        .collect()
}

/// A mark is booked against the card and the line of it the reader pressed, so the window
/// can scroll away and back and the same text is still marked and still copies the same.
/// The columns of margin either side of the transcript are the same reading surface as
/// the text between them: a drag that starts on the margin selects the line it is level
/// with. Before this, the pointer region was the text column only, so a press on the
/// margin fell through to nothing and the drag never opened a mark.
#[tokio::test]
async fn a_drag_that_starts_on_the_margin_still_selects_the_line() {
    use crossterm::event::{MouseButton, MouseEventKind};

    let root = TempRoot::new("gutter_drag");
    let mut app = fixture_app(root.path()).await;
    raw_single_line_cards(&mut app, &["item-margin"]);
    let width = 60u16;
    let height = 16u16;
    let rows = draw_rows(&mut app, width, height);
    let band = banded_card_rows(&rows, app.transcript_mouse_region);
    let row = band
        .iter()
        .find(|(_, text)| text.contains("item-margin"))
        .expect("the card is on screen")
        .0;

    let _clipboard_turn = ClipboardSeam::arm();
    mouse(&mut app, MouseEventKind::Down(MouseButton::Left), row, 0);
    assert!(
        app.transcript_selection.is_some(),
        "a press on the margin opens a mark"
    );
    mouse(
        &mut app,
        MouseEventKind::Drag(MouseButton::Left),
        row,
        width - 1,
    );
    copy_mark(&mut app, row, width - 1);
    let copied = ClipboardSeam::copied().pop().unwrap_or_default();
    assert_eq!(copied, "item-margin", "the drag copied the whole line");

    // The same holds at the other end: a drag released on the right margin stops at the
    // line's last cell instead of dropping the tail of the line.
    mouse(&mut app, MouseEventKind::Down(MouseButton::Left), row, 4);
    mouse(
        &mut app,
        MouseEventKind::Drag(MouseButton::Left),
        row,
        width - 1,
    );
    copy_mark(&mut app, row, width - 1);
    let tail = ClipboardSeam::copied().pop().unwrap_or_default();
    assert_eq!(tail, "em-margin", "the drag ran to the end of the row");
}

#[tokio::test]
async fn a_mark_survives_scrolling_away_and_back_to_the_same_text() {
    use crossterm::event::{MouseButton, MouseEventKind};

    let root = TempRoot::new("selection_scroll");
    let mut app = fixture_app(root.path()).await;
    // One tall card and a short one: a stack of single-line cards is archived into the
    // terminal's own scrollback as it stops fitting, which leaves the in-app window with
    // nothing to scroll. A card taller than the band stays, with its own lines to slide.
    let body: Vec<String> = (1..=30).map(|n| format!("item-a{n:02}")).collect();
    raw_single_line_cards(&mut app, &[body.join("\n").as_str(), "item-tail"]);
    let width = 60u16;
    let height = 24u16;
    let before = draw_rows(&mut app, width, height);
    let band = banded_card_rows(&before, app.transcript_mouse_region);
    let a28 = band
        .iter()
        .find(|(_, text)| text == "item-a28")
        .expect("line 28 of the tall card is on screen");
    let a30 = band
        .iter()
        .find(|(_, text)| text == "item-a30")
        .expect("line 30 of the tall card is on screen");
    let a29 = band
        .iter()
        .find(|(_, text)| text == "item-a29")
        .expect("line 29 of the tall card is on screen");
    assert_eq!(
        (a29.0, a30.0),
        (a28.0 + 1, a28.0 + 2),
        "the three rows are next to each other"
    );

    let _clipboard_turn = ClipboardSeam::arm();
    mouse(
        &mut app,
        MouseEventKind::Down(MouseButton::Left),
        a28.0,
        CONTENT_GUTTER_COLS + 2,
    );
    mouse(
        &mut app,
        MouseEventKind::Drag(MouseButton::Left),
        a30.0,
        CONTENT_GUTTER_COLS + 6,
    );
    copy_mark(&mut app, a30.0, CONTENT_GUTTER_COLS + 6);
    let expected = format!("{}\n{}\n{}", &a28.1[2..], &a29.1, &a30.1[..6]);
    let first_copy = ClipboardSeam::copied()
        .pop()
        .expect("the release copied the drag");
    assert_eq!(
        first_copy, expected,
        "the drag runs from column 2 of line 28 to column 6 of line 30"
    );
    let mark_before = marked_cards(&mut app, width, height);
    assert!(!mark_before.is_empty(), "the drag left a visible mark");
    let anchor_before = app.transcript_selection.expect("a mark is open").anchor;
    assert_eq!(
        anchor_before.cell_id, app.logs[0].cell_id,
        "the anchor names the tall card"
    );
    assert_eq!(
        anchor_before.line_within_cell, 27,
        "and the twenty-eighth line of it, not a window row"
    );

    // The wheel moves the window and nothing else. A frame is drawn while the picked
    // lines are off the window: there is nothing to mark there, and that is no reason to
    // forget where the mark was.
    let inside = usize::from(app.transcript_mouse_region.y + 1);
    for _ in 0..6 {
        mouse(&mut app, MouseEventKind::ScrollUp, inside, 4);
    }
    let away = marked_cards(&mut app, width, height);
    assert!(
        away.is_empty(),
        "the picked lines left the window, so nothing is drawn: {away:?}"
    );
    assert!(
        app.transcript_selection.is_some(),
        "scrolling away may not drop the mark"
    );
    for _ in 0..6 {
        mouse(&mut app, MouseEventKind::ScrollDown, inside, 4);
    }

    let selection = app.transcript_selection.expect("the mark is still open");
    assert_eq!(
        selection.anchor, anchor_before,
        "a scroll must not re-point the anchor"
    );
    let mark_after = marked_cards(&mut app, width, height);
    assert_eq!(
        mark_after, mark_before,
        "the same text is marked on the same rows once the window is back"
    );

    // A right click copies what is marked without moving the gesture.
    mouse_held(
        &mut app,
        MouseEventKind::Down(MouseButton::Right),
        mark_after[0].0,
        6,
        KeyModifiers::NONE,
    );
    assert_eq!(
        ClipboardSeam::copied().last().map(String::as_str),
        Some(first_copy.as_str()),
        "the copy after a scroll reads exactly as it did before"
    );
}

#[tokio::test]
async fn a_vertical_drag_autoscrolls_at_both_edges_and_the_wheel_pauses_it() {
    use crossterm::event::{MouseButton, MouseEventKind};

    let root = TempRoot::new("selection_autoscroll");
    let mut app = fixture_app(root.path()).await;
    let body = (1..=40)
        .map(|line| format!("item-{line:02}"))
        .collect::<Vec<_>>()
        .join("\n");
    raw_single_line_cards(&mut app, &[body]);
    draw_rows(&mut app, 60, 16);
    let area = app.transcript_mouse_region;
    let middle = usize::from(area.y + 2);
    let _clipboard_turn = ClipboardSeam::arm();

    mouse(&mut app, MouseEventKind::Down(MouseButton::Left), middle, 4);
    mouse(&mut app, MouseEventKind::Drag(MouseButton::Left), middle, 8);
    assert!(!app.transcript_selection_autoscroll_active());
    assert!(!app.tick_transcript_selection_autoscroll());

    mouse(
        &mut app,
        MouseEventKind::Drag(MouseButton::Left),
        usize::from(area.y),
        8,
    );
    assert!(app.transcript_selection_autoscroll_active());
    let before = app.transcript_offset_from_bottom;
    assert!(app.tick_transcript_selection_autoscroll());
    assert!(app.transcript_offset_from_bottom > before);

    draw_rows(&mut app, 60, 16);
    mouse(
        &mut app,
        MouseEventKind::ScrollDown,
        usize::from(area.y + 1),
        8,
    );
    assert!(!app.tick_transcript_selection_autoscroll());
    mouse(
        &mut app,
        MouseEventKind::Drag(MouseButton::Left),
        usize::from(area.y),
        8,
    );
    assert!(app.tick_transcript_selection_autoscroll());
    mouse(
        &mut app,
        MouseEventKind::Up(MouseButton::Left),
        usize::from(area.y),
        8,
    );

    app.scroll_transcript_to_top();
    draw_rows(&mut app, 60, 16);
    let middle = usize::from(app.transcript_mouse_region.y + 2);
    mouse(&mut app, MouseEventKind::Down(MouseButton::Left), middle, 4);
    let bottom = usize::from(app.transcript_mouse_region.bottom() - 1);
    mouse(&mut app, MouseEventKind::Drag(MouseButton::Left), bottom, 8);
    let before = app.transcript_offset_from_bottom;
    assert!(app.tick_transcript_selection_autoscroll());
    assert!(app.transcript_offset_from_bottom < before);
}

/// Scrolling up with the wheel or `PgUp` can reach the oldest card, and the way back
/// down has to exist too: `↓` at the top used to read as a dead key because the arrow
/// only ever talked to the prompt history.
#[tokio::test]
async fn arrows_carry_the_transcript_back_down_after_the_oldest_card() {
    let root = TempRoot::new("arrow_scroll_back");
    let mut app = fixture_app(root.path()).await;
    let cards: Vec<String> = (1..=30).map(|n| format!("item-{n:02}")).collect();
    raw_single_line_cards(&mut app, &cards);
    draw_rows(&mut app, 60, 16);
    app.scroll_transcript_to_top();
    draw_rows(&mut app, 60, 16);
    let top = app.transcript_offset_from_bottom;
    assert!(top > 0, "the transcript has to be longer than the frame");

    app.on_key(key(KeyCode::Down)).await.expect("down");
    let down = app.transcript_offset_from_bottom;
    assert!(down < top, "down pages toward the tail: {top} -> {down}");

    app.on_key(key(KeyCode::Up)).await.expect("up");
    assert!(
        app.transcript_offset_from_bottom > down,
        "up pages back into the history"
    );

    app.input = "keep this draft".to_string();
    app.input_cursor = app.input.len();
    let with_draft = app.transcript_offset_from_bottom;
    app.on_key(key(KeyCode::Down))
        .await
        .expect("down with a draft");
    assert!(
        app.transcript_offset_from_bottom < with_draft,
        "a draft must not disable the reader's way back"
    );
    assert_eq!(app.input, "keep this draft");
}

#[tokio::test]
async fn history_arrows_leave_multiline_entries_at_their_boundaries() {
    let root = TempRoot::new("multiline_history_arrows");
    let mut app = fixture_app(root.path()).await;
    app.history = vec!["oldest\nsecond row".to_string(), "newest".to_string()];
    app.input = "draft in progress".to_string();
    app.input_cursor = app.input.len();
    draw_rows(&mut app, 80, 24);

    app.on_key(key(KeyCode::Up)).await.expect("newest");
    assert_eq!(app.input, "newest");
    app.on_key(key(KeyCode::Up)).await.expect("oldest");
    assert_eq!(app.input, "oldest\nsecond row");
    assert_eq!(app.input_cursor, app.input.len());

    app.on_key(key(KeyCode::Down))
        .await
        .expect("leave the oldest entry");
    assert_eq!(app.input, "newest", "down must not stick in the last row");
    app.on_key(key(KeyCode::Down))
        .await
        .expect("restore the draft");
    assert_eq!(app.input, "draft in progress");
    assert_eq!(app.history_cursor, None);
}

/// The queue's note shares the status row with the round's own status, on the row's
/// right edge: the clock keeps the left edge it always had, and the count plus the two
/// keys that act on it are readable without a second panel.
#[tokio::test]
async fn the_queue_note_sits_on_the_right_edge_of_the_status_row() {
    let root = TempRoot::new("queue_note_row");
    let mut app = fixture_app(root.path()).await;
    app.busy = true;
    app.active_stream_sessions.insert(app.session_id.clone());
    app.submit_line("hold this".to_string())
        .await
        .expect("submit mid-turn");

    let rows = draw_rows(&mut app, 100, 20);
    let row = rows
        .iter()
        .find(|row| row.contains("Working"))
        .unwrap_or_else(|| panic!("the status row is painted: {rows:?}"));
    assert!(row.contains("1 waiting"), "{row}");
    let status = row.find("Working").expect("the round's status is there");
    let note = row.find("1 waiting").expect("the note is there");
    assert!(
        status < note,
        "the status keeps the left edge and the note sits to its right: {row}"
    );
}

/// The tail growing while a mark is open — a streamed answer, a new card — neither drops
/// the mark nor shifts it onto other text.
#[tokio::test]
async fn the_mark_still_names_its_own_text_while_the_transcript_grows() {
    use crossterm::event::{MouseButton, MouseEventKind};

    let root = TempRoot::new("selection_append");
    let mut app = fixture_app(root.path()).await;
    let cards: Vec<String> = (1..=18).map(|n| format!("item-{n:02}")).collect();
    raw_single_line_cards(&mut app, &cards);
    let before = draw_rows(&mut app, 60, 24);
    let band = banded_card_rows(&before, app.transcript_mouse_region);
    let row = band.last().expect("the transcript band shows cards").0;
    assert!(row >= 1, "the drag needs a row above it: {row}");

    let _clipboard_turn = ClipboardSeam::arm();
    mouse(
        &mut app,
        MouseEventKind::Down(MouseButton::Left),
        row - 1,
        CONTENT_GUTTER_COLS,
    );
    mouse(
        &mut app,
        MouseEventKind::Drag(MouseButton::Left),
        row,
        CONTENT_GUTTER_COLS + 4,
    );
    copy_mark(&mut app, row, CONTENT_GUTTER_COLS + 4);
    let first_copy = ClipboardSeam::copied().pop().expect("the release copied");
    let anchor_before = app.transcript_selection.expect("a mark is open").anchor;
    let texts_before: Vec<String> = marked_cards(&mut app, 60, 24)
        .into_iter()
        .map(|(_, text)| text)
        .collect();
    assert!(!texts_before.is_empty(), "the drag left a visible mark");

    // A new card lands at the tail, which is what a streaming round does to the window.
    app.push_log(LogKind::User, "item-19".to_string());
    let mark_after = marked_cards(&mut app, 60, 24);
    let selection = app
        .transcript_selection
        .expect("an append must not drop the mark");
    assert_eq!(
        selection.anchor, anchor_before,
        "the anchor still names the same card and line"
    );
    let texts_after: Vec<String> = mark_after.into_iter().map(|(_, text)| text).collect();
    assert_eq!(
        texts_after, texts_before,
        "the growing tail may neither drop the mark nor move it onto other cards"
    );
    assert!(
        texts_after.iter().any(|text| text.starts_with("item-18")),
        "the card the reader pressed is still one of them: {texts_after:?}"
    );

    mouse_held(
        &mut app,
        MouseEventKind::Down(MouseButton::Right),
        row,
        2,
        KeyModifiers::NONE,
    );
    assert_eq!(
        ClipboardSeam::copied().last().map(String::as_str),
        Some(first_copy.as_str()),
        "the copy still reads what the reader picked"
    );
}

/// A card that leaves the transcript for good takes its mark with it, and the neighbour
/// that slides into its slot is never mistaken for the picked text.
#[tokio::test]
async fn trimming_the_selected_card_clears_the_mark_and_a_neighbour_keeps_its_own() {
    use crossterm::event::{MouseButton, MouseEventKind};

    let root = TempRoot::new("selection_trim");
    let mut app = fixture_app(root.path()).await;
    raw_single_line_cards(&mut app, &["item-01", "item-02", "item-03", "item-04"]);
    let before = draw_rows(&mut app, 60, 24);
    let first = before
        .iter()
        .position(|line| line.trim_start().starts_with("item-01"))
        .expect("the oldest card is on screen");
    assert!(
        before[first + 1].trim_start().starts_with("item-02"),
        "one raw line per card: {before:?}"
    );

    let _clipboard_turn = ClipboardSeam::arm();
    mouse(
        &mut app,
        MouseEventKind::Down(MouseButton::Left),
        first,
        CONTENT_GUTTER_COLS,
    );
    mouse(
        &mut app,
        MouseEventKind::Drag(MouseButton::Left),
        first + 1,
        CONTENT_GUTTER_COLS + 7,
    );
    copy_mark(&mut app, first + 1, CONTENT_GUTTER_COLS + 7);
    assert_eq!(
        app.transcript_selection
            .expect("a mark is open")
            .anchor
            .cell_id,
        app.logs[0].cell_id,
        "the anchor is booked against the oldest card"
    );

    app.pop_oldest_log_entry();
    assert!(
        app.transcript_selection.is_none(),
        "the card is gone, so the mark goes rather than re-pointing"
    );

    // A mark on the second card survives that same trim, on its own text.
    raw_single_line_cards(&mut app, &["item-01", "item-02", "item-03", "item-04"]);
    let before = draw_rows(&mut app, 60, 24);
    let second = before
        .iter()
        .position(|line| line.trim_start().starts_with("item-02"))
        .expect("the second card is on screen");
    mouse(
        &mut app,
        MouseEventKind::Down(MouseButton::Left),
        second,
        CONTENT_GUTTER_COLS,
    );
    mouse(
        &mut app,
        MouseEventKind::Drag(MouseButton::Left),
        second,
        CONTENT_GUTTER_COLS + 7,
    );
    copy_mark(&mut app, second, CONTENT_GUTTER_COLS + 7);
    let picked = ClipboardSeam::copied()
        .pop()
        .expect("the drag copied its own card");
    assert_eq!(picked, "item-02");

    app.pop_oldest_log_entry();
    let selection = app
        .transcript_selection
        .expect("a trim of a different card keeps the mark");
    assert_eq!(
        selection.anchor.cell_id, app.logs[0].cell_id,
        "the picked card is now the oldest, and still the same card"
    );
    let marked = marked_cards(&mut app, 60, 24);
    assert!(
        marked.iter().any(|(_, text)| text == "item-02"),
        "the mark followed the card into its new row: {marked:?}"
    );
    mouse_held(
        &mut app,
        MouseEventKind::Down(MouseButton::Right),
        marked[0].0,
        2,
        KeyModifiers::NONE,
    );
    assert_eq!(
        ClipboardSeam::copied().last().map(String::as_str),
        Some("item-02"),
        "and copies the text it was put on, not the neighbour that took its row"
    );
}

/// Shift+click is codex's extend gesture: the anchor the reader pressed stays, the free
/// end moves, and the click never feeds the double or triple click counter.
#[tokio::test]
async fn a_shift_click_moves_the_free_end_and_leaves_the_anchor_put_down() {
    use crossterm::event::{MouseButton, MouseEventKind};

    let root = TempRoot::new("selection_shift");
    let mut app = fixture_app(root.path()).await;
    let cards: Vec<String> = (1..=16).map(|n| format!("item-{n:02}")).collect();
    raw_single_line_cards(&mut app, &cards);
    let before = draw_rows(&mut app, 60, 24);
    let band = banded_card_rows(&before, app.transcript_mouse_region);
    assert!(
        band.len() >= 6,
        "the gesture needs six card rows inside the band: {band:?}"
    );
    // A row with room both above and below it inside the band: only the band answers to
    // the pointer, so a row outside it is not a gesture at all.
    let row = band[2].0;
    assert_eq!(
        (band[3].0, band[4].0),
        (row + 1, row + 2),
        "one raw line per card keeps the rows next to each other: {band:?}"
    );

    // The card's text starts one gutter in from the frame's left edge.
    let base = CONTENT_GUTTER_COLS;
    let _clipboard_turn = ClipboardSeam::arm();
    // Press and drag a short way, so a range is open to extend.
    mouse(&mut app, MouseEventKind::Down(MouseButton::Left), row, base);
    mouse(
        &mut app,
        MouseEventKind::Drag(MouseButton::Left),
        row,
        base + 3,
    );
    copy_mark(&mut app, row, base + 3);
    let short = ClipboardSeam::copied().pop().expect("the drag copied");
    let anchor_before = app.transcript_selection.expect("a mark is open").anchor;
    assert_eq!(short, "ite", "three columns of one line: {short:?}");

    mouse_held(
        &mut app,
        MouseEventKind::Down(MouseButton::Left),
        row + 2,
        base + 5,
        KeyModifiers::SHIFT,
    );
    assert_eq!(
        app.pointer_click_count, 0,
        "a shift+click is not a click toward a double click"
    );
    mouse_held(
        &mut app,
        MouseEventKind::Up(MouseButton::Left),
        row + 2,
        base + 5,
        KeyModifiers::SHIFT,
    );
    right_click(&mut app, row + 2, base + 5);

    let selection = app.transcript_selection.expect("still the same range");
    assert_eq!(selection.anchor, anchor_before, "the anchor stayed put");
    assert_ne!(selection.head, anchor_before, "the free end moved");
    let landed = before[row + 2].trim();
    let landed_card = app
        .logs
        .iter()
        .find(|entry| entry.text == landed)
        .expect("the card the shift landed on");
    assert_eq!(
        selection.head.cell_id, landed_card.cell_id,
        "and the free end is booked against the card it landed on"
    );
    let tail: String = before[row + 2]
        .chars()
        .skip(usize::from(base))
        .take(5)
        .collect();
    let expected = format!(
        "{}\n{}\n{}",
        before[row].trim(),
        before[row + 1].trim(),
        tail.trim_end()
    );
    assert_eq!(
        ClipboardSeam::copied().last().map(String::as_str),
        Some(expected.as_str()),
        "the copy runs from the anchor to the new end"
    );

    // Shifting to the other side of the anchor flips the range instead of emptying it.
    mouse_held(
        &mut app,
        MouseEventKind::Down(MouseButton::Left),
        row - 1,
        base + 4,
        KeyModifiers::SHIFT,
    );
    mouse_held(
        &mut app,
        MouseEventKind::Up(MouseButton::Left),
        row - 1,
        base + 4,
        KeyModifiers::SHIFT,
    );
    right_click(&mut app, row - 1, base + 4);
    let copied = ClipboardSeam::copied().pop().expect("the copy arrived");
    let backwards: String = before[row - 1]
        .chars()
        .skip(usize::from(base) + 4)
        .collect();
    assert_eq!(
        copied,
        backwards.trim_end(),
        "a backwards shift reads the range the other way"
    );
    assert_eq!(
        app.transcript_selection.expect("still open").anchor,
        anchor_before,
        "and even then the anchor is where it was pressed"
    );
}

/// On a row carrying a tab, a shift+click and a double click both count columns the way
/// the frame drew them: the tab carries the line to its next eight-column stop, so a
/// pointer inside its padding is not inside the word that follows it.
#[tokio::test]
async fn shift_and_double_clicks_on_a_tab_row_answer_at_the_eight_column_stops() {
    use crossterm::event::{MouseButton, MouseEventKind};

    let root = TempRoot::new("selection_shift_tab");
    let mut app = fixture_app(root.path()).await;
    raw_single_line_cards(&mut app, &["gate\tvalue"]);
    let before = draw_rows(&mut app, 40, 12);
    let row = before
        .iter()
        .position(|line| line.trim_start().starts_with("gate"))
        .expect("the tab row is on screen");

    // The row starts one gutter in, so every column below is text-relative plus `base`.
    let base = CONTENT_GUTTER_COLS;
    let _clipboard_turn = ClipboardSeam::arm();
    // gate covers 0..4, the tab its padding 4..8, value sits at 8..13.
    mouse(&mut app, MouseEventKind::Down(MouseButton::Left), row, base);
    mouse(
        &mut app,
        MouseEventKind::Drag(MouseButton::Left),
        row,
        base + 3,
    );
    copy_mark(&mut app, row, base + 3);
    ClipboardSeam::drain();

    for (head, expect) in [
        (base + 6, "gate"),
        (base + 8, "gate"),
        (base + 9, "gate\tv"),
        (base + 13, "gate\tvalue"),
    ] {
        mouse_held(
            &mut app,
            MouseEventKind::Down(MouseButton::Left),
            row,
            head,
            KeyModifiers::SHIFT,
        );
        mouse_held(
            &mut app,
            MouseEventKind::Up(MouseButton::Left),
            row,
            head,
            KeyModifiers::SHIFT,
        );
        right_click(&mut app, row, head);
        assert_eq!(
            ClipboardSeam::copied().last().map(String::as_str),
            Some(expect),
            "a shift+click at column {head} cuts at the stop, not at the character count: {:?}",
            ClipboardSeam::copied()
        );
    }
    ClipboardSeam::drain();

    // A range that starts inside the padding drops the tab: the tab's own column is
    // before the anchor, so it never travels to the clipboard.
    mouse(
        &mut app,
        MouseEventKind::Down(MouseButton::Left),
        row,
        base + 6,
    );
    mouse(
        &mut app,
        MouseEventKind::Drag(MouseButton::Left),
        row,
        base + 7,
    );
    copy_mark(&mut app, row, base + 7);
    mouse_held(
        &mut app,
        MouseEventKind::Down(MouseButton::Left),
        row,
        base + 13,
        KeyModifiers::SHIFT,
    );
    mouse_held(
        &mut app,
        MouseEventKind::Up(MouseButton::Left),
        row,
        base + 13,
        KeyModifiers::SHIFT,
    );
    right_click(&mut app, row, base + 13);
    assert_eq!(
        ClipboardSeam::copied().last().map(String::as_str),
        Some("value"),
        "column 6 is the tab's padding, so the copy starts at v: {:?}",
        ClipboardSeam::copied()
    );
    ClipboardSeam::drain();

    // Two clicks on that padding take the word to their left, and the word anchor keeps
    // its own bound when a shift+click walks the free end into the next word.
    for _ in 0..2 {
        mouse(
            &mut app,
            MouseEventKind::Down(MouseButton::Left),
            row,
            base + 6,
        );
        copy_mark(&mut app, row, base + 6);
    }
    assert_eq!(
        ClipboardSeam::copied().last().map(String::as_str),
        Some("gate"),
        "the padding double click is between words and takes the left one: {:?}",
        ClipboardSeam::copied()
    );
    mouse_held(
        &mut app,
        MouseEventKind::Down(MouseButton::Left),
        row,
        base + 12,
        KeyModifiers::SHIFT,
    );
    mouse_held(
        &mut app,
        MouseEventKind::Up(MouseButton::Left),
        row,
        base + 12,
        KeyModifiers::SHIFT,
    );
    right_click(&mut app, row, base + 12);
    assert_eq!(
        ClipboardSeam::copied().last().map(String::as_str),
        Some("gate\tvalue"),
        "the free end snaps to the word it landed in, eight-column stops and all: {:?}",
        ClipboardSeam::copied()
    );
}

/// A mark is drawn by patching spans, never by rewrapping, so at any sampled width every
/// row still fits the frame with a selection open.
#[tokio::test]
async fn a_marked_transcript_stays_inside_the_frame_at_every_sampled_width() {
    use crossterm::event::{MouseButton, MouseEventKind};

    let root = TempRoot::new("selection_widths");
    let mut app = fixture_app(root.path()).await;
    let cards: Vec<String> = (1..=12).map(|n| format!("item-{n:02}")).collect();
    raw_single_line_cards(&mut app, &cards);
    let _clipboard_turn = ClipboardSeam::arm();

    for width in [20u16, 24, 40, 80, 120] {
        let height = 24u16;
        let before = draw_rows(&mut app, width, height);
        let band = banded_card_rows(&before, app.transcript_mouse_region);
        let row = band.last().expect("the band shows cards").0;
        assert!(
            row >= 1,
            "the drag needs a row above it at {width}: {band:?}"
        );
        // Press on the row above and drag down across the last card, from the first text
        // column to the last one the band actually holds at this width.
        let end_column = width.saturating_sub(CONTENT_GUTTER_COLS + 1);
        mouse(
            &mut app,
            MouseEventKind::Down(MouseButton::Left),
            row - 1,
            CONTENT_GUTTER_COLS,
        );
        mouse(
            &mut app,
            MouseEventKind::Drag(MouseButton::Left),
            row,
            end_column,
        );
        mouse(
            &mut app,
            MouseEventKind::Up(MouseButton::Left),
            row,
            end_column,
        );
        let rows = draw_rows(&mut app, width, height);
        assert!(
            rows.iter()
                .all(|line| line.chars().count() <= usize::from(width)),
            "no row may exceed the frame at {width} columns with a mark open"
        );
        let marks = marked_rows(&mut app, width, height);
        let selection = app.transcript_selection;
        assert!(
            marks.iter().any(|(_, text)| text.contains("item-")),
            "the mark is drawn at {width} columns: sel {selection:?} marked {marks:?}"
        );
        app.transcript_selection = None;
    }
}

/// What a press books is the card's identity, and a press that never moved is still a
/// click rather than a copy.
#[tokio::test]
async fn a_mark_is_booked_against_the_card_not_the_row_it_was_pressed_on() {
    use crossterm::event::{MouseButton, MouseEventKind};

    let root = TempRoot::new("selection_identity");
    let mut app = fixture_app(root.path()).await;
    raw_single_line_cards(&mut app, &["item-01", "item-02", "item-03"]);
    let before = draw_rows(&mut app, 60, 24);
    let row = before
        .iter()
        .position(|line| line.trim_start().starts_with("item-02"))
        .expect("the middle card is on screen");

    let _clipboard_turn = ClipboardSeam::arm();
    mouse(&mut app, MouseEventKind::Down(MouseButton::Left), row, 2);
    let selection = app.transcript_selection.expect("a press opens a mark");
    assert_eq!(
        selection.anchor.cell_id, app.logs[1].cell_id,
        "the anchor names the card, not a window row"
    );
    assert_eq!(
        selection.head.cell_id, app.logs[1].cell_id,
        "and so does the free end it started on"
    );
    assert_eq!(
        selection.unit,
        SelectionUnit::Character,
        "one click is a character pick"
    );

    mouse(&mut app, MouseEventKind::Up(MouseButton::Left), row, 2);
    assert!(
        ClipboardSeam::copied().is_empty(),
        "a press that never moved is a click, not a copy: {:?}",
        ClipboardSeam::copied()
    );
}

/// The composer projects tabs before drawing: a draft carrying a literal tab reaches the
/// next eight-column stop on the frame, exactly like the transcript's projection — and the
/// draft itself keeps the tab.
#[tokio::test]
async fn a_tab_in_the_draft_reaches_the_next_eight_column_stop_on_the_frame() {
    let root = TempRoot::new("composer_tab_stop");
    let mut app = fixture_app(root.path()).await;
    app.input = "gate\tvalue".to_string();
    app.input_cursor = app.input.len();
    let rows = draw_rows(&mut app, 80, 24);
    let draft_row = rows
        .iter()
        .find(|row| row.contains("gate") && row.contains("value"))
        .expect("the draft is on screen");
    assert!(
        draft_row.contains("gate    value"),
        "the tab pads columns 4..8 on the frame: {draft_row:?}"
    );

    // The projection is display-only: the draft and the view handed to the painter keep
    // the logical text, tab included, so copy and submit round-trip what the user typed.
    assert_eq!(app.input, "gate\tvalue", "the draft keeps its literal tab");
    let area = app.input_hit_area;
    let view = app.input_view(area.width.max(1), area.height.max(1));
    let joined = view
        .lines
        .iter()
        .flat_map(|line| line.spans.iter())
        .map(|span| span.content.as_ref())
        .collect::<String>();
    assert!(
        joined.contains("gate\tvalue"),
        "the view hands the composer logical text: {joined:?}"
    );
    assert!(
        !joined.contains("gate    value"),
        "and never a pre-projected copy: {joined:?}"
    );
}

/// Hit testing answers in the projected column space: clicking the first cell of a word
/// that sits behind a tab's padding lands the caret on that word, not on whatever the
/// one-column-tab arithmetic would have counted there.
#[tokio::test]
async fn a_click_on_a_tab_words_projected_column_lands_on_that_word() {
    use crossterm::event::{MouseButton, MouseEventKind};

    let root = TempRoot::new("composer_tab_hit");
    let mut app = fixture_app(root.path()).await;
    app.input = "gate\tvalue".to_string();
    app.input_cursor = 0;
    let _ = draw_rows(&mut app, 80, 24);
    let area = app.input_hit_area;

    // "gate" owns columns 0..4, the tab pads 4..8, "value" starts at column 8. The bytes
    // are g0 a1 t2 e3 \t4 v5 — a projected column 8 must give byte 5.
    mouse(
        &mut app,
        MouseEventKind::Down(MouseButton::Left),
        usize::from(area.y),
        area.x + 8,
    );
    assert_eq!(
        app.input_cursor, 5,
        "the click landed on the word the pointer was over"
    );

    // A column inside the tab's padding belongs to the tab, so the caret sits before it.
    mouse(
        &mut app,
        MouseEventKind::Down(MouseButton::Left),
        usize::from(area.y),
        area.x + 6,
    );
    assert_eq!(app.input_cursor, 4, "tab padding is the tab");
}

/// A tabbed draft that has to wrap breaks where the *projected* columns say it should. A
/// tab counted as one column gains three characters on the first row and splits the next
/// word mid-character, so this is the assertion that pins the wrap measurement to the same
/// eight-column stop the frame renders.
#[tokio::test]
async fn a_tabbed_draft_wraps_at_the_projected_columns_not_one_per_tab() {
    let root = TempRoot::new("composer_tab_wrap");
    let mut app = fixture_app(root.path()).await;
    app.input = "gate\tvalue and a tail that goes on".to_string();
    app.input_cursor = app.input.len();
    let rows = draw_rows(&mut app, 20, 24);
    let area = app.input_hit_area;
    let first = rows
        .get(usize::from(area.y))
        .expect("the composer row is on screen");
    assert!(
        first.contains("gate"),
        "the draft opens in the composer row: {first:?}"
    );
    let continuation = rows
        .get(usize::from(area.y) + 1)
        .expect("the wrapped draft has a second row");
    assert!(
        continuation.trim_start().starts_with("and a tail"),
        "the tab must cost columns 4..8, so the break falls before \"and\": {continuation:?}"
    );
}

/// Up/down in a multi-line draft with tabs keeps the *display* column: the caret returns
/// to the same visual cell, which under eight-column stops is not the character index the
/// old one-column-tab counting would have aimed at.
#[tokio::test]
async fn arrow_keys_in_a_tabbed_draft_hold_the_display_column_not_the_char_index() {
    let root = TempRoot::new("composer_vertical_tab");
    let mut app = fixture_app(root.path()).await;
    // Line 0: gate(0..4) tab(4..8) value(8..13). Line 1: hh(0..2) tab(2..8) target(8..14).
    app.input = "gate\tvalue\nhh\ttarget".to_string();
    let _ = draw_rows(&mut app, 80, 24);

    // Caret before the 't' of "target" (byte 14), i.e. display column 8 of line 1.
    app.input_cursor = 14;
    app.on_key(key(KeyCode::Up)).await.expect("up");
    assert_eq!(
        app.input_cursor, 5,
        "column 8 on line 0 is the 'v' of value; one-column tabs would have aimed at 3"
    );

    app.on_key(key(KeyCode::Down)).await.expect("down");
    assert_eq!(
        app.input_cursor, 14,
        "and the way back lands on the same visual cell"
    );
}

/// The composer must survive the same width sweep as the transcript: a draft mixing a
/// long sentence, fullwidth characters and tabs never puts a glyph outside the frame at
/// any sampled width, and the caret stays inside the visible band.
#[tokio::test]
async fn the_composer_stays_inside_the_frame_at_every_sampled_width() {
    let root = TempRoot::new("composer_widths");
    let mut app = fixture_app(root.path()).await;
    app.input = "gate\t你好 item-1 value\ttail\n中\tsecond line with a long stretch of filler text that must wrap cleanly at every sampled width".to_string();
    // Caret at the head so the first visible rows always carry the draft's opening.
    app.input_cursor = 0;

    for width in [20u16, 24, 40, 80, 120] {
        let height = 24u16;
        let rows = draw_rows(&mut app, width, height);
        assert!(
            rows.iter()
                .all(|row| row.chars().count() <= usize::from(width)),
            "no composer row may exceed the frame at {width} columns: {rows:?}"
        );
        assert!(
            rows.iter().any(|row| row.contains("gate")),
            "the draft head is still on screen at {width} columns"
        );

        let area = app.input_hit_area;
        assert!(
            area.width > 0 && area.height > 0,
            "the composer kept a text area at {width} columns"
        );
        let view = app.input_view(area.width.max(1), area.height.max(1));
        assert!(
            view.cursor_x < area.width && view.cursor_y < area.height,
            "the caret stays inside the visible band at {width} columns: {:?}",
            (view.cursor_x, view.cursor_y, area)
        );
    }
}

// ------------------------------------------------------------ composer pointer gestures

/// The rows the draft is painted on, out of a `marked_rows` sweep: a mark anywhere else on
/// the screen belongs to another region and must not be read as the composer's.
fn marked_draft_rows(app: &mut TuiApp, width: u16, height: u16) -> Vec<(usize, String)> {
    let area = app.input_hit_area;
    let top = usize::from(area.y);
    let bottom = (top + usize::from(area.height)).min(usize::from(height));
    marked_rows(app, width, height)
        .into_iter()
        .filter(|(row, _)| *row >= top && *row < bottom)
        .collect()
}

/// The text the draft band shows, top row first: the window the wheel and an edge drag move.
/// The prompt glyph and the gutter it reserves are trimmed, so a row reads as draft text.
fn draft_band_rows(app: &mut TuiApp, width: u16, height: u16) -> Vec<String> {
    let rows = draw_rows(app, width, height);
    let area = app.input_hit_area;
    let top = usize::from(area.y);
    let bottom = (top + usize::from(area.height)).min(rows.len());
    rows[top..bottom]
        .iter()
        .map(|row| {
            row.trim_start_matches(|cell| cell == ' ' || cell == '\u{203a}')
                .to_string()
        })
        .collect()
}

/// A prepared attachment, built the way the placeholder module's own fixtures are: the draft
/// carries the token text and the payload never leaves the test.
fn fixture_attachment(source: &str) -> crate::attachments::PreparedAttachment {
    crate::attachments::PreparedAttachment {
        source: source.to_string(),
        payload: wunder_server::schemas::AttachmentPayload {
            name: Some(source.to_string()),
            content: None,
            content_type: None,
            public_path: None,
        },
        kind: crate::attachments::AttachmentKind::Image,
        size_bytes: 1,
        detail: None,
    }
}

/// The mark a composer drag leaves is a style, never a rewrite; the keystroke after the
/// release replaces the marked run and the caret ends up past what it typed, which is the
/// rule that an edit continues from the far end of the pick.
#[tokio::test]
async fn a_drag_across_the_draft_marks_the_run_and_the_next_keystroke_replaces_it() {
    use crossterm::event::{MouseButton, MouseEventKind};

    let root = TempRoot::new("draft_drag_mark");
    let mut app = fixture_app(root.path()).await;
    let _clipboard_turn = ClipboardSeam::arm();
    app.input = "summarise the flaky gate".to_string();
    app.input_cursor = 0;
    let before = draw_rows(&mut app, 80, 24);
    let area = app.input_hit_area;
    let row = usize::from(area.y);

    mouse(
        &mut app,
        MouseEventKind::Down(MouseButton::Left),
        row,
        area.x + 10,
    );
    mouse(
        &mut app,
        MouseEventKind::Drag(MouseButton::Left),
        row,
        area.x + 16,
    );
    assert_eq!(
        app.input_selection_range(),
        Some((10, 16)),
        "columns 10..16 of an ASCII draft are the same bytes"
    );

    let marked = draw_rows(&mut app, 80, 24);
    assert_eq!(marked, before, "highlighting may not move a character");
    let marks = marked_draft_rows(&mut app, 80, 24);
    assert_eq!(marks.len(), 1, "one draft row carries the mark: {marks:?}");
    assert!(marks[0].1.contains("summarise"), "{marks:?}");

    // The release ends the gesture and copies what it picked, the way the transcript does.
    copy_mark(&mut app, row, area.x + 16);
    assert_eq!(
        ClipboardSeam::copied(),
        vec!["the fl".to_string()],
        "the release copies the marked run"
    );
    assert!(
        app.has_input_selection(),
        "and the mark stays until an edit retires it"
    );

    app.on_key(key(KeyCode::Char('x')))
        .await
        .expect("type over the mark");
    assert_eq!(app.input, "summarise xaky gate", "the run is replaced");
    assert_eq!(
        app.input_cursor, 11,
        "the caret lands after the replacement"
    );
    assert!(!app.has_input_selection());
    assert!(
        marked_draft_rows(&mut app, 80, 24).is_empty(),
        "and the frame stops marking it"
    );
}

/// Backspace and Delete take a marked run whole instead of eating one character of it.
#[tokio::test]
async fn backspace_and_delete_on_a_marked_run_remove_the_whole_selection() {
    let root = TempRoot::new("draft_delete_mark");
    let mut app = fixture_app(root.path()).await;
    let _clipboard_turn = ClipboardSeam::arm();
    app.input = "summarise the flaky gate".to_string();
    app.input_cursor = 0;
    let _ = draw_rows(&mut app, 80, 24);
    let area = app.input_hit_area;
    let row = usize::from(area.y);

    let drag = |app: &mut TuiApp, from: u16, to: u16| {
        use crossterm::event::{MouseButton as MB, MouseEventKind as MK};
        mouse(app, MK::Down(MB::Left), row, area.x + from);
        mouse(app, MK::Drag(MB::Left), row, area.x + to);
    };

    drag(&mut app, 10, 16);
    assert_eq!(app.input_selection_range(), Some((10, 16)));
    app.on_key(key(KeyCode::Backspace))
        .await
        .expect("backspace over the mark");
    assert_eq!(app.input, "summarise aky gate");
    assert_eq!(app.input_cursor, 10, "the caret parks at the run's start");
    assert!(!app.has_input_selection());

    // A fresh draft, drawn again so the pointer answers against the wrap it will see.
    app.input = "summarise the flaky gate".to_string();
    app.input_cursor = 0;
    let _ = draw_rows(&mut app, 80, 24);

    drag(&mut app, 13, 19);
    assert_eq!(app.input_selection_range(), Some((13, 19)));
    app.on_key(key(KeyCode::Delete))
        .await
        .expect("delete over the mark");
    assert_eq!(app.input, "summarise the gate");
    assert_eq!(app.input_cursor, 13);
    assert!(marked_draft_rows(&mut app, 80, 24).is_empty());
}

/// An arrow key collapses the mark and keeps the caret where the drag left it: the gesture
/// is over, the position is not.
#[tokio::test]
async fn an_arrow_key_after_a_drag_drops_the_mark_and_keeps_the_caret() {
    use crossterm::event::{MouseButton, MouseEventKind};

    let root = TempRoot::new("draft_mark_motion");
    let mut app = fixture_app(root.path()).await;
    let _clipboard_turn = ClipboardSeam::arm();
    app.input = "summarise the flaky gate".to_string();
    app.input_cursor = 0;
    let _ = draw_rows(&mut app, 80, 24);
    let area = app.input_hit_area;
    let row = usize::from(area.y);

    mouse(
        &mut app,
        MouseEventKind::Down(MouseButton::Left),
        row,
        area.x + 10,
    );
    mouse(
        &mut app,
        MouseEventKind::Drag(MouseButton::Left),
        row,
        area.x + 16,
    );
    assert_eq!(app.input_cursor, 16);
    assert!(app.has_input_selection());

    app.on_key(key(KeyCode::Left)).await.expect("left");
    assert_eq!(app.input_cursor, 15, "the caret moves from the drag's end");
    assert!(
        !app.has_input_selection(),
        "and the mark it was carrying is dropped"
    );
    assert!(marked_draft_rows(&mut app, 80, 24).is_empty());

    mouse(
        &mut app,
        MouseEventKind::Down(MouseButton::Left),
        row,
        area.x + 4,
    );
    mouse(
        &mut app,
        MouseEventKind::Drag(MouseButton::Left),
        row,
        area.x + 8,
    );
    app.on_key(key(KeyCode::Right)).await.expect("right");
    assert_eq!(app.input_cursor, 9, "the same for the other direction");
    assert!(!app.has_input_selection());
}

/// Two clicks take the word, three take the whole logical line, and the columns that carry
/// them are the projected ones: a tab pads to its eight-column stop, and a click inside that
/// padding belongs to the character before it. A click past the row's last character is on
/// padding, so repeating it stays an insert point instead of turning into a pick.
#[tokio::test]
async fn a_double_click_in_the_draft_takes_the_word_and_a_triple_the_logical_line() {
    use crossterm::event::{MouseButton, MouseEventKind};

    let root = TempRoot::new("draft_click_select");
    let mut app = fixture_app(root.path()).await;
    let _clipboard_turn = ClipboardSeam::arm();
    // gate 0..4, tab 4..8, 中 8..10, tab 10..16, value 16..21, space, item-2 22..28.
    app.input = "gate\t中\tvalue item-2".to_string();
    app.input_cursor = 0;
    let _ = draw_rows(&mut app, 80, 24);
    let area = app.input_hit_area;
    let row = usize::from(area.y);

    let clicks = |app: &mut TuiApp, times: u8, column: u16| {
        use crossterm::event::{MouseButton as MB, MouseEventKind as MK};
        for _ in 0..times {
            mouse(app, MK::Down(MB::Left), row, area.x + column);
            mouse(app, MK::Up(MB::Left), row, area.x + column);
        }
    };

    // The fullwidth character, hit on one of its own columns.
    clicks(&mut app, 2, 9);
    right_click(&mut app, row, area.x + 9);
    assert_eq!(
        app.input_selection_range(),
        Some((5, 8)),
        "the one-character word 中 is the three bytes it occupies"
    );
    assert_eq!(
        ClipboardSeam::copied()
            .last()
            .map(String::as_str)
            .expect("a word pick copies on release"),
        "中"
    );

    // The second tab's padding belongs to the character before it: the same word again.
    ClipboardSeam::drain();
    clicks(&mut app, 2, 12);
    assert_eq!(app.input_selection_range(), Some((5, 8)));

    // The word that sits behind the padding, and then the whole line.
    clicks(&mut app, 2, 17);
    assert_eq!(app.input_selection_range(), Some((9, 14)), "value");
    clicks(&mut app, 3, 17);
    assert_eq!(
        app.input_selection_range(),
        Some((0, 21)),
        "three clicks take the logical line, not the wrap row"
    );

    // Padding past the last character is not text: three clicks there still just place the
    // caret, and nothing is marked.
    clicks(&mut app, 3, 30);
    assert_eq!(
        app.input_cursor, 21,
        "the caret sits at the end of the draft"
    );
    assert!(
        !app.has_input_selection(),
        "and a click on trailing padding never selects"
    );

    // A logical line means "up to the hard newline": the middle row of a three-line draft.
    app.input = "item-1\nitem-2\nitem-3".to_string();
    app.input_cursor = 0;
    let _ = draw_rows(&mut app, 80, 24);
    let area = app.input_hit_area;
    let second = usize::from(area.y) + 1;
    for _ in 0..3 {
        mouse(
            &mut app,
            MouseEventKind::Down(MouseButton::Left),
            second,
            area.x + 2,
        );
        copy_mark(&mut app, second, area.x + 2);
    }
    assert_eq!(
        app.input_selection_range(),
        Some((7, 13)),
        "the second logical line only"
    );
    assert_eq!(
        ClipboardSeam::copied().last().map(String::as_str),
        Some("item-2"),
        "and it copies that line"
    );
}

/// The wheel over the draft scrolls the draft, not the caret: the character the caret points
/// at stays the one it points at, and the transcript is untouched. Any caret motion hands the
/// band back to auto-follow.
#[tokio::test]
async fn the_wheel_over_the_draft_scrolls_it_without_moving_the_caret() {
    use crossterm::event::MouseEventKind;

    let root = TempRoot::new("draft_wheel");
    let mut app = fixture_app(root.path()).await;
    let _clipboard_turn = ClipboardSeam::arm();
    let _ = draw_rows(&mut app, 80, 24);
    let band = 8usize;
    let lines = (1..=(band + 2))
        .map(|index| format!("item-{index}"))
        .collect::<Vec<_>>();
    app.input = lines.join("\n");
    app.input_cursor = 0;
    let _ = draw_rows(&mut app, 80, 24);
    let area = app.input_hit_area;
    let transcript_offset = app.transcript_offset_from_bottom;

    let before = draft_band_rows(&mut app, 80, 24);
    assert_eq!(
        before.first().map(String::as_str),
        Some("item-1"),
        "the band opens on the draft's first row: {before:?}"
    );

    mouse(
        &mut app,
        MouseEventKind::ScrollDown,
        usize::from(area.y) + 1,
        area.x + 2,
    );
    let travelled = lines.len() - band;
    assert_eq!(
        app.input_scroll,
        Some(travelled.min(3)),
        "one notch is three rows, clamped to the draft's own travel"
    );
    let after = draft_band_rows(&mut app, 80, 24);
    assert_ne!(after, before, "the content moved under the band: {after:?}");
    assert_eq!(
        after.first().map(String::as_str),
        lines.get(3.min(travelled)).map(String::as_str),
        "and it advanced to the row the offset names"
    );
    assert_eq!(
        app.input_cursor, 0,
        "the caret never left the first character"
    );
    assert!(
        app.input.starts_with("item-1"),
        "so the text it points at is still the draft's opening"
    );
    assert_eq!(
        app.transcript_offset_from_bottom, transcript_offset,
        "and the wheel over the draft did not scroll the transcript"
    );

    // A caret motion is the reader asking to see the caret: the band follows it again.
    app.on_key(key(KeyCode::Right)).await.expect("right");
    assert_eq!(app.input_scroll, None, "the manual offset is released");
    let followed = draft_band_rows(&mut app, 80, 24);
    assert_eq!(
        followed.first().map(String::as_str),
        Some("item-1"),
        "and the band is back on the caret's row: {followed:?}"
    );
}

/// A drag that runs off the top or bottom of the band keeps extending: the draft advances one
/// row per event and the mark grows by exactly that row, then stops at the draft's end.
#[tokio::test]
async fn a_drag_past_the_draft_band_edge_extends_the_mark_one_row_at_a_time() {
    use crossterm::event::{MouseButton, MouseEventKind};

    let root = TempRoot::new("draft_edge_drag");
    let mut app = fixture_app(root.path()).await;
    let _clipboard_turn = ClipboardSeam::arm();
    let _ = draw_rows(&mut app, 80, 24);
    let band = 8usize;
    let lines = (1..=(band + 2))
        .map(|index| format!("item-{index}"))
        .collect::<Vec<_>>();
    app.input = lines.join("\n");
    app.input_cursor = 0;
    let _ = draw_rows(&mut app, 80, 24);
    let area = app.input_hit_area;
    // Every row is six characters plus a newline, so one row is seven bytes.
    let row_start = |row: usize| 7 * row + 2;

    // Anchor on the band's last visible row, then drag one row below it.
    let last = usize::from(area.y) + band - 1;
    mouse(
        &mut app,
        MouseEventKind::Down(MouseButton::Left),
        last,
        area.x + 2,
    );
    assert_eq!(app.input_cursor, row_start(band - 1));
    let anchor = app.input_cursor;

    mouse(
        &mut app,
        MouseEventKind::Drag(MouseButton::Left),
        last + 1,
        area.x + 2,
    );
    assert_eq!(
        app.input_scroll,
        Some(1),
        "the draft advanced exactly one row"
    );
    assert_eq!(
        app.input_selection_range(),
        Some((anchor, row_start(band))),
        "and the mark grew by exactly the row that came into view"
    );

    mouse(
        &mut app,
        MouseEventKind::Drag(MouseButton::Left),
        last + 1,
        area.x + 2,
    );
    assert_eq!(app.input_scroll, Some(2), "one more row, one more event");
    assert_eq!(
        app.input_selection_range(),
        Some((anchor, row_start(band + 1)))
    );

    // The draft is out of rows to show: the gesture stops growing instead of racing away.
    mouse(
        &mut app,
        MouseEventKind::Drag(MouseButton::Left),
        last + 1,
        area.x + 2,
    );
    assert_eq!(app.input_scroll, Some(2), "no travel left below the band");
    assert_eq!(
        app.input_selection_range(),
        Some((anchor, row_start(band + 1)))
    );

    // Now the other edge: anchor on the band's first visible row and drag above it.
    app.input_selection = None;
    app.input_cursor = 0;
    mouse(
        &mut app,
        MouseEventKind::Down(MouseButton::Left),
        usize::from(area.y),
        area.x + 2,
    );
    let anchor = app.input_cursor;
    assert_eq!(
        anchor,
        row_start(2),
        "the anchor is the row the band opens on"
    );

    mouse(
        &mut app,
        MouseEventKind::Drag(MouseButton::Left),
        usize::from(area.y) - 1,
        area.x + 2,
    );
    assert_eq!(app.input_scroll, Some(1), "the draft went back one row");
    assert_eq!(app.input_selection_range(), Some((row_start(1), anchor)));

    mouse(
        &mut app,
        MouseEventKind::Drag(MouseButton::Left),
        usize::from(area.y) - 1,
        area.x + 2,
    );
    assert_eq!(app.input_scroll, Some(0), "to the top of the draft");
    assert_eq!(app.input_selection_range(), Some((row_start(0), anchor)));

    mouse(
        &mut app,
        MouseEventKind::Drag(MouseButton::Left),
        usize::from(area.y) - 1,
        area.x + 2,
    );
    assert_eq!(app.input_scroll, Some(0), "and no further");

    let marks = marked_draft_rows(&mut app, 80, 24);
    assert!(
        !marks.is_empty(),
        "a run that spans the band is visible on the frame"
    );
    copy_mark(&mut app, usize::from(area.y), area.x + 2);
    let copied = ClipboardSeam::copied()
        .last()
        .cloned()
        .expect("the release copies the grown run");
    assert_eq!(copied.lines().count(), 3, "{copied:?}");
    assert!(copied.contains("item-2"), "{copied:?}");
}

/// The right button copies what is marked in either region and reaches for the clipboard only
/// when nothing is: the transcript's rule, now the draft's too.
#[tokio::test]
async fn a_right_click_copies_a_marked_draft_run_and_pastes_when_there_is_none() {
    use crossterm::event::{MouseButton, MouseEventKind};

    let root = TempRoot::new("draft_right_click");
    let mut app = fixture_app(root.path()).await;
    let _clipboard_turn = ClipboardSeam::arm();
    app.input = "summarise the flaky gate".to_string();
    app.input_cursor = 0;
    let _ = draw_rows(&mut app, 80, 24);
    let area = app.input_hit_area;
    let row = usize::from(area.y);

    mouse(
        &mut app,
        MouseEventKind::Down(MouseButton::Left),
        row,
        area.x + 10,
    );
    mouse(
        &mut app,
        MouseEventKind::Drag(MouseButton::Left),
        row,
        area.x + 16,
    );
    mouse(
        &mut app,
        MouseEventKind::Up(MouseButton::Left),
        row,
        area.x + 16,
    );
    ClipboardSeam::drain();

    app.focus_area = FocusArea::Transcript;
    mouse(
        &mut app,
        MouseEventKind::Down(MouseButton::Right),
        row,
        area.x + 12,
    );
    assert_eq!(
        ClipboardSeam::copied(),
        vec!["the fl".to_string()],
        "the marked run goes to the clipboard"
    );
    assert_eq!(
        app.focus_area,
        FocusArea::Transcript,
        "and copying is not a focus change"
    );

    // A plain click leaves no run, so the button keeps its old job, which is paste. The
    // system read is production's own path; what a test can pin is that no mark was copied.
    // Somewhere else along the row: a second click on the same cell would be a double click.
    mouse(
        &mut app,
        MouseEventKind::Down(MouseButton::Left),
        row,
        area.x + 20,
    );
    assert!(
        !app.has_input_selection(),
        "a single click marks nothing, wherever it lands"
    );
    ClipboardSeam::drain();
    app.focus_area = FocusArea::Transcript;
    mouse(
        &mut app,
        MouseEventKind::Down(MouseButton::Right),
        row,
        area.x + 20,
    );
    assert!(
        ClipboardSeam::copied().is_empty(),
        "with nothing marked the right button does not copy"
    );
    assert!(
        matches!(app.focus_area, FocusArea::Input),
        "and it falls through to the paste path"
    );
}

/// A draft replaced wholesale is not the text a gesture was made on. Every rewrite path
/// retires the mark rather than re-pointing it at bytes that name different words now.
#[tokio::test]
async fn a_rewritten_draft_retires_the_mark_instead_of_pointing_at_the_wrong_bytes() {
    let root = TempRoot::new("draft_rewrite_drops_mark");
    let mut app = fixture_app(root.path()).await;
    let _clipboard_turn = ClipboardSeam::arm();

    // Each draft has to be drawn before the pointer answers against its wrap, and the band
    // can move a row when a counter appears above it, so the area is read after every draw.
    let mark = |app: &mut TuiApp, draft: &str| {
        use crossterm::event::{MouseButton as MB, MouseEventKind as MK};
        app.input = draft.to_string();
        app.input_cursor = 0;
        let _ = draw_rows(app, 80, 24);
        let area = app.input_hit_area;
        let row = usize::from(area.y);
        mouse(app, MK::Down(MB::Left), row, area.x + 2);
        mouse(app, MK::Drag(MB::Left), row, area.x + 9);
        assert!(app.has_input_selection(), "the gesture marked a run first");
    };

    // Esc drops the draft.
    mark(&mut app, "summarise the flaky gate");
    assert!(app.clear_input_draft());
    assert!(!app.has_input_selection(), "a cleared draft keeps no mark");

    // A history step replaces it.
    app.history = vec!["older draft of the gate".to_string()];
    mark(&mut app, "summarise the flaky gate");
    app.history_up();
    assert_eq!(app.input, "older draft of the gate");
    assert!(!app.has_input_selection(), "a stepped draft keeps no mark");

    // Walking back down replaces it again.
    mark(&mut app, "summarise the flaky gate");
    app.history_down();
    assert!(!app.has_input_selection(), "and so does the way back");

    // Prefilling from a card is a foreign draft.
    mark(&mut app, "summarise the flaky gate");
    let user_card = app
        .logs
        .iter()
        .position(|entry| entry.kind == LogKind::User)
        .expect("the fixture has a user card");
    app.transcript_selected = Some(user_card);
    assert!(app.prefill_selected_user_message());
    assert!(
        !app.has_input_selection(),
        "a prefilled draft keeps no mark"
    );

    // Relabelling attachment placeholders rewrites the draft under the mark.
    app.pending_attachments = vec![
        fixture_attachment("gate.png"),
        fixture_attachment("item-2.png"),
    ];
    mark(&mut app, "[Image #1] [Image #2] tail");
    app.input = "[Image #1] tail".to_string();
    app.sync_attachment_placeholders();
    assert_eq!(
        app.pending_attachments.len(),
        1,
        "the placeholder that vanished retired its attachment"
    );
    assert!(
        !app.has_input_selection(),
        "and the relabel dropped the mark"
    );
    app.pending_attachments.clear();

    // Enter submits: the draft is taken away, so the mark goes with it. A whitespace-only
    // draft never reaches the engine, so the assertion stays about the draft.
    mark(&mut app, "         ");
    app.on_key(key(KeyCode::Enter)).await.expect("enter");
    assert!(app.input.is_empty(), "the draft was submitted away");
    assert!(
        !app.has_input_selection() && app.input_scroll.is_none(),
        "and the gesture went with it"
    );
}

/// The mark has to survive the width sweep the rest of the frame is held to: at every sampled
/// width a selected draft stays inside the band, moves no character, and keeps the caret in
/// the rows the reader can see.
#[tokio::test]
async fn a_marked_draft_stays_inside_the_frame_at_every_sampled_width() {
    use crossterm::event::{MouseButton, MouseEventKind};

    let root = TempRoot::new("marked_draft_widths");
    let mut app = fixture_app(root.path()).await;
    let _clipboard_turn = ClipboardSeam::arm();
    for width in [20u16, 24, 40, 80, 120] {
        let height = 24u16;
        app.input = "gate\t你好 item-1 value\ttail\n中\tsecond line with a long stretch of filler text that must wrap cleanly at every sampled width".to_string();
        app.input_cursor = 0;
        app.input_selection = None;
        app.input_scroll = None;
        let before = draw_rows(&mut app, width, height);
        assert!(
            before.iter().any(|row| row.contains("gate")),
            "the unmarked frame opens on the draft's own text at {width} columns: {before:?}"
        );
        let area = app.input_hit_area;
        assert!(
            area.width > 0 && area.height > 0,
            "the composer kept a text area at {width} columns"
        );

        // The last row the band shows *and* the draft fills: a short draft at a wide frame
        // leaves rows below it that no pointer can answer on.
        let band = usize::from(area.height.max(1));
        let rows = app.input_hit_lines.len().max(1);
        let last_row = usize::from(area.y) + band.min(rows) - 1;
        mouse(
            &mut app,
            MouseEventKind::Down(MouseButton::Left),
            usize::from(area.y),
            area.x + 2,
        );
        mouse(
            &mut app,
            MouseEventKind::Drag(MouseButton::Left),
            last_row,
            area.x + area.width.saturating_sub(2),
        );
        assert!(
            app.has_input_selection(),
            "a drag across the band marks a run at {width} columns: caret {}, band {band}, rows {rows}, last_row {last_row}, gesture {:?}",
            app.input_cursor,
            app.input_selection,
        );

        let marked = draw_rows(&mut app, width, height);
        assert!(
            marked
                .iter()
                .all(|row| row.chars().count() <= usize::from(width)),
            "no composer row may exceed the frame at {width} columns: {marked:?}"
        );
        let marks = marked_draft_rows(&mut app, width, height);
        assert!(
            !marks.is_empty(),
            "and the mark is on the draft band at {width} columns"
        );

        // The mark is a style and nothing else: with the same caret in the same window, the
        // frame the mark was taken off has to read exactly like the one it was put on.
        app.clear_input_selection();
        let unmarked = draw_rows(&mut app, width, height);
        assert_eq!(
            marked, unmarked,
            "the mark may not move a character at {width} columns"
        );

        let view = app.input_view(area.width.max(1), area.height.max(1));
        assert!(
            view.cursor_x < area.width && view.cursor_y < area.height,
            "the caret stays inside the visible band at {width} columns: {:?}",
            (view.cursor_x, view.cursor_y, area)
        );
    }
}

// ------------------------------------------------------------ the composer gap

/// The row the gap band occupies, trimmed: `None` when the band painted nothing, which is
/// also the only case in which it may ask for a row of its own.
fn gap_text(app: &mut TuiApp, width: u16, height: u16) -> Option<String> {
    let rows = draw_rows(app, width, height);
    let area = app.gap_hit_area();
    if area.is_empty() {
        return None;
    }
    Some(rows[usize::from(area.y)].trim().to_string())
}

/// While the reader is parked on older rows, content arriving at the tail owns its own
/// space: the visible window must stay on the same rows instead of sliding toward the tail
/// one row per appended line.
#[tokio::test]
async fn a_scrolled_up_transcript_keeps_its_rows_while_the_tail_grows() {
    let root = TempRoot::new("scroll_stable");
    let mut app = fixture_app(root.path()).await;
    let cards = (1..=60)
        .map(|index| format!("item-{index:02}"))
        .collect::<Vec<_>>();
    raw_single_line_cards(&mut app, &cards);
    let _ = draw_rows(&mut app, 80, 24);
    app.scroll_transcript_up(8);
    let before = draw_rows(&mut app, 80, 24);
    let visible_before = before
        .iter()
        .filter(|row| row.contains("item-"))
        .cloned()
        .collect::<Vec<_>>();
    assert!(!visible_before.is_empty(), "the scrolled window shows rows");
    assert!(
        !visible_before.iter().any(|row| row.contains("item-60")),
        "the reader is away from the tail: {visible_before:?}"
    );

    for index in 61..=68 {
        app.push_log(LogKind::Assistant, format!("item-{index:02}"));
    }
    let after = draw_rows(&mut app, 80, 24);
    let visible_after = after
        .iter()
        .filter(|row| row.contains("item-"))
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(
        visible_after, visible_before,
        "new tail rows must not pull the scrolled window toward them"
    );

    if let Some(entry) = app.logs.last_mut() {
        entry.text.push_str("\nstreamed line one\nstreamed line two");
    }
    app.invalidate_transcript_metrics();
    let streamed = draw_rows(&mut app, 80, 24);
    let visible_streamed = streamed
        .iter()
        .filter(|row| row.contains("item-"))
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(
        visible_streamed, visible_before,
        "lines streamed into the tail card must leave the scrolled window where it was"
    );
}

/// Take the reader off the tail for real: anchor the tail count on a frame the reader
/// actually saw at the bottom, scroll away, then let the tail gain rows behind them.
fn detach_from_tail(app: &mut TuiApp, rows: usize) {
    let _ = draw_rows(app, 80, 24);
    app.scroll_transcript_up(4);
    assert!(
        !app.is_at_transcript_tail(),
        "the transcript can scroll at this size"
    );
    for index in 0..rows {
        app.push_log(
            LogKind::Assistant,
            format!("item-{index} gate value stays on one row"),
        );
    }
}

/// Away from the tail the band counts the rows it gained; back at the tail it is gone.
#[tokio::test]
async fn the_gap_counts_the_rows_the_tail_gained_while_the_reader_was_away() {
    let root = TempRoot::new("gap_unseen");
    let mut app = fixture_app(root.path()).await;
    // One frame at the tail anchors the baseline, and shows the band is absent there.
    assert_eq!(
        gap_text(&mut app, 80, 24),
        None,
        "a following reader gets no band"
    );

    app.scroll_transcript_up(4);
    assert!(
        !app.is_at_transcript_tail(),
        "the transcript can scroll at this size"
    );
    let before = app.total_transcript_lines();
    for index in 0..3 {
        app.push_log(
            LogKind::Assistant,
            format!("item-{index} gate value stays on one row"),
        );
    }
    let gained = app.total_transcript_lines().saturating_sub(before);
    assert!(gained > 0, "the tail really did gain rows");

    let text = gap_text(&mut app, 80, 24).expect("the band shows once the tail is away");
    assert!(
        text.contains(&gained.to_string()),
        "the band names the {gained} rows it gained: {text:?}"
    );
    assert!(text.contains("new") && text.contains("Esc"), "{text:?}");

    // Returning to the tail clears the count and the band with it, at any count. The
    // count is spent when the tail has actually been painted, not on the scroll itself.
    app.scroll_transcript_to_bottom();
    assert_eq!(
        gap_text(&mut app, 80, 24),
        None,
        "nothing to return to means no band"
    );
    assert_eq!(app.unseen_tail_lines, 0, "the count is spent at the tail");
}

/// The reading control paints in a row the frame always reserves: it comes and goes
/// without the composer growing and without the transcript losing a row to it.
#[tokio::test]
async fn the_gap_control_never_changes_the_frame_geometry() {
    let root = TempRoot::new("gap_geometry");
    let mut app = fixture_app(root.path()).await;
    let _ = draw_rows(&mut app, 80, 24);
    let at_tail = (
        app.transcript_mouse_region.height,
        app.composer_height(80, 24),
    );
    assert_eq!(
        gap_text(&mut app, 80, 24),
        None,
        "nothing to say at the tail"
    );
    assert!(
        app.gap_hit_area().is_empty(),
        "a control that is not painted owns no rectangle"
    );

    detach_from_tail(&mut app, 3);
    let text = gap_text(&mut app, 80, 24).expect("the control is up away from the tail");
    assert!(text.contains("new"), "{text:?}");
    assert_eq!(
        (
            app.transcript_mouse_region.height,
            app.composer_height(80, 24)
        ),
        at_tail,
        "the row was already reserved, so nothing moved"
    );
}

/// A mark does not hide the reading control, in either region: a mark outlives the gesture
/// that made it, so tying the control to "nothing is marked" left the reader without a way
/// back to the tail after any click on a card. Only the Ctrl+T view, a modal or a search
/// editor owns the row.
#[tokio::test]
async fn a_mark_leaves_the_gap_control_alone() {
    use crossterm::event::{MouseButton, MouseEventKind};

    let root = TempRoot::new("gap_hidden");
    let mut app = fixture_app(root.path()).await;
    detach_from_tail(&mut app, 3);
    assert!(
        gap_text(&mut app, 80, 24).is_some(),
        "the band is up before the marks arrive"
    );

    // A drag over the transcript marks rows and stays marked without a release.
    let before = draw_rows(&mut app, 80, 24);
    let start = before
        .iter()
        .position(|row| row.contains("cargo test -p demo"))
        .expect("the command card is on screen");
    mouse(&mut app, MouseEventKind::Down(MouseButton::Left), start, 2);
    mouse(
        &mut app,
        MouseEventKind::Drag(MouseButton::Left),
        start + 1,
        20,
    );
    assert!(
        app.transcript_selection.is_some(),
        "the transcript carries a mark"
    );
    assert!(
        gap_text(&mut app, 80, 24).is_some(),
        "the control still offers the way back"
    );

    // The composer's own mark is a different region's mark, and the row is still the
    // reader's to press.
    app.input = "summarise the flaky gate".to_string();
    app.input_cursor = 0;
    let _ = draw_rows(&mut app, 80, 24);
    let area = app.input_hit_area;
    mouse(
        &mut app,
        MouseEventKind::Down(MouseButton::Left),
        usize::from(area.y),
        area.x + 1,
    );
    mouse(
        &mut app,
        MouseEventKind::Drag(MouseButton::Left),
        usize::from(area.y),
        area.x + 8,
    );
    assert!(app.has_input_selection(), "the draft carries a mark");
    assert!(
        gap_text(&mut app, 80, 24).is_some(),
        "a marked draft leaves the control up as well"
    );

    // Ctrl+T and any modal surface own the screen, so the control is decided away even
    // though those frames never reach the composer's own band.
    app.input_selection = None;
    app.on_key(ctrl(KeyCode::Char('t')))
        .await
        .expect("open the transcript view");
    assert!(app.transcript_view_open(), "the full-transcript view is up");
    assert!(
        app.composer_gap_line(80, false).is_none(),
        "the view owns the frame"
    );
    app.on_key(ctrl(KeyCode::Char('t')))
        .await
        .expect("close the transcript view");
    app.shortcuts_visible = true;
    assert!(
        app.composer_gap_line(80, false).is_none(),
        "a modal owns the frame"
    );
    app.shortcuts_visible = false;
    assert!(
        app.composer_gap_line(80, false).is_some(),
        "and it comes back when nothing owns it"
    );
}

/// Away from the tail, Esc is the key the control names, so it does what the control does.
/// The draft keeps its own meaning: a press with something typed and already at the tail
/// still clears it.
#[tokio::test]
async fn esc_returns_to_the_tail_before_it_touches_the_draft() {
    let root = TempRoot::new("gap_esc");
    let mut app = fixture_app(root.path()).await;
    let _ = draw_rows(&mut app, 80, 24);
    detach_from_tail(&mut app, 3);
    assert!(!app.is_at_transcript_tail(), "the reader left the tail");

    app.input = "half a thought".to_string();
    app.on_key(key(KeyCode::Esc))
        .await
        .expect("esc away from the tail");
    assert!(
        app.is_at_transcript_tail(),
        "esc returned to the latest row first"
    );
    assert_eq!(
        app.input, "half a thought",
        "and it did not throw the draft away on the way"
    );

    app.on_key(key(KeyCode::Esc))
        .await
        .expect("esc at the tail");
    assert!(app.input.is_empty(), "the second press clears the draft");
}

/// A round can run for minutes, so the reader scrolls away to read what it already wrote —
/// and that is exactly when the control is on screen promising Esc. A promise wins over the
/// interrupt: the jump costs nothing, while interrupting the round discards work. The
/// interrupt is one press further, on the tail, where the running line names it again.
#[tokio::test]
async fn esc_away_from_a_running_tail_returns_to_latest_instead_of_interrupting() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    let root = TempRoot::new("gap_esc_running");
    let mut app = fixture_app(root.path()).await;
    let session = app.session_id.clone();
    app.busy = true;
    app.active_stream_sessions.insert(session.clone());
    detach_from_tail(&mut app, 3);
    let esc = || KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
    let logs_before = app.logs.len();

    app.on_key(esc()).await.expect("esc away from the tail");
    assert!(
        app.is_at_transcript_tail(),
        "esc is the jump the control promised"
    );
    assert!(app.busy, "the round keeps running");
    assert_eq!(
        app.logs.len(),
        logs_before,
        "and nothing was written about an interrupt"
    );

    app.on_key(esc()).await.expect("esc at the tail");
    assert_eq!(
        app.logs.len(),
        logs_before + 1,
        "the press at the tail is the interrupt again"
    );
    assert!(
        app.logs[logs_before]
            .text
            .contains("no cancellable round found"),
        "{}",
        app.logs[logs_before].text
    );
}

/// The transcript column and the draft share one left edge: a card's bullet and the
/// composer's prompt start at the same column, and neither touches the frame.
#[tokio::test]
async fn the_transcript_and_the_draft_share_one_left_edge() {
    let root = TempRoot::new("gutter_alignment");
    let mut app = fixture_app(root.path()).await;
    let rows = draw_rows(&mut app, 80, 24);
    let gutter = usize::from(CONTENT_GUTTER_COLS);
    let card = rows
        .iter()
        .position(|row| row.trim_start().starts_with('•'))
        .expect("a card is on screen");
    let prompt = rows
        .iter()
        .position(|row| row.trim_start().starts_with('›'))
        .expect("the draft is on screen");
    assert_eq!(
        rows[card].find('•'),
        Some(gutter),
        "the bullet sits one gutter in: {:?}",
        rows[card]
    );
    assert_eq!(
        rows[prompt].find('›'),
        Some(gutter),
        "and so does the prompt: {:?}",
        rows[prompt]
    );
    // One blank row keeps the last card off the composer band.
    assert!(
        rows[prompt - 1].trim().is_empty(),
        "the band gets a row of its own: {rows:?}"
    );
}

#[tokio::test]
async fn a_click_on_the_gap_control_follows_the_tail_again() {
    use crossterm::event::{MouseButton, MouseEventKind};

    let root = TempRoot::new("gap_click");
    let mut app = fixture_app(root.path()).await;
    detach_from_tail(&mut app, 3);
    let _ = draw_rows(&mut app, 80, 24);

    let area = app.gap_hit_area();
    assert!(
        !area.is_empty() && area.height == 1,
        "the band owns one row"
    );
    let centre = area.x + area.width / 2;
    mouse(&mut app, MouseEventKind::Moved, usize::from(area.y), centre);
    let hovered = draw_rows(&mut app, 80, 24);
    assert!(
        marked_rows(&mut app, 80, 24)
            .iter()
            .any(|(row, _)| *row == usize::from(area.y)),
        "a pointer on the band is a state the reader can see: {hovered:?}"
    );

    mouse(
        &mut app,
        MouseEventKind::Down(MouseButton::Left),
        usize::from(area.y),
        centre,
    );
    assert!(app.gap_pressed, "the press is the control's own");
    assert!(
        app.transcript_selected.is_none(),
        "a press on the band is not a pick on a card"
    );
    mouse(
        &mut app,
        MouseEventKind::Up(MouseButton::Left),
        usize::from(area.y),
        centre,
    );
    assert!(!app.gap_pressed, "and the release leaves no button held");
    assert!(app.is_at_transcript_tail(), "the release follows the tail");
    assert_eq!(app.unseen_tail_lines, 0);
    assert_eq!(
        gap_text(&mut app, 80, 24),
        None,
        "the band is gone from the frame that answered"
    );
}

/// A hidden control paints no rectangle, so the row it would have used keeps answering
/// the region that actually owns it — here the draft under it.
#[tokio::test]
async fn a_hidden_band_leaves_its_row_to_the_draft_under_it() {
    use crossterm::event::{MouseButton, MouseEventKind};

    let root = TempRoot::new("gap_passthrough");
    let mut app = fixture_app(root.path()).await;
    app.input = "summarise the flaky gate".to_string();
    app.input_cursor = 0;
    let _ = draw_rows(&mut app, 80, 24);
    assert!(
        app.gap_hit_area().is_empty(),
        "the band is hidden while the tail is visible"
    );

    let area = app.input_hit_area;
    mouse(
        &mut app,
        MouseEventKind::Down(MouseButton::Left),
        usize::from(area.y),
        area.x + 6,
    );
    assert_eq!(
        app.input_cursor, 6,
        "the click reached the draft instead of being eaten by an invisible control"
    );
}

/// A copy answers in the band for a moment, then gives the row back. One release still
/// writes the clipboard exactly once, and its content is untouched by the feedback.
#[tokio::test]
async fn a_copy_shows_its_count_in_the_band_then_yields_the_row() {
    use crossterm::event::{MouseButton, MouseEventKind};

    let root = TempRoot::new("gap_copy_feedback");
    let mut app = fixture_app(root.path()).await;
    let _clipboard_turn = ClipboardSeam::arm();
    let before = draw_rows(&mut app, 80, 24);
    let start = before
        .iter()
        .position(|row| row.contains("cargo test -p demo"))
        .expect("the command card is on screen");

    mouse(&mut app, MouseEventKind::Down(MouseButton::Left), start, 2);
    mouse(
        &mut app,
        MouseEventKind::Drag(MouseButton::Left),
        start + 1,
        40,
    );
    copy_mark(&mut app, start + 1, 40);
    let copied = ClipboardSeam::copied();
    assert_eq!(copied.len(), 1, "one release writes once: {copied:?}");
    let characters = copied[0].chars().count();

    let text = gap_text(&mut app, 80, 24).expect("the copy answers in the band");
    assert!(
        text.contains(&characters.to_string()) && text.contains("Copied"),
        "the band carries the count it copied: {text:?}"
    );

    // The mark is still up, so the control cannot show; expire the result and the row is
    // simply not there.
    app.copy_feedback
        .as_mut()
        .expect("a live copy result")
        .expires_at = Some(Instant::now());
    assert_eq!(
        gap_text(&mut app, 80, 24),
        None,
        "an expired result leaves nothing behind"
    );

    // Clear the mark, leave the tail and let it gain rows: the spent copy result yields
    // the row back to the reading control.
    app.transcript_selection = None;
    app.scroll_transcript_up(4);
    app.push_log(
        LogKind::Assistant,
        "item-9 gate value stays on one row".to_string(),
    );
    let text = gap_text(&mut app, 80, 24).expect("the control takes the row back");
    assert!(text.contains("new"), "{text:?}");
    assert!(
        !text.contains("Copied"),
        "the copy result is spent, not queued: {text:?}"
    );
}

/// A failed write reports through the same transient band, never as a transcript error:
/// one gesture can attempt several copies, and an error log per attempt floods the
/// scrollback with red lines.
#[tokio::test]
async fn a_failed_copy_reports_in_the_band_not_the_transcript() {
    use crossterm::event::{MouseButton, MouseEventKind};

    fn fail_write(_: &str) -> anyhow::Result<()> {
        Err(anyhow::anyhow!("clipboard is busy"))
    }

    let root = TempRoot::new("gap_copy_failed");
    let mut app = fixture_app(root.path()).await;
    let _clipboard_turn = ClipboardSeam::arm();
    *CLIPBOARD_WRITER
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(fail_write);
    let before = draw_rows(&mut app, 80, 24);
    let start = before
        .iter()
        .position(|row| row.contains("cargo test -p demo"))
        .expect("the command card is on screen");

    mouse(&mut app, MouseEventKind::Down(MouseButton::Left), start, 2);
    mouse(
        &mut app,
        MouseEventKind::Drag(MouseButton::Left),
        start + 1,
        40,
    );
    copy_mark(&mut app, start + 1, 40);

    let text = gap_text(&mut app, 80, 24).expect("the failure answers in the band");
    assert!(
        text.contains("Clipboard copy failed"),
        "the band carries the failure: {text:?}"
    );
    let rows = draw_rows(&mut app, 80, 24);
    let mentions = rows
        .iter()
        .filter(|row| row.contains("Clipboard copy failed"))
        .count();
    assert_eq!(
        mentions, 1,
        "the failure never reaches the transcript: {rows:?}"
    );
}

/// An empty draft plus a detached tail is a request to come back, not a send.
#[tokio::test]
async fn an_empty_enter_from_a_detached_tail_returns_to_latest() {
    let root = TempRoot::new("gap_enter");
    let mut app = fixture_app(root.path()).await;
    detach_from_tail(&mut app, 3);
    let entries = app.logs.len();

    app.on_key(key(KeyCode::Enter)).await.expect("enter");
    assert!(
        app.is_at_transcript_tail(),
        "the empty press follows the tail"
    );
    assert_eq!(app.logs.len(), entries, "and sends nothing");
    assert!(app.input.is_empty());

    // A draft with text in it still submits, tail or not.
    app.scroll_transcript_up(4);
    app.input = "gate".to_string();
    app.input_cursor = app.input.len();
    app.on_key(key(KeyCode::Enter))
        .await
        .expect("submit a real draft");
    assert!(app.input.is_empty(), "the draft went out");
    assert_eq!(app.logs.len(), entries + 1, "one entry per send");
}

/// The band never costs the draft its rows and never exceeds the columns it was given.
#[tokio::test]
async fn the_gap_band_stays_inside_the_frame_at_every_sampled_width() {
    let root = TempRoot::new("gap_widths");
    for width in [20u16, 24, 40, 80, 120] {
        let height = 24u16;
        let mut app = fixture_app(root.path()).await;
        detach_from_tail(&mut app, 4);
        let rows = draw_rows(&mut app, width, height);
        let area = app.gap_hit_area();
        assert!(
            !area.is_empty(),
            "the band is up at {width} columns: {rows:?}"
        );
        assert_eq!(area.height, 1, "one row, never a wrapped second one");
        assert!(
            area.x + area.width <= width && area.y + 1 <= height,
            "the band stays inside the frame at {width} columns: {area:?}"
        );
        assert!(
            rows.iter()
                .all(|row| row.chars().count() <= usize::from(width)),
            "no row may exceed the frame at {width} columns: {rows:?}"
        );
        assert!(
            app.input_hit_area.height >= 1,
            "the draft keeps a row of its own at {width} columns: {:?}",
            app.input_hit_area
        );
        let text = rows[usize::from(area.y)].trim();
        assert!(
            !text.is_empty() && UnicodeWidthStr::width(text) <= usize::from(width),
            "the band's own text fits at {width} columns: {text:?}"
        );
    }
}

/// What the band says and when it says it is decided by text and by the mark of a
/// rectangle. The resting row stays uncoloured; the hover borrows the same selection
/// surface every other mark uses, and without colour that degrades to reversed video.
#[tokio::test]
async fn the_gap_carries_its_state_without_color() {
    use crossterm::event::MouseEventKind;
    use ratatui::style::Modifier;

    let root = TempRoot::new("gap_colorless");
    let mut app = fixture_app(root.path()).await;
    detach_from_tail(&mut app, 3);
    assert!(
        app.unseen_tail_lines == 0,
        "the count only lands on a frame the reader was shown"
    );

    let line = app
        .composer_gap_line(80, false)
        .expect("the control is decided by state alone");
    // The control wears the theme accent so it reads as something to press rather than as
    // dim prose, and the accent is exactly the style the theme degrades to weight-only on a
    // colourless terminal — the label alone still says what the row does.
    let style = line.spans[0].style;
    let accent = crate::tui::theme::accent_text();
    assert_eq!(style.fg, accent.fg, "the control is painted in the accent");
    assert_eq!(style.add_modifier, accent.add_modifier);

    let plain = draw_rows(&mut app, 80, 24);
    let area = app.gap_hit_area();
    let row = usize::from(area.y);

    // The hover state wears the shared selection surface, so the band reads the same way
    // every other mark on this frame reads; without colour it degrades to reversed video.
    let patch = crate::tui::theme::selection_mark().add_modifier(Modifier::BOLD);
    assert!(
        crate::tui::theme::carries_selection_mark(
            patch.bg.unwrap_or(ratatui::style::Color::Reset),
            patch.add_modifier
        ),
        "the hover patch is the selection mark, not an unrelated colour: {patch:?}"
    );
    mouse(&mut app, MouseEventKind::Moved, row, area.x + 1);
    let hovered = draw_rows(&mut app, 80, 24);
    assert_eq!(
        plain[row], hovered[row],
        "hover may not move a character of the band's text"
    );
    assert!(
        marked_rows(&mut app, 80, 24)
            .iter()
            .any(|(marked_row, text)| *marked_row == row && text.contains("new")),
        "a pointer inside the band marks its own row"
    );

    // The rectangle is the whole rule: leave it and the same row reads as unmarked again.
    mouse(&mut app, MouseEventKind::Moved, row + 1, area.x + 1);
    let elsewhere = marked_rows(&mut app, 80, 24);
    assert!(
        !elsewhere.iter().any(|(marked_row, _)| *marked_row == row),
        "a pointer off the band leaves it unmarked: {elsewhere:?}"
    );
}

// --------------------------------------------------------- transcript search
//
// The search editor is entered from the transcript focus with `/`, its scan advances one
// bounded step per frame, and its row in the composer gap reports the query and the counts.
// The helpers below drive exactly that: every keystroke is followed by a real frame, because
// the frame is the only thing that moves the scan forward.

use super::transcript_search::SearchProgress;
use super::transcript_search::SEARCH_MATCH_CAP;

/// Open the search the way the reader does: take the transcript focus, then press `/`.
async fn open_search(app: &mut TuiApp) {
    app.focus_area = FocusArea::Transcript;
    app.on_key(key(KeyCode::Char('/')))
        .await
        .expect("`/` opens the transcript search");
    assert!(app.transcript_search.editing, "the search editor is up");
}

/// One query character at a time, each followed by a frame: the count the band shows after a
/// keystroke is the count that frame's bounded scan collected.
async fn type_query(app: &mut TuiApp, text: &str, width: u16, height: u16) {
    for ch in text.chars() {
        app.on_key(key(KeyCode::Char(ch)))
            .await
            .expect("a query character");
        let _ = draw_rows(app, width, height);
    }
}

/// Type a query one key at a time *without* drawing: the scan then stands where the test
/// leaves it, so the bounded steps can be counted instead of guessed at.
async fn write_query(app: &mut TuiApp, text: &str) {
    for ch in text.chars() {
        app.on_key(key(KeyCode::Char(ch)))
            .await
            .expect("a query character");
    }
}

/// Press `/` while the transcript holds the keyboard, and Esc out again: the slash must not
/// become draft text, and the reading position the reader parked on must come back.
#[tokio::test]
async fn slash_opens_the_search_and_escape_restores_the_reading_position() {
    let root = TempRoot::new("search_enter");
    let mut app = fixture_app(root.path()).await;
    detach_from_tail(&mut app, 4);
    app.scroll_transcript_to_top();
    let origin = app.transcript_offset_from_bottom;
    assert!(origin > 0, "the reader is parked away from the tail");

    open_search(&mut app).await;
    assert!(
        app.input.is_empty(),
        "the slash did not fall into the draft"
    );
    assert_eq!(
        app.transcript_search.origin_offset, origin,
        "the origin is the scroll from the tail the reader left"
    );

    type_query(&mut app, "item-3", 80, 24).await;
    assert_eq!(app.transcript_search.query, "item-3");
    assert!(
        app.input.is_empty(),
        "a typed query never reaches the draft: {:?}",
        app.input
    );
    assert_eq!(
        app.transcript_search.matches.len(),
        1,
        "one card carries the query"
    );

    app.on_key(key(KeyCode::Enter))
        .await
        .expect("step to the hit");
    assert_eq!(app.transcript_search.current, Some(0));
    assert!(
        app.is_at_transcript_tail(),
        "the newest card's line is on screen at the tail"
    );
    assert_ne!(
        app.transcript_offset_from_bottom, origin,
        "the jump really did move the window"
    );

    app.on_key(key(KeyCode::Esc))
        .await
        .expect("leave the search");
    assert!(
        !app.transcript_search.editing,
        "the editor is closed and the keys are the composer's again"
    );
    assert_eq!(
        app.transcript_offset_from_bottom, origin,
        "Esc hands the reading position back"
    );
    assert!(app.transcript_search.query.is_empty(), "nothing is left");
}

/// The count narrows as the query grows; Enter walks the hits and wraps at either end,
/// Shift+Enter walks back, and a query edit drops the accepted hit rather than keeping it.
#[tokio::test]
async fn the_query_narrows_the_hits_and_enter_walks_them_in_a_circle() {
    let root = TempRoot::new("search_walk");
    let mut app = fixture_app(root.path()).await;
    raw_single_line_cards(
        &mut app,
        &[
            "gate item-1 value",
            "gate item-12 value",
            "gate item-2 value",
            "no hit here",
        ],
    );
    let _ = draw_rows(&mut app, 80, 24);
    open_search(&mut app).await;

    type_query(&mut app, "item", 80, 24).await;
    assert_eq!(
        app.transcript_search.matches.len(),
        3,
        "four cards, three of them holding the query"
    );

    for expected in [1usize, 2, 3, 1] {
        app.on_key(key(KeyCode::Enter))
            .await
            .expect("step to the next hit");
        assert_eq!(
            app.transcript_search.current,
            Some(expected - 1),
            "Enter walks forward and wraps at the end"
        );
    }
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT))
        .await
        .expect("step back");
    assert_eq!(
        app.transcript_search.current,
        Some(2),
        "Shift+Enter steps back and wraps at the start"
    );

    // A longer query narrows the list, and the hit the reader stood on goes with it.
    type_query(&mut app, "-1", 80, 24).await;
    assert_eq!(
        app.transcript_search.matches.len(),
        2,
        "the query reached two cards"
    );
    assert_eq!(
        app.transcript_search.current, None,
        "a refined query has no accepted hit yet"
    );
    type_query(&mut app, "2", 80, 24).await;
    assert_eq!(
        app.transcript_search.matches.len(),
        1,
        "one card still carries the longer query"
    );

    // Backspace widens it again rather than only ever shrinking the text.
    app.on_key(key(KeyCode::Backspace))
        .await
        .expect("one character off the query");
    let _ = draw_rows(&mut app, 80, 24);
    assert_eq!(
        app.transcript_search.matches.len(),
        2,
        "the shortened query collects its hits again"
    );
}

/// Stepping to a hit scrolls its line into the band the reader sees: the row is absent from
/// the frame before the step and present after it.
#[tokio::test]
async fn stepping_to_a_hit_brings_its_line_onto_the_screen() {
    let root = TempRoot::new("search_jump");
    let mut app = fixture_app(root.path()).await;
    detach_from_tail(&mut app, 8);
    app.scroll_transcript_to_top();
    let before = draw_rows(&mut app, 80, 24);
    assert!(
        !before.iter().any(|row| row.contains("item-7")),
        "the newest card is off screen while the reader is at the top: {before:?}"
    );

    open_search(&mut app).await;
    type_query(&mut app, "item-7", 80, 24).await;
    assert_eq!(app.transcript_search.matches.len(), 1);

    app.on_key(key(KeyCode::Enter))
        .await
        .expect("step to the hit");
    let after = draw_rows(&mut app, 80, 24);
    assert!(
        after.iter().any(|row| row.contains("item-7")),
        "the hit's line is in the frame after the step: {after:?}"
    );
}

/// A search editor owns the gap row: the reading control steps aside for it, and the row
/// reports without answering a pointer as a button would.
#[tokio::test]
async fn the_reading_control_gives_the_band_row_to_the_search_editor() {
    use crossterm::event::MouseButton;
    use crossterm::event::MouseEventKind;

    let root = TempRoot::new("search_gap");
    let mut app = fixture_app(root.path()).await;
    detach_from_tail(&mut app, 3);
    let text = gap_text(&mut app, 80, 24).expect("the control is up away from the tail");
    assert!(
        text.contains("new"),
        "the reading control owns the row: {text}"
    );

    open_search(&mut app).await;
    assert!(
        app.gap_search_editing(),
        "the gap asks the search editor, not a constant"
    );
    let text = gap_text(&mut app, 80, 24).expect("the band keeps its row for the query");
    assert!(
        text.contains("0/0"),
        "an empty query reports that nothing has been collected yet: {text}"
    );
    assert!(
        !text.contains("new") && !text.contains("latest"),
        "the reading control is hidden while a search owns the keyboard: {text}"
    );

    let area = app.gap_hit_area();
    mouse(
        &mut app,
        MouseEventKind::Moved,
        usize::from(area.y),
        area.x + 1,
    );
    assert!(
        !app.gap_hovered(area),
        "a reporting row carries no hover state: {area:?}"
    );
    mouse(
        &mut app,
        MouseEventKind::Down(MouseButton::Left),
        usize::from(area.y),
        area.x + 1,
    );
    mouse(
        &mut app,
        MouseEventKind::Up(MouseButton::Left),
        usize::from(area.y),
        area.x + 1,
    );
    assert!(
        !app.is_at_transcript_tail(),
        "and a press there did not send the reader to the tail"
    );
    assert!(
        app.transcript_search.editing,
        "the editor still owns the keyboard"
    );
}

/// The hit list stops at its ceiling and tells the reader so: the scan is finished, the count
/// it collected is the count it kept, and the band writes it as a floor.
#[tokio::test]
async fn the_hit_list_stops_at_its_ceiling_and_shows_it_as_a_floor() {
    let root = TempRoot::new("search_cap");
    let cards: Vec<String> = (0..(SEARCH_MATCH_CAP + 20))
        .map(|index| format!("item-{index} gate value"))
        .collect();
    let mut app = fixture_app(root.path()).await;
    raw_single_line_cards(&mut app, cards.as_slice());
    app.set_transcript_viewport(80, 24);
    open_search(&mut app).await;
    write_query(&mut app, "gate").await;

    // No real time and no frame guessing: the scan is stepped until it says it is through.
    loop {
        match app.advance_transcript_search(usize::MAX) {
            SearchProgress::Done => break,
            SearchProgress::More => continue,
            SearchProgress::Idle => panic!("the search closed itself mid-scan"),
        }
    }
    assert_eq!(
        app.transcript_search.matches.len(),
        SEARCH_MATCH_CAP,
        "the ceiling is the whole list, not a hint"
    );
    assert!(
        app.transcript_search.has_more,
        "the scan stopped early, which is exactly what the flag is for"
    );

    // The row is asked for directly: a frame here would hand the head of a 220-card
    // transcript to scrollback, and the addressable document is what the list covers.
    let line = app
        .composer_gap_line(80, false)
        .expect("the search row is up");
    let text = line
        .spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect::<String>();
    assert!(
        text.contains(&format!("{SEARCH_MATCH_CAP}+")),
        "the band reports the count as a floor: {text}"
    );
    assert!(
        !text.contains(&format!("{SEARCH_MATCH_CAP}/")),
        "never a count that reads as exact: {text}"
    );
}

/// One frame eats a bounded piece of the document, and the bounded frames together collect
/// exactly what a single unbounded pass collects.
#[tokio::test]
async fn one_frame_scans_a_bounded_piece_and_the_frames_together_scan_the_document() {
    let root = TempRoot::new("search_frames");
    let cards: Vec<String> = (0..60)
        .map(|index| format!("item-{index} gate value"))
        .collect();

    // One pass over the whole document, as the reference list.
    let mut once = fixture_app(root.path()).await;
    raw_single_line_cards(&mut once, cards.as_slice());
    once.set_transcript_viewport(80, 24);
    open_search(&mut once).await;
    write_query(&mut once, "gate").await;
    assert_eq!(
        once.advance_transcript_search(usize::MAX),
        SearchProgress::Done,
        "an unbounded budget reads the document in one step"
    );
    let reference = once.transcript_search.matches.clone();
    assert_eq!(reference.len(), 60, "one hit per card");
    drop(once);

    // The same document, one small budget at a time.
    let mut stepped = fixture_app(root.path()).await;
    raw_single_line_cards(&mut stepped, cards.as_slice());
    stepped.set_transcript_viewport(80, 24);
    open_search(&mut stepped).await;
    write_query(&mut stepped, "gate").await;

    assert_eq!(
        stepped.advance_transcript_search(64),
        SearchProgress::More,
        "a bounded frame hands the document back unfinished"
    );
    let first_frame = stepped.transcript_search.matches.len();
    assert!(
        first_frame > 0 && first_frame < reference.len(),
        "the frame collected something but not everything: {first_frame}"
    );
    assert!(
        !stepped.transcript_search.scan_done,
        "and it left the cursor inside the document"
    );

    let mut frames = 1usize;
    loop {
        match stepped.advance_transcript_search(64) {
            SearchProgress::Done => break,
            SearchProgress::More => frames += 1,
            SearchProgress::Idle => panic!("the search closed itself mid-scan"),
        }
    }
    assert!(
        frames > 2,
        "the same document took {frames} bounded frames, never one"
    );
    assert_eq!(
        stepped.transcript_search.matches, reference,
        "frame by frame must equal one pass, in the same order"
    );
}

/// A scan is retired when the document it read moved — an append or a trim — and is kept when
/// only the window moved. Scroll position is not document identity.
#[tokio::test]
async fn a_moved_document_rescans_and_a_moved_window_does_not() {
    let root = TempRoot::new("search_stale");
    let cards: Vec<String> = (0..30)
        .map(|index| format!("item-{index} gate value"))
        .collect();
    let mut app = fixture_app(root.path()).await;
    raw_single_line_cards(&mut app, cards.as_slice());
    app.set_transcript_viewport(80, 24);
    open_search(&mut app).await;
    write_query(&mut app, "gate").await;
    assert_eq!(
        app.advance_transcript_search(usize::MAX),
        SearchProgress::Done
    );
    let hits = app.transcript_search.matches.len();
    assert_eq!(hits, 30);

    // A scroll moves the window, not the document: the finished scan stands, and a frame with
    // a one-byte budget proves there is nothing left to read rather than a restart.
    let revision = app.transcript_render_revision;
    app.scroll_transcript_up(1);
    assert!(
        !app.is_at_transcript_tail(),
        "the window really did move off the tail"
    );
    assert_eq!(
        app.transcript_render_revision, revision,
        "a scroll is not a document change"
    );
    assert_eq!(
        app.advance_transcript_search(1),
        SearchProgress::Done,
        "a finished scan is not run again by a scroll"
    );
    assert_eq!(app.transcript_search.matches.len(), hits);

    // An append is a document change: the list restarts and reads the new card.
    app.push_log(LogKind::User, "gate item-30 value".to_string());
    assert_ne!(
        app.transcript_render_revision, revision,
        "an append bumps the document revision"
    );
    assert_eq!(
        app.advance_transcript_search(1),
        SearchProgress::More,
        "the scan starts over, so one byte is not the whole document"
    );
    assert!(
        app.transcript_search.matches.len() < hits + 1,
        "nothing stale is left from the previous pass: {}",
        app.transcript_search.matches.len()
    );
    loop {
        match app.advance_transcript_search(usize::MAX) {
            SearchProgress::Done => break,
            SearchProgress::More => continue,
            SearchProgress::Idle => panic!("the search closed itself mid-scan"),
        }
    }
    assert_eq!(
        app.transcript_search.matches.len(),
        hits + 1,
        "the appended card is collected"
    );

    // A trim is one too: the hit that named the trimmed card has no text left to name.
    app.pop_oldest_log_entry();
    loop {
        match app.advance_transcript_search(usize::MAX) {
            SearchProgress::Done => break,
            SearchProgress::More => continue,
            SearchProgress::Idle => panic!("the search closed itself mid-scan"),
        }
    }
    assert_eq!(
        app.transcript_search.matches.len(),
        hits,
        "the trimmed card's hit went with it"
    );
}

/// The row carries the query and its place in the hits at every sampled width: it sheds the
/// query's tail before it sheds the row, never spills past the frame, and never takes the
/// draft's last row.
#[tokio::test]
async fn the_search_row_carries_the_query_and_the_counts_at_every_sampled_width() {
    let root = TempRoot::new("search_widths");
    let mut app = fixture_app(root.path()).await;
    raw_single_line_cards(
        &mut app,
        &[
            "gate item-1 value",
            "gate item-2 value",
            "a plain card with no query in it",
        ],
    );
    let _ = draw_rows(&mut app, 80, 24);
    open_search(&mut app).await;

    // Nothing typed yet, at the narrowest sampled frame: still one row, still readable.
    let text = gap_text(&mut app, 20, 24).expect("the row is up with an empty query");
    assert!(
        text.contains("0/0"),
        "an empty query reports no hits rather than nothing: {text}"
    );

    type_query(&mut app, "gate item", 20, 24).await;
    assert_eq!(app.transcript_search.matches.len(), 2);
    for width in [20u16, 24, 40, 80, 120] {
        let rows = draw_rows(&mut app, width, 24);
        let area = app.gap_hit_area();
        assert!(!area.is_empty(), "the search row is up at {width} columns");
        assert_eq!(area.height, 1, "one row, never a wrapped second one");
        assert!(
            area.x + area.width <= width && area.y + 1 <= 24,
            "the row stays inside the frame at {width} columns: {area:?}"
        );
        assert!(
            rows.iter()
                .all(|row| row.chars().count() <= usize::from(width)),
            "no row may exceed the frame at {width} columns: {rows:?}"
        );
        assert!(
            app.input_hit_area.height >= 1,
            "the draft keeps a row of its own at {width} columns: {:?}",
            app.input_hit_area
        );
        let text = rows[usize::from(area.y)].trim();
        assert!(
            UnicodeWidthStr::width(text) <= usize::from(width),
            "the row's own text fits at {width} columns: {text:?}"
        );
        assert!(
            text.contains("0/2"),
            "the counts are the scan's own at {width} columns: {text:?}"
        );
    }

    // The accepted hit's ordinal rides along, and a query too long for the frame sheds its
    // tail instead of spilling or disappearing. The frame stays at the loop's last width: a
    // resize re-wraps the document, which restarts the scan and retires the accepted hit.
    app.on_key(key(KeyCode::Enter))
        .await
        .expect("step to the hit");
    let text = gap_text(&mut app, 120, 24).expect("the row is up");
    assert!(
        text.contains("1/2"),
        "the band shows the hit's place: {text}"
    );

    write_query(&mut app, " a long query that runs past the frame").await;
    let rows = draw_rows(&mut app, 20, 24);
    let area = app.gap_hit_area();
    assert!(!area.is_empty(), "a long query still owns its row");
    let text = rows[usize::from(area.y)].trim();
    assert!(
        text.contains('\u{2026}'),
        "the query sheds its tail before the row goes: {text:?}"
    );
    assert!(
        UnicodeWidthStr::width(text) <= 20,
        "and the shed row stays inside twenty columns: {text:?}"
    );
}

// ------------------------------------------------ transcript search: presentation
//
// A collected hit has to be *readable*: the frame marks the columns the query covers, the hit
// the reader stepped to carries more weight than the rest, a hit a fold is hiding opens that
// card for the length of the search, and an open pointer selection owns the text it covers.
// Every claim below is about cells a real `ui::draw` painted, and about modifiers rather than
// colours, so the same reading holds when `NO_COLOR` is set.

use super::transcript_search::SEARCH_SCAN_BYTES;

/// One cell as the terminal received it: what is drawn there, and the two weights a mark can
/// put on it. Reversed video is the mark itself, bold is the extra weight the accepted hit
/// carries. No colour is read, because a colour is what `NO_COLOR` takes away.
struct FrameCell {
    symbol: String,
    marked: bool,
    heavy: bool,
}

/// A drawn frame, kept column by column, with the rows the transcript band occupies. A footer
/// that echoes a card's text and the search row that echoes the query are outside that range,
/// so a mark found inside it is a mark on the document.
struct Frame {
    band: std::ops::Range<usize>,
    rows: Vec<Vec<FrameCell>>,
}

impl Frame {
    fn capture(app: &mut TuiApp, width: u16, height: u16) -> Self {
        use ratatui::style::Modifier;
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
        terminal
            .draw(|f| crate::tui::ui::draw(f, app))
            .expect("draw");
        let buffer = terminal.backend().buffer().clone();
        let rows = (0..height)
            .map(|row| {
                (0..width)
                    .map(|column| {
                        let cell = &buffer[(column, row)];
                        FrameCell {
                            symbol: cell.symbol().to_string(),
                            marked: crate::tui::theme::carries_selection_mark(
                                cell.bg,
                                cell.modifier,
                            ),
                            heavy: cell.modifier.contains(Modifier::BOLD),
                        }
                    })
                    .collect()
            })
            .collect::<Vec<_>>();
        let area = app.transcript_mouse_region;
        let top = usize::from(area.y).min(usize::from(height));
        let bottom = (top + usize::from(area.height)).min(usize::from(height));
        Self {
            band: top..bottom,
            rows,
        }
    }

    /// The text of one frame row, trailing padding shed.
    fn text(&self, row: usize) -> String {
        self.rows[row]
            .iter()
            .map(|cell| cell.symbol.as_str())
            .collect::<String>()
            .trim_end()
            .to_string()
    }

    fn rows_text(&self) -> Vec<String> {
        (0..self.rows.len()).map(|row| self.text(row)).collect()
    }

    /// The document rows the band is showing, empty padding shed. Two captures of the same
    /// document read the same whether or not anything is marked — and only the band is
    /// compared, because a frame that gained a status row lays the transcript out taller or
    /// shorter than the frame before it.
    fn card_rows(&self) -> Vec<String> {
        self.band
            .clone()
            .map(|row| self.text(row))
            .filter(|text| !text.is_empty())
            .collect()
    }

    /// Every run of `needle` inside the band: the row it is on, the column it starts at, and
    /// the marks the cells that cover it carry. The needles a fixture writes are one-column
    /// characters, so a column and a character index are the same number here.
    fn runs(&self, needle: &str) -> Vec<(usize, usize, Vec<(bool, bool)>)> {
        let mut found = Vec::new();
        let needle_chars: Vec<char> = needle.chars().collect();
        for row in self.band.clone() {
            let cells = &self.rows[row];
            let parts = cells
                .iter()
                .map(|cell| cell.symbol.as_str())
                .collect::<Vec<_>>();
            let mut start = 0usize;
            while start + needle_chars.len() <= parts.len() {
                if parts[start..start + needle_chars.len()]
                    .iter()
                    .map(|symbol| symbol.chars().next())
                    .eq(needle_chars.iter().copied().map(Some))
                {
                    found.push((
                        row,
                        start,
                        cells[start..start + needle_chars.len()]
                            .iter()
                            .map(|cell| (cell.marked, cell.heavy))
                            .collect(),
                    ));
                }
                start += 1;
            }
        }
        found
    }

    /// Whether nothing in the band carries a mark at all.
    fn is_clean(&self) -> bool {
        self.band
            .clone()
            .all(|row| self.rows[row].iter().all(|cell| !cell.marked))
    }
}

/// A one-line drag across the row that shows `needle`, from its first column to the last
/// column of the word a search would be marking. Returns what the release put on the
/// clipboard, so a test can compare the copy with and without a search painting behind it.
fn drag_over_run(app: &mut TuiApp, needle: &str, width: u16, height: u16) -> String {
    use crossterm::event::{MouseButton, MouseEventKind};
    let frame = Frame::capture(app, width, height);
    let (row, start) = frame
        .runs(needle)
        .first()
        .map(|(row, start, _)| (*row, *start))
        .unwrap_or_else(|| {
            panic!(
                "{needle} is not on a transcript row: {:?}",
                frame.rows_text()
            )
        });
    // `runs` reports columns of the frame, and the transcript band is a window on that
    // frame, so the gutter is already inside `start`.
    let end = (start + needle.chars().count()) as u16;
    ClipboardSeam::drain();
    mouse(
        app,
        MouseEventKind::Down(MouseButton::Left),
        row,
        start as u16,
    );
    mouse(app, MouseEventKind::Drag(MouseButton::Left), row, end);
    mouse(app, MouseEventKind::Up(MouseButton::Left), row, end);
    right_click(app, row, end);
    ClipboardSeam::copied()
        .pop()
        .unwrap_or_else(|| panic!("the release copied the drag"))
}

/// A document with one card that hides most of itself: a finished thinking block, whose folded
/// rows are a head plus two hint rows, and a tail card with nothing to fold.
fn folded_thinking_card(app: &mut TuiApp) {
    app.logs.clear();
    app.raw_output = false;
    app.transcript_rows.clear();
    let body = (1..=12)
        .map(|index| format!("reasoning line {index}"))
        .collect::<Vec<_>>()
        .join("\n");
    app.push_log(LogKind::Reasoning, body);
    app.push_log(LogKind::Assistant, "a tail card with no query".to_string());
    app.transcript_offset_from_bottom = 0;
    app.transcript_selected = None;
    app.expanded_cards.clear();
    app.search_expanded_cards.clear();
}

/// The frame marks every run the query covers, and the run the reader stepped to carries more
/// weight: the selection fill everywhere, bold on the accepted hit only, and the weight moves
/// when Enter moves. A mark never moves a character, and leaving the search paints nothing.
#[tokio::test]
async fn the_frame_marks_every_hit_and_the_accepted_one_carries_more_weight() {
    let root = TempRoot::new("search_mark_weight");
    let mut app = fixture_app(root.path()).await;
    raw_single_line_cards(
        &mut app,
        &[
            "gate item-1 value",
            "a card with nothing to find",
            "gate item-2 value",
        ],
    );
    let plain = Frame::capture(&mut app, 80, 24);
    assert!(plain.is_clean(), "nothing is marked before a search");
    let plain_rows = plain.card_rows();
    open_search(&mut app).await;
    type_query(&mut app, "gate", 80, 24).await;
    assert_eq!(app.transcript_search.matches.len(), 2, "one hit per card");

    let marked = Frame::capture(&mut app, 80, 24);
    assert_eq!(
        marked.card_rows(),
        plain_rows,
        "a mark is a style, never a rewrite"
    );
    let runs = marked.runs("gate");
    assert_eq!(runs.len(), 2, "both hits are on screen: {runs:?}");
    for (row, start, cells) in &runs {
        assert!(
            cells.iter().all(|(cell_marked, _)| *cell_marked),
            "row {row} column {start} reads as a hit: {cells:?}"
        );
        assert!(
            cells.iter().all(|(_, heavy)| !heavy),
            "nothing is accepted yet, so nothing is heavier: {cells:?}"
        );
        assert!(
            !marked.rows[*row][start + cells.len()].marked,
            "the mark is the run the query covers, not the row it sits on: row {row}"
        );
    }

    app.on_key(key(KeyCode::Enter))
        .await
        .expect("step to the first hit");
    let runs = Frame::capture(&mut app, 80, 24).runs("gate");
    assert!(
        runs[0]
            .2
            .iter()
            .all(|(cell_marked, heavy)| *cell_marked && *heavy),
        "the accepted hit is the mark plus weight: {:?}",
        runs[0].2
    );
    assert!(
        runs[1]
            .2
            .iter()
            .all(|(cell_marked, heavy)| *cell_marked && !heavy),
        "and every other hit keeps the plain mark: {:?}",
        runs[1].2
    );

    // Shift+Enter walks back, and the weight goes with it.
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT))
        .await
        .expect("step back");
    let runs = Frame::capture(&mut app, 80, 24).runs("gate");
    assert!(
        runs[0].2.iter().all(|(_, heavy)| !heavy),
        "the hit the reader left is plain again: {:?}",
        runs[0].2
    );
    assert!(
        runs[1]
            .2
            .iter()
            .all(|(cell_marked, heavy)| *cell_marked && *heavy),
        "the weight is on the hit they are standing on now: {:?}",
        runs[1].2
    );

    // The frame budget the scan is bounded by is still the one the scan runs on, so a mark
    // cannot be paid for by reading the whole document in a frame.
    assert_eq!(app.transcript_search.frame_budget, SEARCH_SCAN_BYTES);

    app.on_key(key(KeyCode::Esc))
        .await
        .expect("leave the search");
    let after = Frame::capture(&mut app, 80, 24);
    assert!(after.is_clean(), "a finished search paints nothing");
    assert_eq!(after.card_rows(), plain_rows, "the frame reads as it did");
}

/// An open pointer selection owns the text it covers: a hit inside it wears the selection's
/// own surface, because the selection is what the reader copies. The copy is the same text
/// with a search up as with none, and a hit the selection never reaches still shows.
#[tokio::test]
async fn an_open_selection_paints_over_a_hit_and_copies_the_same_text() {
    let root = TempRoot::new("search_mark_selection");
    let _clipboard_turn = ClipboardSeam::arm();

    // The same gesture on the same document, once with no search and once with a search
    // painting behind it: the clipboard cannot tell the difference.
    let mut plain = fixture_app(root.path()).await;
    raw_single_line_cards(&mut plain, &["gate item-1 value", "gate item-2 value"]);
    let copied_plain = drag_over_run(&mut plain, "gate", 80, 24);
    drop(plain);

    let mut app = fixture_app(root.path()).await;
    raw_single_line_cards(&mut app, &["gate item-1 value", "gate item-2 value"]);
    let before_rows = Frame::capture(&mut app, 80, 24).card_rows();
    open_search(&mut app).await;
    type_query(&mut app, "gate", 80, 24).await;
    app.on_key(key(KeyCode::Enter))
        .await
        .expect("step to the first hit");
    let runs = Frame::capture(&mut app, 80, 24).runs("gate");
    assert!(
        runs[0]
            .2
            .iter()
            .all(|(cell_marked, heavy)| *cell_marked && *heavy),
        "the accepted hit carries its weight before anything is picked up: {:?}",
        runs[0].2
    );

    let copied_searched = drag_over_run(&mut app, "gate", 80, 24);
    assert_eq!(
        copied_searched, copied_plain,
        "the copy is the selection's text; a search mark never adds to it"
    );

    let after = Frame::capture(&mut app, 80, 24);
    let runs = after.runs("gate");
    assert!(
        runs[0].2.iter().all(|(cell_marked, _)| *cell_marked),
        "the picked-up text is still marked: {:?}",
        runs[0].2
    );
    assert!(
        runs[0].2.iter().all(|(_, heavy)| *heavy),
        "and the picked-up text carries the selection's own weight — the mark that wins is \
         the one the reader copies: {:?}",
        runs[0].2
    );
    assert!(
        runs[1].2.iter().all(|(cell_marked, _)| *cell_marked),
        "the hit the selection never reaches keeps its mark"
    );
    assert_eq!(
        after.card_rows(),
        before_rows,
        "and neither mark moved a character"
    );
}

/// A hit the fold is hiding opens its card for as long as the search lasts, and the card is
/// folded again on the way out. The reader's own disclosure ledger is never written.
#[tokio::test]
async fn a_hit_behind_a_fold_opens_its_card_and_the_search_closes_it_again() {
    let root = TempRoot::new("search_reveal");
    let mut app = fixture_app(root.path()).await;
    folded_thinking_card(&mut app);
    let folded = draw_rows(&mut app, 80, 24);
    assert!(
        !folded.iter().any(|row| row.contains("reasoning line 12")),
        "the card starts folded: {folded:?}"
    );
    assert!(app.expanded_cards.is_empty(), "the reader opened nothing");

    open_search(&mut app).await;
    type_query(&mut app, "show", 80, 24).await;
    assert_eq!(
        app.transcript_search.matches.len(),
        1,
        "the hint row a fold leaves behind is the one hit in the document"
    );
    assert!(
        app.search_expanded_cards.is_empty(),
        "a hit is not opened until the reader walks to it"
    );

    app.on_key(key(KeyCode::Enter))
        .await
        .expect("step to the hit");
    assert_eq!(
        app.search_expanded_cards.len(),
        1,
        "the search opened the card it walked into"
    );
    assert!(
        app.expanded_cards.is_empty(),
        "and it never wrote the reader's own ledger"
    );
    let opened = draw_rows(&mut app, 80, 24);
    assert!(
        opened.iter().any(|row| row.contains("reasoning line 12")),
        "the rest of the card is readable now: {opened:?}"
    );

    // A fold the reader closes by hand takes the borrowed opening back with it: two ledgers
    // must not keep a card open behind their back. The disclosure row is the pointer's entry
    // to the same control the arrow keys answer, and it stays live while the editor owns the
    // keyboard.
    let (row, _) = {
        let frame = Frame::capture(&mut app, 80, 24);
        let runs = frame.runs("Show");
        (runs[0].0, runs[0].1)
    };
    use crossterm::event::{MouseButton, MouseEventKind};
    for _ in 0..2 {
        mouse(&mut app, MouseEventKind::Down(MouseButton::Left), row, 2);
        mouse(&mut app, MouseEventKind::Up(MouseButton::Left), row, 2);
        let _ = draw_rows(&mut app, 80, 24);
    }
    assert!(
        app.expanded_cards.is_empty(),
        "the reader's own ledger is back to nothing"
    );
    assert!(
        app.search_expanded_cards.is_empty(),
        "and the opening the search borrowed went with the hand that closed it"
    );
    let closed = draw_rows(&mut app, 80, 24);
    assert!(
        !closed.iter().any(|row| row.contains("reasoning line 12")),
        "the card is folded again under their hand: {closed:?}"
    );

    app.on_key(key(KeyCode::Esc))
        .await
        .expect("leave the search");
    assert!(
        app.search_expanded_cards.is_empty(),
        "an opening the search borrowed is handed back"
    );
    assert!(
        app.expanded_cards.is_empty(),
        "the reader's ledger is empty, as it always was"
    );
    let refolded = draw_rows(&mut app, 80, 24);
    assert!(
        !refolded.iter().any(|row| row.contains("reasoning line 12")),
        "the card is folded again: {refolded:?}"
    );
}

/// The card goes, the borrowed opening goes with it: a trimmed card leaves nothing in the
/// search's ledger to point at whatever now sits where it was.
#[tokio::test]
async fn a_trimmed_card_takes_its_borrowed_opening_with_it() {
    let root = TempRoot::new("search_reveal_trim");
    let mut app = fixture_app(root.path()).await;
    folded_thinking_card(&mut app);
    open_search(&mut app).await;
    type_query(&mut app, "show", 80, 24).await;
    app.on_key(key(KeyCode::Enter))
        .await
        .expect("step to the hit");
    let opened = *app
        .search_expanded_cards
        .iter()
        .next()
        .expect("the search opened the card");
    assert_eq!(
        Some(opened),
        app.logs.first().map(|entry| entry.cell_id),
        "and it is the card the hit is on"
    );

    app.pop_oldest_log_entry();
    assert!(
        app.search_expanded_cards.is_empty(),
        "the card is gone, so the opening it held is gone: {:?}",
        app.search_expanded_cards
    );
    assert!(
        app.expanded_cards.is_empty(),
        "and the reader's ledger never heard about either"
    );
    let frame = Frame::capture(&mut app, 80, 24);
    assert!(
        frame.is_clean(),
        "nothing stale is left marked: {:?}",
        frame.rows_text()
    );
    assert!(
        !frame
            .rows_text()
            .iter()
            .any(|row| row.contains("reasoning line")),
        "and nothing of the trimmed card is left on screen: {:?}",
        frame.rows_text()
    );
}

/// Opening a card moves the lines under the hit it opened for, so the scan that found that hit
/// is retired and run again — and the mark the reader walks to lands on the query's own text,
/// not on whatever the old numbering put at the old line.
#[tokio::test]
async fn opening_a_card_for_a_hit_renumbers_the_hits_and_the_mark_follows_the_text() {
    let root = TempRoot::new("search_refold");
    let mut app = fixture_app(root.path()).await;
    folded_thinking_card(&mut app);
    open_search(&mut app).await;
    type_query(&mut app, "show", 80, 24).await;
    let folded = Frame::capture(&mut app, 80, 24);
    let runs = folded.runs("Show");
    assert_eq!(runs.len(), 1, "the hint row is the hit: {runs:?}");
    assert!(
        runs[0].2.iter().all(|(cell_marked, _)| *cell_marked),
        "and it is marked where it stands: {:?}",
        runs[0].2
    );
    let hint_before = folded.text(runs[0].0);
    assert!(
        hint_before.contains("Show thinking"),
        "folded, the hint row offers to open: {hint_before}"
    );

    app.on_key(key(KeyCode::Enter))
        .await
        .expect("step to the hit, opening the card");
    // The frame the step painted is the frame the fold retired: its hits are the old
    // numbering's, and a hit the text no longer agrees with paints nothing rather than marking
    // the wrong row. The rescan lands on the next frame, and the mark comes back on the text.
    let _ = draw_rows(&mut app, 80, 24);
    let opened = Frame::capture(&mut app, 80, 24);
    let runs = opened.runs("Show");
    assert_eq!(
        runs.len(),
        1,
        "the query still names one row, now the one that closes the card: {runs:?}"
    );
    let hint_after = opened.text(runs[0].0);
    assert!(
        hint_after.contains("Show less"),
        "the card is open, so the hint row reads the other way: {hint_after}"
    );
    assert!(
        runs[0].2.iter().all(|(cell_marked, _)| *cell_marked),
        "the mark is on that row, the one that carries the query: {:?}",
        runs[0].2
    );
    assert!(
        !opened
            .runs("reasoning")
            .into_iter()
            .any(|(_, _, cells)| cells.iter().any(|(cell_marked, _)| *cell_marked)),
        "and not on one body row the new numbering put at the old line index"
    );

    // The reader's place survives the rescan rather than resetting under their cursor.
    assert_eq!(
        app.transcript_search.current,
        Some(0),
        "the accepted hit came back with the rebuilt list"
    );
    assert!(
        app.transcript_search.resume.is_none(),
        "and the place it was handed back from is spent"
    );

    // A scan the fold retired is a scan that ran again on the frame budget, not on the whole
    // document at once.
    assert_eq!(app.transcript_search.frame_budget, SEARCH_SCAN_BYTES);
    // And the numbering really did move, asserted by text because a line number means nothing
    // across a fold: the row the folded hint occupied is a body row of the opened card now,
    // and a body row carries no mark.
    let body = opened.runs("reasoning line 5");
    assert_eq!(
        body.len(),
        1,
        "the opened card shows the row the hint used to be numbered against: {:?}",
        opened.rows_text()
    );
    assert!(
        body[0].2.iter().all(|(cell_marked, _)| !*cell_marked),
        "and nothing marks it: {:?}",
        body[0].2
    );
}

/// A query and an opened card at every width the client lays out for: the transcript never
/// spills past the columns the terminal gave it, the draft is never squeezed out, and the band
/// keeps its row.
#[tokio::test]
async fn a_query_and_an_opened_card_stay_inside_every_sampled_width() {
    let root = TempRoot::new("search_reveal_widths");
    for width in [20u16, 24, 40, 80, 120] {
        let mut app = fixture_app(root.path()).await;
        folded_thinking_card(&mut app);
        app.push_log(
            LogKind::Assistant,
            "value with a longer body that has to wrap at every one of these widths, and keeps \
             going so even twenty columns has several rows of it to lay out"
                .to_string(),
        );
        open_search(&mut app).await;
        type_query(&mut app, "show", width, 24).await;
        app.on_key(key(KeyCode::Enter))
            .await
            .expect("step to the hit, opening the card");
        assert_eq!(
            app.search_expanded_cards.len(),
            1,
            "the card is open at {width} columns"
        );
        let rows = draw_rows(&mut app, width, 24);
        assert!(
            rows.iter()
                .all(|row| UnicodeWidthStr::width(row.as_str()) <= usize::from(width)),
            "no row may exceed the frame at {width} columns: {rows:?}"
        );
        assert!(
            app.input_hit_area.height >= 1,
            "the draft keeps a row of its own at {width} columns: {:?}",
            app.input_hit_area
        );
        let area = app.gap_hit_area();
        assert!(
            !area.is_empty() && area.x + area.width <= width,
            "the search row is up and inside the frame at {width} columns: {area:?}"
        );
        let frame = Frame::capture(&mut app, width, 24);
        let runs = frame.runs("Show");
        assert!(
            runs.iter().all(|(row, start, cells)| *row < 24
                && start + cells.len() <= usize::from(width)
                && cells.iter().all(|(cell_marked, _)| *cell_marked)),
            "a mark stays inside the frame and inside the text it marks at {width} columns: \
             {runs:?}"
        );
    }
}

#[tokio::test]
async fn model_add_registers_the_endpoint_in_the_shared_store() {
    let root = TempRoot::new("model_add_line");
    let mut app = fixture_app(root.path()).await;
    let before = app
        .runtime
        .state
        .config_store
        .get()
        .await
        .llm
        .default
        .clone();

    app.handle_slash_command(
        "/model add https://api.example.test/v1 sk-fixture-model demo-chat-model 32000".to_string(),
    )
    .await
    .expect("model add");

    let config = app.runtime.state.config_store.get().await;
    let entry = config
        .llm
        .models
        .get("demo-chat-model")
        .expect("the registered entry");
    assert_eq!(
        entry.base_url.as_deref(),
        Some("https://api.example.test/v1")
    );
    assert_eq!(entry.api_key.as_deref(), Some("sk-fixture-model"));
    assert_eq!(entry.model.as_deref(), Some("demo-chat-model"));
    assert_eq!(entry.model_type.as_deref(), Some("llm"));
    assert_eq!(entry.enable, Some(true));
    assert_eq!(entry.max_context, Some(32000));
    assert_eq!(config.llm.default, "demo-chat-model");
    assert_ne!(
        before, config.llm.default,
        "a new model becomes the default"
    );

    // The user layer has to state the same endpoint, otherwise the next start
    // projects a config without it and the entry reads as unreachable.
    let user_toml = fs::read_to_string(root.path().join("config.toml")).unwrap_or_default();
    assert!(user_toml.contains("demo-chat-model"), "{user_toml}");
    assert!(
        user_toml.contains("https://api.example.test/v1"),
        "the endpoint must land in the user layer: {user_toml}"
    );
}

#[tokio::test]
async fn model_add_collects_the_missing_fields_one_answer_at_a_time() {
    fn asked(app: &TuiApp, step: &str) -> bool {
        app.logs
            .iter()
            .any(|entry| entry.text.contains(&format!("step {step}/4")))
    }

    let root = TempRoot::new("model_add_wizard");
    let mut app = fixture_app(root.path()).await;

    app.handle_slash_command("/model add".to_string())
        .await
        .expect("open the wizard");
    assert!(
        app.model_wizard.is_some(),
        "/model add must open the wizard"
    );
    assert!(asked(&app, "1"), "the first question is base_url");

    app.handle_model_wizard_input("https://api.example.test/v1")
        .await
        .expect("base_url");
    assert!(asked(&app, "2"), "the second question is api_key");
    app.handle_model_wizard_input("sk-fixture-model")
        .await
        .expect("api_key");
    assert!(asked(&app, "3"), "the third question is the model name");
    app.handle_model_wizard_input("wizard-chat-model")
        .await
        .expect("model name");
    assert!(asked(&app, "4"), "the last question is optional");
    app.handle_model_wizard_input("16000")
        .await
        .expect("max_context");

    assert!(app.model_wizard.is_none(), "a finished wizard closes");
    let config = app.runtime.state.config_store.get().await;
    assert_eq!(config.llm.default, "wizard-chat-model");
    assert_eq!(
        config
            .llm
            .models
            .get("wizard-chat-model")
            .and_then(|entry| entry.max_context),
        Some(16000)
    );
}

#[tokio::test]
async fn model_add_seeds_the_wizard_with_what_the_caller_already_typed() {
    let root = TempRoot::new("model_add_seed");
    let mut app = fixture_app(root.path()).await;

    app.handle_slash_command("/model add https://api.example.test/v1 sk-fixture-model".to_string())
        .await
        .expect("partial endpoint");

    let wizard = app.model_wizard.as_ref().expect("seeded wizard");
    assert_eq!(
        wizard.base_url.as_deref(),
        Some("https://api.example.test/v1")
    );
    assert_eq!(wizard.api_key.as_deref(), Some("sk-fixture-model"));
    assert!(wizard.model_name.is_none());
    let texts: Vec<String> = app.logs.iter().map(|entry| entry.text.clone()).collect();
    let asked = |step: &str| {
        texts
            .iter()
            .any(|text| text.contains(&format!("step {step}/4")))
    };
    assert!(
        asked("3"),
        "the wizard must ask for the model name: {texts:?}"
    );
    assert!(
        texts.iter().any(|text| text.contains("input model name")),
        "the question must name the field: {texts:?}"
    );
    assert!(
        !asked("1"),
        "a seeded base_url must not be asked again: {texts:?}"
    );
    assert!(
        !asked("2"),
        "a seeded api_key must not be asked again: {texts:?}"
    );
}

#[tokio::test]
async fn a_model_registered_for_another_job_is_not_switchable() {
    let root = TempRoot::new("model_switch_guard");
    let mut app = fixture_app(root.path()).await;
    // 桌面版 writes embedding and speech entries into the same engine file.
    app.runtime
        .state
        .config_store
        .update(|config| {
            config.llm.models.insert(
                "fixture-embedder".to_string(),
                wunder_server::config::LlmModelConfig {
                    model_type: Some("embedding".to_string()),
                    ..Default::default()
                },
            );
        })
        .await
        .expect("seed a non-chat entry");
    let before = app
        .runtime
        .state
        .config_store
        .get()
        .await
        .llm
        .default
        .clone();

    app.handle_slash_command("/model fixture-embedder".to_string())
        .await
        .expect("switch attempt");

    assert_eq!(
        app.runtime.state.config_store.get().await.llm.default,
        before,
        "a non-chat entry must not become the session model"
    );
    assert!(
        !crate::sorted_model_names(&app.runtime.state.config_store.get().await)
            .contains(&"fixture-embedder".to_string()),
        "the model list must not offer an embedding entry"
    );
}

#[tokio::test]
async fn config_no_longer_registers_an_endpoint() {
    let root = TempRoot::new("config_endpoint_retired");
    let mut app = fixture_app(root.path()).await;

    app.handle_slash_command(
        "/config https://api.example.test/v1 sk-fixture-model retired-model 32000".to_string(),
    )
    .await
    .expect("retired form");

    let config = app.runtime.state.config_store.get().await;
    assert!(
        !config.llm.models.contains_key("retired-model"),
        "/config must not write model entries any more"
    );
    assert!(
        app.logs
            .iter()
            .any(|entry| entry.text.contains("/model add")),
        "the refusal must name the command that replaced it"
    );
}

#[tokio::test]
async fn model_add_refuses_an_endpoint_that_breaks_the_shared_bounds() {
    let root = TempRoot::new("model_add_bounds");
    let mut app = fixture_app(root.path()).await;
    let long_key = format!("sk-{}", "x".repeat(8_192));

    let outcome = app
        .handle_slash_command(format!(
            "/model add https://api.example.test/v1 {long_key} demo-chat-model 32000"
        ))
        .await;

    assert!(outcome.is_err(), "an over-long key must be refused");
    let config = app.runtime.state.config_store.get().await;
    assert!(
        !config.llm.models.contains_key("demo-chat-model"),
        "a refused endpoint must not reach the shared engine file"
    );
    assert!(
        !config.llm.default.contains("demo-chat-model"),
        "a refused endpoint must not become the default"
    );
    let user_toml = fs::read_to_string(root.path().join("config.toml")).unwrap_or_default();
    assert!(
        !user_toml.contains(&long_key),
        "a refused endpoint must not reach the user layer either"
    );
}

#[tokio::test]
async fn model_add_registers_without_hijacking_a_working_default() {
    let root = TempRoot::new("model_add_keep_default");
    let mut app = fixture_app(root.path()).await;
    app.runtime
        .state
        .config_store
        .update(|config| {
            config.llm.default = "standing-chat-model".to_string();
            config.llm.models.insert(
                "standing-chat-model".to_string(),
                wunder_server::config::LlmModelConfig {
                    model_type: Some("llm".to_string()),
                    base_url: Some("https://standing.example.test/v1".to_string()),
                    ..Default::default()
                },
            );
        })
        .await
        .expect("seed a working model");

    app.handle_slash_command(
        "/model add https://other.example.test/v1 sk-other second-chat-model 32000".to_string(),
    )
    .await
    .expect("model add");

    let config = app.runtime.state.config_store.get().await;
    assert!(
        config.llm.models.contains_key("second-chat-model"),
        "the new model is registered"
    );
    assert_eq!(
        config.llm.default, "standing-chat-model",
        "a usable default must not be replaced by a registration"
    );
    assert!(
        app.logs
            .iter()
            .any(|entry| entry.text.contains("switch with /model second-chat-model")),
        "the reply must name the way to switch"
    );
    let user_toml = fs::read_to_string(root.path().join("config.toml")).unwrap_or_default();
    assert!(
        !user_toml.contains("second-chat-model"),
        "config.toml describes the default model's endpoint only: {user_toml}"
    );
}

/// The breathing dot used to be baked into the cached transcript lines, so a running
/// card's status column froze on whatever phase the last rebuild saw. The cache must
/// keep the resting colour and every painted frame must hand the dot the live one.
#[tokio::test]
async fn a_running_card_paints_its_dot_live_while_the_render_cache_holds_still() {
    use crate::tui::activity_indicator;

    let root = TempRoot::new("pending-dot");
    let mut app = fixture_app(root.path()).await;
    app.logs.clear();
    feed_stream_event(
        &mut app,
        "tool_call",
        json!({"tool":"fixture_tool","tool_call_id":"fixture-call-dot","args": json!({})}),
        9300,
    );
    app.busy = true;
    app.thread_registry.set_status(
        &app.session_id,
        super::super::thread_registry::ThreadRunState::Working,
    );

    let dot_styles = |lines: &[Line<'static>]| -> Vec<Style> {
        lines
            .iter()
            .filter_map(|line| line.spans.first())
            .filter(|span| span.content.trim() == activity_indicator::RUNNING_INDICATOR)
            .map(|span| span.style)
            .collect()
    };

    let resting = activity_indicator::pending_indicator_base_style();
    let live = activity_indicator::pending_indicator_style();

    let first = app.transcript_rendered_view(80, 24, false);
    let second = app.transcript_rendered_view(80, 24, false);
    assert!(
        Arc::ptr_eq(&first.lines, &second.lines),
        "an unchanged transcript must stay on the cached frame"
    );

    let mut painted = first.lines.as_ref().clone();
    assert_eq!(
        dot_styles(painted.as_slice()),
        vec![resting],
        "the cache holds the resting colour, never a frozen phase"
    );
    activity_indicator::paint_pending_dots(painted.as_mut_slice());
    assert_eq!(
        dot_styles(painted.as_slice()),
        vec![live],
        "the painted frame carries the live pulse"
    );
}

/// The status clock answered only for the model's own windows, so it stood still through
/// every tool call and reported a turn shorter than it was.
#[tokio::test]
async fn the_running_clock_counts_the_whole_turn_not_only_model_windows() {
    let root = TempRoot::new("running-clock");
    let mut app = fixture_app(root.path()).await;
    app.busy = true;
    app.turn_started_at = Some(std::time::Instant::now() - std::time::Duration::from_secs(95));
    // A tool phase closes the model window; the turn itself keeps running.
    app.turn_llm_started_at = None;
    app.turn_llm_active_secs = 4.0;

    let line = app.activity_line();
    assert!(
        line.contains("1m 35s"),
        "the clock reads the turn's wall clock: {line}"
    );

    app.turn_output_tokens = 600;
    app.finalize_turn_metrics();
    let elapsed = app
        .last_turn_elapsed_secs
        .expect("a settled turn records its time");
    assert!(
        elapsed >= 95.0,
        "the recorded total covers the tool phase too: {elapsed}"
    );
    let speed = app.last_turn_speed_tps.expect("speed stays measured");
    assert!(
        (speed - 150.0).abs() < 1.0,
        "speed keeps measuring the model's own window: {speed}"
    );
}

/// End to end: the frame the terminal receives carries the live pulse, so the wiring
/// from the cache to the paint pass is what the reader actually sees.
#[tokio::test]
async fn the_painted_frame_repaints_the_running_dot() {
    let root = TempRoot::new("pending-dot-frame");
    let mut app = fixture_app(root.path()).await;
    app.logs.clear();
    feed_stream_event(
        &mut app,
        "tool_call",
        json!({"tool":"fixture_tool","tool_call_id":"fixture-call-frame","args": json!({})}),
        9400,
    );
    // Idle in every other sense: the only dot on screen is the running card's, and the
    // status row above the composer stays hidden.
    app.busy = false;

    let dot_style = |terminal: &Terminal<TestBackend>| -> Option<Style> {
        let buffer = terminal.backend().buffer();
        (0..buffer.area.height).find_map(|y| {
            (0..buffer.area.width).find_map(|x| {
                let cell = &buffer[(x, y)];
                (cell.symbol() == crate::tui::activity_indicator::RUNNING_INDICATOR)
                    .then(|| Style::default().fg(cell.fg).add_modifier(cell.modifier))
            })
        })
    };

    let mut terminal = Terminal::new(TestBackend::new(80, 24)).expect("terminal");
    terminal
        .draw(|frame| crate::tui::ui::draw(frame, &mut app))
        .expect("first draw");
    let first = dot_style(&terminal);
    assert!(first.is_some(), "the running card shows its dot");
    tokio::time::sleep(std::time::Duration::from_millis(280)).await;
    terminal
        .draw(|frame| crate::tui::ui::draw(frame, &mut app))
        .expect("second draw");
    let second = dot_style(&terminal);
    assert!(second.is_some(), "the running card keeps its dot");
    if !crate::tui::theme::color_permitted() {
        return;
    }
    assert_ne!(
        first, second,
        "an unchanged transcript still repaints its running dot"
    );
}

/// A mark that runs past the top of the window still copies everything it covers. The
/// gesture is the real one: press on a row, drag to the top edge, and let the drag
/// autoscroll walk the window back through the history while the anchor stays put.
#[tokio::test]
async fn a_drag_off_the_top_edge_copies_rows_from_screens_above() {
    use crossterm::event::{MouseButton, MouseEventKind};

    let root = TempRoot::new("drag_off_top");
    let mut app = fixture_app(root.path()).await;
    app.logs.clear();
    app.transcript_rows.clear();
    app.raw_output = true;
    for index in 0..40 {
        app.push_log(LogKind::User, format!("row-marker-{index:02}"));
    }
    let (width, height) = (60u16, 12u16);
    let rows = draw_rows(&mut app, width, height);
    let region = app.transcript_mouse_region;
    let top = usize::from(region.y);
    let start = top + 2;
    assert!(
        rows[start].contains("row-marker-"),
        "the drag starts on a card row: {}",
        rows[start]
    );

    let _clipboard_turn = ClipboardSeam::arm();
    mouse(&mut app, MouseEventKind::Down(MouseButton::Left), start, 0);
    mouse(&mut app, MouseEventKind::Drag(MouseButton::Left), top, 0);
    // Each tick is one more row the window slides away from the anchor.
    for _ in 0..10 {
        app.tick_transcript_selection_autoscroll();
        // The event loop paints between ticks, so the row map the next tick reads is the
        // window the reader is looking at.
        draw_rows(&mut app, width, height);
    }
    draw_rows(&mut app, width, height);
    copy_mark(&mut app, top, 0);
    let copied = ClipboardSeam::copied().pop().unwrap_or_default();
    let marked = copied
        .lines()
        .filter(|line| line.contains("row-marker-"))
        .count();
    assert!(
        marked > usize::from(region.height),
        "the copy reaches past one screen, got {marked}: {copied}"
    );
}

/// A draft that ends exactly on the composer's last column still has to be visible.
///
/// Regression: the band reserved rows from `lines.len()` alone, while `input_view` draws a
/// caret whose column equals the width one row lower. At the wrap boundary that extra row
/// did not exist, so the band scrolled away the very row the caret had just left and the
/// draft looked empty until the next glyph widened the wrap.
#[tokio::test]
async fn the_composer_keeps_every_wrapped_row_at_the_wrap_boundary() {
    let root = TempRoot::new("composer_wrap_boundary");
    let mut app = fixture_app(root.path()).await;
    // 100 columns: two content gutters plus the prompt glyph leave 94 for the draft, which
    // is 47 full-width glyphs exactly.
    for count in [45usize, 46, 47, 48, 49, 95] {
        app.input = "一".repeat(count);
        app.input_cursor = app.input.len();
        app.forget_input_gesture();
        let rows = draw_rows(&mut app, 100, 32);
        let painted: usize = rows
            .iter()
            .map(|row| row.chars().filter(|ch| *ch == '一').count())
            .sum();
        assert_eq!(
            painted, count,
            "every glyph of a {count}-glyph draft stays on screen: {rows:#?}"
        );
    }
}

#[tokio::test]
async fn the_window_is_named_after_the_thread_on_screen() {
    let root = TempRoot::new("window_title");
    let mut app = fixture_app(root.path()).await;

    app.session_title = "配色观察".to_string();
    assert_eq!(app.window_title(), "配色观察");

    // A thread the store still calls "new session" has no name yet: the window
    // wears the form name instead of repeating the placeholder everywhere.
    app.session_title = crate::CLI_DEFAULT_SESSION_TITLE.to_string();
    assert_eq!(
        app.window_title(),
        crate::session_header::brand_name(app.is_zh_language())
    );

    app.session_title = "   ".to_string();
    assert_eq!(
        app.window_title(),
        crate::session_header::brand_name(app.is_zh_language())
    );
}

#[tokio::test]
async fn the_first_turn_names_the_window_but_a_rename_survives_it() {
    let root = TempRoot::new("window_title_auto");
    let mut app = fixture_app(root.path()).await;

    app.session_title = crate::CLI_DEFAULT_SESSION_TITLE.to_string();
    app.adopt_auto_session_title("记一下配色观察的结论顺便清理临时文件再跑一次");
    assert_eq!(
        app.session_title,
        "记一下配色观察的结论顺便清理临时文件再跑..."
    );

    app.session_title = "手工命名".to_string();
    app.adopt_auto_session_title("完全不同的第二句话");
    assert_eq!(
        app.session_title, "手工命名",
        "a renamed thread keeps its name"
    );
}

#[tokio::test]
async fn a_thread_the_desktop_holds_is_taken_over_with_a_notice() {
    let root = TempRoot::new("lease_busy_startup");
    let global = Cli::parse_from([
        "wunder-cli",
        "--lang",
        "en-US",
        "--user",
        "snapshot_user",
        "--temp-root",
        root.path().to_string_lossy().as_ref(),
    ])
    .global;
    let runtime = fixture_runtime(root.path());
    // The desktop is holding this thread's write fence.
    runtime
        .state
        .storage
        .try_acquire_thread_open_lease(
            "desktop-held",
            "snapshot_user",
            "desktop-instance",
            "desktop",
            30.0,
        )
        .expect("desktop lease");
    let (requester, _notifications) = spawn_frame_scheduler();
    let app = TuiApp::new(runtime, global, Some("desktop-held".to_string()), requester)
        .await
        .expect("the terminal opens instead of exiting");

    assert_eq!(app.session_id, "desktop-held");
    assert!(app.open_lease_token > 0);
    assert!(app.read_only_notice().is_none());
    let notice = app
        .logs
        .iter()
        .find(|entry| entry.text.contains("desktop-held"))
        .expect("a notice explains the handover");
    assert_eq!(notice.kind, LogKind::Info);
    assert!(
        notice.text.contains("took over") && notice.text.contains("queue the next prompt"),
        "the notice explains continuity and immediate control: {:?}",
        notice.text
    );
}

#[tokio::test]
async fn a_direct_long_command_updates_the_background_footer() {
    let root = TempRoot::new("direct_background_footer");
    let mut app = fixture_app(root.path()).await;
    app.runtime
        .state
        .config_store
        .update(|config| {
            config.security.approval_mode = Some("full_auto".to_string());
            config.security.allow_commands = vec!["*".to_string()];
        })
        .await
        .expect("allow direct shell");

    app.run_direct_shell_command("bash -c 'sleep 2'".to_string(), String::new())
        .await;
    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    app.poll_direct_shell_results().await;

    let count = app
        .runtime
        .state
        .control
        .command_sessions
        .background_task_count(&app.runtime.user_id, &app.session_id);
    assert_eq!(
        count, 1,
        "the running command must be registered: {:?}",
        app.logs
    );
    assert_eq!(
        app.background_task_summary().as_deref(),
        Some("1 background terminal running")
    );
}

#[tokio::test]
async fn a_dead_cli_owner_releases_both_the_open_lease_and_execution_lock() {
    let root = TempRoot::new("dead_cli_lease_recovery");
    let global = Cli::parse_from([
        "wunder-cli",
        "--lang",
        "en-US",
        "--user",
        "snapshot_user",
        "--temp-root",
        root.path().to_string_lossy().as_ref(),
    ])
    .global;
    let runtime = fixture_runtime(root.path());
    let instances = runtime.wunder_home.join("data/instances");
    fs::create_dir_all(&instances).expect("instance directory");
    fs::write(instances.join("dead-cli.lock"), "pid=1\n").expect("stale instance file");
    runtime
        .state
        .storage
        .try_acquire_thread_open_lease("dead-held", "snapshot_user", "dead-cli", "cli", 120.0)
        .expect("open lease");
    runtime
        .state
        .storage
        .try_acquire_session_lock("dead-held", "snapshot_user", "agent-a", 120.0, 8)
        .expect("execution lock");
    let lease = runtime
        .state
        .storage
        .get_thread_open_lease("dead-held", "snapshot_user")
        .expect("read open lease");
    let reclaimed = wunder_server::instance_liveness::reclaim_dead_thread_lease(
        runtime.state.storage.as_ref(),
        "snapshot_user",
        "dead-held",
        &instances,
        &runtime.instance_id,
    );
    assert!(
        reclaimed,
        "the dead owner's open lease must be reclaimed: {lease:?}"
    );
    runtime
        .state
        .storage
        .force_release_session_lock("dead-held")
        .expect("release stale execution lock");

    let (requester, _notifications) = spawn_frame_scheduler();
    let app = TuiApp::new(
        runtime.clone(),
        global,
        Some("dead-held".to_string()),
        requester,
    )
    .await
    .expect("the dead owner's thread is recoverable");

    assert_eq!(app.session_id, "dead-held");
    assert!(
        runtime
            .state
            .storage
            .list_session_locks_by_user("snapshot_user")
            .expect("execution locks")
            .is_empty(),
        "the stale execution lock must not survive proven owner death"
    );
}

#[tokio::test]
async fn switching_to_a_thread_the_desktop_holds_reports_instead_of_exiting() {
    let root = TempRoot::new("lease_busy_switch");
    let mut app = fixture_app(root.path()).await;
    let visible = app.session_id.clone();
    app.runtime
        .state
        .storage
        .try_acquire_thread_open_lease(
            "desktop-held",
            "snapshot_user",
            "desktop-instance",
            "desktop",
            30.0,
        )
        .expect("desktop lease");

    app.switch_to_existing_session("desktop-held")
        .await
        .expect("a busy thread is an answer, not a failure");

    assert_eq!(app.session_id, visible, "the thread on screen stays");
    assert!(
        app.logs
            .iter()
            .any(|entry| entry.kind == LogKind::Error && entry.text.contains("desktop-held")),
        "the refusal is reported"
    );
}

/// The command popup is a menu, not a manual: every row carries the one-line
/// description of what the command does, and none of them spells out an
/// argument grammar (`[list|add <name> ...]`) the UI no longer asks for.
#[tokio::test]
async fn the_command_list_explains_commands_without_argument_grammar() {
    let root = TempRoot::new("command_list_plain");
    let mut app = fixture_app(root.path()).await;
    app.on_key(key(KeyCode::Char('/')))
        .await
        .expect("open the command list");

    let rows = app.popup_view().lines;
    assert!(rows.len() > 3, "the list is a list: {:?}", rows);
    for row in &rows {
        assert!(row.label.starts_with('/'), "{row:?}");
        assert!(!row.detail.trim().is_empty(), "{row:?} has no description");
        for forbidden in ['[', ']', '<', '>', '|'] {
            assert!(
                !row.detail.contains(forbidden),
                "{row:?} still teaches an argument form"
            );
        }
    }

    // The description is actually drawn next to the name, on the same row.
    let screen = draw_rows(&mut app, 80, 24);
    let model = screen
        .iter()
        .find(|line| line.contains("/model"))
        .unwrap_or_else(|| panic!("no /model row: {screen:?}"));
    assert!(
        model.contains("选择模型") || model.contains("choose the model"),
        "the description shares the row with the name: {model:?}"
    );
}

/// A VTE console folds Shift+Enter into a bare Enter before the app sees a
/// byte, so the shortcut list must name a key that console can actually send
/// instead of promising a gesture that silently submits.
#[test]
fn the_newline_hint_names_a_key_the_console_can_send() {
    assert_eq!(
        TuiApp::newline_hint(false, true),
        "Alt + Enter / Ctrl + J 换行"
    );
    assert_eq!(
        TuiApp::newline_hint(true, true),
        "Shift + Enter / Ctrl + J 换行"
    );
    assert!(TuiApp::newline_hint(false, false).contains("alt + enter"));
    assert!(TuiApp::newline_hint(true, false).contains("shift + enter"));
}
