//! Context window composition projection.
//!
//! Pure functions over the engine snapshot: no terminal types, no IO. The TUI
//! panel and the non-interactive text block both render from the same output,
//! so the three shells cannot disagree on wording, order or numbers.

use wunder_server::context_window::{ContextItem, ContextWindowSnapshot};

/// Fixed composition slots, in the desktop order: system, tools, images,
/// results, chat, then the compaction checkpoint. The engine snapshot only
/// carries non-empty parts; the first five are always padded to 0 / 0%, while
/// compaction appears only when the request actually carried a checkpoint — a
/// zero-token sixth row would claim a compaction that never happened.
pub(crate) const SLOT_KINDS: [(&str, i32); 6] = [
    ("system", 1),
    ("tools", 2),
    ("files", 3),
    ("results", 4),
    ("chat", 5),
    ("compaction", 6),
];

/// What the projection can honestly show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ContextState {
    /// The thread has never sent a request: window capacity only, no composition.
    Empty,
    /// Compacted and no provider measurement has arrived since. Identity and
    /// the window stay visible; every token reading is suppressed.
    UnobservedAfterCompaction,
    /// A recorded request drives every reading below.
    Observed,
}

#[derive(Clone, Debug)]
pub(crate) struct PartRow {
    pub slot: i32,
    pub kind: String,
    pub label: String,
    pub tokens_text: String,
    pub pct_text: String,
    /// Raw tokens, the number the treemap lays tiles by.
    pub tokens: i64,
}

#[derive(Clone, Debug)]
pub(crate) struct ItemRow {
    pub slot: i32,
    pub tag: String,
    pub name: String,
    pub count: i64,
    pub order: i64,
    pub label: String,
    pub tokens_text: String,
    /// Raw tokens, so a part's children can be laid out by share.
    pub tokens: i64,
}

#[derive(Clone, Debug)]
pub(crate) struct ContextWindowView {
    pub state: ContextState,
    pub model: String,
    pub provider: String,
    pub window: i64,
    pub used: i64,
    pub measured: bool,
    pub turns: i64,
    pub parts: Vec<PartRow>,
    pub items: Vec<ItemRow>,
    /// This request carried a compaction checkpoint.
    pub has_compaction: bool,
    /// The checkpoint has a genuine summary row, not only continuation/resume
    /// rows: only then may the header say "summary".
    pub has_compaction_summary: bool,
    /// The thread itself is compacted, even when the recorded request predates
    /// that compaction. This flag comes from the shell/composer state, not from
    /// the composition above, so the panel can be honest without inventing a
    /// summary entry.
    pub thread_compacted: bool,
}

