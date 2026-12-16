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
    // One copy of long answers is enough: items are the canonical cards and
    // the derived views (selected/settled/winner) only repeat the same runs.
    // Keep their identity/status fields, but point duplicate summaries back to
    // the canonical item instead of paying for the answer again on every poll.
    let has_items = map.get("items").and_then(Value::as_array).is_some();
    let item_cards = map
        .get("items")
        .and_then(Value::as_array)
        .map(|items| compact_subagent_cards(items))
        .unwrap_or_default();
    if has_items {
        projected.insert("items".to_string(), Value::Array(item_cards.clone()));
    }
    for key in ["selected_items", "settled_items"] {
        let Some(items) = map.get(key).and_then(Value::as_array) else {
            continue;
        };
        let mut compacted = compact_subagent_cards(items);
        if key == "selected_items" && has_items && compacted == item_cards {
            projected.insert("all_items_selected".into(), Value::Bool(true));
            continue;
        }
        for card in compacted.iter_mut() {
            dedupe_card_summary_against(card, "items", &item_cards);
        }
        projected.insert(key.to_string(), Value::Array(compacted));
    }
    let mut winner_card: Option<Value> = None;
    for key in ["winner_item", "selected_item"] {
        let Some(item) = map.get(key).and_then(Value::as_object) else {
            continue;
        };
        let mut card = compact_subagent_card(&Value::Object(item.clone()));
        if key == "winner_item" {
            dedupe_card_summary_against(&mut card, "items", &item_cards);
            winner_card = Some(card.clone());
        } else if winner_card.as_ref().is_some_and(|winner| winner == &card) {
            strip_summary_to_ref(&mut card, "winner_item", None);
        } else {
            dedupe_card_summary_against(&mut card, "items", &item_cards);
        }
        projected.insert(key.to_string(), card);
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

fn compact_subagent_cards(items: &[Value]) -> Vec<Value> {
    let mut compacted = items
        .iter()
        .take(16)
        .map(compact_subagent_card)
        .collect::<Vec<_>>();
    if items.len() > 16 {
        compacted.push(build_omitted_items_marker(items.len() - 16));
    }
    compacted
}

fn dedupe_card_summary_against(card: &mut Value, field: &str, pool: &[Value]) -> bool {
    let Some(index) = matching_pool_index(card, pool) else {
        return false;
    };
    strip_summary_to_ref(card, field, Some(index))
}

fn matching_pool_index(card: &Value, pool: &[Value]) -> Option<usize> {
    if let Some(index) = pool.iter().position(|item| item == card) {
        return Some(index);
    }
    let card_obj = card.as_object()?;
    let summary = card_obj
        .get("summary")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())?;
    let mut found = None;
    for (index, item) in pool.iter().enumerate() {
        let Some(item_obj) = item.as_object() else {
            continue;
        };
        if item_obj.get("summary").and_then(Value::as_str) != Some(summary) {
            continue;
        }
        if !same_subagent_card_identity(card_obj, item_obj) {
            continue;
        }
        if found.is_some() {
            return None;
        }
        found = Some(index);
    }
    found
}

fn same_subagent_card_identity(a: &Map<String, Value>, b: &Map<String, Value>) -> bool {
    for key in ["session_id", "run_id", "dispatch_id"] {
        let Some(value) = a
            .get(key)
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
        else {
            continue;
        };
        if b.get(key).and_then(Value::as_str) == Some(value) {
            return true;
        }
    }
    false
}

fn strip_summary_to_ref(card: &mut Value, field: &str, index: Option<usize>) -> bool {
    let has_summary = card
        .get("summary")
        .and_then(Value::as_str)
        .is_some_and(|value| !value.trim().is_empty());
    if !has_summary {
        return false;
    }
    let Some(obj) = card.as_object_mut() else {
        return false;
    };
    obj.remove("summary");
    let mut reference = Map::new();
    reference.insert("field".to_string(), Value::String(field.to_string()));
    if let Some(index) = index {
        reference.insert("index".to_string(), json!(index));
    }
    obj.insert("summary_ref".to_string(), Value::Object(reference));
    true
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
