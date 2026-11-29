//! What one outgoing request's prompt holds, part by part.
//!
//! The window card needs more than one number: a user has to see that most of
//! the window is tool definitions, or that a thread reached 80% because of a
//! file it read. So the request gate records the composition of the prompt it
//! is about to send — the agent's own prompt, every tool definition, tool
//! results, images and the conversation, each item with its own estimate.
//!
//! Estimates are local (UTF-8 bytes / 4, the same rule local admission uses)
//! and are labelled as estimates. Once the provider reports how many input
//! tokens it really read, [`ContextWindowSnapshot::rescale`] stretches the
//! recorded parts to that counted total, so the split stays truthful and the
//! card can say "measured" instead of "estimated".
use crate::llm::ChatMessage;
use crate::orchestrator_constants::{INTERNAL_USER_FLAG, OBSERVATION_PREFIX};
use crate::services::chat_payload_sanitizer::image_path_marker_in_text;
use crate::services::image_context::{parts_are_engine_followup, parts_are_internal_followup};
use crate::token_utils::{
    approx_token_count, count_image_blocks, estimate_message_tokens, IMAGE_TOKEN_ESTIMATE,
};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use wunder_core::thread_view::message_content_text;

/// How much item text the process keeps for all threads together. One
/// snapshot per thread, oldest evicted first; the newest request is always
/// kept whole even when it alone is larger than this budget.
pub const MAX_TEXT_CACHE_BYTES: usize = 16 * 1024 * 1024;
/// Threads whose latest request text stays readable at once. Past this the
/// oldest request's text is dropped, not shortened.
pub const MAX_TEXT_CACHE_ENTRIES: usize = 8;

/// The parts a prompt is made of, in the order the card lists them.
/// The names are stable keys: the shells own the wording of each part.
pub const PART_KINDS: [&str; 5] = ["system", "tools", "files", "results", "chat"];

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ContextWindowSnapshot {
    /// Model the recorded request went to.
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub provider: String,
    /// The model's context window; 0 when it isn't known.
    #[serde(default)]
    pub window: i64,
    /// What the prompt takes of it.
    #[serde(default)]
    pub tokens: i64,
    /// True once `tokens` is the count the vendor reported for this request.
    #[serde(default)]
    pub measured: bool,
    #[serde(default)]
    pub parts: Vec<ContextPart>,
    /// User turns the prompt carries, for the card's footer note.
    #[serde(default)]
    pub turns: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ContextPart {
    /// One of [`PART_KINDS`].
    pub kind: String,
    #[serde(default)]
    pub tokens: i64,
    #[serde(default)]
    pub items: Vec<ContextItem>,
}

/// One row of a part: a tool definition, a turn of the conversation, one tool
/// result or one image.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ContextItem {
    /// Stable kind for the shell's wording: `prompt`, `reminder`, `tool`,
    /// `turn`, `reply`, `result`, `image`. A tool's own name rides in `name`.
    pub tag: String,
    /// Raw name the card shows as it is (a tool, an image file name); empty
    /// for tagged items the shell words itself.
    #[serde(default)]
    pub name: String,
    /// The row's ordinal within its tag and name: the turn number, the n-th
    /// result of that tool, the n-th image with that file name. It keeps rows
    /// addressable when a thread reads the same file or calls a tool twice.
    #[serde(default)]
    pub count: i64,
    #[serde(default)]
    pub tokens: i64,
    /// Position of the item in the request's message stream. Tool results and
    /// turns use this to stay in conversation order even though they live in
    /// different parts; tool definitions and attachments keep 0.
    #[serde(default)]
    pub order: i64,
    /// The item's own text for the detail view, kept whole. Memory only: the
    /// persisted snapshot deliberately skips it, so the card still describes
    /// the request after a restart while the text can be released with the
    /// process.
    #[serde(skip)]
    pub text: String,
}

/// What a user-role request message means for the card's turn rows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ContextUserKind {
    /// A message a person typed; it opens a new turn row.
    #[default]
    Turn,
    /// A tool result written as a user message when the provider has no native
    /// tool ids; it belongs to the results part, not to a new turn.
    ToolResult,
    /// An engine-added follow-up inside the current turn (an image re-read or
    /// a model notice); it never opens a turn of its own.
    Internal,
}

impl ContextUserKind {
    /// Classify one raw request message before it is converted to
    /// [`ChatMessage`], where `meta` still tells engine-added messages apart.
    pub fn of_request_message(message: &Value) -> Self {
        if message.get("role").and_then(Value::as_str) != Some("user") {
            return Self::Turn;
        }
        if is_internal_meta(message) || is_internal_flag(message) {
            return Self::Internal;
        }
        match message.get("content") {
            Some(Value::String(text)) => {
                if text.trim_start().starts_with(OBSERVATION_PREFIX) {
                    Self::ToolResult
                } else {
                    Self::Turn
                }
            }
            Some(content @ Value::Array(parts)) => {
                // A path hint without text is how the engine re-reads an image,
                // but a person can also send an image without typing anything:
                // when the message still carries the image block, it is theirs.
                // A replayed follow-up may keep that block, so its own prompt
                // and image scaffolding identify it.
                let bare_reread = count_image_blocks(content) == 0
                    && parts_are_internal_followup(parts);
                if bare_reread || parts_are_engine_followup(parts) {
                    Self::Internal
                } else {
                    Self::Turn
                }
            }
            _ => Self::Turn,
        }
    }

