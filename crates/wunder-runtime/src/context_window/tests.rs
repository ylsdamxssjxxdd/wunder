//! Card rows for the request the gate recorded: turn counting, part slots,
//! detail addressing and the rescale that follows the vendor's own count.

use super::*;
use crate::orchestrator_constants::{
    COMPACTION_CONTINUATION_KIND, COMPACTION_KIND_FIELD, COMPACTION_META_TYPE,
    COMPACTION_SUMMARY_KIND,
};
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

/// A request after compaction: one preserved exchange, the engine summary,
/// the continuation for the omitted current question, then the model's resumed
/// work (tool call, answer from that tool).
fn compacted_request() -> (Vec<ChatMessage>, Vec<ContextUserKind>) {
    let mut call = text("assistant", "");
    call.content = Value::Null;
    call.tool_calls = Some(json!([
        {"id":"c9","type":"function","function":{"name":"read_file","arguments":"{\"path\":\"notes.md\"}"}}
    ]));
    let mut observation = text("tool", "file body");
    observation.tool_call_id = Some("c9".into());
    let messages = vec![
        text("system", "agent instructions"),
        text("user", "kept question"),
        text("assistant", "kept answer"),
        text("user", "[compaction summary] earlier dialogue"),
        text("user", "continue the request the summary omits"),
        call,
        observation,
        text("assistant", "resumed answer"),
    ];
    let kinds = vec![
        ContextUserKind::Turn,
        ContextUserKind::Turn,
        ContextUserKind::Turn,
        ContextUserKind::CompactionSummary,
        ContextUserKind::CompactionContinuation,
        ContextUserKind::Turn,
        ContextUserKind::Turn,
        ContextUserKind::Turn,
    ];
    (messages, kinds)
}

#[test]
fn compaction_is_the_sixth_part_after_the_five_stable_slots() {
    let (messages, kinds) = compacted_request();
    let snapshot = ContextWindowSnapshot::build("p", "m", 128_000, &messages, None, Some(&kinds));
    assert_eq!(
        PART_KINDS,
        ["system", "tools", "files", "results", "chat", "compaction"]
    );
    let kinds_seen: Vec<&str> = snapshot.parts.iter().map(|p| p.kind.as_str()).collect();
    assert_eq!(kinds_seen, ["system", "results", "chat", "compaction"]);
    let compaction = snapshot.part("compaction").expect("compaction part");
    let tags: Vec<&str> = compaction.items.iter().map(|i| i.tag.as_str()).collect();
    assert_eq!(tags, ["summary", "continuation"]);
    assert_eq!(compaction.items[0].count, 1);
    assert_eq!(compaction.items[1].count, 1);
    // The rows keep their position in the message stream, not their order in
    // the part, so a reader can tell the summary preceded the continuation.
    assert_eq!(compaction.items[0].order, 4);
    assert_eq!(compaction.items[1].order, 5);
    // Every level still adds up to the recorded total.
    let total: i64 = snapshot.parts.iter().map(|part| part.tokens).sum();
    assert_eq!(snapshot.tokens, total);
    for part in &snapshot.parts {
        assert_eq!(
            part.items.iter().map(|item| item.tokens).sum::<i64>(),
            part.tokens,
            "part {} must sum to its items",
            part.kind
        );
    }
    assert!(compaction.tokens > 0);
}

#[test]
fn resumed_work_is_not_attributed_to_the_preserved_turn() {
    let (messages, kinds) = compacted_request();
    let snapshot = ContextWindowSnapshot::build("p", "m", 128_000, &messages, None, Some(&kinds));
    let chat = snapshot.part("chat").expect("chat part");
    // Only the preserved exchange is a turn; the engine rows never open one.
    // It is turn 1 *of this request*: the turns the summary replaced are gone
    // from the prompt, so their original round numbers are not invented here.
    assert_eq!(snapshot.turns, 1);
    assert_eq!(chat.items.len(), 2);
    let turn = snapshot.item_text(5, "turn", "", 1).expect("turn text");
    assert!(turn.contains("kept question"), "{turn}");
    assert!(turn.contains("kept answer"), "{turn}");
    assert!(!turn.contains("resumed answer"), "{turn}");
    assert!(!turn.contains("continue the request"), "{turn}");
    let resumed = snapshot
        .item_text(5, "resumed", "", 1)
        .expect("resumed text");
    assert!(resumed.contains("resumed answer"), "{resumed}");
    assert!(resumed.contains("read_file"), "{resumed}");
    assert!(!resumed.contains("kept question"), "{resumed}");
    // The resumed row starts where the model's work starts.
    let resumed_item = chat.items.iter().find(|i| i.tag == "resumed").unwrap();
    assert_eq!(resumed_item.count, 1);
    assert_eq!(resumed_item.order, 6);
}

