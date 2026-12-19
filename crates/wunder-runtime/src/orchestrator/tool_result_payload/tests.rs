use super::*;
use crate::orchestrator_constants::{TOOL_RESULT_HEAD_CHARS, TOOL_RESULT_TAIL_CHARS};

#[test]
fn goal_success_keeps_wrapup_for_scheduler_and_events_only() {
    let goal = json!({"id": "goal-1", "revision": 3, "phase": "complete", "remainingRounds": 2});
    let wrapup = json!({
        "kind": "complete",
        "objective": "Finish the sample task",
        "blocked_reason": null,
        "text": "Summarize the verified result"
    });
    let result = ToolResultPayload::from_value(json!({
        "goal": goal,
        "__wrapup": wrapup
    }));

    assert_eq!(
        result.to_compact_payload("goal")["data"],
        json!({"goal": goal})
    );
    assert_eq!(result.to_event_payload("goal")["data"]["__wrapup"], wrapup);
    assert_eq!(
        crate::services::goal::read_wrapup(&result.data).as_deref(),
        Some("Summarize the verified result")
    );
    assert_eq!(
        ToolResultPayload::from_value(json!({"goal": null})).to_compact_payload("goal")["data"],
        json!({"goal": null})
    );
}

#[test]
fn glob_projection_unwraps_model_tool_success_carrier() {
    let result = ToolResultPayload::from_value(json!({
        "ok": true,
        "data": {
            "action": "文件名匹配",
            "state": "completed",
            "summary": "Found 2 files.",
            "data": {
                "paths": ["assets/one.png", "assets/two.png"],
                "count": 2,
                "total_matched": 2,
                "truncated": false
            }
        }
    }));

    assert_eq!(
        result.to_compact_payload("glob")["data"],
        json!({
            "paths": ["assets/one.png", "assets/two.png"],
            "count": 2,
            "total_matched": 2,
            "truncated": false
        })
    );
    assert_eq!(
        result.to_event_payload("glob")["data"]["data"]["paths"],
        json!(["assets/one.png", "assets/two.png"]),
        "audit payload retains the original carrier"
    );
}

#[test]
fn list_files_projection_unwraps_model_tool_success_carrier() {
    let result = ToolResultPayload::from_value(json!({
        "ok": true,
        "data": {
            "action": "列出文件",
            "state": "completed",
            "summary": "Found entries.",
            "data": {"items": [{"name": "src", "type": "directory"}]}
        }
    }));

    assert_eq!(
        result.to_compact_payload("list_files")["data"],
        json!({"items": [{"name": "src", "type": "directory"}]})
    );
}

#[test]
fn desktop_observation_preserves_unsettled_frame_without_audit_details() {
    let result = ToolResultPayload::from_value(json!({
        "ok": true,
        "data": {
            "action": "left_click",
            "action_applied": true,
            "observation_stable": false,
            "observation_settled_ms": 1520,
            "screenshot_artifact": {"id": "desktop/frame.png", "mime": "image/png", "bytes": 64},
            "screenshot_path": "private/frame.png",
            "followup_prompt": "wait for the display to settle"
        }
    }));

    assert_eq!(
        result.to_compact_payload("desktop_control")["data"],
        json!({
            "action": "left_click",
            "action_applied": true,
            "observation_stable": false,
            "screenshot_artifact": {"id": "desktop/frame.png", "mime": "image/png", "bytes": 64}
        })
    );
    assert_eq!(
        result.to_event_payload("desktop_control")["data"]["observation_settled_ms"],
        1520
    );
}

#[test]
fn browser_attachment_is_compact_for_model_and_complete_in_events() {
    let content = json!([
        {"type":"text","text":"Captured screenshot."},
        {"type":"image","attachment":{"path":"browser/screenshots/sample.png","bytes":64}}
    ]);
    let result = ToolResultPayload::from_value(json!({
        "ok":true,"data":{"action":"screenshot","format":"png","target_id":"tab-1"},"content":content
    }));
    let event = result.to_event_payload("browser");
    assert_eq!(event["data"]["content"], content);
    assert_eq!(event["data"]["format"], "png");
    let observation = result.to_compact_payload("browser");
    assert_eq!(
        observation["data"]["artifact"],
        json!({"id":"browser/screenshots/sample.png","bytes":64})
    );
    assert!(observation["data"].get("content").is_none());
    assert!(observation["data"].get("format").is_none());
    let result = ToolResultPayload::from_value(json!({
        "ok":true,"data":{"content":"page text"},"content":content
    }));
    assert_eq!(result.data["content"], "page text");
    assert_eq!(result.data["content_blocks"], content);
}

#[test]
fn browser_failure_keeps_partial_progress_in_model_observation() {
    let result = ToolResultPayload::from_value(json!({
        "ok":false,"error":"Step failed", "content":[],
        "data":{"action":"batch","completed_steps":2,"failed_step":3,"results":[{"kind":"click"}]}
    }));
    let observation = result.to_compact_payload("browser");
    assert_eq!(observation["ok"], false);
    assert_eq!(observation["data"]["completed_steps"], 2);
    assert_eq!(observation["data"]["failed_step"], 3);
}

#[test]
fn browser_canonical_actions_are_projected_to_next_step_fields() {
    let navigate = ToolResultPayload::from_value(json!({
        "ok": true,
        "data": {"action":"navigate", "url": "https://example.invalid/next", "title": "Next", "tabs": [{"target_id":"tab-1"}]}
    }));
    assert_eq!(
        navigate.to_compact_payload("browser")["data"],
        json!({"url":"https://example.invalid/next", "title":"Next"})
    );

    let action = ToolResultPayload::from_value(json!({
        "ok": true,
        "data": {"action": "click", "kind": "click", "target_id": "tab-1", "ref": "e1", "url": "https://example.invalid/done", "snapshot": "large"}
    }));
    assert_eq!(
        action.to_compact_payload("browser")["data"],
        json!({"action":"click", "target_ref":"e1", "url":"https://example.invalid/done"})
    );
}

#[test]
fn browser_dialog_notice_survives_interaction_projection() {
    let result = ToolResultPayload::from_value(json!({
        "ok": true,
        "data": {
            "action": "click",
            "target_id": "tab-1",
            "url": "https://example.invalid/x",
            "dialogs": [
                {"type": "confirm", "message": "continue?", "handled": "dismissed", "armed": false}
            ],
            "notice": "confirm dialog \"continue?\" was dismissed."
        }
    }));
    let data = &result.to_compact_payload("browser")["data"];
    assert_eq!(
        data["notice"],
        json!("confirm dialog \"continue?\" was dismissed.")
    );
    assert_eq!(data["dialogs"][0]["handled"], json!("dismissed"));
    assert_eq!(data["dialogs"][0]["armed"], json!(false));
    assert_eq!(data["dialogs"][0]["type"], json!("confirm"));
}

#[test]
fn packaged_mcp_call_projects_remote_content_without_raw_blobs() {
    let oversized = "x".repeat(6_000);
    let result = ToolResultPayload::from_value(json!({
        "ok": true,
        "action": "mcp_package",
        "package_action": "call",
        "data": {
            "server": "remote",
            "tool": "inspect",
            "result": {
                "is_error": false,
                "content": [
                    {"type":"text", "text": oversized},
                    {"type":"image", "data":"aGVsbG8=", "mimeType":"image/png"},
                    {"type":"resource_link", "uri":"mcp://remote/report", "name":"report"}
                ],
                "structured_content": {
                    "visible": "ok",
                    "blob": "must-not-reach-model",
                    "rows": (0..20).collect::<Vec<_>>(),
                    "nested": {"a":{"b":{"c":{"d":{"leak":"hidden"}}}}}
                },
                "meta": {"provider_secret": "audit-only"}
            }
        }
    }));

    let event = result.to_event_payload("remote@__mcp_pack__");
    assert_eq!(
        event["data"]["result"]["meta"]["provider_secret"],
        "audit-only"
    );
    assert_eq!(event["data"]["result"]["content"][1]["data"], "aGVsbG8=");

    let observation = result.to_compact_payload("remote@__mcp_pack__");
    assert_eq!(observation["data"]["server"], "remote");
    assert_eq!(observation["data"]["tool"], "inspect");
    assert_eq!(observation["data"]["remote_error"], false);
    assert!(observation["data"]["content"][0]["text"]
        .as_str()
        .is_some_and(|text| text.len() < oversized.len()));
    assert!(observation["data"]["content"][1].get("data").is_none());
    assert_eq!(observation["data"]["content"][1]["mimeType"], "image/png");
    assert!(observation["data"]["structured_content"]
        .get("blob")
        .is_none());
    assert_eq!(
        observation["data"]["structured_content"]["rows"]
            .as_array()
            .unwrap()
            .len(),
        13
    );
    assert_eq!(
        observation["data"]["structured_content"]["nested"]["a"]["b"]["c"],
        json!({"__truncated":true})
    );
}

#[test]
fn command_success_drops_runtime_details() {
    let command = ToolResultPayload::from_value(json!({
        "ok": true,
        "data": {"results":[{"command":"echo ok", "returncode":0, "stdout":"ok", "stderr":"", "output_meta":{"total_bytes":2}}], "budget":{"max":1000}, "output_guard":{"truncated":false}}
    }));
    let command = command.to_compact_payload("execute_command");
    assert_eq!(command["data"]["exit_code"], 0);
    assert_eq!(command["data"]["stdout"], "ok");
    assert!(command["data"].get("budget").is_none());
    assert!(command["data"].get("output_guard").is_none());
}

#[test]
fn large_command_output_is_a_summary_with_saved_result_recovery() {
    // Each stream has to clear the inline budget on its own (8 KiB); a smaller
    // fixture would be projected verbatim and never exercise the fold.
    let mut stdout = String::new();
    stdout.push_str(&"out-early-aaaaaaaaaaaaaaaa\n".repeat(200));
    stdout.push_str(&"out-middle-bbbbbbbbbbbbbb\n".repeat(200));
    stdout.push_str(&"out-late-cccccccccccccccc\n".repeat(200));
    let mut stderr = String::new();
    stderr.push_str(&"warn-early-aaaaaaaaaaaaaaaa\n".repeat(200));
    stderr.push_str(&"warn-middle-bbbbbbbbbbbbbb\n".repeat(200));
    stderr.push_str(&"warn-late-cccccccccccccccc\n".repeat(200));
    let stdout_bytes = stdout.len() as u64;
    let stderr_bytes = stderr.len() as u64;
    let stdout_lines = stdout.lines().count() as u64;
    assert!(stdout_bytes > 8192);
    assert!(stderr_bytes > 8192);
    let handle = "tool-result:0123456789abcdef0123456789abcdef";
    let result = ToolResultPayload::from_value(json!({
        "ok": true,
        "action": "execute_command",
        "state": "completed",
        "summary": "Executed 1 commands.",
        "data": {
            "results": [{
                "command": "generate",
                "returncode": 0,
                "stdout": stdout,
                "stderr": stderr,
                "output_meta": {
                    "truncated": false,
                    "stdout": {"truncated": false, "total_bytes": stdout_bytes},
                    "stderr": {"truncated": false, "total_bytes": stderr_bytes}
                }
            }]
        },
        "meta": {"saved_result": {"handle": handle, "bytes": 9000, "expires_at": 2000000000}}
    }));
    let observation = result.to_compact_payload("execute_command");
    assert_eq!(observation["data"]["exit_code"], 0);
    assert_eq!(observation["data"]["truncated"], true);
    let stdout_summary = &observation["data"]["stdout_summary"];
    assert_eq!(stdout_summary["bytes"], json!(stdout_bytes));
    assert_eq!(stdout_summary["captured_lines"], json!(stdout_lines));
    assert_eq!(stdout_summary["omitted"], json!(true));
    // A folded stream keeps a head and tail so the caller need not re-read it.
    let head = stdout_summary["head"].as_str().expect("head preview");
    let tail = stdout_summary["tail"].as_str().expect("tail preview");
    assert!(head.starts_with("out-early-"), "head: {head}");
    assert!(head.lines().count() <= 3, "head lines: {head}");
    assert!(tail.ends_with("-cccccccccccccccc"), "tail: {tail}");
    assert!(observation["data"]["stderr_summary"]["head"]
        .as_str()
        .is_some_and(|text| text.starts_with("warn-early-")));
    assert!(observation["data"].get("stdout").is_none());
    assert!(observation["data"].get("stderr").is_none());
    assert_eq!(observation["result_handle"], handle);
    // Only a bounded head/tail is inline; the middle of the stream stays behind
    // the handle.
    assert!(!observation.to_string().contains("out-middle-"));
    assert!(!observation.to_string().contains("warn-middle-"));
}

