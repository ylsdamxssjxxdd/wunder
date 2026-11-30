//! The compacted request and its durable replay must have the same prefix.
use super::*;

fn compaction_kind_of_row(message: &Value) -> Option<&str> {
    message
        .get(crate::orchestrator_constants::COMPACTION_KIND_FIELD)
        .and_then(Value::as_str)
}

fn compaction_summary_text() -> String {
    format!(
        "{}\n- goal: deliver the fixture\n- remaining: run the verification",
        i18n::t("history.compaction_prefix")
    )
}

/// A continuation exactly as `build_current_turn_replay_message` generates it
/// once the turn already produced a successful tool observation.
fn generated_continuation_replay(summary_text: &str) -> CurrentUserReplay {
    let progress = CurrentTurnProgress {
        state: CurrentTurnProgressState::ToolSucceeded,
        has_post_user_messages: true,
        has_tool_success: true,
        has_tool_failure: false,
        latest_tool_observation: None,
    };
    build_current_turn_replay_message(
        None,
        "",
        8_192,
        &progress,
        CompactionResumeAction::Continue,
        summary_text,
    )
}

fn retained_row(role: &str, content: &str) -> Value {
    let mut message = json!({ "role": role, "content": content });
    mark_retained_interaction_message(&mut message);
    message
}

#[test]
fn committed_history_preserves_generated_continuation_byte_for_byte() {
    // The note embeds the summary body, so an internal tool-call line and the
    // trailing remaining-work section must survive untouched: the old builder
    // dropped the whole message, and its normaliser would have deleted the
    // tool-call line from it.
    let summary_text = format!(
        "{}\nAssistant issued tool call(s): read_file\n- remaining: verify the deliverable",
        i18n::t("history.compaction_prefix")
    );
    let replay = generated_continuation_replay(&summary_text);
    assert_eq!(replay.mode, CurrentUserReplayMode::ToolSuccessContinuation);
    let continuation = replay.message.clone().expect("generated continuation");
    assert_eq!(
        compaction_kind_of_row(&continuation),
        Some(crate::orchestrator_constants::COMPACTION_CONTINUATION_KIND)
    );
    assert!(is_compaction_inflight_current_user_message(&continuation));

    let mut rebuilt = vec![
        json!({ "role": "system", "content": "frozen prompt" }),
        build_compaction_summary_message(&summary_text),
        retained_row("user", "earlier request"),
        retained_row("assistant", "earlier answer"),
        continuation.clone(),
    ];
    // Room left: the guard must not touch the continuation.
    let roomy_limit = estimate_messages_tokens(&rebuilt) + 256;
    let stats = apply_rebuilt_context_guard(&mut rebuilt, roomy_limit, true);
    assert!(!stats.applied);

    let committed = build_committed_replacement_history_from_rebuilt(&rebuilt, false);

    assert_eq!(committed.len(), 4);
    assert_eq!(committed[0]["content"], json!(summary_text));
    assert_eq!(
        compaction_kind_of_row(&committed[0]),
        Some(crate::orchestrator_constants::COMPACTION_SUMMARY_KIND)
    );
    let committed_continuation = committed.last().expect("continuation");
    assert_eq!(committed_continuation["content"], continuation["content"]);
    assert_eq!(
        compaction_kind_of_row(committed_continuation),
        Some(crate::orchestrator_constants::COMPACTION_CONTINUATION_KIND)
    );
    assert!(committed_continuation["content"]
        .as_str()
        .unwrap()
        .contains("Assistant issued tool call(s): read_file"));
    assert!(committed
        .iter()
        .all(|message| message.get("meta").is_none()));
    assert!(committed
        .iter()
        .all(|message| message["role"] != json!("system")));
}