/// Whole-snapshot projection.
///
/// `capacity` comes from the model/vendor capacity lookup; it fills in when the
/// recorded snapshot did not carry a window. `unobserved_after_compaction` is the
/// shell-side flag: true between a compaction and the next observed usage.
pub(crate) fn project(
    snapshot: Option<ContextWindowSnapshot>,
    capacity: i64,
    unobserved_after_compaction: bool,
    is_zh: bool,
) -> ContextWindowView {
    let thread_compacted = unobserved_after_compaction;
    let Some(recorded) = snapshot else {
        return ContextWindowView {
            state: ContextState::Empty,
            model: String::new(),
            provider: String::new(),
            window: capacity.max(0),
            used: 0,
            measured: false,
            turns: 0,
            parts: Vec::new(),
            items: Vec::new(),
            has_compaction: false,
            has_compaction_summary: false,
            thread_compacted,
        };
    };

    let window = if recorded.window > 0 {
        recorded.window
    } else {
        capacity.max(0)
    };
    let empty = recorded.parts.is_empty();
    let state = if empty {
        ContextState::Empty
    } else if unobserved_after_compaction {
        ContextState::UnobservedAfterCompaction
    } else {
        ContextState::Observed
    };

    match state {
        ContextState::Empty => ContextWindowView {
            state,
            model: recorded.model,
            provider: recorded.provider,
            window,
            used: 0,
            measured: false,
            turns: 0,
            parts: Vec::new(),
            items: Vec::new(),
            has_compaction: false,
            has_compaction_summary: false,
            thread_compacted,
        },
        ContextState::UnobservedAfterCompaction => ContextWindowView {
            state,
            model: recorded.model,
            provider: recorded.provider,
            window,
            used: 0,
            measured: false,
            turns: 0,
            parts: Vec::new(),
            items: Vec::new(),
            has_compaction: false,
            has_compaction_summary: false,
            thread_compacted,
        },
        ContextState::Observed => {
            let compaction_part = recorded
                .parts
                .iter()
                .find(|part| part.kind == "compaction" && part.tokens > 0);
            let has_compaction = compaction_part.is_some();
            let has_compaction_summary = compaction_part.is_some_and(|part| {
                part.items
                    .iter()
                    .any(|item| item.tag == "summary" && item.tokens > 0)
            });
            let parts = SLOT_KINDS
                .iter()
                .filter(|(kind, _)| *kind != "compaction" || has_compaction)
                .map(|(kind, slot)| {
                    let tokens = recorded
                        .parts
                        .iter()
                        .find(|part| part.kind == *kind)
                        .map(|part| part.tokens)
                        .unwrap_or(0);
                    PartRow {
                        slot: *slot,
                        kind: (*kind).to_string(),
                        label: part_label(kind, is_zh).to_string(),
                        tokens_text: fmt_k(tokens),
                        pct_text: pct(tokens, recorded.tokens),
                        tokens,
                    }
                })
                .collect();
            let mut flattened: Vec<(i32, ContextItem)> = Vec::new();
            for part in &recorded.parts {
                let slot = SLOT_KINDS
                    .iter()
                    .find(|(kind, _)| *kind == part.kind)
                    .map(|(_, slot)| *slot);
                if let Some(slot) = slot {
                    for item in &part.items {
                        flattened.push((slot, item.clone()));
                    }
                }
            }
            let items = order_items(&flattened, is_zh);
            ContextWindowView {
                state,
                model: recorded.model,
                provider: recorded.provider,
                window,
                used: recorded.tokens,
                measured: recorded.measured,
                turns: recorded.turns,
                parts,
                items,
                has_compaction,
                has_compaction_summary,
                thread_compacted,
            }
        }
    }
}

/// Head slots (system/tools/images) keep part order; talk slots (results/chat)
/// interleave by `order`. When no item carries an order, results follow turns,
/// the desktop fallback.
fn order_items(items: &[(i32, ContextItem)], is_zh: bool) -> Vec<ItemRow> {
    let talk_slots = [4, 5];
    let any_order = items.iter().any(|(_, item)| item.order > 0);
    let mut head: Vec<ItemRow> = Vec::new();
    let mut talk: Vec<ItemRow> = Vec::new();
    for (slot, item) in items {
        let row = ItemRow {
            slot: *slot,
            tag: item.tag.clone(),
            name: item.name.clone(),
            count: item.count,
            order: item.order,
            label: item_label(&item.tag, &item.name, item.count, is_zh),
            tokens_text: fmt_k(item.tokens),
            tokens: item.tokens,
        };
        if talk_slots.contains(slot) {
            talk.push(row);
        } else {
            head.push(row);
        }
    }
    if any_order {
        talk.sort_by_key(|row| row.order);
    } else {
        talk.sort_by_key(|row| match row.tag.as_str() {
            "result" => 1,
            _ => 0,
        });
    }
    head.extend(talk);
    head
}

fn pct(part: i64, total: i64) -> String {
    if total <= 0 {
        return "0%".to_string();
    }
    let share = (part.max(0) as f64 * 100.0 / total as f64).round();
    format!("{share:.0}%")
}

