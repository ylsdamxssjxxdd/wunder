//! What a committed context compaction did, in numbers a shell can show.
//!
//! A compaction is engine work: it replaces the model's history with a summary.
//! The mind-map block that describes it must not invent its input or result, so
//! every figure here comes from one of the two places that actually know it:
//!
//! * the committed checkpoint — the rows the model *really* received after the
//!   context guard ran (the summary row and the retained tail), and
//! * the compaction pass itself — the provider-observed prompt size that
//!   triggered it, the pre-compaction history it drew the summary from, and the
//!   local estimate of the rebuilt request it committed.
//!
//! Nothing is derived from a thread's *current* numbers. After a compaction the
//! provider count is reset to "unknown" and the next request reports the smaller
//! prompt, so reading them later would describe the thread instead of the
//! compaction. The projection below is therefore recorded once, at commit time,
//! and read back as it was committed.
//!
//! The summary text itself is not copied here. The checkpoint keeps it
//! canonically; [`super::CompactionDisplay::summary_preview`] and the record's
//! `source_preview` are bounded excerpts, and the full text is read back on
//! demand from the model input the model actually saw.
use super::ContextUserKind;
use crate::orchestrator_constants::{COMPACTION_KIND_FIELD, COMPACTION_SUMMARY_KIND};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use wunder_core::thread_view::message_content_text;

/// Source count the engine could not establish: an older record, or a
/// projection written before the field existed. It is never a stand-in for
/// zero, because "no rows" is a fact and "not measured" is not.
pub const SOURCE_COUNT_UNKNOWN: i64 = -1;

/// Longest summary preview a block shows: one readable line, never the summary.
pub const SUMMARY_PREVIEW_MAX_CHARS: usize = 120;

/// Longest single source excerpt.
pub const SOURCE_PREVIEW_MAX_CHARS: usize = 80;

/// Most source excerpts kept. Two is enough to say what the work was about
/// without turning the block into a second transcript.
pub const SOURCE_PREVIEW_MAX_ROWS: usize = 2;

/// Hard byte bound for the joined source excerpt (`&str` bytes, not chars).
pub const SOURCE_PREVIEW_MAX_BYTES: usize = 240;

/// One committed compaction, as a shell renders it.
///
/// The record describes the compaction that is *currently the thread's model
/// base*: it is written after the checkpoint commits, replaced by the next
/// compaction, and removed with the thread. A thread that was compacted before
/// this projection existed has no record (and no derivable numbers): the shells
/// keep their memory-only fallback for those instead of guessing from the
/// `compacted` flag.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CompactionDisplay {
    /// The prompt size the provider last really counted before this compaction
    /// (its own reported input tokens for the history that was compressed).
    /// `0` means no provider observation existed at commit time — a brand-new
    /// thread whose first request overflowed, or a manual compaction, which
    /// carries no observation of its own.
    #[serde(default)]
    pub before_tokens: i64,
    /// Local estimate (UTF-8 bytes / 4, the same rule local admission uses) of
    /// the rebuilt messages this checkpoint committed, measured after the
    /// context guard. It is an estimate and is labelled as one: the provider
    /// count for that prompt does not exist yet, and the next request reports
    /// the smaller prompt, not this one.
    #[serde(default)]
    pub after_estimate_tokens: i64,
    /// Person-typed user rows in the history this compaction compressed.
    /// Unknown is `-1`. The frozen system prompt and engine-written user rows
    /// (image re-reads, notices, earlier compaction rows) are excluded; a tool
    /// result sent back on the user role counts as a tool result, not a turn.
    #[serde(default = "unknown_source_count")]
    pub source_users: i64,
    /// Model rows in the history this compaction compressed (`-1` unknown).
    #[serde(default = "unknown_source_count")]
    pub source_assistants: i64,
    /// Tool-result rows in the history this compaction compressed (`-1`
    /// unknown).
    #[serde(default = "unknown_source_count")]
    pub source_tools: i64,
    /// Up to two short excerpts of person-typed task text from that same
    /// history. Examples of what the summary covers, never a complete list and
    /// never a claim that those rows were deleted — the transcript keeps them.
    /// Empty when no person text was found.
    #[serde(default)]
    pub source_preview: String,
    /// Short, meaningful excerpt of the committed summary, taken from the text
    /// the model really received after the guard. Empty when
    /// [`Self::has_summary`] is false.
    #[serde(default)]
    pub summary_preview: String,
    /// The whole committed summary, for a detail view only. Memory only: it is
    /// never serialized into the overview/snapshot payloads, so a block cannot
    /// leak the summary by rendering one. Ask for it explicitly through the
    /// workspace reader when the text is needed.
    #[serde(skip)]
    pub summary_text: String,
    /// Whether the committed model input still held the summary. False when the
    /// context guard dropped it — then there is no summary to show, because the
    /// model never received one.
    #[serde(default)]
    pub has_summary: bool,
}