#[test]
fn committed_history_keeps_the_post_guard_continuation_text() {
    let summary_text = format!(
        "{}\n{}",
        i18n::t("history.compaction_prefix"),
        "detail ".repeat(400)
    );
    let replay = generated_continuation_replay(&summary_text);
    let continuation = replay.message.clone().expect("generated continuation");
    let mut rebuilt = vec![
        json!({ "role": "system", "content": "frozen prompt" }),
        build_compaction_summary_message(&summary_text),
        retained_row("user", &"earlier request ".repeat(80)),
        retained_row("assistant", &"earlier answer ".repeat(80)),
        continuation,
    ];
    let limit = (estimate_messages_tokens(&rebuilt) / 2).max(1);
    let stats = apply_rebuilt_context_guard(&mut rebuilt, limit, true);
    assert!(stats.applied);
    let guarded_continuation = rebuilt
        .iter()
        .find(|message| is_compaction_inflight_current_user_message(message))
        .cloned()
        .expect("the continuation survives the guard");

    let committed = build_committed_replacement_history_from_rebuilt(&rebuilt, false);

    // Whatever the guard produced is committed verbatim; re-normalising it
    // would break the prefix the provider already cached.
    assert_eq!(
        committed.last().expect("continuation")["content"],
        guarded_continuation["content"]
    );
    assert!(is_compaction_continuation_message(
        committed.last().expect("continuation")
    ));
}

#[test]
fn committed_history_never_recommits_the_replayed_person_message() {
    let summary_text = compaction_summary_text();
    let mut rebuilt = vec![
        json!({ "role": "system", "content": "frozen prompt" }),
        build_compaction_summary_message(&summary_text),
    ];
    let person_message = json!({ "role": "user", "content": "the question" });
    let replay = build_current_turn_replay_message(
        Some(&person_message),
        "the question",
        8_192,
        &CurrentTurnProgress::default(),
        CompactionResumeAction::Continue,
        &summary_text,
    );
    assert_eq!(replay.mode, CurrentUserReplayMode::Original);
    rebuilt.push(replay.message.clone().expect("original replay"));

    let committed = build_committed_replacement_history_from_rebuilt(&rebuilt, false);

    // The turn's own row is written to the thread log next to this checkpoint,
    // so committing it again would duplicate the person's message.
    assert_eq!(committed.len(), 1);
    assert!(committed
        .iter()
        .all(|message| message["content"] != json!("the question")));
}

#[test]
fn compacted_history_round_trips_into_model_context_with_the_next_user() {
    let summary_text = compaction_summary_text();
    let replay = generated_continuation_replay(&summary_text);
    let continuation = replay.message.clone().expect("generated continuation");
    let rebuilt = vec![
        json!({ "role": "system", "content": "frozen prompt" }),
        build_compaction_summary_message(&summary_text),
        retained_row("user", "earlier request"),
        retained_row("assistant", "earlier answer"),
        continuation.clone(),
    ];
    let committed = build_committed_replacement_history_from_rebuilt(&rebuilt, false);

    // What `ThreadStore::model_messages` projects: the checkpoint replaces the
    // whole prefix, then later thread-log items append to it.
    let mut model_history = committed
        .iter()
        .filter_map(|message| {
            crate::storage::thread_store::compact_replayed_model_message(message.clone())
        })
        .collect::<Vec<_>>();
    model_history.push(
        crate::storage::thread_store::compact_replayed_model_message(
            json!({ "role": "user", "content": "next request" }),
        )
        .expect("next user"),
    );

    assert_eq!(model_history.len(), 5);
    assert_eq!(model_history[0]["content"], json!(summary_text));
    assert_eq!(
        compaction_kind_of_row(&model_history[0]),
        Some(crate::orchestrator_constants::COMPACTION_SUMMARY_KIND)
    );
    let continuation_index = model_history.len() - 2;
    assert_eq!(
        model_history[continuation_index]["content"],
        continuation["content"]
    );
    assert_eq!(
        compaction_kind_of_row(&model_history[continuation_index]),
        Some(crate::orchestrator_constants::COMPACTION_CONTINUATION_KIND)
    );
    assert_eq!(
        model_history.last().expect("next user")["content"],
        json!("next request")
    );
    // Exactly one canonical user request in the replayed prefix, and it is the
    // person's own message, not the engine's note.
    assert_eq!(
        Orchestrator::locate_current_user_index(&model_history),
        Some(model_history.len() - 1)
    );
}

