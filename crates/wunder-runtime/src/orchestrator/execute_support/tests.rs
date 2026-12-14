use super::*;
use crate::core::llm_speed::LlmSpeedSummary;

#[test]
fn tool_timeout_never_advertises_blind_side_effect_retries() {
    let result = build_tool_timeout_result("execute_command", Some(Duration::from_secs(1)));
    let observation = result.to_compact_payload_with_token_budget("execute_command", Some(512));
    assert_eq!(observation["ok"], false);
    assert!(observation.to_string().contains("TOOL_TIMEOUT"));
    assert_eq!(observation["execution_outcome"], "unknown");
    assert_eq!(observation["retryable"], false);
    assert_eq!(result.data["execution_outcome"], "unknown");
    assert_eq!(result.data["error_meta"]["retryable"], false);
    assert!(result.data["error_meta"]["retry_after_ms"].is_null());
}

#[test]
fn command_timeout_reports_the_still_running_session() {
    let payload = build_tool_timeout_result("执行命令", Some(Duration::from_secs(60)));
    let enriched = attach_running_sessions(
        payload,
        "执行命令",
        vec![json!({
            "command_session_id": "cmd_fixture",
            "command": "render --jobs 4",
            "elapsed_ms": 61_000,
            "seq": 12
        })],
    );
    // 有活会话时必须说「还在跑」，模型据此继续等，而不是重跑。
    assert_eq!(enriched.data["execution_outcome"], "running");
    assert_eq!(enriched.data["still_running"], true);
    assert_eq!(
        enriched.data["sessions"][0]["command_session_id"],
        "cmd_fixture"
    );
    assert!(enriched.data["next_step_hint"]
        .as_str()
        .unwrap_or_default()
        .contains("命令会话"));
    assert!(enriched.error.contains("still running"));
    // 没有活会话时保持「结果未知」：不能凭空断言命令还在跑。
    let plain = attach_running_sessions(
        build_tool_timeout_result("执行命令", None),
        "执行命令",
        Vec::new(),
    );
    assert_eq!(plain.data["execution_outcome"], "unknown");
    assert!(plain.data["sessions"].is_null());
}

#[test]
fn desktop_max_rounds_keeps_a_loose_hard_cap() {
    let mut config = LlmModelConfig::default();
    assert_eq!(
        resolve_desktop_max_rounds(&config, false),
        i64::from(DESKTOP_MAX_MODEL_ROUNDS)
    );
    config.max_rounds = Some(50);
    assert_eq!(resolve_desktop_max_rounds(&config, false), 50);
    config.max_rounds = Some(5000);
    assert_eq!(
        resolve_desktop_max_rounds(&config, false),
        i64::from(DESKTOP_MAX_MODEL_ROUNDS),
        "再高的配置也不能让桌面版单轮无上限"
    );
}

#[test]
fn build_max_rounds_user_guidance_encourages_continue_or_raise_limit() {
    let answer = build_max_rounds_user_guidance(Some(10));
    assert!(!answer.trim().is_empty());
    assert!(answer.contains("10"));
    assert!(!answer.contains("{max_rounds}"));
}

#[test]
fn recover_from_context_overflow_when_code_matches() {
    let err = OrchestratorError::context_window_exceeded("context length exceeded".to_string());
    assert!(should_recover_from_context_overflow(&err));
}

#[test]
fn permanent_provider_rejection_never_enters_context_compaction() {
    let error = OrchestratorError::llm_request_rejected("context length exceeded".into());
    assert!(!should_recover_from_context_overflow(&error));
    assert!(!error.retryable());
    assert_eq!(error.recovery_action(), "fix_request");
}

#[test]
fn typed_unavailable_error_cannot_fall_back_to_context_compaction() {
    let error = OrchestratorError::llm_unavailable("context length exceeded".into());
    assert!(!should_recover_from_context_overflow(&error));
    assert!(error.retryable());
}

#[test]
fn recover_from_context_overflow_when_message_matches() {
    let err = OrchestratorError::internal("LLM call failed: context_length_exceeded".to_string());
    assert!(should_recover_from_context_overflow(&err));
}

#[test]
fn recover_from_context_overflow_when_prompt_too_long_phrase_matches() {
    let err = OrchestratorError::internal("model call failed: prompt too long".to_string());
    assert!(should_recover_from_context_overflow(&err));
}

#[test]
fn exception_turn_terminal_status_maps_user_busy_to_rejected() {
    let err = OrchestratorError::user_busy("busy".to_string());
    assert_eq!(turn_terminal_status_for_error(&err), "rejected");
}

#[test]
fn exception_approval_resolution_status_distinguishes_scope() {
    assert_eq!(
        approval_resolution_status_and_scope(ApprovalResponse::ApproveOnce),
        ("approved", "once")
    );
    assert_eq!(
        approval_resolution_status_and_scope(ApprovalResponse::ApproveSession),
        ("approved", "session")
    );
    assert_eq!(
        approval_resolution_status_and_scope(ApprovalResponse::Deny),
        ("denied", "none")
    );
}

#[test]
fn skip_context_overflow_recovery_for_other_errors() {
    let err = OrchestratorError::internal("LLM call failed: invalid api key".to_string());
    assert!(!should_recover_from_context_overflow(&err));
}

#[test]
fn merge_context_window_limit_hint_prefers_smaller_positive_limit() {
    assert_eq!(merge_context_window_limit_hint(None, None), None);
    assert_eq!(
        merge_context_window_limit_hint(Some(8192), None),
        Some(8192)
    );
    assert_eq!(
        merge_context_window_limit_hint(None, Some(4096)),
        Some(4096)
    );
    assert_eq!(
        merge_context_window_limit_hint(Some(8192), Some(4096)),
        Some(4096)
    );
}

#[test]
fn apply_context_window_limit_hint_caps_max_context() {
    let llm_config: LlmModelConfig = serde_json::from_value(json!({
        "provider": "openai",
        "model": "gpt-4.1",
        "max_context": 64000
    }))
    .expect("llm config");
    let hinted = apply_context_window_limit_hint(&llm_config, Some(8192));
    assert_eq!(hinted.max_context, Some(8192));
}