impl Default for CompactionDisplay {
    fn default() -> Self {
        Self {
            before_tokens: 0,
            after_estimate_tokens: 0,
            source_users: SOURCE_COUNT_UNKNOWN,
            source_assistants: SOURCE_COUNT_UNKNOWN,
            source_tools: SOURCE_COUNT_UNKNOWN,
            source_preview: String::new(),
            summary_preview: String::new(),
            summary_text: String::new(),
            has_summary: false,
        }
    }
}

fn unknown_source_count() -> i64 {
    SOURCE_COUNT_UNKNOWN
}

/// The bounded, persisted projection of one committed compaction.
///
/// It holds numbers and excerpts but no prompt text: the summary stays in the
/// canonical checkpoint, and [`super::CompactionDisplay::summary_text`] is read
/// back from the model input when a detail view asks for it. That keeps a
/// refresh, a thread switch or a restart from carrying a second copy of the
/// summary, and the record can only ever be read under its own user and thread.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CompactionRecord {
    /// Record shape; bumped when a field's meaning changes.
    #[serde(default = "record_version")]
    pub version: u32,
    /// Identity of the compaction this record describes. Diagnostics only: the
    /// next compaction overwrites the record, so an older record can never be
    /// shown next to a newer summary.
    #[serde(default)]
    pub compaction_id: String,
    /// Turn the committed checkpoint was written in. Together with
    /// [`Self::summary_id`] it identifies the checkpoint this record describes:
    /// a reader compares both against the thread's newest committed checkpoint
    /// instead of trusting the record to still be current.
    #[serde(default)]
    pub checkpoint_turn_id: String,
    #[serde(default)]
    pub before_tokens: i64,
    #[serde(default)]
    pub after_estimate_tokens: i64,
    #[serde(default = "unknown_source_count")]
    pub source_users: i64,
    #[serde(default = "unknown_source_count")]
    pub source_assistants: i64,
    #[serde(default = "unknown_source_count")]
    pub source_tools: i64,
    #[serde(default)]
    pub source_preview: String,
    #[serde(default)]
    pub has_summary: bool,
    /// Fingerprint of the summary the checkpoint really committed (length plus
    /// a 64-bit content hash). It tells two compactions apart even inside one
    /// turn, where the turn id alone cannot.
    #[serde(default)]
    pub summary_id: String,
    #[serde(default)]
    pub summary_chars: i64,
    #[serde(default)]
    pub summary_preview: String,
}

fn record_version() -> u32 {
    1
}

impl Default for CompactionRecord {
    fn default() -> Self {
        Self {
            version: record_version(),
            compaction_id: String::new(),
            checkpoint_turn_id: String::new(),
            before_tokens: 0,
            after_estimate_tokens: 0,
            source_users: SOURCE_COUNT_UNKNOWN,
            source_assistants: SOURCE_COUNT_UNKNOWN,
            source_tools: SOURCE_COUNT_UNKNOWN,
            source_preview: String::new(),
            has_summary: false,
            summary_id: String::new(),
            summary_chars: 0,
            summary_preview: String::new(),
        }
    }
}

