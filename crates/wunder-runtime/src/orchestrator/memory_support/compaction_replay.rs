//! Order-preserving summary projection. Keep the system and tool replay wire format.
use super::*;
use wunder_core::token_utils::estimate_content_tokens;

pub(in crate::orchestrator) const COMPACTION_REPLAY_MIN_MESSAGE_TOKENS: i64 = 64;
pub(in crate::orchestrator) const COMPACTION_REPLAY_MIN_TOOL_TOKENS: i64 = 48;
pub(in crate::orchestrator) const COMPACTION_REPLAY_TRUNCATION_MARKER: &str =
    "\n…[trimmed for compaction replay]…\n";

/// Observable outcome of building the compaction summary request input.
#[derive(Clone, Debug)]
pub(in crate::orchestrator) struct CompactionReplayStats {
    pub(in crate::orchestrator) mode: &'static str,
    pub(in crate::orchestrator) budget_tokens: i64,
    pub(in crate::orchestrator) original_messages: usize,
    pub(in crate::orchestrator) original_tokens: i64,
    pub(in crate::orchestrator) final_messages: usize,
    pub(in crate::orchestrator) final_tokens: i64,
    pub(in crate::orchestrator) preserved_prefix_messages: usize,
    pub(in crate::orchestrator) preserved_prefix_tokens: i64,
    pub(in crate::orchestrator) pruned_tool_results: usize,
    pub(in crate::orchestrator) trimmed_messages: usize,
    pub(in crate::orchestrator) dropped_messages: usize,
    pub(in crate::orchestrator) removed_reasoning_messages: usize,
    pub(in crate::orchestrator) instruction_merged: bool,
    pub(in crate::orchestrator) tool_pairing_valid: bool,
}

impl CompactionReplayStats {
    pub(in crate::orchestrator) fn flattened(
        original_messages: usize,
        original_tokens: i64,
        budget_tokens: i64,
    ) -> Self {
        Self {
            mode: "flattened",
            budget_tokens,
            original_messages,
            original_tokens,
            final_messages: 0,
            final_tokens: 0,
            preserved_prefix_messages: 0,
            preserved_prefix_tokens: 0,
            pruned_tool_results: 0,
            trimmed_messages: 0,
            dropped_messages: 0,
            removed_reasoning_messages: 0,
            instruction_merged: false,
            tool_pairing_valid: false,
        }
    }

    pub(in crate::orchestrator) fn insert_into(&self, map: &mut Map<String, Value>) {
        map.insert(
            "summary_input_mode".to_string(),
            Value::String(self.mode.to_string()),
        );
        map.insert(
            "summary_input_budget_tokens".to_string(),
            json!(self.budget_tokens),
        );
        map.insert(
            "summary_input_original_messages".to_string(),
            json!(self.original_messages),
        );
        map.insert(
            "summary_input_original_tokens".to_string(),
            json!(self.original_tokens),
        );
        map.insert(
            "summary_input_messages".to_string(),
            json!(self.final_messages),
        );
        map.insert("summary_input_tokens".to_string(), json!(self.final_tokens));
        map.insert(
            "summary_prefix_preserved_messages".to_string(),
            json!(self.preserved_prefix_messages),
        );
        map.insert(
            "summary_prefix_preserved_tokens".to_string(),
            json!(self.preserved_prefix_tokens),
        );
        map.insert(
            "summary_pruned_tool_results".to_string(),
            json!(self.pruned_tool_results),
        );
        map.insert(
            "summary_trimmed_messages".to_string(),
            json!(self.trimmed_messages),
        );
        map.insert(
            "summary_dropped_messages".to_string(),
            json!(self.dropped_messages),
        );
        map.insert(
            "summary_removed_reasoning_messages".to_string(),
            json!(self.removed_reasoning_messages),
        );
        map.insert(
            "summary_instruction_merged".to_string(),
            json!(self.instruction_merged),
        );
        map.insert(
            "summary_tool_pairing_valid".to_string(),
            json!(self.tool_pairing_valid),
        );
    }
}