#[test]
fn single_long_command_line_keeps_a_distinct_tail_preview() {
    let stdout = format!(
        "{}{}{}",
        "早".repeat(5000),
        "中".repeat(5000),
        "尾".repeat(5000)
    );
    let result = ToolResultPayload::from_value(json!({
        "ok": true,
        "action": "execute_command",
        "state": "completed",
        "data": {"results": [{"command": "generate", "returncode": 0, "stdout": stdout, "stderr": ""}]}
    }));
    let observation = result.to_compact_payload("execute_command");
    let summary = &observation["data"]["stdout_summary"];
    assert!(summary["head"].as_str().unwrap().starts_with('早'));
    let tail = summary["tail"].as_str().unwrap();
    assert!(!tail.is_empty());
    assert!(tail.ends_with('尾'));
    assert!(!tail.contains('早'));
}

#[test]
fn exited_command_session_preserves_an_explicit_null_exit_code() {
    for ok in [true, false] {
        let result = ToolResultPayload::from_value(json!({
            "ok": ok,
            "action": "command_session",
            "state": "completed",
            "data": {"status": "exited", "exit_code": null, "interrupted": true, "error": null}
        }));
        let observation = result.to_compact_payload("command_session");
        if ok {
            assert!(observation["data"]
                .as_object()
                .unwrap()
                .contains_key("exit_code"));
            assert_eq!(observation["data"]["interrupted"], true);
        } else {
            assert!(observation.as_object().unwrap().contains_key("exit_code"));
            assert_eq!(observation["interrupted"], true);
        }
        assert!(observation
            .pointer(if ok { "/data/exit_code" } else { "/exit_code" })
            .unwrap()
            .is_null());
    }
}

#[test]
fn ordinary_command_output_below_the_budget_stays_inline() {
    // The inline budget used to be 2 KiB, which folded ordinary `rg`/`git`
    // output and forced a handle round-trip. Keep daily-sized output verbatim.
    let stdout = "x".repeat(7 * 1024);
    let result = ToolResultPayload::from_value(json!({
        "ok": true,
        "action": "execute_command",
        "state": "completed",
        "summary": "Executed 1 commands.",
        "data": {
            "results": [{
                "command": "rg needle",
                "returncode": 0,
                "stdout": stdout,
                "stderr": ""
            }]
        }
    }));
    let observation = result.to_compact_payload("execute_command");
    assert_eq!(observation["data"]["stdout"], json!(stdout));
    assert!(observation["data"].get("stdout_summary").is_none());
    assert!(observation["data"].get("truncated").is_none());
}

#[test]
fn event_payload_keeps_projection_source_for_audit() {
    let result = ToolResultPayload::from_value(json!({
        "ok": true,
        "data": {"path":"notes.txt", "bytes":9, "existed":true, "previous_bytes":4, "lsp":{"state":"ok"}},
        "meta": {"duration_ms": 3, "trace_id":"trace"}
    }));
    let event = result.to_event_payload("write_file");
    assert_eq!(event["data"]["bytes"], 9);
    assert_eq!(event["data"]["previous_bytes"], 4);
    assert_eq!(event["meta"]["trace_id"], "trace");
    let model = result.to_compact_payload("write_file");
    assert_eq!(model["data"]["bytes"], 9);
    assert!(model.get("meta").is_none());
}

#[test]
fn browser_content_only_failure_is_not_treated_as_success() {
    let result = ToolResultPayload::from_value(json!({
        "ok":false,"error":"Browser failed", "content":[{"type":"text","text":"Browser failed"}]
    }));
    assert!(!result.ok);
    assert_eq!(result.error, "Browser failed");
    assert_eq!(result.data["content"][0]["type"], "text");
}

#[test]
fn browser_page_observation_keeps_text_and_truncation_without_page_noise() {
    let result = ToolResultPayload::from_value(json!({
        "ok":true, "data":{"action":"observe_text","target_id":"tab-1","truncated":true},
        "content":[{"type":"text","text":"{\"sample\":1}"}]
    }));
    let observation = result.to_compact_payload("browser");
    assert!(observation["data"].get("target_id").is_none());
    assert_eq!(observation["data"]["truncated"], true);
    assert_eq!(observation["data"]["text"], "{\"sample\":1}");
}

#[test]
fn compact_projection_unwraps_read_file_and_search_carriers() {
    let read = ToolResultPayload::from_value(json!({
        "ok": true,
        "data": {"action":"read_file", "state":"completed", "summary":"ok", "data": {
            "content":"line 1", "files":[{"path":"notes.md","read_lines":1,"total_lines":1}]
        }}
    }));
    assert_eq!(
        read.to_compact_payload("read_file")["data"]["content"],
        "line 1"
    );

    let search = ToolResultPayload::from_value(json!({
        "ok": true,
        "data": {"action":"search_content", "state":"completed", "summary":"ok", "data": {
            "query":"needle", "hits":[{"path":"notes.md","line":3,"content":"needle here"}]
        }}
    }));
    assert_eq!(
        search.to_compact_payload("search_content")["data"]["hits"][0]["path"],
        "notes.md"
    );
}

#[test]
fn compact_projection_keeps_search_paging_position() {
    // 续页要靠 offset/next_offset/total_matches：投影层一旦漏了它们，
    // 工具算得再准，模型看到的也只是「就这么多」。
    let search = ToolResultPayload::from_value(json!({
        "ok": true,
        "data": {"action":"search_content", "state":"completed", "summary":"ok", "data": {
            "query":"needle",
            "hits":[],
            "paths":["a.md","b.md"],
            "files_only": true,
            "total_matches": 31,
            "total_files": 3,
            "matched_file_count": 3,
            "returned_match_count": null,
            "offset": 0,
            "has_more": true,
            "next_offset": 2,
            "page_unit": "files",
            "max_matches": 2
        }}
    }));
    let projected = search.to_compact_payload("search_content");
    let data = &projected["data"];
    assert_eq!(data["total_matches"], 31);
    assert_eq!(data["total_files"], 3);
    assert_eq!(data["offset"], 0);
    assert_eq!(data["next_offset"], 2);
    assert_eq!(data["has_more"], true);
    assert_eq!(data["page_unit"], "files");
}

#[test]
fn compact_projection_web_fetch_keeps_content_and_drops_diagnostics() {
    let result = ToolResultPayload::from_value(json!({
        "ok": true,
        "data": {"url":"https://example.invalid", "title":"Example", "content":"body", "extractor":"internal", "fetched_at":"audit-only", "provider":"internal"}
    }));
    let data = result.to_compact_payload("web_fetch")["data"].clone();
    assert_eq!(data["url"], "https://example.invalid");
    assert_eq!(data["content"], "body");
    assert!(data.get("extractor").is_none());
    assert!(data.get("fetched_at").is_none());
}

#[test]
fn compact_projection_command_session_is_incremental_and_bounded() {
    let result = ToolResultPayload::from_value(json!({
        "ok": true,
        "data": {"action":"command_session", "state":"running", "data": {
            "command_session_id":"cmd-1", "status":"running", "seq":4,
            "stdout":"x".repeat(5000), "cwd":"audit-only", "command":"audit-only",
            "stdin_note":"still running"
        }}
    }));
    let data = result.to_compact_payload("command_session")["data"].clone();
    assert_eq!(data["command_session_id"], "cmd-1");
    assert_eq!(data["stdin_note"], "still running");
    // 5000 字符在单次轮询预算内应当完整保留。
    assert_eq!(data["stdout"].as_str().unwrap().chars().count(), 5000);
    assert!(data.get("cwd").is_none());
}

#[test]
fn compact_projection_read_image_returns_artifact_cards_only() {
    let result = ToolResultPayload::from_value(json!({
        "ok": true,
        "data": {"path":"frame.png", "resolved_path":"audit-only", "media_kind":"image", "size_bytes":12,
            "dimensions":{"width":1996,"height":1248,"view_width":1996,"view_height":1248},
            "result":{"frame_count":1,"attachments":[{"name":"frame.png","content_type":"image/png","public_path":"frames/frame.png","content":"base64-audit-only"}]}}
    }));
    let data = result.to_compact_payload("read_image")["data"].clone();
    assert_eq!(data["media_kind"], "image");
    assert_eq!(data["dimensions"]["width"], 1996);
    assert_eq!(data["dimensions"]["height"], 1248);
    assert!(data.get("resolved_path").is_none());
    assert!(data["artifacts"][0].get("content").is_none());
}

#[test]
fn test_truncate_tool_result_string() {
    let head_chars = 2;
    let tail_chars = 3;
    let input = "abcdefghijklmnopqrstuvwxyz";
    let value =
        truncate_tool_result_string(input, head_chars, tail_chars, TOOL_RESULT_TRUNCATION_MARKER);
    assert!(value.starts_with("ab"));
    assert!(value.ends_with("xyz"));
    assert!(value.contains(TOOL_RESULT_TRUNCATION_MARKER));
    assert_eq!(
        value.chars().count(),
        head_chars + tail_chars + TOOL_RESULT_TRUNCATION_MARKER.chars().count()
    );
}

#[test]
fn test_collect_truncation_reasons_from_value_detects_array_and_string() {
    let value = json!({
        "items": [
            "a",
            {"__truncated": true, "omitted_items": 10}
        ],
        "preview": format!("head{}tail", TOOL_RESULT_TRUNCATION_MARKER)
    });
    let reasons = collect_truncation_reasons_from_value(&value, TOOL_RESULT_TRUNCATION_MARKER);
    assert!(reasons.iter().any(|item| item == "array_items"));
    assert!(reasons.iter().any(|item| item == "string_chars"));
}

#[test]
fn test_observation_payload_is_compact_for_model_context() {
    let payload = ToolResultPayload {
        ok: true,
        data: json!({"items": ["a", "b"]}),
        error: String::new(),
        sandbox: false,
        timestamp: Utc::now(),
        meta: Some(json!({
            "normalized_transport_ok": true,
            "normalized_business_ok": true,
            "normalized_final_ok": true,
            "error_retryable": false,
            "duration_ms": 12,
            "truncated": true,
            "continuation_required": true,
            "continuation_hint": TRUNCATION_CONTINUATION_HINT,
        })),
    };

    let observation = payload.to_compact_payload("list_files");
    assert!(observation.get("timestamp").is_none());
    assert!(observation.get("final_ok").is_none());
    assert!(observation.get("transport_ok").is_none());
    assert!(observation.get("business_ok").is_none());
    assert!(observation.get("meta").is_none());
    let data = observation
        .get("data")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    assert_eq!(data.get("items"), Some(&json!(["a", "b"])));
}

#[test]
fn test_event_payload_keeps_meta_for_frontend() {
    let payload = ToolResultPayload {
        ok: false,
        data: json!({"error": "boom"}),
        error: "boom".to_string(),
        sandbox: false,
        timestamp: Utc::now(),
        meta: Some(json!({
            "normalized_transport_ok": true,
            "normalized_business_ok": false,
            "normalized_final_ok": false,
            "error_retryable": false,
            "error_code": "TOOL_BUSINESS_FAILED"
        })),
    };

    let event_payload = payload.to_event_payload("demo_tool");
    assert!(event_payload.get("timestamp").is_none());
    assert!(event_payload.get("meta").is_some());
    assert!(event_payload.get("final_ok").is_none());
    assert_eq!(
        event_payload.get("error_code").and_then(Value::as_str),
        Some("TOOL_BUSINESS_FAILED")
    );
}

#[test]
fn test_observation_payload_omits_duration_but_event_retains_it() {
    let payload = ToolResultPayload {
        ok: true,
        data: json!({"ok": true}),
        error: String::new(),
        sandbox: false,
        timestamp: Utc::now(),
        meta: Some(json!({
            "duration_ms": 1280,
            "error_retryable": false
        })),
    };

    let compacted = payload.to_compact_payload("demo_tool");
    assert!(compacted.get("duration_ms").is_none());
    assert_eq!(
        payload.to_event_payload("tool")["meta"]["duration_ms"],
        json!(1280)
    );
}

#[test]
fn test_observation_payload_keeps_compact_preflight_rewrite_summary() {
    let payload = ToolResultPayload {
        ok: true,
        data: json!({"stdout": "ok"}),
        error: String::new(),
        sandbox: false,
        timestamp: Utc::now(),
        meta: Some(json!({
            "preflight": {
                "status": "rewrite",
                "code": "PRECHECK_PYTHON_INDENTATION_NORMALIZED",
                "summary": "Auto-fixed before run: dedented common leading indentation; converted leading tabs to spaces.",
                "changes": [
                    "dedented common leading indentation",
                    "converted leading tabs to spaces"
                ],
                "diagnostics": [
                    {
                        "rule": "python.indent.global_offset",
                        "severity": "warn",
                        "message": "Detected global leading indentation (4 spaces); auto-dedented."
                    }
                ]
            }
        })),
    };

    let compacted = payload.to_compact_payload("sample_tool");
    let preflight = compacted
        .get("preflight")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    assert_eq!(
        preflight.get("status").and_then(Value::as_str),
        Some("rewrite")
    );
    assert_eq!(
            preflight.get("summary").and_then(Value::as_str),
            Some(
                "Auto-fixed before run: dedented common leading indentation; converted leading tabs to spaces."
            )
        );
    assert_eq!(
        preflight
            .get("changes")
            .and_then(Value::as_array)
            .map(|items| items.len()),
        Some(2)
    );
}