#[test]
fn apply_context_window_limit_hint_respects_default_when_context_is_unset_or_zero() {
    for max_context in [None, Some(0)] {
        let model = LlmModelConfig {
            max_context,
            ..Default::default()
        };
        let default_window = model.effective_max_context();
        let larger_hint =
            apply_context_window_limit_hint(&model, Some(i64::from(default_window) + 1));
        assert_eq!(larger_hint.effective_max_context(), default_window);
        let smaller_hint = apply_context_window_limit_hint(&model, Some(8192));
        assert_eq!(smaller_hint.effective_max_context(), 8192);
    }
}

#[test]
fn derive_recovery_context_window_limit_hint_halves_with_attempts() {
    let first = derive_recovery_context_window_limit_hint(64000, 1);
    let second = derive_recovery_context_window_limit_hint(64000, 2);
    let third = derive_recovery_context_window_limit_hint(64000, 3);
    assert!(first > second);
    assert!(second > third);
    assert!(third >= COMPACTION_SUMMARY_MESSAGE_MAX_TOKENS);
}

#[test]
fn resolve_user_content_for_persist_prefers_trimmed_message_in_context() {
    let messages = vec![
        json!({ "role": "system", "content": "system" }),
        json!({ "role": "user", "content": "trimmed question ...(truncated)" }),
    ];
    let fallback = json!({ "role": "user", "content": "raw giant question" });
    let content = resolve_user_content_for_persist(&messages, &fallback)
        .and_then(|value| value.as_str().map(ToString::to_string))
        .unwrap_or_default();
    assert_eq!(content, "trimmed question ...(truncated)");
}

#[test]
fn resolve_user_content_for_persist_falls_back_to_original_message() {
    let messages = vec![json!({ "role": "assistant", "content": "done" })];
    let fallback = json!({ "role": "user", "content": "raw question" });
    let content = resolve_user_content_for_persist(&messages, &fallback)
        .and_then(|value| value.as_str().map(ToString::to_string))
        .unwrap_or_default();
    assert_eq!(content, "raw question");
}

#[test]
fn extract_channel_display_question_override_reads_trimmed_value() {
    let overrides = json!({
        CHANNEL_DISPLAY_QUESTION_OVERRIDE_KEY: "  please compress this image  "
    });
    assert_eq!(
        extract_channel_display_question_override(Some(&overrides)).as_deref(),
        Some("please compress this image")
    );
    assert_eq!(extract_channel_display_question_override(None), None);
}

#[test]
fn tool_failure_signature_prefers_error_text() {
    let result = ToolResultPayload {
        ok: false,
        data: json!({"stderr":"ignored"}),
        error: "command failed".to_string(),
        sandbox: false,
        timestamp: Utc::now(),
        meta: None,
    };
    let signature = build_tool_failure_signature("read_file", &result);
    assert!(signature.contains("read_file"));
    assert!(signature.contains("command failed"));
}

#[test]
fn tool_failure_guard_answer_encourages_continue_from_current_progress() {
    let result = ToolResultPayload {
        ok: false,
        data: json!({}),
        error: String::new(),
        sandbox: false,
        timestamp: Utc::now(),
        meta: None,
    };
    let answer = build_tool_failure_guard_answer("read_file", &result, 3, 5);
    assert!(answer.contains("read_file"));
    assert!(answer.contains("3"));
    assert!(answer.contains("5"));
    assert!(!answer.trim().is_empty());
    assert!(!answer.contains("{tool_name}"));
    assert!(!answer.contains("{repeat_count}"));
    assert!(!answer.contains("{threshold}"));
}

#[test]
fn reroute_reason_allows_soft_reroute_within_budget() {
    let mut routed = HashSet::new();
    let first_fingerprint = "PRECHECK_A:111";
    let second_fingerprint = "PRECHECK_B:222";
    assert!(should_request_tool_failure_reroute(
        "tool_failure_reroute_required",
        0,
        first_fingerprint,
        &routed,
    ));
    routed.insert(first_fingerprint.to_string());
    assert!(should_request_tool_failure_reroute(
        "same_retryable_failure_exhausted",
        1,
        second_fingerprint,
        &routed,
    ));
    assert!(should_request_tool_failure_reroute(
        "same_non_retryable_failure",
        1,
        "PRECHECK_C:333",
        &routed,
    ));
    assert!(!should_request_tool_failure_reroute(
        "same_non_retryable_failure",
        1,
        first_fingerprint,
        &routed,
    ));
    assert!(!should_request_tool_failure_reroute(
        "same_non_retryable_failure",
        2,
        "PRECHECK_D:444",
        &routed,
    ));
    assert!(!should_request_tool_failure_reroute(
        "tool_failure_reroute_required",
        2,
        "PRECHECK_E:555",
        &routed,
    ));
}

#[test]
fn tool_failure_reroute_notice_is_structured_observation() {
    let stop = super::retry_governor::RetryStopDecision {
        reason: "tool_failure_reroute_required",
        fingerprint: "TOOL_TIMEOUT:deadbeef".to_string(),
        repeat_count: 1,
        same_tool_failures: 5,
        threshold: 5,
        retryable: true,
        error_code: "TOOL_TIMEOUT".to_string(),
        detail: "timeout while calling service".to_string(),
    };
    let notice = build_tool_failure_reroute_model_notice(
        "read_file",
        &stop,
        stop.repeat_count,
        stop.threshold,
        stop.detail.as_str(),
    );
    assert_eq!(
        notice.get("type").and_then(Value::as_str),
        Some("tool_failure_reroute_notice")
    );
    assert_eq!(notice.get("ok").and_then(Value::as_bool), Some(false));
    assert_eq!(
        notice.get("tool").and_then(Value::as_str),
        Some("read_file")
    );
    assert_eq!(
        notice.get("fingerprint").and_then(Value::as_str),
        Some("TOOL_TIMEOUT:deadbeef")
    );
    assert_eq!(notice.get("retryable").and_then(Value::as_bool), Some(true));
    let encoded = encode_observation_prefixed_json(&notice);
    assert!(encoded.starts_with(OBSERVATION_PREFIX));
    let payload = encoded.trim_start_matches(OBSERVATION_PREFIX);
    let parsed: Value =
        serde_json::from_str(payload).expect("reroute notice should serialize to json");
    assert_eq!(
        parsed.get("instruction").and_then(Value::as_str),
        Some(
            "Do not repeat the same failing call pattern. Re-plan using current observations and switch execution strategy."
        )
    );
}

