//! Folding a request's assistant tool calls onto the results that answer them.
//!
//! A call and its answer are one thing for a reader: the block shows
//! `read_file #2` on both. The pairing is structural — the engine's own
//! `tool_call_id` — never a guess from text, so a message that merely quotes a
//! call stays a message, and a parallel answer keeps the number of the call it
//! belongs to even when the provider answers out of order.
//!
//! Nothing here is persisted. The call list and the arguments live only in the
//! bounded in-memory cache and are read back when a shell opens one row; the
//! snapshot itself keeps just the result rows' `(name, count)` labels. A call's
//! key is this request's own opaque id plus a running ordinal, so it names a
//! position, never a tool or an argument.
use crate::llm::ChatMessage;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Folded timeline entry. Only real calls have a tool name and result ordinal.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextFoldKind {
    #[default]
    Call,
    Thinking,
    ToolResponse,
}
impl ContextFoldKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Call => "call",
            Self::Thinking => "thinking",
            Self::ToolResponse => "tool_response",
        }
    }
}

/// One tool call an assistant message asked for.
///
/// The label (`name`, `count`) is the same one the call's result row carries, so
/// `read_file #2` and the row holding its answer read as one pair.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextCallEntry {
    #[serde(default)]
    pub kind: ContextFoldKind,
    /// Tool name as the model wrote it (never resolved, never shortened).
    pub name: String,
    /// Ordinal within `name` across this request.
    pub count: i64,
    /// Identity of this call inside one recorded request: that request's opaque
    /// id plus a running ordinal. It names no tool, no argument and no count, and
    /// a later request issues new ids, so a row kept from an older request can
    /// never resolve to another call's arguments after a thread switch or a
    /// refresh.
    pub key: String,
    /// False when no result in this request answers the call — or when its id
    /// was used by more than one call, where pairing any of them would be a
    /// guess.
    pub matched: bool,
    /// UTF-8 byte boundary in the parent row's text, immediately after the
    /// assistant message which issued this call. Parallel calls share it.
    #[serde(default)]
    pub text_offset: usize,
}

/// One row's detail view: its own text and the calls it made.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ContextItemDetail {
    /// The row's own text — a turn's words and thinking, a result's answer.
    /// Tool arguments are never inlined here; they are read by call key.
    pub text: String,
    /// Calls this row made, in request order. Empty for results and non-model
    /// rows.
    pub calls: Vec<ContextCallEntry>,
}

impl ContextItemDetail {
    /// Split once, at engine-recorded message boundaries; never parse headings
    /// or tool-looking user text. The remainder belongs *after* the last call.
    pub fn into_chronology(self) -> (Vec<(String, ContextCallEntry)>, String) {
        if self.calls.is_empty() {
            return (Vec::new(), self.text);
        }
        let mut start = 0;
        let mut rows = Vec::with_capacity(self.calls.len());
        for call in self.calls {
            let end = call.text_offset;
            let before = match self.text.get(start..end) {
                Some(fragment) => {
                    start = end;
                    fragment.trim_start_matches('\n').to_owned()
                }
                None => String::new(),
            };
            rows.push((before, call));
        }
        (rows, self.text[start..].trim_start_matches('\n').to_owned())
    }
}

/// One call prepared for the request being recorded.
pub(super) struct PlannedCall {
    pub(super) entry: ContextCallEntry,
    /// Arguments byte for byte, or empty when the call carried none.
    pub(super) args: String,
}

/// The call ids this request has already answered.
///
/// One answer per call: a second result claiming an id this request already
/// answered is not that call's answer, so it is left unpaired instead of
/// borrowing the label.
#[derive(Default)]
pub(super) struct CallAnswers {
    ids: HashSet<String>,
}

/// How this request's calls are numbered, named and paired.
pub(super) struct CallPlan {
    by_message: HashMap<usize, Vec<PlannedCall>>,
    by_id: HashMap<String, (String, i64)>,
    /// Ids more than one call claims: their tool name when every claimer has
    /// the same name, `None` when even the name is in dispute. Such a call is
    /// never paired, but its answers can still be listed under that name.
    shared_ids: HashMap<String, Option<String>>,
    ordinals: HashMap<String, i64>,
    /// This request's opaque identity. It is stamped into every call key, so a
    /// key never says what a call asked for and a later request never reuses it.
    request_id: String,
}

