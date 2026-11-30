//! Bounded presentation reads. Execution snapshots are not a page contract.
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const CHAT_PAGE_SIZE: usize = 12;
pub const CHAT_PAGE_MAX: usize = 20;
pub const TRAJECTORY_PAGE_SIZE: usize = 80;
pub const TRAJECTORY_PAGE_MAX: usize = 100;
pub const BODY_CHUNK_BYTES: usize = 8192;
pub const CHAT_RESPONSE_BYTES: usize = 128 * 1024;
pub const TRAJECTORY_RESPONSE_BYTES: usize = 192 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct BodyRef {
    pub body_id: String,
    pub revision: i64,
    pub bytes: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ViewMessage {
    pub item_id: String,
    pub content: String,
    #[serde(default)]
    pub reasoning: String,
    #[serde(default)]
    pub created_seq: i64,
    #[serde(default)]
    pub durable_seq: i64,
    #[serde(default)]
    pub content_offset: usize,
    /// UTF-16 cursor for the independent reasoning stream.  Keeping this
    /// separate from `content_offset` lets replay and live tails reject
    /// duplicate/out-of-order reasoning frames without guessing from a
    /// bounded preview.
    #[serde(default)]
    pub reasoning_offset: usize,
    pub body: Option<BodyRef>,
    pub feedback: Option<Value>,
    pub stats: Option<Value>,
    #[serde(default)]
    pub tail: String,
    #[serde(default)]
    pub tail_offset: usize,
    /// Why this execution settled as a failure. The runtime writes the code and
    /// its own sentence into the turn record; surfaces classify the code instead
    /// of re-parsing the sentence, so a failed turn reads the same live and in
    /// restored history.
    #[serde(default)]
    pub failure: Option<ThreadFailureView>,
    #[serde(default)]
    pub attachments: Vec<Value>,
    /// Bounded interactive metadata, independent of lazy body/process reads.
    #[serde(default)]
    pub question_panel: Option<ThreadQuestionPanel>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct ThreadFailureView {
    /// Runtime error code (`LLM_UNAVAILABLE`, `CONTEXT_WINDOW_EXCEEDED`, ...).
    #[serde(default)]
    pub code: String,
    /// The human sentence the runtime produced for that code.
    #[serde(default)]
    pub message: String,
}

impl ThreadFailureView {
    /// Project a settled failure from a turn record's payload. The executor
    /// commits its error object flat (`{code, message, error_meta, ...}`);
    /// imported or older records may nest it under `error` or only carry a
    /// plain reason. A payload without a sentence is not a failure description.
    pub fn from_payload(payload: &Value) -> Option<Self> {
        let nested = payload.get("error").filter(|error| error.is_object());
        let source = nested.unwrap_or(payload);
        let message = source
            .get("message")
            .and_then(Value::as_str)
            .or_else(|| payload.get("error").and_then(Value::as_str))
            .or_else(|| source.get("reason").and_then(Value::as_str))?
            .trim();
        if message.is_empty() {
            return None;
        }
        Some(Self {
            code: source
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            message: message.to_owned(),
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct ThreadQuestionPanel {
    pub questions: Vec<ThreadQuestion>,
    pub keep_open: bool,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct ThreadQuestion {
    pub question: String,
    pub multiple: bool,
    pub options: Vec<ThreadQuestionOption>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct ThreadQuestionOption {
    pub label: String,
    pub description: String,
    pub recommended: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ChatViewRow {
    #[serde(default)]
    pub execution_turn_id: String,
    pub root_turn_id: String,
    pub user_round: i64,
    pub client_message_id: Option<String>,
    pub revision: i64,
    pub status: String,
    /// Why this execution settled. Command acknowledgement and consumed
    /// input waits are not successful task completion.
    #[serde(default)]
    pub stop_reason: Option<String>,
    /// Explicit composer ownership, independent of the executing thread head.
    #[serde(default)]
    pub queued_input: Option<QueuedInput>,
    pub user: ViewMessage,
    pub assistant: ViewMessage,
    pub workflow_count: i64,
    #[serde(default)]
    pub process_count: Option<i64>,
    /// Monotonic durable tool identity for directory invalidation, including
    /// queue-owned runs and replay where transient workspace events are absent.
    #[serde(default)]
    pub workspace_change_seq: i64,
    /// Number of model rounds that emitted reasoning in this user turn.
    #[serde(default)]
    pub reasoning_count: i64,
    #[serde(default)]
    pub reasoning_item_id: String,
    /// Latest bounded execution phase; never includes tool output or reasoning.
    #[serde(default)]
    pub process_activity: ProcessActivity,
    pub failed_count: i64,
    #[serde(default)]
    pub subagents: Vec<Value>,
    /// Latest durable plan for this root user turn, independent of reply bodies.
    #[serde(default)]
    pub plan: Option<ThreadPlanView>,
    pub created_time: f64,
    pub updated_time: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TrajectoryViewRow {
    pub item_id: String,
    pub root_turn_id: String,
    pub turn_id: String,
    pub user_round: i64,
    pub item_index: i64,
    pub created_seq: i64,
    pub revision: i64,
    pub kind: String,
    pub status: String,
    pub summary: String,
    /// Overview pages contain one representative row per user turn. Selecting
    /// one must load that turn's complete, keyset-paged trajectory.
    #[serde(default)]
    pub overview_only: bool,
    pub tool_name: Option<String>,
    pub model_round: i64,
    /// Bounded token usage projection from message_stats. Detail rows need this
    /// on the page itself so trajectory rendering does not fetch whole bodies.
    #[serde(default)]
    pub stats: Option<Value>,
    /// Bounded, numeric-only per-request token estimate (native tool / system
    /// prompt / history / latest user / image / reasoning / tool-call buckets),
    /// projected onto the detail row so trajectory rendering never fetches the
    /// whole request body. Absent when the source item carries no numeric
    /// breakdown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_token_breakdown: Option<Value>,
    pub started_at: f64,
    pub completed_at: Option<f64>,
    pub detail: Option<BodyRef>,
    /// Bounded child-agent projection for subagent_run rows.  This keeps the
    /// first trajectory page useful without hydrating the full immutable body.
    #[serde(default)]
    pub subagent: Option<Value>,
    /// Bounded model retry/failure metadata; bodies remain on-demand.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostics: Option<Value>,
    /// Bounded single-line preview of a tool call's arguments. The ledger row
    /// has to show what was called without hydrating the immutable body, the
    /// same reason `summary` rides the row for messages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args_preview: Option<String>,
    /// Bounded single-line preview of a tool result. Command tools answer with
    /// `results[].stdout/stderr` rather than one text blob, so the projection
    /// resolves that shape here instead of each surface re-guessing it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_preview: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct ThreadPlanView {
    pub item_id: String,
    pub revision: i64,
    pub created_seq: i64,
    pub explanation: String,
    pub steps: Vec<ThreadPlanStep>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct ThreadPlanStep {
    pub step: String,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TrajectoryTile {
    pub bucket: i64,
    pub count: i64,
    pub failed: i64,
    pub running: i64,
    pub start: f64,
    pub end: f64,
    /// Per-lane activity totals. Older projections can omit these fields;
    /// consumers must use `count` as a bounded all-activity fallback.
    #[serde(default)]
    pub input_count: i64,
    #[serde(default)]
    pub model_count: i64,
    #[serde(default)]
    pub tool_count: i64,
}

/// One user round in the whole-thread axis.  Coordinates are the durable event
/// ordinal and a wall-clock timestamp, so every surface shares one origin.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct TrajectoryAxisTurn {
    pub round: i64,
    pub seq: i64,
    pub time_ms: f64,
}

/// Full-domain axis description, independent of ledger pagination.  This is
/// the single source of truth for the trajectory ruler: the ledger window can
/// grow, shrink or move without changing the domain, its ticks or its turn
/// markers.  `tiles` in `ThreadViewPage` is a fixed-resolution histogram over
/// `seq_start..seq_end` (512 buckets) and is present at every thread size.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct ThreadViewAxis {
    pub seq_start: i64,
    pub seq_end: i64,
    pub time_start_ms: f64,
    pub time_end_ms: f64,
    pub total_events: i64,
    /// Event ordinals covered by one histogram bucket.
    pub bucket_width: i64,
    pub turns: Vec<TrajectoryAxisTurn>,
    /// False when the backend could not read full-domain bounds; consumers
    /// then keep their local fallback but must not switch coordinate systems.
    #[serde(default)]
    pub complete: bool,
}

/// A bounded timeline independent of the scrollable ledger/body window.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TrajectoryTimelineRow {
    pub created_seq: i64,
    pub kind: String,
    pub status: String,
    pub started_at: f64,
    pub completed_at: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ProcessActivity {
    pub kind: String,
    pub item_id: String,
    pub tool: String,
    pub created_seq: i64,
    #[serde(default)]
    pub model_round: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct QueuedInput {
    pub queue_id: String,
    pub reason: String,
    pub priority: i64,
    /// How many turns of the same dispatch queue are ahead of this one.
    /// Optional because older control records only ever said "queued"; a
    /// missing rank must stay missing instead of reading as "0 ahead".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue_ahead: Option<i64>,
    /// Execution slots this turn waits behind. `wait_ahead` below is what the
    /// bubble states; this is the capacity part of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_ahead: Option<i64>,
    /// User-facing rank: `queue_ahead + active_ahead`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_ahead: Option<i64>,
    /// Parked turns in the dispatch queue, this one included.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue_total: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ThreadExecutionHead {
    pub runtime_status: String,
    #[serde(default)]
    pub status_turn_id: String,
    pub active_turn_id: String,
    pub epoch: i64,
    pub view_seq: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ThreadViewPage {
    pub runtime_status: String,
    #[serde(default)]
    pub status_turn_id: String,
    pub active_turn_id: String,
    pub session_id: String,
    pub epoch: i64,
    pub view_seq: i64,
    pub projection_state: String,
    /// The durable session exists, but the bounded presentation read could
    /// not finish before its deadline. Consumers must keep any already
    /// committed rows and surface this as a degraded view rather than a
    /// session-open failure.
    #[serde(default)]
    pub degraded: bool,
    #[serde(default)]
    pub diagnostic: Option<String>,
    pub thread_empty: Option<bool>,
    pub latest_round: i64,
    pub chat: Vec<ChatViewRow>,
    pub trajectory: Vec<TrajectoryViewRow>,
    pub tiles: Vec<TrajectoryTile>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub timeline: Vec<TrajectoryTimelineRow>,
    #[serde(default)]
    pub timeline_has_more: bool,
    #[serde(default)]
    pub axis: ThreadViewAxis,
    pub tile_level: usize,
    pub next_before: Option<i64>,
    pub has_more: bool,
    /// Exclusive forward cursor for returning through an evicted window.
    #[serde(default)]
    pub next_after: Option<i64>,
    #[serde(default)]
    pub has_newer: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ThreadBodyPage {
    pub body_id: String,
    pub revision: i64,
    pub chunks: Vec<String>,
    pub next_cursor: Option<i64>,
    pub has_more: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ThreadViewChanges {
    pub runtime_status: String,
    #[serde(default)]
    pub status_turn_id: String,
    pub active_turn_id: String,
    pub epoch: i64,
    pub view_seq: i64,
    pub reset_required: bool,
    pub rows: Vec<ChatViewRow>,
}

/// Byte bounded UTF-8 preview, also safe for JSON's worst case escaping.
pub fn preview(text: &str, budget: usize) -> String {
    let mut end = text.len().min(budget);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

/// Extracts the plain text of a stored chat message content value.
///
/// Plain messages store `content` as a string. Multipart messages (for example
/// text plus image attachments) store it as an array of typed parts; for those
/// the text parts are joined with a newline. Returns `None` for shapes that are
/// neither a string nor a recognized multipart array.
pub fn message_content_text(content: &Value) -> Option<String> {
    match content {
        Value::String(text) => Some(text.clone()),
        Value::Array(parts) => {
            if parts.is_empty() || !parts.iter().all(|part| part.get("type").is_some()) {
                return None;
            }
            let text = parts
                .iter()
                .filter(|part| part.get("type").and_then(Value::as_str) == Some("text"))
                .filter_map(|part| part.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join(
                    "
",
                );
            Some(text)
        }
        _ => None,
    }
}

pub fn chunks(text: &str) -> impl Iterator<Item = &str> {
    let mut remaining = text;
    std::iter::from_fn(move || {
        if remaining.is_empty() {
            return None;
        }
        let mut end = remaining.len().min(BODY_CHUNK_BYTES);
        while !remaining.is_char_boundary(end) {
            end -= 1;
        }
        let (chunk, rest) = remaining.split_at(end);
        remaining = rest;
        Some(chunk)
    })
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ThreadSearchHit {
    pub item_id: String,
    pub body: BodyRef,
    pub cursor: i64,
    pub snippet: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ThreadSearchPage {
    pub hits: Vec<ThreadSearchHit>,
    pub has_more: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_content_text_returns_plain_string() {
        let content = serde_json::json!("hello");
        assert_eq!(message_content_text(&content).as_deref(), Some("hello"));
    }

    #[test]
    fn message_content_text_flattens_multipart_text_parts() {
        let content = serde_json::json!([
            {"type": "text", "text": "看看这张图"},
            {"type": "image_url", "image_url": {"url": "data:image/png;base64,AAAA"}},
            {"type": "text", "text": "第二段"}
        ]);
        assert_eq!(
            message_content_text(&content).as_deref(),
            Some(
                "看看这张图
第二段"
            )
        );
    }

    #[test]
    fn message_content_text_returns_empty_for_image_only() {
        let content = serde_json::json!([
            {"type": "image_url", "image_url": {"url": "data:image/png;base64,AAAA"}}
        ]);
        assert_eq!(message_content_text(&content).as_deref(), Some(""));
    }

    #[test]
    fn message_content_text_rejects_unrecognized_shapes() {
        assert!(message_content_text(&serde_json::json!([])).is_none());
        assert!(message_content_text(&serde_json::json!(["a", "b"])).is_none());
        assert!(message_content_text(&serde_json::json!(42)).is_none());
        assert!(message_content_text(&serde_json::json!({"text": "x"})).is_none());
    }

    #[test]
    fn failure_view_reads_the_flat_turn_payload() {
        let payload = serde_json::json!({
            "code": "LLM_UNAVAILABLE",
            "message": "请检查模型配置",
            "status": "failed"
        });
        let failure = ThreadFailureView::from_payload(&payload).expect("failure");
        assert_eq!(failure.code, "LLM_UNAVAILABLE");
        assert_eq!(failure.message, "请检查模型配置");
    }

    #[test]
    fn failure_view_reads_nested_and_reason_shapes() {
        let nested = serde_json::json!({"error": {"code": "INVALID_REQUEST", "message": "拒绝"}});
        assert_eq!(
            ThreadFailureView::from_payload(&nested).map(|failure| failure.message),
            Some("拒绝".into())
        );
        let reason = serde_json::json!({"reason": " 执行失败 "});
        assert_eq!(
            ThreadFailureView::from_payload(&reason).map(|failure| failure.message),
            Some("执行失败".into())
        );
        assert!(ThreadFailureView::from_payload(&serde_json::json!({})).is_none());
    }

    /// The queue rank is a view contract, not an engine detail: a reloaded
    /// thread reads it from the chat row's bounded control. Deserializing the
    /// control into the typed row used to drop everything but queue_id /
    /// reason / priority, so no surface could ever say how many turns are
    /// ahead, and a rank-only change compared equal in the live-row diff.
    #[test]
    fn queued_input_keeps_the_wait_rank_through_the_typed_row() {
        let row: ChatViewRow = serde_json::from_value(serde_json::json!({
            "root_turn_id": "turn-root",
            "user_round": 2,
            "revision": 7,
            "status": "queued",
            "queued_input": {
                "queue_id": "task-a",
                "reason": "capacity",
                "priority": 0,
                "queue_ahead": 1,
                "active_ahead": 1,
                "wait_ahead": 2,
                "queue_total": 2
            },
            "user": {"item_id": "turn-root:user", "content": "second"},
            "assistant": {"item_id": "turn-root:assistant", "content": ""},
            "workflow_count": 0,
            "failed_count": 0,
            "created_time": 1.0,
            "updated_time": 1.0
        }))
        .expect("queued chat row");
        let queued = row.queued_input.clone().expect("queued control");
        assert_eq!(queued.queue_ahead, Some(1));
        assert_eq!(queued.active_ahead, Some(1));
        assert_eq!(queued.wait_ahead, Some(2));
        assert_eq!(queued.queue_total, Some(2));
        let serialized = serde_json::to_value(&row).expect("serialized row");
        assert_eq!(
            serialized["queued_input"]["wait_ahead"],
            serde_json::json!(2)
        );

        // A control record written before the rank existed must stay absent
        // instead of turning into "0 ahead" once it is projected again.
        let legacy: QueuedInput = serde_json::from_value(serde_json::json!({
            "queue_id": "task-a",
            "reason": "wait",
            "priority": 0
        }))
        .expect("legacy queued control");
        assert_eq!(legacy.wait_ahead, None);
        let serialized = serde_json::to_value(&legacy).expect("serialized control");
        assert!(serialized.get("wait_ahead").is_none());
        assert!(serialized.get("queue_total").is_none());
    }
}