#[test]
fn next_step_hint_guides_shell_heredoc_failures() {
    let hint = build_tool_failure_next_step_hint(
        &resolve_tool_name("execute_command"),
        "PRECHECK_SHELL_BAD_HEREDOC",
        "bash: line 1: EOF: No such file or directory",
    );
    assert!(hint.contains("write_file"));
}

#[test]
fn normalize_workspace_changed_path_strips_workspace_public_prefix() {
    let path =
        normalize_workspace_changed_path("/workspaces/alice__c__2/docs/readme.md", "alice__c__2")
            .expect("path");
    assert_eq!(path, "docs/readme.md");
}

#[test]
fn normalize_workspace_changed_path_ignores_windows_absolute_path() {
    let path = normalize_workspace_changed_path("C:/repo/demo.txt", "alice__c__2");
    assert!(path.is_none());
}

#[test]
fn extract_workspace_changed_paths_merges_meta_data_and_args() {
    let meta = json!({
        "changed_paths": [
            "/workspaces/alice__c__2/docs/a.md",
            "docs/b.md"
        ]
    });
    let data = json!({
        "files": [
            { "path": "docs/c.md" },
            { "to_path": "docs/d.md" }
        ]
    });
    let args = json!({
        "destination": "docs/archive",
        "paths": ["docs/e.md"]
    });
    let paths = extract_workspace_changed_paths(Some(&meta), &data, &args, "alice__c__2");
    let expected = HashSet::from([
        "docs/a.md".to_string(),
        "docs/b.md".to_string(),
        "docs/c.md".to_string(),
        "docs/d.md".to_string(),
        "docs/e.md".to_string(),
        "docs/archive".to_string(),
    ]);
    assert_eq!(paths.len(), expected.len());
    let actual = paths.into_iter().collect::<HashSet<_>>();
    assert_eq!(actual, expected);
}

#[test]
fn extract_workspace_changed_paths_reads_generated_resource_aliases() {
    let meta = json!({
        "public_path": "/workspaces/alice__c__2/images/output.png",
        "workspace_relative_path": "images/output.png",
        "outputPath": "reports/final.pdf"
    });
    let data = json!({
        "saved_path": "audio/result.mp3",
        "filePath": "video/result.mp4"
    });
    let args = json!({
        "targetPath": "images/output.png"
    });
    let paths = extract_workspace_changed_paths(Some(&meta), &data, &args, "alice__c__2");
    let expected = HashSet::from([
        "images/output.png".to_string(),
        "reports/final.pdf".to_string(),
        "audio/result.mp3".to_string(),
        "video/result.mp4".to_string(),
    ]);
    assert_eq!(paths.len(), expected.len());
    let actual = paths.into_iter().collect::<HashSet<_>>();
    assert_eq!(actual, expected);
}

#[test]
fn extract_container_id_from_workspace_id_recovers_suffix() {
    assert_eq!(
        extract_container_id_from_workspace_id("alice__c__7"),
        crate::storage::normalize_workspace_container_id(7)
    );
    assert_eq!(
        extract_container_id_from_workspace_id("alice__agent__demo"),
        crate::storage::DEFAULT_SANDBOX_CONTAINER_ID
    );
    assert_eq!(
        extract_container_id_from_workspace_id("alice"),
        crate::storage::USER_PRIVATE_CONTAINER_ID
    );
}

#[test]
fn read_audio_requires_hearing_and_limits_each_batch_across_aliases() {
    let names = HashSet::from(["听音工具".into(), "read_audio".into(), "读取文件".into()]);
    let calls = || {
        ["read_audio", "听音工具", "read_audio"]
            .into_iter()
            .map(|name| ToolCall {
                id: None,
                name: name.into(),
                function_name: None,
                arguments: json!({"path":"clip.wav"}),
            })
            .collect()
    };
    for hearing in [None, Some(false), Some(true)] {
        let model = LlmModelConfig {
            support_hearing: hearing,
            support_vision: Some(false),
            ..Default::default()
        };
        let allowed = filter_tool_names_by_model_capability(names.clone(), Some(&model));
        assert!(allowed.contains("读取文件"));
        let plan = build_planned_tool_calls(calls(), &allowed, None);
        if hearing == Some(true) {
            assert_eq!(plan.planned.len(), 3);
            assert!(plan.planned[..2]
                .iter()
                .all(|call| call.argument_error.is_none()));
            assert!(plan.planned[2].argument_error.is_some());
        } else {
            assert_eq!(plan.rejected.len(), 3);
            assert!(plan.planned.is_empty());
        }
    }
}

#[test]
fn build_planned_tool_calls_filters_disallowed_name() {
    let allowed = HashSet::from([resolve_tool_name("read_file")]);
    let calls = vec![
        ToolCall {
            id: None,
            name: "read_file".to_string(),
            function_name: None,
            arguments: json!({ "path": "Cargo.toml" }),
        },
        ToolCall {
            id: None,
            name: "2026-03-03".to_string(),
            function_name: None,
            arguments: json!({ "timestamp": "..." }),
        },
    ];
    let result = build_planned_tool_calls(calls, &allowed, None);
    assert_eq!(result.planned.len(), 1);
    assert_eq!(result.planned[0].name, resolve_tool_name("read_file"));
    assert_eq!(result.rejected.len(), 1);
    assert_eq!(result.rejected[0].name, "2026-03-03");
}

#[test]
fn build_planned_tool_calls_rejects_incomplete_arguments_before_execution() {
    let allowed = HashSet::from([resolve_tool_name("read_file")]);
    let result = build_planned_tool_calls(
        vec![ToolCall {
            id: None,
            name: "read_file".into(),
            function_name: None,
            arguments: json!({"raw":"{\"path\":\""}),
        }],
        &allowed,
        None,
    );
    assert!(result.planned.is_empty());
    assert_eq!(
        result
            .rejected
            .iter()
            .map(|call| call.reason)
            .collect::<Vec<_>>(),
        vec!["TOOL_ARGUMENTS_INCOMPLETE"]
    );
}

