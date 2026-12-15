use super::*;

pub(super) fn project_subagent_control_success(data: &Value) -> Option<Value> {
    let map = model_tool_result_data_map(data)?;
    let mut projected = pick_non_empty_fields(
        map,
        &[
            "run_id",
            "session_id",
            "dispatch_id",
            "parent_id",
            "status",
            "completion_mode",
            "completed_reason",
            "all_finished",
            "updated_total",
            "reply",
            "reply_pending",
            "delivery",
            "message_id",
            "summary",
            "next_step_hint",
            "total",
            "startup_failed_total",
            "accepted_total",
            "error",
        ],
    );
    if let Some(carrier) = data.as_object() {
        for key in ["action", "state", "next_step_hint"] {
            if let Some(value) = carrier.get(key) {
                projected
                    .entry(key.to_string())
                    .or_insert_with(|| value.clone());
            }
        }
    }
    // One copy of long answers is enough when wait selected every item.
    for key in ["items", "selected_items", "settled_items"] {
        if key == "selected_items" && map.get(key) == map.get("items") && map.contains_key(key) {
            projected.insert("all_items_selected".into(), Value::Bool(true));
            continue;
        }
        if let Some(items) = map.get(key).and_then(Value::as_array) {
            let mut compacted = items
                .iter()
                .take(16)
                .map(compact_subagent_card)
                .collect::<Vec<_>>();
            if items.len() > 16 {
                compacted.push(build_omitted_items_marker(items.len() - 16));
            }
            projected.insert(key.to_string(), Value::Array(compacted));
        }
    }
    for key in ["winner_item", "selected_item"] {
        if let Some(item) = map.get(key).and_then(Value::as_object) {
            projected.insert(
                key.to_string(),
                compact_subagent_card(&Value::Object(item.clone())),
            );
        }
    }
    if let Some(messages) = map.get("messages").and_then(Value::as_array) {
        // History is chronological. Keep the latest answer and mark any
        // omission so execute.rs saves the complete page before delivery.
        let skipped = messages.len().saturating_sub(24);
        let mut compacted = Vec::with_capacity(25);
        if skipped > 0 {
            compacted.push(build_omitted_items_marker(skipped));
        }
        compacted.extend(messages[skipped..].iter().map(compact_subagent_message));
        projected.insert("messages".to_string(), Value::Array(compacted));
    }
    if let Some(counts) = map.get("counts").and_then(Value::as_object) {
        projected.insert(
            "counts".to_string(),
            Value::Object(pick_non_empty_fields(
                counts,
                &[
                    "total", "done", "success", "failed", "queued", "running", "selected",
                ],
            )),
        );
    }
    Some(Value::Object(projected))
}

fn compact_subagent_card(value: &Value) -> Value {
    let Some(map) = value.as_object() else {
        return Value::Null;
    };
    let mut projected = pick_non_empty_fields(
        map,
        &[
            "session_id",
            "run_id",
            "dispatch_id",
            "task_path",
            "status",
            "result_preview_only",
            "next_step_hint",
        ],
    );
    for key in ["error", "result", "summary", "result_preview"] {
        if let Some(text) = map
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty())
        {
            projected.insert("summary".to_string(), Value::String(text.to_owned()));
            break;
        }
    }
    Value::Object(projected)
}

fn compact_subagent_message(value: &Value) -> Value {
    let Some(map) = value.as_object() else {
        return json!({"content": "[unsupported message]"});
    };
    let mut projected = pick_non_empty_fields(map, &["id", "role", "type", "status"]);
    let content = map
        .get("content")
        .or_else(|| map.get("text"))
        .map(|value| match value {
            Value::String(text) => Value::String(text.trim().to_owned()),
            Value::Array(parts) => {
                let text = parts
                    .iter()
                    .filter_map(|part| part.get("text").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join("\n");
                Value::String(text)
            }
            _ => Value::String("[structured message]".to_string()),
        })
        .unwrap_or_else(|| Value::String(String::new()));
    projected.insert("content".to_string(), content);
    Value::Object(projected)
}