/// 12 345 → 12.3K; 1 234 000 → 1.2M; smaller values stay raw.
pub(crate) fn fmt_k(value: i64) -> String {
    let abs = value.unsigned_abs();
    if abs >= 1_000_000 {
        format!("{:.1}M", value as f64 / 1_000_000.0)
    } else if abs >= 1_000 {
        format!("{:.1}K", value as f64 / 1_000.0)
    } else {
        value.to_string()
    }
}

pub(crate) fn part_label(kind: &str, is_zh: bool) -> &'static str {
    match kind {
        "system" => {
            if is_zh {
                "系统"
            } else {
                "System"
            }
        }
        "tools" => {
            if is_zh {
                "工具"
            } else {
                "Tools"
            }
        }
        "files" => {
            if is_zh {
                "图片"
            } else {
                "Images"
            }
        }
        "results" => {
            if is_zh {
                "结果"
            } else {
                "Results"
            }
        }
        "chat" => {
            if is_zh {
                "会话"
            } else {
                "Chat"
            }
        }
        "compaction" => {
            if is_zh {
                "压缩"
            } else {
                "Compaction"
            }
        }
        _ => {
            if is_zh {
                "内容"
            } else {
                "Content"
            }
        }
    }
}

/// Row wording, aligned with the desktop `ContextText.item(tag, name, count)`
/// mapping. `count` is the turn ordinal for `turn`, that tool's result ordinal
/// for `result`, the image count for an unnamed `image`; named images carry
/// their file name in `name`.
pub(crate) fn item_label(tag: &str, name: &str, count: i64, is_zh: bool) -> String {
    match tag {
        "tool" if !name.is_empty() => format!(
            "{name} · {}",
            if is_zh {
                "工具定义"
            } else {
                "Tool definition"
            }
        ),
        "result" => {
            let label = if is_zh { "结果" } else { "Result" };
            if name.is_empty() {
                format!("{label} #{count}")
            } else {
                format!("{name} · {label} #{count}")
            }
        }
        "turn" => {
            if is_zh {
                format!("第 {count} 轮")
            } else {
                format!("Turn {count}")
            }
        }
        "summary" => (if is_zh { "压缩摘要" } else { "Summary" }).to_string(),
        "continuation" => (if is_zh { "续接" } else { "Continuation" }).to_string(),
        "resumed" => (if is_zh {
            "续接工作"
        } else {
            "Resumed work"
        })
        .to_string(),
        "image" if !name.is_empty() => name.to_string(),
        "image" => {
            let label = if is_zh { "图片" } else { "Images" };
            if count > 1 {
                format!("{label} ×{count}")
            } else {
                label.to_string()
            }
        }
        _ if !name.is_empty() => name.to_string(),
        "prompt" => (if is_zh { "提示词" } else { "Prompt" }).to_string(),
        "reminder" => (if is_zh { "提醒" } else { "Reminders" }).to_string(),
        _ => (if is_zh { "内容" } else { "Content" }).to_string(),
    }
}

pub(crate) fn title(is_zh: bool) -> &'static str {
    if is_zh {
        "脑图"
    } else {
        "Mind map"
    }
}

pub(crate) fn no_request_notice(is_zh: bool) -> &'static str {
    if is_zh {
        "本线程还没有发出请求；第一次发送后，这里显示它实际占用的构成。"
    } else {
        "This thread hasn't sent a request yet. After the first send this shows what it was made of."
    }
}

pub(crate) fn thread_compacted_badge(is_zh: bool) -> &'static str {
    if is_zh {
        "此线程已压缩"
    } else {
        "Thread compacted"
    }
}

pub(crate) fn compaction_badge(has_summary: bool, is_zh: bool) -> &'static str {
    match (has_summary, is_zh) {
        (true, true) => "压缩摘要",
        (true, false) => "Summary",
        (false, true) => "已压缩",
        (false, false) => "Compacted",
    }
}

pub(crate) fn unobserved_notice(is_zh: bool) -> &'static str {
    if is_zh {
        "压缩后尚未收到新的实测用量；下一次请求后显示构成。"
    } else {
        "No observed usage since compaction; the composition appears after the next request."
    }
}