/// Replay the exact request that is about to be sent and append the compaction
/// instruction to its tail.
///
/// A provider prefix cache is keyed on the byte sequence from the first token.
/// Flattening the transcript (`build_compaction_summary_input`) throws away
/// `tool_calls`, `tool_call_id` and `reasoning_content`, so the auxiliary
/// summary request diverges at the first assistant tool call and pays full
/// price for the whole history — exactly when the history is largest. Replaying
/// the live messages instead makes the summary a strict prefix extension: every
/// token before the instruction is already warm.
///
/// A user tail is extended in place because it is normally the new, not yet
/// cached question. Assistant/tool tails keep their complete value and receive
/// a new user instruction, which is valid in both OpenAI and Anthropic message
/// protocols. Inline images are already finalized by the executor before this
/// function runs, so they no longer require a flattened fallback.
pub(in crate::orchestrator) fn replay_compaction_prefix(
    messages: &[Value],
    instruction: &str,
) -> Option<Vec<Value>> {
    let instruction = instruction.trim();
    if instruction.is_empty() || messages.is_empty() {
        return None;
    }
    return finish_replay(messages.to_vec(), instruction);
}

fn finish_replay(mut replay: Vec<Value>, instruction: &str) -> Option<Vec<Value>> {
    let last = replay.last()?.as_object()?;
    let merge_into_user = last.get("role").and_then(Value::as_str) == Some("user")
        && !Orchestrator::is_observation_message(
            "user",
            last.get("content").unwrap_or(&Value::Null),
        );
    if !merge_into_user {
        replay.push(json!({"role": "user", "content": instruction}));
        return Some(replay);
    }
    let last = replay.last_mut()?.as_object_mut()?;
    match last.get_mut("content") {
        Some(Value::String(text)) => {
            text.push_str("\n\n");
            text.push_str(instruction);
        }
        Some(Value::Array(parts)) => {
            parts.push(json!({ "type": "text", "text": instruction }));
        }
        _ => {
            last.insert(
                "content".to_string(),
                Value::String(instruction.to_string()),
            );
        }
    }
    Some(replay)
}

pub(in crate::orchestrator) fn message_role(message: &Value) -> Option<&str> {
    message.get("role").and_then(Value::as_str)
}

fn replay_merges_into_last_user(message: &Value) -> bool {
    message_role(message) == Some("user")
        && !Orchestrator::is_observation_message(
            "user",
            message.get("content").unwrap_or(&Value::Null),
        )
}

