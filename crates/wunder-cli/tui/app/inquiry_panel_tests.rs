use super::super::snapshot_tests::{draw_rows, fixture_runtime, TempRoot};
use super::*;
use crate::args::Cli;
use crate::tui::frame_scheduler::spawn_frame_scheduler;
use clap::Parser;
use serde_json::json;
use std::path::Path;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

async fn inquiry_fixture_app(root: &Path) -> TuiApp {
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
    TuiApp::new(
        runtime,
        global,
        Some("inquiry-thread".to_string()),
        requester,
    )
    .await
    .expect("app")
}

/// §问询面板: a multi-question payload numbers its routes globally, maps an
/// answer back to its own question and keeps the legacy flat shape readable.
#[tokio::test]
async fn inquiry_panel_numbers_routes_across_questions_and_answers_each_one() {
    let root = TempRoot::new("inquiry_panel");
    let mut app = inquiry_fixture_app(root.path()).await;
    let panel = app
        .parse_inquiry_panel_state(&json!({
            "questions": [
                {"question": "Pick a cadence", "multiple": true, "options": [
                    {"label": "Fixed", "description": "matches the frame pump", "recommended": true},
                    {"label": "Adaptive"},
                ]},
                {"question": "Pick a scope", "options": [
                    {"label": "Cards"}, {"label": "Rows"},
                ]},
            ]
        }))
        .expect("panel");
    app.activate_inquiry_panel(panel, false);

    let spec = app.inquiry_modal_spec().expect("modal spec");
    assert_eq!(
        spec.body.first().map(|line| line.text.as_str()),
        Some("Question 1/2: Pick a cadence"),
        "the question label leads the panel header"
    );
    assert!(
        spec.rows
            .first()
            .is_some_and(|row| row.name == "Fixed (recommended)"),
        "the recommended route keeps its tag: {spec:?}"
    );
    assert_eq!(spec.selected, 0, "the recommended route starts highlighted");
    assert_eq!(
        spec.rows.len(),
        2,
        "only the current question's options are shown"
    );
    app.on_key(key(KeyCode::Right)).await.unwrap();
    let spec = app.inquiry_modal_spec().expect("next question");
    assert_eq!(spec.rows[1].gutter.as_deref(), Some("4"));
    assert_eq!(spec.rows[1].name, "Rows");

    // Global indexes map back to the question they came from.
    assert_eq!(
        app.format_inquiry_reply("1, 4", false).unwrap(),
        Some(
            "[Inquiry Panel Selection]\nQuestion 1/2: Pick a cadence\n- Fixed: matches the frame pump\nQuestion 2/2: Pick a scope\n- Rows"
                .to_string()
        )
    );
}

/// A single-select question rejects two picks, and the pre-multi payload (one
/// flat question, `routes` as the option key) still drives the same modal.
#[tokio::test]
async fn inquiry_panel_keeps_single_select_honest_and_reads_legacy_payloads() {
    let root = TempRoot::new("inquiry_legacy");
    let mut app = inquiry_fixture_app(root.path()).await;
    let panel = app
        .parse_inquiry_panel_state(&json!({
            "question": "Pick one",
            "routes": [{"label": "Alpha"}, {"label": "Beta", "recommended": true}],
        }))
        .expect("legacy panel");
    assert_eq!(panel.questions.len(), 1);
    app.activate_inquiry_panel(panel, false);

    assert_eq!(
        app.format_inquiry_reply("1, 2", false),
        Err("Question 1 is single-select; provide one index only.".to_string())
    );
    assert!(app.active_inquiry_panel.is_some());

    // Enter answers with the highlighted route, which is the recommended one.
    assert_eq!(
        app.try_handle_inquiry_panel_navigation_key(KeyEvent::new(
            KeyCode::Enter,
            KeyModifiers::NONE
        )),
        Some(InquiryAction::Submit)
    );
    assert_eq!(
        app.format_inquiry_reply("", true).unwrap(),
        Some("[Inquiry Panel Selection]\nQuestion: Pick one\n- Beta".to_string())
    );
}