#[test]
fn test_failed_observation_payload_drops_data_and_preflight_noise() {
    let payload = ToolResultPayload {
        ok: false,
        data: json!({
            "tool": "sample_tool",
            "preflight": {
                "status": "reject",
                "code": "PRECHECK_PYTHON_INDENTATION",
                "summary": "Script preflight blocked: non-standard Python indentation detected.",
                "diagnostics": [
                    {
                        "rule": "python.indent.non_standard",
                        "severity": "error",
                        "message": "Line 35 uses indentation width 11.",
                        "hint": "Use consistent 4-space indentation or only tabs (not mixed)."
                    }
                ]
            },
            "error_meta": {
                "code": "PRECHECK_PYTHON_INDENTATION",
                "hint": "Use consistent 4-space indentation or only tabs (not mixed).",
                "retryable": false,
                "retry_after_ms": null
            }
        }),
        error: "Script preflight blocked: non-standard Python indentation detected.".to_string(),
        sandbox: true,
        timestamp: Utc::now(),
        meta: Some(json!({
            "error_code": "PRECHECK_PYTHON_INDENTATION",
            "error_retryable": false,
            "preflight": {
                "status": "reject",
                "summary": "Script preflight blocked: non-standard Python indentation detected."
            },
            "duration_ms": 25
        })),
    };

    let compacted = payload.to_compact_payload("sample_tool");
    assert!(compacted.get("data").is_none());
    assert!(compacted.get("preflight").is_none());
    assert!(compacted.get("sandbox").is_none());
    assert!(compacted.get("duration_ms").is_none());
    assert_eq!(
            compacted.get("error").and_then(Value::as_str),
            Some(
                "Script preflight blocked: non-standard Python indentation detected. Line 35 uses indentation width 11."
            )
        );
    assert_eq!(
        compacted.get("error_code").and_then(Value::as_str),
        Some("PRECHECK_PYTHON_INDENTATION")
    );
    assert_eq!(
        compacted.get("retryable").and_then(Value::as_bool),
        Some(false)
    );
}

#[test]
fn test_failed_execute_command_observation_uses_single_concise_error() {
    let payload = ToolResultPayload {
        ok: false,
        data: json!({
            "command": "python3 draw_heart.py",
            "returncode": 1,
            "stderr": "  File \"/tmp/draw_heart.py\", line 6\n    y = 13\nIndentationError: unindent does not match any outer indentation level\n",
            "error_meta": {
                "code": "TOOL_EXEC_NON_ZERO_EXIT",
                "hint": "命令返回非 0，请先根据 stderr 修正后再重试。",
                "retryable": false,
                "retry_after_ms": null
            }
        }),
        error: "命令退出码 1。".to_string(),
        sandbox: true,
        timestamp: Utc::now(),
        meta: Some(json!({
            "error_code": "TOOL_EXEC_NON_ZERO_EXIT",
            "error_retryable": false,
            "duration_ms": 105
        })),
    };

    let compacted = payload.to_compact_payload("执行命令");
    assert!(compacted.get("data").is_none());
    assert_eq!(
            compacted.get("error").and_then(Value::as_str),
            Some(
                "命令退出码 1。 stderr: File \"/tmp/draw_heart.py\", line 6 | y = 13 | IndentationError: unindent does not match any outer indentation level"
            )
        );
    assert_eq!(
        compacted.get("error_code").and_then(Value::as_str),
        Some("TOOL_EXEC_NON_ZERO_EXIT")
    );
}

#[test]
fn timed_out_command_with_output_is_reported_as_likely_applied() {
    // 超时前已经产生输出，说明命令确实执行过；这里若仍报 unknown，
    // 模型会误以为“什么都没发生”而直接重跑，把副作用做两遍。
    let payload = ToolResultPayload {
        ok: false,
        data: json!({
            "command": "python3 migrate.py",
            "timed_out": true,
            "stdout": "step 1 done\n",
            "execution_outcome": "likely_applied",
            "error_meta": {
                "code": "TOOL_EXEC_TIMEOUT",
                "hint": "Verify the outcome before retrying; side effects may already have occurred.",
                "retryable": false,
                "retry_after_ms": null
            }
        }),
        error: "命令执行超时。".to_string(),
        sandbox: true,
        timestamp: Utc::now(),
        meta: Some(json!({ "error_code": "TOOL_EXEC_TIMEOUT" })),
    };

    let compacted = payload.to_compact_payload("执行命令");
    assert_eq!(
        compacted.get("execution_outcome").and_then(Value::as_str),
        Some("likely_applied")
    );
    assert_eq!(
        compacted.get("retryable").and_then(Value::as_bool),
        Some(false)
    );
    let error = compacted
        .get("error")
        .and_then(Value::as_str)
        .unwrap_or_default();
    assert!(
        error.contains("Output was produced before the timeout"),
        "unexpected error text: {error}"
    );
    assert!(
        !error.contains("Outcome unknown"),
        "likely_applied 不应继续提示结果未知: {error}"
    );
}

#[test]
fn test_failed_execute_command_observation_keeps_both_streams() {
    // Build/test tools report diagnostics on stderr and a summary on stdout.
    // Dropping stdout here used to force a full re-run of the failing command.
    let payload = ToolResultPayload {
        ok: false,
        data: json!({
            "command": "cargo test",
            "returncode": 101,
            "stdout": "running 3 tests\ntest result: FAILED. 1 passed; 2 failed\n",
            "stderr": "thread 'x' panicked at src/lib.rs:12:5\nerror: test failed\n",
            "error_meta": {
                "code": "TOOL_EXEC_NON_ZERO_EXIT",
                "hint": "命令返回非 0，请先根据 stderr 修正后再重试。",
                "retryable": false,
                "retry_after_ms": null
            }
        }),
        error: "命令退出码 101。".to_string(),
        sandbox: false,
        timestamp: Utc::now(),
        meta: Some(json!({
            "error_code": "TOOL_EXEC_NON_ZERO_EXIT",
            "error_retryable": false,
            "duration_ms": 320
        })),
    };

    let compacted = payload.to_compact_payload("执行命令");
    let error = compacted
        .get("error")
        .and_then(Value::as_str)
        .unwrap_or_default();
    assert!(error.contains("stderr: "), "error: {error}");
    assert!(error.contains("panicked"), "error: {error}");
    assert!(error.contains("stdout: "), "error: {error}");
    assert!(error.contains("test result: FAILED"), "error: {error}");
}

#[test]
fn test_compact_payload_strips_ids_and_budget_noise() {
    let payload = ToolResultPayload {
        ok: true,
        data: json!({
            "query": "九段线",
            "path": "kb",
            "budget": {"max_matches": 200},
            "scope": {"kind": "workspace_local"},
            "scope_note": "local only",
            "meta": {"search": {"elapsed_ms": 20}},
            "hits": [{"path": "a.md", "line": 1, "content": "九段线"}],
            "matches": ["a.md:1:九段线"]
        }),
        error: String::new(),
        sandbox: false,
        timestamp: Utc::now(),
        meta: Some(json!({
            "error_retryable": false,
        })),
    };

    let mut compacted = payload.to_compact_payload("search_content");
    if let Value::Object(ref mut map) = compacted {
        map.insert(
            "tool_call_id".to_string(),
            Value::String("call_x".to_string()),
        );
        map.insert("trace_id".to_string(), Value::String("trace_x".to_string()));
        map.insert("model_round".to_string(), json!(2));
        map.insert("user_round".to_string(), json!(1));
    }
    strip_compact_payload_noise(&mut compacted, "search_content");

    let obj = compacted.as_object().cloned().unwrap_or_default();
    assert!(obj.get("tool_call_id").is_none());
    assert!(obj.get("trace_id").is_none());
    assert!(obj.get("model_round").is_none());
    assert!(obj.get("user_round").is_none());

    let data = obj
        .get("data")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    assert!(data.get("meta").is_none());
    assert!(data.get("budget").is_none());
    assert!(data.get("scope").is_none());
    assert!(data.get("scope_note").is_none());
    assert!(data.get("hits").is_some());
    assert!(data.get("matches").is_none());
}

#[test]
fn test_compact_large_tool_result_data_includes_preview() {
    let mut rows = Vec::new();
    for idx in 0..160 {
        rows.push(json!({
            "id": idx,
            "text": format!("row-{idx:03}-{}", "x".repeat(64)),
        }));
    }
    let value = json!({ "rows": rows });
    let chars = estimate_tool_result_chars(&value);
    let compacted = compact_large_tool_result_data(
        &value,
        chars,
        TOOL_RESULT_HEAD_CHARS,
        TOOL_RESULT_TAIL_CHARS,
        TOOL_RESULT_TRUNCATION_MARKER,
        true,
        &["char_budget".to_string()],
    );
    assert_eq!(
        compacted.get("truncated").and_then(Value::as_bool),
        Some(true)
    );
    assert_eq!(
        compacted
            .get("original_chars")
            .and_then(Value::as_u64)
            .unwrap_or_default() as usize,
        chars
    );
    let preview = compacted
        .get("preview")
        .and_then(Value::as_str)
        .unwrap_or("");
    assert!(!preview.is_empty());
    let reasons = compacted
        .get("truncation_reasons")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    assert!(reasons
        .iter()
        .any(|item| item.as_str() == Some("char_budget")));
    assert_eq!(
        compacted
            .get("continuation_required")
            .and_then(Value::as_bool),
        Some(true)
    );
    assert_eq!(
        compacted
            .get("continuation_hint")
            .and_then(Value::as_str)
            .unwrap_or(""),
        TRUNCATION_CONTINUATION_HINT
    );
}

#[test]
fn test_compact_large_tool_result_data_keeps_combined_truncation_reasons() {
    let value = json!({
        "items": ["file-0.md", {"__truncated": true, "omitted_items": 898}, "file-899.md"],
        "cursor": "0",
        "next_cursor": "900",
        "has_more": true
    });

    let mut reasons = collect_truncation_reasons_from_value(&value, TOOL_RESULT_TRUNCATION_MARKER);
    append_truncation_reason(&mut reasons, "char_budget");
    dedupe_truncation_reasons(&mut reasons);

    let compacted = compact_large_tool_result_data(
        &value,
        estimate_tool_result_chars(&value),
        TOOL_RESULT_HEAD_CHARS,
        TOOL_RESULT_TAIL_CHARS,
        TOOL_RESULT_TRUNCATION_MARKER,
        true,
        &reasons,
    );
    let reasons = compacted
        .get("truncation_reasons")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    assert!(reasons
        .iter()
        .any(|item| item.as_str() == Some("array_items")));
    assert!(reasons
        .iter()
        .any(|item| item.as_str() == Some("char_budget")));
}

#[test]
fn test_compact_observation_payload_marks_truncation_fields() {
    let text = "x".repeat(OBSERVATION_HEAD_CHARS + OBSERVATION_TAIL_CHARS + 80);
    let mut payload = json!({
        "tool": "extra_mcp@db_query",
        "ok": true,
        "data": {
            "structured_content": {
                "rows": [
                    {"text": text}
                ]
            }
        },
        "meta": {
            "duration_ms": 12
        }
    });

    compact_observation_payload(&mut payload, "执行命令");

    assert_eq!(
        payload.get("truncated").and_then(Value::as_bool),
        Some(true)
    );
    assert_eq!(
        payload
            .get("continuation_required")
            .and_then(Value::as_bool),
        None
    );
    assert!(
        payload
            .get("observation_output_chars")
            .and_then(Value::as_u64)
            .unwrap_or_default()
            > 0
    );
    assert!(payload.get("meta").is_none());
}

#[test]
fn test_compact_observation_payload_marks_continuation_when_resumable() {
    let text = "x".repeat(OBSERVATION_HEAD_CHARS + OBSERVATION_TAIL_CHARS + 80);
    let mut payload = json!({
        "tool": "extra_mcp@db_query",
        "ok": true,
        "data": {
            "structured_content": {
                "query_handle": "handle_123",
                "rows": [
                    {"text": text}
                ]
            }
        }
    });

    compact_observation_payload(&mut payload, "extra_mcp@db_query");

    assert_eq!(
        payload
            .get("continuation_required")
            .and_then(Value::as_bool),
        Some(true)
    );
    assert_eq!(
        payload.get("continuation_hint").and_then(Value::as_str),
        Some(TRUNCATION_CONTINUATION_HINT)
    );
}