#[test]
fn build_planned_tool_calls_accepts_allowed_alias() {
    let allowed = HashSet::from([resolve_tool_name("final_response")]);
    let calls = vec![ToolCall {
        id: None,
        name: "final_response".to_string(),
        function_name: None,
        arguments: json!({ "content": "ok" }),
    }];
    let result = build_planned_tool_calls(calls, &allowed, None);
    assert_eq!(result.planned.len(), 1);
    assert_eq!(result.planned[0].name, resolve_tool_name("final_response"));
    assert!(result.rejected.is_empty());
}

#[test]
fn terminal_final_response_keeps_usable_content_and_leaves_executable_calls() {
    let final_call = |arguments| ToolCall {
        id: Some("call-final".into()),
        name: "final_response".into(),
        function_name: None,
        arguments,
    };
    let mut calls = vec![final_call(json!({"content":"", "answer":"completed"}))];
    assert_eq!(
        take_terminal_final_response(&mut calls).as_deref(),
        Some("completed")
    );
    assert!(calls.is_empty());

    let mut calls = vec![final_call(json!({"raw":"{\"content\":\""}))];
    assert_eq!(
        take_terminal_final_response(&mut calls).as_deref(),
        Some("")
    );
    assert!(
        calls.is_empty(),
        "incomplete terminal output must reach the empty-output guard"
    );

    let mut calls = vec![
        ToolCall {
            id: Some("call-write".into()),
            name: "write_file".into(),
            function_name: None,
            arguments: json!({"path":"fixture.txt", "content":"fixture"}),
        },
        final_call(json!({"content":"completed"})),
    ];
    assert_eq!(take_terminal_final_response(&mut calls), None);
    assert_eq!(
        calls.len(),
        2,
        "a terminal envelope must not bypass pending side effects"
    );
}

#[test]
fn build_planned_tool_calls_reports_unknown_tool_call() {
    let allowed = HashSet::from([resolve_tool_name("sample_tool")]);
    let calls = vec![ToolCall {
        id: None,
        name: "sample_tools".to_string(),
        function_name: None,
        arguments: json!({ "raw": "{\"calls\":[name\":\"sample_tool\"}" }),
    }];

    let result = build_planned_tool_calls(calls, &allowed, None);

    assert!(result.planned.is_empty());
    assert_eq!(result.rejected.len(), 1);
    assert_eq!(result.rejected[0].name, "sample_tools");
    assert_eq!(result.rejected[0].reason, "tool_not_allowed_or_unknown");
    assert!(result.rejected[0].arguments_preview.contains("calls"));
}

#[test]
fn invalid_tool_call_notice_instructs_repair_or_final_response() {
    let allowed = HashSet::from([
        resolve_tool_name("final_response"),
        resolve_tool_name("sample_tool"),
    ]);
    let rejected = vec![RejectedToolCall {
        name: "sample_tools".to_string(),
        resolved_name: "sample_tools".to_string(),
        reason: "tool_not_allowed_or_unknown",
        arguments_preview: "{\"raw\":\"bad\"}".to_string(),
    }];

    let notice = build_invalid_tool_call_model_notice(&rejected, &allowed, None);

    assert_eq!(notice.get("type"), Some(&json!("invalid_tool_call_notice")));
    let instruction = notice
        .get("instruction")
        .and_then(Value::as_str)
        .unwrap_or("");
    assert!(instruction.contains("final_response"));
    assert!(instruction.contains("valid JSON arguments"));
}

#[test]
fn invalid_tool_call_notice_separates_blocked_known_tool_from_unknown_name() {
    let allowed = HashSet::from([resolve_tool_name("final_response")]);
    let rejected = vec![
        RejectedToolCall {
            name: "read_image".to_string(),
            resolved_name: resolve_tool_name("read_image"),
            reason: "tool_not_allowed_or_unknown",
            arguments_preview: "{}".to_string(),
        },
        RejectedToolCall {
            name: "read_command".to_string(),
            resolved_name: "read_command".to_string(),
            reason: "tool_not_allowed_or_unknown",
            arguments_preview: "{}".to_string(),
        },
    ];

    let notice = build_invalid_tool_call_model_notice(&rejected, &allowed, None);

    assert_eq!(
        notice.get("known_but_not_allowed"),
        Some(&json!([resolve_tool_name("read_image")]))
    );
    assert_eq!(
        notice.get("unknown_tool_names"),
        Some(&json!(["read_command"]))
    );
    let instruction = notice
        .get("instruction")
        .and_then(Value::as_str)
        .unwrap_or("");
    assert!(instruction.contains("not enabled for this thread"));
    assert!(instruction.contains("do not exist"));
}

#[test]
fn responses_action_routes_to_existing_permission_and_replays_original_call() {
    let runtime = resolve_tool_name("memory_manager");
    let allowed = HashSet::from([runtime.clone()]);
    let tooling = super::super::prompt::FunctionTooling {
        tools: vec![json!({"type":"function", "function":{"name":"memory_list"}})],
        name_map: HashMap::from([("memory_list".into(), runtime.clone())]),
        display_map: HashMap::new(),
        action_bindings: HashMap::from([(
            "memory_list".into(),
            crate::tools::responses_actions::ActionBinding {
                fixed: Some(("action".into(), "list".into())),
                fields: vec!["limit".into()],
                required: Vec::new(),
            },
        )]),
    };
    let payload = json!([{"id":"call_list", "type":"function", "function":{
        "name":"memory_list", "arguments":"{\"limit\":1}"
    }}]);
    let parse = || {
        super::super::apply_tool_name_map(
            super::super::tool_calls::collect_tool_calls_from_payload(&payload),
            &tooling.name_map,
        )
    };
    let plan = build_planned_tool_calls(parse(), &allowed, Some(&tooling));
    assert!(plan.rejected.is_empty());
    assert_eq!(plan.planned[0].name, runtime);
    assert_eq!(plan.planned[0].function_name, "memory_list");
    assert!(plan.planned[0].argument_error.is_none());
    assert_eq!(
        plan.planned[0].call.arguments,
        json!({"action":"list", "limit":1})
    );
    assert!(
        build_planned_tool_calls(parse(), &HashSet::new(), Some(&tooling))
            .planned
            .is_empty()
    );

    let mut calls = parse();
    calls[0].arguments["content"] = json!("");
    let invalid = build_planned_tool_calls(calls, &allowed, Some(&tooling));
    assert!(invalid.planned[0]
        .argument_error
        .as_deref()
        .unwrap()
        .contains("content"));
    let notice = build_invalid_tool_call_model_notice(&[], &allowed, Some(&tooling));
    assert_eq!(notice["allowed_tool_names_sample"], json!(["memory_list"]));
    let history =
        build_assistant_history_snapshot(Some(&payload), &allowed, Some(&tooling.name_map));
    assert_eq!(history.persisted_tool_calls, Some(payload.clone()));
    assert_eq!(history.tool_calls, Some(payload));
}

