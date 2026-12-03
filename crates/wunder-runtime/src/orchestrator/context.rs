use super::tool_calls::{collect_tool_calls_from_payload, ToolCall};
use super::*;
use std::collections::VecDeque;

#[derive(Clone, Debug)]
pub(super) struct ContextManager;

#[derive(Clone, Debug)]
struct PendingToolCall {
    id: Option<String>,
    name: String,
}

pub(super) use crate::orchestrator_constants::{
    INTERNAL_USER_FLAG, MODEL_CONTEXT_INTERNAL_META_TYPE,
};

impl ContextManager {
    pub(super) fn normalize_messages(&self, messages: Vec<Value>) -> Vec<Value> {
        if messages.is_empty() {
            return messages;
        }
        let mut output = Vec::with_capacity(messages.len());
        let mut pending: Vec<PendingToolCall> = Vec::new();
        let mut deferred: Vec<Value> = Vec::new();
        let mut queue = VecDeque::from(messages);

        while let Some(raw_message) = queue.pop_front() {
            let mut message = raw_message;
            let mut role = message
                .get("role")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if role == "tool" {
                let tool_call_id = extract_tool_call_id(&message);
                let matched = if let Some(id) = tool_call_id.as_deref() {
                    pending
                        .iter()
                        .position(|call| call.id.as_deref() == Some(id))
                } else {
                    pending.iter().position(|call| call.id.is_none())
                };
                if let Some(pos) = matched {
                    pending.remove(pos);
                    output.push(message);
                    if pending.is_empty() {
                        prepend_deferred_messages(&mut queue, &mut deferred);
                    }
                    continue;
                } else {
                    message = convert_orphan_tool_message_to_observation(&message);
                    role = "user".to_string();
                }
            }

            let content = message.get("content").unwrap_or(&Value::Null);
            let is_observation =
                role == "user" && Orchestrator::is_observation_message(role.as_str(), content);
            if !pending.is_empty() && role != "tool" && pending_has_native_ids(&pending) {
                // Native OpenAI-compatible tool calls require all tool result messages to
                // immediately follow the assistant message. User observations emitted by
                // recovery paths are deferred until the pending native results are closed.
                deferred.push(message);
                continue;
            }

            if !pending.is_empty() && role != "tool" && !is_observation {
                append_missing_tool_results(&mut output, &pending);
                pending.clear();
                prepend_deferred_messages(&mut queue, &mut deferred);
                queue.push_front(message);
                continue;
            }

            if is_observation {
                if let Some(pos) = pending.iter().position(|call| call.id.is_none()) {
                    pending.remove(pos);
                }
            }

            output.push(message.clone());

            if role == "assistant" {
                let calls = extract_tool_calls(&message);
                if !calls.is_empty() {
                    pending = calls
                        .into_iter()
                        .map(|call| PendingToolCall {
                            id: normalize_tool_call_id(call.id.as_deref()),
                            name: call.name,
                        })
                        .collect();
                }
            }
        }

        if !pending.is_empty() {
            append_missing_tool_results(&mut output, &pending);
        }
        if !deferred.is_empty() {
            let deferred = std::mem::take(&mut deferred);
            output.extend(self.normalize_messages(deferred));
        }
        output
    }
}

fn pending_has_native_ids(pending: &[PendingToolCall]) -> bool {
    pending.iter().any(|call| call.id.is_some())
}

fn prepend_deferred_messages(queue: &mut VecDeque<Value>, deferred: &mut Vec<Value>) {
    for message in deferred.drain(..).rev() {
        queue.push_front(message);
    }
}

pub(super) fn model_context_entries_from_messages(messages: &[Value]) -> Vec<Value> {
    messages
        .iter()
        .cloned()
        .filter_map(normalize_model_context_message)
        .collect()
}