#[test]
fn test_compact_observation_payload_marks_continuation_for_read_file() {
    let text = "x".repeat(OBSERVATION_HEAD_CHARS + OBSERVATION_TAIL_CHARS + 80);
    let mut payload = json!({
        "tool": "读取文件",
        "ok": true,
        "data": {
            "content": text,
            "meta": {
                "files": [
                    {
                        "path": "notes.md",
                        "used_default_range": true,
                        "read_lines": 2000,
                        "total_lines": 4907
                    }
                ],
                "read": {
                    "requested_files": 1,
                    "processed_files": 1
                }
            }
        }
    });

    compact_observation_payload(&mut payload, "读取文件");

    assert_eq!(
        payload
            .get("continuation_required")
            .and_then(Value::as_bool),
        Some(true)
    );
    assert_eq!(
        payload.get("continuation_hint").and_then(Value::as_str),
        Some(TRUNCATION_CONTINUATION_HINT)
    );
    let data = payload.get("data").and_then(Value::as_object);
    assert!(data.and_then(|value| value.get("meta")).is_none());
    assert!(data.and_then(|value| value.get("content")).is_some());
    let compacted = Value::Object(data.cloned().unwrap_or_default());
    let content = data
        .and_then(|value| value.get("content"))
        .and_then(Value::as_str)
        .unwrap_or("");
    assert!(content.contains(TOOL_RESULT_TRUNCATION_MARKER));
    assert!(estimate_tool_result_chars(&compacted) <= OBSERVATION_MAX_CHARS);
}

#[test]
fn test_compact_observation_payload_read_file_strips_read_output_notice() {
    let mut payload = json!({
        "tool": "读取文件",
        "ok": true,
        "data": {
            "content": "line1\nline2\n...(truncated read output, omitted 512 bytes)...",
            "meta": {
                "files": [
                    {
                        "path": "notes.md",
                        "read_lines": 2,
                        "total_lines": 100,
                        "complete": false
                    }
                ],
                "read": {
                    "requested_files": 1,
                    "processed_files": 1
                }
            }
        }
    });

    compact_observation_payload(&mut payload, "读取文件");

    let data = payload
        .get("data")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    assert_eq!(
        data.get("read_output_omitted_bytes")
            .and_then(Value::as_u64),
        Some(512)
    );
    assert_eq!(
        data.get("continuation_required").and_then(Value::as_bool),
        Some(true)
    );
    let content = data.get("content").and_then(Value::as_str).unwrap_or("");
    assert!(!content.contains("truncated read output"));
}

#[test]
fn test_compact_observation_payload_read_file_limits_content_without_marker() {
    let long_content = "x".repeat(8_000);
    let mut payload = json!({
        "tool": "读取文件",
        "ok": true,
        "data": {
            "content": long_content,
            "patch_usage_hint": "do not copy display markers",
            "meta": {
                "files": [
                    {
                        "path": "notes.md",
                        "read_lines": 800,
                        "total_lines": 2000,
                        "complete": false
                    }
                ],
                "read": {
                    "requested_files": 1,
                    "processed_files": 1
                }
            }
        }
    });

    compact_observation_payload(&mut payload, "读取文件");

    let data = payload
        .get("data")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    assert_eq!(
        data.get("continuation_required").and_then(Value::as_bool),
        None
    );
    assert_eq!(
        data.get("patch_usage_hint").and_then(Value::as_str),
        Some("do not copy display markers")
    );
    let content = data.get("content").and_then(Value::as_str).unwrap_or("");
    assert_eq!(content.chars().count(), 8_000);
    assert!(!content.contains(TOOL_RESULT_TRUNCATION_MARKER));
}

#[test]
fn test_compact_observation_payload_read_file_keeps_patch_usage_hint_from_flat_data() {
    let mut payload = json!({
        "tool": "读取文件",
        "ok": true,
        "data": {
            "content": ">>> notes.md\n1: alpha",
            "patch_usage_hint": "do not copy >>> path or N: prefixes",
            "files": [
                {
                    "path": "notes.md",
                    "read_lines": 1,
                    "total_lines": 4,
                    "complete": false
                }
            ]
        }
    });

    compact_observation_payload(&mut payload, "读取文件");

    let data = payload
        .get("data")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    assert_eq!(
        data.get("patch_usage_hint").and_then(Value::as_str),
        Some("do not copy >>> path or N: prefixes")
    );
    assert_eq!(data["files"][0]["path"], json!("notes.md"));
    assert_eq!(data["files"][0]["read_lines"], json!(1));
}

#[test]
fn test_compact_observation_payload_read_file_uses_unified_budget_for_large_content() {
    let long_content = "x".repeat(OBSERVATION_MAX_CHARS + 240);
    let mut payload = json!({
        "tool": "读取文件",
        "ok": true,
        "data": {
            "content": long_content,
            "meta": {
                "files": [
                    {
                        "path": "notes.md",
                        "read_lines": 800,
                        "total_lines": 2000,
                        "complete": false
                    }
                ],
                "read": {
                    "requested_files": 1,
                    "processed_files": 1
                }
            }
        }
    });

    compact_observation_payload(&mut payload, "读取文件");

    let data = payload.get("data").cloned().unwrap_or(Value::Null);
    assert_eq!(
        payload
            .get("continuation_required")
            .and_then(Value::as_bool),
        Some(true)
    );
    let maybe_content = data.get("content").and_then(Value::as_str);
    let maybe_preview = data.get("preview").and_then(Value::as_str);
    let visible = maybe_content.or(maybe_preview).unwrap_or("");
    assert!(visible.chars().count() > OBSERVATION_HEAD_CHARS);
    // The folded `content` already keeps its leading bytes; no duplicate
    // `content_head` preview may be emitted beside it.
    assert!(data.get("content_head").is_none());
    let content = data.get("content").and_then(Value::as_str).unwrap_or("");
    assert!(content.starts_with(&"x".repeat(1_200)));
    assert!(
        data.get("content_omitted_chars")
            .and_then(Value::as_u64)
            .unwrap_or_default()
            > 0
    );
}

#[test]
fn observation_truncated_read_includes_api_index() {
    let content = (0..330)
        .map(|index| {
            if index % 30 == 0 {
                format!("# Section {index}\n")
            } else {
                format!("line {index} {}\n", "x".repeat(900))
            }
        })
        .collect::<String>();
    assert!(content.chars().count() > OBSERVATION_MAX_CHARS);
    let mut payload = json!({
        "tool": "读取文件",
        "ok": true,
        "data": {
            "content": content,
            "files": [{"path": "big.md", "read_lines": 330, "total_lines": 330, "complete": true}]
        }
    });

    compact_observation_payload(&mut payload, "读取文件");

    let data = payload.get("data").cloned().unwrap_or(Value::Null);
    let index = data
        .get("api_index")
        .and_then(Value::as_array)
        .expect("api index");
    assert!(!index.is_empty());
    assert_eq!(data.get("api_index_file"), Some(&json!("big.md")));
    assert!(index[0].get("line").and_then(Value::as_u64).is_some());
    assert!(index[0].get("text").and_then(Value::as_str).is_some());
}

#[test]
fn test_compact_observation_payload_compacts_search_payload() {
    let hits = (0..12)
        .map(|idx| {
            json!({
                "path": format!("docs/{idx}.md"),
                "line": idx + 1,
                "content": format!("match-{idx}-{}", "x".repeat(240)),
                "before": [{"line": idx, "content": "context before"}],
                "after": [{"line": idx + 2, "content": "context after"}],
                "segments": [{"matched": true, "text": "match"}]
            })
        })
        .collect::<Vec<_>>();
    let mut payload = json!({
        "tool": "search_content",
        "ok": true,
        "data": {
            "query": "match",
            "query_mode": "literal",
            "path": "docs",
            "strategy": "literal_exact",
            "returned_match_count": 12,
            "matched_file_count": 12,
            "hits": hits,
            "matches": ["a:1:match", "b:2:match"],
            "meta": {"search": {"elapsed_ms": 20}},
            "scope": {"kind": "workspace_local"},
            "scope_note": "debug"
        }
    });

    compact_observation_payload(&mut payload, "search_content");

    let data = payload
        .get("data")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    assert!(data.get("meta").is_none());
    assert!(data.get("scope").is_none());
    assert!(data.get("scope_note").is_none());
    assert!(data.get("hits").and_then(Value::as_array).is_some());
    assert!(data.get("matches").is_none());
    let first_hit = data["hits"][0].as_object().cloned().unwrap_or_default();
    assert!(first_hit.get("content").is_none());
    assert!(first_hit
        .get("content_head")
        .and_then(Value::as_str)
        .is_some());
    assert!(first_hit
        .get("content_head")
        .and_then(Value::as_str)
        .is_some_and(|text| !text.contains(TOOL_RESULT_TRUNCATION_MARKER)));
    assert_eq!(first_hit["before"][0]["content"], json!("context before"));
    assert_eq!(first_hit["after"][0]["content"], json!("context after"));
}

#[test]
fn observation_preserves_array_types_and_semantic_fields() {
    let data = json!({"scope": "value", "meta": {"value": 1}, "items": [null, "", false, 0, [], {"timestamp": 3, "metrics": [1, 2]}]});
    let payload = ToolResultPayload::from_value(json!({"ok": true, "data": data}));
    assert_eq!(payload.to_compact_payload("external")["data"], data);
}

#[test]
fn command_rows_retain_followup_handles() {
    let mut data = json!({"results": [{
        "command": "operation", "returncode": 0, "stdout": "", "stderr": "",
        "command_session_id": "session", "status": "running", "command_index": 0
    }]});
    compact_command_observation_rows(&mut data, "执行命令");
    assert_eq!(
        data,
        json!({"results": [{
            "command": "operation", "returncode": 0,
            "command_session_id": "session", "status": "running"
        }]})
    );
}

#[test]
fn test_compact_observation_payload_samples_large_rows() {
    let rows = (0..24)
        .map(|idx| json!({ "employee_id": format!("E{idx:06}"), "eligible": "yes" }))
        .collect::<Vec<_>>();
    let mut payload = json!({
        "tool": "extra_mcp@db_query",
        "ok": true,
        "data": {
            "structured_content": {
                "ok": true,
                "row_count": 24,
                "rows": rows
            }
        }
    });

    compact_observation_payload(&mut payload, "extra_mcp@db_query");

    let data = payload.get("data").cloned().unwrap_or(Value::Null);
    assert!(data.get("rows").and_then(Value::as_array).is_some());
    assert_eq!(
        data.get("rows_sampled").and_then(Value::as_u64),
        Some(OBSERVATION_TABLE_SAMPLE_ROWS as u64)
    );
    assert_eq!(data.get("rows_omitted").and_then(Value::as_u64), Some(20));
}

#[test]
fn test_compact_observation_payload_preserves_truncated_wrapper_preview_budget() {
    let preview = "x".repeat(OBSERVATION_MAX_CHARS + 4_096);
    let mut payload = json!({
        "tool": "extra_mcp@db_query",
        "ok": true,
        "data": {
            "truncated": true,
            "original_chars": 4096,
            "preview": preview,
            "truncation_reasons": ["array_items", "char_budget"],
            "continuation_required": true,
            "continuation_hint": TRUNCATION_CONTINUATION_HINT
        }
    });

    compact_observation_payload(&mut payload, "extra_mcp@db_query");

    let data = payload.get("data").cloned().unwrap_or(Value::Null);
    let preview = data.get("preview").and_then(Value::as_str).unwrap_or("");
    let mut data_without_preview = data.as_object().cloned().unwrap_or_default();
    data_without_preview.remove("preview");
    let expected_budget = OBSERVATION_MAX_CHARS.saturating_sub(
        estimate_tool_result_chars(&Value::Object(data_without_preview))
            .saturating_add("preview".chars().count()),
    );
    assert!(preview.contains(TOOL_RESULT_TRUNCATION_MARKER));
    assert!(expected_budget > 18_000);
    assert_eq!(preview.chars().count(), expected_budget);
    assert!(estimate_tool_result_chars(&data) <= OBSERVATION_MAX_CHARS);
    assert_eq!(
        data.get("continuation_required").and_then(Value::as_bool),
        Some(true)
    );
    let reasons = data
        .get("truncation_reasons")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    assert!(reasons
        .iter()
        .any(|item| item.as_str() == Some("array_items")));
    assert!(reasons
        .iter()
        .any(|item| item.as_str() == Some("char_budget")));
}

#[test]
fn test_compact_observation_payload_bounds_skill_call_truncation() {
    let text = "x".repeat(OBSERVATION_MAX_CHARS + 500);
    let result = ToolResultPayload::from_value(json!({
        "tool": "技能调用",
        "ok": true,
        "data": {
            "skill_md": text,
            "truncated": true,
        }
    }));
    let payload = result.to_compact_payload("skill_read");

    assert_eq!(
        payload.get("truncated").and_then(Value::as_bool),
        Some(true)
    );
    assert!(payload.get("continuation_required").is_some());
    let data = payload.get("data").cloned().unwrap_or(Value::Null);
    assert!(estimate_tool_result_chars(&data) <= OBSERVATION_MAX_CHARS);
    assert!(result.to_event_payload("skill_read")["data"]["skill_md"]
        .as_str()
        .is_some_and(|value| value.chars().count() > OBSERVATION_MAX_CHARS));
}