pub(crate) fn released_text(is_zh: bool) -> &'static str {
    if is_zh {
        "正文只保留在当前进程内，重启或释放后不可查看。"
    } else {
        "Text lives only in this process; it is gone after a restart or release."
    }
}

/// Plain-text rendering for non-TTY / pipe / `--no-tui` use. No ANSI escapes,
/// no decoration beyond the readable lines.
pub(crate) fn plain_text(view: &ContextWindowView, is_zh: bool) -> String {
    let mut lines: Vec<String> = Vec::new();
    lines.push(title(is_zh).to_string());

    let model_row = model_row(&view.model, &view.provider);
    if !model_row.is_empty() {
        lines.push(model_row);
    }

    match view.state {
        ContextState::Empty => {
            if view.window > 0 {
                lines.push(window_line(view.window, is_zh));
            }
            if view.thread_compacted {
                lines.push(thread_compacted_badge(is_zh).to_string());
            } else {
                lines.push(no_request_notice(is_zh).to_string());
            }
        }
        ContextState::UnobservedAfterCompaction => {
            if view.window > 0 {
                lines.push(window_line(view.window, is_zh));
            }
            lines.push(thread_compacted_badge(is_zh).to_string());
            lines.push(unobserved_notice(is_zh).to_string());
        }
        ContextState::Observed => {
            lines.push(summary_line(view.used, view.window, view.measured, is_zh));
            if view.turns > 0 {
                lines.push(turns_line(view.turns, is_zh));
            }
            if view.has_compaction {
                lines.push(compaction_badge(view.has_compaction_summary, is_zh).to_string());
            } else if view.thread_compacted {
                lines.push(thread_compacted_badge(is_zh).to_string());
            }
            lines.push(String::new());
            for part in &view.parts {
                lines.push(format!(
                    "  {}  {}  {}  {}",
                    share_bar(part.tokens, view.used, 12),
                    part.label,
                    part.tokens_text,
                    part.pct_text
                ));
            }
            lines.push(String::new());
            for item in &view.items {
                lines.push(format!("  {}  {}", item.label, item.tokens_text));
            }
        }
    }
    lines.join("\n")
}

pub(crate) fn model_row(model: &str, provider: &str) -> String {
    match (model.is_empty(), provider.is_empty()) {
        (false, false) => format!("{provider} › {model}"),
        (false, true) => model.to_string(),
        (true, false) => provider.to_string(),
        (true, true) => String::new(),
    }
}

/// Whether the reading came back from the provider or is a local estimate.
pub(crate) fn measurement_mark(measured: bool, is_zh: bool) -> &'static str {
    match (measured, is_zh) {
        (true, true) => "已计量",
        (true, false) => "Measured",
        (false, true) => "估算",
        (false, false) => "Estimated",
    }
}

pub(crate) fn summary_line(used: i64, window: i64, measured: bool, is_zh: bool) -> String {
    let mark = measurement_mark(measured, is_zh);
    if window > 0 {
        let pct = pct(used, window);
        if is_zh {
            format!("已用 {} / {window} · {pct} · {mark}", fmt_k(used))
        } else {
            format!("{} / {window} used · {pct} · {mark}", fmt_k(used))
        }
    } else if is_zh {
        format!("已用 {} · {mark}", fmt_k(used))
    } else {
        format!("{} used · {mark}", fmt_k(used))
    }
}

/// A one-row share bar (`███░░░░`) for the plain-text renderer and the panel's
/// capacity line. A part that is present but rounds to nothing still keeps one
/// cell, so the bar never claims it is absent.
pub(crate) fn share_bar(value: i64, total: i64, width: usize) -> String {
    let width = width.max(1);
    let filled = if value > 0 && total > 0 {
        ((value as f64 / total as f64) * width as f64)
            .round()
            .clamp(1.0, width as f64) as usize
    } else {
        0
    };
    format!("{}{}", "█".repeat(filled), "░".repeat(width - filled))
}

