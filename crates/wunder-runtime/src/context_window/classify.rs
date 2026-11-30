//! What one raw request message is, from the engine's own provenance.
//!
//! A request carries more than person-typed turns: tool results written as
//! user messages, engine follow-ups, and — since context compaction — a
//! summary standing in for omitted history plus a continuation that speaks for
//! a user message the summary does not repeat. Only the engine knows the last
//! two, because a person may legitimately type any text, including the
//! summary's own prefix. Classification therefore trusts the explicit
//! `compaction_kind` field (and the persisted `meta.type`) and never guesses
//! from message text. Older checkpoints are identified by the checkpoint layer
//! from its own origin before replay; they are not re-derived here, so text a
//! person typed always stays a turn.
use crate::llm::ChatMessage;
use crate::orchestrator_constants::{
    COMPACTION_CONTINUATION_KIND, COMPACTION_KIND_FIELD, COMPACTION_META_TYPE,
    COMPACTION_SUMMARY_KIND, INTERNAL_USER_FLAG, MODEL_CONTEXT_INTERNAL_META_TYPE,
    OBSERVATION_PREFIX,
};
use crate::services::image_context::{parts_are_engine_followup, parts_are_internal_followup};
use crate::token_utils::count_image_blocks;
use serde_json::Value;

/// The sixth part: engine-written compaction messages.
pub(super) const COMPACTION_PART_KIND: &str = "compaction";
/// Item tag of a compaction summary.
pub(super) const SUMMARY_TAG: &str = "summary";
/// Item tag of the continuation that speaks for an omitted user message.
///
/// It is engine text, not a person's message, so it never opens a turn even
/// when it repeats the question the summary omitted.
pub(super) const CONTINUATION_TAG: &str = "continuation";
/// Chat row for model work the compaction resumed, when no preserved user
/// turn is its stimulus. The shells word the tag themselves.
pub(super) const RESUMED_TAG: &str = "resumed";

/// Engine provenance a compaction message carries in the request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CompactionMessageKind {
    Summary,
    Continuation,
}

/// Read the explicit compaction provenance of one raw request message.
///
/// The field rides at the top level of the request message and, on older
/// replays, inside `meta`; the persisted compaction row keeps `meta.type`
/// instead. All three are written by the engine, so none of them can be
/// produced by a person typing the summary text.
pub(super) fn compaction_message_kind(message: &Value) -> Option<CompactionMessageKind> {
    let role = message.get("role").and_then(Value::as_str);
    if !matches!(role, Some("user") | Some("system")) {
        return None;
    }
    let raw = message
        .get(COMPACTION_KIND_FIELD)
        .or_else(|| {
            message
                .get("meta")
                .and_then(|meta| meta.get(COMPACTION_KIND_FIELD))
        })
        .and_then(Value::as_str);
    if let Some(raw) = raw {
        let value = raw.trim();
        if value == COMPACTION_SUMMARY_KIND {
            return Some(CompactionMessageKind::Summary);
        }
        if value == COMPACTION_CONTINUATION_KIND {
            return Some(CompactionMessageKind::Continuation);
        }
    }
    if message.pointer("/meta/type").and_then(Value::as_str) == Some(COMPACTION_META_TYPE) {
        return Some(CompactionMessageKind::Summary);
    }
    None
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
    /// The compaction summary standing in for omitted history. It is engine
    /// text: it belongs to the compaction part and never opens a turn.
    CompactionSummary,
    /// The engine's continuation for a user message the compaction omitted.
    /// It also belongs to the compaction part; model output that follows it is
    /// resumed work, not a reply to the preserved turn before it.
    CompactionContinuation,
}

impl ContextUserKind {
    /// Classify one raw request message before it is converted to
    /// [`ChatMessage`], where `meta` still tells engine-added messages apart.
    pub fn of_request_message(message: &Value) -> Self {
        let role = message.get("role").and_then(Value::as_str);
        if let Some(kind) = compaction_message_kind(message) {
            return match kind {
                CompactionMessageKind::Summary => Self::CompactionSummary,
                CompactionMessageKind::Continuation => Self::CompactionContinuation,
            };
        }
        if role != Some("user") {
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
                let bare_reread =
                    count_image_blocks(content) == 0 && parts_are_internal_followup(parts);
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
    ///
    /// Compaction provenance is deliberately absent here: a converted
    /// [`ChatMessage`] no longer carries the engine's field, and guessing from
    /// the text would turn a person's quoted summary into a synthetic row.
    pub(super) fn of_chat_message(message: &ChatMessage) -> Self {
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
        .is_some_and(|kind| kind == MODEL_CONTEXT_INTERNAL_META_TYPE)
}

/// The replay projection drops `meta`, so an engine-written user row carries a
/// compact flag instead of the meta type.
fn is_internal_flag(message: &Value) -> bool {
    message
        .get(INTERNAL_USER_FLAG)
        .and_then(Value::as_bool)
        .unwrap_or(false)
}