#[test]
fn assistant_history_snapshot_drops_terminal_tool_calls() {
    let allowed = HashSet::from([
        resolve_tool_name("final_response"),
        resolve_tool_name("read_file"),
    ]);
    let payload = json!([
        {
            "id": "call_final",
            "type": "function",
            "function": {
                "name": "final_response",
                "arguments": "{\"content\":\"ok\"}"
            }
        },
        {
            "id": "call_read",
            "type": "function",
            "function": {
                "name": "read_file",
                "arguments": "{\"path\":\"a.txt\"}"
            }
        }
    ]);
    let snapshot = build_assistant_history_snapshot(Some(&payload), &allowed, None);
    let persisted = snapshot
        .persisted_tool_calls
        .expect("persisted tool calls should remain");
    let calls = persisted.as_array().expect("array");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["function"]["name"].as_str(), Some("read_file"));
}

#[test]
fn assistant_history_snapshot_omits_pure_terminal_payload() {
    let allowed = HashSet::from([resolve_tool_name("final_response")]);
    let payload = json!({
        "id": "call_final",
        "type": "function",
        "function": {
            "name": "final_response",
            "arguments": "{\"content\":\"ok\"}"
        }
    });
    let snapshot = build_assistant_history_snapshot(Some(&payload), &allowed, None);
    assert!(snapshot.tool_calls.is_none());
    assert!(snapshot.persisted_tool_calls.is_none());
}

#[test]
fn assistant_history_snapshot_keeps_single_tool_call_as_array() {
    let allowed = HashSet::from([resolve_tool_name("skill_call")]);
    let payload = json!([{
        "id": "call_skill",
        "type": "function",
        "function": {
            "name": "skill_call",
            "arguments": "{\"name\":\"generic_skill\"}"
        }
    }]);
    let snapshot = build_assistant_history_snapshot(Some(&payload), &allowed, None);
    let persisted = snapshot
        .persisted_tool_calls
        .expect("persisted tool calls should remain");
    let calls = persisted.as_array().expect("tool calls should stay array");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["type"], json!("function"));
}

#[test]
fn assistant_history_snapshot_preserves_original_tool_arguments_order() {
    let allowed = HashSet::from([resolve_tool_name("web_fetch")]);
    let payload = json!([{
        "id": "call_fetch",
        "type": "function",
        "function": {
            "name": "web_fetch",
            "arguments": "{\"url\":\"https://example.invalid/item\",\"extract_mode\":\"markdown\"}"
        }
    }]);
    let snapshot = build_assistant_history_snapshot(Some(&payload), &allowed, None);
    let persisted = snapshot
        .persisted_tool_calls
        .expect("persisted tool calls should remain");
    assert_eq!(persisted, payload);
}

#[test]
fn cancelled_generation_marker_applies_after_prompt_tail() {
    assert!(should_append_cancelled_generation_context_marker(&[
        json!({
            "role": "tool",
            "tool_call_id": "call_1",
            "content": "{}",
        })
    ]));
    assert!(should_append_cancelled_generation_context_marker(&[
        json!({
            "role": "user",
            "content": "question",
        })
    ]));
    assert!(!should_append_cancelled_generation_context_marker(&[
        json!({
            "role": "assistant",
            "content": "partial",
        })
    ]));
    assert!(!should_append_cancelled_generation_context_marker(&[]));
}

#[test]
fn resolve_db_query_tool_budget_uses_extended_only_for_full_scan_intent() {
    assert_eq!(
        resolve_db_query_tool_budget("please export all records"),
        EXTENDED_DB_QUERY_TOOL_BUDGET_PER_TURN
    );
    assert_eq!(
        resolve_db_query_tool_budget("show latest 100 records summary"),
        DEFAULT_DB_QUERY_TOOL_BUDGET_PER_TURN
    );
}

#[test]
fn build_tool_budget_guard_model_notice_contains_usage_snapshot() {
    let block = ToolBudgetBlock {
        kind: ToolBudgetBlockKind::DbQuery,
        limit: 2000,
        attempted: 2001,
        tool: "extra_mcp@db_query".to_string(),
    };
    let limits = ToolBudgetLimits {
        total: 10_000,
        db_query: 2000,
        memory_recall: 2000,
    };
    let usage = ToolBudgetUsage {
        total: 1200,
        db_query: 2000,
        memory_recall: 11,
    };
    let notice = build_tool_budget_guard_model_notice(&block, &limits, &usage);
    assert!(notice.contains("soft guard reached"));
    assert!(notice.contains("Attempted 2001 > limit 2000"));
    assert!(notice.contains("db_query=2000/2000"));
    assert!(notice.contains("extra_mcp@db_query"));
}

#[test]
fn build_round_usage_payload_keeps_context_occupancy_distinct_from_consumed_total() {
    let payload = build_round_usage_payload(
        &TokenUsage {
            input: 120,
            output: 80,
            total: 200,
            ..Default::default()
        },
        960,
        RoundInfo::new(3, 2),
    );
    assert_eq!(
        payload.get("total_tokens").and_then(Value::as_u64),
        Some(200)
    );
    assert_eq!(
        payload
            .get("request_consumed_tokens")
            .and_then(Value::as_u64),
        Some(200)
    );
    assert_eq!(
        payload
            .get("context_occupancy_tokens")
            .and_then(Value::as_i64),
        Some(960)
    );
    assert_eq!(payload.get("user_round").and_then(Value::as_i64), Some(3));
    assert_eq!(payload.get("model_round").and_then(Value::as_i64), Some(2));
}