impl CompactionRecord {
    /// Build the record for a compaction that has just committed.
    ///
    /// `summary` must be the summary row of the committed replacement history
    /// (what the model received after the guard), not the pre-guard candidate
    /// text: `None` means the guard removed it, and then nothing may be shown.
    /// `checkpoint_turn_id` may be empty when the commit resolved its own turn;
    /// the fingerprint still identifies the checkpoint in that case.
    pub fn new(
        compaction_id: &str,
        checkpoint_turn_id: &str,
        before_tokens: i64,
        after_estimate_tokens: i64,
        source_counts: (i64, i64, i64),
        source_preview: String,
        summary: Option<&str>,
    ) -> Self {
        let summary = summary.map(str::trim).filter(|text| !text.is_empty());
        Self {
            version: record_version(),
            compaction_id: compaction_id.chars().take(96).collect(),
            checkpoint_turn_id: checkpoint_turn_id.chars().take(96).collect(),
            before_tokens: before_tokens.max(0),
            after_estimate_tokens: after_estimate_tokens.max(0),
            source_users: source_counts.0.max(SOURCE_COUNT_UNKNOWN),
            source_assistants: source_counts.1.max(SOURCE_COUNT_UNKNOWN),
            source_tools: source_counts.2.max(SOURCE_COUNT_UNKNOWN),
            source_preview: clamp_bytes(&source_preview, SOURCE_PREVIEW_MAX_BYTES),
            has_summary: summary.is_some(),
            summary_id: summary.map(summary_identity).unwrap_or_default(),
            summary_chars: summary.map(|text| text.chars().count() as i64).unwrap_or(0),
            summary_preview: summary.map(compaction_preview).unwrap_or_default(),
        }
    }

    /// Whether this record still describes the thread's newest committed
    /// checkpoint. A record that fails this check is stale — the thread was
    /// rewound, purged, or compacted again — and must not be shown.
    pub fn matches_checkpoint(&self, turn_id: &str, summary: &str, has_summary: bool) -> bool {
        if self.has_summary != has_summary {
            return false;
        }
        if !self.checkpoint_turn_id.is_empty()
            && !turn_id.is_empty()
            && self.checkpoint_turn_id != turn_id
        {
            return false;
        }
        if has_summary {
            return self.summary_id == summary_identity(summary);
        }
        true
    }

    /// The displayable view. `summary_text` stays empty: the caller fills it
    /// from the checkpoint when a detail view needs it, so the block itself
    /// never carries the whole summary.
    pub fn display(&self) -> CompactionDisplay {
        CompactionDisplay {
            before_tokens: self.before_tokens.max(0),
            after_estimate_tokens: self.after_estimate_tokens.max(0),
            source_users: self.source_users,
            source_assistants: self.source_assistants,
            source_tools: self.source_tools,
            source_preview: self.source_preview.clone(),
            summary_preview: self.summary_preview.clone(),
            summary_text: String::new(),
            has_summary: self.has_summary,
        }
    }
}

/// A display for a thread that committed a checkpoint before this projection
/// existed (or whose record was lost).
///
/// Only what the checkpoint itself still holds is reported: the summary and
/// whether the model received one. The input/output token figures and the
/// source counts are unknown — they lived in the compaction pass, and inventing
/// them from a thread's current numbers would describe the wrong request.
pub fn display_from_checkpoint(summary: &str, has_summary: bool) -> CompactionDisplay {
    CompactionDisplay {
        before_tokens: 0,
        after_estimate_tokens: 0,
        source_users: SOURCE_COUNT_UNKNOWN,
        source_assistants: SOURCE_COUNT_UNKNOWN,
        source_tools: SOURCE_COUNT_UNKNOWN,
        source_preview: String::new(),
        summary_preview: if has_summary {
            compaction_preview(summary)
        } else {
            String::new()
        },
        summary_text: if has_summary {
            summary.to_string()
        } else {
            String::new()
        },
        has_summary,
    }
}

