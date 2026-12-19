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
    let snapshot =
        ContextWindowSnapshot::build("openai", "gpt-5.5", 128_000, &request(), Some(&tools), None);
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
    let reloaded: ContextWindowSnapshot = serde_json::from_str(&stored).expect("snapshot parses");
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
fn turn_text_carries_thinking_and_keeps_calls_out() {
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
    assert!(!text.contains("weighed the options"), "{text}");
    assert!(text.contains("final answer"), "{text}");
    // A call is not prose: neither its name nor its arguments are inlined.
    assert!(!text.contains("read_file"), "{text}");
    assert!(!text.contains("a.txt"), "{text}");
    // It is a list entry with its own key, and the arguments are read on demand.
    let calls = turn_calls(&snapshot);
    assert_eq!(calls.len(), 2);
    let thinking = snapshot.call_text(&calls[0].key).unwrap();
    assert!(
        thinking.contains("weighed the options")
            && thinking.contains("checked the files")
            && thinking.contains("已加密")
    );
    let calls = &calls[1..];
    assert_eq!(calls[0].name, "read_file");
    assert_eq!(
        snapshot.call_text(&calls[0].key).as_deref(),
        Some("{\"path\":\"a.txt\"}")
    );
    // The model asked and nothing answered: the row must say so.
    assert!(!calls[0].matched);
}