#[test]
fn test_compact_observation_payload_bounds_large_browser_observation() {
    let text = "x".repeat(OBSERVATION_MAX_CHARS + 500);
    let result = ToolResultPayload::from_value(json!({
        "ok": true,
        "data": {"action":"observe_text", "text": text, "next_cursor": "cursor-2", "has_more": true}
    }));
    let observation = result.to_compact_payload("browser");
    assert_eq!(
        observation.get("truncated").and_then(Value::as_bool),
        Some(true)
    );
    assert_eq!(
        observation
            .get("continuation_required")
            .and_then(Value::as_bool),
        Some(true)
    );
    let data = observation.get("data").cloned().unwrap_or(Value::Null);
    assert!(estimate_tool_result_chars(&data) <= OBSERVATION_MAX_CHARS);
    assert!(result.to_event_payload("browser")["data"]["text"]
        .as_str()
        .is_some_and(|value| value.chars().count() > OBSERVATION_MAX_CHARS));
}

#[test]
fn test_compact_observation_payload_keeps_small_browser_projection_unmarked() {
    let result = ToolResultPayload::from_value(json!({
        "ok": true,
        "data": {"action": "click", "ref": "e1", "url": "https://example.invalid/next"}
    }));
    let observation = result.to_compact_payload("browser");
    assert!(observation.get("truncated").is_none());
    assert!(observation.get("observation_output_chars").is_none());
    assert_eq!(observation["data"]["action"], "click");
}

#[test]
fn browser_list_and_observation_projection_marks_omitted_items() {
    let tabs = (0..(OBSERVATION_BROWSER_TABS_LIMIT + 3))
        .map(|idx| json!({"target_id": format!("tab-{idx}"), "title": "tab"}))
        .collect::<Vec<_>>();
    let tab_result = ToolResultPayload::from_value(json!({
        "ok": true,
        "data": {"action": "tabs_list", "tabs": tabs}
    }));
    let tab_observation = tab_result.to_compact_payload("browser");
    assert_eq!(
        tab_observation["data"]["tabs"].as_array().unwrap().len(),
        OBSERVATION_BROWSER_TABS_LIMIT + 1
    );
    assert_eq!(tab_observation["data"]["omitted_tabs"], 3);
    assert_eq!(tab_observation["data"]["truncated"], true);

    let refs = (0..(OBSERVATION_BROWSER_REFS_LIMIT + 2))
        .map(|idx| json!({"ref": format!("e{idx}"), "role": "button"}))
        .collect::<Vec<_>>();
    let result = ToolResultPayload::from_value(json!({
        "ok": true,
        "data": {"action": "observe_refs", "snapshot": "- button \"Next\" [ref=e1]", "refs": refs}
    }));
    let observation = result.to_compact_payload("browser");
    // The snapshot line already names the ref; the old refs array repeated
    // every element and doubled the observation payload.
    assert!(observation["data"].get("refs").is_none());
    assert_eq!(observation["data"]["text"], "- button \"Next\" [ref=e1]");
    assert_eq!(
        result.to_event_payload("browser")["data"]["refs"]
            .as_array()
            .unwrap()
            .len(),
        OBSERVATION_BROWSER_REFS_LIMIT + 2
    );
}

#[test]
fn schedule_and_memory_list_projection_marks_omitted_items() {
    let jobs = (0..(OBSERVATION_SCHEDULE_JOBS_LIMIT + 2))
        .map(|idx| json!({"job_id": format!("job-{idx}"), "name": "job", "enabled": true}))
        .collect::<Vec<_>>();
    let schedule = ToolResultPayload::from_value(json!({
        "ok": true,
        "data": {"action": "list", "jobs": jobs}
    }));
    let schedule_observation = schedule.to_compact_payload("schedule_task");
    assert_eq!(schedule_observation["data"]["omitted_jobs"], 2);
    assert_eq!(schedule_observation["data"]["truncated"], true);

    let items = (0..(OBSERVATION_MEMORY_ITEMS_LIMIT + 1))
        .map(|idx| json!({"memory_id": format!("memory-{idx}"), "title": "item"}))
        .collect::<Vec<_>>();
    let memory = ToolResultPayload::from_value(json!({
        "ok": true,
        "data": {"action": "list", "items": items}
    }));
    let memory_observation = memory.to_compact_payload("memory_manager");
    assert_eq!(memory_observation["data"]["omitted_items"], 1);
    assert_eq!(memory_observation["data"]["truncated"], true);
}

#[test]
fn memory_display_detail_stays_out_of_the_model_observation() {
    // `data.detail`/`title` serve native cards only; the model keeps the
    // bounded identity fields plus the canonical action.
    let memory = ToolResultPayload::from_value(json!({
        "ok": true,
        "data": {
            "action": "add",
            "memory_id": "preftone",
            "saved": true,
            "title": "Reply language",
            "detail": "已保存记忆「Reply language」"
        }
    }));
    let observation = memory.to_compact_payload("memory_manager");
    assert_eq!(observation["data"]["action"], "add");
    assert_eq!(observation["data"]["memory_id"], "preftone");
    assert_eq!(observation["data"]["saved"], true);
    assert!(observation["data"].get("detail").is_none());
    assert!(observation["data"].get("title").is_none());
}

#[test]
fn schedule_memory_and_question_projection_unwrap_model_carrier() {
    let schedule = ToolResultPayload::from_value(json!({
        "ok": true,
        "data": {"action":"list", "state":"completed", "summary":"ok", "data": {
            "action":"list", "jobs":[{"job_id":"j1", "enabled":true}]
        }}
    }));
    assert_eq!(
        schedule.to_compact_payload("schedule_task")["data"]["jobs"][0]["job_id"],
        "j1"
    );

    let memory = ToolResultPayload::from_value(json!({
        "ok": true,
        "data": {"action":"list", "state":"completed", "summary":"ok", "data": {
            "action":"list", "items":[{"memory_id":"m1"}]
        }}
    }));
    assert_eq!(
        memory.to_compact_payload("memory_manager")["data"]["items"][0]["memory_id"],
        "m1"
    );

    let panel = ToolResultPayload::from_value(json!({
        "ok": true,
        "data": {"action":"question_panel", "state":"awaiting_input", "summary":"ok", "data": {
            "questions":[{"question":"q", "options":[{"label":"a"}]}]
        }}
    }));
    assert_eq!(
        panel.to_compact_payload("question_panel")["data"]["waiting_for_input"],
        true
    );
}

#[test]
fn browser_batch_evidence_results_survive_projection() {
    let result = ToolResultPayload::from_value(json!({
        "ok": true,
        "data": {
            "action": "batch",
            "completed_steps": 2,
            "url": "https://example.invalid/done",
            "results": [
                {"kind": "click", "target_id": "tab-1", "url": "https://example.invalid/1"},
                {"kind": "observe_text", "target_id": "tab-1", "url": "https://example.invalid/done",
                 "content": "result: ok", "has_more": false}
            ]
        }
    }));
    let observation = result.to_compact_payload("browser");
    assert_eq!(
        observation["data"]["results"][0],
        json!({"kind": "click", "target_id": "tab-1", "url": "https://example.invalid/1"})
    );
    assert_eq!(
        observation["data"]["results"][1],
        json!({"kind": "observe_text", "target_id": "tab-1", "url": "https://example.invalid/done",
               "has_more": false, "text": "result: ok"})
    );
}

#[test]
fn edit_view_keeps_line_numbered_content_in_model_observation() {
    let result = ToolResultPayload::from_value(json!({
        "ok": true,
        "action": "view",
        "state": "completed",
        "summary": "Viewed file.",
        "data": {"path": "src/main.rs", "kind": "file", "content": "     1\tfn main() {}"}
    }));
    let observation = result.to_compact_payload("文本编辑");
    assert_eq!(observation["data"]["path"], json!("src/main.rs"));
    assert_eq!(observation["data"]["kind"], json!("file"));
    assert_eq!(
        observation["data"]["content"],
        json!("     1\tfn main() {}")
    );
    assert!(observation["data"].get("changed").is_none());
}

#[test]
fn memory_detail_and_browser_batch_projection_bound_large_text() {
    let long_content = "x".repeat(OBSERVATION_MEMORY_CONTENT_CHARS + 100);
    let memory = ToolResultPayload::from_value(json!({
        "ok": true,
        "data": {"action": "get", "item": {"memory_id": "m1", "content": long_content}}
    }));
    let memory_observation = memory.to_compact_payload("memory_manager");
    assert_eq!(memory_observation["data"]["item"]["truncated"], true);
    assert_eq!(
        memory_observation["data"]["item"]["content_omitted_chars"],
        100
    );
    assert_eq!(
        memory_observation["data"]["item"]["content"]
            .as_str()
            .unwrap()
            .len(),
        OBSERVATION_MEMORY_CONTENT_CHARS
    );

    let long_snapshot = "s".repeat(OBSERVATION_BROWSER_TEXT_CHARS + 10);
    let batch = ToolResultPayload::from_value(json!({
        "ok": true,
        "data": {"action": "batch", "snapshot": long_snapshot}
    }));
    let batch_observation = batch.to_compact_payload("browser");
    assert_eq!(batch_observation["data"]["truncated"], true);
    assert_eq!(batch_observation["data"]["snapshot_omitted_chars"], 10);
}

#[test]
fn test_compact_observation_payload_write_file_keeps_change_summary_only() {
    let mut payload = json!({
        "tool": "写入文件",
        "ok": true,
        "data": {
            "path": "nai_long2.py",
            "bytes": 9297,
            "dry_run": false,
            "existed": false,
            "previous_bytes": 0
        },
        "meta": {
            "duration_ms": 4
        }
    });

    compact_observation_payload(&mut payload, "写入文件");
    strip_compact_payload_noise(&mut payload, "write_file");

    let data = payload
        .get("data")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    assert_eq!(
        data.get("path").and_then(Value::as_str),
        Some("nai_long2.py")
    );
    assert_eq!(data.get("changed"), Some(&json!(true)));
    assert_eq!(data.get("dry_run"), Some(&json!(false)));
    assert_eq!(data.get("bytes"), Some(&json!(9297)));
    assert!(data.get("existed").is_none());
    assert!(data.get("previous_bytes").is_none());
}

#[test]
fn write_carrier_never_replays_content_or_diff_to_the_model() {
    let result = ToolResultPayload::from_value(json!({
        "ok": true,
        "action": "write_file",
        "state": "completed",
        "summary": "Created file sample.txt.",
        "data": {
            "path": "sample.txt",
            "bytes": 24,
            "dry_run": false,
            "existed": false,
            "previous_bytes": 0,
            "files": [{"path": "sample.txt", "diff_blocks": [{"lines": [{"kind": "add", "text": "secret echo"}]}]}]
        }
    }));
    let observation = result.to_compact_payload("write_file");
    assert_eq!(
        observation["data"],
        json!({"path": "sample.txt", "bytes": 24, "dry_run": false, "changed": true})
    );
    assert!(!observation.to_string().contains("secret echo"));
}

#[test]
fn noop_write_reports_unchanged_and_warns_the_model() {
    let result = ToolResultPayload::from_value(json!({
        "ok": true,
        "action": "write_file",
        "state": "completed",
        "summary": "Updated file temp/fix.py.",
        "data": {
            "path": "temp/fix.py",
            "bytes": 12,
            "dry_run": false,
            "existed": true,
            "previous_bytes": 12,
            "added_lines": 0,
            "deleted_lines": 0,
            "changed_files": 1,
            "hunks_applied": 0
        }
    }));
    let observation = result.to_compact_payload("write_file");
    assert_eq!(
        observation["data"]["changed"],
        json!(false),
        "覆盖写同内容没有改动文件，不能报成变更"
    );
    assert_eq!(observation["data"]["no_op"], json!(true));
    assert!(observation["data"]["notice"]
        .as_str()
        .unwrap_or_default()
        .starts_with("no_op:"));
}

/// 预览从未写盘，`changed: true` 会让模型以为改动已经落盘而跳过真正写入。
#[test]
fn dry_run_preview_never_claims_the_file_changed() {
    let result = ToolResultPayload::from_value(json!({
        "ok": true,
        "action": "edit",
        "state": "dry_run",
        "summary": "Validated edit against temp/a.txt without writing content.",
        "data": {
            "path": "temp/a.txt",
            "dry_run": true,
            "added_lines": 1,
            "deleted_lines": 0,
            "changed_files": 1,
            "hunks_applied": 1
        }
    }));
    let observation = result.to_compact_payload("edit");
    assert_eq!(
        observation["data"]["changed"],
        json!(false),
        "预览没有写盘，不能报成已变更"
    );
    assert_eq!(observation["data"]["would_change"], json!(true));
    assert_eq!(observation["data"]["would_change_files"], json!(1));
    assert!(
        observation["data"].get("changed_files").is_none(),
        "changed:false 与 changed_files:1 并存会自相矛盾"
    );
    assert!(
        observation["data"].get("no_op").is_none(),
        "预览不是空写，不该给 no_op 提示"
    );
}