/// `length:hash` of a committed summary. The length keeps two different texts
/// with a colliding hash apart in practice, and the fold covers whitespace and
/// re-ordering that a length alone would miss.
fn summary_identity(summary: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in summary.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{}:{hash:016x}", summary.chars().count())
}

/// Count the rows a compaction actually compressed, keeping the context card's
/// own reading of a request row.
///
/// The result is `(users, assistants, tools)`:
///
/// * the frozen system prompt and later engine system rows are skipped — they
///   are never summarised away;
/// * a person-typed user row counts as a user turn;
/// * an engine-written user row (image re-read, notice, an earlier compaction
///   summary or continuation) is skipped, because it is not history a person
///   wrote;
/// * a tool result sent back on the user role counts as a tool result, not as a
///   turn, matching how the card attributes it.
pub fn compaction_source_counts(messages: &[Value]) -> (i64, i64, i64) {
    let (mut users, mut assistants, mut tools) = (0_i64, 0_i64, 0_i64);
    for message in messages {
        match message_role(message) {
            Some("system") => {}
            Some("assistant") => assistants += 1,
            Some("tool") => tools += 1,
            Some("user") => match ContextUserKind::of_request_message(message) {
                ContextUserKind::Turn => users += 1,
                ContextUserKind::ToolResult => tools += 1,
                ContextUserKind::Internal
                | ContextUserKind::CompactionSummary
                | ContextUserKind::CompactionContinuation => {}
            },
            _ => {}
        }
    }
    (users, assistants, tools)
}

/// Up to two short excerpts of person-typed task text from the compressed
/// history.
///
/// Only text blocks of real turns are read: tool output, thinking, the system
/// prompt, engine follow-ups and non-text parts (images) never contribute, and
/// data blobs are dropped instead of being quoted. The result is byte-bounded
/// and is an example of what the summary covers, not an inventory of what it
/// replaced.
pub fn compaction_source_preview(messages: &[Value]) -> String {
    let mut rows: Vec<String> = Vec::new();
    for message in messages {
        if message_role(message) != Some("user") {
            continue;
        }
        if ContextUserKind::of_request_message(message) != ContextUserKind::Turn {
            continue;
        }
        let Some(text) = human_text(message.get("content").unwrap_or(&Value::Null)) else {
            continue;
        };
        let cleaned = collapse_whitespace(&text);
        if !has_meaningful_text(&cleaned) || looks_like_blob(&cleaned) {
            continue;
        }
        let snippet = clamp_chars(&cleaned, SOURCE_PREVIEW_MAX_CHARS);
        if rows.iter().any(|row| row == &snippet) {
            continue;
        }
        rows.push(snippet);
        if rows.len() >= SOURCE_PREVIEW_MAX_ROWS {
            break;
        }
    }
    clamp_bytes(&rows.join(" / "), SOURCE_PREVIEW_MAX_BYTES)
}

/// The summary row of a committed replacement history, if it is still there.
///
/// This is the text the model received: a row the context guard removed is
/// absent here, and must not be reported as model input.
pub fn effective_summary_text(retained: &[Value]) -> Option<String> {
    retained.iter().find_map(|row| {
        if message_role(row) != Some("user") {
            return None;
        }
        if row.get(COMPACTION_KIND_FIELD).and_then(Value::as_str) != Some(COMPACTION_SUMMARY_KIND) {
            return None;
        }
        let text = message_content_text(row.get("content").unwrap_or(&Value::Null))?;
        let text = text.trim();
        (!text.is_empty()).then(|| text.to_string())
    })
}