/// Build a compaction summary request that stays inside `message_budget` while
/// preserving the longest possible byte-identical prefix of the live request.
///
/// Earlier code only stubbed tool results and, when non-tool history still
/// exceeded the budget, flattened the entire transcript. Flattening changed
/// the second message onward, so the provider cache hit collapsed to the frozen
/// system prompt (768/250835 in the large-context regression). This builder
/// instead trims the latest possible messages first (reasoning, then content
/// head/tail excerpts, tool payloads, and finally trailing tool-paired groups),
/// reserving room for the trailing compaction instruction. The frozen system
/// message and the latest user request stay intact unless the request cannot
/// fit otherwise; tool call/result pairing is verified before returning.
pub(in crate::orchestrator) fn build_compaction_replay(
    messages: &[Value],
    instruction: &str,
    message_budget: i64,
) -> Option<(Vec<Value>, CompactionReplayStats)> {
    let instruction = instruction.trim();
    if messages.is_empty() || instruction.is_empty() || message_budget <= 0 {
        return None;
    }
    let original_messages = messages.len();
    if !replay_tool_pairing_valid(messages) {
        return None;
    }
    let mut costs: Vec<i64> = messages.iter().map(estimate_message_tokens).collect();
    let original_tokens: i64 = costs.iter().sum();
    // Avoid a full history clone for an exact replay that cannot fit anyway.
    if original_tokens <= message_budget {
        if let Some(exact) = replay_compaction_prefix(messages, instruction) {
            let tokens = estimate_messages_tokens(&exact);
            if tokens <= message_budget {
                let pairing_valid = true;
                let stats = CompactionReplayStats {
                    mode: "replay_exact",
                    budget_tokens: message_budget,
                    original_messages,
                    original_tokens,
                    final_messages: exact.len(),
                    final_tokens: tokens,
                    preserved_prefix_messages: original_messages,
                    preserved_prefix_tokens: original_tokens,
                    pruned_tool_results: 0,
                    trimmed_messages: 0,
                    dropped_messages: 0,
                    removed_reasoning_messages: 0,
                    instruction_merged: replay_merges_into_last_user(
                        messages.last().unwrap_or(&Value::Null),
                    ),
                    tool_pairing_valid: pairing_valid,
                };
                return Some((exact, stats));
            }
        }
    }
    // Reserve the instruction as a standalone user message. That is a
    // conservative upper bound even when it merges into a trailing user row,
    // so the final request can never cross the hard budget.
    let instruction_overhead =
        estimate_message_tokens(&json!({"role": "user", "content": instruction})).saturating_add(2);
    let base_budget = message_budget.saturating_sub(instruction_overhead);
    if base_budget <= 0 {
        return None;
    }
    let mut working = messages.to_vec();
    let mut total = original_tokens;
    // The first message is the frozen system head and must stay byte-identical.
    if costs.first().copied().unwrap_or(0) > base_budget {
        return None;
    }
    let protected_user = find_protected_user_index(&working);
    let mut stats = CompactionReplayStats {
        mode: "replay_compacted",
        budget_tokens: message_budget,
        original_messages,
        original_tokens,
        final_messages: 0,
        final_tokens: 0,
        preserved_prefix_messages: 0,
        preserved_prefix_tokens: 0,
        pruned_tool_results: 0,
        trimmed_messages: 0,
        dropped_messages: 0,
        removed_reasoning_messages: 0,
        instruction_merged: false,
        tool_pairing_valid: true,
    };

    // Sink all reductions into the latest possible message so the provider
    // cache still matches the whole earlier prefix.
    let mut index = working.len();
    while index > 1 && total > base_budget {
        index -= 1;
        if Some(index) == protected_user {
            continue;
        }
        let min_tokens = if message_role(&working[index]) == Some("tool") {
            COMPACTION_REPLAY_MIN_TOOL_TOKENS
        } else {
            COMPACTION_REPLAY_MIN_MESSAGE_TOKENS
        };
        reduce_compaction_replay_message(
            &mut working,
            &mut costs,
            &mut total,
            index,
            base_budget,
            min_tokens,
            &mut stats,
        );
    }

    // Last resort before flattening: drop complete trailing messages or tool
    // groups while keeping the frozen head and the latest user request.
    while total > base_budget {
        let protected = find_protected_user_index(&working);
        let removed = drop_tail_replay_group(&mut working, &mut costs, &mut total, protected);
        if removed == 0 {
            break;
        }
        stats.dropped_messages += removed;
    }

    // Only trim the latest user request when everything else is already at its
    // floor, retaining its head/tail requirements rather than discarding it.
    if total > base_budget {
        if let Some(index) = find_protected_user_index(&working) {
            for min_tokens in [COMPACTION_REPLAY_MIN_MESSAGE_TOKENS, 16] {
                if total <= base_budget {
                    break;
                }
                reduce_compaction_replay_message(
                    &mut working,
                    &mut costs,
                    &mut total,
                    index,
                    base_budget,
                    min_tokens,
                    &mut stats,
                );
            }
        }
    }
    if total > base_budget {
        return None;
    }

    let instruction_merged = replay_merges_into_last_user(working.last()?);
    let preserved_prefix_messages = messages
        .iter()
        .zip(&working)
        .take_while(|(a, b)| a == b)
        .count();
    let preserved_prefix_tokens = costs[..preserved_prefix_messages].iter().sum();
    let unchanged = preserved_prefix_messages == original_messages;
    let replay = finish_replay(working, instruction)?;
    let final_tokens = estimate_messages_tokens(&replay);
    if final_tokens > message_budget {
        return None;
    }
    let pairing_valid = replay_tool_pairing_valid(&replay);
    if !pairing_valid {
        return None;
    }
    stats.mode = if stats.dropped_messages > 0 {
        "replay_prefix"
    } else if unchanged {
        "replay_exact"
    } else {
        "replay_compacted"
    };
    stats.final_messages = replay.len();
    stats.final_tokens = final_tokens;
    stats.preserved_prefix_messages = preserved_prefix_messages;
    stats.preserved_prefix_tokens = preserved_prefix_tokens;
    stats.instruction_merged = instruction_merged;
    stats.tool_pairing_valid = pairing_valid;
    Some((replay, stats))
}

fn find_protected_user_index(messages: &[Value]) -> Option<usize> {
    messages
        .iter()
        .enumerate()
        .rev()
        .find(|(index, message)| {
            *index > 0
                && message_role(message) == Some("user")
                && !Orchestrator::is_observation_message(
                    "user",
                    message.get("content").unwrap_or(&Value::Null),
                )
        })
        .map(|(index, _)| index)
}