/// 预览的空写仍然要说清楚，否则模型会继续重复同一次预览。
#[test]
fn dry_run_preview_reports_no_pending_change_when_counts_are_empty() {
    let result = ToolResultPayload::from_value(json!({
        "ok": true,
        "action": "edit",
        "state": "dry_run",
        "summary": "Validated edit against temp/a.txt without writing content.",
        "data": {
            "path": "temp/a.txt",
            "dry_run": true,
            "added_lines": 0,
            "deleted_lines": 0,
            "changed_files": 1,
            "hunks_applied": 0
        }
    }));
    let observation = result.to_compact_payload("edit");
    assert_eq!(observation["data"]["changed"], json!(false));
    assert_eq!(observation["data"]["would_change"], json!(false));
}

#[test]
fn real_write_change_still_reports_changed_without_noop_notice() {
    let result = ToolResultPayload::from_value(json!({
        "ok": true,
        "action": "write_file",
        "state": "completed",
        "summary": "Updated file temp/fix.py.",
        "data": {
            "path": "temp/fix.py",
            "bytes": 12,
            "dry_run": false,
            "existed": true,
            "previous_bytes": 9,
            "added_lines": 2,
            "deleted_lines": 1,
            "changed_files": 1,
            "hunks_applied": 1
        }
    }));
    let observation = result.to_compact_payload("write_file");
    assert_eq!(observation["data"]["changed"], json!(true));
    assert!(observation["data"].get("no_op").is_none());
    assert!(observation["data"].get("notice").is_none());
}

#[test]
fn created_file_counts_as_changed_even_when_empty() {
    let result = ToolResultPayload::from_value(json!({
        "ok": true,
        "action": "write_file",
        "state": "completed",
        "summary": "Created file temp/empty.txt.",
        "data": {
            "path": "temp/empty.txt",
            "bytes": 0,
            "dry_run": false,
            "existed": false,
            "previous_bytes": 0,
            "added_lines": 0,
            "deleted_lines": 0,
            "changed_files": 1,
            "hunks_applied": 0
        }
    }));
    let observation = result.to_compact_payload("write_file");
    assert_eq!(observation["data"]["changed"], json!(true));
    assert!(observation["data"].get("no_op").is_none());
}

#[test]
fn write_with_unavailable_diff_keeps_conservative_changed() {
    let result = ToolResultPayload::from_value(json!({
        "ok": true,
        "action": "write_file",
        "state": "completed",
        "summary": "Updated file temp/large.bin.",
        "data": {
            "path": "temp/large.bin",
            "bytes": 4096,
            "dry_run": false,
            "existed": true,
            "previous_bytes": 4096,
            "added_lines": 0,
            "deleted_lines": 0,
            "changed_files": 1,
            "hunks_applied": 0,
            "diff_unavailable": "source_too_large"
        }
    }));
    let observation = result.to_compact_payload("write_file");
    assert_eq!(
        observation["data"]["changed"],
        json!(true),
        "diff 不可用时无法证明没变，保持原有计数口径"
    );
    assert!(observation["data"].get("no_op").is_none());
}

#[test]
fn test_compact_observation_payload_projects_apply_patch_to_change_counts() {
    let mut payload = json!({
        "tool": "apply_patch",
        "ok": true,
        "data": {
            "changed_files": 1,
            "added": 0,
            "updated": 1,
            "deleted": 0,
            "moved": 0,
            "hunks_applied": 1,
            "files": [
                {
                    "action": "update",
                    "path": "src/main.rs",
                    "to_path": null,
                    "hunks": 1,
                    "diff_blocks": [
                        {
                            "header": "@@ -1,1 +1,1 @@",
                            "lines": [
                                { "kind": "delete", "old_line": 1, "new_line": null, "text": "old" },
                                { "kind": "add", "old_line": null, "new_line": 1, "text": "new" }
                            ]
                        }
                    ]
                }
            ]
        }
    });

    compact_observation_payload(&mut payload, "apply_patch");

    let data = payload
        .get("data")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    assert_eq!(data.get("changed"), Some(&json!(true)));
    assert_eq!(data.get("changed_files"), Some(&json!(1)));
    assert_eq!(data.get("hunks_applied"), Some(&json!(1)));
    assert!(data.get("files").is_none());
}

#[test]
fn observation_keeps_content_siblings_and_pagination() {
    let data = json!({"content": "value", "next_cursor": "cursor", "total": 7, "has_more": true});
    let payload = ToolResultPayload::from_value(json!({"ok": true, "data": data}));
    assert_eq!(payload.to_compact_payload("external")["data"], data);
    let payload = ToolResultPayload::from_value(json!({"ok": true,
        "data": {"structured_content": {"items": [1]}},
        "meta": {"next_cursor": "cursor", "has_more": true, "truncated": true}
    }));
    let compacted = payload.to_compact_payload("external");
    assert_eq!(compacted["next_cursor"], json!("cursor"));
    assert_eq!(compacted["has_more"], json!(true));
    assert_eq!(compacted["truncated"], json!(true));
    assert_eq!(compacted["data"], json!({"items": [1]}));
}

#[test]
fn observation_failure_uses_stdout_and_failed_batch_row() {
    for data in [
        json!({"stderr": "", "stdout": "Error: invalid value", "returncode": 1}),
        json!({"results": [
            {"returncode": 0, "stdout": "complete"},
            {"returncode": 1, "stderr": "", "stdout": "Error: invalid value"}
        ]}),
    ] {
        let payload =
            ToolResultPayload::from_value(json!({"ok": false, "data": data, "error": "failed"}));
        assert_eq!(
            payload.to_compact_payload("execute_command"),
            json!({
                "tool": "execute_command", "ok": false, "error": "failed stdout: Error: invalid value"
            })
        );
    }
}

#[test]
fn native_arrays_cost_less_than_nested_jsonl_without_losing_values() {
    let rows = (0..24)
        .map(|index| json!({"index": index, "value": "value"}))
        .collect::<Vec<_>>();
    let native = json!({"items": rows});
    let legacy = json!({"items_count": rows.len(), "items_jsonl": rows.iter().map(Value::to_string).collect::<Vec<_>>().join("\n")});
    assert!(approx_token_count(&native.to_string()) < approx_token_count(&legacy.to_string()));
}

#[test]
fn scalar_structured_content_keeps_outer_cursor() {
    let payload = ToolResultPayload::from_value(json!({"ok": true, "data": {
        "structured_content": "value", "next_cursor": "cursor", "has_more": true
    }}));
    let result = payload.to_compact_payload("external");
    assert_eq!(result["data"], json!("value"));
    assert_eq!(result["next_cursor"], json!("cursor"));
    assert_eq!(result["has_more"], json!(true));
}

#[test]
fn observation_token_budget_bounds_full_serialized_envelope_and_keeps_cursor() {
    let result = ToolResultPayload::from_value(json!({
        "ok": true,
        "data": {
            "text": "中🙂".repeat(20_000),
            "next_cursor": "page-2",
            "has_more": true
        }
    }));

    let budget = 512;
    let observation = result.to_compact_payload_with_token_budget("browser", Some(budget));
    assert!(observation_token_count(&observation) <= budget);
    assert_eq!(observation["truncated"], true);
    assert_eq!(observation["data"]["truncated"], true);
    assert_eq!(observation["next_cursor"], "page-2");
    assert!(observation["recovery_hint"]
        .as_str()
        .unwrap()
        .contains("next_page_skips"));
    assert!(
        observation["data"]["omitted_bytes"]
            .as_u64()
            .unwrap_or_default()
            > 0
    );
}

#[test]
fn observation_token_budget_does_not_change_event_payload() {
    let text = "x".repeat(32_000);
    let result = ToolResultPayload::from_value(json!({"ok": true, "data": {"text": text}}));
    let observation = result.to_compact_payload_with_token_budget("browser", Some(256));

    assert!(observation_token_count(&observation) <= 256);
    assert!(result.to_event_payload("browser")["data"]["text"]
        .as_str()
        .is_some_and(|value| value.len() == 32_000));
}

#[test]
fn observation_preserves_opaque_cursor_exactly_or_omits_it_explicitly() {
    for (cursor, expected) in [
        ("opaque/".repeat(60), true),
        ("opaque/".repeat(2_000), false),
    ] {
        let result = ToolResultPayload::from_value(json!({"ok": true, "data": {
            "text": "value".repeat(8_000), "next_cursor": cursor, "has_more": true
        }}));
        let observation = result.to_compact_payload_with_token_budget("external", Some(512));
        assert!(observation_token_count(&observation) <= 512);
        if expected {
            assert_eq!(observation["next_cursor"], cursor);
        } else {
            assert!(observation.get("next_cursor").is_none());
            assert_eq!(observation["continuation_omitted"], true);
        }
        assert!(observation["recovery_hint"]
            .as_str()
            .unwrap()
            .contains("reread"));
    }
}

#[test]
fn observation_budget_keeps_failure_status_and_error_ends() {
    let error = format!("reason-start {} reason-end", "\"\\\n中🙂".repeat(10_000));
    let result = ToolResultPayload::from_value(json!({
        "ok": false, "error": error, "data": {},
        "meta": {"error_code": "TOOL_FAILED", "error_retryable": false}
    }));
    let observation = result.to_compact_payload_with_token_budget("external", Some(256));
    assert!(observation_token_count(&observation) <= 256);
    assert_eq!(observation["ok"], false);
    assert_eq!(observation["error_code"], "TOOL_FAILED");
    assert_eq!(observation["retryable"], false);
    let error = observation["error"].as_str().unwrap();
    assert!(error.starts_with("reason-start"));
    assert!(error.ends_with("reason-end"));
}

#[test]
fn observation_budget_retains_transport_loss_state() {
    for tool in ["browser", "execute_command", "external"] {
        let result = ToolResultPayload::from_value(json!({"ok": true, "data": {
            "truncated": true, "truncation_scope": "transport_safety", "recoverable": false,
            "preview": "value".repeat(8_000), "original_bytes": 2_000_000,
            "recovery_hint": "Full result was not stored."
        }}));
        let observation = result.to_compact_payload_with_token_budget(tool, Some(256));
        assert!(observation_token_count(&observation) <= 256);
        assert_eq!(observation["ok"], true);
        assert_eq!(observation["recoverable"], false);
        assert_eq!(observation["truncation_scope"], "transport_safety");
        assert!(observation["data"]["preview"]
            .as_str()
            .unwrap()
            .contains("value"));
    }
}

#[test]
fn saved_result_reference_survives_tight_budgets_for_success_and_failure() {
    let handle = "tool-result:0123456789abcdef0123456789abcdef";
    for ok in [true, false] {
        for budget in [256, 512, 2000] {
            let result = ToolResultPayload::from_value(json!({
                "ok": ok, "data": {"text": "中🙂\"\\\n".repeat(10_000)},
                "error": if ok {String::new()} else {"error-head ".to_string() + &"x".repeat(40_000) + " error-tail"},
                "meta": {"saved_result": {"handle": handle, "bytes": 200_000, "expires_at": 2_000_000_000}}
            }));
            let observation = result.to_compact_payload_with_token_budget("external", Some(budget));
            assert!(
                observation_token_count(&observation) <= budget,
                "{observation}"
            );
            assert_eq!(observation["result_handle"], handle);
            assert_eq!(observation["ok"], ok);
            assert_eq!(observation["recoverable"], true);
            assert!(observation["recovery_hint"]
                .as_str()
                .unwrap()
                .contains("read_file"));
        }
    }
}

#[test]
fn saved_result_read_keeps_same_handle_and_offset_when_page_is_reduced() {
    let handle = "tool-result:0123456789abcdef0123456789abcdef";
    let result = ToolResultPayload::from_value(json!({"ok": true, "data": {
        "result_read": true, "result_handle": handle, "offset": 4096,
        "content": "中🙂\"\\\n".repeat(1000), "next_offset": 14096, "has_more": true
    }}));
    let observation = result.to_compact_payload_with_token_budget("read_file", Some(256));
    assert!(observation_token_count(&observation) <= 256);
    assert_eq!(observation["result_handle"], handle);
    assert_eq!(observation["offset"], 4096);
    assert!(observation["recovery_hint"]
        .as_str()
        .unwrap()
        .contains("same offset"));
}

#[test]
fn omission_detection_includes_table_and_search_samples() {
    assert!(observation_has_omissions(
        &json!({"data":{"rows_omitted": 5}}),
        0
    ));
    assert!(observation_has_omissions(
        &json!({"data":{"hits":[{"__truncated":true}]}}),
        0
    ));
    assert!(!observation_has_omissions(
        &json!({"data":{"text":"done"}}),
        0
    ));
}