pub(super) fn normalize_model_context_message(message: Value) -> Option<Value> {
    let obj = message.as_object()?;
    let role = obj
        .get("role")
        .and_then(Value::as_str)?
        .trim()
        .to_ascii_lowercase();
    if role == "system" {
        return None;
    }
    if !matches!(role.as_str(), "user" | "assistant" | "tool") {
        return None;
    }

    let content = normalize_model_context_content(obj.get("content").cloned());
    let mut normalized = serde_json::Map::new();
    normalized.insert("role".to_string(), Value::String(role.clone()));
    normalized.insert("content".to_string(), content);
    // An engine-written user row keeps that fact through the projection. The
    // context card counts a person's turns, and `meta` is not part of the
    // replayed message, so the flag is written here and read back on replay.
    if role == "user"
        && (obj
            .get(INTERNAL_USER_FLAG)
            .and_then(Value::as_bool)
            .unwrap_or(false)
            || obj
                .get("meta")
                .and_then(|meta| meta.get("type"))
                .and_then(Value::as_str)
                == Some(MODEL_CONTEXT_INTERNAL_META_TYPE))
    {
        normalized.insert(INTERNAL_USER_FLAG.to_string(), Value::Bool(true));
    }
    crate::orchestrator_constants::copy_compaction_kind(&message, &mut normalized);
    let tool_call_id = extract_tool_call_id(&Value::Object(obj.clone()));

    if role == "assistant" {
        if let Some(reasoning) = obj
            .get("reasoning_content")
            .or_else(|| obj.get("reasoning"))
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
        {
            normalized.insert(
                "reasoning_content".to_string(),
                Value::String(reasoning.to_string()),
            );
        }
        if let Some(thinking) = obj
            .get("anthropic_thinking_blocks")
            .cloned()
            .filter(|value| value.as_array().is_some_and(|blocks| !blocks.is_empty()))
        {
            normalized.insert("anthropic_thinking_blocks".to_string(), thinking);
        }
        if let Some(tool_calls) = extract_tool_calls_payload(&Value::Object(obj.clone())) {
            normalized.insert("tool_calls".to_string(), tool_calls);
        }
        let field = crate::llm::RESPONSES_REASONING_FIELD;
        if let Some(replay) = obj.get(field) {
            normalized.insert(field.to_string(), replay.clone());
        }
        let candidate = Value::Object(normalized.clone());
        if assistant_model_context_message_is_empty(&candidate) {
            return None;
        }
    }

    if let Some(tool_call_id) = tool_call_id {
        normalized.insert("tool_call_id".to_string(), Value::String(tool_call_id));
    }

    let candidate = Value::Object(normalized.clone());
    if role == "tool" && extract_tool_call_id(&candidate).is_none() {
        return None;
    }

    Some(
        crate::services::chat_payload_sanitizer::sanitize_persisted_model_context_message(
            Value::Object(normalized),
        ),
    )
}

fn normalize_model_context_content(content: Option<Value>) -> Value {
    match content.unwrap_or(Value::String(String::new())) {
        Value::String(text) => Value::String(text),
        Value::Array(items) => Value::Array(items),
        Value::Object(map) => Value::Object(map),
        Value::Null => Value::String(String::new()),
        other => Value::String(other.to_string()),
    }
}

fn assistant_model_context_message_is_empty(message: &Value) -> bool {
    let has_tool_calls = extract_tool_calls_payload(message).is_some();
    let has_reasoning = message
        .get("reasoning_content")
        .or_else(|| message.get("reasoning"))
        .and_then(Value::as_str)
        .map(str::trim)
        .is_some_and(|value| !value.is_empty());
    let has_thinking = message
        .get("anthropic_thinking_blocks")
        .and_then(Value::as_array)
        .is_some_and(|blocks| !blocks.is_empty());
    if has_tool_calls || has_reasoning || has_thinking {
        return false;
    }
    match message.get("content").unwrap_or(&Value::Null) {
        Value::String(text) => text.trim().is_empty(),
        Value::Array(items) => items.is_empty(),
        Value::Object(map) => map.is_empty(),
        Value::Null => true,
        other => other.to_string().trim().is_empty(),
    }
}

fn extract_tool_calls(message: &Value) -> Vec<ToolCall> {
    let Some(payload) = extract_tool_calls_payload(message) else {
        return Vec::new();
    };
    collect_tool_calls_from_payload(&payload)
        .into_iter()
        .filter(|call| !call.name.trim().is_empty())
        .collect()
}