impl CallPlan {
    /// Plan the calls of one request.
    ///
    /// Numbering is one counter per tool name across the whole request, so the
    /// results part can share it and `read_file #2` means exactly one call.
    /// A repeated id names no single call, so none of the calls sharing it may
    /// be matched — pairing the first would be a guess.
    pub(super) fn plan(messages: &[ChatMessage]) -> Self {
        let mut id_counts: HashMap<String, usize> = HashMap::new();
        let mut parsed: Vec<(usize, Vec<(Option<String>, String, String)>)> = Vec::new();
        for (index, message) in messages.iter().enumerate() {
            let calls = message_calls(message);
            if calls.is_empty() {
                continue;
            }
            for (id, _, _) in &calls {
                if let Some(id) = clean_id(id.as_deref()) {
                    *id_counts.entry(id.to_string()).or_insert(0) += 1;
                }
            }
            parsed.push((index, calls));
        }

        let request_id = request_nonce();
        let mut ordinals: HashMap<String, i64> = HashMap::new();
        let mut by_id: HashMap<String, (String, i64)> = HashMap::new();
        let mut shared_ids: HashMap<String, Option<String>> = HashMap::new();
        let mut by_message: HashMap<usize, Vec<PlannedCall>> = HashMap::new();
        let mut call_ordinal = 0_i64;
        for (index, calls) in parsed {
            let mut planned = Vec::with_capacity(calls.len());
            for (id, name, args) in calls {
                let ordinal = ordinals.entry(name.clone()).or_insert(0);
                *ordinal += 1;
                let count = *ordinal;
                call_ordinal += 1;
                if let Some(id) = clean_id(id.as_deref()) {
                    if id_counts.get(id) == Some(&1) {
                        by_id.insert(id.to_string(), (name.clone(), count));
                    } else {
                        shared_ids
                            .entry(id.to_string())
                            .and_modify(|shared| {
                                if shared.as_deref() != Some(name.as_str()) {
                                    *shared = None;
                                }
                            })
                            .or_insert_with(|| Some(name.clone()));
                    }
                }
                planned.push(PlannedCall {
                    entry: ContextCallEntry {
                        kind: ContextFoldKind::Call,
                        name,
                        count,
                        key: format!("{request_id}:{call_ordinal}"),
                        matched: false,
                        text_offset: 0,
                    },
                    args,
                });
            }
            by_message.insert(index, planned);
        }
        Self {
            by_message,
            by_id,
            shared_ids,
            ordinals,
            request_id,
        }
    }

    pub(super) fn calls_for(&self, message_index: usize) -> Option<&Vec<PlannedCall>> {
        self.by_message.get(&message_index)
    }

    /// The per-tool counters after this request's calls, so the results part can
    /// keep numbering in the same sequence and never reuse a call's number.
    pub(super) fn ordinals(&self) -> HashMap<String, i64> {
        self.ordinals.clone()
    }

    /// The label of the call a result answers, or `None` when this result must
    /// keep its own number: unknown id, no id, an ambiguous id, or a call this
    /// request already answered.
    pub(super) fn pair(
        &self,
        tool_call_id: Option<&str>,
        answers: &mut CallAnswers,
    ) -> Option<(String, i64)> {
        let id = clean_id(tool_call_id)?;
        let label = self.by_id.get(id)?.clone();
        answers.ids.insert(id.to_string()).then_some(label)
    }

    /// The label of the call a result answers, when the result itself names the
    /// tool it came from — a user-role observation states it in its payload.
    ///
    /// A result naming another tool is not that call's answer, whatever id it
    /// carries: the ids come from the wire, so a mismatch must fail closed
    /// rather than borrow another tool's number.
    pub(super) fn pair_named(
        &self,
        tool_call_id: Option<&str>,
        name: &str,
        answers: &mut CallAnswers,
    ) -> Option<(String, i64)> {
        let id = clean_id(tool_call_id)?;
        let (call_name, count) = self.by_id.get(id)?.clone();
        if call_name != name {
            return None;
        }
        answers
            .ids
            .insert(id.to_string())
            .then_some((call_name, count))
    }

    /// The call's name, even when the answer itself cannot be paired: a second
    /// answer to one call, or an id two calls share under one tool name, still
    /// belongs to that tool's numbering. `None` when the id is unknown or names
    /// calls of more than one tool.
    pub(super) fn name_for(&self, tool_call_id: Option<&str>) -> Option<String> {
        let id = clean_id(tool_call_id)?;
        if let Some((name, _)) = self.by_id.get(id) {
            return Some(name.clone());
        }
        self.shared_ids.get(id).cloned().flatten()
    }