#[test]
fn a_previous_continuation_is_not_the_next_compaction_current_user() {
    let summary_text = compaction_summary_text();
    let replay = generated_continuation_replay(&summary_text);
    let mut continuation = replay.message.clone().expect("generated continuation");
    // The committed copy carries no runtime marker.
    clear_compaction_inflight_current_user_marker(&mut continuation);
    let history = vec![
        json!({ "role": "system", "content": "frozen prompt" }),
        build_compaction_summary_message(&summary_text),
        continuation.clone(),
        json!({ "role": "assistant", "content": "working" }),
        json!({ "role": "user", "content": "next request" }),
    ];

    assert_eq!(Orchestrator::locate_current_user_index(&history), Some(4));

    // Mid-loop, no person message follows the note: it must not be adopted as
    // the current request, or the next summary would quote engine boilerplate.
    let without_user = &history[..4];
    assert_eq!(Orchestrator::locate_current_user_index(without_user), None);

    // Nor may it become a retained "user" interaction turn.
    let turns = split_messages_into_interaction_turns(without_user);
    assert!(turns
        .iter()
        .all(|turn| turn.message["content"] != continuation["content"]));
    assert!(turns
        .iter()
        .all(|turn| turn.message["role"] != json!("user")));
}

#[test]
fn repeated_compaction_anchors_the_turn_at_the_engine_row() {
    let summary_text = compaction_summary_text();
    let replay = generated_continuation_replay(&summary_text);
    let mut continuation = replay.message.clone().expect("generated continuation");
    clear_compaction_inflight_current_user_marker(&mut continuation);
    let observation = format!(
        "{OBSERVATION_PREFIX}{}",
        json!({ "tool": "read_file", "ok": true, "data": {} })
    );
    let history = vec![
        json!({ "role": "system", "content": "frozen prompt" }),
        build_compaction_summary_message(&summary_text),
        retained_row("user", "earlier human request"),
        retained_row("assistant", "earlier answer"),
        continuation,
        json!({
            "role": "assistant",
            "content": "",
            "tool_calls": [{
                "id": "call_1",
                "type": "function",
                "function": { "name": "read_file", "arguments": "{}" }
            }]
        }),
        json!({ "role": "tool", "tool_call_id": "call_1", "content": observation }),
    ];

    let anchor = locate_last_engine_compaction_row_index(&history).expect("engine row");
    assert_eq!(Orchestrator::locate_current_user_index(&history), None);
    assert_eq!(anchor, 4);
    assert_eq!(
        classify_current_turn_progress(&history[..=anchor], anchor).state,
        CurrentTurnProgressState::InProgress
    );
    let progress = classify_current_turn_progress(&history, anchor);
    assert_eq!(progress.state, CurrentTurnProgressState::ToolSucceeded);

    // The replay for that turn is the engine's continuation, never the original
    // question replayed as a fresh request.
    let replay = build_current_turn_replay_message(
        None,
        "the original question",
        8_192,
        &progress,
        CompactionResumeAction::Continue,
        &summary_text,
    );
    assert_eq!(replay.mode, CurrentUserReplayMode::ToolSuccessContinuation);
    let continuation_message = replay.message.expect("continuation");
    let note_text = continuation_message["content"].as_str().unwrap();
    assert!(note_text.starts_with("[Compaction continuation]"));
    assert!(!note_text.contains("the original question"));
}

#[test]
fn generated_summary_is_still_recognised_as_the_compaction_summary() {
    let summary = build_compaction_summary_message(&compaction_summary_text());
    assert!(HistoryManager::is_compaction_summary_item(&summary));
    assert_eq!(locate_compaction_summary_message_index(&[summary]), Some(0));
    assert!(is_compaction_generated_message(
        &build_compaction_summary_message(&compaction_summary_text())
    ));
    assert!(!is_compaction_generated_message(&json!({
        "role": "user",
        "content": compaction_summary_text()
    })));
}