fn extract_tool_calls_payload(message: &Value) -> Option<Value> {
    let obj = message.as_object()?;
    for key in [
        "tool_calls",
        "toolCalls",
        "tool_call",
        "toolCall",
        "function_call",
        "functionCall",
        "function",
    ] {
        if let Some(value) = obj.get(key) {
            if !value.is_null() {
                return Some(value.clone());
            }
        }
    }
    None
}

fn normalize_tool_call_id(id: Option<&str>) -> Option<String> {
    id.map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn extract_tool_call_id(message: &Value) -> Option<String> {
    let obj = message.as_object()?;
    for key in ["tool_call_id", "toolCallId", "call_id", "callId"] {
        if let Some(value) = obj.get(key) {
            let text = match value {
                Value::String(text) => text.clone(),
                Value::Number(num) => num.to_string(),
                _ => continue,
            };
            let cleaned = text.trim().to_string();
            if !cleaned.is_empty() {
                return Some(cleaned);
            }
        }
    }
    None
}

fn append_missing_tool_results(output: &mut Vec<Value>, pending: &[PendingToolCall]) {
    for call in pending {
        if call.name.trim().is_empty() {
            continue;
        }
        output.push(build_missing_tool_message(call));
    }
}

fn build_missing_tool_message(call: &PendingToolCall) -> Value {
    let observation = build_missing_tool_observation(call.name.trim());
    if let Some(id) = call.id.as_ref() {
        json!({
            "role": "tool",
            "tool_call_id": id,
            "content": observation,
        })
    } else {
        json!({
            "role": "user",
            "content": format!("{OBSERVATION_PREFIX}{observation}"),
        })
    }
}

fn build_missing_tool_observation(tool_name: &str) -> String {
    let payload = json!({
        "tool": tool_name,
        "ok": false,
        "error": "missing tool result",
        "data": { "result_recorded": false },
        "hint": "The tool result was not recorded in this thread's history. Verify side effects (files, processes, remote state) before retrying; do not rerun a command blindly.",
    });
    serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_string())
}

fn convert_orphan_tool_message_to_observation(message: &Value) -> Value {
    let content = message.get("content").cloned().unwrap_or(Value::Null);
    let content_text = match content {
        Value::String(text) => {
            if text.trim().is_empty() {
                "{}".to_string()
            } else {
                text
            }
        }
        Value::Null => "{}".to_string(),
        other => serde_json::to_string(&other).unwrap_or_else(|_| "{}".to_string()),
    };
    json!({
        "role": "user",
        "content": format!("{OBSERVATION_PREFIX}{content_text}"),
    })
}

/// Canonical 16-hex hash of a single request message. Shares hashing with
/// `build_context_cache_probe` so the runtime and the probe agree byte for byte
/// on what a "repeated prefix" is.
pub(super) fn stable_json_message_hash(message: &Value) -> String {
    super::llm::stable_json_hash(message)
}

/// First index at which `current` stops repeating `previous` byte for byte, or
/// `None` when `current` repeats every message of `previous`. A provider prompt
/// cache is reused only while this stays `None` between consecutive requests of
/// one thread (see `docs/形式化证明/context-cache-prefix/`).
#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn prefix_divergence_index(previous: &[Value], current: &[Value]) -> Option<usize> {
    let mut index = 0;
    while index < previous.len() {
        match (previous.get(index), current.get(index)) {
            (Some(a), Some(b)) => {
                if stable_json_message_hash(a) != stable_json_message_hash(b) {
                    return Some(index);
                }
            }
            _ => return Some(index),
        }
        index += 1;
    }
    None
}