#[tokio::test]
async fn inquiry_panel_stages_each_question_before_submitting_them_together() {
    let root = TempRoot::new("inquiry_staged");
    let mut app = inquiry_fixture_app(root.path()).await;
    let panel = app
        .parse_inquiry_panel_state(&json!({
            "questions": [
                {"question": "Pick a cadence", "options": [
                    {"label": "Fixed"}, {"label": "Adaptive", "recommended": true},
                ]},
                {"question": "Pick a scope", "options": [
                    {"label": "Cards"}, {"label": "Rows"},
                ]},
            ]
        }))
        .expect("panel");
    app.activate_inquiry_panel(panel, false);

    // The first Enter only answers its own question and moves the highlight to
    // the next one; nothing is submitted yet.
    assert_eq!(
        app.try_handle_inquiry_panel_navigation_key(KeyEvent::new(
            KeyCode::Enter,
            KeyModifiers::NONE
        )),
        Some(InquiryAction::Handled),
        "answering one question must not submit the whole panel"
    );
    let spec = app.inquiry_modal_spec().expect("modal spec");
    assert_eq!(spec.body[0].text, "Question 2/2: Pick a scope");
    assert_eq!(spec.footer_note.as_deref(), Some("1/2 confirmed"));
    assert_eq!(spec.rows[spec.selected].name, "Cards");
    app.on_key(key(KeyCode::Left)).await.unwrap();
    let spec = app.inquiry_modal_spec().expect("first question");
    assert_eq!(
        spec.body[0].text,
        "Question 1/2: Pick a cadence (confirmed)"
    );
    assert_eq!(spec.rows[spec.selected].name, "✓ Adaptive (recommended)");
    app.on_key(key(KeyCode::Right)).await.unwrap();

    // The second Enter answers the last question and hands the whole set over.
    assert_eq!(
        app.try_handle_inquiry_panel_navigation_key(KeyEvent::new(
            KeyCode::Enter,
            KeyModifiers::NONE
        )),
        Some(InquiryAction::Submit)
    );
    assert_eq!(
        app.format_inquiry_reply("", true).unwrap(),
        Some(
            "[Inquiry Panel Selection]\nQuestion 1/2: Pick a cadence\n- Adaptive\nQuestion 2/2: Pick a scope\n- Cards"
                .to_string()
        )
    );
}

#[tokio::test]
async fn inquiry_panel_space_collects_multiple_picks_before_the_enter() {
    let root = TempRoot::new("inquiry_multi");
    let mut app = inquiry_fixture_app(root.path()).await;
    let panel = app
        .parse_inquiry_panel_state(&json!({
            "question": "Pick scopes",
            "multiple": true,
            "options": [{"label": "One"}, {"label": "Two"}, {"label": "Three"}],
        }))
        .expect("panel");
    app.activate_inquiry_panel(panel, false);

    app.try_handle_inquiry_panel_navigation_key(KeyEvent::new(
        KeyCode::Char(' '),
        KeyModifiers::NONE,
    ))
    .expect("space is handled");
    app.try_handle_inquiry_panel_navigation_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE))
        .expect("down is handled");
    app.try_handle_inquiry_panel_navigation_key(KeyEvent::new(
        KeyCode::Char('3'),
        KeyModifiers::NONE,
    ))
    .expect("a digit is handled");

    let spec = app.inquiry_modal_spec().expect("modal spec");
    assert!(
        spec.rows[0].name.starts_with("✓ ") && spec.rows[2].name.starts_with("✓ "),
        "both marks survive until the confirm: {spec:?}"
    );
    assert_eq!(spec.footer_note.as_deref(), Some("Space marks choices"));

    assert_eq!(
        app.try_handle_inquiry_panel_navigation_key(KeyEvent::new(
            KeyCode::Enter,
            KeyModifiers::NONE
        )),
        Some(InquiryAction::Submit),
        "Enter submits every marked option at once"
    );
    assert_eq!(
        app.format_inquiry_reply("", true).unwrap(),
        Some("[Inquiry Panel Selection]\nQuestion: Pick scopes\n- One\n- Three".to_string())
    );
}

#[tokio::test]
async fn inquiry_panel_keeps_picks_when_the_same_panel_arrives_again() {
    let root = TempRoot::new("inquiry_reactivate");
    let mut app = inquiry_fixture_app(root.path()).await;
    let payload = json!({
        "question": "Pick one",
        "options": [{"label": "Alpha"}, {"label": "Beta"}],
    });
    let panel = app.parse_inquiry_panel_state(&payload).expect("panel");
    app.activate_inquiry_panel(panel, false);
    app.try_handle_inquiry_panel_navigation_key(KeyEvent::new(
        KeyCode::Char(' '),
        KeyModifiers::NONE,
    ))
    .expect("space is handled");

    let again = app.parse_inquiry_panel_state(&payload).expect("panel");
    app.activate_inquiry_panel(again, false);

    let spec = app.inquiry_modal_spec().expect("modal spec");
    assert!(
        spec.rows[0].name.starts_with("✓ "),
        "a duplicate delivery keeps what the reader already marked: {spec:?}"
    );
}

#[tokio::test]
async fn inquiry_panel_preserves_consumption_identity_for_direct_and_nested_events() {
    let root = TempRoot::new("inquiry_identity");
    let app = inquiry_fixture_app(root.path()).await;
    let questions = json!([{"question":"Fixture choice", "options":[{"label":"Fixture option"}]}]);
    let panel = app
        .parse_inquiry_panel_state(&json!({"turn_id":"fixture-turn", "questions":questions}))
        .unwrap();
    assert_eq!(panel.inquiry_turn_id.as_deref(), Some("fixture-turn"));
    let nested = app
        .parse_inquiry_panel_from_tool_result(
            &json!({"turn_id":"fixture-turn", "result":{"questions":questions}}),
        )
        .unwrap();
    assert_eq!(nested.inquiry_turn_id.as_deref(), Some("fixture-turn"));
}