#[test]
fn compaction_text_is_exact_and_addressable_by_slot_six() {
    let (messages, kinds) = compacted_request();
    let snapshot = ContextWindowSnapshot::build("p", "m", 128_000, &messages, None, Some(&kinds));
    assert_eq!(
        snapshot.item_text(6, "summary", "", 1),
        Some("[compaction summary] earlier dialogue".to_string())
    );
    assert_eq!(
        snapshot.item_text(6, "continuation", "", 1),
        Some("continue the request the summary omits".to_string())
    );
    assert_eq!(snapshot.item_text(6, "summary", "", 2), None);
    // Slot 5 still addresses chat rows; slot 7 does not exist.
    assert!(snapshot.item_text(5, "resumed", "", 1).is_some());
    assert_eq!(snapshot.item_text(7, "summary", "", 1), None);
}

#[test]
fn compaction_rows_survive_persistence_without_their_text() {
    let (messages, kinds) = compacted_request();
    let snapshot = ContextWindowSnapshot::build("p", "m", 128_000, &messages, None, Some(&kinds));
    let stored = serde_json::to_string(&snapshot).expect("snapshot serializes");
    assert!(!stored.contains("earlier dialogue"));
    assert!(!stored.contains("resumed answer"));
    let reloaded: ContextWindowSnapshot =
        serde_json::from_str(&stored).expect("snapshot parses");
    assert_eq!(reloaded.part("compaction").unwrap().items.len(), 2);
    assert_eq!(reloaded.item_text(6, "summary", "", 1), None);
    let cache = ContextTextCache::default();
    cache.put("u", "s", snapshot);
    assert!(cache
        .text("u", "s", 6, "continuation", "", 1)
        .is_some_and(|text| text.contains("continue the request")));
}

#[test]
fn replayed_current_user_stays_a_turn_with_its_own_answer() {
    // When compaction did not omit the current question, the replay keeps the
    // person's message verbatim and is deliberately not marked as a
    // continuation. It must count, and own the answer, instead of turning the
    // answer into resumed work.
    let messages = vec![
        text("system", "agent instructions"),
        text("user", "[compaction summary] earlier dialogue"),
        text("user", "kept question"),
        text("assistant", "kept answer"),
        text("user", "current question"),
        text("assistant", "current answer"),
    ];
    let kinds = vec![
        ContextUserKind::Turn,
        ContextUserKind::CompactionSummary,
        ContextUserKind::Turn,
        ContextUserKind::Turn,
        ContextUserKind::Turn,
        ContextUserKind::Turn,
    ];
    let snapshot = ContextWindowSnapshot::build("p", "m", 128_000, &messages, None, Some(&kinds));
    assert_eq!(snapshot.turns, 2);
    let chat = snapshot.part("chat").expect("chat part");
    assert_eq!(chat.items.len(), 2);
    assert!(chat.items.iter().all(|item| item.tag == "turn"));
    let current = snapshot
        .item_text(5, "turn", "", 2)
        .expect("current turn text");
    assert!(current.contains("current question"), "{current}");
    assert!(current.contains("current answer"), "{current}");
    assert_eq!(snapshot.item_text(5, "resumed", "", 1), None);
    // The summary still lives in its own part, never inside a turn.
    assert!(snapshot.part("compaction").is_some());
    assert!(!snapshot
        .item_text(5, "turn", "", 1)
        .expect("kept turn text")
        .contains("earlier dialogue"));
}

#[test]
fn summary_and_continuation_are_never_counted_as_user_turns() {
    // A summary replaces every earlier turn, so the request carries no typed
    // turn at all. The card must say 0, not invent one from the summary text.
    let messages = vec![
        text("system", "agent instructions"),
        text("user", "[compaction summary] earlier dialogue"),
        text("user", "continue the omitted request"),
        text("assistant", "resumed answer"),
    ];
    let kinds = vec![
        ContextUserKind::Turn,
        ContextUserKind::CompactionSummary,
        ContextUserKind::CompactionContinuation,
        ContextUserKind::Turn,
    ];
    let snapshot = ContextWindowSnapshot::build("p", "m", 128_000, &messages, None, Some(&kinds));
    assert_eq!(snapshot.turns, 0);
    let chat = snapshot.part("chat").expect("chat part");
    assert_eq!(chat.items.len(), 1);
    assert_eq!(chat.items[0].tag, "resumed");
    assert_eq!(
        snapshot
            .item_text(5, "turn", "", 1)
            .map(|text| text.contains("compaction summary")),
        None
    );
}