    /// Fallback for callers that only kept the wire message and lost `meta`.
    fn of_chat_message(message: &ChatMessage) -> Self {
        if message.role != "user" {
            return Self::Turn;
        }
        match &message.content {
            Value::String(text) if text.trim_start().starts_with(OBSERVATION_PREFIX) => {
                Self::ToolResult
            }
            Value::Array(parts)
                if parts_are_internal_followup(parts) || parts_are_engine_followup(parts) =>
            {
                Self::Internal
            }
            _ => Self::Turn,
        }
    }
}

/// Classify the normalized request messages that will be sent to the provider.
/// The result is parallel to the converted `ChatMessage` list, which skips
/// entries without a role exactly like this function does.
pub fn classify_request_messages(messages: &[Value]) -> Vec<ContextUserKind> {
    messages
        .iter()
        .filter(|message| message.get("role").and_then(Value::as_str).is_some())
        .map(ContextUserKind::of_request_message)
        .collect()
}

fn is_internal_meta(message: &Value) -> bool {
    message
        .pointer("/meta/type")
        .and_then(Value::as_str)
        .is_some_and(|kind| kind == crate::orchestrator_constants::MODEL_CONTEXT_INTERNAL_META_TYPE)
}

/// The replay projection drops `meta`, so an engine-written user row carries a
/// compact flag instead of the meta type.
fn is_internal_flag(message: &Value) -> bool {
    message
        .get(INTERNAL_USER_FLAG)
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

impl ContextWindowSnapshot {
    /// Split a request that is about to be sent into its parts.
    ///
    /// `messages` are the sanitized chat messages and `tools` the exact native
    /// tool definitions handed to the provider, so the card describes the
    /// request rather than a re-derivation of the thread. `user_kinds`, when
    /// the caller still has the raw request messages, marks which user-role
    /// messages were typed by a person and which the engine injected.
    pub fn build(
        provider: &str,
        model: &str,
        window: i64,
        messages: &[ChatMessage],
        tools: Option<&[Value]>,
        user_kinds: Option<&[ContextUserKind]>,
    ) -> Self {
        let mut system = ContextPart {
            kind: "system".into(),
            ..Default::default()
        };
        let mut tools_part = ContextPart {
            kind: "tools".into(),
            ..Default::default()
        };
        let mut files = ContextPart {
            kind: "files".into(),
            ..Default::default()
        };
        let mut results = ContextPart {
            kind: "results".into(),
            ..Default::default()
        };
        let mut chat = ContextPart {
            kind: "chat".into(),
            ..Default::default()
        };

        if let Some(tools) = tools {
            for tool in tools {
                tools_part.items.push(ContextItem {
                    tag: "tool".into(),
                    name: tool_name(tool),
                    count: 1,
                    tokens: json_tokens(tool),
                    order: 0,
                    text: serde_json::to_string_pretty(tool).unwrap_or_default(),
                });
            }
        }

        // One row per result and per image keeps the card itemised: clicking
        // a row shows that call's answer or that image's path, never every
        // answer of the same tool or an empty panel.
        let call_names = tool_call_names(messages);
        let mut result_ordinals: HashMap<String, i64> = HashMap::new();
        let mut image_ordinals: HashMap<String, i64> = HashMap::new();
        let mut unnamed_images = 0_i64;
        let mut turn = 0_i64;
        let mut order = 0_i64;
        for (index, message) in messages.iter().enumerate() {
            order += 1;
            let role = message.role.as_str();
            // `ChatMessage` is what leaves the room; estimating its serialized
            // shape keeps the card in step with the wire format.
            let mut tokens = estimate_message_tokens(&message_value(message));
            let carried = count_image_blocks(&message.content);
            if carried > 0 {
                tokens = (tokens - carried * IMAGE_TOKEN_ESTIMATE).max(0);
            }
            // Anthropic replays its thinking as a block array, which
            // `estimate_message_tokens` does not read: count it here so the
            // row's size matches the text the detail view shows.
            if let Some(blocks) = message.anthropic_thinking_blocks.as_ref() {
                tokens += approx_token_count(&blocks.to_string());
            }
            // The message's own text plus the thinking and tool calls it
            // carries: a row must be able to explain the tokens it is charged
            // for, not only its visible answer.
            let body = message_body_text(message);
            match role {
                "system" => {
                    // A single leading system message is the agent's own prompt;
                    // any later one is a reminder folded into the request.
                    let tag = if system.items.is_empty() {
                        "prompt"
                    } else {
                        "reminder"
                    };
                    system.items.push(ContextItem {
                        tag: tag.into(),
                        name: String::new(),
                        count: 1,
                        tokens,
                        order,
                        text: body.clone(),
                    });
                }
                "tool" => {
                    let name = message
                        .tool_call_id
                        .as_deref()
                        .and_then(|id| call_names.get(id).cloned())
                        .unwrap_or_default();
                    push_result(
                        &mut results.items,
                        &mut result_ordinals,
                        &name,
                        tokens,
                        &body,
                        order,
                    );
                }
                "user" => {
                    let kind = user_kinds
                        .and_then(|kinds| kinds.get(index).copied())
                        .unwrap_or_else(|| ContextUserKind::of_chat_message(message));
                    match kind {
                        ContextUserKind::Turn => {
                            turn += 1;
                            merge_item_counted(
                                &mut chat.items,
                                "turn",
                                "",
                                turn,
                                tokens,
                                &body,
                                order,
                            );
                        }
                        ContextUserKind::ToolResult => {
                            // Providers without native tool ids send the result
                            // back as a user message; it is evidence, not a turn.
                            let payload = body
                                .trim_start()
                                .strip_prefix(OBSERVATION_PREFIX)
                                .unwrap_or(&body)
                                .trim_start();
                            let name = observation_tool_name(payload);
                            if name.is_empty() {
                                if turn > 0 {
                                    merge_item_counted(
                                        &mut chat.items,
                                        "turn",
                                        "",
                                        turn,
                                        tokens,
                                        &body,
                                        order,
                                    );
                                }
                            } else {
                                push_result(
                                    &mut results.items,
                                    &mut result_ordinals,
                                    &name,
                                    tokens,
                                    payload,
                                    order,
                                );
                            }
                        }
                        ContextUserKind::Internal => {
                            // Image re-reads and model notices live inside the
                            // turn that caused them; they never open a row.
                            if turn > 0 {
                                merge_item_counted(
                                    &mut chat.items,
                                    "turn",
                                    "",
                                    turn,
                                    tokens,
                                    &body,
                                    order,
                                );
                            }
                        }
                    }
                }
                "assistant" => {
                    // A turn's request and its answer are one row: the card
                    // reads "Turn 3", not a second anonymous row per reply.
                    if turn > 0 {
                        merge_item_counted(&mut chat.items, "turn", "", turn, tokens, &body, order);
                    }
                }
                _ => {
                    if turn > 0 {
                        merge_item_counted(&mut chat.items, "turn", "", turn, tokens, &body, order);
                    }
                }
            }
            if carried > 0 {
                let paths = image_paths_in_message(&message.content);
                for image_index in 0..carried as usize {
                    let path = paths.get(image_index).map(String::as_str).unwrap_or("");
                    if path.is_empty() {
                        unnamed_images += 1;
                        continue;
                    }
                    let name = image_display_name(path);
                    let ordinal = image_ordinals.entry(name.clone()).or_insert(0);
                    *ordinal += 1;
                    files.items.push(ContextItem {
                        tag: "image".into(),
                        name,
                        count: *ordinal,
                        tokens: IMAGE_TOKEN_ESTIMATE,
                        order: 0,
                        text: path.to_string(),
                    });
                }
            }
        }

        if unnamed_images > 0 {
            files.items.push(ContextItem {
                tag: "image".into(),
                name: String::new(),
                count: unnamed_images,
                tokens: unnamed_images * IMAGE_TOKEN_ESTIMATE,
                order: 0,
                text: String::new(),
            });
        }

        let mut parts = Vec::with_capacity(PART_KINDS.len());
        let turns = chat.items.iter().filter(|item| item.tag == "turn").count() as i64;
        for part in [system, tools_part, files, results, chat].into_iter() {
            if part.items.is_empty() {
                continue;
            }
            let tokens: i64 = part.items.iter().map(|item| item.tokens).sum();
            parts.push(ContextPart { tokens, ..part });
        }
        let total: i64 = parts.iter().map(|part| part.tokens).sum();
        Self {
            model: model.to_string(),
            provider: provider.to_string(),
            window: window.max(0),
            tokens: total,
            measured: false,
            parts,
            turns,
        }
    }

    /// Stretch the recorded parts to the count the vendor reported for this
    /// request: the split was measured from the request, its total is the
    /// vendor's. Largest-remainder keeps every level adding up exactly.
    pub fn rescale(&mut self, total: i64) {
        let total = total.max(0);
        let current: i64 = self.parts.iter().map(|part| part.tokens).sum();
        if current <= 0 {
            self.tokens = total;
            self.measured = true;
            return;
        }
        let part_targets = largest_remainder(
            &self
                .parts
                .iter()
                .map(|part| part.tokens)
                .collect::<Vec<_>>(),
            total,
        );
        for (part, target) in self.parts.iter_mut().zip(part_targets) {
            let item_targets = largest_remainder(
                &part.items.iter().map(|i| i.tokens).collect::<Vec<_>>(),
                target,
            );
            for (item, value) in part.items.iter_mut().zip(item_targets) {
                item.tokens = value;
            }
            part.tokens = target;
        }
        self.tokens = total;
        self.measured = true;
    }

    pub fn part(&self, kind: &str) -> Option<&ContextPart> {
        self.parts.iter().find(|part| part.kind == kind)
    }

    pub fn is_empty(&self) -> bool {
        self.parts.is_empty()
    }

    /// The memory-only text behind one card row. `slot` is the shell's 1-based
    /// palette index; tag, name and count identify the row exactly as the
    /// snapshot recorded it. Counts are per tag and name: the turn number, the
    /// n-th result of a tool, the n-th image with that file name.
    pub fn item_text(&self, slot: i32, tag: &str, name: &str, count: i64) -> Option<String> {
        let kind = PART_KINDS.get(slot.checked_sub(1)? as usize)?;
        let part = self.part(kind)?;
        part.items
            .iter()
            .find(|item| item.tag == tag && item.name == name && item.count == count)
            .map(|item| item.text.clone())
            .filter(|text| !text.is_empty())
    }

    /// Bytes this snapshot's text occupies in the bounded cache.
    pub fn text_bytes(&self) -> usize {
        self.parts
            .iter()
            .flat_map(|part| part.items.iter())
            .map(|item| item.text.len())
            .sum()
    }
}

/// One snapshot's text, kept only while the process lives. The card can reopen
/// the thread's last request without ever writing prompt text to storage.
#[derive(Default)]
pub struct ContextTextCache {
    inner: Mutex<TextCacheState>,
}

#[derive(Default)]
struct TextCacheState {
    tick: u64,
    bytes: usize,
    entries: HashMap<String, TextCacheEntry>,
}

struct TextCacheEntry {
    tick: u64,
    bytes: usize,
    snapshot: ContextWindowSnapshot,
}

impl ContextTextCache {
    pub fn put(&self, user_id: &str, session_id: &str, snapshot: ContextWindowSnapshot) {
        let key = text_cache_key(user_id, session_id);
        let mut state = self.inner.lock();
        if let Some(old) = state.entries.remove(&key) {
            state.bytes = state.bytes.saturating_sub(old.bytes);
        }
        let bytes = snapshot.text_bytes();
        if bytes == 0 {
            return;
        }
        state.tick = state.tick.wrapping_add(1);
        let tick = state.tick;
        state.bytes += bytes;
        state.entries.insert(
            key,
            TextCacheEntry {
                tick,
                bytes,
                snapshot,
            },
        );
        // Drop whole requests, never text inside one: the newest snapshot stays
        // readable even when it alone is larger than the budget, because the
        // card's text is for reading the request, not for sampling it.
        while state.entries.len() > 1
            && (state.bytes > MAX_TEXT_CACHE_BYTES
                || state.entries.len() > MAX_TEXT_CACHE_ENTRIES)
        {
            let Some(oldest) = state
                .entries
                .values()
                .min_by_key(|entry| entry.tick)
                .map(|entry| entry.tick)
            else {
                break;
            };
            let Some((key, entry)) = state
                .entries
                .iter()
                .find(|(_, entry)| entry.tick == oldest)
                .map(|(key, entry)| (key.clone(), entry.bytes))
            else {
                break;
            };
            state.entries.remove(&key);
            state.bytes = state.bytes.saturating_sub(entry);
        }
    }

    pub fn text(
        &self,
        user_id: &str,
        session_id: &str,
        slot: i32,
        tag: &str,
        name: &str,
        count: i64,
    ) -> Option<String> {
        let key = text_cache_key(user_id, session_id);
        let mut state = self.inner.lock();
        state.tick = state.tick.wrapping_add(1);
        let tick = state.tick;
        let entry = state.entries.get_mut(&key)?;
        entry.tick = tick;
        entry.snapshot.item_text(slot, tag, name, count)
    }

    pub fn forget_session(&self, user_id: &str, session_id: &str) {
        let key = text_cache_key(user_id, session_id);
        let mut state = self.inner.lock();
        if let Some(old) = state.entries.remove(&key) {
            state.bytes = state.bytes.saturating_sub(old.bytes);
        }
    }

    /// Diagnostics only: live entry count and text bytes against the hard budget.
    pub fn memory_stats(&self) -> (usize, usize, usize) {
        let state = self.inner.lock();
        (state.entries.len(), state.bytes, MAX_TEXT_CACHE_BYTES)
    }

    /// Release the last-request text cache; the next request repopulates it.
    pub fn clear(&self) -> usize {
        let mut state = self.inner.lock();
        let entries = state.entries.len();
        state.entries.clear();
        state.bytes = 0;
        entries
    }
}

fn text_cache_key(user_id: &str, session_id: &str) -> String {
    format!("{user_id}\u{1f}{session_id}")
}

/// The name a tool definition carries. Native function tools nest it under
/// `function`; freeform and older shapes keep it at the top.
fn tool_name(tool: &Value) -> String {
    tool.pointer("/function/name")
        .or_else(|| tool.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or("tool")
        .chars()
        .take(96)
        .collect()
}

/// call id → tool name, from the assistant messages that asked for them.
fn tool_call_names(messages: &[ChatMessage]) -> std::collections::HashMap<String, String> {
    let mut names = std::collections::HashMap::new();
    for message in messages {
        let Some(calls) = message.tool_calls.as_ref().and_then(Value::as_array) else {
            continue;
        };
        for call in calls {
            let id = call
                .get("id")
                .or_else(|| call.get("tool_call_id"))
                .and_then(Value::as_str);
            let name = call
                .pointer("/function/name")
                .or_else(|| call.get("name"))
                .and_then(Value::as_str);
            if let (Some(id), Some(name)) = (id, name) {
                names.insert(id.to_string(), name.chars().take(96).collect());
            }
        }
    }
    names
}

fn message_value(message: &ChatMessage) -> Value {
    serde_json::to_value(message).unwrap_or(Value::Null)
}

/// Append one result row; `count` is that tool's ordinal, so two calls to the
/// same tool stay separately addressable.
fn push_result(
    items: &mut Vec<ContextItem>,
    ordinals: &mut HashMap<String, i64>,
    name: &str,
    tokens: i64,
    text: &str,
    order: i64,
) {
    let ordinal = ordinals.entry(name.to_string()).or_insert(0);
    *ordinal += 1;
    items.push(ContextItem {
        tag: "result".into(),
        name: name.to_string(),
        count: *ordinal,
        tokens,
        order,
        text: text.to_string(),
    });
}

/// The tool a fallback observation came from, from its compact payload.
fn observation_tool_name(payload: &str) -> String {
    serde_json::from_str::<Value>(payload)
        .ok()
        .and_then(|value| {
            value
                .get("tool")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .map(|name| name.trim().chars().take(96).collect())
        .unwrap_or_default()
}

/// The file name an image row shows; the full path stays in the row's text.
fn image_display_name(path: &str) -> String {
    path.rsplit(['/', '\\'])
        .find(|segment| !segment.is_empty())
        .unwrap_or(path)
        .trim()
        .to_string()
}

/// Path hints carried before each image, in image order. Empty strings stay
/// for images the request gave no hint for (pasted images without a file).
fn image_paths_in_message(content: &Value) -> Vec<String> {
    let mut paths = Vec::new();
    collect_image_paths(content, &mut None, &mut paths);
    paths
}

fn collect_image_paths(content: &Value, last_path: &mut Option<String>, out: &mut Vec<String>) {
    match content {
        Value::String(text) => {
            if let Some(path) = image_path_marker_in_text(text) {
                *last_path = Some(path);
            }
            let carried = count_image_blocks(&Value::String(text.clone()));
            for _ in 0..carried {
                out.push(last_path.clone().unwrap_or_default());
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_image_paths(item, last_path, out);
            }
        }
        Value::Object(map) => {
            let part_type = map
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_lowercase();
            if part_type == "text" {
                if let Some(text) = map.get("text").and_then(Value::as_str) {
                    if let Some(path) = image_path_marker_in_text(text) {
                        *last_path = Some(path);
                    }
                }
            } else if part_type == "image_url" || map.contains_key("image_url") {
                out.push(last_path.clone().unwrap_or_default());
            }
        }
        _ => {}
    }
}

/// Gather one message into the turn row it belongs to.
fn merge_item_counted(
    items: &mut Vec<ContextItem>,
    tag: &str,
    name: &str,
    count: i64,
    tokens: i64,
    text: &str,
    order: i64,
) {
    if let Some(item) = items
        .iter_mut()
        .find(|item| item.tag == tag && item.count == count && item.name == name)
    {
        item.tokens += tokens;
        append_text(item, text);
        return;
    }
    items.push(ContextItem {
        tag: tag.into(),
        name: name.into(),
        count,
        tokens,
        order,
        text: text.to_string(),
    });
}

fn append_text(item: &mut ContextItem, text: &str) {
    if text.is_empty() {
        return;
    }
    if !item.text.is_empty() {
        item.text.push_str("\n\n");
    }
    item.text.push_str(text);
}

/// Everything one message adds to the request, as text: its content, the
/// thinking it carries and the tool calls it asks for. The card's detail view
/// is the only place a reader can see why a row is as large as it is, so it
/// must not stop at the visible answer.
fn message_body_text(message: &ChatMessage) -> String {
    let mut sections: Vec<String> = Vec::new();
    if let Some(thinking) = reasoning_text(message) {
        sections.push(section(
            &crate::i18n::t("context_window.text.thinking"),
            &thinking,
        ));
    }
    if let Some(content) =
        message_content_text(&message.content).filter(|text| !text.trim().is_empty())
    {
        sections.push(content);
    }
    if let Some(calls) = message.tool_calls.as_ref().and_then(tool_calls_text) {
        sections.push(section(
            &crate::i18n::t("context_window.text.tool_calls"),
            &calls,
        ));
    }
    sections.join("\n\n")
}

fn section(label: &str, text: &str) -> String {
    format!("[{label}]\n{}", text.trim_end())
}

/// A message's thinking, whichever shape the provider replays: an OpenAI-style
/// reasoning string, Anthropic thinking blocks, or Responses reasoning items.
/// Redacted/encrypted thinking keeps a placeholder so its absence is not
/// mistaken for a missing row.
fn reasoning_text(message: &ChatMessage) -> Option<String> {
    let mut blocks: Vec<String> = Vec::new();
    if let Some(text) = message
        .reasoning_content
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
    {
        blocks.push(text.to_string());
    }
    if let Some(items) = message
        .anthropic_thinking_blocks
        .as_ref()
        .and_then(Value::as_array)
    {
        for item in items {
            match item.get("type").and_then(Value::as_str) {
                Some("thinking") => {
                    if let Some(text) = item
                        .get("thinking")
                        .or_else(|| item.get("text"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|text| !text.is_empty())
                    {
                        blocks.push(text.to_string());
                    }
                }
                Some("redacted_thinking") => {
                    blocks.push(crate::i18n::t("context_window.text.redacted_thinking"));
                }
                _ => {}
            }
        }
    }
    if let Some(items) = message
        .responses_reasoning
        .as_ref()
        .and_then(|replay| replay.get("items"))
        .and_then(Value::as_array)
    {
        for item in items {
            if item.get("type").and_then(Value::as_str) != Some("reasoning") {
                continue;
            }
            for key in ["summary", "content"] {
                let Some(parts) = item.get(key).and_then(Value::as_array) else {
                    continue;
                };
                for part in parts {
                    if let Some(text) = part
                        .get("text")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|text| !text.is_empty())
                    {
                        blocks.push(text.to_string());
                    }
                }
            }
        }
    }
    (!blocks.is_empty()).then(|| blocks.join("\n\n"))
}

/// The calls a message asks for, one per block: name plus its arguments. They
/// are serialized into the request and charged like any other text.
fn tool_calls_text(calls: &Value) -> Option<String> {
    let items = calls.as_array()?;
    let mut out: Vec<String> = Vec::new();
    for call in items {
        let name = call
            .pointer("/function/name")
            .or_else(|| call.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("tool");
        let args = call
            .pointer("/function/arguments")
            .or_else(|| call.get("arguments"))
            .or_else(|| call.get("input"));
        let args = match args {
            Some(Value::String(text)) => text.trim().to_string(),
            Some(value) => {
                serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
            }
            None => String::new(),
        };
        if args.is_empty() {
            out.push(name.to_string());
        } else {
            out.push(format!("{name}\n{args}"));
        }
    }
    (!out.is_empty()).then(|| out.join("\n\n"))
}

fn json_tokens(value: &Value) -> i64 {
    approx_token_count(&value.to_string())
}

/// Split `target` across `values` in proportion, each level summing exactly to
/// it. Values are floored first, the remainder goes to the largest fractions.
fn largest_remainder(values: &[i64], target: i64) -> Vec<i64> {
    let sum: i64 = values.iter().map(|value| (*value).max(0)).sum();
    if values.is_empty() {
        return Vec::new();
    }
    if sum <= 0 || target <= 0 {
        return vec![0; values.len()];
    }
    let mut out = Vec::with_capacity(values.len());
    let mut fractions = Vec::with_capacity(values.len());
    for (index, value) in values.iter().enumerate() {
        let value = (*value).max(0);
        let exact = (value as i128) * (target as i128);
        let floor = (exact / (sum as i128)) as i64;
        out.push(floor);
        fractions.push((exact % (sum as i128), index, value));
    }
    let mut left = target - out.iter().sum::<i64>();
    fractions.sort_by(|a, b| b.0.cmp(&a.0).then(b.2.cmp(&a.2)).then(a.1.cmp(&b.1)));
    for (_, index, _) in fractions.iter().take(left.max(0) as usize) {
        out[*index] += 1;
        left -= 1;
        if left <= 0 {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn text(role: &str, content: &str) -> ChatMessage {
        ChatMessage {
            role: role.into(),
            content: Value::String(content.into()),
            reasoning_content: None,
            anthropic_thinking_blocks: None,
            responses_reasoning: None,
            tool_calls: None,
            tool_call_id: None,
        }
    }

    fn request() -> Vec<ChatMessage> {
        let mut call = text("assistant", "");
        call.content = Value::Null;
        call.tool_calls = Some(json!([
            {"id":"c1","type":"function","function":{"name":"read_file","arguments":"{}"}}
        ]));
        let mut result = text("tool", "file body");
        result.tool_call_id = Some("c1".into());
        vec![
            text("system", "agent instructions"),
            text("user", "first question"),
            text("assistant", "first answer"),
            text("user", "second question"),
            call,
            result,
            text("assistant", "done"),
        ]
    }

    #[test]
    fn parts_cover_the_whole_prompt_and_name_tool_results() {
        let tools = vec![
            json!({"type":"function","function":{"name":"read_file","description":"d"}}),
            json!({"type":"function","function":{"name":"goal","description":"g"}}),
        ];
        let snapshot = ContextWindowSnapshot::build(
            "openai",
            "gpt-5.5",
            128_000,
            &request(),
            Some(&tools),
            None,
        );
        assert_eq!(snapshot.model, "gpt-5.5");
        assert_eq!(snapshot.window, 128_000);
        assert!(!snapshot.measured);
        let total: i64 = snapshot.parts.iter().map(|p| p.tokens).sum();
        assert_eq!(snapshot.tokens, total);
        let tools_part = snapshot.part("tools").expect("tools part");
        let names: Vec<_> = tools_part.items.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, ["read_file", "goal"]);
        let results = snapshot.part("results").expect("results part");
        assert_eq!(results.items.len(), 1);
        assert_eq!(results.items[0].name, "read_file");
        assert_eq!(results.items[0].count, 1);
        let chat = snapshot.part("chat").expect("chat part");
        assert!(chat.items.iter().any(|i| i.tag == "turn" && i.count == 2));
        assert_eq!(snapshot.turns, 2);
        // The result came after the first two turns in the message stream and
        // must stay there rather than being listed ahead of every turn.
        assert_eq!(chat.items[0].order, 2);
        assert_eq!(chat.items[1].order, 4);
        assert_eq!(results.items[0].order, 6);
    }

    #[test]
    fn images_are_carried_by_the_files_part_not_the_message() {
        let mut messages = vec![text("user", "")];
        messages[0].content = json!([
            {"type":"text","text":"look"},
            {"type":"image_url","image_url":{"url":"data:image/png;base64,AA=="}}
        ]);
        let snapshot = ContextWindowSnapshot::build("p", "m", 0, &messages, None, None);
        let files = snapshot.part("files").expect("files part");
        assert_eq!(files.items[0].count, 1);
        assert_eq!(files.items[0].tokens, IMAGE_TOKEN_ESTIMATE);
        let chat = snapshot.part("chat").expect("chat part");
        // The turn keeps its text and envelope, never the image again.
        assert!(chat.items[0].tokens < IMAGE_TOKEN_ESTIMATE);
    }

    #[test]
    fn rescale_keeps_every_level_summing_to_the_measured_total() {
        let mut snapshot = ContextWindowSnapshot::build(
            "p",
            "m",
            8_000,
            &request(),
            Some(&[json!({"type":"function","function":{"name":"t","description":"d"}})]),
            None,
        );
        snapshot.rescale(9_000);
        assert!(snapshot.measured);
        assert_eq!(snapshot.tokens, 9_000);
        let parts: i64 = snapshot.parts.iter().map(|p| p.tokens).sum();
        assert_eq!(parts, 9_000);
        for part in &snapshot.parts {
            assert_eq!(
                part.items.iter().map(|i| i.tokens).sum::<i64>(),
                part.tokens
            );
        }
    }

    #[test]
    fn empty_requests_record_no_parts() {
        let snapshot = ContextWindowSnapshot::build("p", "m", 4_000, &[], None, None);
        assert!(snapshot.is_empty());
        assert_eq!(snapshot.tokens, 0);
    }

    #[test]
    fn item_text_stays_out_of_the_persisted_snapshot() {
        let snapshot = ContextWindowSnapshot::build(
            "p",
            "m",
            8_000,
            &request(),
            Some(&[json!({"type":"function","function":{"name":"read_file","description":"d"}})]),
            None,
        );
        assert_eq!(
            snapshot.item_text(1, "prompt", "", 1),
            Some("agent instructions".to_string())
        );
        assert_eq!(
            snapshot.item_text(4, "result", "read_file", 1),
            Some("file body".to_string())
        );
        let stored = serde_json::to_string(&snapshot).expect("snapshot serializes");
        assert!(!stored.contains("agent instructions"));
        assert!(!stored.contains("file body"));
        let reloaded: ContextWindowSnapshot =
            serde_json::from_str(&stored).expect("snapshot parses");
        assert_eq!(reloaded.item_text(1, "prompt", "", 1), None);
    }

    #[test]
    fn turn_text_uses_the_turn_ordinal() {
        let snapshot = ContextWindowSnapshot::build("p", "m", 8_000, &request(), None, None);
        let first = snapshot
            .item_text(5, "turn", "", 1)
            .expect("first turn text");
        let second = snapshot
            .item_text(5, "turn", "", 2)
            .expect("second turn text");
        assert!(first.starts_with("first question"), "{first}");
        assert!(second.starts_with("second question"), "{second}");
        assert_ne!(first, second);
    }

    #[test]
    fn turn_text_carries_thinking_and_tool_calls() {
        let mut assistant = text("assistant", "final answer");
        assistant.reasoning_content = Some("weighed the options".into());
        assistant.anthropic_thinking_blocks = Some(json!([
            {"type": "thinking", "thinking": "checked the files", "signature": "s"},
            {"type": "redacted_thinking", "data": "opaque"}
        ]));
        assistant.tool_calls = Some(json!([
            {
                "id": "c1",
                "type": "function",
                "function": {"name": "read_file", "arguments": "{\"path\":\"a.txt\"}"}
            }
        ]));
        let messages = vec![text("user", "question"), assistant];
        let snapshot = ContextWindowSnapshot::build("p", "m", 8_000, &messages, None, None);
        let text = snapshot.item_text(5, "turn", "", 1).expect("turn text");
        assert!(text.starts_with("question"), "{text}");
        assert!(text.contains("weighed the options"), "{text}");
        assert!(text.contains("checked the files"), "{text}");
        assert!(text.contains("read_file"), "{text}");
        assert!(text.contains("a.txt"), "{text}");
        assert!(text.contains("final answer"), "{text}");
    }

    #[test]
    fn anthropic_thinking_counts_toward_the_turn_size() {
        let mut assistant = text("assistant", "answer");
        assistant.anthropic_thinking_blocks = Some(json!([
            {"type": "thinking", "thinking": "x".repeat(4_000), "signature": "s"}
        ]));
        let messages = vec![text("user", "question"), assistant];
        let snapshot =
            ContextWindowSnapshot::build("anthropic", "m", 128_000, &messages, None, None);
        let chat = snapshot.part("chat").expect("chat part");
        assert!(chat.items[0].tokens > 1_000, "{}", chat.items[0].tokens);
    }

    #[test]
    fn long_item_text_is_kept_whole_in_memory() {
        let long = "x".repeat(256 * 1024);
        let messages = vec![text("system", &long)];
        let snapshot = ContextWindowSnapshot::build("p", "m", 8_000, &messages, None, None);
        let system = snapshot.part("system").expect("system part");
        assert_eq!(system.items[0].text.len(), long.len());
        assert_eq!(
            snapshot.item_text(1, "prompt", "", 1),
            Some(system.items[0].text.clone())
        );
    }

    #[test]
    fn each_tool_result_is_its_own_row() {
        let mut calls = text("assistant", "");
        calls.content = Value::Null;
        calls.tool_calls = Some(json!([
            {"id":"c1","type":"function","function":{"name":"read_file","arguments":"{}"}},
            {"id":"c2","type":"function","function":{"name":"read_file","arguments":"{}"}}
        ]));
        let mut first = text("tool", "first body");
        first.tool_call_id = Some("c1".into());
        let mut second = text("tool", "second body");
        second.tool_call_id = Some("c2".into());
        let messages = vec![text("user", "read both"), calls, first, second];
        let snapshot = ContextWindowSnapshot::build("p", "m", 8_000, &messages, None, None);
        let results = snapshot.part("results").expect("results part");
        assert_eq!(results.items.len(), 2);
        assert_eq!(results.items[0].name, "read_file");
        assert_eq!(results.items[0].count, 1);
        assert_eq!(results.items[1].name, "read_file");
        assert_eq!(results.items[1].count, 2);
        assert_eq!(
            snapshot.item_text(4, "result", "read_file", 1),
            Some("first body".to_string())
        );
        assert_eq!(
            snapshot.item_text(4, "result", "read_file", 2),
            Some("second body".to_string())
        );
    }

    #[test]
    fn observations_and_internal_followups_do_not_open_turns() {
        let mut observation = text("user", "");
        observation.content = Value::String(
            "tool_response: {\"tool\":\"read_file\",\"ok\":true,\"result\":\"body\"}".into(),
        );
        let mut reread = text("user", "");
        reread.content = json!([
            {"type":"text","text":"[image_path:/tmp/a.png]"},
            {"type":"image_url","image_url":{"url":"data:image/png;base64,AA=="}}
        ]);
        let messages = vec![
            text("user", "question"),
            text("assistant", "checking"),
            observation,
            text("assistant", "looks good"),
            reread,
            text("assistant", "done"),
        ];
        let kinds = vec![
            ContextUserKind::Turn,
            ContextUserKind::Turn,
            ContextUserKind::ToolResult,
            ContextUserKind::Turn,
            ContextUserKind::Internal,
            ContextUserKind::Turn,
        ];
        let snapshot = ContextWindowSnapshot::build("p", "m", 8_000, &messages, None, Some(&kinds));
        assert_eq!(snapshot.turns, 1);
        let chat = snapshot.part("chat").expect("chat part");
        assert_eq!(chat.items.len(), 1);
        // Intermediate model text stays in the one turn the person opened.
        assert!(chat.items[0].text.contains("checking"));
        assert!(chat.items[0].text.contains("looks good"));
        assert!(!chat.items[0].text.contains("tool_response"));
        let results = snapshot.part("results").expect("results part");
        assert_eq!(results.items.len(), 1);
        assert_eq!(results.items[0].name, "read_file");
        assert_eq!(
            snapshot.item_text(4, "result", "read_file", 1),
            Some("{\"tool\":\"read_file\",\"ok\":true,\"result\":\"body\"}".to_string())
        );
        let files = snapshot.part("files").expect("files part");
        assert_eq!(files.items[0].name, "a.png");
        assert_eq!(files.items[0].text, "/tmp/a.png");
    }

    #[test]
    fn raw_request_meta_separates_turns_from_engine_messages() {
        let raw = vec![
            json!({"role":"user","content":"hello"}),
            json!({"role":"user","content":"tool_response: {\"tool\":\"read_file\"}"}),
            json!({
                "role":"user",
                "content":[
                    {"type":"text","text":"[image_path:/tmp/a.png]"},
                    {"type":"image_url","image_url":{"url":"data:image/png;base64,AA=="}}
                ],
                "meta":{"type":"model_context_internal"}
            }),
            json!({
                "role":"user",
                "content":[
                    {"type":"text","text":"[image_path:/tmp/b.png]"},
                    {"type":"image_url","image_url":{"url":"data:image/png;base64,AA=="}}
                ]
            }),
        ];
        assert_eq!(
            classify_request_messages(&raw),
            vec![
                ContextUserKind::Turn,
                ContextUserKind::ToolResult,
                ContextUserKind::Internal,
                // An image-only message from a person keeps its own turn.
                ContextUserKind::Turn
            ]
        );
    }

    #[test]
    fn replayed_engine_followups_do_not_open_turns() {
        // Shaped like the request the gate records after a replay: `meta` is
        // gone, so one follow-up is only marked by its compact flag and the
        // other only by its own prompt and image scaffolding.
        let raw = vec![
            json!({"role":"user","content":"first question"}),
            json!({"role":"assistant","content":"","tool_calls":[
                {"id":"c1","type":"function","function":{"name":"read_image","arguments":"{}"}}
            ]}),
            json!({"role":"tool","tool_call_id":"c1","content":"view.png"}),
            json!({
                "role":"user",
                "content":[
                    {"type":"text","text":crate::i18n::t("tool.read_image.followup_prompt")},
                    {"type":"text","text":"[image_view] View downscaled from 1180x1000 to 472x400."},
                    {"type":"text","text":"[image_path:/tmp/view.png] source path for this image"}
                ],
                "internal_user":true
            }),
            json!({"role":"assistant","content":"checked"}),
            json!({
                "role":"user",
                "content":[
                    {"type":"text","text":format!(
                        "{} (normalized 1280x720)",
                        crate::i18n::t("tool.desktop_control.followup_prompt")
                    )},
                    {"type":"text","text":"[inline image omitted from persisted context]"}
                ]
            }),
            json!({"role":"assistant","content":"done"}),
            json!({"role":"user","content":"second question"}),
        ];
        let kinds = classify_request_messages(&raw);
        // Only user rows can open a turn; the classifier still reports a kind
        // for every request message.
        assert_eq!(
            raw.iter()
                .zip(&kinds)
                .filter(|(message, kind)| message["role"] == "user"
                    && **kind == ContextUserKind::Turn)
                .count(),
            2
        );

        // The same follow-ups rebuilt as request messages: the second one lost
        // its flag entirely, so only its own prompt and scaffolding are left.
        let mut messages = vec![
            text("system", "agent instructions"),
            text("user", "first question"),
            text("assistant", "checked"),
        ];
        messages.push(ChatMessage {
            role: "user".into(),
            content: json!([
                {"type":"text","text":crate::i18n::t("tool.browser.screenshot_followup_prompt")},
                {"type":"text","text":"[image_path:/tmp/browser.png] source path for this image"}
            ]),
            reasoning_content: None,
            anthropic_thinking_blocks: None,
            responses_reasoning: None,
            tool_calls: None,
            tool_call_id: None,
        });
        messages.push(text("assistant", "done"));
        messages.push(text("user", "second question"));
        let snapshot = ContextWindowSnapshot::build("p", "m", 8_000, &messages, None, None);
        assert_eq!(snapshot.turns, 2);
        let chat = snapshot.part("chat").expect("chat part");
        assert_eq!(chat.items.len(), 2);
        assert!(chat.items[0].text.contains("checked"));
        assert!(!chat.items[0].text.contains("screenshot"));
    }

    #[test]
    fn text_cache_answers_by_row_and_forgets_the_session() {
        let snapshot = ContextWindowSnapshot::build("p", "m", 8_000, &request(), None, None);
        let cache = ContextTextCache::default();
        cache.put("u", "s", snapshot);
        let text = cache
            .text("u", "s", 5, "turn", "", 1)
            .expect("cached turn text");
        assert!(text.starts_with("first question"));
        cache.forget_session("u", "s");
        assert_eq!(cache.text("u", "s", 5, "turn", "", 1), None);
    }
}
