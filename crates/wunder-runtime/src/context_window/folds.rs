//! Details that belong to chat history but are not ordinary conversation.
//! Keep their bodies in the same memory-only, request-scoped store as call
//! arguments. Never change the provider messages or their token accounting.
use super::*;

pub(super) fn fold_into_row(
    items: &mut Vec<ContextItem>,
    anchor: Option<ChatAnchor>,
    tokens: i64,
    order: i64,
    kind: ContextFoldKind,
    body: String,
    request_id: &str,
) {
    let (tag, count) = match anchor {
        Some(ChatAnchor::Turn(n)) => ("turn", n),
        Some(ChatAnchor::Resumed(n)) => (RESUMED_TAG, n),
        None => return,
    };
    merge_item_counted(items, tag, "", count, tokens, "", order);
    let row = items
        .iter_mut()
        .rev()
        .find(|r| r.tag == tag && r.count == count)
        .expect("row just merged");
    let label = match kind {
        ContextFoldKind::Thinking => "thinking",
        ContextFoldKind::ToolResponse => "response",
        ContextFoldKind::Call => unreachable!(),
    };
    row.calls.push(ContextCallEntry {
        kind,
        name: String::new(),
        count: 0,
        matched: false,
        key: format!("{request_id}:{label}:{order}"),
        text_offset: row.text.len(),
    });
    row.call_args.push(body);
}