#[test]
fn failed_result_store_never_claims_recovery() {
    let result = ToolResultPayload::from_value(json!({"ok":true,
        "data":{"text":"x".repeat(20_000)}, "meta":{"result_store_failed":true}
    }));
    let observation = result.to_compact_payload_with_token_budget("external", Some(256));
    assert_eq!(observation["recoverable"], false);
    assert!(observation.get("result_handle").is_none());
}

#[test]
fn observation_array_preview_requires_rereading_the_current_page() {
    let result = ToolResultPayload::from_value(json!({"ok": true, "data": {
        "items": (0..40).collect::<Vec<_>>(), "next_cursor": "page-2"
    }}));
    let observation = result.to_compact_payload_with_token_budget("external", Some(512));
    assert_eq!(observation["truncated"], true);
    assert_eq!(observation["next_cursor"], "page-2");
    assert!(observation["recovery_hint"]
        .as_str()
        .unwrap()
        .contains("next_page_skips"));
}

#[test]
fn list_files_projection_keeps_directories_first_when_truncated() {
    let mut items = Vec::new();
    for index in 0..60 {
        items.push(json!(format!("file-{index:02}.txt")));
        if index < 4 {
            items.push(json!(format!("module-{index}/")));
        }
    }
    let raw = json!({
        "action": "列出文件",
        "state": "completed",
        "summary": "Listed entries.",
        "data": {"items": items, "has_more": false}
    });
    let projected = project_list_files_success(&raw).expect("list projection");
    let entries = projected["items"].as_array().expect("projected items");
    assert!(entries.len() <= OBSERVATION_MAX_ARRAY_ITEMS);
    for entry in entries.iter().take(4) {
        assert!(entry.as_str().is_some_and(|text| text.ends_with('/')));
    }
    let marker = entries.last().expect("omission marker");
    assert_eq!(marker["__truncated"], true);
    assert_eq!(marker["omitted_dirs"], 0);
    assert!(marker["omitted_files"].as_u64().unwrap_or(0) > 0);
    assert!(projected["hint"]
        .as_str()
        .is_some_and(|hint| hint.contains("top_level_only")));
}

#[test]
fn top_level_listing_returns_every_entry_inline_in_one_call() {
    let mut items = Vec::new();
    for index in 0..12 {
        items.push(json!(format!("module-{index:02}/")));
    }
    for index in 0..32 {
        items.push(json!(format!("file-{index:02}.txt")));
    }
    assert_eq!(items.len(), 44);
    let result = ToolResultPayload::from_value(json!({
        "ok": true,
        "data": {
            "action": "列出文件",
            "state": "completed",
            "summary": "Listed 44 entries.",
            "data": {
                "path": ".",
                "items": items,
                "returned": 44,
                "has_more": false,
                "top_level_only": true,
                "folders_first": true
            }
        }
    }));
    let payload = result.to_compact_payload("list_files");
    let data = &payload["data"];
    let entries = data["items"].as_array().expect("inline items");
    assert_eq!(entries.len(), 44, "all direct children must be inline");
    assert_eq!(entries[0], json!("module-00/"));
    assert_eq!(entries[43], json!("file-31.txt"));
    assert!(entries
        .iter()
        .all(|entry| entry.get("__truncated").is_none()));
    assert!(data.get("hint").is_none());
    assert!(data.get("omitted_files").is_none());
    assert_ne!(data["truncated"], json!(true));
    assert_ne!(payload["truncated"], json!(true));
}

#[test]
fn top_level_listing_over_inline_limit_stays_bounded_and_recoverable() {
    let items: Vec<Value> = (0..300)
        .map(|index| json!(format!("file-{index:03}.txt")))
        .collect();
    let raw = json!({
        "action": "列出文件",
        "state": "completed",
        "summary": "Listed 300 entries.",
        "data": {
            "items": items,
            "returned": 300,
            "has_more": false,
            "top_level_only": true
        }
    });
    let projected = project_list_files_success(&raw).expect("list projection");
    let entries = projected["items"].as_array().expect("projected items");
    assert_eq!(entries.len(), TOP_LEVEL_LIST_INLINE_MAX_ITEMS);
    let marker = entries.last().expect("omission marker");
    assert_eq!(marker["__truncated"], true);
    assert_eq!(
        marker["omitted_files"],
        json!(300 - (TOP_LEVEL_LIST_INLINE_MAX_ITEMS - 1))
    );
    let hint = projected["hint"].as_str().expect("recovery hint");
    assert!(hint.contains("result_handle"));
    assert!(!hint.contains("pass top_level_only=true"));
}

#[test]
fn read_file_projection_reports_one_truncation_reason() {
    let data = json!({
        "content": "line 1\nline 2\n",
        "files": [{
            "path": "sample.txt",
            "mode": "slice",
            "read_lines": 488,
            "total_lines": 676,
            "truncated_by_size": false,
            "complete": false
        }],
        "read_lines": 488,
        "total_lines": 676,
        "returned_bytes": 16300,
        "output_budget_hit": true,
        "output_budget_omitted_bytes": 342,
        "truncation_reason": "output_budget",
        "has_more": true,
        "next_line": 489,
        "continuation_required": true,
        "continuation_hint": "read a narrower window"
    });
    let compacted =
        compact_read_file_observation_data(data.as_object().expect("data object")).unwrap();
    assert_eq!(compacted["truncation_reason"], "output_budget");
    assert!(compacted.get("output_budget_hit").is_none());
    assert!(compacted["files"][0].get("truncated_by_size").is_none());
    assert_eq!(compacted["has_more"], true);
    assert_eq!(compacted["continuation_required"], true);
    assert_eq!(compacted["continuation_hint"], "read a narrower window");
}

#[test]
fn failure_summary_keeps_the_stream_head_with_focus_window() {
    let mut map = serde_json::Map::new();
    let stdout = (1..=10)
        .map(|index| ["E", &index.to_string()].concat())
        .collect::<Vec<_>>()
        .join("\n");
    map.insert("stdout".to_string(), json!(stdout));

    let summary = summarize_command_failure_stream(&map, "stdout").expect("summary");
    assert!(summary.starts_with("stdout: E1 | E2"), "{summary}");
    assert!(summary.contains("lines omitted"), "{summary}");
    assert!(summary.ends_with("E10"), "{summary}");
}

#[test]
fn failure_summary_stays_plain_for_short_streams() {
    let mut map = serde_json::Map::new();
    map.insert("stdout".to_string(), json!("only one line"));
    let summary = summarize_command_failure_stream(&map, "stdout").expect("summary");
    assert_eq!(summary, "stdout: only one line");
}

#[test]
fn search_observation_keeps_files_only_paths() {
    let payload = ToolResultPayload::from_value(json!({
        "hits": [],
        "query": "needle",
        "path": "src",
        "files_only": true,
        "paths": ["src/a.rs", "src/b.rs"],
        "matched_file_count": 2,
        "returned_match_count": null
    }));

    let compacted = payload.to_compact_payload("搜索内容");
    let data = &compacted["data"];
    assert_eq!(data["files_only"], json!(true), "{compacted}");
    assert_eq!(
        data["paths"],
        json!(["src/a.rs", "src/b.rs"]),
        "{compacted}"
    );
    assert!(
        data.get("returned_match_count").is_none(),
        "paths 模式不该再报命中行数: {compacted}"
    );
}

#[test]
fn search_observation_hides_the_default_files_only_flag() {
    let payload = ToolResultPayload::from_value(json!({
        "hits": [{"path": "src/a.rs", "line": 3, "content": "needle"}],
        "query": "needle",
        "files_only": false,
        "matched_file_count": 1,
        "returned_match_count": 1
    }));

    let compacted = payload.to_compact_payload("搜索内容");
    let data = &compacted["data"];
    assert!(data.get("files_only").is_none(), "{compacted}");
    assert_eq!(data["returned_match_count"], json!(1), "{compacted}");
}

#[test]
fn search_context_matches_widens_context_for_focused_hits() {
    let build = |context_match_limit: Option<u64>| {
        let mut data = json!({
            "query": "needle",
            "query_mode": "literal",
            "hits": [{
                "path": "src/a.rs",
                "line": 100,
                "content": "needle",
                "before": (0..8)
                    .map(|idx| json!({ "line": 90 + idx, "content": "before-line".to_string() }))
                    .collect::<Vec<_>>(),
                "after": (0..8)
                    .map(|idx| json!({ "line": 101 + idx, "content": "after-line".to_string() }))
                    .collect::<Vec<_>>()
            }]
        });
        if let Some(limit) = context_match_limit {
            data["context_match_limit"] = json!(limit);
        }
        let compacted = ToolResultPayload::from_value(json!({ "ok": true, "data": data }))
            .to_compact_payload("搜索内容");
        compacted["data"].clone()
    };

    // 给了上下文名额：单个命中可以带整段实现，不再被压成两行。
    let focused = build(Some(2));
    assert_eq!(focused["context_match_limit"], json!(2), "{focused}");
    assert_eq!(
        focused["hits"][0]["after"].as_array().map(Vec::len),
        Some(8)
    );
    assert_eq!(
        focused["hits"][0]["before"].as_array().map(Vec::len),
        Some(8)
    );

    // 没有名额时沿用「每处两行」的取样，避免所有命中都搬一遍同样的上下文。
    let unfocused = build(None);
    assert!(
        unfocused.get("context_match_limit").is_none(),
        "{unfocused}"
    );
    assert_eq!(
        unfocused["hits"][0]["after"].as_array().map(Vec::len),
        Some(2)
    );
}

#[test]
fn glob_projection_keeps_paths_clean_and_carries_paging() {
    let paths = (0..32)
        .map(|idx| format!("src/{idx}.rs"))
        .collect::<Vec<_>>();
    let payload = ToolResultPayload::from_value(json!({
        "ok": true,
        "data": {
            "pattern": "*.rs",
            "path": ".",
            "paths": paths,
            "count": 32,
            "total_matched": 244,
            "offset": 0,
            "next_offset": 32,
            "has_more": true,
            "truncated": true,
            "exclude": [],
            "include_ignored": false
        }
    }));

    let compacted = payload.to_compact_payload("文件名匹配");
    let data = &compacted["data"];
    let returned = data["paths"].as_array().expect("paths");
    // 32 条路径必须原样是字符串数组：不能混进截断占位对象。
    assert_eq!(returned.len(), 32, "{compacted}");
    assert!(returned.iter().all(Value::is_string), "{compacted}");
    assert_eq!(data["total_matched"], json!(244));
    assert_eq!(data["next_offset"], json!(32));
    assert_eq!(data["has_more"], json!(true));
    assert_eq!(data["offset"], json!(0));
}

#[test]
fn search_focused_context_survives_the_generic_array_sampler() {
    // 40 行上下文超过通用数组取样阈值（32），但指名了上下文名额后必须整段保留，
    // 否则「一次调用看清实现」又会被压回两次往返。
    let lines = (0..40)
        .map(|idx| json!({"line": 100 + idx, "content": "ctx".to_string()}))
        .collect::<Vec<_>>();
    let mut payload = json!({
        "tool": "search_content",
        "ok": true,
        "data": {
            "query": "needle",
            "query_mode": "literal",
            "context_match_limit": 1,
            "hits": [{
                "path": "src/a.rs",
                "line": 1,
                "content": "needle",
                "after": lines
            }]
        }
    });

    compact_observation_payload(&mut payload, "搜索内容");
    let after = payload["data"]["hits"][0]["after"]
        .as_array()
        .expect("after array");
    assert_eq!(after.len(), 40, "40 行上下文不该被再次取样");
    assert!(
        after.iter().all(|item| item.get("__truncated__").is_none()),
        "上下文数组里不该出现省略占位对象"
    );
}

/// 写类子命令曾经只在 carrier 的 `state` 上标预览、`data` 里漏 `dry_run`。
/// `ToolResultPayload` 会把 carrier 压平成内层 `data`（`state` 随之丢弃），
/// 所以这里直接对未压平的 carrier 验证投影的兜底识别。
#[test]
fn dry_run_state_marks_preview_even_without_the_data_flag() {
    let projected = project_file_write_success(&json!({
        "action": "insert",
        "state": "dry_run",
        "data": {
            "path": "temp/a.txt",
            "added_lines": 1,
            "deleted_lines": 0,
            "changed_files": 1,
            "hunks_applied": 1
        }
    }))
    .expect("projection");
    assert_eq!(projected["changed"], json!(false));
    assert_eq!(projected["would_change"], json!(true));
    assert!(projected.get("changed_files").is_none());
}