fn strip_replay_reasoning(message: &mut Value) -> bool {
    // A native call can require the original reasoning or signed thinking block.
    if message_role(message) != Some("assistant")
        || has_tool_call_payload(message)
        || message.get("anthropic_thinking_blocks").is_some()
    {
        return false;
    }
    let Some(obj) = message.as_object_mut() else {
        return false;
    };
    let mut removed = false;
    for key in ["reasoning_content", "reasoning"] {
        if obj.remove(key).is_some() {
            removed = true;
        }
    }
    removed
}

fn trim_replay_text_keep_edges(text: &str, max_tokens: i64, marker: &str) -> String {
    let max_bytes = (max_tokens.max(1) as usize).saturating_mul(4);
    if text.len() <= max_bytes {
        return text.to_string();
    }
    if max_bytes <= marker.len().saturating_add(8) {
        let mut end = max_bytes;
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
        return text[..end].to_string();
    }
    let keep = max_bytes - marker.len();
    let head_budget = keep * 2 / 3;
    let tail_budget = keep - head_budget;
    let mut head_end = head_budget.min(text.len());
    while head_end > 0 && !text.is_char_boundary(head_end) {
        head_end -= 1;
    }
    let mut tail_start = text.len().saturating_sub(tail_budget);
    while tail_start < text.len() && !text.is_char_boundary(tail_start) {
        tail_start += 1;
    }
    if tail_start <= head_end {
        format!("{}{}", &text[..head_end], marker)
    } else {
        format!("{}{}{}", &text[..head_end], marker, &text[tail_start..])
    }
}

fn shrink_replay_message_content(
    message: &mut Value,
    current_content_tokens: i64,
    target_tokens: i64,
) -> bool {
    let target_tokens = target_tokens.max(0);
    if current_content_tokens <= target_tokens {
        return false;
    }
    let Some(obj) = message.as_object_mut() else {
        return false;
    };
    let Some(content) = obj.get("content").cloned() else {
        return false;
    };
    let replacement = match content {
        Value::String(text) => {
            // Never corrupt finalized inline image data.
            if text.contains("data:image/") {
                return false;
            }
            let trimmed = trim_replay_text_keep_edges(
                &text,
                target_tokens,
                COMPACTION_REPLAY_TRUNCATION_MARKER,
            );
            if trimmed == text {
                return false;
            }
            Value::String(trimmed)
        }
        Value::Array(mut parts) => {
            let mut remaining_tokens = current_content_tokens;
            let text_indices: Vec<usize> = parts
                .iter()
                .enumerate()
                .filter_map(|(index, part)| {
                    let is_text = part.get("type").and_then(Value::as_str) == Some("text")
                        || (part.get("type").is_none() && part.get("text").is_some());
                    is_text.then_some(index)
                })
                .collect();
            let mut changed = false;
            for index in text_indices.into_iter().rev() {
                if remaining_tokens <= target_tokens {
                    break;
                }
                let Some(part) = parts.get(index).and_then(Value::as_object) else {
                    continue;
                };
                let Some(text) = part.get("text").and_then(Value::as_str) else {
                    continue;
                };
                let part_tokens = approx_token_count(text);
                if part_tokens == 0 {
                    continue;
                }
                let excess = remaining_tokens - target_tokens;
                let desired = part_tokens.saturating_sub(excess).max(0);
                if desired >= part_tokens {
                    continue;
                }
                let trimmed = if desired == 0 {
                    String::new()
                } else {
                    trim_replay_text_keep_edges(text, desired, COMPACTION_REPLAY_TRUNCATION_MARKER)
                };
                let new_tokens = approx_token_count(&trimmed);
                if let Some(part) = parts.get_mut(index).and_then(Value::as_object_mut) {
                    part.insert("text".to_string(), Value::String(trimmed));
                    remaining_tokens += new_tokens - part_tokens;
                    changed = true;
                }
            }
            if !changed {
                return false;
            }
            Value::Array(parts)
        }
        _ => return false,
    };
    obj.insert("content".to_string(), replacement);
    true
}