#[test]
fn overflow_recovery_keeps_the_person_row_that_is_already_logged() {
    let summary_text = compaction_summary_text();
    let mut rebuilt = vec![
        json!({ "role": "system", "content": "frozen prompt" }),
        build_compaction_summary_message(&summary_text),
        retained_row("assistant", "earlier answer"),
    ];
    let person = json!({ "role": "user", "content": "the first request" });
    // The very first sample failed on the context limit, so progress is still
    // `Pending` even though `execute` had already written the row.
    let replay = build_current_turn_replay_message(
        Some(&person),
        "the first request",
        8_192,
        &CurrentTurnProgress::default(),
        CompactionResumeAction::Continue,
        &summary_text,
    );
    assert_eq!(replay.mode, CurrentUserReplayMode::Original);
    rebuilt.push(replay.message.clone().expect("replayed person row"));

    let committed = build_committed_replacement_history_from_rebuilt(&rebuilt, true);

    assert_eq!(committed.len(), 3);
    let kept = committed.last().expect("person row");
    assert_eq!(kept["role"], json!("user"));
    assert_eq!(kept["content"], json!("the first request"));
    assert_eq!(
        committed
            .iter()
            .filter(|row| row["content"] == json!("the first request"))
            .count(),
        1
    );
}

#[test]
fn live_and_committed_rows_share_the_same_normalized_bytes() {
    let summary_text = compaction_summary_text();
    let mut retained_rows = vec![json!({
        "role": "assistant",
        "content": "  step one  \nAssistant issued tool call(s): read_file\n",
    })];
    mark_retained_interaction_messages(&mut retained_rows);
    let before = retained_rows[0]["content"].as_str().unwrap().to_string();
    normalize_interaction_rows(&mut retained_rows);
    // Normalised exactly once, before the request is sent.
    assert_eq!(retained_rows[0]["content"], json!("step one"));
    assert_ne!(retained_rows[0]["content"], json!(before));

    let rebuilt = vec![
        json!({ "role": "system", "content": "frozen prompt" }),
        build_compaction_summary_message(&summary_text),
        retained_rows[0].clone(),
        generated_continuation_replay(&summary_text)
            .message
            .expect("generated continuation"),
    ];
    let committed = build_committed_replacement_history_from_rebuilt(&rebuilt, false);

    let live = rebuilt
        .iter()
        .filter(|row| row["role"] != json!("system"))
        .collect::<Vec<_>>();
    assert_eq!(live.len(), committed.len());
    for (live_row, committed_row) in live.iter().zip(committed.iter()) {
        assert_eq!(live_row["role"], committed_row["role"]);
        assert_eq!(
            live_row["content"], committed_row["content"],
            "the committed prefix must repeat the bytes the model was sent"
        );
    }

    // Normalising twice must not drift, or the next compaction would commit a
    // different prefix than the one it replayed.
    let mut again = retained_rows.clone();
    normalize_interaction_rows(&mut again);
    assert_eq!(again[0]["content"], retained_rows[0]["content"]);
}

#[test]
fn compaction_retained_observations_never_merge_with_or_count_as_a_person() {
    let observation = format!(
        "{OBSERVATION_PREFIX}{}",
        json!({"tool":"sample", "ok":true})
    );
    let messages = vec![
        json!({"role":"user","content":"first"}),
        json!({"role":"user", "content":observation}),
        json!({"role":"user","content":"second"}),
        json!({"role":"user","content":"third"}),
    ];
    let mut rows =
        collect_retained_tail_interaction_messages_for_compaction(&messages, None, 4, 4000);
    normalize_interaction_rows(&mut rows);
    let replay = build_committed_replacement_history_from_rebuilt(&rows, false);
    use crate::context_window::ContextUserKind::{Internal, Turn};
    assert_eq!(
        crate::context_window::classify_request_messages(&replay),
        vec![Turn, Internal, Turn, Turn]
    );
}
