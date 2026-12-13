use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn manual_compaction_charges_frozen_tools_before_choosing_summary_input() {
    let context = build_test_context_with_compaction_and_mock_limit(
        "manual_compaction_tool_budget",
        32_768,
        None,
        32_768,
    )
    .await;
    for (description_len, expect_tool_replay) in [(32, true), (18_000, false)] {
        let session_id = create_test_session(&context, "Manual compaction tool budget").await;
        run_pressure_rounds(&context, &session_id, 2, 320).await;
        let frozen_tools = json!([{
            "type": "function",
            "function": {
                "name": "test_tool",
                "description": "x".repeat(description_len),
                "parameters": {"type": "object", "properties": {}}
            }
        }]);
        context.state.workspace.save_session_tool_schema(
            &context.user_id,
            &session_id,
            &frozen_tools,
        );
        context.state.workspace.save_session_context_limit_hint(
            &context.user_id,
            &session_id,
            Some(8_192),
        );
        let model_calls = context.mock_state.total_calls.load(Ordering::SeqCst);

        let (_, event) = trigger_manual_compaction_and_wait(&context, &session_id).await;
        assert_eq!(event["max_context"], 8_192, "{event}");
        assert!(event["summary_failure_code"].is_null(), "{event}");
        assert_eq!(
            context.mock_state.total_calls.load(Ordering::SeqCst),
            model_calls + 1,
            "expected the summary to reach the model with description_len={description_len}"
        );
        let summary_request = context
            .mock_state
            .last_success_payload
            .lock()
            .expect("last success payload lock")
            .clone()
            .expect("summary request");
        if expect_tool_replay {
            assert_eq!(summary_request["tools"], frozen_tools);
        } else {
            assert!(summary_request["tools"].is_null());
        }
        let measured_context = context
            .state
            .monitor
            .get_record(&session_id)
            .expect("compacted session monitor")["context_tokens"]
            .as_i64()
            .expect("rebuilt context estimate");
        assert!(
            measured_context > approx_token_count(&frozen_tools.to_string()),
            "rebuilt request occupancy includes the frozen tools"
        );
        assert_eq!(
            context
                .state
                .workspace
                .load_session_tool_schema(&context.user_id, &session_id),
            Some(frozen_tools)
        );
    }
}