fn reduce_compaction_replay_message(
    messages: &mut [Value],
    costs: &mut [i64],
    total: &mut i64,
    index: usize,
    target_total: i64,
    min_tokens: i64,
    stats: &mut CompactionReplayStats,
) {
    if index >= messages.len() || *total <= target_total {
        return;
    }
    let old_cost = costs[index];
    if strip_replay_reasoning(&mut messages[index]) {
        let new_cost = estimate_message_tokens(&messages[index]);
        if new_cost < old_cost {
            *total += new_cost - costs[index];
            costs[index] = new_cost;
            stats.removed_reasoning_messages += 1;
        }
        if *total <= target_total {
            return;
        }
    }
    let content_tokens =
        estimate_content_tokens(messages[index].get("content").unwrap_or(&Value::Null));
    if content_tokens <= min_tokens {
        return;
    }
    let cost = costs[index];
    let excess = (*total - target_total).max(0);
    let desired_content = content_tokens.saturating_sub(excess).max(min_tokens);
    if desired_content >= content_tokens {
        return;
    }
    if shrink_replay_message_content(&mut messages[index], content_tokens, desired_content) {
        let new_cost = estimate_message_tokens(&messages[index]);
        *total += new_cost - costs[index];
        costs[index] = new_cost;
        stats.trimmed_messages += 1;
        if message_role(&messages[index]) == Some("tool") && cost > new_cost {
            stats.pruned_tool_results += 1;
        }
    }
}

fn replay_tool_call_ids(message: &Value) -> Vec<String> {
    let Some(calls) = message
        .get("tool_calls")
        .or_else(|| message.get("toolCalls"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    calls
        .iter()
        .filter_map(|call| call.get("id").and_then(Value::as_str).map(str::to_string))
        .collect()
}

fn replay_tool_call_id(message: &Value) -> Option<&str> {
    for key in ["tool_call_id", "toolCallId", "call_id", "callId"] {
        if let Some(id) = message.get(key).and_then(Value::as_str) {
            if !id.trim().is_empty() {
                return Some(id);
            }
        }
    }
    None
}

/// A request is pairing-balanced when every tool result resolves a pending
/// assistant tool call and no tool call is left without a result.
pub(in crate::orchestrator) fn replay_tool_pairing_valid(messages: &[Value]) -> bool {
    let mut pending = HashSet::new();
    for message in messages {
        match message_role(message) {
            Some("assistant") => {
                let ids = replay_tool_call_ids(message);
                if ids.is_empty() {
                    if !pending.is_empty() {
                        return false;
                    }
                } else {
                    if !pending.is_empty() {
                        return false;
                    }
                    for id in ids {
                        if !pending.insert(id) {
                            return false;
                        }
                    }
                }
            }
            Some("tool") => {
                let Some(id) = replay_tool_call_id(message) else {
                    return false;
                };
                if !pending.remove(id) {
                    return false;
                }
            }
            _ => {
                if !pending.is_empty() {
                    return false;
                }
            }
        }
    }
    pending.is_empty()
}

/// Remove the latest removable message (or whole tool call/result group) while
/// preserving the head anchor, latest user request, and tool pairing. Returns
/// how many messages were removed.
fn drop_tail_replay_group(
    messages: &mut Vec<Value>,
    costs: &mut Vec<i64>,
    total: &mut i64,
    protected_user: Option<usize>,
) -> usize {
    let mut candidate = None;
    for index in (1..messages.len()).rev() {
        if Some(index) == protected_user {
            continue;
        }
        candidate = Some(index);
        break;
    }
    let Some(candidate) = candidate else {
        return 0;
    };
    let mut start = candidate;
    let mut end = candidate;
    match message_role(&messages[candidate]) {
        Some("tool") => {
            while start > 1
                && Some(start - 1) != protected_user
                && message_role(&messages[start - 1]) == Some("tool")
            {
                start -= 1;
            }
            if start > 0
                && Some(start - 1) != protected_user
                && message_role(&messages[start - 1]) == Some("assistant")
                && has_tool_call_payload(&messages[start - 1])
            {
                start -= 1;
            }
            while end + 1 < messages.len()
                && Some(end + 1) != protected_user
                && message_role(&messages[end + 1]) == Some("tool")
            {
                end += 1;
            }
        }
        Some("assistant")
            if has_tool_call_payload(&messages[candidate])
                && candidate + 1 < messages.len()
                && message_role(&messages[candidate + 1]) == Some("tool") =>
        {
            return 0;
        }
        _ => {}
    }
    if start == 0 || Some(start) == protected_user {
        return 0;
    }
    let count = end - start + 1;
    let removed_tokens: i64 = costs[start..=end].iter().sum();
    messages.drain(start..=end);
    costs.drain(start..=end);
    *total -= removed_tokens;
    count
}