#[tokio::test]
async fn inquiry_panel_skipping_keeps_numbering_and_submits_with_turn_id() {
    let root = TempRoot::new("inquiry_skip");
    let mut app = inquiry_fixture_app(root.path()).await;
    app.activate_inquiry_panel(
        app.parse_inquiry_panel_state(&json!({
            "turn_id": "fixture-turn",
            "questions": [
                {"question": "Pick a cadence", "options": ["Fixed", "Adaptive"]},
                {"question": "Pick a scope", "options": ["Cards", "Rows"]}
            ]
        }))
        .unwrap(),
        false,
    );
    app.busy = true;
    app.active_stream_sessions.insert(app.session_id.clone());

    app.on_key(KeyEvent::new(KeyCode::Char(']'), KeyModifiers::CONTROL))
        .await
        .unwrap();
    assert!(app.queued_prompts.is_empty());
    let spec = app.inquiry_modal_spec().unwrap();
    assert_eq!(spec.rows[0].gutter.as_deref(), Some("3"));
    assert!(draw_rows(&mut app, 40, 16)
        .join("\n")
        .contains("Pick a scope"));

    app.on_key(key(KeyCode::Char('4'))).await.unwrap();
    app.on_key(KeyEvent::new_with_kind(
        KeyCode::Enter,
        KeyModifiers::NONE,
        KeyEventKind::Repeat,
    ))
    .await
    .unwrap();
    assert!(app.queued_prompts.is_empty());
    app.on_key(key(KeyCode::Enter)).await.unwrap();
    let queued = app.queued_prompts.front().unwrap();
    assert_eq!(queued.inquiry_turn_id.as_deref(), Some("fixture-turn"));
    assert!(queued.prompt.contains("Pick a cadence\n- No preference"));
    assert!(queued.prompt.contains("Pick a scope\n- Rows"));
    assert!(app.active_inquiry_panel.is_none());
}

#[tokio::test]
async fn inquiry_panel_text_mode_keeps_staged_choices_and_recovers_invalid_input() {
    let root = TempRoot::new("inquiry_text_mode");
    let mut app = inquiry_fixture_app(root.path()).await;
    app.activate_inquiry_panel(
        app.parse_inquiry_panel_state(&json!({
            "turn_id": "fixture-turn",
            "question": "Pick a scope", "options": ["Cards", "Rows"]
        }))
        .unwrap(),
        false,
    );
    app.busy = true;
    app.active_stream_sessions.insert(app.session_id.clone());

    app.on_key(key(KeyCode::Char('2'))).await.unwrap();
    app.on_key(key(KeyCode::Esc)).await.unwrap();
    assert!(app.inquiry_modal_spec().is_none());
    app.on_key(key(KeyCode::Esc)).await.unwrap();
    assert_eq!(app.inquiry_modal_spec().unwrap().rows[1].name, "✓ Rows");
    app.on_key(key(KeyCode::Esc)).await.unwrap();

    app.submit_line("99".to_string()).await.unwrap();
    assert!(app.queued_prompts.is_empty());
    assert_eq!(app.input, "99");
    app.clear_input_draft();
    app.on_paste("Keep the headings".to_string());
    app.on_key(key(KeyCode::Enter)).await.unwrap();
    let queued = app.queued_prompts.front().unwrap();
    assert_eq!(queued.inquiry_turn_id.as_deref(), Some("fixture-turn"));
    assert!(queued
        .prompt
        .contains("- Rows\n\nAdditional notes: Keep the headings"));
}

#[tokio::test]
async fn inquiry_panel_duplicate_delivery_can_fill_in_identity_but_new_turn_resets_answers() {
    let root = TempRoot::new("inquiry_new_turn");
    let mut app = inquiry_fixture_app(root.path()).await;
    let mut payload = json!({ "question": "Pick a scope", "options": ["Cards", "Rows"] });
    app.activate_inquiry_panel(app.parse_inquiry_panel_state(&payload).unwrap(), false);
    app.on_key(key(KeyCode::Char('2'))).await.unwrap();

    payload["turn_id"] = json!("first-turn");
    app.activate_inquiry_panel(app.parse_inquiry_panel_state(&payload).unwrap(), false);
    payload.as_object_mut().unwrap().remove("turn_id");
    app.activate_inquiry_panel(app.parse_inquiry_panel_state(&payload).unwrap(), false);
    assert_eq!(
        app.active_inquiry_panel
            .as_ref()
            .unwrap()
            .inquiry_turn_id
            .as_deref(),
        Some("first-turn")
    );
    assert_eq!(app.inquiry_modal_spec().unwrap().rows[1].name, "✓ Rows");

    payload["turn_id"] = json!("second-turn");
    app.activate_inquiry_panel(app.parse_inquiry_panel_state(&payload).unwrap(), false);
    let spec = app.inquiry_modal_spec().unwrap();
    assert_eq!(spec.rows[1].name, "Rows");
    assert_eq!(spec.selected, 0);
}