/// 写入回执与 unified diff 必须存活到模型投影：压缩后只剩计数就等于没有证据。
/// 回执已含行数、sha256 与语法结论，扁平副本不再重复回给模型。
#[test]
fn write_receipt_and_unified_diff_survive_the_projection() {
    let projected = project_file_write_success(&json!({
        "action": "write_file",
        "state": "completed",
        "data": {
            "path": "temp/sketch.py",
            "bytes": 24,
            "added_lines": 1,
            "deleted_lines": 1,
            "changed_files": 1,
            "hunks_applied": 1,
            "receipt": "file: temp/sketch.py (2 lines, 24 B, sha256: 9f3a1c2d4e5f)",
            "sha256": "9f3a1c2d4e5f",
            "lines": 2,
            "syntax": "OK (py_compile)",
            "history": "temp/.history/sketch.py@3",
            "unified_diff": "--- a/temp/sketch.py\n+++ b/temp/sketch.py\n-x = 1\n+x = 2",
            "unified_diff_truncated": false
        }
    }))
    .expect("projection");
    assert_eq!(
        projected["receipt"],
        json!("file: temp/sketch.py (2 lines, 24 B, sha256: 9f3a1c2d4e5f)")
    );
    for duplicated in ["lines", "sha256", "syntax"] {
        assert!(
            projected.get(duplicated).is_none(),
            "{duplicated} repeats the receipt: {projected}"
        );
    }
    assert_eq!(projected["history"], json!("temp/.history/sketch.py@3"));
    assert!(projected["unified_diff"]
        .as_str()
        .unwrap_or("")
        .contains("+x = 2"));
    assert_eq!(projected["changed"], json!(true));
}

#[test]
fn match_tier_and_batch_report_survive_the_projection() {
    // 定位档位与批量逐条结果是「怎么改的」唯一证据；投影白名单漏掉它们时，
    // 模型只看到 replacements/changed，等于容错与批量能力被静默吞掉。
    let projected = project_file_write_success(&json!({
        "action": "edit",
        "state": "completed",
        "data": {
            "path": "temp/sketch.rs",
            "replacements": 2,
            "changed_files": 1,
            "match": "indentation",
            "match_note": "按块内缩进归一匹配",
            "edits": [
                {"index": 1, "status": "applied", "replacements": 1, "match": "exact"},
                {"index": 2, "status": "applied", "replacements": 1, "match": "indentation"}
            ],
            "edits_applied": 2,
            "edits_missed": 1,
            "partial": true,
            "range": [12, 14],
            "range_shift": 2,
            "receipt": "file: temp/sketch.rs (2 lines, 24 B, sha256: 9f3a1c2d4e5f)"
        }
    }))
    .expect("projection");
    assert_eq!(projected["match"], json!("indentation"));
    assert_eq!(projected["match_note"], json!("按块内缩进归一匹配"));
    assert_eq!(projected["edits_applied"], json!(2));
    assert_eq!(projected["edits_missed"], json!(1));
    assert_eq!(projected["partial"], json!(true));
    assert_eq!(projected["range_shift"], json!(2));
    assert_eq!(projected["range"], json!([12, 14]));
    assert_eq!(
        projected["edits"].as_array().expect("step reports").len(),
        2
    );
}

#[test]
fn structured_check_and_undo_source_survive_the_projection() {
    // `check` 是给程序判定的结构化结论，`restored_*` 是撤销的来源；
    // 二者都必须在写入类观测压缩后仍然可见，否则模型只看到一行 syntax。
    let projected = project_file_write_success(&json!({
        "action": "undo_edit",
        "state": "completed",
        "data": {
            "path": "temp/sketch.py",
            "changed_files": 1,
            "syntax": "OK (py_compile)",
            "check": { "tool": "py_compile", "status": "ok" },
            "restored_from": "temp/.history/sketch.py@2",
            "cursor": 1
        }
    }))
    .expect("projection");
    assert_eq!(projected["check"]["status"], json!("ok"));
    assert_eq!(projected["check"]["tool"], json!("py_compile"));
    assert_eq!(projected["syntax"], json!("OK (py_compile)"));
    assert_eq!(
        projected["restored_from"],
        json!("temp/.history/sketch.py@2")
    );
    assert_eq!(projected["cursor"], json!(1));
}

/// 写入结果不做观察层压缩：大 diff 也必须完整到达模型，模型才不用重读文件。
#[test]
fn write_observation_keeps_the_whole_diff_without_compression() {
    let mut diff = String::from("--- a/big.html\n+++ b/big.html\n");
    for index in 0..400 {
        diff.push_str(&format!("+line {index}\n"));
    }
    let result = ToolResultPayload::from_value(json!({
        "tool": "写入文件",
        "ok": true,
        "data": {
            "action": "write_file",
            "state": "completed",
            "data": {
                "path": "big.html",
                "bytes": diff.len(),
                "changed": true,
                "changed_files": 1,
                "unified_diff": diff,
                "unified_diff_truncated": false
            }
        }
    }));
    // 预算给得很小：写入结果必须无视它，否则这里会被折叠成空预览。
    let observation = result.to_compact_payload_with_token_budget("write_file", Some(200));
    let payload_diff = observation["data"]["unified_diff"]
        .as_str()
        .unwrap_or_default();
    assert!(
        payload_diff.contains("+line 399"),
        "the full diff must survive: {observation}"
    );
    assert_ne!(observation["truncated"], json!(true));
    assert!(observation["data"]["preview"].is_null());
}

/// 文本编辑的写结果与写入文件同一口径：完整 diff 必须到达模型。
#[test]
fn text_edit_observation_keeps_the_whole_diff_without_compression() {
    let mut diff = String::from("--- a/big.html\n+++ b/big.html\n");
    for index in 0..400 {
        diff.push_str(&format!("+line {index}\n"));
    }
    let result = ToolResultPayload::from_value(json!({
        "tool": "文本编辑",
        "ok": true,
        "data": {
            "action": "edit",
            "state": "completed",
            "data": {
                "path": "big.html",
                "bytes": diff.len(),
                "changed": true,
                "changed_files": 1,
                "receipt": "file: big.html (400 lines, 4.0 KB, sha256: 9f3a1c2d4e5f)",
                "unified_diff": diff,
                "unified_diff_truncated": false
            }
        }
    }));
    let observation = result.to_compact_payload_with_token_budget("文本编辑", Some(200));
    let payload_diff = observation["data"]["unified_diff"]
        .as_str()
        .unwrap_or_default();
    assert!(
        payload_diff.contains("+line 399"),
        "the full diff must survive: {observation}"
    );
    assert_ne!(observation["truncated"], json!(true));
}

/// 但 `command=view` 是读结果：同一个工具不能借「写结果不压缩」把整份文件灌进上下文。
#[test]
fn text_edit_view_observation_still_obeys_the_budget() {
    let content: String = (0..2000)
        .map(|index| format!("{index:>4} line\n"))
        .collect();
    let result = ToolResultPayload::from_value(json!({
        "tool": "文本编辑",
        "ok": true,
        "data": {
            "action": "view",
            "state": "completed",
            "data": { "path": "a.txt", "kind": "file", "content": content }
        }
    }));
    let observation = result.to_compact_payload_with_token_budget("文本编辑", Some(200));
    let projected = observation["data"]["content"].as_str().unwrap_or_default();
    assert!(
        projected.len() < content.len(),
        "view must stay bounded: {observation}"
    );
    assert_eq!(observation["truncated"], json!(true));
}

#[test]
fn subagent_wait_and_history_preserve_answer_and_delivery_receipt() {
    let answer = format!("{}末尾", "回答".repeat(180));
    let result = ToolResultPayload::from_value(json!({"ok":true,"data":{
        "items":[{"run_id":"r","status":"success","summary":answer}],
        "messages":[{"role":"assistant","content":answer}],
        "message_id":"m","delivery":"queued_current_turn"
    }}));
    let view = result.to_compact_payload("子智能体控制");
    assert_eq!(view["data"]["items"][0]["summary"], answer);
    assert_eq!(view["data"]["messages"][0]["content"], answer);
    assert_eq!(view["data"]["delivery"], "queued_current_turn");
    assert_eq!(view["data"]["message_id"], "m");
}

#[test]
fn subagent_projection_dedupes_repeated_cards_without_losing_identity_or_answer() {
    let answer = "报告".repeat(2_000);
    let card = |index: usize| {
        json!({
            "session_id": format!("child-{index}"),
            "run_id": format!("run-{index}"),
            "dispatch_id": "dispatch-a",
            "task_path": format!("task/{index}"),
            "status": "success",
            "summary": answer
        })
    };
    let raw_data = json!({
        "dispatch_id": "dispatch-a",
        "status": "ok",
        "items": [card(0), card(1), card(2)],
        "selected_items": [card(0), card(1)],
        "settled_items": [card(1)],
        "winner_item": card(0),
        "selected_item": card(0),
        "messages": [{"role": "assistant", "content": answer}]
    });
    let raw_payload = json!({"tool": "子智能体控制", "ok": true, "data": raw_data.clone()});
    let raw_tokens = observation_token_count(&raw_payload);
    let result = ToolResultPayload::from_value(json!({"ok": true, "data": raw_data}));
    let observation = result.to_compact_payload("子智能体控制");
    let projected_tokens = observation_token_count(&observation);
    eprintln!("tool_fixture_tokens {raw_tokens} -> {projected_tokens}");
    assert!(
        projected_tokens * 3 < raw_tokens * 2,
        "expected >33% token reduction: raw={raw_tokens} projected={projected_tokens}"
    );

    let data = &observation["data"];
    assert_eq!(data["items"][0]["summary"], answer);
    assert_eq!(data["messages"][0]["content"], answer);
    assert!(data.get("all_items_selected").is_none());
    for (index, item) in data["selected_items"]
        .as_array()
        .expect("selected items")
        .iter()
        .enumerate()
    {
        assert_eq!(item["session_id"], json!(format!("child-{index}")));
        assert_eq!(item["status"], json!("success"));
        assert!(item.get("summary").is_none());
        assert_eq!(item["summary_ref"]["field"], json!("items"));
        assert_eq!(item["summary_ref"]["index"], json!(index));
    }
    assert_eq!(data["settled_items"][0]["summary_ref"]["index"], json!(1));
    assert_eq!(data["winner_item"]["summary_ref"]["index"], json!(0));
    assert_eq!(data["selected_item"]["summary_ref"]["index"], json!(0));
}

#[test]
fn subagent_projection_marks_all_selected_for_equivalent_compact_cards() {
    let answer = "相同结果".repeat(500);
    let result = ToolResultPayload::from_value(json!({
        "ok": true,
        "data": {
            "items": [{"session_id": "c1", "run_id": "r1", "status": "success", "result": answer}],
            "selected_items": [{"session_id": "c1", "run_id": "r1", "status": "success", "summary": answer}]
        }
    }));
    let view = result.to_compact_payload("子智能体控制");
    assert_eq!(view["data"]["all_items_selected"], json!(true));
    assert!(view["data"].get("selected_items").is_none());
    assert_eq!(view["data"]["items"][0]["summary"], json!(answer));
}

#[test]
fn search_projection_omits_summary_fields_already_present_in_hits() {
    let result = ToolResultPayload::from_value(json!({
        "ok": true,
        "data": {
            "query": "alpha",
            "query_mode": "literal",
            "returned_match_count": 1,
            "matched_file_count": 1,
            "hits": [{"path": "docs/a.md", "line": 2, "matched_terms": ["alpha"], "content": "alpha"}],
            "summary": {
                "focus_points": ["docs/a.md:2 [alpha]"],
                "top_files": ["docs/a.md"],
                "matched_terms": ["alpha"],
                "next_hint": "Narrow the path if you need fewer hits."
            }
        }
    }));
    let view = result.to_compact_payload("search_content");
    let summary = &view["data"]["summary"];
    assert!(summary.get("focus_points").is_none());
    assert!(summary.get("top_files").is_none());
    assert_eq!(summary["matched_terms"], json!(["alpha"]));
    assert_eq!(
        summary["next_hint"],
        json!("Narrow the path if you need fewer hits.")
    );
    assert_eq!(view["data"]["hits"][0]["path"], json!("docs/a.md"));
    assert_eq!(view["data"]["hits"][0]["line"], json!(2));
}

#[test]
fn folded_read_keeps_head_in_content_without_duplicate_preview_field() {
    let mut expected_head = "head-line\n".repeat(200);
    let tail = "tail-line\n".repeat(400);
    let content = format!("{expected_head}{}{tail}", "middle\n".repeat(10_000));
    expected_head.truncate(120);
    let mut payload = json!({
        "tool": "读取文件",
        "ok": true,
        "data": {
            "content": content,
            "files": [{"path": "notes.md", "read_lines": 4600, "total_lines": 4600}]
        }
    });
    compact_observation_payload(&mut payload, "读取文件");
    let data = &payload["data"];
    assert!(data.get("content_head").is_none());
    let folded = data["content"].as_str().expect("folded content");
    assert!(folded.starts_with(&expected_head));
    assert!(folded.contains(TOOL_RESULT_TRUNCATION_MARKER));
    assert_eq!(data["continuation_required"], json!(true));
    assert!(data["content_omitted_chars"].as_u64().unwrap_or_default() > 0);
}