#[test]
fn persisted_message_stats_include_round_usage_and_decode_speed() {
    let mut speed = TurnDecodeSpeedAccumulator::default();
    speed.record_summary(&LlmSpeedSummary::from_usage_and_durations(
        Some(10),
        Some(20),
        Some(0.25),
        Some(0.5),
    ));
    let stats = build_persisted_message_stats(
        &TokenUsage {
            input: 10,
            output: 20,
            total: 30,
            ..Default::default()
        },
        &TokenUsage {
            input: 30,
            output: 20,
            total: 50,
            ..Default::default()
        },
        Some(80),
        &speed,
        3.0,
        2,
        0,
        0,
    );

    assert_eq!(stats["round_usage"]["total_tokens"], json!(50));
    assert_eq!(stats["model_request_count"], json!(2));
    assert_eq!(stats["account_credits_consumed"], json!(0));
    assert_eq!(stats["contextTokens"], json!(80));
    assert_eq!(stats["decode_duration_total_s"], json!(0.5));
    assert_eq!(stats["avg_model_round_speed_tps"], json!(40.0));
}

#[test]
fn persisted_message_stats_merge_keeps_existing_message_metadata() {
    let merged = merge_persisted_message_stats_meta(
        &json!({ "type": "terminal", "panel": { "status": "pending" } }),
        json!({ "round_usage": { "total_tokens": 20 } }),
    );

    assert_eq!(merged["type"], json!("terminal"));
    assert_eq!(merged["panel"]["status"], json!("pending"));
    assert_eq!(
        merged["message_stats"]["round_usage"]["total_tokens"],
        json!(20)
    );
}

#[test]
fn approval_kind_for_tool_routes_exec_control_and_patch_tools() {
    assert_eq!(
        approval_kind_for_tool(&resolve_tool_name("execute_command")),
        ApprovalRequestKind::Exec
    );
    assert_eq!(
        approval_kind_for_tool(&resolve_tool_name("desktop_control")),
        ApprovalRequestKind::Control
    );
    assert_eq!(
        approval_kind_for_tool(&resolve_tool_name("read_file")),
        ApprovalRequestKind::Patch
    );
}

#[test]
fn approval_summary_for_tool_prefers_command_text_and_path_hints() {
    let execute_command = resolve_tool_name("execute_command");
    let write_file = resolve_tool_name("write_file");
    let desktop_control = resolve_tool_name("desktop_control");
    let exec_summary = approval_summary_for_tool(
        &execute_command,
        &json!({ "content": "  cargo test  " }),
        ApprovalRequestKind::Exec,
    );
    let patch_summary = approval_summary_for_tool(
        &write_file,
        &json!({ "path": "  docs/notes.md  " }),
        ApprovalRequestKind::Patch,
    );
    let control_summary = approval_summary_for_tool(
        &desktop_control,
        &json!({ "action": "click", "description": "  confirm button  " }),
        ApprovalRequestKind::Control,
    );

    assert_eq!(exec_summary, format!("{execute_command}: cargo test"));
    assert_eq!(patch_summary, format!("{write_file}: docs/notes.md"));
    assert_eq!(
        control_summary,
        format!("{desktop_control}: action=click confirm button")
    );
}

#[test]
fn approval_summary_for_tool_falls_back_to_tool_name_when_details_missing() {
    let execute_command = resolve_tool_name("execute_command");
    let write_file = resolve_tool_name("write_file");
    let desktop_control = resolve_tool_name("desktop_control");
    assert_eq!(
        approval_summary_for_tool(
            &execute_command,
            &json!({ "content": "   " }),
            ApprovalRequestKind::Exec,
        ),
        execute_command
    );
    assert_eq!(
        approval_summary_for_tool(
            &write_file,
            &json!({ "path": "   " }),
            ApprovalRequestKind::Patch,
        ),
        write_file
    );
    assert_eq!(
        approval_summary_for_tool(
            &desktop_control,
            &json!({ "wait_ms": 1200 }),
            ApprovalRequestKind::Control,
        ),
        format!("{desktop_control}: wait_ms=1200")
    );
}

#[test]
fn round_context_occupancy_keeps_only_explicit_snapshot() {
    let explicit = Some(7510);
    assert_eq!(resolve_round_context_occupancy_tokens(explicit, 3241), 7510);
    assert_eq!(resolve_round_context_occupancy_tokens(None, 3241), 3241);
    assert_eq!(resolve_round_context_occupancy_tokens(Some(-4), -11), 0);
}

#[test]
fn is_memory_recall_tool_call_matches_memory_manager_recall_action() {
    let tool_name = resolve_tool_name("memory_manager");
    let args = json!({ "action": "query", "query": "generic query" });
    assert!(is_memory_recall_tool_call(&tool_name, &args, &tool_name,));
    let add_args = json!({ "action": "add", "content": "generic content" });
    assert!(!is_memory_recall_tool_call(
        &tool_name, &add_args, &tool_name
    ));
}

#[test]
fn resolve_cached_memory_recall_result_respects_revision() {
    let tool_name = resolve_tool_name("memory_manager");
    let planned = PlannedToolCall {
        call: ToolCall {
            id: Some("call_1".to_string()),
            name: tool_name.clone(),
            function_name: None,
            arguments: json!({ "action": "recall", "query": "generic query" }),
        },
        name: tool_name.clone(),
        function_name: tool_name.clone(),
        argument_error: None,
    };
    let cache_key = normalize_memory_recall_query(Some("generic query")).expect("query key");
    let mut cache = HashMap::new();
    cache.insert(
        cache_key,
        CachedRecallResult {
            revision: 3,
            result: CachedToolResult {
                ok: true,
                data: json!({ "action": "recall", "count": 1 }),
                error: String::new(),
                sandbox: false,
                meta: None,
            },
        },
    );

    assert!(resolve_cached_memory_recall_result(&planned, &tool_name, &cache, 3).is_some());
    assert!(resolve_cached_memory_recall_result(&planned, &tool_name, &cache, 4).is_none());
}