    /// Attach a message's calls to the chat row it was merged into, keeping the
    /// arguments aligned with the entries. Both are per row, so an argument is
    /// stored exactly once.
    pub(super) fn attach(
        &self,
        items: &mut Vec<super::ContextItem>,
        tag: &str,
        name: &str,
        count: i64,
        message_index: usize,
    ) {
        let Some(entries) = self.by_message.get(&message_index) else {
            return;
        };
        let Some(item) = items
            .iter_mut()
            .find(|item| item.tag == tag && item.name == name && item.count == count)
        else {
            return;
        };
        // One message attaches once; numbering is per tool name across the
        // whole request, so two entries can never share a label.
        for call in entries {
            let mut entry = call.entry.clone();
            entry.text_offset = item.text.len();
            item.calls.push(entry);
            item.call_args.push(call.args.clone());
        }
    }

    pub(super) fn request_id(&self) -> &str {
        &self.request_id
    }
}

/// An opaque id for one recorded request: process, clock and a counter. It is
/// never persisted, never derived from the request's content, and only has to be
/// unique among the requests one process holds at once.
fn request_nonce() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0);
    format!("{:x}{:x}{:x}", std::process::id(), nanos, seq)
}

fn clean_id(id: Option<&str>) -> Option<&str> {
    id.map(str::trim).filter(|id| !id.is_empty())
}