#[test]
fn model_output_without_a_preserved_turn_is_resumed_not_dropped() {
    // A retained tail can start with model output when the block boundary
    // falls there. Its tokens still belong to the prompt, but not to a person.
    let messages = vec![
        text("system", "agent instructions"),
        text("user", "[compaction summary] earlier dialogue"),
        text("assistant", "continued without a retained user"),
    ];
    let kinds = vec![
        ContextUserKind::Turn,
        ContextUserKind::CompactionSummary,
        ContextUserKind::Turn,
    ];
    let snapshot = ContextWindowSnapshot::build("p", "m", 128_000, &messages, None, Some(&kinds));
    assert_eq!(snapshot.turns, 0);
    let chat = snapshot.part("chat").expect("chat part");
    assert_eq!(chat.items.len(), 1);
    assert_eq!(chat.items[0].tag, "resumed");
    let text = snapshot.item_text(5, "resumed", "", 1).unwrap();
    assert!(text.contains("continued without a retained user"), "{text}");
    // No tokens vanish: every message is charged to some part.
    let total: i64 = snapshot.parts.iter().map(|part| part.tokens).sum();
    assert_eq!(snapshot.tokens, total);
    assert!(snapshot.part("system").unwrap().tokens > 0);
    assert!(snapshot.part("compaction").unwrap().tokens > 0);
}

#[test]
fn every_continuation_gets_its_own_addressable_rows() {
    let messages = vec![
        text("user", "[compaction summary] earlier dialogue"),
        text("user", "continue once"),
        text("assistant", "first resumed"),
        text("user", "continue twice"),
        text("assistant", "second resumed"),
    ];
    let kinds = vec![
        ContextUserKind::CompactionSummary,
        ContextUserKind::CompactionContinuation,
        ContextUserKind::Turn,
        ContextUserKind::CompactionContinuation,
        ContextUserKind::Turn,
    ];
    let snapshot = ContextWindowSnapshot::build("p", "m", 128_000, &messages, None, Some(&kinds));
    let compaction = snapshot.part("compaction").expect("compaction part");
    let counts: Vec<i64> = compaction
        .items
        .iter()
        .filter(|item| item.tag == "continuation")
        .map(|item| item.count)
        .collect();
    assert_eq!(counts, [1, 2]);
    assert_eq!(snapshot.turns, 0);
    assert_eq!(
        snapshot.item_text(6, "continuation", "", 2),
        Some("continue twice".to_string())
    );
    assert!(snapshot
        .item_text(5, "resumed", "", 1)
        .is_some_and(|text| text.contains("first resumed")));
    assert!(snapshot
        .item_text(5, "resumed", "", 2)
        .is_some_and(|text| text.contains("second resumed")));
}

#[test]
fn classifications_come_from_provenance_never_from_message_text() {
    let prefix = crate::i18n::t("history.compaction_prefix");
    let human_with_prefix = json!({"role":"user","content":format!("{prefix}\nthis is my own note")});
    let human_with_note_text =
        json!({"role":"user","content":"[Compaction continuation]\nplease continue"});
    let raw = vec![
        json!({"role":"system","content":"prompt"}),
        json!({"role":"user","content":"question"}),
        json!({"role":"user","content":"summary","compaction_kind":COMPACTION_SUMMARY_KIND}),
        json!({"role":"user","content":"note","meta":{(COMPACTION_KIND_FIELD): COMPACTION_CONTINUATION_KIND}}),
        json!({"role":"system","content":"persisted summary","meta":{"type":COMPACTION_META_TYPE}}),
        human_with_prefix,
        human_with_note_text,
        json!({"role":"assistant","content":"answer"}),
    ];
    assert_eq!(
        classify_request_messages(&raw),
        vec![
            ContextUserKind::Turn,
            ContextUserKind::Turn,
            ContextUserKind::CompactionSummary,
            ContextUserKind::CompactionContinuation,
            ContextUserKind::CompactionSummary,
            // A person may type the summary's prefix or even the continuation
            // note verbatim; only the engine's field makes a message synthetic.
            ContextUserKind::Turn,
            ContextUserKind::Turn,
            ContextUserKind::Turn,
        ]
    );
}

#[test]
fn rescale_stretches_the_compaction_part_with_every_level_summing() {
    let (messages, kinds) = compacted_request();
    let mut snapshot = ContextWindowSnapshot::build(
        "p",
        "m",
        128_000,
        &messages,
        Some(&[json!({"type":"function","function":{"name":"read_file","description":"d"}})]),
        Some(&kinds),
    );
    let compaction_tokens = snapshot.part("compaction").unwrap().tokens;
    assert!(compaction_tokens > 0);
    snapshot.rescale(50_000);
    assert!(snapshot.measured);
    assert_eq!(snapshot.tokens, 50_000);
    assert_eq!(
        snapshot.parts.iter().map(|part| part.tokens).sum::<i64>(),
        50_000
    );
    for part in &snapshot.parts {
        assert_eq!(
            part.items.iter().map(|item| item.tokens).sum::<i64>(),
            part.tokens,
            "part {} must sum to its items after rescale",
            part.kind
        );
    }
    // The split stays proportional: compaction keeps its share and its rows.
    let compaction = snapshot.part("compaction").unwrap();
    assert!(compaction.tokens > 0);
    assert!(compaction.items.iter().all(|item| item.tokens > 0));
    assert_eq!(compaction.items.len(), 2);
    assert_eq!(snapshot.turns, 1);
}