#[test]
fn uses_native_tool_api_except_for_text_protocol() {
    assert!(uses_native_tool_api(ToolCallMode::FunctionCall));
    assert!(!uses_native_tool_api(ToolCallMode::ToolCall));
    // freeform 只改语法工具的输入形态，工具定义本身必须挂在请求的 tools 字段上，
    // 否则模型拿不到任何可调用工具，tool call 也不会进入工作过程。
    assert!(uses_native_tool_api(ToolCallMode::FreeformCall));
}

#[test]
fn args_with_approved_flag_preserves_object_payloads_and_wraps_scalars() {
    let object = args_with_approved_flag(&json!({ "path": "docs/readme.md" }));
    assert_eq!(object.get("approved").and_then(Value::as_bool), Some(true));
    assert_eq!(
        object.get("path").and_then(Value::as_str),
        Some("docs/readme.md")
    );

    let wrapped = args_with_approved_flag(&json!("raw"));
    assert_eq!(wrapped.get("approved").and_then(Value::as_bool), Some(true));
    assert_eq!(wrapped.get("raw").and_then(Value::as_str), Some("raw"));
}

#[test]
fn tool_call_mode_key_uses_config_values() {
    assert_eq!(
        tool_call_mode_key(ToolCallMode::FunctionCall),
        "function_call"
    );
    assert_eq!(tool_call_mode_key(ToolCallMode::ToolCall), "tool_call");
    assert_eq!(
        tool_call_mode_key(ToolCallMode::FreeformCall),
        "freeform_call"
    );
}

#[test]
fn infers_tool_call_mode_from_frozen_system_prompt() {
    assert_eq!(
        infer_tool_call_mode_from_frozen_system_prompt(
            "stable system\n\n<tools></tools>\n<tool_call>{}</tool_call>"
        ),
        Some(ToolCallMode::ToolCall)
    );
    assert_eq!(
        infer_tool_call_mode_from_frozen_system_prompt(
            "stable system\n\n[Tools Protocol]\nfreeform\n<tools></tools>\n<tool_call></tool_call>"
        ),
        Some(ToolCallMode::FreeformCall)
    );
    assert_eq!(
        infer_tool_call_mode_from_frozen_system_prompt("stable system without tools"),
        Some(ToolCallMode::FunctionCall)
    );
    assert_eq!(infer_tool_call_mode_from_frozen_system_prompt(" "), None);
}

#[cfg(feature = "sqlite-storage")]
async fn frozen_mode_test_state() -> (crate::state::AppState, tempfile::TempDir) {
    let directory = tempfile::tempdir().unwrap();
    let mut config = Config::default();
    config.storage.backend = "sqlite".into();
    config.storage.data_root = directory.path().join("data").to_string_lossy().into_owned();
    config.workspace.root = directory
        .path()
        .join("workspace")
        .to_string_lossy()
        .into_owned();
    config.skills.enabled.clear();
    let store = ConfigStore::new(directory.path().join("config.yaml"));
    store.update(|value| *value = config.clone()).await.unwrap();
    let state = crate::state::AppState::new_with_options(
        store,
        config,
        crate::state::AppStateInitOptions::cli_default().with_start_thread_runtime(false),
    )
    .unwrap();
    (state, directory)
}

#[cfg(feature = "sqlite-storage")]
#[tokio::test]
async fn frozen_tool_call_mode_uses_canonical_prompt_after_model_changes() {
    let (state, _directory) = frozen_mode_test_state().await;
    let orchestrator = &state.kernel.orchestrator;
    let prompt = "Fixture frozen instructions\n<tools></tools>\n<tool_call>{}</tool_call>";
    orchestrator
        .committer
        .freeze_session(
            "fixture-user",
            "fixture-thread",
            prompt,
            "fixture-workspace",
        )
        .await
        .unwrap();
    let mut config = LlmModelConfig {
        tool_call_mode: Some("function_call".into()),
        ..Default::default()
    };
    assert_eq!(
        orchestrator
            .resolve_frozen_session_tool_call_mode("fixture-user", "fixture-thread", &config)
            .await
            .unwrap(),
        ToolCallMode::ToolCall
    );
    config.tool_call_mode = Some("freeform_call".into());
    assert_eq!(
        orchestrator
            .resolve_frozen_session_tool_call_mode("fixture-user", "fixture-thread", &config)
            .await
            .unwrap(),
        ToolCallMode::ToolCall
    );
    assert_eq!(
        state
            .thread_store
            .session_meta(&wunder_core::thread_store::ThreadId::new("fixture-thread").unwrap())
            .await
            .unwrap()
            .initial_system_prompt,
        prompt
    );
}

#[cfg(feature = "sqlite-storage")]
#[tokio::test]
async fn frozen_tool_call_mode_initializes_from_model_before_first_rollout() {
    let (state, _directory) = frozen_mode_test_state().await;
    let config = LlmModelConfig {
        tool_call_mode: Some("freeform_call".into()),
        ..Default::default()
    };
    assert_eq!(
        state
            .kernel
            .orchestrator
            .resolve_frozen_session_tool_call_mode("fixture-user", "fixture-thread", &config)
            .await
            .unwrap(),
        ToolCallMode::FreeformCall
    );
    assert_eq!(
        state
            .workspace
            .load_session_frozen_tool_call_mode("fixture-user", "fixture-thread")
            .as_deref(),
        Some("freeform_call")
    );
}