/// `true` when `current` repeats every message of `previous` byte for byte, i.e.
/// the new request extends the previous prefix without rewriting any of it.
#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn messages_extend_prefix(previous: &[Value], current: &[Value]) -> bool {
    prefix_divergence_index(previous, current).is_none()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_extend_prefix_accepts_append_only_growth() {
        let base = vec![
            json!({ "role": "system", "content": "sys" }),
            json!({ "role": "user", "content": "hi" }),
        ];
        let mut grown = base.clone();
        grown.push(json!({ "role": "assistant", "content": "hello" }));
        grown.push(json!({ "role": "user", "content": "next" }));
        assert!(messages_extend_prefix(&base, &grown));
        assert_eq!(prefix_divergence_index(&base, &grown), None);
    }

    #[test]
    fn messages_extend_prefix_rejects_rewritten_prefix() {
        let previous = vec![
            json!({ "role": "system", "content": "sys" }),
            json!({
                "role": "assistant",
                "content": "",
                "reasoning_content": "think",
                "tool_calls": [{ "id": "c1", "type": "function",
                    "function": { "name": "read_file", "arguments": "{}" } }],
            }),
        ];
        let incoming = vec![
            json!({ "role": "system", "content": "sys" }),
            json!({
                "role": "assistant",
                "content": "",
                "tool_calls": [{ "id": "c1", "type": "function",
                    "function": { "name": "read_file", "arguments": "{}" } }],
            }),
            json!({ "role": "tool", "tool_call_id": "c1", "content": "{}" }),
        ];
        assert!(!messages_extend_prefix(&previous, &incoming));
        assert_eq!(prefix_divergence_index(&previous, &incoming), Some(1));
    }

    #[test]
    fn messages_extend_prefix_rejects_shorter_prefix() {
        let previous = vec![
            json!({ "role": "user", "content": "a" }),
            json!({ "role": "assistant", "content": "b" }),
        ];
        let incoming = vec![json!({ "role": "user", "content": "a" })];
        assert!(!messages_extend_prefix(&previous, &incoming));
        assert_eq!(prefix_divergence_index(&previous, &incoming), Some(1));
    }

    #[test]
    fn test_normalize_adds_missing_tool_result() {
        let manager = ContextManager;
        let messages = vec![
            json!({ "role": "system", "content": "sys" }),
            json!({
                "role": "assistant",
                "content": "",
                "tool_calls": [{
                    "id": "call_1",
                    "type": "function",
                    "function": { "name": "read_file", "arguments": r#"{"path":"a.txt"}"# }
                }]
            }),
            json!({ "role": "user", "content": "next" }),
        ];
        let normalized = manager.normalize_messages(messages);
        assert_eq!(normalized.len(), 4);
        assert_eq!(
            normalized[2].get("role").and_then(Value::as_str),
            Some("tool")
        );
        assert_eq!(
            normalized[2].get("tool_call_id").and_then(Value::as_str),
            Some("call_1")
        );
    }

    #[test]
    fn test_normalize_keeps_existing_tool_result() {
        let manager = ContextManager;
        let messages = vec![
            json!({
                "role": "assistant",
                "content": "",
                "tool_calls": [{
                    "id": "call_1",
                    "type": "function",
                    "function": { "name": "read_file", "arguments": r#"{"path":"a.txt"}"# }
                }]
            }),
            json!({
                "role": "tool",
                "tool_call_id": "call_1",
                "content": r#"{"tool":"read_file","ok":true,"data":{}}"#
            }),
            json!({ "role": "user", "content": "ok" }),
        ];
        let normalized = manager.normalize_messages(messages);
        assert_eq!(normalized.len(), 3);
    }

    #[test]
    fn test_normalize_matches_observation_for_untracked_call() {
        let manager = ContextManager;
        let observation = format!(
            "{OBSERVATION_PREFIX}{}",
            r#"{"tool":"write_file","ok":true,"data":{}}"#
        );
        let messages = vec![
            json!({
                "role": "assistant",
                "content": "",
                "tool_calls": [{
                    "type": "function",
                    "function": { "name": "write_file", "arguments": r#"{"path":"a.txt"}"# }
                }]
            }),
            json!({ "role": "user", "content": observation }),
            json!({ "role": "assistant", "content": "done" }),
        ];
        let normalized = manager.normalize_messages(messages);
        assert_eq!(normalized.len(), 3);
    }

    #[test]
    fn test_normalize_defers_observation_until_native_tool_results_close() {
        let manager = ContextManager;
        let observation = format!(
            "{OBSERVATION_PREFIX}{}",
            r#"{"type":"tool_failure_reroute_notice","instruction":"continue"}"#
        );
        let messages = vec![
            json!({
                "role": "assistant",
                "content": "",
                "tool_calls": [
                    {
                        "id": "call_1",
                        "type": "function",
                        "function": { "name": "execute_command", "arguments": r#"{"command":"a"}"# }
                    },
                    {
                        "id": "call_2",
                        "type": "function",
                        "function": { "name": "execute_command", "arguments": r#"{"command":"b"}"# }
                    },
                    {
                        "id": "call_3",
                        "type": "function",
                        "function": { "name": "execute_command", "arguments": r#"{"command":"c"}"# }
                    }
                ]
            }),
            json!({
                "role": "tool",
                "tool_call_id": "call_1",
                "content": r#"{"tool":"execute_command","ok":false}"#
            }),
            json!({ "role": "user", "content": observation }),
            json!({
                "role": "tool",
                "tool_call_id": "call_2",
                "content": r#"{"tool":"execute_command","ok":false}"#
            }),
            json!({
                "role": "tool",
                "tool_call_id": "call_3",
                "content": r#"{"tool":"execute_command","ok":false}"#
            }),
        ];

        let normalized = manager.normalize_messages(messages);

        assert_eq!(normalized.len(), 5);
        assert_eq!(normalized[1]["role"], json!("tool"));
        assert_eq!(normalized[1]["tool_call_id"], json!("call_1"));
        assert_eq!(normalized[2]["role"], json!("tool"));
        assert_eq!(normalized[2]["tool_call_id"], json!("call_2"));
        assert_eq!(normalized[3]["role"], json!("tool"));
        assert_eq!(normalized[3]["tool_call_id"], json!("call_3"));
        assert_eq!(normalized[4]["role"], json!("user"));
        assert_eq!(normalized[4]["content"], json!(observation));
    }

    #[test]
    fn test_normalize_converts_orphan_tool_message() {
        let manager = ContextManager;
        let messages = vec![
            json!({ "role": "system", "content": "sys" }),
            json!({
                "role": "tool",
                "tool_call_id": "call_orphan",
                "content": r#"{"tool":"read_file","ok":true,"data":{"text":"hello"}}"#
            }),
            json!({ "role": "user", "content": "next" }),
        ];
        let normalized = manager.normalize_messages(messages);
        assert_eq!(normalized.len(), 3);
        assert_eq!(
            normalized[1].get("role").and_then(Value::as_str),
            Some("user")
        );
        let text = normalized[1]
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or("");
        assert!(text.starts_with(OBSERVATION_PREFIX));
    }

    #[test]
    fn test_normalize_converts_mismatched_tool_message_and_keeps_pending_call() {
        let manager = ContextManager;
        let messages = vec![
            json!({
                "role": "assistant",
                "content": "",
                "tool_calls": [{
                    "id": "call_expected",
                    "type": "function",
                    "function": { "name": "read_file", "arguments": r#"{"path":"a.txt"}"# }
                }]
            }),
            json!({
                "role": "tool",
                "tool_call_id": "call_other",
                "content": r#"{"tool":"read_file","ok":true,"data":{"text":"other"}}"#
            }),
            json!({ "role": "user", "content": "continue" }),
        ];
        let normalized = manager.normalize_messages(messages);
        assert_eq!(normalized.len(), 4);
        assert_eq!(
            normalized[2].get("role").and_then(Value::as_str),
            Some("user")
        );
        assert_eq!(
            normalized[1].get("role").and_then(Value::as_str),
            Some("tool")
        );
        assert_eq!(
            normalized[1].get("tool_call_id").and_then(Value::as_str),
            Some("call_expected")
        );
    }

    #[test]
    fn test_normalize_closes_terminal_tool_calls_for_model_context() {
        let manager = ContextManager;
        let messages = vec![
            json!({
                "role": "assistant",
                "content": "",
                "tool_calls": [{
                    "id": "call_final",
                    "type": "function",
                    "function": { "name": "final_response", "arguments": r#"{"content":"ok"}"# }
                }]
            }),
            json!({ "role": "user", "content": "next" }),
        ];
        let normalized = manager.normalize_messages(messages);
        assert_eq!(normalized.len(), 3);
        assert_eq!(
            normalized[1].get("role").and_then(Value::as_str),
            Some("tool")
        );
        assert_eq!(
            normalized[1].get("tool_call_id").and_then(Value::as_str),
            Some("call_final")
        );
    }

    #[test]
    fn test_missing_tool_observation_is_deterministic() {
        let first = build_missing_tool_observation("read_file");
        let second = build_missing_tool_observation("read_file");
        assert_eq!(first, second);
        assert!(!first.contains("timestamp"));
    }

    #[test]
    fn model_context_normalization_preserves_llm_visible_tool_payload() {
        let message = json!({
            "role": "assistant",
            "content": "",
            "session_id": "session-ignored",
            "timestamp": "2026-01-01T00:00:00Z",
            "meta": { "type": "tool_call" },
            "tool_calls": [{
                "id": "call_fetch",
                "type": "function",
                "function": {
                    "name": "web_fetch",
                    "arguments": "{\"url\":\"https://example.invalid/item\",\"extract_mode\":\"markdown\"}"
                }
            }]
        });

        let normalized = normalize_model_context_message(message).expect("context message");

        assert_eq!(
            normalized,
            json!({
                "role": "assistant",
                "content": "",
                "tool_calls": [{
                    "id": "call_fetch",
                    "type": "function",
                    "function": {
                        "name": "web_fetch",
                        "arguments": "{\"url\":\"https://example.invalid/item\",\"extract_mode\":\"markdown\"}"
                    }
                }]
            })
        );
    }

    #[test]
    fn model_context_entries_exclude_system_messages() {
        let messages = vec![
            json!({ "role": "system", "content": "frozen" }),
            json!({ "role": "user", "content": "hello" }),
            json!({ "role": "assistant", "content": "hi" }),
        ];

        let entries = model_context_entries_from_messages(&messages);

        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0]["role"], json!("user"));
        assert_eq!(entries[1]["role"], json!("assistant"));
    }

    #[test]
    fn model_context_normalization_keeps_engine_user_marker() {
        // 引擎写的 user 行在归一化时保留来源标记：上下文卡片据此不去开新轮次。
        let injected = json!({
            "role": "user",
            "content": "Waited and captured a fresh desktop screenshot.",
            "meta": { "type": MODEL_CONTEXT_INTERNAL_META_TYPE, "hidden": true }
        });
        let normalized = normalize_model_context_message(injected).expect("context message");
        assert_eq!(normalized[INTERNAL_USER_FLAG], json!(true));

        let replayed = json!({
            "role": "user",
            "content": "Waited and captured a fresh desktop screenshot.",
            "internal_user": true
        });
        let normalized = normalize_model_context_message(replayed).expect("context message");
        assert_eq!(normalized[INTERNAL_USER_FLAG], json!(true));

        let person = json!({ "role": "user", "content": "继续" });
        let normalized = normalize_model_context_message(person).expect("context message");
        assert!(normalized.get(INTERNAL_USER_FLAG).is_none());
    }

    #[test]
    fn model_context_normalization_preserves_signed_thinking_blocks() {
        let message = json!({
            "role": "assistant",
            "content": "",
            "anthropic_thinking_blocks": [{
                "type": "thinking",
                "thinking": "signed reasoning",
                "signature": "signed-abc"
            }]
        });

        let normalized = normalize_model_context_message(message).expect("thinking assistant");

        assert_eq!(
            normalized["anthropic_thinking_blocks"][0]["signature"],
            json!("signed-abc")
        );
        assert_eq!(
            normalized["anthropic_thinking_blocks"][0]["thinking"],
            json!("signed reasoning")
        );
    }

    #[test]
    fn model_context_normalization_omits_inline_image_data_urls() {
        let message = json!({
            "role": "user",
            "content": [
                {"type": "text", "text": "inspect"},
                {"type": "image_url", "image_url": {"url": "data:image/png;base64,AAAA"}}
            ]
        });

        let normalized = normalize_model_context_message(message).expect("context message");
        let serialized = normalized.to_string();

        assert!(!serialized.contains("data:image/png;base64"));
        assert!(serialized.contains("inline image omitted"));
    }
}