/// A short, meaningful excerpt of a committed compaction summary.
///
/// The text is the engine's own summary, so the prefix line, section headings,
/// blank segments and instruction lines are not content: they are skipped. A
/// progress/outcome section is preferred over the others because it answers
/// "where did this leave the work"; when the summary has no such section the
/// first section with real text is used. The result is one line, bounded by
/// [`SUMMARY_PREVIEW_MAX_CHARS`], and empty when the summary has no readable
/// content at all.
pub fn compaction_preview(text: &str) -> String {
    let body = strip_summary_prefix(text);
    if body.trim().is_empty() {
        return String::new();
    }
    let blocks = summary_blocks(&body);
    let chosen = blocks
        .iter()
        .find(|(heading, _)| is_preferred_section(heading))
        .or_else(|| blocks.first());
    if let Some((_, body)) = chosen {
        let preview = clamp_chars(body, SUMMARY_PREVIEW_MAX_CHARS);
        if !preview.is_empty() {
            return preview;
        }
    }
    // No section structure at all: quote the first line that is content.
    body.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .filter(|line| !is_scaffolding_line(line) && heading_of(line).is_none())
        .map(clean_line)
        .find(|line| has_meaningful_text(line))
        .map(|line| clamp_chars(&line, SUMMARY_PREVIEW_MAX_CHARS))
        .unwrap_or_default()
}

/// Section names (English and Chinese) whose text describes where the work
/// stands. Matched case-insensitively as a substring of the heading.
const PREFERRED_SECTIONS: &[&str] = &[
    "进展",
    "进度",
    "完成",
    "结果",
    "产出",
    "结论",
    "当前状态",
    "progress",
    "status",
    "outcome",
    "result",
    "done",
    "completed",
    "work done",
    "current state",
];

fn is_preferred_section(heading: &str) -> bool {
    let heading = heading.to_lowercase();
    PREFERRED_SECTIONS
        .iter()
        .any(|keyword| heading.contains(keyword))
}

fn message_role(message: &Value) -> Option<&str> {
    message.get("role").and_then(Value::as_str)
}

/// Text of a real person's message: string content, or the text parts of a
/// block array. Non-text parts (images, audio) contribute nothing.
fn human_text(content: &Value) -> Option<String> {
    match content {
        Value::String(text) => Some(text.clone()),
        Value::Array(parts) => {
            let text = parts
                .iter()
                .filter(|part| part.get("type").and_then(Value::as_str) == Some("text"))
                .filter_map(|part| part.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n");
            (!text.trim().is_empty()).then_some(text)
        }
        _ => None,
    }
}

fn summary_blocks(body: &str) -> Vec<(String, String)> {
    let mut blocks: Vec<(String, String)> = Vec::new();
    let mut heading = String::new();
    let mut lines: Vec<String> = Vec::new();
    for raw in body.lines() {
        let line = raw.trim();
        if line.is_empty() || is_scaffolding_line(line) {
            continue;
        }
        if let Some(next) = heading_of(line) {
            push_summary_block(&mut blocks, &heading, &lines);
            heading = next;
            lines.clear();
            continue;
        }
        lines.push(clean_line(line));
    }
    push_summary_block(&mut blocks, &heading, &lines);
    blocks
}

fn push_summary_block(blocks: &mut Vec<(String, String)>, heading: &str, lines: &[String]) {
    let joined = lines
        .iter()
        .map(String::as_str)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let joined = collapse_whitespace(&joined);
    if !has_meaningful_text(&joined) {
        return;
    }
    blocks.push((heading.to_string(), joined));
}

/// A heading line: markdown `#`/`**bold**`, or a short `Label:` line.
fn heading_of(line: &str) -> Option<String> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    if let Some(rest) = line.strip_prefix('#') {
        let name = strip_emphasis(rest.trim_start_matches('#').trim());
        return (!name.is_empty()).then_some(name);
    }
    if let Some(inner) = line
        .strip_prefix("**")
        .and_then(|rest| rest.strip_suffix("**"))
    {
        let name = strip_emphasis(inner.trim());
        if !name.is_empty() && name.chars().count() <= 40 {
            return Some(name);
        }
    }
    let name = line.trim_end_matches([':', '：']).trim();
    let labelled = name.len() < line.len() && !name.is_empty();
    let is_sentence = name.ends_with(['。', '.', '!', '?', '！', '？', '，', ',']);
    if labelled && !is_sentence && name.chars().count() <= 24 {
        let name = strip_emphasis(name);
        if !name.is_empty() {
            return Some(name);
        }
    }
    None
}