#[cfg(feature = "sqlite-storage")]
#[tokio::test]
async fn frozen_tool_call_mode_keeps_synthetic_stress_prompt_on_native_protocol() {
    let (state, _directory) = frozen_mode_test_state().await;
    let spec = crate::storage::StressThreadSpec {
        session_id: "fixture-stress-thread".into(),
        title: "Fixture thread".into(),
        workspace_id: None,
        user_rounds: 1,
        model_rounds_per_turn: 1,
        seed: None,
        scenario: crate::storage::StressThreadScenario::Complex,
    };
    state
        .thread_store
        .generate_stress_thread("fixture-user", &spec, |_, _| {})
        .await
        .unwrap();
    let thread = wunder_core::thread_store::ThreadId::new(spec.session_id.clone()).unwrap();
    let initial = state.thread_store.session_meta(&thread).await.unwrap();
    assert!(initial
        .initial_system_prompt
        .contains("synthetic storage stress profile"));
    assert_eq!(
        initial
            .initial_memory
            .as_ref()
            .and_then(|value| value.get("profile"))
            .and_then(|value| value.as_str()),
        Some("storage-stress-v1")
    );
    assert!(state
        .workspace
        .load_session_frozen_tool_call_mode("fixture-user", &spec.session_id)
        .is_none());

    for configured in ["tool_call", "freeform_call"] {
        let config = LlmModelConfig {
            tool_call_mode: Some(configured.into()),
            ..Default::default()
        };
        assert_eq!(
            state
                .kernel
                .orchestrator
                .resolve_frozen_session_tool_call_mode("fixture-user", &spec.session_id, &config)
                .await
                .unwrap(),
            ToolCallMode::FunctionCall
        );
    }
    assert_eq!(
        state.thread_store.session_meta(&thread).await.unwrap(),
        initial
    );
}

#[cfg(feature = "sqlite-storage")]
#[tokio::test]
async fn frozen_tool_call_mode_does_not_replace_corrupt_canonical_prompt() {
    let (state, _directory) = frozen_mode_test_state().await;
    let orchestrator = &state.kernel.orchestrator;
    orchestrator
        .committer
        .freeze_session(
            "fixture-user",
            "fixture-thread",
            "Fixture frozen instructions",
            "fixture-workspace",
        )
        .await
        .unwrap();
    let relative: String = rusqlite::Connection::open_with_flags(
        state.thread_store.root().join("state_1.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap()
    .query_row(
        "SELECT rollout_path FROM canonical_threads WHERE thread_id=?1",
        ["fixture-thread"],
        |row| row.get(0),
    )
    .unwrap();
    std::fs::write(
        state.thread_store.root().join(relative),
        b"invalid metadata\n",
    )
    .unwrap();
    let config = LlmModelConfig {
        tool_call_mode: Some("freeform_call".into()),
        ..Default::default()
    };
    assert!(orchestrator
        .resolve_frozen_session_tool_call_mode("fixture-user", "fixture-thread", &config)
        .await
        .is_err());
    assert!(state
        .workspace
        .load_session_frozen_tool_call_mode("fixture-user", "fixture-thread")
        .is_none());
}

#[test]
fn tool_result_uses_only_ids_persisted_on_the_assistant_message() {
    let persisted = std::collections::HashSet::from(["call_persisted".to_string()]);
    assert_eq!(
        history_tool_call_id(Some("call_persisted"), &persisted).as_deref(),
        Some("call_persisted"),
        "id 已随 assistant tool_calls 落盘时必须继续携带，才能与结果配对"
    );
    assert_eq!(
        history_tool_call_id(Some("call_generated"), &persisted),
        None,
        "仅为执行补生成的 id 不能写进结果，否则历史会出现无配对的 tool 消息"
    );
    assert_eq!(history_tool_call_id(None, &persisted), None);
    assert_eq!(history_tool_call_id(Some("  "), &persisted), None);
}

#[test]
fn persisted_tool_call_id_accepts_string_and_numeric_ids() {
    assert_eq!(
        persisted_tool_call_id(&json!({"id": "call_a"})).as_deref(),
        Some("call_a")
    );
    assert_eq!(
        persisted_tool_call_id(&json!({"toolCallId": 42})).as_deref(),
        Some("42")
    );
    assert_eq!(persisted_tool_call_id(&json!({"id": "  "})), None);
    assert_eq!(persisted_tool_call_id(&json!({"name": "x"})), None);
}

#[test]
fn context_shrink_cause_prefers_the_thinking_budget_resend() {
    assert_eq!(
        classify_context_shrink_cause(true, false, false),
        "thinking_budget_resend"
    );
    assert_eq!(
        classify_context_shrink_cause(true, true, false),
        "thinking_budget_resend"
    );
    assert_eq!(
        classify_context_shrink_cause(false, true, false),
        "inline_images_omitted"
    );
    assert_eq!(
        classify_context_shrink_cause(false, false, false),
        "provider_accounting"
    );
    assert_eq!(
        classify_context_shrink_cause(false, false, true),
        "history_rewrite"
    );
}

#[test]
fn omitted_inline_image_placeholders_are_detected_in_request_messages() {
    let marker = crate::services::chat_payload_sanitizer::INLINE_IMAGE_OMITTED_TEXT;
    assert!(messages_omitted_inline_images(&[json!({
        "role": "user",
        "content": format!("look at this {marker}"),
    })]));
    assert!(messages_omitted_inline_images(&[json!({
        "role": "user",
        "content": [
            {"type": "text", "text": "latest screenshot"},
            {"type": "text", "text": marker},
        ],
    })]));
    assert!(!messages_omitted_inline_images(&[json!({
        "role": "user",
        "content": "plain text only",
    })]));
}

#[test]
fn assistant_history_snapshot_projects_model_copy_but_keeps_full_arguments() {
    let allowed = HashSet::from([resolve_tool_name("write_file")]);
    let body = "z".repeat(crate::services::history::HISTORY_WRITE_TOOL_ARGS_MAX_STRING_CHARS + 200);
    let payload = json!([{
        "id": "call_write",
        "type": "function",
        "function": {
            "name": "write_file",
            "arguments": json!({ "path": "film.js", "content": body }).to_string()
        }
    }]);
    let snapshot = build_assistant_history_snapshot(Some(&payload), &allowed, None);
    let persisted = snapshot
        .persisted_tool_calls
        .expect("persisted tool calls should remain");
    assert_eq!(persisted, payload, "落盘参数必须保留完整正文供重放");
    let model_calls = snapshot.tool_calls.expect("model copy");
    let arguments = model_calls[0]["function"]["arguments"]
        .as_str()
        .expect("arguments");
    assert!(arguments.contains(crate::services::history::HISTORY_ELIDED_ARG_KEY));
    assert!(arguments.len() < body.len());
}