#[test]
fn anthropic_thinking_counts_toward_the_turn_size() {
    let mut assistant = text("assistant", "answer");
    assistant.anthropic_thinking_blocks = Some(json!([
        {"type": "thinking", "thinking": "x".repeat(4_000), "signature": "s"}
    ]));
    let messages = vec![text("user", "question"), assistant];
    let snapshot = ContextWindowSnapshot::build("anthropic", "m", 128_000, &messages, None, None);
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
                    "{} The attached screenshot is exactly 1280x720 pixels. Locate targets on a 0-1000 grid, then convert to this screenshot's pixels: x_px = x/1000*1280, y_px = y/1000*720; pass the pixel bbox, never raw 0-1000 values.",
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
            .filter(|(message, kind)| message["role"] == "user" && **kind == ContextUserKind::Turn)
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
        .item_detail(5, "resumed", "", 1)
        .expect("resumed detail");
    assert!(resumed.text.contains("resumed answer"), "{}", resumed.text);
    assert!(!resumed.text.contains("kept question"), "{}", resumed.text);
    // The call this output made belongs to this row, not to the preserved turn.
    assert_eq!(
        resumed
            .calls
            .iter()
            .map(|call| (call.name.as_str(), call.matched))
            .collect::<Vec<_>>(),
        [("read_file", true)]
    );
    let preserved = snapshot.item_detail(5, "turn", "", 1).expect("turn detail");
    assert!(preserved.calls.is_empty());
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
    let reloaded: ContextWindowSnapshot = serde_json::from_str(&stored).expect("snapshot parses");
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
    let human_with_prefix =
        json!({"role":"user","content":format!("{prefix}\nthis is my own note")});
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

// --- compaction block: what a committed compaction really did -------------

fn committed_summary() -> String {
    let prefix = crate::i18n::t("history.compaction_prefix");
    format!(
        "{prefix}\n## 当前进展\n- 已生成 out/report.md 并跑通 cargo test\n- 剩余两项待复核\n\n\
         ## 关键发现 / 决策\n- 继续使用本地 SQLite\n\n\
         ## 剩余待办\n- 补充回归用例\nresume_action: continue\n\
         ## 关键引用\n- config/wunder.yaml"
    )
}

#[test]
fn compaction_preview_prefers_progress_and_drops_scaffolding() {
    let preview = compaction_preview(&committed_summary());
    assert!(preview.contains("已生成 out/report.md"), "{preview}");
    // Headings, the summary prefix and the resume decision are not content.
    assert!(!preview.contains("当前进展"), "{preview}");
    assert!(!preview.contains("resume_action"), "{preview}");
    assert!(!preview.contains("##"), "{preview}");
    let prefix = crate::i18n::t("history.compaction_prefix");
    assert!(!preview.contains(&prefix), "{preview}");
    // One line, no bullets.
    assert!(!preview.contains('\n'), "{preview}");
    assert!(!preview.contains("- "), "{preview}");
}

#[test]
fn compaction_preview_falls_back_to_the_first_content_and_stays_bounded() {
    let prefix = crate::i18n::t("history.compaction_prefix");
    let text = format!("{prefix}\n## 背景\n项目是一个桌面工作台。\n## 关键引用\n- a.md");
    assert_eq!(compaction_preview(&text), "项目是一个桌面工作台。");

    // Nothing to show: a bare prefix or blank text yields an empty preview.
    assert_eq!(compaction_preview(&prefix), "");
    assert_eq!(compaction_preview("  \n\n"), "");

    let long = format!("## 进展\n{}", "甲".repeat(500));
    let preview = compaction_preview(&long);
    assert!(preview.chars().count() <= super::compaction::SUMMARY_PREVIEW_MAX_CHARS);
    assert!(preview.ends_with('…'));
}

#[test]
fn compaction_source_counts_follow_the_card_and_skip_engine_rows() {
    let messages = vec![
        json!({"role":"system","content":"frozen prompt"}),
        json!({"role":"user","content":"first task"}),
        json!({"role":"assistant","content":"answer"}),
        json!({"role":"user","content":"tool_response: {\"tool\":\"read_file\"}"}),
        json!({"role":"tool","tool_call_id":"c1","content":"body"}),
        json!({"role":"user","content":"engine notice","internal_user":true}),
        json!({"role":"user","content":"older summary","compaction_kind":"summary"}),
    ];
    assert_eq!(compaction_source_counts(&messages), (1, 1, 2));
}

#[test]
fn compaction_source_preview_quotes_only_person_text() {
    let messages = vec![
        json!({"role":"system","content":"frozen prompt"}),
        json!({"role":"user","content":"data:image/png;base64,AAAABBBBCCCC"}),
        json!({"role":"user","content":[
            {"type":"text","text":"修复导出失败的 bug"},
            {"type":"image_url","image_url":{"url":"data:image/png;base64,ZZZZ"}}
        ]}),
        json!({"role":"user","content":"顺便把报告重写一遍"}),
        json!({"role":"assistant","content":"working on it"}),
        json!({"role":"user","content":"tool_response: {\"tool\":\"read_file\"}"}),
    ];
    let preview = compaction_source_preview(&messages);
    assert!(preview.contains("修复导出失败的 bug"), "{preview}");
    assert!(preview.contains("顺便把报告重写一遍"), "{preview}");
    assert!(!preview.contains("base64"), "{preview}");
    assert!(!preview.contains("frozen prompt"), "{preview}");
    assert!(!preview.contains("working on it"), "{preview}");
    assert_eq!(preview.split(" / ").count(), 2);
    assert!(preview.len() <= super::compaction::SOURCE_PREVIEW_MAX_BYTES);
}

#[test]
fn effective_summary_ignores_a_summary_the_guard_removed() {
    let retained = vec![
        json!({"role":"user","content":"[Context Summary]\n## 当前进展\n做完了","compaction_kind":"summary"}),
        json!({"role":"user","content":"next question","compaction_kind":"continuation"}),
    ];
    assert_eq!(
        effective_summary_text(&retained).as_deref(),
        Some("[Context Summary]\n## 当前进展\n做完了")
    );

    // The guard dropped the summary row: the model never saw one, so nothing
    // may be reported as its input.
    let retained = vec![
        json!({"role":"user","content":"retained tail"}),
        json!({"role":"user","content":"next question"}),
    ];
    assert!(effective_summary_text(&retained).is_none());
}

#[test]
fn compaction_display_never_serializes_the_full_summary() {
    let summary = committed_summary();
    let record = CompactionRecord::new(
        "cid-1",
        "turn-7",
        120_000,
        8_400,
        (3, 5, 9),
        "修复导出 / 补充报告".to_string(),
        Some(&summary),
    );
    assert!(record.has_summary);
    assert_eq!(record.summary_chars, summary.chars().count() as i64);
    assert!(!record.summary_id.is_empty());

    let display = record.display();
    assert_eq!(display.before_tokens, 120_000);
    assert_eq!(display.after_estimate_tokens, 8_400);
    assert_eq!(
        (
            display.source_users,
            display.source_assistants,
            display.source_tools
        ),
        (3, 5, 9)
    );
    assert!(display.summary_preview.contains("已生成 out/report.md"));
    assert!(display.summary_text.is_empty());

    let encoded = serde_json::to_value(&display).expect("serialize display");
    assert!(encoded.get("summary_text").is_none());
    assert!(encoded.get("summary_preview").is_some());
    assert!(encoded.get("source_preview").is_some());

    // Identity: the record describes exactly one checkpoint. A second
    // compaction in the same turn keeps its turn id but changes the text, so
    // the fingerprint is what separates them.
    assert!(record.matches_checkpoint("turn-7", &summary, true));
    assert!(!record.matches_checkpoint("turn-7", "另一份摘要", true));
    assert!(!record.matches_checkpoint("turn-8", &summary, true));
    // A summary the guard removed is a different checkpoint state.
    assert!(!record.matches_checkpoint("turn-7", "", false));

    // A display payload written before these fields existed reports "unknown",
    // never 0, and can never carry text.
    let legacy: CompactionDisplay = serde_json::from_value(json!({
        "before_tokens": 10,
        "has_summary": true,
        "summary_preview": "x",
        "summary_text": "y"
    }))
    .expect("legacy display");
    assert_eq!(legacy.source_users, -1);
    assert_eq!(legacy.source_assistants, -1);
    assert_eq!(legacy.source_tools, -1);
    assert!(legacy.summary_text.is_empty());
}

#[test]
fn compaction_record_without_a_summary_reports_no_preview() {
    let record = CompactionRecord::new("cid-2", "turn-1", 0, 4_096, (1, 0, 2), String::new(), None);
    let display = record.display();
    assert!(!display.has_summary);
    assert_eq!(display.before_tokens, 0);
    assert_eq!(display.source_tools, 2);
    assert!(display.summary_preview.is_empty());
    assert!(record.summary_id.is_empty());
    // A checkpoint the guard stripped matches only its own state.
    assert!(record.matches_checkpoint("turn-1", "", false));
    assert!(!record.matches_checkpoint("turn-1", "摘要", true));

    // Bytes are bounded on the way in, too.
    let record = CompactionRecord::new("cid-3", "", 0, 0, (0, 0, 0), "甲".repeat(1_000), None);
    assert!(record.source_preview.len() <= super::compaction::SOURCE_PREVIEW_MAX_BYTES);
}

#[test]
fn a_thread_without_a_record_still_reports_its_committed_summary() {
    let summary = committed_summary();
    let display = display_from_checkpoint(&summary, true);
    assert!(display.has_summary);
    assert_eq!(display.summary_text, summary);
    assert!(display.summary_preview.contains("已生成 out/report.md"));
    // Nothing the compaction pass knew may be invented from the thread later.
    assert_eq!(display.before_tokens, 0);
    assert_eq!(display.after_estimate_tokens, 0);
    assert_eq!(display.source_users, -1);
    assert_eq!(display.source_assistants, -1);
    assert_eq!(display.source_tools, -1);
    assert!(display.source_preview.is_empty());

    // Guard-removed: no summary, nothing to preview.
    let display = display_from_checkpoint("", false);
    assert!(!display.has_summary);
    assert!(display.summary_text.is_empty());
    assert!(display.summary_preview.is_empty());
}

// --- tool call folding: one label for a call and its answer ---------------

fn call(id: &str, name: &str, args: &str) -> Value {
    json!({"id": id, "type": "function", "function": {"name": name, "arguments": args}})
}

fn with_calls(calls: Value) -> ChatMessage {
    let mut message = text("assistant", "reading");
    message.tool_calls = Some(calls);
    message
}

fn tool_result(id: &str, body: &str) -> ChatMessage {
    let mut message = text("tool", body);
    message.tool_call_id = Some(id.into());
    message
}

fn result_rows(snapshot: &ContextWindowSnapshot) -> Vec<(String, i64)> {
    snapshot
        .part("results")
        .map(|part| {
            part.items
                .iter()
                .map(|item| (item.name.clone(), item.count))
                .collect()
        })
        .unwrap_or_default()
}

fn turn_calls(snapshot: &ContextWindowSnapshot) -> Vec<ContextCallEntry> {
    snapshot
        .item_detail(5, "turn", "", 1)
        .expect("turn detail")
        .calls
}

#[test]
fn parallel_calls_of_one_tool_keep_their_label_when_answered_out_of_order() {
    let messages = vec![
        text("system", "instructions"),
        text("user", "read both files"),
        with_calls(json!([
            call("c1", "read_file", "{\"path\":\"a.md\"}"),
            call("c2", "read_file", "{\"path\":\"b.md\"}")
        ])),
        tool_result("c2", "second file"),
        tool_result("c1", "first file"),
    ];
    let snapshot = ContextWindowSnapshot::build("p", "m", 128_000, &messages, None, None);

    let calls = turn_calls(&snapshot);
    assert_eq!(
        calls
            .iter()
            .map(|entry| (entry.name.as_str(), entry.count, entry.matched))
            .collect::<Vec<_>>(),
        vec![("read_file", 1, true), ("read_file", 2, true)]
    );
    // The answer to `c2` is labelled with the number of the call it answers,
    // even though it arrived first.
    assert_eq!(
        result_rows(&snapshot),
        vec![("read_file".to_string(), 2), ("read_file".to_string(), 1)]
    );
}

#[test]
fn a_call_no_result_answered_stays_unmatched() {
    let messages = vec![
        text("user", "read it"),
        with_calls(json!([call("c1", "read_file", "{}")])),
    ];
    let snapshot = ContextWindowSnapshot::build("p", "m", 128_000, &messages, None, None);

    let calls = turn_calls(&snapshot);
    assert_eq!(calls.len(), 1);
    assert!(!calls[0].matched);
    assert!(result_rows(&snapshot).is_empty());
}

#[test]
fn different_tools_number_their_calls_independently() {
    let messages = vec![
        text("user", "do both"),
        with_calls(json!([
            call("c1", "read_file", "{}"),
            call("c2", "write_file", "{}")
        ])),
        tool_result("c1", "body"),
        tool_result("c2", "ok"),
    ];
    let snapshot = ContextWindowSnapshot::build("p", "m", 128_000, &messages, None, None);

    assert_eq!(
        turn_calls(&snapshot)
            .iter()
            .map(|entry| (entry.count, entry.matched))
            .collect::<Vec<_>>(),
        vec![(1, true), (1, true)]
    );
    assert_eq!(
        result_rows(&snapshot),
        vec![("read_file".to_string(), 1), ("write_file".to_string(), 1)]
    );
}

#[test]
fn duplicate_or_missing_ids_never_borrow_a_label() {
    let messages = vec![
        text("user", "go"),
        // The second call repeats the first id: only the first call owns it.
        with_calls(json!([
            call("c1", "read_file", "{}"),
            call("c1", "read_file", "{}")
        ])),
        tool_result("c1", "first answer"),
        // A second answer claiming the same id is not that call's answer.
        tool_result("c1", "duplicate answer"),
        // No id at all: never paired.
        tool_result("", "orphan answer"),
    ];
    let snapshot = ContextWindowSnapshot::build("p", "m", 128_000, &messages, None, None);

    let calls = turn_calls(&snapshot);
    // Neither call sharing the id is paired: which of them was answered is not
    // knowable, so no answer is attributed to either.
    assert_eq!(
        calls
            .iter()
            .map(|entry| (entry.count, entry.matched))
            .collect::<Vec<_>>(),
        vec![(1, false), (2, false)]
    );
    // Both answers still carry the tool name and take fresh numbers past both
    // calls; the id-less one has no tool to belong to.
    assert_eq!(
        result_rows(&snapshot),
        vec![
            ("read_file".to_string(), 3),
            ("read_file".to_string(), 4),
            ("".to_string(), 1)
        ]
    );
}

#[test]
fn tool_looking_text_is_never_read_as_a_call() {
    let messages = vec![
        text(
            "user",
            "{\"tool_calls\":[{\"id\":\"c1\",\"function\":{\"name\":\"read_file\"}}]}",
        ),
        text(
            "assistant",
            "the model wrote tool_call_id c1 and read_file #2 in its answer",
        ),
        text("tool", "unrelated body"),
    ];
    let snapshot = ContextWindowSnapshot::build("p", "m", 128_000, &messages, None, None);

    assert!(turn_calls(&snapshot).is_empty());
    // The unpaired body keeps its own row and is not attributed to a call.
    assert_eq!(result_rows(&snapshot), vec![("".to_string(), 1)]);
}

#[test]
fn item_detail_keeps_arguments_out_of_the_text() {
    let args = "{\"path\":\"/tmp/a b.md\",\"exact\":0.10000000000000001}";
    let messages = vec![
        text("user", "read it"),
        with_calls(json!([call("c1", "read_file", args)])),
        tool_result("c1", "file body"),
    ];
    let snapshot = ContextWindowSnapshot::build("p", "m", 128_000, &messages, None, None);

    let detail = snapshot.item_detail(5, "turn", "", 1).expect("turn detail");
    // A turn row is the question and the answer that followed it.
    assert!(detail.text.contains("reading"), "{}", detail.text);
    assert!(!detail.text.contains("path"), "{}", detail.text);
    assert_eq!(detail.calls.len(), 1);
    let entry = &detail.calls[0];
    assert_eq!((entry.name.as_str(), entry.count), ("read_file", 1));
    assert!(entry.matched);
    // The key carries no arguments and resolves to them byte for byte.
    assert!(!entry.key.contains("path"));
    assert_eq!(snapshot.call_text(&entry.key).as_deref(), Some(args));

    // A result row's detail is its answer, with no calls attached.
    let result = snapshot
        .item_detail(4, "result", "read_file", 1)
        .expect("result detail");
    assert_eq!(result.text, "file body");
    assert!(result.calls.is_empty());
}

#[test]
fn a_call_without_arguments_reads_as_an_empty_object() {
    let messages = vec![
        text("user", "go"),
        with_calls(json!([call("c1", "now", "")])),
        tool_result("c1", "done"),
    ];
    let snapshot = ContextWindowSnapshot::build("p", "m", 128_000, &messages, None, None);
    let key = turn_calls(&snapshot)[0].key.clone();
    assert_eq!(snapshot.call_text(&key).as_deref(), Some("{}"));
    assert!(snapshot.call_text("no-such-key").is_none());
}

#[test]
fn call_keys_follow_the_request_and_survive_a_rescale() {
    let messages = vec![
        text("user", "go"),
        with_calls(json!([call("c1", "read_file", "{\"path\":\"a.md\"}")])),
        tool_result("c1", "body"),
    ];
    let first = ContextWindowSnapshot::build("p", "m", 128_000, &messages, None, None);
    let first_key = turn_calls(&first)[0].key.clone();
    // A key names a position in one recorded request, never the work itself.
    assert!(!first_key.contains("read_file"));
    assert!(!first_key.contains("a.md"));

    // Rescaling to the vendor count changes tokens, never the keys.
    let mut rescaled = first;
    rescaled.rescale(42_000);
    assert_eq!(first_key, turn_calls(&rescaled)[0].key);
    assert!(rescaled.measured);

    // The same rows recorded again are a new request: a row kept from the older
    // one can never resolve to its arguments.
    let again = ContextWindowSnapshot::build("p", "m", 128_000, &messages, None, None);
    assert_ne!(first_key, turn_calls(&again)[0].key);
}

#[test]
fn the_bounded_cache_answers_details_and_forgets_them_with_the_session() {
    let messages = vec![
        text("user", "go"),
        with_calls(json!([call("c1", "read_file", "{\"args\":1}")])),
        tool_result("c1", "body"),
    ];
    let snapshot = ContextWindowSnapshot::build("p", "m", 128_000, &messages, None, None);
    let key = turn_calls(&snapshot)[0].key.clone();
    let cache = ContextTextCache::default();
    cache.put("u", "s", snapshot);
    assert_eq!(
        cache
            .detail("u", "s", 5, "turn", "", 1)
            .expect("cached detail")
            .calls
            .len(),
        1
    );
    assert_eq!(
        cache.call_text("u", "s", &key).as_deref(),
        Some("{\"args\":1}")
    );
    // Another thread, a stale key and a missing row all read as unknown.
    assert!(cache.call_text("u", "other", &key).is_none());
    assert!(cache.call_text("u", "s", "stale-key").is_none());
    assert!(cache.detail("u", "s", 5, "turn", "", 9).is_none());
    cache.forget_session("u", "s");
    assert!(cache.call_text("u", "s", &key).is_none());
}

#[test]
fn a_detail_open_during_a_run_keeps_its_arguments_for_one_more_request() {
    // 用户看着某一块的详情时，下一轮请求落定会替换缓存；那一屏的调用行还开在
    // 屏幕上，参数必须仍读得到。再下一轮才允许随上一代一起丢掉。
    let messages = || {
        vec![
            text("user", "go"),
            with_calls(json!([call("c1", "read_file", "{\"args\":1}")])),
            tool_result("c1", "body"),
        ]
    };
    let first = ContextWindowSnapshot::build("p", "m", 128_000, &messages(), None, None);
    let key = turn_calls(&first)[0].key.clone();
    let cache = ContextTextCache::default();
    cache.put("u", "s", first);
    cache.put(
        "u",
        "s",
        ContextWindowSnapshot::build("p", "m", 128_000, &messages(), None, None),
    );
    assert_eq!(
        cache.call_text("u", "s", &key).as_deref(),
        Some("{\"args\":1}"),
        "the row on screen still reads its own arguments"
    );
    assert!(
        cache.detail("u", "s", 5, "turn", "", 1).is_some(),
        "the open row itself stays readable"
    );
    cache.put(
        "u",
        "s",
        ContextWindowSnapshot::build("p", "m", 128_000, &messages(), None, None),
    );
    assert!(
        cache.call_text("u", "s", &key).is_none(),
        "only one replaced request is kept"
    );
}

#[test]
fn the_written_snapshot_never_carries_the_call_list() {
    let args = "{\"path\":\"/tmp/report.md\"}";
    let messages = vec![
        text("user", "read it"),
        with_calls(json!([call("c1", "read_file", args)])),
        tool_result("c1", "body"),
    ];
    let snapshot = ContextWindowSnapshot::build("p", "m", 128_000, &messages, None, None);
    let written = serde_json::to_value(&snapshot).expect("snapshot serializes");
    let text = written.to_string();
    // Neither the call list nor any argument travels with the snapshot.
    assert!(!text.contains("\"calls\""));
    assert!(!text.contains("\"call_args\""));
    assert!(!text.contains("report.md"));

    // Reloading still describes the request: rows and their labels, no calls.
    let restored: ContextWindowSnapshot =
        serde_json::from_value(written).expect("snapshot reloads");
    assert!(restored
        .item(5, "turn", "", 1)
        .expect("turn row")
        .calls
        .is_empty());
    assert_eq!(result_rows(&restored), vec![("read_file".to_string(), 1)]);
    // The arguments are gone with the process, so no key resolves.
    assert!(restored.call_text("anything").is_none());
}

#[test]
fn an_observation_naming_the_call_tool_takes_the_call_number() {
    let mut observation = text("user", "");
    observation.content = Value::String(
        "tool_response: {\"tool\":\"read_file\",\"ok\":true,\"result\":\"body\"}".into(),
    );
    observation.tool_call_id = Some("c1".into());
    let messages = vec![
        text("user", "go"),
        with_calls(json!([call("c1", "read_file", "{}")])),
        observation,
    ];
    let kinds = vec![
        ContextUserKind::Turn,
        ContextUserKind::Turn,
        ContextUserKind::ToolResult,
    ];
    let snapshot = ContextWindowSnapshot::build("p", "m", 8_000, &messages, None, Some(&kinds));
    assert!(turn_calls(&snapshot)[0].matched);
    // The answer and the call carry one label: one tool, one number.
    assert_eq!(result_rows(&snapshot), vec![("read_file".to_string(), 1)]);
}

#[test]
fn an_observation_naming_another_tool_never_borrows_the_call_number() {
    let mut observation = text("user", "");
    observation.content = Value::String(
        "tool_response: {\"tool\":\"write_file\",\"ok\":true,\"result\":\"written\"}".into(),
    );
    // The wire id happens to point at a call of a different tool.
    observation.tool_call_id = Some("c1".into());
    let messages = vec![
        text("user", "go"),
        with_calls(json!([call("c1", "read_file", "{}")])),
        observation,
    ];
    let kinds = vec![
        ContextUserKind::Turn,
        ContextUserKind::Turn,
        ContextUserKind::ToolResult,
    ];
    let snapshot = ContextWindowSnapshot::build("p", "m", 8_000, &messages, None, Some(&kinds));
    // A mismatched name fails closed: the call stays unanswered and the
    // observation keeps the tool it names, numbered on its own.
    assert!(!turn_calls(&snapshot)[0].matched);
    assert_eq!(result_rows(&snapshot), vec![("write_file".to_string(), 1)]);
}

#[test]
fn timeline_keeps_prose_calls_receipts_and_thinking_in_request_order() {
    let receipt = format!(
        "{OBSERVATION_PREFIX}{}",
        json!({"kind":"completion","message":"sample receipt"})
    );
    let mut work = with_calls(json!([call("a", "sample", "{}")]));
    work.content = json!("查一下");
    let mut answer = text("assistant", "结论");
    answer.reasoning_content = Some("核对数据".into());
    let messages = vec![text("user", "问题"), work, text("user", &receipt), answer];
    for internal in [ContextUserKind::ToolResult, ContextUserKind::Internal] {
        let kinds = [
            ContextUserKind::Turn,
            ContextUserKind::Turn,
            internal,
            ContextUserKind::Turn,
        ];
        let snap = ContextWindowSnapshot::build("p", "m", 8192, &messages, None, Some(&kinds));
        let detail = snap.item_detail(5, "turn", "", 1).unwrap();
        assert_eq!(detail.text, "问题\n\n查一下\n\n结论");
        let (rows, tail) = detail.into_chronology();
        assert_eq!(
            rows.iter().map(|(_, r)| r.kind).collect::<Vec<_>>(),
            [
                ContextFoldKind::Call,
                ContextFoldKind::ToolResponse,
                ContextFoldKind::Thinking
            ]
        );
        assert_eq!(rows[0].0, "问题\n\n查一下");
        assert!(rows[1].0.is_empty() && rows[2].0.is_empty());
        assert_eq!(tail, "结论");
        assert_eq!(snap.call_text(&rows[1].1.key), Some(receipt.clone()));
        assert_eq!(snap.call_text(&rows[2].1.key).as_deref(), Some("核对数据"));
    }
}
