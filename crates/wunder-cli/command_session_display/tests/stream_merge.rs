use super::*;

fn seq_result(seq: u64, stdout: &str, output: &str) -> serde_json::Value {
    json!({
        "tool": "command_session",
        "tool_call_id": "call_poll",
        "result": { "ok": true, "data": {
            "command_session_id": "cmd_1",
            "status": "running",
            "stdout": stdout,
            "stderr": "",
            "output": output,
            "seq": seq
        }}
    })
}

#[test]
fn streaming_overlap_strips_known_prefix_by_seq_without_splitting_chars() {
    let mut state = CommandSessionDisplayState::default();
    state
        .register_start(&json!({"command_session_id": "cmd_1", "command": "demo"}))
        .expect("start");
    for (seq, delta) in [(1u64, "你好\n"), (2, "世界\n")] {
        state
            .register_delta(&json!({
                "command_session_id": "cmd_1",
                "stream": "stdout",
                "delta": delta,
                "seq": seq
            }))
            .expect("delta");
    }
    let update = state
        .register_tool_result_all(&seq_result(3, "你好\n世界\n尾声\n", "你好\n世界\n尾声\n"))
        .pop()
        .expect("poll");
    assert_eq!(update.view.stdout, "你好\n世界\n尾声\n");
    assert_eq!(update.view.output, "你好\n世界\n尾声\n");
    let late = state
        .register_delta(&json!({
            "command_session_id": "cmd_1",
            "stream": "stdout",
            "delta": "世界\n",
            "seq": 2
        }))
        .expect("late delta");
    assert_eq!(late.view.stdout, "你好\n世界\n尾声\n");
}

#[test]
fn legitimately_repeated_output_with_new_seq_is_not_deleted() {
    let mut state = CommandSessionDisplayState::default();
    state
        .register_start(&json!({"command_session_id": "cmd_1", "command": "demo"}))
        .expect("start");
    for seq in [1u64, 2] {
        state
            .register_delta(&json!({
                "command_session_id": "cmd_1",
                "stream": "stdout",
                "delta": "ok\n",
                "seq": seq
            }))
            .expect("delta");
    }
    let update = state
        .register_tool_result_all(&seq_result(3, "ok\n", "ok\n"))
        .pop()
        .expect("poll");
    assert_eq!(update.view.stdout, "ok\nok\nok\n");
}

#[test]
fn duplicate_and_stale_sequences_do_not_append_twice() {
    let mut state = CommandSessionDisplayState::default();
    state
        .register_start(&json!({"command_session_id": "cmd_1", "command": "demo"}))
        .expect("start");
    let delta = json!({
        "command_session_id": "cmd_1",
        "stream": "stdout",
        "delta": "first\n",
        "seq": 1
    });
    state.register_delta(&delta).expect("delta");
    let duplicate = state.register_delta(&delta).expect("duplicate");
    assert_eq!(duplicate.view.stdout, "first\n");
    let update = state
        .register_tool_result_all(&seq_result(2, "first\nsecond\n", "first\nsecond\n"))
        .pop()
        .expect("poll");
    assert_eq!(update.view.stdout, "first\nsecond\n");
    let stale =
        state.register_tool_result_all(&seq_result(2, "first\nsecond\n", "first\nsecond\n"));
    assert_eq!(stale[0].view.stdout, "first\nsecond\n");
    let live = state
        .register_delta(&json!({
            "command_session_id": "cmd_1",
            "stream": "stdout",
            "delta": "third\n",
            "seq": 3
        }))
        .expect("new delta");
    assert_eq!(live.view.stdout, "first\nsecond\nthird\n");
}

#[test]
fn provenance_is_bounded_and_cleared_by_full_capture() {
    let mut state = CommandSessionDisplayState::default();
    state
        .register_start(&json!({"command_session_id": "cmd_1", "command": "demo"}))
        .expect("start");
    for seq in 1..=(MAX_LIVE_PROVENANCE_CHUNKS as u64 + 20) {
        state
            .register_delta(&json!({
                "command_session_id": "cmd_1",
                "stream": "stdout",
                "delta": "x",
                "seq": seq
            }))
            .expect("delta");
    }
    let record = state.records.get("cmd_1").expect("record");
    assert!(record.live_deltas.len() <= MAX_LIVE_PROVENANCE_CHUNKS);
    assert!(record.live_delta_chars <= MAX_LIVE_PROVENANCE_CHARS);
    state.register_tool_result_all(&json!({
        "tool": "execute_command",
        "tool_call_id": "call_1",
        "result": { "ok": true, "data": {
            "command_session_id": "cmd_1",
            "returncode": 0,
            "stdout": "final",
            "stderr": ""
        }}
    }));
    let record = state.records.get("cmd_1").expect("record");
    assert!(record.live_deltas.is_empty());
    assert!(record.seen_live_seqs.is_empty());
}

#[test]
fn exact_poll_ranges_only_fill_missing_sequences_across_streams() {
    let mut state = CommandSessionDisplayState::default();
    let command = "cmd_1";
    for (seq, stream, delta) in [(1, "stdout", "中"), (3, "stdout", "中")] {
        state.register_delta(&json!({"command_session_id": command, "stream": stream, "delta": delta, "seq": seq})).unwrap();
    }
    let payload = json!({"data": {
        "command_session_id": command, "seq": 4, "output": "中!中中",
        "output_ranges": [[1, "stdout", 0, 3], [2, "stderr", 3, 4], [3, "stdout", 4, 7], [4, "stdout", 7, 10]]
    }});
    state.register_tool_result_all(&payload);
    let record = state.records.get(command).unwrap();
    assert_eq!(record.stdout.preview(), "中中中");
    assert_eq!(record.stderr.preview(), "!");
    assert_eq!(record.output.preview().chars().count(), 4);
    state.register_tool_result_all(&payload);
    assert_eq!(
        state
            .records
            .get(command)
            .unwrap()
            .output
            .preview()
            .chars()
            .count(),
        4
    );
}