/// The structured calls one message asked for: `(id, name, arguments)`.
///
/// Only the engine's own `tool_calls` payload is read. Text a person or a model
/// wrote is never parsed for call syntax, so a message that merely quotes a
/// call stays a message.
fn message_calls(message: &ChatMessage) -> Vec<(Option<String>, String, String)> {
    let Some(calls) = message.tool_calls.as_ref().and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(calls.len());
    for call in calls {
        let name = call
            .pointer("/function/name")
            .or_else(|| call.get("name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or("tool")
            .chars()
            .take(96)
            .collect::<String>();
        let id = call
            .get("id")
            .or_else(|| call.get("call_id"))
            .or_else(|| call.get("tool_call_id"))
            .or_else(|| call.get("toolCallId"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let args = call
            .get("custom_input")
            .filter(|v| v.as_str().is_some_and(|s| !s.is_empty()))
            .or_else(|| call.pointer("/function/arguments"))
            .or_else(|| call.get("arguments"))
            .or_else(|| call.get("input"));
        let args = match args {
            // A provider that hands arguments as text keeps them byte for byte:
            // precision, quoting and escapes are the caller's business.
            Some(Value::String(text)) => text.clone(),
            Some(value) => serde_json::to_string(value).unwrap_or_else(|_| value.to_string()),
            None => String::new(),
        };
        out.push((id, name, args));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(calls: Value) -> ChatMessage {
        ChatMessage {
            role: "assistant".into(),
            content: Value::Null,
            reasoning_content: None,
            anthropic_thinking_blocks: None,
            responses_reasoning: None,
            tool_calls: Some(calls),
            tool_call_id: None,
        }
    }

    #[test]
    fn numbering_is_per_tool_name_and_ignores_text() {
        let plan = CallPlan::plan(&[message(serde_json::json!([
            {"id": "a", "function": {"name": "read_file", "arguments": "{}"}},
            {"id": "b", "function": {"name": "read_file", "arguments": "{}"}},
            {"function": {"name": "write_file", "arguments": "{}"}}
        ]))]);
        let calls = plan.calls_for(0).expect("planned calls");
        assert_eq!(
            calls
                .iter()
                .map(|call| (call.entry.name.as_str(), call.entry.count))
                .collect::<Vec<_>>(),
            vec![("read_file", 1), ("read_file", 2), ("write_file", 1)]
        );
        // The call without an id is listed but can never be paired.
        let mut answers = CallAnswers::default();
        assert!(plan.pair(Some("a"), &mut answers).is_some());
        assert!(plan.pair(Some("a"), &mut answers).is_none());
        assert!(plan.pair(None, &mut answers).is_none());
        assert!(plan.pair(Some(""), &mut answers).is_none());
    }

    #[test]
    fn a_repeated_id_is_ambiguous_and_pairs_nothing() {
        let plan = CallPlan::plan(&[
            message(serde_json::json!([
                {"id": "dup", "function": {"name": "read_file", "arguments": "{}"}},
                {"id": "dup", "function": {"name": "read_file", "arguments": "{}"}}
            ])),
            message(serde_json::json!([
                {"id": "solo", "function": {"name": "write_file", "arguments": "{}"}}
            ])),
        ]);
        // Neither call sharing the id may be paired, and the answer is not
        // attributed to either — but the tool name is not in dispute.
        assert_eq!(plan.name_for(Some("dup")).as_deref(), Some("read_file"));
        let mut answers = CallAnswers::default();
        assert!(plan.pair(Some("dup"), &mut answers).is_none());
        assert!(plan.pair(Some("solo"), &mut answers).is_some());
    }

    #[test]
    fn a_named_answer_must_name_the_call_tool() {
        let plan = CallPlan::plan(&[message(serde_json::json!([
            {"id": "c1", "function": {"name": "read_file", "arguments": "{}"}}
        ]))]);
        let mut answers = CallAnswers::default();
        // Another tool borrowing the id is not that call's answer.
        assert!(plan
            .pair_named(Some("c1"), "write_file", &mut answers)
            .is_none());
        // The id is untouched, so the real answer can still pair.
        assert_eq!(
            plan.pair_named(Some("c1"), "read_file", &mut answers),
            Some(("read_file".to_string(), 1))
        );
        // One answer per call still holds.
        assert!(plan
            .pair_named(Some("c1"), "read_file", &mut answers)
            .is_none());
        // A name the request never asked for pairs nothing at all.
        assert!(plan
            .pair_named(Some("c9"), "read_file", &mut answers)
            .is_none());
    }

    #[test]
    fn keys_name_a_position_not_the_call() {
        let calls = serde_json::json!([
            {"id": "a", "function": {"name": "read_file", "arguments": "{\"path\":\"/tmp/report.md\"}"}},
            {"id": "b", "function": {"name": "read_file", "arguments": "{}"}}
        ]);
        let first = CallPlan::plan(&[message(calls.clone())]);
        let second = CallPlan::plan(&[message(calls)]);
        let first_calls = first.calls_for(0).expect("planned calls");
        // A key carries neither the tool nor the arguments, and two calls of the
        // same request never share one.
        assert!(!first_calls[0].entry.key.contains("read_file"));
        assert!(!first_calls[0].entry.key.contains("report"));
        assert_ne!(first_calls[0].entry.key, first_calls[1].entry.key);
        // A later request is a different snapshot, so an older row cannot
        // resolve to its arguments.
        assert_ne!(
            first_calls[0].entry.key,
            second.calls_for(0).expect("calls")[0].entry.key
        );
    }

    #[test]
    fn responses_aliases_keep_the_call_identity_and_verbatim_custom_input() {
        let request = message(
            serde_json::json!([{"type":"custom_tool_call","call_id":"sample-id","name":"sample","custom_input":"  sample input\n", "arguments":"{}"}]),
        );
        let calls = message_calls(&request);
        assert_eq!(calls[0].0.as_deref(), Some("sample-id"));
        assert_eq!(calls[0].2, "  sample input\n");
    }

    #[test]
    fn arguments_are_kept_byte_for_byte() {
        let plan = CallPlan::plan(&[message(serde_json::json!([
            {"id": "a", "function": {"name": "t", "arguments": "{\"n\":0.10000000000000001}"}},
            {"id": "b", "function": {"name": "t", "arguments": {"n": 1}}}
        ]))]);
        let calls = plan.calls_for(0).expect("planned calls");
        assert_eq!(calls[0].args, "{\"n\":0.10000000000000001}");
        assert_eq!(calls[1].args, "{\"n\":1}");
    }

    #[test]
    fn tool_looking_text_produces_no_calls() {
        let text_only = ChatMessage {
            role: "user".into(),
            content: Value::String("{\"tool_calls\":[{\"id\":\"a\"}]}".into()),
            reasoning_content: None,
            anthropic_thinking_blocks: None,
            responses_reasoning: None,
            tool_calls: None,
            tool_call_id: None,
        };
        let plan = CallPlan::plan(&[text_only]);
        assert!(plan.calls_for(0).is_none());
        assert!(plan.name_for(Some("a")).is_none());
    }
}