/// Lines that are engine scaffolding rather than summary content: the resume
/// decision, the prefix line and the compaction notes the summary may quote.
fn is_scaffolding_line(line: &str) -> bool {
    let lower = line.trim().to_ascii_lowercase();
    lower.starts_with("resume_action")
        || lower.starts_with("summary_excerpt")
        || lower.starts_with("[compaction continuation]")
        || lower.starts_with("[compaction summary decision]")
        || lower.starts_with("tool_response:")
}

fn strip_summary_prefix(text: &str) -> String {
    let prefixes = compaction_prefixes();
    let mut rest = text.trim_start();
    loop {
        let mut matched = false;
        for prefix in &prefixes {
            let prefix = prefix.trim();
            if prefix.is_empty() || !rest.starts_with(prefix) {
                continue;
            }
            let after = &rest[prefix.len()..];
            if after.is_empty() || after.starts_with('\n') || after.starts_with("\r\n") {
                rest = after.trim_start_matches(['\r', '\n']).trim_start();
                matched = true;
                break;
            }
        }
        if !matched {
            break;
        }
    }
    rest.to_string()
}

fn compaction_prefixes() -> Vec<String> {
    let mut prefixes = crate::i18n::get_known_prefixes("history.compaction_prefix");
    if prefixes.is_empty() {
        prefixes.push(crate::i18n::t("history.compaction_prefix"));
    }
    prefixes
}

fn clean_line(line: &str) -> String {
    let text = strip_list_marker(line.trim());
    collapse_whitespace(&strip_emphasis(text))
}

fn strip_list_marker(text: &str) -> &str {
    for marker in ["- ", "* ", "• ", "· ", "+ "] {
        if let Some(rest) = text.strip_prefix(marker) {
            return rest.trim_start();
        }
    }
    let digits = text.chars().take_while(char::is_ascii_digit).count();
    if digits > 0 {
        let rest = &text[digits..];
        for separator in [". ", ") ", "、", "．", ".", ")"] {
            if let Some(rest) = rest.strip_prefix(separator) {
                return rest.trim_start();
            }
        }
    }
    text
}

fn strip_emphasis(text: &str) -> String {
    text.replace("**", "").replace("__", "").replace('`', "")
}

fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn has_meaningful_text(text: &str) -> bool {
    text.chars().filter(|ch| ch.is_alphanumeric()).count() >= 2
}

/// A pasted data blob is not something a block should quote back to a person.
fn looks_like_blob(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    if lower.starts_with("data:image") || lower.starts_with("data:application") {
        return true;
    }
    text.split_whitespace().any(|token| token.len() >= 160)
}

fn clamp_chars(text: &str, max_chars: usize) -> String {
    let text = text.trim();
    if max_chars == 0 {
        return String::new();
    }
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Cut a string on a character boundary so it fits `max_bytes` UTF-8 bytes.
fn clamp_bytes(text: &str, max_bytes: usize) -> String {
    let text = text.trim();
    if text.len() <= max_bytes {
        return text.to_string();
    }
    if max_bytes <= '…'.len_utf8() {
        return String::new();
    }
    let mut used = 0usize;
    let mut out = String::new();
    for ch in text.chars() {
        let size = ch.len_utf8();
        if used + size > max_bytes.saturating_sub('…'.len_utf8()) {
            out.push('…');
            break;
        }
        used += size;
        out.push(ch);
    }
    out
}