pub(crate) fn window_line(window: i64, is_zh: bool) -> String {
    if is_zh {
        format!("窗口 {}", fmt_k(window))
    } else {
        format!("Window {}", fmt_k(window))
    }
}

pub(crate) fn turns_line(turns: i64, is_zh: bool) -> String {
    if is_zh {
        format!("承载 {turns} 轮对话")
    } else {
        format!("{turns} turns carried")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wunder_server::context_window::{ContextItem, ContextPart};

    fn part(kind: &str, tokens: i64, items: Vec<ContextItem>) -> ContextPart {
        ContextPart {
            kind: kind.into(),
            tokens,
            items,
        }
    }

    fn item(tag: &str, name: &str, count: i64, tokens: i64, order: i64) -> ContextItem {
        ContextItem {
            tag: tag.into(),
            name: name.into(),
            count,
            tokens,
            order,
            ..Default::default()
        }
    }

    fn snapshot(parts: Vec<ContextPart>) -> ContextWindowSnapshot {
        ContextWindowSnapshot {
            model: "gpt-test".to_string(),
            provider: "vendor".to_string(),
            window: 128_000,
            tokens: 8_300,
            measured: true,
            turns: 2,
            parts,
        }
    }

    #[test]
    fn fmt_k_cores() {
        assert_eq!(fmt_k(0), "0");
        assert_eq!(fmt_k(999), "999");
        assert_eq!(fmt_k(12_300), "12.3K");
        assert_eq!(fmt_k(1_234_000), "1.2M");
    }

    #[test]
    fn empty_thread_shows_window_only_without_fake_parts() {
        let view = project(None, 128_000, false, true);
        assert_eq!(view.state, ContextState::Empty);
        assert_eq!(view.window, 128_000);
        assert!(view.parts.is_empty());
        assert!(view.items.is_empty());
        assert!(plain_text(&view, true).contains("本线程还没有发出请求"));
    }

    #[test]
    fn compacted_thread_without_a_snapshot_reports_the_thread_state_not_a_summary() {
        let view = project(None, 128_000, true, true);
        assert_eq!(view.state, ContextState::Empty);
        assert!(view.thread_compacted);
        assert!(!view.has_compaction);
        let text = plain_text(&view, true);
        assert!(text.contains("此线程已压缩"));
        assert!(!text.contains("本线程还没有发出请求"));
        assert!(!text.contains("压缩摘要"));
    }

    #[test]
    fn observed_thread_pads_the_five_part_legend() {
        let recorded = snapshot(vec![
            part("system", 3_100, vec![]),
            part("tools", 4_400, vec![]),
            part("chat", 748, vec![]),
        ]);
        let view = project(Some(recorded), 0, false, true);
        assert_eq!(view.state, ContextState::Observed);
        assert_eq!(view.parts.len(), 5);
        let labels: Vec<String> = view.parts.iter().map(|part| part.label.clone()).collect();
        assert_eq!(labels, ["系统", "工具", "图片", "结果", "会话"]);
        let missing = view.parts.iter().find(|part| part.kind == "files").unwrap();
        assert_eq!(missing.tokens_text, "0");
        assert_eq!(missing.pct_text, "0%");
    }

    #[test]
    fn a_compaction_checkpoint_appends_a_sixth_row_and_only_names_a_real_summary() {
        let recorded = snapshot(vec![
            part("system", 3_100, vec![]),
            part("chat", 748, vec![]),
            part(
                "compaction",
                1_200,
                vec![
                    item("summary", "", 1, 900, 0),
                    item("continuation", "", 1, 300, 0),
                ],
            ),
        ]);
        let view = project(Some(recorded), 0, false, true);
        assert_eq!(view.parts.len(), 6);
        let last = view.parts.last().unwrap();
        assert_eq!(last.slot, 6);
        assert_eq!(last.label, "压缩");
        assert!(view.has_compaction);
        assert!(view.has_compaction_summary);
        assert_eq!(item_label("summary", "", 1, true), "压缩摘要");
        assert_eq!(item_label("resumed", "", 1, true), "续接工作");
        assert!(plain_text(&view, true).contains("压缩摘要"));

        // Continuation-only checkpoint: compacted, but no summary may be claimed.
        let continuation_only = snapshot(vec![part(
            "compaction",
            300,
            vec![item("continuation", "", 1, 300, 0)],
        )]);
        let view = project(Some(continuation_only), 0, false, true);
        assert!(view.has_compaction);
        assert!(!view.has_compaction_summary);
        let text = plain_text(&view, true);
        assert!(text.contains("已压缩"));
        assert!(!text.contains("压缩摘要"));
    }

    #[test]
    fn unobserved_after_compaction_hides_every_number() {
        let recorded = snapshot(vec![part("system", 3_100, vec![])]);
        let view = project(Some(recorded), 128_000, true, true);
        assert_eq!(view.state, ContextState::UnobservedAfterCompaction);
        assert_eq!(view.used, 0);
        assert_eq!(view.turns, 0);
        assert!(view.parts.is_empty());
        assert!(view.items.is_empty());
        let text = plain_text(&view, true);
        assert!(text.contains("此线程已压缩"));
        assert!(text.contains("压缩后尚未收到"));
        assert!(!text.contains("3.1K"));
        assert!(!text.contains("压缩摘要"));
    }

    #[test]
    fn talk_rows_interleave_by_order_with_results_after_turns_on_zero_order() {
        let recorded = snapshot(vec![
            part(
                "chat",
                260,
                vec![item("turn", "", 1, 120, 1), item("turn", "", 2, 140, 3)],
            ),
            part("results", 60, vec![item("result", "read_file", 1, 60, 2)]),
        ]);
        let view = project(Some(recorded), 0, false, true);
        let orders: Vec<i64> = view.items.iter().map(|item| item.order).collect();
        assert_eq!(orders, [1, 2, 3]);

        let fallback = snapshot(vec![
            part("chat", 120, vec![item("turn", "", 1, 120, 0)]),
            part("results", 60, vec![item("result", "read_file", 1, 60, 0)]),
        ]);
        let view = project(Some(fallback), 0, false, true);
        let tags: Vec<&str> = view.items.iter().map(|item| item.tag.as_str()).collect();
        assert_eq!(tags, ["turn", "result"]);
    }

    #[test]
    fn item_labels_follow_the_desktop_mapping() {
        assert_eq!(
            item_label("tool", "read_file", 1, true),
            "read_file · 工具定义"
        );
        assert_eq!(
            item_label("result", "read_file", 3, true),
            "read_file · 结果 #3"
        );
        assert_eq!(item_label("result", "", 3, true), "结果 #3");
        assert_eq!(item_label("turn", "", 2, true), "第 2 轮");
        assert_eq!(item_label("image", "", 4, true), "图片 ×4");
        assert_eq!(item_label("image", "", 1, true), "图片");
        assert_eq!(item_label("image", "a.png", 1, true), "a.png");
        assert_eq!(item_label("prompt", "", 0, true), "提示词");
        assert_eq!(item_label("reminder", "", 0, true), "提醒");
        assert_eq!(item_label("turn", "", 2, false), "Turn 2");
        assert_eq!(item_label("image", "", 4, false), "Images ×4");
    }

    #[test]
    fn share_bars_keep_a_visible_cell_for_a_tiny_part() {
        assert_eq!(share_bar(50, 100, 10), "█████░░░░░");
        assert_eq!(share_bar(0, 100, 10), "░░░░░░░░░░");
        // A part that rounds to nothing still shows it is there.
        assert_eq!(share_bar(1, 10_000, 12), "█░░░░░░░░░░░");
        assert_eq!(share_bar(10_000, 10_000, 4), "████");
        assert_eq!(share_bar(5, 0, 3), "░░░");
    }
}
