//! Native chat projection for the in-process desktop runtime.
use wunder_desktop::native::NativeWorkflowEntry;

use crate::{
    runtime_phase::Phase, Conversation, DraftRecall, InquiryOption, InquiryQuestion, MainWindow,
    PlanStep, TimelineRow,
};
use serde_json::Value;
use slint::{ComponentHandle, Model, ModelRc, Timer, TimerMode, VecModel};
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::Rc,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use wunder_desktop::native::NativeChatCommand;
use wunder_desktop::{
    NativeChatAttachment, NativeChatEvent, NativeChatInput, NativeDesktop, NativeQueueTurn,
    NativeSession, NativeStream,
};

#[path = "native_chat_commands.rs"]
mod commands;
#[path = "native_chat_observer.rs"]
mod observer;
pub(crate) use observer::project_cloud_history;
pub(crate) use observer::project_history;
#[path = "native_chat_queue.rs"]
pub(crate) mod queue;
use queue::{drain_entry, EntrySignal, ParkedTurn, Recall};
#[path = "native_chat_status.rs"]
mod status;
pub(crate) use status::settled_now;

struct Active {
    stream: NativeStream,
    output: TurnOutput,
    /// Once the pump sees this request's first execution frame, hide its stale
    /// queue-strip row while the engine's queue snapshot catches up.
    client_message_id: String,
}

/// Live turn state. The timeline rows themselves live in `Timeline`; this
/// carries the stream identity plus the statistics row the composer shows.
struct TurnOutput {
    session: String,
    /// Shared with `State::timeline`: the live turn appends to the same model
    /// the history already occupies, so nothing is copied on send or settle.
    timeline: Rc<RefCell<crate::timeline::Timeline>>,
    /// Status phrase shown to the reader. Written only through [`Self::set_state`],
    /// which carries the phase, so no phrase can reach a view unclassified.
    status_text: String,
    /// What the thread is doing, decided by the event that moved it. Views and
    /// the window title read this instead of re-parsing the phrase.
    phase: Phase,
    settlement_failed: bool,
    terminal: bool,
    execution: String,
    round: i64,
    /// Model round whose body block is currently open; a round change starts a
    /// new block instead of appending to the finished one.
    body_round: i64,
    /// Thread-wide user round supplied by the event envelope.
    user_round: i64,
    /// Interaction duration of the running turn, shown in the status line.
    stats_duration: String,
    /// Workflow entries of the running batch, keyed by tool-call id, bounded to
    /// the same entry count the timeline keeps.
    workflow: Vec<NativeWorkflowEntry>,
    /// Live stdout/stderr of the running shell command sessions, keyed by
    /// `command_session_id#command_index`. The runtime streams command output as
    /// `command_session_delta` frames; keeping the accumulated text here lets the
    /// workflow row grow while the command runs instead of only showing the
    /// result once it settles.
    command_output: std::collections::HashMap<String, String>,
    /// Execution-plan checklist (step text, status) published by `plan_update`
    /// events. Session-scoped in spirit, so a new turn resumes the last plan.
    plan_steps: Vec<(String, String)>,
    plan_explanation: String,
    /// A finished compaction within this turn replaced the thread's model
    /// context. The composer paints its gauge red from then on, without
    /// waiting for the next context snapshot.
    compacted: bool,
}

impl TurnOutput {
    fn new(session: String, timeline: Rc<RefCell<crate::timeline::Timeline>>) -> Self {
        Self {
            session,
            timeline,
            status_text: "请求中".into(),
            phase: Phase::Running,
            settlement_failed: false,
            terminal: false,
            execution: String::new(),
            round: 0,
            body_round: -1,
            user_round: 0,
            stats_duration: String::new(),
            workflow: Vec::new(),
            command_output: std::collections::HashMap::new(),
            plan_steps: Vec::new(),
            plan_explanation: String::new(),
            compacted: false,
        }
    }

    fn failed(&self) -> bool {
        self.settlement_failed || self.phase == Phase::Error
    }

    /// How the turn settled. A user stop is its own outcome: the timeline must
    /// not stamp it with the success check or the failure cross.
    fn settle(&self) -> crate::timeline::Settle {
        if self.failed() {
            crate::timeline::Settle::Failed
        } else if self.phase == Phase::Stopped {
            crate::timeline::Settle::Stopped
        } else {
            crate::timeline::Settle::Done
        }
    }

    /// Move the turn to a status. The phase is mandatory: a new phrase cannot
    /// compile without saying what it means, and the debug build rejects a
    /// phrase that the shared table would read differently.
    fn set_state(&mut self, text: impl Into<String>, phase: Phase) {
        self.status_text = text.into();
        self.phase = phase;
        debug_assert_eq!(
            Phase::of(&self.status_text),
            phase,
            "status phrase {:?} disagrees with the declared phase",
            self.status_text
        );
    }

    fn state(&self) -> &str {
        self.status_text.as_str()
    }

    /// Upsert one tool entry and publish it to the timeline. The reducer calls
    /// this instead of touching rows directly, so a tool result can never
    /// create a duplicate entry for the same call id.
    fn upsert_workflow(
        &mut self,
        timeline: &mut crate::timeline::Timeline,
        mut entry: NativeWorkflowEntry,
    ) {
        let projected = if let Some(existing) = self
            .workflow
            .iter_mut()
            .find(|old| !entry.id.is_empty() && old.id == entry.id)
        {
            if entry.preview.is_empty() {
                entry.preview = existing.preview.clone();
            }
            *existing = entry.clone();
            existing.clone()
        } else {
            if self.workflow.len() >= crate::timeline::MAX_LIVE_PROCESS_ROWS {
                self.workflow.remove(0);
            }
            self.workflow.push(entry.clone());
            entry
        };
        // Results are not guaranteed to arrive in call order. Update the row
        // for this invocation id, never the current vector tail.
        timeline.upsert_tool(&projected);
    }

    /// Append one command-output chunk to the bounded tail. `command_session_delta`
    /// frames arrive many times per command, so the buffer keeps only its newest
    /// bytes and the caller borrows that tail when it renders — a long command
    /// no longer copies the whole buffer on every single chunk.
    fn append_command_output(&mut self, key: &str, delta: &str) {
        if !self.command_output.contains_key(key) && self.command_output.len() >= 8 {
            // Finished outputs already live in their workflow row. Keep only
            // a small accumulation set for commands still emitting deltas.
            if let Some(oldest) = self.command_output.keys().next().cloned() {
                self.command_output.remove(&oldest);
            }
        }
        let buffer = self.command_output.entry(key.to_string()).or_default();
        buffer.push_str(delta);
        if buffer.len() > COMMAND_OUTPUT_LIVE_LIMIT {
            let mut start = buffer.len() - COMMAND_OUTPUT_LIVE_LIMIT;
            while start < buffer.len() && !buffer.is_char_boundary(start) {
                start += 1;
            }
            *buffer = buffer.split_off(start);
        }
    }

    /// Borrowed newest-bytes tail of a streaming command; never allocates.
    fn command_output_tail(&self, key: &str) -> &str {
        self.command_output
            .get(key)
            .map(String::as_str)
            .unwrap_or_default()
    }
}

impl std::ops::Deref for Active {
    type Target = TurnOutput;
    fn deref(&self) -> &TurnOutput {
        &self.output
    }
}
impl std::ops::DerefMut for Active {
    fn deref_mut(&mut self) -> &mut TurnOutput {
        &mut self.output
    }
}

/// One option of a published 问询面板 question, carrying the user's tick.
#[derive(Clone, Default)]
struct InquiryOptionState {
    label: String,
    description: String,
    recommended: bool,
    selected: bool,
}

/// One question of the panel. `other` is the free-text row and `no_preference`
/// its shortcut; both live here so paging never loses an answer.
#[derive(Clone, Default)]
struct InquiryQuestionState {
    question: String,
    multiple: bool,
    no_preference: bool,
    other: String,
    options: Vec<InquiryOptionState>,
}

/// The live panel of one thread. The tool bounds a payload at four questions of
/// four options, so the whole panel is small enough to keep verbatim and the UI
/// only ever sees the current page — or every question once expanded, the same
/// toggle the web client's panel carries.
#[derive(Clone, Default)]
struct InquiryState {
    /// Durable turn id of the waiting panel. The answer is admitted as a new
    /// user turn and uses this id only to settle the old waiting turn.
    inquiry_turn_id: String,
    questions: Vec<InquiryQuestionState>,
    page: usize,
    expanded: bool,
}

impl InquiryState {
    fn current_index(&self) -> usize {
        self.page.min(self.questions.len().saturating_sub(1))
    }

    /// A question counts as answered by a tick, the free text or the 无偏好
    /// shortcut. Typing one's own wording is an answer in its own right — the
    /// free-text row is not a note attached to a tick.
    fn is_answered(question: &InquiryQuestionState) -> bool {
        question.no_preference
            || !question.other.trim().is_empty()
            || question.options.iter().any(|option| option.selected)
    }

    /// The panel already *is* a message once one question carries an answer:
    /// this is the web client's composer gate, and it is what lets a user
    /// answer a single question in their own words, skip the rest and send.
    /// The unanswered ones travel as 未作答 (`reply`), never as an empty line.
    fn has_answer(&self) -> bool {
        self.questions.iter().any(Self::is_answered)
    }

    /// Every question answered. Only the guided single-choice flow needs this,
    /// to know that the last pick completes the whole panel.
    fn all_answered(&self) -> bool {
        !self.questions.is_empty() && self.questions.iter().all(Self::is_answered)
    }

    /// Stable client-side identity for one published panel. A late durable
    /// refresh may replay the same pending payload after the answer was sent;
    /// this key lets the native composer suppress that replay without keeping
    /// the full panel alive indefinitely.
    fn consumption_key(&self, session: &str) -> String {
        let mut key = format!("{}:{}", session, self.inquiry_turn_id);
        for question in &self.questions {
            key.push('|');
            key.push_str(&question.question);
            key.push(if question.multiple { 'm' } else { 's' });
            for option in &question.options {
                key.push('|');
                key.push_str(&option.label);
            }
        }
        key
    }

    /// Whether two projections describe the same waiting panel. Identity is the
    /// waiting turn plus the questions it asks — *not* the user's ticks, page
    /// or free text, which belong to this window and must survive a durable
    /// refresh. A different turn id or a different question set is a new panel.
    /// Either side may lack the turn id (a live event and a durable row fill it
    /// from different places), so a missing one falls back to the questions.
    fn same_panel(&self, other: &InquiryState) -> bool {
        let same_turn = self.inquiry_turn_id.is_empty()
            || other.inquiry_turn_id.is_empty()
            || self.inquiry_turn_id == other.inquiry_turn_id;
        same_turn
            && self.questions.len() == other.questions.len()
            && self
                .questions
                .iter()
                .zip(other.questions.iter())
                .all(|(mine, theirs)| {
                    mine.question == theirs.question
                        && mine.multiple == theirs.multiple
                        && mine.options.len() == theirs.options.len()
                        && mine
                            .options
                            .iter()
                            .zip(theirs.options.iter())
                            .all(|(a, b)| a.label == b.label)
                })
    }

    /// Advance the guided single-choice flow. Multiple-choice questions stay
    /// on the current page so the user can finish the combination; the final
    /// completed single-choice answer asks the caller to submit exactly once.
    fn advance_after_answer(&mut self, index: usize) -> bool {
        if self
            .questions
            .get(index)
            .is_some_and(|question| question.multiple)
            || !self.questions.get(index).is_some_and(Self::is_answered)
        {
            return false;
        }
        if index + 1 < self.questions.len() {
            self.page = index + 1;
            self.expanded = false;
            return false;
        }
        self.all_answered()
    }

    fn toggle_option(&mut self, index: usize, option: usize) {
        let Some(question) = self.questions.get_mut(index) else {
            return;
        };
        if option >= question.options.len() {
            return;
        }
        question.no_preference = false;
        if question.multiple {
            question.options[option].selected = !question.options[option].selected;
            return;
        }
        // Single choice: re-picking the active option clears it, so the question
        // can go back to unanswered.
        let next = !question.options[option].selected;
        for candidate in question.options.iter_mut() {
            candidate.selected = false;
        }
        question.options[option].selected = next;
    }

    fn toggle_no_preference(&mut self, index: usize) {
        let Some(question) = self.questions.get_mut(index) else {
            return;
        };
        question.no_preference = !question.no_preference;
        if !question.no_preference {
            return;
        }
        // 无偏好 replaces every other choice of this question, ticks included.
        question.other.clear();
        for option in question.options.iter_mut() {
            option.selected = false;
        }
    }

    /// 使用推荐 ticks every recommended option of the question — the quick
    /// answer the web client's caret menu offers next to 无偏好.
    fn use_recommended(&mut self, index: usize) {
        let Some(question) = self.questions.get_mut(index) else {
            return;
        };
        let recommended: Vec<usize> = question
            .options
            .iter()
            .enumerate()
            .filter_map(|(position, option)| option.recommended.then_some(position))
            .collect();
        if recommended.is_empty() {
            return;
        }
        question.no_preference = false;
        question.other.clear();
        for (position, option) in question.options.iter_mut().enumerate() {
            option.selected = if question.multiple {
                recommended.contains(&position)
            } else {
                position == recommended[0]
            };
        }
    }

    fn move_page(&mut self, delta: i32) {
        let last = self.questions.len().saturating_sub(1) as i32;
        self.page = (self.page as i32 + delta).clamp(0, last).max(0) as usize;
    }

    /// The message the choices turn into: one question line and one answer line
    // each, in the same shape the web client sends.
    fn reply(&self) -> String {
        let total = self.questions.len();
        let mut lines = vec!["【问询面板选择】".to_string()];
        for (index, question) in self.questions.iter().enumerate() {
            lines.push(if total > 1 {
                format!("问题 {}/{total}：{}", index + 1, question.question)
            } else {
                format!("问题：{}", question.question)
            });
            let answer = if question.no_preference {
                "无偏好".to_string()
            } else {
                let mut parts: Vec<String> = question
                    .options
                    .iter()
                    .filter(|option| option.selected)
                    .map(|option| option.label.clone())
                    .collect();
                let other = question.other.trim();
                if !other.is_empty() {
                    parts.push(other.to_string());
                }
                // A panel may go out with questions the user skipped; they say
                // so explicitly instead of printing an empty answer line.
                if parts.is_empty() {
                    "未作答".to_string()
                } else {
                    parts.join("、")
                }
            };
            lines.push(format!("答案：{answer}"));
        }
        lines.join("\n")
    }
}

/// Project a `question_panel` payload into panel state. The tool already
/// normalizes and bounds the payload; `None` means there is nothing to show.
fn inquiry_from_payload(data: &Value) -> Option<InquiryState> {
    // Durable replay carries the panel after its owning turn has been settled.
    // Only pending panels belong in the interactive composer; answered or
    // dismissed history must remain visible in the old bubble without reopening.
    if matches!(
        data.get("status").and_then(Value::as_str),
        Some("answered" | "dismissed" | "completed")
    ) {
        return None;
    }
    let questions: Vec<InquiryQuestionState> = data["questions"]
        .as_array()?
        .iter()
        .filter_map(|entry| {
            let options: Vec<InquiryOptionState> = entry["options"]
                .as_array()?
                .iter()
                .filter_map(|option| {
                    let label = option["label"].as_str()?;
                    Some(InquiryOptionState {
                        label: label.to_string(),
                        description: option["description"]
                            .as_str()
                            .unwrap_or_default()
                            .to_string(),
                        recommended: option["recommended"].as_bool().unwrap_or(false),
                        selected: false,
                    })
                })
                .take(4)
                .collect();
            if options.is_empty() {
                return None;
            }
            Some(InquiryQuestionState {
                question: entry["question"].as_str()?.to_string(),
                multiple: entry["multiple"].as_bool().unwrap_or(false),
                no_preference: false,
                other: String::new(),
                options,
            })
        })
        .take(4)
        .collect();
    (!questions.is_empty()).then_some(InquiryState {
        inquiry_turn_id: String::new(),
        questions,
        page: 0,
        expanded: false,
    })
}

/// One tool call waiting for this window's decision. The engine owns the wait
/// itself; the card only needs the identity and the sentence to render.
#[derive(Clone, Default)]
struct ApprovalState {
    id: String,
    kind: String,
    summary: String,
}

/// A thread can only have a handful of gates open at once (parallel tool calls
/// are bounded). Beyond this the oldest wait is denied so a stuck producer can
/// never grow the card queue without bound.
const MAX_PENDING_APPROVALS: usize = 8;

fn approval_from_payload(data: &Value) -> Option<ApprovalState> {
    let id = data["approval_id"].as_str()?.trim();
    if id.is_empty() {
        return None;
    }
    let summary = data["summary"].as_str().unwrap_or_default().trim();
    Some(ApprovalState {
        id: id.to_string(),
        kind: data["kind"].as_str().unwrap_or_default().to_string(),
        summary: compact_approval_summary(summary),
    })
}

/// The runtime summary already names the tool and its target; cap it so a long
/// shell command cannot push the composer off screen.
fn compact_approval_summary(text: &str) -> String {
    const MAX_CHARS: usize = 320;
    if text.chars().count() <= MAX_CHARS {
        return text.to_string();
    }
    let mut compact: String = text.chars().take(MAX_CHARS).collect();
    compact.push('…');
    compact
}

struct PendingSubmission {
    session: String,
    client_message_id: String,
    cancelled: Arc<AtomicBool>,
}

/// A stop may race the worker's synchronous lease acquisition. Keep the
/// session fenced until both the explicit runtime cancellation and a stream
/// that returned late have settled; otherwise that late stream can cancel a
/// newer request in the same thread.
struct CancellingSubmission {
    session: String,
    client_message_id: String,
    control_settled: bool,
    stream_settled: bool,
}

struct State {
    timer: Timer,
    /// 过程条秒表的定时器：与 33ms 的流泵解耦。流里长时间没有事件（等一次
    /// 长工具调用）时，泵不会自己动，秒表却必须继续走——用户盯着的就是它。
    stopwatch: Timer,
    observation: observer::Observation,
    desktop: Arc<NativeDesktop>,
    active: Option<Active>,
    /// Turns this window still owns but is no longer showing: switching to
    /// another thread hands the foreground reducer here instead of dropping
    /// it. Each entry keeps its own [`Timeline`], so returning to that thread
    /// rebinds the live model and its streaming thought/answer continues from
    /// where it was, rather than being replayed only as durable snapshots
    /// (which land one whole model round at a time).
    background: Vec<Active>,
    /// One idle-thread submission owns its provisional timeline until the
    /// worker returns. Running threads retain their ordinary queue path.
    submitting: Option<PendingSubmission>,
    /// Stop barrier for a submission whose worker or returned stream is still
    /// settling. Unlike `submitting`, this survives navigation away and back.
    cancelling_submission: Option<CancellingSubmission>,
    /// Set by the strip's 插话 on a waiting message: the next send must go to
    /// the engine even though the thread is busy. 插话 is the user overriding
    /// the local hold for one message, not the hold disagreeing with itself.
    force_submit: bool,
    /// A waiting message the user asked to 插话. Its engine row only exists
    /// after the submission lands, so the queue refresh promotes the row it
    /// finds; the deadline stops a promotion that can never happen.
    pending_interject: Option<(String, String, std::time::Instant)>,
    /// One-shot send identity handed over by 插话 on a waiting message.
    ///
    /// The engine row a parked turn creates is keyed by the id its sender
    /// submitted, so the interjection can only find the row it must promote if
    /// the send reuses the id the waiting turn already had. Minting a fresh id
    /// here left the promotion looking for a row no submission ever created —
    /// the message then sat in the engine queue with a「排队中」bubble instead of
    /// jumping to the next action boundary.
    pending_send_id: Option<String>,
    /// Independent low-duty directory reconciliation while another local
    /// process owns one of the visible thread leases.
    lease_refresh_timer: Timer,
    /// History plus the live turn of the thread on screen; this is the model
    /// the window is bound to right now (see [`bind_reducer`]).
    timeline: Rc<RefCell<crate::timeline::Timeline>>,
    /// One reducer per thread this window has shown, keyed by thread id; the
    /// empty key is the thread-less surface (welcome card, cloud view).
    ///
    /// A thread keeps its own rows so a turn that is still streaming survives
    /// navigation: the pump writes into this reducer while the thread is off
    /// screen, and coming back rebinds it instead of rebuilding the transcript
    /// from durable snapshots. Those snapshots arrive one whole model round at
    /// a time, so a thought that is mid-flight is not in them yet — which is
    /// why a return used to show the finished thought glued to the first tool
    /// row.
    reducers: std::collections::HashMap<String, Rc<RefCell<crate::timeline::Timeline>>>,
    /// Bounded least-recently-used order of `reducers`.
    reducer_order: VecDeque<String>,
    history_generation: Arc<AtomicU64>,
    /// Oldest loaded durable user round and the next-page state.
    history_before: Option<i64>,
    history_has_more: bool,
    history_loading_older: bool,
    drafts: std::collections::HashMap<String, String>,
    /// Where the reader left each thread's transcript: `Some(offset)` is a
    /// viewport held away from the tail, `None` a thread left following its
    /// newest row. Keyed by thread id.
    ///
    /// The transcript is one `ScrollView` bound to whichever thread is on
    /// screen, so without this the next thread inherited the previous thread's
    /// offset (and its follow flag), and coming back lost the position the
    /// reader had been holding. Bounded by the visible conversation list.
    transcript_scroll: std::collections::HashMap<String, Option<f32>>,
    recording: Option<Recording>,
    list_inflight: Arc<AtomicBool>,
    /// Only the first successful catalogue load may choose an initial thread.
    /// Ordinary refreshes (including archive completion) must leave the user's
    /// current workspace and empty state untouched.
    initial_auto_open: bool,
    /// Watchdog stamps for the loading flags. A flag wedged past its bound (a
    /// worker that never returned, an event-loop callback that never ran) must
    /// not silently swallow every later click; the stamp lets the new-thread
    /// entry point self-heal a stale flag instead of returning with no feedback.
    creating_since: Option<std::time::Instant>,
    session_loading_since: Option<std::time::Instant>,
    /// Session-scoped plan state (explanation + steps) so the plan card
    /// survives turn boundaries within a thread.
    plans: std::collections::HashMap<String, (String, Vec<(String, String)>)>,
    /// What the dock model currently renders. It travels with the rows: a
    /// signature that outlived them (a reset, a thread switch) would make the
    /// stale check skip the rebuild and leave the dock empty for a plan it had
    /// already shown once.
    plan_view: Option<PlanView>,
    /// Live 问询面板 per thread: the panel outlives the turn that published it,
    /// and an entry is dropped as soon as it is answered or dismissed.
    inquiries: std::collections::HashMap<String, InquiryState>,
    /// Tool approvals per thread, in arrival order. The front of each queue is
    /// the card the window shows; the rest wait for its answer.
    approvals: std::collections::HashMap<String, VecDeque<ApprovalState>>,
    /// Bounded replay fence for answered panels. The map itself is bounded by
    /// the visible conversation list; keep only the most recent keys here.
    consumed_inquiries: std::collections::VecDeque<String>,
    /// Messages this window submitted that the engine has not admitted yet.
    /// They are not a queue: nothing is competing for a slot, the message is
    /// simply waiting for the running turn to end. They live in the composer's
    /// strip and never in the transcript.
    /// Messages this window is holding for a busy thread. They are *not*
    /// submitted: the engine never sees them until the running turn settles,
    /// which is what keeps a second bubble and a「排队中」status out of the
    /// transcript. Keyed by thread so a split pane and the single view can
    /// each hold their own.
    waiting_turns: Vec<queue::WaitingTurn>,
    /// Submissions the engine parked for this window: one bounded subscriber
    /// each, drained on every tick so whichever turn actually started can take
    /// the live slot.
    parked: VecDeque<ParkedTurn>,
    /// Engine queue rows behind the strip projection; the façade bounds the list.
    queue_cache: Vec<NativeQueueTurn>,
    /// Only the latest asynchronous queue read may update the composer strip.
    queue_generation: Arc<AtomicU64>,
    /// Debounce deadline of the next strip refresh, while traffic is running.
    queue_due: Option<Instant>,
    /// ArrowUp/ArrowDown walk state of the composer draft.
    recall: Recall,
    /// Counter behind the per-send `client_message_id`: the only key that ties
    /// an engine queue row back to the parked subscriber this window owns.
    send_seq: u64,
}

thread_local! {
    static CHAT_STATE: RefCell<std::rc::Weak<RefCell<State>>> = RefCell::new(std::rc::Weak::new());
    static SESSION_STATUSES: RefCell<status::StatusProjection> = RefCell::new(status::StatusProjection::default());
    static INITIAL_HISTORY: RefCell<Option<(String, Vec<wunder_desktop::native::NativeChatTurn>, i64, Option<i64>, bool)>> = RefCell::new(None);
    /// The goal elapsed label needs a one-second cadence only while a goal is
    /// actively running.  Keeping this guard on the Slint thread prevents a
    /// durable update from starting a second clock.
    static GOAL_CLOCK_ARMED: Cell<bool> = const { Cell::new(false) };
}

/// Retain one selected-thread snapshot until the passive watcher attaches. The
/// slot is deliberately single-entry and thread-local: it bounds memory and
/// stays on the Slint thread while workers only transfer their result through
/// `upgrade_in_event_loop`.
pub(crate) fn seed_initial_history(
    app: &MainWindow,
    session: &str,
    turns: Vec<wunder_desktop::native::NativeChatTurn>,
    cursor: i64,
    history_before: Option<i64>,
    history_has_more: bool,
) {
    if app.get_active_session_id() != session {
        return;
    }
    INITIAL_HISTORY.with(|slot| {
        *slot.borrow_mut() = Some((
            session.to_string(),
            turns,
            cursor,
            history_before,
            history_has_more,
        ));
    });
}

pub(crate) fn take_initial_history(
    session: &str,
) -> Option<(
    Vec<wunder_desktop::native::NativeChatTurn>,
    i64,
    Option<i64>,
    bool,
)> {
    INITIAL_HISTORY.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.as_ref().is_some_and(|(id, _, _, _, _)| id == session) {
            slot.take()
                .map(|(_, turns, cursor, before, has_more)| (turns, cursor, before, has_more))
        } else {
            None
        }
    })
}

fn clear_initial_history() {
    INITIAL_HISTORY.with(|slot| *slot.borrow_mut() = None);
}

thread_local! {
    /// The reducer currently bound to the window's transcript.
    ///
    /// The timeline callbacks resolve their rows through this cell instead of
    /// `State`: they can fire from inside a `State` borrow, and a second borrow
    /// there aborts the process. Rebinding a thread replaces the cell, so a
    /// bounded introspection callback always reads the rows that are on screen.
    static VISIBLE_TIMELINE: RefCell<Option<Rc<RefCell<crate::timeline::Timeline>>>> =
        const { RefCell::new(None) };
}

fn visible_timeline() -> Option<Rc<RefCell<crate::timeline::Timeline>>> {
    VISIBLE_TIMELINE.with(|slot| slot.borrow().clone())
}

/// Live turns this window keeps draining after the user looked away. Beyond
/// this the oldest subscriber is released; the runtime settles its turn durably
/// either way, so the only cost is that thread's live frames.
const MAX_BACKGROUND_TURNS: usize = 4;

/// Most threads that keep a live reducer. A reducer costs the rows of the pages
/// that thread had loaded, so the pool stays small: the thread on screen plus
/// the ones still streaming, which is one in practice.
const REDUCER_POOL: usize = 4;

/// The rows of `session`, created on first use. Never reuse one thread's
/// reducer for another: the live turn of a thread the user left keeps writing
/// into it, and that is exactly what makes returning lossless.
fn reducer_for(state: &mut State, session: &str) -> Rc<RefCell<crate::timeline::Timeline>> {
    if let Some(reducer) = state.reducers.get(session) {
        return reducer.clone();
    }
    let reducer = Rc::new(RefCell::new(crate::timeline::Timeline::new()));
    reducer
        .borrow_mut()
        .set_markdown_desktop(state.desktop.clone());
    state.reducers.insert(session.to_string(), reducer.clone());
    state.reducer_order.push_back(session.to_string());
    // Evict least-recently-used threads that own no work in flight. A live
    // turn's reducer is never a victim: its rows are the only copy of the
    // frames that have not been committed yet.
    while state.reducers.len() > REDUCER_POOL {
        let victim = state.reducer_order.iter().position(|id| {
            id != session
                && state.active.as_ref().is_none_or(|turn| turn.session != *id)
                && !state.background.iter().any(|turn| turn.session == *id)
        });
        let Some(index) = victim else {
            break;
        };
        let id = state.reducer_order.remove(index);
        if let Some(id) = id {
            state.reducers.remove(&id);
        }
    }
    reducer
}

/// Drop `session`'s reducer. Used when the thread leaves the catalogue or its
/// live turn is demoted: the next open rebuilds it from the durable history.
fn forget_reducer(state: &mut State, session: &str) {
    state.reducers.remove(session);
    state.reducer_order.retain(|id| id != session);
}

/// Point the window's transcript at `session`'s reducer.
///
/// The bound model handle changes with the thread, so every view holding the
/// transcript is re-set here. This is the whole mechanism behind keeping a
/// streaming turn alive: the reducer never lost its thinking row, its fold or
/// its body block, so a return continues the same frames instead of replaying
/// committed rounds.
fn bind_reducer(app: &MainWindow, state: &mut State, session: &str) {
    let reducer = reducer_for(state, session);
    let switched = !Rc::ptr_eq(&state.timeline, &reducer);
    state.timeline = reducer.clone();
    VISIBLE_TIMELINE.with(|slot| *slot.borrow_mut() = Some(reducer.clone()));
    reducer.borrow_mut().set_markdown_root(markdown_root(app));
    let live = reducer.borrow();
    // `needs_publish` answers true exactly once per reducer, so a return to an
    // already-shown thread must re-set the model explicitly.
    if switched || live.needs_publish() {
        app.set_timeline(live.model());
    }
    app.set_turn_marks(live.marks_model());
    live.sync_turn_marks();
}

/// Detach the window from a thread that left the catalogue (archived or
/// deleted). Its transcript, draft, dock and question panel all belong to it,
/// so keeping them on screen made an archived thread look like it was still
/// open. The caller decides where the window lands afterwards.
pub(crate) fn close_visible_thread(app: &MainWindow, session: &str) {
    if session.is_empty() {
        return;
    }
    let desktop = CHAT_STATE.with(|slot| {
        let Some(state) = slot.borrow().upgrade() else {
            return None;
        };
        let mut state = state.borrow_mut();
        state.timer.stop();
        state.stopwatch.stop();
        state.observation.detach();
        state.history_generation.fetch_add(1, Ordering::AcqRel);
        state.history_before = None;
        state.history_has_more = false;
        state.history_loading_older = false;
        state.session_loading_since = None;
        state.parked.clear();
        queue::reset_recall(&mut state.recall);
        // The thread is gone from the catalogue: its reducer, its live turn and
        // a held stream would only keep writing into rows nobody can reach.
        state.background.retain(|turn| turn.session != session);
        if state
            .active
            .as_ref()
            .is_some_and(|turn| turn.session == session)
        {
            state.active = None;
        }
        forget_reducer(&mut state, session);
        // A closed thread's cached plan goes with it: nothing can reopen the
        // thread, so the entry would only outlive the row that owned it.
        state.plans.remove(session);
        // Closing cancels the turn, so its parked gates are denied by the
        // engine; a card left here could only point at a dead wait.
        state.approvals.remove(session);
        if app.get_active_session_id() == session {
            // A closed thread's transcript must go, not stay frozen: the next
            // thread starts from its own reducer, and the empty key owns the
            // thread-less surface this window falls back to.
            state.reducers.insert(
                String::new(),
                Rc::new(RefCell::new(crate::timeline::Timeline::new())),
            );
            state.reducer_order.retain(|id| !id.is_empty());
            state.reducer_order.push_front(String::new());
            bind_reducer(app, &mut state, "");
        }
        // The dock is reset inside the closure because emptying the rows must
        // forget the projection they held, and only `state` knows it.
        reset_activity(app, &mut state);
        Some(state.desktop.clone())
    });
    app.set_active_session_id("".into());
    app.set_draft("".into());
    app.set_session_loading(false);
    app.set_busy(false);
    app.set_stopping(false);
    app.set_goal_visible(false);
    app.set_goal_active(false);
    app.set_inquiry_visible(false);
    app.set_approval_visible(false);
    app.set_queue_turns(ModelRc::default());
    app.set_queue_overflow(0);
    app.set_pending_attachments(ModelRc::default());
    // Release the open lease through the idle-aware reaper rather than an
    // eager close: another surface may still be draining this thread.
    if let Some(desktop) = desktop {
        desktop.defer_close_session(session, Duration::from_secs(2));
    }
}

/// Hand the existing timeline to a remote data source. Local execution keeps
/// running durably after its foreground subscription is released.
pub(crate) fn prepare_external_timeline(app: &MainWindow) {
    CHAT_STATE.with(|slot| {
        let Some(state) = slot.borrow().upgrade() else {
            return;
        };
        let mut state = state.borrow_mut();
        state.timer.stop();
        state.stopwatch.stop();
        state.lease_refresh_timer.stop();
        // A cloud page takes over the transcript: park the local thread's
        // viewport here, before this surface replaces its rows and its offset.
        let leaving = app.get_active_session_id().to_string();
        remember_transcript_scroll(app, &mut state, &leaving);
        // The local turn loses its stream here: a cloud page is a different
        // surface, and a reducer with a frozen running row would claim the
        // thread is still streaming when it is next opened. Dropping the
        // stream never cancels the run — the runtime settles it durably.
        if let Some(turn) = state.active.take() {
            forget_reducer(&mut state, &turn.session);
        }
        state.background.clear();
        // A local submission may still be acquiring its lease while cloud
        // navigation changes the visible page. Retain it (and any stop
        // barrier) so returning to its thread cannot start a second request
        // before the late worker has settled.
        state.parked.clear();
        state.observation.detach();
        state.history_generation.fetch_add(1, Ordering::AcqRel);
        state.history_before = None;
        state.history_has_more = false;
        state.history_loading_older = false;
        // The cloud rows own the thread-less reducer; a local thread's rows
        // must never appear under the cloud page.
        state.reducers.insert(
            String::new(),
            Rc::new(RefCell::new(crate::timeline::Timeline::new())),
        );
        state.reducer_order.retain(|id| !id.is_empty());
        state.reducer_order.push_front(String::new());
        bind_reducer(app, &mut state, "");
        let local_id = app.get_active_session_id().to_string();
        crate::chat_split::release_live(app, &local_id);
        if !local_id.is_empty() {
            // Dropping the local stream denies whatever gate is still parked;
            // keeping the card would leave an answer that can no longer land.
            state.approvals.remove(&local_id);
            if state.drafts.len() >= 100 {
                state.drafts.clear();
            }
            // Release navigation ownership through the idle-aware reaper. A
            // local run may continue after the cloud view takes focus; closing
            // its lease eagerly recreates the same self-conflict on return.
            let desktop = state.desktop.clone();
            let released_id = local_id.clone();
            desktop.defer_close_session(&released_id, Duration::from_secs(2));
            state.drafts.insert(local_id, app.get_draft().to_string());
            app.set_active_session_id("".into());
        }
        app.set_draft("".into());
        app.set_session_loading(false);
        app.set_busy(false);
        app.set_stopping(false);
        app.set_goal_visible(false);
        app.set_goal_active(false);
        app.set_inquiry_visible(false);
        app.set_approval_visible(false);
        app.set_queue_turns(ModelRc::default());
        app.set_queue_overflow(0);
        app.set_pending_attachments(ModelRc::default());
        reset_activity(app, &mut state);
    });
}

/// Incrementally update the shared timeline by stable row id. Frozen cloud
/// rows keep their models, fold state and layout when only the tail changes.
pub(crate) fn replace_external_timeline(app: &MainWindow, mut rows: Vec<TimelineRow>, reset: bool) {
    CHAT_STATE.with(|slot| {
        let Some(state) = slot.borrow().upgrade() else {
            return;
        };
        let timeline = state.borrow().timeline.clone();
        let mut timeline = timeline.borrow_mut();
        if reset {
            timeline.clear();
            timeline.set_history(rows);
        } else {
            let model = timeline.model();
            if let Some(previous) = model.as_any().downcast_ref::<VecModel<TimelineRow>>() {
                crate::timeline_text::restore_folds(&mut rows, previous);
            }
            crate::timeline_text::sync_reasoning_tails(&rows);
            let topology_changed = model
                .iter()
                .map(|row| row.id)
                .ne(rows.iter().map(|row| row.id.clone()));
            if topology_changed {
                timeline.set_history(rows);
                publish_timeline(app, &timeline);
                return;
            }
            for (index, mut row) in rows.into_iter().enumerate() {
                if let Some(old) = model.row_data(index) {
                    row.payload = index as i32;
                    if old.text == row.text && old.status_kind == row.status_kind {
                        row.blocks = old.blocks;
                    }
                    let stats_equal = old.stats.iter().eq(row.stats.iter());
                    if old.text == row.text
                        && old.summary == row.summary
                        && old.detail == row.detail
                        && old.visible == row.visible
                        && old.status_kind == row.status_kind
                        && stats_equal
                    {
                        continue;
                    }
                }
                model.set_row_data(index, row);
            }
        }
        publish_timeline(app, &timeline);
        if reset {
            // A cloud page owns the transcript while it is on screen: start it
            // at its own tail instead of inheriting the local thread's offset.
            restore_transcript_scroll(app, &state.borrow(), "");
        }
    });
}

struct Recording {
    stop: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<Result<crate::audio_recording::RecordedAudio, String>>>,
    generation: u64,
    session: String,
    started: Instant,
}

impl Drop for Recording {
    fn drop(&mut self) {
        // Dropping the window must release the microphone promptly even when
        // the user did not press Stop first. The worker observes this flag and
        // closes its native capture handle before exiting.
        self.stop.store(true, Ordering::Release);
    }
}

pub fn install(app: &MainWindow, desktop: Arc<NativeDesktop>) {
    // This window renders the approval card, so gated tool calls must wait for
    // its answer instead of being denied outright.
    desktop.enable_tool_approvals();
    app.set_connected(true);
    app.set_status("正在加载内嵌运行时…".into());
    // `MainWindow` deliberately starts in a loading state so its first native
    // frame cannot expose preview fixtures. This installer is also used by
    // isolated native checks, which bypass `native_runtime::install`; clear
    // that bootstrap gate before the first real refresh below.
    app.set_chat_loading(false);
    // The dock ships with slint-viewer demo values; a real runtime clears them
    // once and lets the turn flush (or the selection reset) drive it after.
    clear_activity_view(app);
    app.set_conversations(ModelRc::default());
    app.set_agents(ModelRc::default());
    app.set_tools(ModelRc::default());
    app.set_models(ModelRc::default());
    let desktop_preview = desktop.clone();
    let state = Rc::new(RefCell::new(State {
        timer: Timer::default(),
        stopwatch: Timer::default(),
        observation: observer::Observation::default(),
        desktop,
        active: None,
        background: Vec::new(),
        submitting: None,
        cancelling_submission: None,
        lease_refresh_timer: Timer::default(),
        timeline: Rc::new(RefCell::new(crate::timeline::Timeline::new())),
        reducers: std::collections::HashMap::new(),
        reducer_order: VecDeque::new(),
        history_generation: Arc::new(AtomicU64::new(0)),
        history_before: None,
        history_has_more: false,
        history_loading_older: false,
        drafts: std::collections::HashMap::new(),
        transcript_scroll: std::collections::HashMap::new(),
        recording: None,
        list_inflight: Arc::new(AtomicBool::new(false)),
        initial_auto_open: true,
        creating_since: None,
        session_loading_since: None,
        plans: std::collections::HashMap::new(),
        plan_view: None,
        inquiries: std::collections::HashMap::new(),
        approvals: std::collections::HashMap::new(),
        consumed_inquiries: std::collections::VecDeque::new(),
        parked: VecDeque::new(),
        waiting_turns: Vec::new(),
        queue_cache: Vec::new(),
        queue_generation: Arc::new(AtomicU64::new(0)),
        queue_due: None,
        recall: Recall::default(),
        send_seq: 0,
        force_submit: false,
        pending_interject: None,
        pending_send_id: None,
    }));
    observer::install(app, state.clone());
    crate::chat_split::install(app, desktop_preview.clone());
    CHAT_STATE.with(|slot| *slot.borrow_mut() = Rc::downgrade(&state));
    {
        // Register the thread-less reducer as the one the window starts on.
        let mut st = state.borrow_mut();
        let blank = st.timeline.clone();
        st.reducers.insert(String::new(), blank);
        st.reducer_order.push_back(String::new());
        st.timeline
            .borrow_mut()
            .set_markdown_desktop(st.desktop.clone());
        st.timeline
            .borrow_mut()
            .set_markdown_root(markdown_root(app));
    }
    VISIBLE_TIMELINE.with(|slot| *slot.borrow_mut() = Some(state.borrow().timeline.clone()));
    bind_refresh(app, state.clone());
    bind_selection(app, state.clone());
    bind_history_paging(app, state.clone());
    bind_new_thread(app, state.clone());
    bind_fork_thread(app, state.clone());
    bind_send(app, state.clone());
    let launch_weak = app.as_weak();
    let launch_desktop = state.borrow().desktop.clone();
    app.on_launch_cli(move || {
        if let Some(app) = launch_weak.upgrade() {
            let workspace = app.get_active_workspace_root().to_string();
            if let Err(message) = launch_desktop.launch_cli(&workspace) {
                app.set_status(message.into());
            }
        }
    });
    bind_thread_model(app, state.clone());
    crate::context_window::install(app, state.borrow().desktop.clone());
    bind_attachments(app);
    bind_voice_recording(app, state.clone());
    bind_stop(app, state.clone());
    bind_goal(app, state.clone());
    bind_activity(app);
    bind_inquiry(app, state.clone());
    bind_approval(app, state.clone());
    bind_queue(app, state.clone());
    start_goal_clock(app.as_weak());
    crate::thread_trajectory::install(app, desktop_preview.clone());
    crate::subagent_detail::install(app, desktop_preview.clone());
    crate::workspace_files::install(app, desktop_preview.clone());
    crate::navigation_ui::install(app, desktop_preview.clone());
    crate::workspace_ui::install(app, desktop_preview.clone());
    bind_timeline(app, desktop_preview.clone());
    crate::chat_process::install(app, desktop_preview.clone());
    {
        let timeline = state.borrow().timeline.clone();
        let live = timeline.borrow();
        if live.needs_publish() {
            app.set_timeline(live.model());
            app.set_turn_marks(live.marks_model());
        }
    }
    let weak = app.as_weak();
    app.on_open_prompt_preview(move || {
        let Some(app) = weak.upgrade() else { return };
        app.set_prompt_preview_open(true);
        app.set_prompt_preview_loading(true);
        app.set_prompt_preview("".into());
        let cloud = app.get_cloud_chat_active();
        let session = if cloud {
            crate::cloud_threads::selected_id(&app)
        } else {
            app.get_active_session_id().to_string()
        };
        let agent = app.get_active_agent_id().to_string();
        let weak = app.as_weak();
        let desktop = desktop_preview.clone();
        std::thread::spawn(move || {
            let result = if cloud {
                desktop.cloud_thread_system_prompt(&session)
            } else {
                desktop.preview_thread_system_prompt(Some(&session), Some(&agent))
            };
            let _ = weak.upgrade_in_event_loop(move |app| {
                app.set_prompt_preview_loading(false);
                let current = if cloud {
                    crate::cloud_threads::selected_id(&app)
                } else {
                    app.get_active_session_id().to_string()
                };
                if app.get_cloud_chat_active() != cloud || current != session {
                    app.set_prompt_preview_open(false);
                    return;
                }
                match result {
                    Ok(prompt) => app.set_prompt_preview(prompt.into()),
                    Err(error) => {
                        app.set_prompt_preview("".into());
                        crate::native_pages::show_error(
                            &app,
                            format!("系统提示词预览失败：{error}"),
                        );
                    }
                }
            });
        });
    });
    app.invoke_refresh_chat();
}

/// Timeline callbacks: fold toggles patch the model in place, a detail cell
/// routes resource opens back to the native layer, and the block actions save or
/// copy the answer text the row already carries.
///
/// These resolve the bound reducer through [`VISIBLE_TIMELINE`] instead of
/// reaching through `State`: the sidebar and pet projection invoke them from
/// inside a `State` borrow, and a second borrow of `State` there aborts the
/// process. Every thread has its own reducer, so pinning one handle here would
/// also patch a thread that is no longer on screen.
fn bind_timeline(app: &MainWindow, desktop: Arc<NativeDesktop>) {
    if let Some(timeline) = visible_timeline() {
        timeline.borrow_mut().set_markdown_desktop(desktop.clone());
        timeline.borrow_mut().set_markdown_root(markdown_root(app));
    }
    app.on_timeline_toggle(move |payload| {
        // A fold patches only the rows it owns, so the click never re-runs the
        // reducer or rebuilds the list.
        if let Some(timeline) = visible_timeline() {
            timeline.borrow().toggle(payload);
        }
    });
    let weak = app.as_weak();
    app.on_timeline_open(move |resource| {
        let Some(app) = weak.upgrade() else { return };
        let resource = resource.to_string();
        if resource.is_empty() {
            return;
        }
        app.invoke_open_file_native(resource.into());
    });
    let open_desktop = desktop;
    let weak = app.as_weak();
    app.on_open_file_native(move |resource| {
        let Some(app) = weak.upgrade() else { return };
        let resource = resource.to_string();
        if resource.trim().is_empty() {
            return;
        }
        // A bubble can still be showing the composer's own `data:` URL — the
        // screenshot echo lives there until the durable turn publishes its
        // stored path, and a parked or failed send never gets that far. Copying
        // it to the clipboard (the external-link path below) pasted megabytes
        // of base64, so the inline bytes are materialised and opened instead.
        if resource.trim_start().starts_with("data:") {
            let inline = resource.trim().to_string();
            let desktop = open_desktop.clone();
            let weak = app.as_weak();
            std::thread::spawn(move || {
                let result = desktop.open_inline_resource(&inline);
                let _ = weak.upgrade_in_event_loop(move |app| match result {
                    Ok(()) => app.set_status("已打开附件".into()),
                    Err(error) => app.set_status(format!("无法打开附件：{}", error).into()),
                });
            });
            return;
        }
        // Markdown links are clickable, but the desktop shell has no browser
        // bridge: hand the target over through the clipboard and say so, which
        // is more useful than failing with "not a workspace file".
        if is_external_link(&resource) {
            app.invoke_copy_raw(resource.into());
            app.set_status("链接已复制到剪贴板".into());
            return;
        }
        // `open_chat_resource` resolves a click exactly like the picture loader
        // that painted the row: chat attachments, a local absolute path on the
        // single-root forms, then the workspace. The plain workspace resolver
        // left every absolute card path unopenable while its pixels rendered.
        let root = markdown_root(&app);
        let name = resource
            .split(['?', '#'])
            .next()
            .and_then(|path| path.rsplit(['/', '\\']).next())
            .filter(|name| !name.is_empty())
            .unwrap_or(&resource)
            .to_string();
        let desktop = open_desktop.clone();
        let weak = app.as_weak();
        std::thread::spawn(move || {
            let result = desktop.open_chat_resource(&root, &resource);
            let _ = weak.upgrade_in_event_loop(move |app| match result {
                Ok(()) => app.set_status(format!("已打开 {name}").into()),
                Err(error) => app.set_status(format!("无法打开 {error}").into()),
            });
        });
    });
    // Bounded introspection for the native smoke checks and the companion
    // bubble: both need the active thread's tail without reading every row.
    app.on_timeline_counts(move || {
        let Some(timeline) = visible_timeline() else {
            return crate::TimelineCounts::default();
        };
        let live = timeline.borrow();
        crate::TimelineCounts {
            rows: live.row_count() as i32,
            answers: live.answer_count() as i32,
        }
    });
    app.on_timeline_last_answer(move || {
        visible_timeline()
            .map(|timeline| timeline.borrow().last_answer().into())
            .unwrap_or_default()
    });
}

/// Whether a Markdown target is a remote reference rather than a workspace
/// path. `mailto:` and friends count: none of them can resolve locally.
fn is_external_link(resource: &str) -> bool {
    let trimmed = resource.trim_start();
    trimmed.starts_with("//")
        || trimmed.split_once(':').is_some_and(|(scheme, _)| {
            // At least two characters, so a Windows drive letter (`C:`) stays a
            // path; the rest is the RFC 3986 scheme grammar.
            scheme.len() >= 2
                && scheme.starts_with(|ch: char| ch.is_ascii_alphabetic())
                && scheme
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '+' | '-' | '.'))
                && !scheme.eq_ignore_ascii_case("file")
        })
}

/// Resolve the folder used for Markdown resources in the focused thread.
/// Workspace selection follows the thread; settings provide the default root
/// before a workspace has been selected or when the focused thread is local
/// but unassigned.
pub(crate) fn markdown_root(app: &MainWindow) -> String {
    let active = app.get_active_workspace_root().to_string();
    if active.trim().is_empty() {
        app.get_workspace_root().to_string()
    } else {
        active
    }
}

/// One projection point for every timeline publish: the row model and the
/// turn-ruler marks always move together, so the ruler can never drift from
/// the visible rows.
pub(crate) fn publish_timeline(app: &MainWindow, live: &crate::timeline::Timeline) {
    publish_timeline_with_follow(app, live, true);
}

/// Publish a durable refresh without treating it as new streamed output. A
/// history patch may briefly change nested process heights while Slint lays out
/// the page; asking the viewport to follow each such intermediate height was
/// what made the reader jump to the top and then return to the answer tail.
pub(crate) fn publish_timeline_passive(app: &MainWindow, live: &crate::timeline::Timeline) {
    publish_timeline_with_follow(app, live, false);
}

fn publish_timeline_with_follow(
    app: &MainWindow,
    live: &crate::timeline::Timeline,
    follow_output: bool,
) {
    if live.needs_publish() {
        app.set_timeline(live.model());
        app.set_turn_marks(live.marks_model());
    }
    live.sync_turn_marks();
    // One monotonic view revision covers live frames and durable history
    // refreshes alike. TimelineView uses it to schedule a bounded follow-tail
    // correction instead of polling content-y forever.
    if follow_output {
        crate::chat_split::sync_live(app, app.get_active_session_id().as_str(), live.model());
        app.set_stream_updates(app.get_stream_updates().wrapping_add(1));
    }
}

/// Publish one frame of `session`'s reducer.
///
/// A thread the user left keeps streaming: its rows must advance so a return
/// shows the frame that is current then, but the window itself stays on the
/// thread on screen. Only the bound reducer may claim the transcript model or
/// bump the follow-tail revision, otherwise the background frames would drag
/// the reader into another thread's rows.
fn publish_live_frame(app: &MainWindow, session: &str, live: &crate::timeline::Timeline) {
    let visible = app.get_active_session_id() == session;
    if visible && live.needs_publish() {
        app.set_timeline(live.model());
        app.set_turn_marks(live.marks_model());
    }
    live.sync_turn_marks();
    if !visible {
        return;
    }
    crate::chat_split::sync_live(app, session, live.model());
    app.set_stream_updates(app.get_stream_updates().wrapping_add(1));
}

/// Record the viewport the reader is holding in `session` before the window
/// binds another thread. The transcript is a single viewport for whichever
/// thread is on screen, so without this the next thread opened at the previous
/// thread's offset and inherited its follow flag.
fn remember_transcript_scroll(app: &MainWindow, state: &mut State, session: &str) {
    // The empty key is the cloud surface, which opens its own page at the tail.
    if session.is_empty() {
        return;
    }
    // With the window split the single transcript is hidden and its offset is
    // not what the reader is looking at; panes keep their own scroll state.
    if app.get_split_count() != 1 {
        return;
    }
    let memo = if app.get_follow_output() {
        None
    } else {
        Some(app.get_scroll_y())
    };
    state.transcript_scroll.insert(session.to_string(), memo);
    if state.transcript_scroll.len() >= 100 {
        let visible: Vec<String> = app
            .get_conversations()
            .iter()
            .map(|row| row.id.to_string())
            .collect();
        state
            .transcript_scroll
            .retain(|key, _| visible.iter().any(|id| id == key));
    }
}

/// Hand the viewport the position `session` was left at, or its tail when the
/// thread was left following its newest row. Called once per open, after the
/// thread's rows reach the model; the view settles the offset over the next
/// few frames because Slint has not laid those rows out yet.
fn restore_transcript_scroll(app: &MainWindow, state: &State, session: &str) {
    match state.transcript_scroll.get(session).copied().flatten() {
        Some(offset) => {
            app.set_timeline_scroll_tail(false);
            app.set_timeline_scroll_y(offset);
        }
        None => app.set_timeline_scroll_tail(true),
    }
    // The revision is the trigger: two threads can hold the same offset, and a
    // value that does not change would otherwise look like "nothing to do".
    let revision = app.get_timeline_scroll_restore().wrapping_add(1);
    app.set_timeline_scroll_restore(revision);
}

/// Whether this window owns the live tail of `session`. A parked send and an
/// in-flight lease acquisition count too: both may already show a provisional
/// bubble keyed by the client request id.
///
/// The live turn of *another* thread does not count: that reducer is not on
/// screen, so the durable projection of this session is free to replace its
/// rows.
fn foreground_live(state: &State, session: &str) -> bool {
    state
        .active
        .as_ref()
        .is_some_and(|turn| turn.session == session)
        || state.parked.iter().any(|entry| entry.session == session)
        || state
            .submitting
            .as_ref()
            .is_some_and(|pending| pending.session == session)
}

/// What the dock's step model currently renders: the thread it belongs to and
/// the change key of its content. Same thread + same key means the rows in the
/// slint model are already the ones a publish would write.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PlanView {
    session: String,
    sig: String,
}

/// Whether the dock model must be rebuilt. Empty content keys to `""`, so the
/// thread identity is half of the answer: two threads may publish the same
/// plan, and one plan may be republished after the model was emptied.
fn plan_view_stale(view: Option<&PlanView>, session: &str, sig: &str) -> bool {
    match view {
        None => true,
        Some(view) => view.session != session || view.sig != sig,
    }
}

/// Keep a thread's plan cache in step with its live turn.
///
/// The cache is session data, not view state: it is what seeds the next turn of
/// the same thread. Writing it only for the turn on screen left a thread that
/// streamed in the background without a cache entry, so a message queued there
/// started its successor turn with an empty plan and the dock lost the
/// checklist it had been showing.
///
/// A thread with no plan of its own never gains an empty one, and an explicit
/// empty plan is kept, so the cache always mirrors what the tool last published.
/// Returns whether the cache moved.
fn sync_plan_cache(
    plans: &mut std::collections::HashMap<String, (String, Vec<(String, String)>)>,
    session: &str,
    explanation: &str,
    steps: &[(String, String)],
) -> bool {
    match plans.get(session) {
        Some(cached) if cached.0 == explanation && cached.1 == steps => false,
        // No plan yet and none published: inventing an empty entry would
        // shadow whatever this thread published in an earlier turn.
        None if steps.is_empty() && explanation.is_empty() => false,
        _ => {
            plans.insert(
                session.to_string(),
                (explanation.to_string(), steps.to_vec()),
            );
            true
        }
    }
}

/// Reset the status-dock attributes for a thread without a live plan. The
/// slint-viewer demo values (and any previous thread's state) must never leak
/// into the view of an idle session.
///
/// Takes the state because emptying the rows must also forget the projection
/// they held: a signature that outlived them would make the next publish of
/// that same plan look "already on screen" and leave the dock hidden until the
/// plan's text changed.
fn reset_activity(app: &MainWindow, state: &mut State) {
    state.plan_view = None;
    clear_activity_view(app);
}

/// The view half of [`reset_activity`], for the one call that runs before a
/// [`State`] exists (window install, where nothing was projected yet).
fn clear_activity_view(app: &MainWindow) {
    app.set_activity_running(false);
    app.set_activity_steps_done(0);
    app.set_activity_steps_total(0);
    app.set_activity_plan_explanation("".into());
    app.set_activity_plan_current("".into());
    app.set_activity_plan_position(0);
    app.set_activity_plan_steps(ModelRc::default());
    app.set_activity_plan_complete(false);
    app.set_activity_plan_expanded(false);
}

/// Change key of the plan projection: a streaming flush runs per frame, so
/// the slint plan model is rebuilt only when the explanation, step texts or
/// statuses actually moved.
fn plan_signature(explanation: &str, steps: &[(String, String)]) -> String {
    if steps.is_empty() {
        return String::new();
    }
    let mut sig = String::with_capacity(24 + steps.len() * 24);
    sig.push_str(explanation);
    for (step, status) in steps {
        sig.push('\u{1}');
        sig.push_str(status);
        sig.push(':');
        sig.push_str(step);
    }
    sig
}

/// Whether every step of the published plan is done. The capsule uses this to
/// check off and stop moving: a finished plan must not start spinning again
/// just because the user asked the next question.
fn plan_all_done(steps: &[(String, String)]) -> bool {
    !steps.is_empty() && steps.iter().all(|(_, status)| status == "completed")
}

/// The step the capsule names: the running one, else the first unfinished one;
/// `(empty, 0)` once every step is done (the counter then reads done/total).
fn plan_current(steps: &[(String, String)]) -> (String, i32) {
    let index = steps
        .iter()
        .position(|(_, status)| status == "in_progress")
        .or_else(|| steps.iter().position(|(_, status)| status != "completed"));
    match index {
        Some(index) => (steps[index].0.clone(), index as i32 + 1),
        None => (String::new(), 0),
    }
}

/// Publish the status-dock projection from the live turn: the plan capsule and
/// its checklist. Returns the view it just published so the caller records what
/// the model holds without recomputing the key.
fn publish_activity(app: &MainWindow, active: &TurnOutput, view: Option<&PlanView>) -> PlanView {
    // The spinner follows the phase: every live phase keeps it turning, and a
    // settled one stops it. Plan data stays for the next turn.
    app.set_activity_running(active.phase.live());
    let total = active.plan_steps.len() as i32;
    let done = active
        .plan_steps
        .iter()
        .filter(|(_, status)| status == "completed")
        .count() as i32;
    app.set_activity_steps_done(done);
    app.set_activity_steps_total(total);
    app.set_activity_plan_complete(plan_all_done(&active.plan_steps));
    app.set_activity_plan_explanation(active.plan_explanation.as_str().into());
    let (current, position) = plan_current(&active.plan_steps);
    app.set_activity_plan_current(current.into());
    app.set_activity_plan_position(position);
    // A plan that went away must also fold the card back in, the way the web
    // client resets its popover when the plan disappears.
    if total == 0 {
        app.set_activity_plan_expanded(false);
    }
    let sig = plan_signature(&active.plan_explanation, &active.plan_steps);
    if plan_view_stale(view, &active.session, &sig) {
        let rows: Vec<PlanStep> = active
            .plan_steps
            .iter()
            .map(|(step, status)| PlanStep {
                step: step.as_str().into(),
                status: status.as_str().into(),
            })
            .collect();
        app.set_activity_plan_steps(ModelRc::new(VecModel::from(rows)));
    }
    PlanView {
        session: active.session.clone(),
        sig,
    }
}

/// Project a thread's cached plan into the dock while no turn is live, so a
/// thread switch (or a reopened thread) still shows the plan it last published,
/// exactly like the web client's composer dock.
fn publish_idle_plan(app: &MainWindow, state: &mut State, session: &str) {
    let Some((explanation, steps)) = state.plans.get(session).cloned() else {
        reset_activity(app, state);
        return;
    };
    app.set_activity_running(false);
    let total = steps.len() as i32;
    let done = steps
        .iter()
        .filter(|(_, status)| status == "completed")
        .count() as i32;
    app.set_activity_steps_done(done);
    app.set_activity_steps_total(total);
    app.set_activity_plan_complete(plan_all_done(&steps));
    app.set_activity_plan_explanation(explanation.as_str().into());
    let (current, position) = plan_current(&steps);
    app.set_activity_plan_current(current.into());
    app.set_activity_plan_position(position);
    let sig = plan_signature(&explanation, &steps);
    if plan_view_stale(state.plan_view.as_ref(), session, &sig) {
        let rows: Vec<PlanStep> = steps
            .iter()
            .map(|(step, status)| PlanStep {
                step: step.as_str().into(),
                status: status.as_str().into(),
            })
            .collect();
        app.set_activity_plan_steps(ModelRc::new(VecModel::from(rows)));
    }
    state.plan_view = Some(PlanView {
        session: session.to_string(),
        sig,
    });
}

/// The pending 问询面板 one thread's durable turns still wait on. The waiting
/// execution row identity travels inside the panel payload; the round root is a
/// different row once goal rounds continue the turn, and settling needs the
/// waiting row itself. A panel the user already answered in this process stays
/// suppressed by its consumption key.
fn durable_inquiry(
    session: &str,
    turns: &[wunder_desktop::NativeChatTurn],
    consumed: &VecDeque<String>,
) -> Option<InquiryState> {
    let panel = turns
        .iter()
        .rev()
        .find_map(|turn| turn.question_panel.as_ref())?;
    let mut inquiry = inquiry_from_payload(panel)?;
    inquiry.inquiry_turn_id = panel
        .get("turn_id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let key = inquiry.consumption_key(session);
    if !key.is_empty() && consumed.iter().any(|item| item == &key) {
        return None;
    }
    Some(inquiry)
}

/// Restore a reopened thread's interactive metadata from its durable rows: the
/// last published plan feeds the dock cache and a still-pending 问询面板 comes
/// back as the card above the composer. The observer calls this once per open,
/// right after it seeds the compact history.
fn restore_thread_extras(
    app: &MainWindow,
    state: &mut State,
    session: &str,
    turns: &[wunder_desktop::NativeChatTurn],
) {
    if let Some(plan) = turns.iter().rev().find_map(|turn| turn.plan.clone()) {
        state.plans.insert(
            session.to_string(),
            (
                plan.explanation,
                plan.steps
                    .into_iter()
                    .map(|step| (step.step, step.status))
                    .collect(),
            ),
        );
    }
    match durable_inquiry(session, turns, &state.consumed_inquiries) {
        Some(inquiry) => {
            state.inquiries.insert(session.to_string(), inquiry);
        }
        None => {
            state.inquiries.remove(session);
        }
    }
    publish_idle_plan(app, state, session);
    publish_inquiry(app, session, state);
    publish_approval(app, session, state);
}

fn bind_activity(app: &MainWindow) {
    let weak = app.as_weak();
    app.on_activity_plan_dismiss(move || {
        let Some(app) = weak.upgrade() else { return };
        // Closing the checklist card is a view action: it folds the popover
        // back into the capsule and leaves the plan itself published, exactly
        // like the web client's dock. The plan only goes away when the 计划
        //面板 publishes an empty one.
        app.set_activity_plan_expanded(false);
    });
}

/// Publish one thread's 问询面板: the card is a pure projection of the visible
/// rows (the current page, or every question once expanded), and an absent
/// panel always means "hidden".
fn publish_inquiry(app: &MainWindow, session: &str, state: &State) {
    app.set_title_inquiry_count(state.inquiries.len() as i32);
    let Some(panel) = state
        .inquiries
        .get(session)
        .filter(|panel| !panel.questions.is_empty())
    else {
        app.set_inquiry_visible(false);
        app.set_inquiry_ready(false);
        app.set_inquiry_session(session.into());
        return;
    };
    let rows: Vec<InquiryQuestion> = if panel.expanded {
        panel
            .questions
            .iter()
            .enumerate()
            .map(|(index, question)| inquiry_row(index, question))
            .collect()
    } else {
        let index = panel.current_index();
        vec![inquiry_row(index, &panel.questions[index])]
    };
    app.set_inquiry_visible(true);
    app.set_inquiry_session(session.into());
    app.set_inquiry_page(panel.current_index() as i32);
    app.set_inquiry_total(panel.questions.len() as i32);
    app.set_inquiry_expanded(panel.expanded);
    app.set_inquiry_ready(panel.has_answer());
    app.set_inquiry_questions(ModelRc::new(VecModel::from(rows)));
}

/// Publish the current thread's oldest pending gate. Like the inquiry card,
/// an absent queue always means "hidden"; the thread id guards against a card
/// outliving the selection it belonged to.
fn publish_approval(app: &MainWindow, session: &str, state: &State) {
    let queue = state.approvals.get(session);
    let Some(current) = queue.and_then(|queue| queue.front()) else {
        app.set_approval_visible(false);
        app.set_approval_session(session.into());
        app.set_approval_pending(0);
        return;
    };
    app.set_approval_visible(true);
    app.set_approval_session(session.into());
    app.set_approval_id(current.id.as_str().into());
    app.set_approval_kind(current.kind.as_str().into());
    app.set_approval_summary(current.summary.as_str().into());
    app.set_approval_pending(queue.map(|queue| queue.len() - 1).unwrap_or(0) as i32);
}

/// Answer the card currently showing. The Rust queue is the source of truth,
/// so the id is read here rather than trusted from a Slint property that may
/// still describe an earlier frame.
fn bind_approval(app: &MainWindow, state: Rc<RefCell<State>>) {
    let weak = app.as_weak();
    app.on_approval_decide(move |decision| {
        let Some(app) = weak.upgrade() else { return };
        let session = app.get_active_session_id().to_string();
        let pending = {
            let current = state.borrow();
            let Some(entry) = current
                .approvals
                .get(&session)
                .and_then(|queue| queue.front())
                .cloned()
            else {
                return;
            };
            (entry.id, current.desktop.clone())
        };
        let (approval_id, desktop) = pending;
        let outcome = desktop.decide_chat_approval(&session, &approval_id, decision.as_str());
        {
            let mut current = state.borrow_mut();
            if let Some(queue) = current.approvals.get_mut(&session) {
                // A late frame may already have retired this id; only the row
                // that is still on screen may be popped.
                if queue.front().is_some_and(|entry| entry.id == approval_id) {
                    queue.pop_front();
                }
                if queue.is_empty() {
                    current.approvals.remove(&session);
                }
            }
            publish_approval(&app, &session, &current);
        }
        if let Err(error) = outcome {
            app.set_status(format!("审批未能送达：{error}").into());
        }
    });
}

fn inquiry_was_consumed(state: &State, key: &str) -> bool {
    !key.is_empty() && state.consumed_inquiries.iter().any(|item| item == key)
}

fn remember_consumed_inquiry(state: &mut State, key: String) {
    if key.is_empty() || inquiry_was_consumed(state, &key) {
        return;
    }
    state.consumed_inquiries.push_back(key);
    while state.consumed_inquiries.len() > 64 {
        state.consumed_inquiries.pop_front();
    }
}

fn forget_consumed_inquiry(state: &mut State, key: &str) {
    if let Some(index) = state.consumed_inquiries.iter().position(|item| item == key) {
        state.consumed_inquiries.remove(index);
    }
}

/// One visible question row. `index` is the question's ordinal in the published
/// panel (not the row position), which is what every callback addresses.
fn inquiry_row(index: usize, question: &InquiryQuestionState) -> InquiryQuestion {
    InquiryQuestion {
        index: index as i32,
        question: question.question.as_str().into(),
        multiple: question.multiple,
        no_preference: question.no_preference,
        other: question.other.as_str().into(),
        options: ModelRc::new(VecModel::from(
            question
                .options
                .iter()
                .map(|option| InquiryOption {
                    label: option.label.as_str().into(),
                    description: option.description.as_str().into(),
                    recommended: option.recommended,
                    selected: option.selected,
                })
                .collect::<Vec<_>>(),
        )),
    }
}

/// Map a row (page position while paged, question ordinal while expanded) back
/// to the question it edits.
fn inquiry_question_index(panel: &InquiryState, row: i32) -> usize {
    if panel.expanded {
        (row.max(0) as usize).min(panel.questions.len().saturating_sub(1))
    } else {
        panel.current_index()
    }
}

/// One answer interaction: apply `change` to the addressed question, let the
/// guided flow advance (or complete), then republish the rows. The card owns
/// nothing, so a republish is the whole update path.
fn inquiry_interaction(
    weak: &slint::Weak<MainWindow>,
    state: &RefCell<State>,
    row: i32,
    change: &dyn Fn(&mut InquiryState, usize),
) -> bool {
    let Some(app) = weak.upgrade() else {
        return false;
    };
    let session = app.get_active_session_id().to_string();
    let mut current = state.borrow_mut();
    let Some(panel) = current.inquiries.get_mut(&session) else {
        return false;
    };
    let index = inquiry_question_index(panel, row);
    change(panel, index);
    let submit = panel.advance_after_answer(index);
    publish_inquiry(&app, &session, &current);
    submit
}

/// A view-only interaction: paging and the expand toggle move the cursor over
/// the same answers. They must not run the guided flow — that flow answers the
/// question under the cursor and, on the last one, submits the panel — so a
/// click on ‹ used to be pulled forward to the question just left (and could
/// even send the whole panel). Here the page the user picked is the page they
/// get, and nothing is admitted behind the click.
fn inquiry_view_change(
    weak: &slint::Weak<MainWindow>,
    state: &RefCell<State>,
    change: &dyn Fn(&mut InquiryState),
) {
    let Some(app) = weak.upgrade() else {
        return;
    };
    let session = app.get_active_session_id().to_string();
    let mut current = state.borrow_mut();
    let Some(panel) = current.inquiries.get_mut(&session) else {
        return;
    };
    change(panel);
    publish_inquiry(&app, &session, &current);
}

fn bind_inquiry(app: &MainWindow, state: Rc<RefCell<State>>) {
    let weak = app.as_weak();
    app.on_inquiry_option_clicked({
        let weak = weak.clone();
        let state = state.clone();
        move |row, option| {
            let submit = inquiry_interaction(&weak, &state, row, &move |panel, index| {
                panel.toggle_option(index, option.max(0) as usize)
            });
            if submit {
                if let Some(app) = weak.upgrade() {
                    app.invoke_send_message();
                }
            }
        }
    });
    app.on_inquiry_no_preference({
        let weak = weak.clone();
        let state = state.clone();
        move |row| {
            let submit = inquiry_interaction(&weak, &state, row, &|panel, index| {
                panel.toggle_no_preference(index)
            });
            if submit {
                if let Some(app) = weak.upgrade() {
                    app.invoke_send_message();
                }
            }
        }
    });
    app.on_inquiry_use_recommended({
        let weak = weak.clone();
        let state = state.clone();
        move |row| {
            let submit = inquiry_interaction(&weak, &state, row, &|panel, index| {
                panel.use_recommended(index)
            });
            if submit {
                if let Some(app) = weak.upgrade() {
                    app.invoke_send_message();
                }
            }
        }
    });
    app.on_inquiry_other_edited({
        let weak = weak.clone();
        let state = state.clone();
        move |row, text| {
            // Free text lands without a republish: the TextInput keeps the
            // caret, Rust keeps the answer, and the next republish carries it.
            let Some(app) = weak.upgrade() else { return };
            let session = app.get_active_session_id().to_string();
            let mut current = state.borrow_mut();
            let Some(panel) = current.inquiries.get_mut(&session) else {
                return;
            };
            let index = inquiry_question_index(panel, row);
            if let Some(question) = panel.questions.get_mut(index) {
                question.other = text.to_string();
                if !question.other.trim().is_empty() {
                    question.no_preference = false;
                }
                // Ready state moves with every keystroke, but the rows model is
                // left alone so the caret and the input method never reset.
                app.set_inquiry_ready(panel.has_answer());
            }
        }
    });
    app.on_inquiry_page_move({
        let weak = weak.clone();
        let state = state.clone();
        move |delta| {
            inquiry_view_change(&weak, &state, &move |panel| panel.move_page(delta));
        }
    });
    app.on_inquiry_expanded_toggle({
        let weak = weak.clone();
        let state = state.clone();
        move || {
            inquiry_view_change(&weak, &state, &|panel| panel.expanded = !panel.expanded);
        }
    });
}

fn bind_refresh(app: &MainWindow, state: Rc<RefCell<State>>) {
    let weak = app.as_weak();
    app.on_refresh_chat(move || {
        if let Some(app) = weak.upgrade() {
            refresh_chat(&app, state.clone(), false);
        }
    });
}

/// Close one side of the pending-stop handshake. `stream_settled` is only
/// true after a returned `NativeStream` has been cancelled and fully drained;
/// `control_settled` is only true after the session-wide cancellation call
/// completed. Both are required before a new request may enter this thread.
fn settle_cancelling_submission(
    app: &MainWindow,
    state: &Rc<RefCell<State>>,
    session: &str,
    client_message_id: &str,
    control_settled: bool,
    stream_settled: bool,
) {
    let release = {
        let mut state = state.borrow_mut();
        let Some(pending) = state.cancelling_submission.as_mut() else {
            return;
        };
        if pending.session != session
            || (!client_message_id.is_empty() && pending.client_message_id != client_message_id)
        {
            return;
        }
        pending.control_settled |= control_settled;
        pending.stream_settled |= stream_settled;
        if !(pending.control_settled && pending.stream_settled) {
            return;
        }
        state.cancelling_submission = None;
        true
    };
    if release && app.get_active_session_id() == session {
        app.set_stopping(false);
        app.invoke_native_thread_update_ready();
    }
}

/// Keep lock indicators current while another desktop app or CLI instance owns a thread.
/// This timer is independent of the 33ms stream reducer, runs only when the
/// visible catalogue has a lock, and its worker captures only weak UI state.
fn sync_lease_refresh_timer(app: &MainWindow, state: &Rc<RefCell<State>>) {
    let locked = app.get_conversations().iter().any(|row| row.locked);
    let weak = app.as_weak();
    let state = Rc::downgrade(state);
    let current = state.upgrade();
    let Some(current) = current else { return };
    let current = current.borrow();
    if !locked {
        current.lease_refresh_timer.stop();
        return;
    }
    if current.lease_refresh_timer.running() {
        return;
    }
    current
        .lease_refresh_timer
        .start(TimerMode::Repeated, Duration::from_millis(500), move || {
            let (Some(app), Some(state)) = (weak.upgrade(), state.upgrade()) else {
                return;
            };
            if app.get_cloud_chat_active() || !app.get_conversations().iter().any(|row| row.locked)
            {
                state.borrow().lease_refresh_timer.stop();
                return;
            }
            refresh_chat(&app, state, true);
        });
}

fn refresh_chat(app: &MainWindow, state: Rc<RefCell<State>>, silent: bool) {
    if app.get_cloud_chat_active() {
        return;
    }
    if app.get_chat_loading() || app.get_session_loading() || app.get_creating_session() {
        return;
    }
    let (desktop, allow_initial_auto_open) = {
        let mut current = state.borrow_mut();
        let allow_initial_auto_open = current.initial_auto_open;
        // Consume this before the worker runs. A later ordinary refresh must
        // never become an implicit cross-workspace navigation merely because
        // the first list read is still in flight.
        current.initial_auto_open = false;
        (current.desktop.clone(), allow_initial_auto_open)
    };
    let weak = app.as_weak();
    let inflight = state.borrow().list_inflight.clone();
    if inflight.swap(true, Ordering::AcqRel) {
        return;
    }
    if !silent {
        app.set_chat_loading(true);
    }
    let read_revision = SESSION_STATUSES.with(|slot| slot.borrow().revision());
    std::thread::spawn(move || {
        let result = desktop.list_sessions(None).and_then(|mut items| {
            if items.is_empty() {
                let created = desktop.create_session(None)?;
                items.push(created);
            }
            Ok(items)
        });
        let _ = weak.upgrade_in_event_loop(move |app| {
            inflight.store(false, Ordering::Release);
            if !silent {
                app.set_chat_loading(false);
            }
            if app.get_cloud_chat_active() {
                return;
            }
            match result {
                Ok(items) => {
                    let mut rows = items
                        .into_iter()
                        .take(100)
                        .map(|item| {
                            // Scalar goal state reads before the objective is
                            // consumed by the projection.
                            let goal = item.goal;
                            let goal_active = goal.active();
                            let goal_visible = goal.visible();
                            let goal_paused = goal.paused();
                            Conversation {
                                id: item.id.into(),
                                agent_id: crate::navigation_ui::agent_key(item.agent_id.as_deref())
                                    .into(),
                                workspace_id: item.workspace_id.unwrap_or_default().into(),
                                title: item.title.into(),
                                time: format_time(item.updated_at).into(),
                                consumed_tokens: format_count_i64(item.consumed_tokens).into(),
                                tool_calls: item.tool_calls.to_string().into(),
                                quota_used: format_count_i64(item.quota_used).into(),
                                runtime_phase: Phase::of(item.runtime_status.as_str()).code(),
                                runtime_status: item.runtime_status.into(),
                                runtime_ended_at: item.runtime_ended_at as f32,
                                locked: item.locked,
                                draft: item.draft,
                                goal_active,
                                goal_visible,
                                goal_objective: goal.objective.into(),
                                goal_phase: goal.phase.into(),
                                goal_activation: goal.activation.into(),
                                goal_rounds: format!(
                                    "{}/{}",
                                    goal.rounds_started, goal.max_goal_rounds
                                )
                                .into(),
                                goal_seconds: 0,
                                goal_paused,
                                origin: item.origin.unwrap_or_default().into(),
                                ..Default::default()
                            }
                        })
                        .collect::<Vec<_>>();
                    let local_statuses = CHAT_STATE.with(|slot| {
                        slot.borrow()
                            .upgrade()
                            .map(|state| local_status_overrides(&state.borrow()))
                            .unwrap_or_default()
                    });
                    reconcile_catalogue_statuses(&app, &mut rows, read_revision, &local_statuses);
                    let active = rows
                        .iter()
                        .find(|row| row.id == app.get_active_session_id());
                    app.set_goal_active(active.is_some_and(|row| row.goal_active));
                    app.set_goal_visible(active.is_some_and(|row| row.goal_visible));
                    app.set_goal_objective(
                        active
                            .map(|row| row.goal_objective.clone())
                            .unwrap_or_default(),
                    );
                    app.set_goal_phase(
                        active.map(|row| row.goal_phase.clone()).unwrap_or_default(),
                    );
                    app.set_goal_activation(
                        active
                            .map(|row| row.goal_activation.clone())
                            .unwrap_or_default(),
                    );
                    app.set_goal_rounds(
                        active
                            .map(|row| row.goal_rounds.clone())
                            .unwrap_or_default(),
                    );
                    set_goal_clock(&app, active.map(|row| row.goal_seconds).unwrap_or(0));
                    app.set_goal_paused(active.is_some_and(|row| row.goal_paused));
                    update_active_thread_filter(&app, rows.iter().cloned());
                    if !app.get_conversations().iter().eq(rows.iter().cloned()) {
                        app.set_conversations(ModelRc::new(VecModel::from(rows)));
                    }
                    // The list is on screen; the shell may now let the user
                    // pick a thread. Set before the automatic first open below
                    // so that open is not mistaken for an early click. The
                    // idle poll refreshes this list every few seconds, so the
                    // startup milestone is recorded once.
                    if !app.get_threads_ready() {
                        app.set_threads_ready(true);
                        crate::startup_point("sessions_ready");
                    }
                    // This callback is running back on Slint's event loop.
                    // Look up the UI-owned state here rather than capturing
                    // its Rc in the list worker (Rc is deliberately !Send).
                    CHAT_STATE.with(|slot| {
                        if let Some(state) = slot.borrow().upgrade() {
                            sync_lease_refresh_timer(&app, &state);
                        }
                    });
                    crate::navigation_ui::project(&app);
                    crate::navigation_ui::project_sidebar(&app, Some(desktop.clone()));
                    // A thread restored from the archive reaches this window
                    // for the first time in this commit. Open it, so the reader
                    // sees the restored thread instead of having to find the
                    // workspace group it was reattached to.
                    crate::navigation_ui::reveal_pending_thread(&app);
                    // The working-directory panel opens on the selected
                    // workspace's folder, never on the cloud hint; once a
                    // thread is focused (auto-selected below) its own
                    // workspace refines the target.
                    if app.get_active_session_id().is_empty() {
                        let cards = app.get_workspaces();
                        let selected = usize::try_from(app.get_selected_workspace()).ok();
                        if let Some(card) = selected
                            .and_then(|index| cards.row_data(index))
                            .filter(|card| !card.root_path.is_empty())
                        {
                            crate::workspace_files::set_target(
                                &app,
                                desktop.clone(),
                                crate::workspace_files::Target::Local(card.root_path.to_string()),
                            );
                        }
                    }
                    if app.get_active_session_id().is_empty()
                        && app.get_conversations().row_count() > 0
                        && allow_initial_auto_open
                    {
                        // Opening a thread acquires a cross-process lease. Do
                        // not auto-open a row that another live 桌面版/命令行 owns;
                        // otherwise every fresh startup reports THREAD_IN_USE
                        // before the user has chosen a conversation.
                        if let Some(index) =
                            app.get_conversations().iter().position(|row| !row.locked)
                        {
                            app.invoke_select_conversation(index as i32);
                        }
                    }
                }
                // A failed list read still ends the startup gate: the banner
                // must not stay up forever, and the status line carries why.
                Err(error) => {
                    app.set_threads_ready(true);
                    app.set_status(format!("无法读取会话：{error}").into());
                }
            }
        });
    });
}

fn reconcile_catalogue_statuses(
    app: &MainWindow,
    rows: &mut [Conversation],
    read_revision: u64,
    local_statuses: &[(String, String)],
) {
    for row in rows.iter_mut() {
        let local_status = local_statuses
            .iter()
            .find(|(session, _)| session == row.id.as_str())
            .map(|(_, status)| status.as_str());
        let reconciled = SESSION_STATUSES.with(|slot| {
            slot.borrow_mut().reconcile_settled(
                row.id.as_str(),
                row.runtime_status.as_str(),
                read_revision,
                local_status,
            )
        });
        row.runtime_status = reconciled.status.into();
        // A durable phrase reaches this process as text; classify it once here
        // so every view keeps reading the phase.
        row.runtime_phase = Phase::of(row.runtime_status.as_str()).code();
        if reconciled.accepted {
            crate::completion_notice::observe_status(
                app,
                row.id.as_str(),
                Phase::from_code(row.runtime_phase),
            );
        }
        // A durable terminal is the row's state for as long as the thread is
        // idle, not a passing notification. Freshness belongs to the toast and
        // the companion only, so an aged-out notice must never demote the row
        // to idle here or on a later catalogue poll.
    }
    SESSION_STATUSES.with(|slot| {
        slot.borrow_mut().retain(|session| {
            rows.iter().any(|row| row.id == session)
                || local_statuses.iter().any(|(id, _)| id == session)
        });
    });
    crate::completion_notice::retain_sessions(|session| {
        rows.iter().any(|row| row.id == session)
            || local_statuses.iter().any(|(id, _)| id == session)
    });
}

fn local_status_overrides(state: &State) -> Vec<(String, String)> {
    let mut statuses: Vec<(String, String)> = Vec::new();
    let mut upsert = |session: &str, status: &str| {
        if let Some((_, current)) = statuses.iter_mut().find(|(id, _)| id == session) {
            *current = status.to_string();
        } else {
            statuses.push((session.to_string(), status.to_string()));
        }
    };
    if let Some(cancelling) = state.cancelling_submission.as_ref() {
        upsert(&cancelling.session, "已停止");
    }
    if let Some(submitting) = state.submitting.as_ref() {
        upsert(&submitting.session, "请求中");
    }
    for parked in &state.parked {
        upsert(&parked.session, "任务已排队…");
    }
    if let Some(active) = state.active.as_ref() {
        upsert(&active.output.session, active.output.state());
    }
    // A thread running off screen keeps its own status: the sidebar row must
    // not fall back to a stale durable phrase just because the user looked
    // away from it.
    for background in &state.background {
        upsert(&background.output.session, background.output.state());
    }
    // A pending 问询面板 is a durable user gate, not a local run: the turn is
    // already settled as waiting_input, and no executor has to exist for the
    // user to answer. Pin the row so a catalogue read cannot demote it to
    // idle/completed while the user is looking at another thread. A turn this
    // window is actually driving (above) keeps its own status.
    for (session, panel) in &state.inquiries {
        if panel.questions.is_empty() || statuses.iter().any(|(id, _)| id == session) {
            continue;
        }
        statuses.push((session.clone(), "等待用户输入".to_string()));
    }
    statuses
}

fn bind_selection(app: &MainWindow, state: Rc<RefCell<State>>) {
    let weak = app.as_weak();
    app.on_select_conversation(move |index| {
        let Some(app) = weak.upgrade() else { return };
        if index < 0 {
            return;
        }
        let Some(row) = app.get_conversations().row_data(index as usize) else {
            return;
        };
        app.invoke_focus_input();
        crate::cloud_threads::leave(&app);
        let id = row.id.to_string();
        let desktop = state.borrow().desktop.clone();
        let previous_session = app.get_active_session_id().to_string();
        if previous_session != id {
            crate::chat_split::release_live(&app, &previous_session);
            // The transcript is about to show another thread: park the offset
            // (and whether it was following) with the thread being left.
            remember_transcript_scroll(&app, &mut state.borrow_mut(), &previous_session);
        }
        clear_initial_history();
        // Thread lease I/O is deliberately deferred to the worker below. On a
        // mechanical disk, acquiring the new lease and releasing the previous
        // one here froze the Slint event loop before it could paint feedback.
        app.set_goal_active(row.goal_active);
        app.set_goal_visible(row.goal_visible);
        app.set_goal_objective(row.goal_objective.clone());
        app.set_goal_phase(row.goal_phase.clone());
        app.set_goal_activation(row.goal_activation.clone());
        app.set_goal_rounds(row.goal_rounds.clone());
        set_goal_clock(&app, row.goal_seconds);
        app.set_goal_paused(row.goal_paused);
        if row.goal_active && !row.goal_paused && !row.goal_objective.is_empty() {
            start_goal_clock(app.as_weak());
        }
        // The dock mirrors the live turn only: switching to a thread without
        // one must not inherit the previous thread's activity (or the preview
        // demo values). The plan signature drops too, so the next flush
        // republishes whatever that thread's plan is.
        let keeps_live_turn = state
            .borrow()
            .active
            .as_ref()
            .is_some_and(|turn| turn.output.session == id);
        if !keeps_live_turn {
            reset_activity(&app, &mut state.borrow_mut());
        }
        // The inquiry card follows the same ownership rule as the dock: it
        // belongs to the thread that was asked, so switching shows that
        // thread's pending panel and hides any other one.
        publish_inquiry(&app, &id, &state.borrow());
        publish_approval(&app, &id, &state.borrow());
        {
            let mut current = state.borrow_mut();
            // Navigation is independent from execution: the turn of the thread
            // being left keeps running in this window. Its stream stays
            // attached and its own reducer keeps receiving frames, so the pump
            // can keep draining it off screen — dropping the subscriber here
            // was what left the thread with nothing but durable snapshots, and
            // those arrive one whole model round at a time.
            if current
                .active
                .as_ref()
                .is_some_and(|active| active.session == id)
            {
                return;
            }
            if let Some(turn) = current.active.take() {
                // One live turn per thread, and only a handful of threads can be
                // streaming at once: a thread that falls out of that window
                // keeps running durably and is replayed on return, which costs
                // its live frames but never its work.
                current
                    .background
                    .retain(|other| other.session != turn.session);
                if current.background.len() >= MAX_BACKGROUND_TURNS {
                    current.background.remove(0);
                }
                current.background.push(turn);
            }
            if let Some(index) = current
                .background
                .iter()
                .position(|turn| turn.session == id)
            {
                // Coming back to a thread that is still running: it takes the
                // live slot again, so its frames reach the window from the
                // first tick after this one.
                let turn = current.background.remove(index);
                current.active = Some(turn);
            }
            current.observation.detach();
            current.history_before = None;
            current.history_has_more = false;
            current.history_loading_older = false;
            // Keep a pending submission (and its stop barrier) across
            // navigation. Returning to the thread must not bypass an
            // in-flight lease acquisition by sending a second request.
            // This window pumps one thread at a time, so a parked subscriber of
            // another thread would only back-pressure the engine once its
            // bounded channel fills. Dropping a subscriber never cancels the
            // turn: the observer replays that thread's output when it returns.
            current.parked.clear();
            queue::reset_recall(&mut current.recall);
            if current.drafts.len() >= 100 {
                current.drafts.retain(|key, _| {
                    app.get_conversations()
                        .iter()
                        .any(|row| row.id == key.as_str())
                });
            }
            let previous = app.get_active_session_id().to_string();
            if !previous.is_empty() {
                current.drafts.insert(previous, app.get_draft().to_string());
            }
            app.set_draft(current.drafts.get(&id).cloned().unwrap_or_default().into());
        }
        let generation = state.borrow().history_generation.clone();
        let request = generation.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        let weak = app.as_weak();
        // A thread that kept streaming while it was off screen already owns a
        // composer state; only an idle one starts from a clean slate.
        let live_here = state
            .borrow()
            .active
            .as_ref()
            .is_some_and(|active| active.session == id);
        app.set_busy(live_here);
        app.set_stopping(false);
        reset_context_usage(&app);
        refresh_context_async(&app, &state, &id);
        app.set_active_session_id(id.clone().into());
        // The strip belongs to the thread on screen. Leaving a thread also ends
        // this window's babysitting of its held messages: they are handed to
        // the engine queue first, so the engine starts them as soon as that
        // thread goes idle instead of waiting for the user to come back.
        if previous_session != id {
            hand_over_waiting_turns(&app, &state, &previous_session);
            let waiting = {
                let mut current = state.borrow_mut();
                current.queue_cache.clear();
                current.waiting_turns.clone()
            };
            queue::publish_rows_with_waiting(&app, &[], &waiting);
        }
        // Opening the thread is what makes its settle mark old news: record
        // the mark on screen now so the sidebar drops it, and keep later
        // completions of the same thread visible as fresh news.
        crate::navigation_ui::mark_settle_seen(&app, &id);
        app.set_session_loading(true);
        state.borrow_mut().session_loading_since = Some(std::time::Instant::now());
        app.set_status("正在打开线程，读取历史记录…".into());
        if !previous_session.is_empty() && previous_session != id {
            // The selected predecessor should not keep an open lease forever
            // when the newly selected thread cannot be opened. The reaper
            // waits for an in-flight run, while its lease activity generation
            // turns an A → B → A return into a no-op before this grace period
            // expires.
            desktop.defer_close_session(&previous_session, Duration::from_secs(2));
        }
        // The strip is the engine's queue of the thread now on screen, not a
        // leftover of the one that was just left behind. Queue reads are
        // SQLite I/O, so the visible selection never waits for them.
        refresh_queue_async(&app, &state, &id);
        let resume_pump = {
            // Bind the transcript to this thread's own reducer. A reducer that
            // already exists is not cleared: its rows are this thread's rows,
            // including the live turn that kept streaming while the user was
            // elsewhere. Durable history is merged into it by the observer, and
            // the frame that is current at this instant is what the user sees —
            // no waiting for the next commit.
            let mut current = state.borrow_mut();
            bind_reducer(&app, &mut current, &id);
            // A live turn here means the pump has frames to deliver again.
            (current.active.is_some() || !current.background.is_empty()) && !current.timer.running()
        };
        if resume_pump {
            start_timer(&app, state.clone());
        }
        std::thread::spawn(move || {
            // Lease acquisition and metadata stay on the worker. The first
            // history pass reads headers only; folded process details are
            // paged on demand after the user opens that process.
            let result = open_with_busy_retry(&desktop, &id, &generation, request, &weak.clone());
            let opened = result.is_ok();
            let _ = weak.upgrade_in_event_loop(move |app| {
                if app.get_active_session_id() != id
                    || generation.load(Ordering::Relaxed) != request
                {
                    // A later selection won. Release only when another id is
                    // currently active; for A → B → A the current A worker
                    // shares the lease and must not be disconnected by this
                    // stale response.
                    if opened && app.get_active_session_id() != id {
                        desktop.defer_close_session(&id, Duration::from_secs(2));
                    }
                    return;
                }
                match result {
                    Ok(snapshot) => {
                        // The observer is selected by the id and adopts this
                        // snapshot on its next UI tick. Keeping it in the
                        // window-independent response avoids moving Rc state
                        // across the native worker boundary.
                        let history = snapshot.turns;
                        let history_cursor = snapshot.change_cursor;
                        let history_before = snapshot.history_before;
                        let history_has_more = snapshot.history_has_more;
                        let session = snapshot.session;
                        let agent = session.agent_id.unwrap_or_else(|| "__default__".into());
                        if app.get_active_agent_id() != agent {
                            app.set_active_agent_id(agent.clone().into());
                        }
                        // The sidebar highlights the workspace the opened
                        // thread lives in, so a later new-task lands there,
                        // and the working-directory panel follows the thread's
                        // folder.
                        crate::navigation_ui::focus_workspace_of(
                            &app,
                            desktop.clone(),
                            session.workspace_id.as_deref(),
                        );
                        app.set_selected_model_key("".into());
                        crate::entity_state::restore_agent(&app, &agent);
                        update_active_thread_filter_model(&app, &app.get_conversations());
                        crate::navigation_ui::project(&app);
                        crate::navigation_ui::project_sidebar(&app, None);
                        app.set_reasoning_effort(session.reasoning_effort.into());
                        // A thread with a pinned model shows it in the composer;
                        // without one the label falls back to the agent model
                        // (already restored by `restore_agent` above).
                        if let Some(model) = session.session_model_name.as_deref() {
                            crate::native_pages::select_model_key(&app, model);
                        }
                        crate::native_chat::seed_initial_history(
                            &app,
                            id.as_str(),
                            history,
                            history_cursor,
                            history_before,
                            history_has_more,
                        );
                        // The selected-thread observer is event driven.  The
                        // snapshot is its activation edge, replacing the old
                        // permanent UI timer that noticed this on its next
                        // UI pass.
                        app.invoke_native_thread_update_ready();
                        // The durable snapshot is ready; let the observer
                        // attach on its next frame. Keep the loading overlay
                        // until that frame publishes history, so a slow disk
                        // never flashes the welcome card between threads.
                    }
                    Err(error) => {
                        app.set_session_loading(false);
                        CHAT_STATE.with(|slot| {
                            if let Some(state) = slot.borrow().upgrade() {
                                state.borrow_mut().session_loading_since = None;
                            }
                        });
                        // This id has no established lease or observer. Clear
                        // it before the next observer tick so it cannot attach
                        // through the "already opened" watcher variant after
                        // an acquisition failure. The next selection starts
                        // from a clean, empty timeline.
                        app.set_active_session_id("".into());
                        app.set_queue_turns(ModelRc::default());
                        app.set_queue_overflow(0);
                        // A lock or busy verdict during startup is transient:
                        // say so instead of showing a raw storage error that
                        // reads like a permanent failure.
                        let text = error.to_string();
                        let leased = text.contains("THREAD_IN_USE");
                        let busy = !leased && open_conflict_is_transient(&text);
                        // The backend already says *who* holds the thread
                        // ("命令行实例" / "另一个桌面版实例"). Repeating it as a
                        // generic "另一个 wunder 实例占用" made a leftover lease
                        // from our own previous process sound like a second
                        // window the user had to hunt down.
                        let owner = text
                            .split_once("THREAD_IN_USE:")
                            .map(|(_, rest)| rest.trim())
                            .filter(|rest| !rest.is_empty())
                            .map(str::to_string);
                        app.set_status(
                            if leased {
                                owner.unwrap_or_else(|| {
                                    "该线程仍被另一个 wunder 实例打开；关闭它或稍候再试".to_string()
                                })
                            } else if busy {
                                "本地数据正忙，请稍候再打开该线程".to_string()
                            } else {
                                format!("无法打开线程：{text}")
                            }
                            .into(),
                        );
                    }
                }
            });
        });
    });
}

/// Request the next older, keyset-bounded chat page when the timeline reaches
/// its top edge. The UI only owns a small page at a time; older cards remain
/// stable in the model until the user explicitly continues scrolling.
fn bind_history_paging(app: &MainWindow, state: Rc<RefCell<State>>) {
    let weak = app.as_weak();
    app.on_timeline_load_older(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_cloud_chat_active() {
            return;
        }
        let session = app.get_active_session_id().to_string();
        if session.is_empty() {
            return;
        }
        let (desktop, before, generation, request) = {
            let mut current = state.borrow_mut();
            if current.history_loading_older
                || !current.history_has_more
                || current.history_before.is_none()
            {
                return;
            }
            current.history_loading_older = true;
            let generation = current.history_generation.clone();
            let request = generation.load(Ordering::Acquire);
            (
                current.desktop.clone(),
                current.history_before.expect("checked above"),
                generation,
                request,
            )
        };
        let weak = app.as_weak();
        std::thread::spawn(move || {
            let result = desktop.load_chat_history_page(&session, before);
            let _ = weak.upgrade_in_event_loop(move |app| {
                let Some(state) = CHAT_STATE.with(|slot| slot.borrow().upgrade()) else {
                    return;
                };
                let mut current = state.borrow_mut();
                if generation.load(Ordering::Acquire) != request
                    || app.get_active_session_id() != session
                {
                    return;
                }
                current.history_loading_older = false;
                match result {
                    Ok((turns, next_before, has_more)) => {
                        // A non-progressing cursor would otherwise issue the
                        // same slow disk read forever if a malformed legacy
                        // record cannot fit into the response budget.
                        current.history_before = next_before;
                        current.history_has_more = has_more && next_before.is_some();
                        if current.observation.prepend(turns) {
                            let timeline = current.timeline.clone();
                            let live = foreground_live(&current, &session);
                            current.observation.publish(&app, &timeline, live);
                        }
                    }
                    Err(error) => {
                        app.set_status(format!("无法读取更早的历史记录：{error}").into());
                    }
                }
            });
        });
    });
}

/// Open a thread, riding out a short-lived ownership conflict. A thread whose
/// previous owner was just killed keeps its lease until the TTL lapses; the
/// first click used to fail immediately with THREAD_IN_USE and looked like a
/// permanently locked thread. The waits stay on the worker thread, and an
/// abandoned selection stops before the next retry.
///
/// The budget covers the whole lease TTL (`LOCAL_THREAD_LEASE_TTL`, 15 s): a
/// three-second window gave up *inside* the stale-lease interval, so the one
/// case this retry exists for still ended in "被另一个 wunder 实例占用". A
/// holder that is provably alive is not waited out — the user has to close it,
/// and the message says which instance it is.
fn open_with_busy_retry(
    desktop: &Arc<NativeDesktop>,
    id: &str,
    generation: &Arc<AtomicU64>,
    request: u64,
    app: &slint::Weak<MainWindow>,
) -> anyhow::Result<wunder_desktop::native::NativeChatSnapshot> {
    const OPEN_BUSY_BUDGET: Duration = Duration::from_millis(18_000);
    const OPEN_BUSY_NOTICE: Duration = Duration::from_millis(1_200);
    let started = std::time::Instant::now();
    let mut noticed = false;
    let mut attempt = 0u32;
    loop {
        match desktop.open_chat_snapshot(id) {
            Ok(snapshot) => {
                if noticed {
                    // The wait is over; whatever the open produced owns the
                    // status line from here.
                    let app = app.clone();
                    let _ = app.upgrade_in_event_loop(|app| app.set_status("".into()));
                }
                return Ok(snapshot);
            }
            Err(error)
                if open_conflict_is_transient(&error.to_string())
                    && started.elapsed() < OPEN_BUSY_BUDGET =>
            {
                let text = error.to_string();
                if text.contains("THREAD_IN_USE") {
                    // Only a live owner deserves to be reported immediately;
                    // a lease whose instance is gone is ours to wait out.
                    if let Some((_, Some(true))) = desktop.thread_open_owner(id) {
                        return Err(error);
                    }
                }
                if !noticed && started.elapsed() >= OPEN_BUSY_NOTICE {
                    noticed = true;
                    let app = app.clone();
                    let _ = app.upgrade_in_event_loop(|app| {
                        app.set_status("正在等待线程释放…".into());
                    });
                }
                attempt = attempt.saturating_add(1);
                std::thread::sleep(Duration::from_millis(250 * u64::from(attempt.min(6))));
                if generation.load(Ordering::Relaxed) != request {
                    return Err(error);
                }
            }
            Err(error) => return Err(error),
        }
    }
}

fn open_conflict_is_transient(text: &str) -> bool {
    text.contains("THREAD_IN_USE")
        || text.contains("database is locked")
        || text.contains("database table is locked")
        || text.contains("SQLITE_BUSY")
}

// A thread is the reusable "new thread" target only when it is a durable draft
// that has admitted no user turn yet, and it is scoped to the workspace a new
// task would open in. The old token/tool counters read as zero for every thread
// this process has never watched, so after a restart an old thread looked
// untouched and a new-thread click silently reopened it instead of creating one.
fn is_untouched_thread(row: &Conversation, workspace_id: Option<&str>) -> bool {
    let in_scope = match workspace_id {
        Some(workspace) => row.workspace_id.as_str() == workspace,
        None => false,
    };
    in_scope && row.draft && !Phase::of(row.runtime_status.as_str()).live()
}

// The workspace's single draft thread, derived from the list itself instead of
// a remembered id: switches, refreshes and restarts all keep working.
fn find_untouched_thread(app: &MainWindow, workspace_id: Option<&str>) -> Option<String> {
    app.get_conversations()
        .iter()
        .find(|row| is_untouched_thread(row, workspace_id))
        .map(|row| row.id.to_string())
}

pub(crate) fn open_created_session(app: &MainWindow, session: NativeSession) {
    let row = Conversation {
        id: session.id.clone().into(),
        agent_id: crate::navigation_ui::agent_key(session.agent_id.as_deref()).into(),
        workspace_id: session.workspace_id.clone().unwrap_or_default().into(),
        title: session.title.into(),
        time: format_time(session.updated_at).into(),
        consumed_tokens: format_count_i64(session.consumed_tokens).into(),
        tool_calls: session.tool_calls.to_string().into(),
        quota_used: format_count_i64(session.quota_used).into(),
        runtime_phase: Phase::of(session.runtime_status.as_str()).code(),
        runtime_status: session.runtime_status.into(),
        runtime_ended_at: session.runtime_ended_at as f32,
        locked: session.locked,
        draft: session.draft,
        ..Default::default()
    };
    let mut rows = app.get_conversations().iter().collect::<Vec<_>>();
    rows.insert(0, row);
    rows.truncate(100);
    update_active_thread_filter(app, rows.iter().cloned());
    app.set_conversations(ModelRc::new(VecModel::from(rows)));
    crate::navigation_ui::project(app);
    app.set_page(crate::DesktopPage::Messages);
    app.invoke_select_conversation(0);
}

fn bind_new_thread(app: &MainWindow, state: Rc<RefCell<State>>) {
    let weak = app.as_weak();
    // Workspace-first: a new task opens in the selected workspace (§5.2.1);
    // repeated clicks reopen the untouched draft thread instead of stacking
    // server-side empty sessions.
    app.on_new_thread(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_cloud_chat_active() {
            app.invoke_cloud_new_thread();
            return;
        }
        // Loading flags must not silently swallow the click: a genuinely
        // in-flight operation is reported, and a flag wedged past its watchdog
        // bound is cleared as stale so the click still lands.
        {
            let mut current = state.borrow_mut();
            if app.get_creating_session()
                && current
                    .creating_since
                    .map(|since| since.elapsed() > LOADING_STALE)
                    .unwrap_or(true)
            {
                current.creating_since = None;
                app.set_creating_session(false);
            }
            if app.get_session_loading()
                && current
                    .session_loading_since
                    .map(|since| since.elapsed() > LOADING_STALE)
                    .unwrap_or(true)
            {
                current.session_loading_since = None;
                app.set_session_loading(false);
            }
        }
        if app.get_creating_session() {
            app.set_status("正在创建新线程，请稍候…".into());
            return;
        }
        if app.get_session_loading() || app.get_chat_loading() {
            app.set_status("正在加载线程，请稍候…".into());
            return;
        }
        let workspace = app
            .get_workspaces()
            .row_data(usize::try_from(app.get_selected_workspace()).unwrap_or(0))
            .map(|row| row.workspace_id.to_string());
        if let Some(id) = find_untouched_thread(&app, workspace.as_deref()) {
            let index = app
                .get_conversations()
                .iter()
                .position(|row| row.id == id)
                .unwrap_or(0);
            app.set_page(crate::DesktopPage::Messages);
            app.invoke_select_conversation(index as i32);
            return;
        }
        app.set_creating_session(true);
        state.borrow_mut().creating_since = Some(std::time::Instant::now());
        let desktop = state.borrow().desktop.clone();
        let weak = app.as_weak();
        std::thread::spawn(move || {
            let result = desktop.create_session(workspace.as_deref());
            let _ = weak.upgrade_in_event_loop(move |app| {
                app.set_creating_session(false);
                CHAT_STATE.with(|slot| {
                    if let Some(state) = slot.borrow().upgrade() {
                        state.borrow_mut().creating_since = None;
                    }
                });
                match result {
                    Ok(session) => open_created_session(&app, session),
                    Err(error) => app.set_status(format!("无法新建会话：{error}").into()),
                }
            });
        });
    });
}

fn bind_fork_thread(app: &MainWindow, state: Rc<RefCell<State>>) {
    let weak = app.as_weak();
    app.on_fork_thread(move |session, round| {
        let Some(app) = weak.upgrade() else { return };
        let session = session.to_string();
        if round <= 0 || session.is_empty() {
            return;
        }
        let desktop = state.borrow().desktop.clone();
        if app.get_cloud_chat_active() {
            crate::cloud_threads::fork(&app, desktop, session, round);
            return;
        }
        if app.get_creating_session() {
            return;
        }
        app.set_creating_session(true);
        state.borrow_mut().creating_since = Some(Instant::now());
        let weak = app.as_weak();
        std::thread::spawn(move || {
            let result = desktop.fork_session(&session, round as i64);
            let _ = weak.upgrade_in_event_loop(move |app| {
                app.set_creating_session(false);
                CHAT_STATE.with(|slot| {
                    if let Some(state) = slot.borrow().upgrade() {
                        state.borrow_mut().creating_since = None;
                    }
                });
                match result {
                    Ok(session) => open_created_session(&app, session),
                    Err(error) => app.set_status(format!("无法分叉线程：{error}").into()),
                }
            });
        });
    });
}

/// Thread model pinning: the composer's model picker writes a per-thread
/// override instead of the global default. The label moves optimistically in
/// the same frame; the meta write races behind and reverts on failure.
fn bind_thread_model(app: &MainWindow, state: Rc<RefCell<State>>) {
    let weak = app.as_weak();
    app.on_select_thread_model(move |key| {
        let Some(app) = weak.upgrade() else { return };
        if app.get_thread_model_saving() || app.get_saving() {
            return;
        }
        if (app.get_cloud_chat_active() || key.starts_with("cloud/"))
            && (!app.get_cloud_logged_in() || app.get_cloud_expired())
        {
            app.set_status(app.global::<crate::I18n>().get_st_cl_login_needed());
            return;
        }
        if app.get_cloud_chat_active() {
            crate::cloud_threads::set_model(&app, state.borrow().desktop.clone(), key.to_string());
            return;
        }
        let key = key.trim().to_string();
        if key.is_empty() {
            return;
        }
        let session = app.get_active_session_id().to_string();
        app.set_thread_model_saving(true);
        if session.is_empty() {
            // No thread owns the picker yet. The local built-in agent always
            // follows the global default, so the composer's choice means the
            // same thing the settings page's "set default" does; the next
            // thread inherits it. Drop a stale thread projection first, or the
            // label would keep showing a model no thread is pinned to.
            let previous = app.get_selected_agent_model().to_string();
            app.set_selected_model_key("".into());
            app.set_selected_agent_model(key.clone().into());
            let desktop = state.borrow().desktop.clone();
            let weak = app.as_weak();
            std::thread::spawn(move || {
                let result = desktop.set_default_model(&key);
                let _ = weak.upgrade_in_event_loop(move |app| {
                    app.set_thread_model_saving(false);
                    match result {
                        Ok(settings) => {
                            crate::native_pages::apply_settings(&app, settings);
                            app.set_selected_agent_model(key.into());
                            app.set_status("已切换默认模型".into());
                            // The built-in agent card projects the default, so
                            // the settings page must show the same model.
                            app.invoke_refresh_agents();
                        }
                        Err(error) => {
                            app.set_selected_agent_model(previous.into());
                            app.set_status(format!("无法切换模型：{error}").into());
                        }
                    }
                });
            });
            return;
        }
        // Optimistic switch: project the picked card into the composer label
        // right away; persistence races behind.
        let previous_key = app.get_selected_model_key().to_string();
        crate::native_pages::select_model_key(&app, &key);
        let desktop = state.borrow().desktop.clone();
        let weak = app.as_weak();
        std::thread::spawn(move || {
            let result = desktop.set_session_model(&session, &key);
            let _ = weak.upgrade_in_event_loop(move |app| {
                app.set_thread_model_saving(false);
                if app.get_cloud_chat_active() || app.get_active_session_id() != session {
                    return;
                }
                match result {
                    Ok(()) => {
                        app.set_status("已切换本线程模型".into());
                        // The window size belongs to the model, so the gauge's
                        // denominator changed with the switch. Re-read it now
                        // instead of leaving the previous model's percentage
                        // until the next request reports its own limit.
                        if let Some(state) = CHAT_STATE.with(|slot| slot.borrow().upgrade()) {
                            refresh_context_async(&app, &state, &session);
                        }
                    }
                    Err(error) => {
                        crate::native_pages::select_model_key(&app, &previous_key);
                        app.set_status(format!("无法切换模型：{error}").into());
                    }
                }
            });
        });
    });
}

fn bind_send(app: &MainWindow, state: Rc<RefCell<State>>) {
    let weak = app.as_weak();
    // Serializes the worker half of a send: the engine parks a busy thread in
    // arrival order, so the completion of an earlier click must be posted
    // before the next send_chat starts, or the live slot could go to a turn
    // the engine actually queued behind another one.
    let send_lock = Arc::new(std::sync::Mutex::new(()));
    app.on_send_message(move || {
        let Some(app) = weak.upgrade() else { return };
        if !app.get_cloud_chat_active() && app.get_thread_model_saving() {
            app.set_status("正在切换模型，请稍后发送".into());
            return;
        }
        if app.get_command_pending() {
            return;
        }
        if !app.get_cloud_chat_active() {
            // `State` has one foreground timeline and one provisional
            // submission slot. Do not let a quick A -> B navigation replace
            // A's identity while its worker is still acquiring A's lease:
            // the late completion must either own that exact slot or settle
            // its stop barrier. The lease trip is short, and blocking this
            // one local send preserves thread isolation without making Rc UI
            // state cross a worker boundary.
            let pending = state.borrow();
            if pending.cancelling_submission.is_some() {
                drop(pending);
                // A refused send drops the one-shot 插话 overrides it was
                // carrying instead of leaking them onto the next click.
                {
                    let mut st = state.borrow_mut();
                    st.force_submit = false;
                    st.pending_send_id = None;
                }
                app.set_status("正在停止上一条请求，请稍候…".into());
                return;
            }
            if pending.submitting.is_some() {
                // Drop the one-shot 插话 override with the refused send: it
                // belongs to that click, not to whatever the user sends next.
                drop(pending);
                let mut st = state.borrow_mut();
                st.force_submit = false;
                st.pending_send_id = None;
                app.set_status("正在提交，请稍候…".into());
                return;
            }
        }
        let content = app.get_draft().trim().to_string();
        if app.get_cloud_chat_active() {
            if !crate::cloud_threads::is_active(&app) {
                app.set_status("请先选择或新建云端线程".into());
            } else if app.get_pending_attachments().row_count() > 0 {
                app.set_status("云端线程暂不支持此附件，请先移除附件".into());
            } else {
                crate::cloud_threads::send(&app, state.borrow().desktop.clone(), content);
            }
            return;
        }
        if commands::dispatch(&app, &state, &content) {
            return;
        }
        // Guard the not-ready states, but never silently: a dead-looking send
        // button is how a broken runtime used to hide from the user. A running
        // turn is no longer one of them — the engine parks this submission in
        // the thread's queue and the strip above the input shows it.
        let waiting_for_history = {
            let state = state.borrow();
            !state.observation.is_ready() && state.active.is_none()
        };
        if waiting_for_history
            || app.get_session_loading()
            || app.get_chat_loading()
            || app.get_creating_session()
        {
            if waiting_for_history {
                // Two different situations hide behind "no snapshot yet": the
                // selected thread is still being read, or there is no thread at
                // all because its open was refused. Calling both of them "the
                // runtime is not ready" told the user the engine was broken,
                // when all that was missing was an open thread.
                app.set_status(
                    if app.get_active_session_id().is_empty() {
                        "请先选择一个线程，或新建一个线程"
                    } else {
                        "正在打开线程，请稍候再试"
                    }
                    .into(),
                );
            } else {
                app.set_status("正在加载会话，请稍候再试".into());
            }
            return;
        }
        // A running turn owns this thread. The message the user just typed is
        // *not* submitted: it waits locally, above the input box, and goes out
        // when the running turn settles. Sending it now would make the engine
        // park it and paint a second bubble with a「排队中」status the user
        // never asked for.
        //
        // `active` only covers the turn *this window* pumps. A thread can be
        // running in the engine with no foreground stream here: the user
        // switched away and came back, the app was restarted, or the runtime
        // started the successor round of a goal by itself. The durable
        // snapshot is then the only witness, and it is what the composer's
        // busy flag carries — deciding on `active` alone sent the message to
        // the engine, which parked it and painted that second bubble after all.
        // `force_submit` marks this click as a 插话: the message goes to the
        // engine even though the thread looks busy, and it carries the id the
        // waiting row already had so the engine's queue row stays findable.
        let (force_submit, interject_id) = {
            let mut st = state.borrow_mut();
            (
                std::mem::take(&mut st.force_submit),
                st.pending_send_id.take(),
            )
        };
        let hold_locally = !force_submit && thread_busy(&app, &state);
        if hold_locally && queue::parked_is_full(&state.borrow().parked) {
            app.set_status("等待发送的轮次已满，请先撤下几条或稍候".into());
            return;
        }
        if hold_locally
            && queue::waiting_is_full(
                &state.borrow().waiting_turns,
                app.get_active_session_id().as_str(),
            )
        {
            app.set_status("等待发送的消息已满，请先撤下几条或稍候".into());
            return;
        }
        let session = app.get_active_session_id().to_string();
        let draft_content = app.get_draft().trim().to_string();
        // A 问询面板 that carries an answer *is* the message: the answers go
        // out first and the draft follows as the user's own note. One answered
        // question is enough — the same gate the web client's composer uses —
        // so typing a free-text answer and sending immediately works even when
        // the panel asked several questions. An untouched card is left alone,
        // so a plain message cannot silently consume it.
        let answered = state
            .borrow()
            .inquiries
            .get(&session)
            .filter(|panel| panel.has_answer())
            .cloned();
        let inquiry_key = answered
            .as_ref()
            .map(|panel| panel.consumption_key(&session))
            .unwrap_or_default();
        if answered.is_some() && inquiry_was_consumed(&state.borrow(), &inquiry_key) {
            return;
        }
        let content = match answered.as_ref() {
            Some(panel) => {
                let reply = panel.reply();
                if draft_content.is_empty() {
                    reply
                } else {
                    format!("{reply}\n\n用户补充：{draft_content}")
                }
            }
            None => draft_content.clone(),
        };
        let pending_attachments = app.get_pending_attachments().iter().collect::<Vec<_>>();
        let attachments = pending_attachments
            .iter()
            .map(|attachment| NativeChatAttachment {
                name: attachment.name.to_string(),
                content: attachment.data_url.to_string(),
                content_type: attachment.mime_type.to_string(),
            })
            .collect::<Vec<_>>();
        // The composer's own data URLs echo into the live bubble at once, so
        // a screenshot is visible the moment it is sent instead of appearing
        // only when the durable turn publishes its stored path.
        let preview_images = pending_attachments
            .iter()
            .filter(|attachment| attachment.mime_type.starts_with("image/"))
            .map(|attachment| (attachment.name.to_string(), attachment.data_url.to_string()))
            .collect::<Vec<_>>();
        if session.is_empty() {
            // No live thread selected (usually a failed startup projection):
            // say so instead of swallowing the send.
            app.set_status("当前没有活动的线程，请先在左侧新建线程".into());
            return;
        }
        if content.is_empty() && attachments.is_empty() {
            return;
        }
        if content.len() > 16_384 {
            app.set_status("输入过长，请分段发送".into());
            return;
        }
        let display_content = if content.is_empty() {
            "[图片附件]".to_string()
        } else {
            content.clone()
        };
        let reasoning_effort = app.get_reasoning_effort().to_string();
        let reasoning_effort = (reasoning_effort != "default").then_some(reasoning_effort);
        // Every submission carries its own id: a parked row comes back through
        // the engine projection, and this is what lets a withdraw drop exactly
        // the subscriber that belongs to it. A 插话 reuses the id its waiting
        // row already had, so the queue snapshot can find the row it created
        // and promote it to an interjection.
        let client_message_id = {
            let mut pending_id = interject_id;
            let mut st = state.borrow_mut();
            queue::submission_id(&mut pending_id, &mut st.send_seq)
        };
        // send_chat walks the thread-lease SQLite path, far too slow for the
        // click handler on a cold disk. The composer acknowledges the send at
        // once — draft, chips and the answered panel clear exactly as before —
        // and the worker wires the returned stream into the live slot or the
        // parked list through the event loop. A failure restores the composer,
        // so nothing the user typed is lost.
        app.set_draft("".into());
        app.set_pending_attachments(ModelRc::default());
        // Only an answered panel was carried out by this turn. Ordinary
        // messages must leave an unanswered panel available to the user.
        if answered.is_some() {
            let mut current = state.borrow_mut();
            current.inquiries.remove(&session);
            remember_consumed_inquiry(&mut current, inquiry_key.clone());
        }
        publish_inquiry(&app, &session, &state.borrow());
        // An answered inquiry is a user reply even before the worker finishes
        // the lease round-trip. Project its bubble now when this thread has no
        // foreground run. A normal interjection still uses its queue path so
        // it cannot overwrite another live reducer's timeline state.
        let idle_before_submit = state.borrow().active.is_none();
        let optimistic = answered.is_some() && idle_before_submit;
        // The answer is admitted as a new turn. Settle the waiting bubble here:
        // while the new turn owns the live tail the durable history cannot
        // replace the old turn's rows, and the old process bar would otherwise
        // keep showing「等待用户输入」until the new turn ends.
        let settles_inquiry = answered.is_some();
        let submission_cancelled = Arc::new(AtomicBool::new(false));
        // Only a submission that is really going out takes the fence. A held
        // message returns below without a worker, and an unanswered fence would
        // keep the composer in「提交中」and stop the history watcher from
        // publishing — the thread would look busy forever.
        if idle_before_submit && !hold_locally {
            state.borrow_mut().submitting = Some(PendingSubmission {
                session: session.clone(),
                client_message_id: client_message_id.clone(),
                cancelled: submission_cancelled.clone(),
            });
        }
        let previous_busy = app.get_busy();
        let previous_activity_running = app.get_activity_running();
        let (previous_session_status, previous_session_phase) = app
            .get_conversations()
            .iter()
            .find(|row| row.id == session)
            .map(|row| (row.runtime_status.to_string(), row.runtime_phase))
            .unwrap_or_default();
        if optimistic {
            let (timeline, desktop) = {
                let st = state.borrow();
                (st.timeline.clone(), st.desktop.clone())
            };
            let mut live = timeline.borrow_mut();
            if settles_inquiry {
                live.settle_answered_inquiry();
            }
            let row = live.begin_turn(&client_message_id, &display_content);
            echo_image_attachments(
                &app,
                &desktop,
                &mut live,
                row,
                &display_content,
                &preview_images,
            );
            live.set_turn_status("请求中", 0);
            publish_timeline(&app, &live);
            app.set_busy(true);
            app.set_activity_running(true);
            app.set_stopping(false);
            app.set_follow_output(true);
        }
        // A thread that looks idle keeps the ordinary submission path: the
        // engine decides whether it really is idle, and only its own events may
        // draw a bubble. A message the engine parks behind another turn is
        // listed in the composer's strip instead of the transcript.
        if idle_before_submit && optimistic {
            // This is the ordering fence for a directory request that began
            // before the user submitted. A busy thread keeps its live running
            // status until the engine confirms that the new request queued.
            set_session_status(&app, &session, "请求中", Phase::Running);
        }
        if hold_locally {
            // The running turn keeps the thread. The message is not submitted
            // and not echoed: it waits above the input box, which is the only
            // place a message that has not been sent may appear. When the
            // thread settles it goes out through the ordinary send path.
            let mut st = state.borrow_mut();
            st.waiting_turns.push(queue::WaitingTurn {
                client_message_id,
                text: display_content,
                attachments: pending_attachments.len(),
                session,
                content,
                payload: attachments,
            });
            queue::publish_rows_with_waiting(&app, &st.queue_cache, &st.waiting_turns);
            return;
        }
        let desktop = state.borrow().desktop.clone();
        let send_order = Arc::clone(&send_lock);
        // The failure path must hand the cards back from the UI thread. Keep a
        // send-safe payload copy: `ChatAttachment` carries a Slint image (not
        // `Send`), so the closure rebuilds the cards instead of moving them.
        let restore_cards = attachments
            .iter()
            .map(|attachment| {
                (
                    attachment.name.clone(),
                    attachment.content_type.clone(),
                    attachment.content.clone(),
                )
            })
            .collect::<Vec<_>>();
        let weak = weak.clone();
        std::thread::spawn(move || {
            let _order = send_order.lock().ok();
            let result = if submission_cancelled.load(Ordering::Acquire) {
                Err(anyhow::anyhow!("submission cancelled"))
            } else {
                desktop.send_chat(NativeChatInput {
                    session_id: session.clone(),
                    content: content.clone(),
                    client_message_id: Some(client_message_id.clone()),
                    reasoning_effort,
                    dive: false,
                    inquiry_turn_id: answered
                        .as_ref()
                        .map(|panel| panel.inquiry_turn_id.clone())
                        .filter(|id| !id.is_empty()),
                    attachments,
                })
            };
            let _ = weak.upgrade_in_event_loop(move |app| {
                CHAT_STATE.with(|slot| {
                    let Some(state) = slot.borrow().upgrade() else {
                        return;
                    };
                    let same_thread = app.get_active_session_id() == session;
                    let owns_submission = {
                        let mut st = state.borrow_mut();
                        let owns = st.submitting.as_ref().is_some_and(|pending| {
                            pending.session == session
                                && pending.client_message_id == client_message_id
                        });
                        if owns {
                            st.submitting = None;
                        }
                        owns
                    };
                    // Stop releases the UI immediately, even while a slow
                    // lease read is finishing. Its late callback must never
                    // re-install the stopped request or restore an old panel.
                    if submission_cancelled.load(Ordering::Acquire) {
                        if let Ok(mut stream) = result {
                            stream.cancel();
                            let weak = app.as_weak();
                            let session = session.clone();
                            let client_message_id = client_message_id.clone();
                            std::thread::spawn(move || {
                                // This is the cancellation acknowledgement:
                                // do not release the session fence until the
                                // native stream task has observed its token
                                // and stopped producing events.
                                while stream.blocking_recv().is_some() {}
                                let _ = weak.upgrade_in_event_loop(move |app| {
                                    CHAT_STATE.with(|slot| {
                                        if let Some(state) = slot.borrow().upgrade() {
                                            settle_cancelling_submission(
                                                &app,
                                                &state,
                                                &session,
                                                &client_message_id,
                                                false,
                                                true,
                                            );
                                        }
                                    });
                                });
                            });
                        } else {
                            settle_cancelling_submission(
                                &app,
                                &state,
                                &session,
                                &client_message_id,
                                false,
                                true,
                            );
                        }
                        return;
                    }
                    let optimistic_visible = optimistic && owns_submission;
                    let stream = match result {
                        Ok(stream) => stream,
                        Err(error) => {
                            let can_restore_status = owns_submission
                                && state.borrow().active.is_none()
                                && state.borrow().parked.is_empty();
                            // Give the composer back what the failed send
                            // consumed, unless the user already typed on.
                            if same_thread {
                                if app.get_draft().trim().is_empty() {
                                    app.set_draft(draft_content.as_str().into());
                                }
                                if app.get_pending_attachments().row_count() == 0
                                    && !restore_cards.is_empty()
                                {
                                    app.set_pending_attachments(ModelRc::new(VecModel::from(
                                        restore_cards
                                            .iter()
                                            .map(|(name, mime_type, data_url)| {
                                                crate::image_attachment::chat_attachment(
                                                    name, mime_type, data_url,
                                                )
                                            })
                                            .collect::<Vec<_>>(),
                                    )));
                                }
                            } else {
                                let mut st = state.borrow_mut();
                                let untouched = st
                                    .drafts
                                    .get(&session)
                                    .is_none_or(|draft| draft.trim().is_empty());
                                if untouched {
                                    st.drafts.insert(session.clone(), draft_content.clone());
                                }
                            }
                            if let Some(panel) = answered {
                                let mut st = state.borrow_mut();
                                forget_consumed_inquiry(&mut st, &inquiry_key);
                                st.inquiries.entry(session.clone()).or_insert(panel);
                                if same_thread {
                                    publish_inquiry(&app, &session, &st);
                                }
                            }
                            forget_waiting_turn(&app, &state, &client_message_id);
                            if same_thread && (optimistic_visible || idle_before_submit) {
                                // The provisional bubble did not reach the
                                // engine. Remove only its provisional tail;
                                // a durable snapshot can be stale while the
                                // selected-thread watcher is mid-refresh.
                                let st = state.borrow();
                                let timeline = st.timeline.clone();
                                let mut live = timeline.borrow_mut();
                                // A newer submission may already own the
                                // stream and timeline. Its state must survive
                                // this older worker's failed completion.
                                if st.active.is_none()
                                    && st.parked.is_empty()
                                    && live.remove_live_turn(&client_message_id)
                                {
                                    publish_timeline_passive(&app, &live);
                                    crate::chat_split::release_live(&app, &session);
                                    app.set_busy(previous_busy);
                                    app.set_activity_running(previous_activity_running);
                                }
                            }
                            if can_restore_status {
                                crate::completion_notice::reset_status(
                                    &session,
                                    Phase::from_code(previous_session_phase),
                                );
                                set_session_status(
                                    &app,
                                    &session,
                                    &previous_session_status,
                                    Phase::from_code(previous_session_phase),
                                );
                            }
                            app.set_status(format!("无法发送：{error}").into());
                            return;
                        }
                    };
                    if !same_thread {
                        // The view moved to another thread while the request was
                        // in flight. The engine owns the submitted turn; dropping
                        // the subscriber releases only this window's channel.
                        return;
                    }
                    // A 插话 is submitted into a thread that is still busy, so
                    // it waits on its own subscriber like any other parked turn:
                    // the engine owns its queue row, and painting a bubble now
                    // would show a「排队中」turn the user never asked for. The
                    // pump promotes it the moment the row actually starts.
                    let parked_here =
                        state.borrow().active.is_some() || (force_submit && !optimistic_visible);
                    if parked_here {
                        // A turn already owns the live slot, so this one waits on
                        // its own subscriber: the pump promotes whichever parked
                        // stream starts, and the strip shows the engine's queue
                        // until then.
                        if queue::parked_is_full(&state.borrow().parked) {
                            app.set_status("等待发送的轮次已满，请先撤下几条或稍候".into());
                            refresh_queue_async(&app, &state, &session);
                            return;
                        }
                        state.borrow_mut().parked.push_back(ParkedTurn::new(
                            stream,
                            session.clone(),
                            display_content.clone(),
                            client_message_id,
                            preview_images.clone(),
                            settles_inquiry,
                        ));
                        refresh_queue_async(&app, &state, &session);
                        queue::schedule_due(
                            &mut state.borrow_mut().queue_due,
                            Duration::from_millis(220),
                        );
                        app.set_status(
                            if force_submit {
                                "已提交，正在插话…"
                            } else {
                                "已加入等待发送"
                            }
                            .into(),
                        );
                        return;
                    }
                    // An answered inquiry may already own the timeline.
                    // Ordinary sends get their bubble only after the worker
                    // returns, preserving a running turn's live projection.
                    let timeline = state.borrow().timeline.clone();
                    if !optimistic_visible {
                        let desktop = state.borrow().desktop.clone();
                        let mut live = timeline.borrow_mut();
                        if settles_inquiry {
                            live.settle_answered_inquiry();
                        }
                        let row = live.begin_turn(&client_message_id, &display_content);
                        echo_image_attachments(
                            &app,
                            &desktop,
                            &mut live,
                            row,
                            &display_content,
                            &preview_images,
                        );
                        live.set_turn_status("请求中", 0);
                        publish_timeline(&app, &live);
                        app.set_busy(true);
                        app.set_activity_running(true);
                        app.set_stopping(false);
                        app.set_follow_output(true);
                        set_session_status(&app, &session, "请求中", Phase::Running);
                    }
                    // A fresh turn starts without a stale queue banner.
                    app.set_cloud_queue_position(-1);
                    app.set_stream_bytes(0);
                    app.set_stream_updates(0);
                    app.set_stream_max_ui_ms(0.0);
                    app.set_stream_max_backlog(0);
                    // Keep the passive thread watcher attached while the
                    // foreground stream is running. It is the authoritative
                    // source for queue admission, context occupancy and
                    // sibling thread status; detaching it here made an
                    // interjected turn invisible until the next navigation.
                    // Plan state is session-scoped: a new turn resumes the
                    // thread's last published checklist; file counters always
                    // start from zero.
                    // 秒表从这一拍开始走：过程条的耗时按真实时间逐秒推进，
                    // 不等第一个流事件才动。
                    timeline.borrow_mut().tick_elapsed();
                    let mut output = TurnOutput::new(session.clone(), timeline);
                    if let Some((explanation, steps)) = state.borrow().plans.get(&session) {
                        output.plan_explanation = explanation.clone();
                        output.plan_steps = steps.clone();
                    }
                    state.borrow_mut().active = Some(Active {
                        stream,
                        output,
                        client_message_id,
                    });
                    start_timer(&app, state.clone());
                });
            });
        });
    });
}

/// Local echo for image attachments: paint the bubble's cards from the
/// composer's data URLs and let the shared loader decode them off the UI
/// thread. The durable projection later swaps in the stored paths, and the
/// handoff carries the already decoded pixels over.
fn echo_image_attachments(
    app: &MainWindow,
    desktop: &Arc<NativeDesktop>,
    live: &mut crate::timeline::Timeline,
    row: usize,
    display: &str,
    images: &[(String, String)],
) {
    if images.is_empty() {
        return;
    }
    let blocks = crate::message_blocks::with_image_cards(display, images);
    live.set_user_blocks(row, blocks.clone());
    crate::native_markdown::hydrate_model(blocks, desktop.clone(), markdown_root(app));
}

fn bind_attachments(app: &MainWindow) {
    let weak = app.as_weak();
    app.on_capture_screenshot(move || {
        // 截图入口固定为「隐藏窗口 + 区域截图」：点击后不再弹二级菜单，
        // 但仍要先藏主窗口再冻结整屏，然后弹出选区让用户框选。
        // The composer menu is closed by the same Slint callback that starts
        // the capture. Defer one event-loop turn so its popup and the final
        // composer frame are painted before the main window is hidden. Without
        // this boundary the desktop read can retain the pre-close frame in
        // the compositor, which looks like a partial ghost in the selector.
        slint::Timer::single_shot(std::time::Duration::from_millis(32), {
            let weak = weak.clone();
            move || {
                crate::screenshot::capture(weak, true);
            }
        });
    });
    let weak = app.as_weak();
    app.on_paste_image(move || crate::clipboard_image::paste(weak.clone()));
    // §8.2 file attachment: the native picker blocks, so it runs off the UI
    // thread and the chips land back through the event loop.
    let weak = app.as_weak();
    app.on_pick_attachments(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_busy() {
            return;
        }
        app.set_status("正在读取附件…".into());
        let weak = weak.clone();
        std::thread::spawn(move || {
            // 文件读取、base64 和缩略图解码都留在工作线程；事件循环只装配卡片。
            let picked = crate::file_dialog::pick_attachments().map(|paths| {
                let mut drafts = Vec::new();
                let mut skipped = 0usize;
                for path in paths {
                    match crate::file_dialog::read_attachment(&path) {
                        Some(draft) => drafts.push(draft),
                        None => skipped += 1,
                    }
                }
                (drafts, skipped)
            });
            let _ = weak.upgrade_in_event_loop(move |app| match picked {
                Ok((drafts, skipped)) if drafts.is_empty() && skipped == 0 => {
                    app.set_status("".into())
                }
                Ok((drafts, skipped)) => {
                    let mut attachments = app.get_pending_attachments().iter().collect::<Vec<_>>();
                    let added = drafts.len();
                    attachments
                        .extend(drafts.into_iter().map(|draft| draft.into_chat_attachment()));
                    app.set_pending_attachments(ModelRc::new(VecModel::from(attachments)));
                    app.set_status(
                        if skipped == 0 {
                            format!("已添加 {added} 个附件")
                        } else {
                            format!("已添加 {added} 个附件，{skipped} 个因超出大小上限被跳过")
                        }
                        .into(),
                    );
                }
                Err(error) => app.set_status(format!("无法读取附件：{error}").into()),
            });
        });
    });
    let weak = app.as_weak();
    app.on_remove_attachment(move |index| {
        let Some(app) = weak.upgrade() else { return };
        let Ok(index) = usize::try_from(index) else {
            return;
        };
        let mut attachments = app.get_pending_attachments().iter().collect::<Vec<_>>();
        if index < attachments.len() {
            attachments.remove(index);
            app.set_pending_attachments(ModelRc::new(VecModel::from(attachments)));
        }
    });
}

fn bind_voice_recording(app: &MainWindow, state: Rc<RefCell<State>>) {
    let weak = app.as_weak();
    app.on_record_voice(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_busy() || app.get_transcribing() {
            return;
        }
        let recording = { state.borrow_mut().recording.take() };
        if let Some(recording) = recording {
            let mut recording = recording;
            recording.stop.store(true, Ordering::Release);
            let session = std::mem::take(&mut recording.session);
            let generation = recording.generation;
            let worker = recording.worker.take();
            app.set_recording(false);
            app.set_transcribing(true);
            app.set_recording_elapsed("".into());
            app.set_status("正在识别录音…".into());
            let (generation_counter, desktop) = {
                let current = state.borrow();
                (current.history_generation.clone(), current.desktop.clone())
            };
            if let Some(worker) = worker {
                finish_voice_recording(
                    weak.clone(),
                    generation_counter,
                    desktop,
                    session,
                    generation,
                    worker,
                );
            }
            return;
        }
        if app.get_active_session_id().is_empty() {
            app.set_status("请先创建或选择一个会话".into());
            return;
        }
        let desktop = state.borrow().desktop.clone();
        if !desktop.has_asr_model() {
            app.set_status("请先在系统设置中配置默认语音识别模型".into());
            return;
        }
        let generation = state
            .borrow()
            .history_generation
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_add(1);
        let session = app.get_active_session_id().to_string();
        let stop = Arc::new(AtomicBool::new(false));
        let worker = crate::audio_recording::spawn(stop.clone());
        state.borrow_mut().recording = Some(Recording {
            stop: stop.clone(),
            worker: Some(worker),
            generation,
            session,
            started: Instant::now(),
        });
        app.set_recording(true);
        app.set_recording_elapsed("00:00".into());
        app.set_status("正在录音，再次点击停止".into());
        start_recording_clock(weak.clone(), state.clone());
        // Device I/O starts after the UI state changes so a slow driver cannot
        // block the first visual feedback.
    });
}

fn start_recording_clock(app: slint::Weak<MainWindow>, state: Rc<RefCell<State>>) {
    slint::Timer::single_shot(Duration::from_millis(250), move || {
        let Some(app) = app.upgrade() else { return };
        let (stop, elapsed, pulse) = {
            let current = state.borrow();
            let Some(recording) = current.recording.as_ref() else {
                return;
            };
            let millis = recording.started.elapsed().as_millis() as u64;
            (
                recording.stop.clone(),
                (millis / 1000).min(crate::audio_recording::MAX_RECORDING_SECONDS),
                // Half-period 600ms; the UI animates between phases so the
                // outline reads as a continuous ~1.2s breathing loop.
                (millis / 600) % 2 == 0,
            )
        };
        app.set_recording_pulse(pulse);
        app.set_recording_elapsed(format!("{:02}:{:02}", elapsed / 60, elapsed % 60).into());
        if elapsed >= crate::audio_recording::MAX_RECORDING_SECONDS {
            stop.store(true, Ordering::Release);
            app.invoke_record_voice();
            return;
        }
        start_recording_clock(app.as_weak(), state.clone());
    });
}

fn finish_voice_recording(
    app: slint::Weak<MainWindow>,
    generation_counter: Arc<AtomicU64>,
    desktop: Arc<NativeDesktop>,
    session: String,
    generation: u64,
    worker: std::thread::JoinHandle<Result<crate::audio_recording::RecordedAudio, String>>,
) {
    // The recorder owns device cleanup. Join it on a worker before invoking
    // ASR so both operations remain off Slint's event loop.
    std::thread::spawn(move || {
        let result = worker
            .join()
            .map_err(|_| "录音线程异常退出".to_string())
            .and_then(|result| result)
            .and_then(|audio| {
                desktop
                    .transcribe_audio(audio.filename, audio.content_type, audio.bytes)
                    .map_err(|error| error.to_string())
            });
        let _ = app.upgrade_in_event_loop(move |app| {
            app.set_transcribing(false);
            if app.get_active_session_id() != session
                || generation_counter.load(Ordering::Relaxed) != generation
            {
                return;
            }
            match result {
                Ok(text) => {
                    let separator = if app.get_draft().trim().is_empty() {
                        ""
                    } else {
                        "\n"
                    };
                    let next = format!("{}{}{}", app.get_draft(), separator, text.trim());
                    app.set_draft(next.into());
                    app.set_status("语音已转写到输入区，可编辑后发送".into());
                }
                Err(error) => app.set_status(format!("语音识别失败：{error}").into()),
            }
        });
    });
}

/// Load a bounded queue snapshot off the Slint event loop. Selection and queue
/// actions share this helper so a cold SQLite cache on an old HDD never delays
/// the click acknowledgement.
/// Pull one thread's context snapshot so the brain gauge carries facts that
/// outlive this window's event stream — notably "this history is a compaction
/// summary", which must still paint red after a restart or a thread switch.
fn refresh_context_async(app: &MainWindow, state: &Rc<RefCell<State>>, session: &str) {
    let session = session.trim().to_string();
    if session.is_empty() {
        return;
    }
    let desktop = state.borrow().desktop.clone();
    let weak = app.as_weak();
    std::thread::spawn(move || {
        let Ok(usage) = desktop.context_usage(&session) else {
            return;
        };
        let _ = weak.upgrade_in_event_loop(move |app| {
            if app.get_active_session_id() != session {
                return;
            }
            apply_context_usage(&app, usage);
        });
    });
}

/// Drop a message from this window's waiting list. The engine has either
/// admitted it (its bubble is a real turn now) or refused it (the composer
/// took the text back), so the strip row that waited for it goes away.
fn forget_waiting_turn(app: &MainWindow, state: &Rc<RefCell<State>>, client_message_id: &str) {
    let mut st = state.borrow_mut();
    let before = st.waiting_turns.len();
    st.waiting_turns
        .retain(|turn| turn.client_message_id != client_message_id);
    if st.waiting_turns.len() != before {
        queue::publish_rows_with_waiting(app, &st.queue_cache, &st.waiting_turns);
    }
}

/// The messages this window is holding for one thread, oldest first. The
/// composer strip lists exactly these above the input box.
pub(crate) fn waiting_for(_app: &MainWindow, session: &str) -> Vec<queue::WaitingTurn> {
    CHAT_STATE.with(|slot| {
        let Some(state) = slot.borrow().upgrade() else {
            return Vec::new();
        };
        let state = state.borrow();
        state
            .waiting_turns
            .iter()
            .filter(|turn| turn.session == session)
            .cloned()
            .collect()
    })
}

/// True when the visible thread must be treated as busy: this window pumps its
/// turn, its submission is still acquiring a lease, or the durable snapshot
/// shows the engine working in it without a foreground stream here.
///
/// The last case is the one the composer used to miss. Losing the live turn
/// (thread switch, restart, a goal round the runtime started) left `active`
/// empty while the engine was still running, so the next message went out and
/// got parked — the「排队中」bubble the local hold exists to prevent.
fn thread_busy(app: &MainWindow, state: &Rc<RefCell<State>>) -> bool {
    let pumping = {
        let st = state.borrow();
        st.active.is_some()
            || st
                .submitting
                .as_ref()
                .is_some_and(|pending| !pending.cancelled.load(Ordering::Acquire))
    };
    // The flag is only ever set from this thread's own pump or its durable
    // snapshot, so it cannot describe a different thread. Without a ready
    // observation it means nothing and must not block a send.
    pumping || (state.borrow().observation.is_ready() && app.get_busy())
}

/// True while this thread owns the engine in this window: a running turn, or
/// a submission still acquiring its lease.
pub(crate) fn is_running(_app: &MainWindow, session: &str) -> bool {
    CHAT_STATE.with(|slot| {
        let Some(state) = slot.borrow().upgrade() else {
            return false;
        };
        let state = state.borrow();
        // A thread the user left keeps running, so its engine ownership must
        // stay visible to the hold path: a message typed into it from a pane
        // is held locally instead of being parked behind its own turn.
        state
            .active
            .as_ref()
            .is_some_and(|active| active.session == session)
            || state.background.iter().any(|turn| turn.session == session)
            || state.submitting.as_ref().is_some_and(|pending| {
                pending.session == session && !pending.cancelled.load(Ordering::Acquire)
            })
    })
}

/// Build the local hold for a message typed into a busy thread. The caller
/// echoes its bubble and lists it in the composer strip; nothing is submitted.
pub(crate) fn new_waiting_turn(
    app: &MainWindow,
    session: &str,
    content: &str,
) -> queue::WaitingTurn {
    let client_message_id = {
        CHAT_STATE.with(|slot| {
            let Some(state) = slot.borrow().upgrade() else {
                return String::new();
            };
            let mut st = state.borrow_mut();
            st.send_seq += 1;
            format!("native-send-{}-{}", std::process::id(), st.send_seq)
        })
    };
    let _ = app;
    queue::WaitingTurn {
        client_message_id,
        text: content.to_string(),
        attachments: 0,
        session: session.to_string(),
        content: content.to_string(),
        payload: Vec::new(),
    }
}

/// Put a message into the local hold: echo its bubble into the transcript and
/// list it above the input box. The engine is not called — the message goes
/// out when the running turn settles.
pub(crate) fn hold_local_turn(app: &MainWindow, turn: queue::WaitingTurn) {
    CHAT_STATE.with(|slot| {
        let Some(state) = slot.borrow().upgrade() else {
            return;
        };
        let (timeline, desktop) = {
            let st = state.borrow();
            (st.timeline.clone(), st.desktop.clone())
        };
        // No bubble: a message that has not been sent yet belongs above the
        // input box, and only there. It enters the transcript when it goes out.
        let _ = (&timeline, &desktop);
        let mut st = state.borrow_mut();
        st.waiting_turns.push(turn);
        queue::publish_rows_with_waiting(app, &st.queue_cache, &st.waiting_turns);
    });
}

/// 离开一个线程时，把本窗口替它保管的等待发送消息交给引擎队列。
///
/// 本地持有只为让*正在看*的线程不出现第二条气泡；用户一旦切走，这份持有
/// 就只剩副作用——消息要等用户切回来才发得出去。交给引擎之后，该线程一
/// 空闲就会自动开始它，条带也回到"引擎队列"这一个来源。
fn hand_over_waiting_turns(app: &MainWindow, state: &Rc<RefCell<State>>, session: &str) {
    if session.is_empty() {
        return;
    }
    let turns: Vec<queue::WaitingTurn> = {
        let mut st = state.borrow_mut();
        let (here, rest) = std::mem::take(&mut st.waiting_turns)
            .into_iter()
            .partition(|turn| turn.session == session);
        st.waiting_turns = rest;
        here
    };
    if turns.is_empty() {
        return;
    }
    let desktop = state.borrow().desktop.clone();
    let weak = app.as_weak();
    std::thread::spawn(move || {
        for turn in turns {
            let result = desktop.send_chat(NativeChatInput {
                session_id: turn.session.clone(),
                content: turn.content.clone(),
                client_message_id: Some(turn.client_message_id.clone()),
                reasoning_effort: None,
                dive: false,
                inquiry_turn_id: None,
                attachments: turn.payload.clone(),
            });
            if let Err(error) = result {
                // 引擎拒收（租约已易主、线程已消失）。把消息还给窗口，
                // 用户回到该线程时它仍在那儿等着。
                let message = error.to_string();
                let _ = weak.upgrade_in_event_loop(move |app| {
                    restore_waiting_turn(&app, turn, &message);
                });
            }
        }
    });
}

/// 引擎拒收的移交：把消息放回它自己线程的条带。投影按当前线程过滤，所以
/// 它只会出现在该出现的地方。
fn restore_waiting_turn(app: &MainWindow, turn: queue::WaitingTurn, error: &str) {
    let restored = CHAT_STATE.with(|slot| {
        let Some(state) = slot.borrow().upgrade() else {
            return false;
        };
        let (waiting, cache) = {
            let mut st = state.borrow_mut();
            if st
                .waiting_turns
                .iter()
                .any(|held| held.client_message_id == turn.client_message_id)
            {
                return false;
            }
            st.waiting_turns.push(turn);
            (st.waiting_turns.clone(), st.queue_cache.clone())
        };
        queue::publish_rows_with_waiting(app, &cache, &waiting);
        true
    });
    if restored {
        app.set_status(format!("排队消息暂未发出：{error}").into());
    }
}

/// The running turn is over: send the oldest message the user is still waiting
/// to send, through the composer's ordinary send path.
///
/// The message was never submitted, so the engine cannot have parked it; it
/// only waits here. Handing it back to `send-message` means it takes exactly
/// the path a direct send takes — no second bubble, no queued status.
fn release_next_waiting_turn(app: &MainWindow, state: &Rc<RefCell<State>>) {
    let next = {
        let mut st = state.borrow_mut();
        let session = app.get_active_session_id().to_string();
        // Only this thread's own run keeps its held message waiting; a turn
        // that runs in another thread must not hold this one's queue hostage.
        if st
            .active
            .as_ref()
            .is_some_and(|turn| turn.session == session)
            || st.parked.iter().any(|entry| entry.session == session)
        {
            return;
        }
        let index = st
            .waiting_turns
            .iter()
            .position(|turn| turn.session == session);
        let turn = index.map(|index| st.waiting_turns.remove(index));
        if turn.is_some() {
            queue::publish_rows_with_waiting(app, &st.queue_cache, &st.waiting_turns);
        }
        turn
    };
    let Some(turn) = next else {
        return;
    };
    // The composer is the only path that submits a message in this window, so
    // the released one goes back through it with its exact payload. Whatever
    // the user had already typed in the meantime stays in the box: this can now
    // fire from the observer while they are writing the next message.
    let typed = app.get_draft().to_string();
    app.set_draft(turn.content.clone().into());
    app.set_pending_attachments(ModelRc::new(VecModel::from(
        turn.payload
            .iter()
            .map(|attachment| {
                crate::image_attachment::chat_attachment(
                    attachment.name.as_str(),
                    attachment.content_type.as_str(),
                    attachment.content.as_str(),
                )
            })
            .collect::<Vec<_>>(),
    )));
    app.invoke_send_message();
    if !typed.trim().is_empty() && typed != turn.content {
        app.set_draft(typed.into());
    }
}

/// 插话一条还在等待发送的消息：用户不再等当前轮次结束，要求这条立刻进引擎，
/// 并在引擎里跳到当前动作的下一个边界执行。
///
/// 本地持有的消息没有引擎队列行，所以这里先把消息真正发出去（`force_submit`
/// 一次性跳过本地等待），再让队列刷新把它的行提升为插话——引擎分配队列行的
/// 那一刻才知道该插哪一行。
fn interject_waiting_turn(
    app: &MainWindow,
    state: &Rc<RefCell<State>>,
    session: &str,
    client_message_id: &str,
) {
    let turn = {
        let mut st = state.borrow_mut();
        let Some(index) = st
            .waiting_turns
            .iter()
            .position(|turn| turn.client_message_id == client_message_id)
        else {
            return;
        };
        let turn = st.waiting_turns.remove(index);
        queue::publish_rows_with_waiting(app, &st.queue_cache, &st.waiting_turns);
        turn
    };
    // The waiting echo leaves the transcript with the strip row; the engine's
    // own projection paints the bubble from here on.
    {
        let st = state.borrow();
        let timeline = st.timeline.clone();
        let mut live = timeline.borrow_mut();
        if live.active_root() == Some(client_message_id) {
            live.remove_live_turn(client_message_id);
            publish_timeline_passive(app, &live);
        }
    }
    {
        let mut st = state.borrow_mut();
        st.pending_interject = Some((
            session.to_string(),
            client_message_id.to_string(),
            std::time::Instant::now(),
        ));
        // The submission below must carry this id as well: the engine keys its
        // queue row by it, and that row is what the promotion above promotes.
        st.pending_send_id = Some(client_message_id.to_string());
        st.force_submit = true;
    }
    app.set_draft(turn.content.clone().into());
    app.set_pending_attachments(ModelRc::new(VecModel::from(
        turn.payload
            .iter()
            .map(|attachment| {
                crate::image_attachment::chat_attachment(
                    attachment.name.as_str(),
                    attachment.content_type.as_str(),
                    attachment.content.as_str(),
                )
            })
            .collect::<Vec<_>>(),
    )));
    app.invoke_send_message();
}

/// 撤下/编辑一条还没被引擎受理的消息。它没有引擎队列行，撤下完全在本窗口
/// 完成：气泡、等待行和订阅一起走，worker 返回的流会被取消。
fn withdraw_waiting_turn(
    app: &MainWindow,
    state: &Rc<RefCell<State>>,
    session: &str,
    client_message_id: &str,
    refill: bool,
) {
    let text = {
        let mut st = state.borrow_mut();
        let index = st
            .waiting_turns
            .iter()
            .position(|turn| turn.client_message_id == client_message_id);
        let text = index.map(|index| st.waiting_turns.remove(index).text);
        if text.is_some() {
            queue::publish_rows_with_waiting(app, &st.queue_cache, &st.waiting_turns);
        }
        text
    };
    let Some(text) = text else {
        return;
    };
    {
        let st = state.borrow();
        let timeline = st.timeline.clone();
        let mut live = timeline.borrow_mut();
        if live.active_root() == Some(client_message_id) {
            live.remove_live_turn(client_message_id);
            publish_timeline_passive(app, &live);
        }
    }
    crate::chat_split::release_live(app, session);
    if refill && app.get_active_session_id() == session && !text.trim().is_empty() {
        let draft = app.get_draft().to_string();
        let merged = if draft.trim().is_empty() {
            text
        } else {
            format!("{draft}\n{text}")
        };
        app.set_draft(merged.into());
        queue::reset_recall(&mut state.borrow_mut().recall);
    }
}

fn refresh_queue_async(app: &MainWindow, state: &Rc<RefCell<State>>, session: &str) {
    let session = session.trim().to_string();
    if session.is_empty() {
        state.borrow_mut().queue_cache.clear();
        queue::publish_rows(app, &[]);
        return;
    }
    let (desktop, generation) = {
        let current = state.borrow();
        (current.desktop.clone(), current.queue_generation.clone())
    };
    request_queue_refresh(app, desktop, session, generation);
}

fn request_queue_refresh(
    app: &MainWindow,
    desktop: Arc<NativeDesktop>,
    session: String,
    generation: Arc<AtomicU64>,
) {
    let request = generation.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
    let weak = app.as_weak();
    std::thread::spawn(move || {
        let rows = desktop.list_queue_turns(&session).unwrap_or_default();
        let _ = weak.upgrade_in_event_loop(move |app| {
            if app.get_active_session_id() != session
                || generation.load(Ordering::Relaxed) != request
            {
                return;
            }
            CHAT_STATE.with(|slot| {
                let Some(state) = slot.borrow().upgrade() else {
                    return;
                };
                let mut st = state.borrow_mut();
                st.queue_cache = rows.clone();
                queue::publish_rows_with_waiting(&app, &rows, &st.waiting_turns);
                // A 插话 on a message that was still waiting here only has a
                // row to promote once the engine admits it. The strip refresh
                // is that moment; the deadline drops a promotion whose row
                // never appears (the turn started straight away instead).
                let promote = st.pending_interject.as_ref().and_then(|entry| {
                    let (pending_session, client_message_id, _) = entry;
                    (pending_session == &session)
                        .then(|| {
                            rows.iter()
                                .find(|row| &row.client_message_id == client_message_id)
                                .map(|row| row.queue_id.clone())
                        })
                        .flatten()
                });
                let desktop = st.desktop.clone();
                match promote {
                    Some(queue_id) => {
                        st.pending_interject = None;
                        let weak = app.as_weak();
                        let refresh_desktop = desktop.clone();
                        let refresh_session = session.clone();
                        let refresh_generation = st.queue_generation.clone();
                        std::thread::spawn(move || {
                            let result = desktop.interject_queue_turn(&session, &queue_id);
                            let _ = weak.upgrade_in_event_loop(move |app| {
                                match result {
                                    Ok(()) => {
                                        app.set_status("已插话，将在当前动作边界优先执行".into())
                                    }
                                    Err(error) => {
                                        app.set_status(format!("插话失败：{error}").into())
                                    }
                                }
                                // The row reads its 已插话 state from the
                                // engine snapshot, so the promotion has to
                                // read it back or the strip keeps offering a
                                // click that already landed.
                                request_queue_refresh(
                                    &app,
                                    refresh_desktop,
                                    refresh_session,
                                    refresh_generation,
                                );
                            });
                        });
                    }
                    None => {
                        let expired = st.pending_interject.as_ref().is_some_and(|entry| {
                            let (pending_session, _, since) = entry;
                            pending_session == &session
                                && since.elapsed() > std::time::Duration::from_secs(20)
                        });
                        if expired {
                            st.pending_interject = None;
                        }
                    }
                }
            });
        });
    });
}

/// 撤下一轮：取消引擎里那条还没开跑的轮次，并丢弃本窗口为它持有的订阅。
/// `refill` puts the text back into the input (编辑), otherwise it is gone.
/// The engine call is a SQLite write, so it runs on a worker; the click
/// returns immediately and the outcome lands through the event loop.
fn withdraw_queue_turn(
    app: &MainWindow,
    state: &Rc<RefCell<State>>,
    session: &str,
    queue_id: &str,
    refill: bool,
) {
    // A waiting turn has no engine row yet: withdrawing it is purely local.
    // The engine cancels the request itself once the worker returns, and the
    // bubble leaves the transcript with it.
    if let Some(client_message_id) = queue_id.strip_prefix("waiting-") {
        withdraw_waiting_turn(app, state, session, client_message_id, refill);
        return;
    }
    let (client_id, root_turn_id, desktop) = {
        let st = state.borrow();
        let row = st.queue_cache.iter().find(|row| row.queue_id == queue_id);
        (
            row.map(|row| row.client_message_id.clone())
                .unwrap_or_default(),
            row.map(|row| row.root_turn_id.clone()).unwrap_or_default(),
            st.desktop.clone(),
        )
    };
    let session = session.to_string();
    let queue_id = queue_id.to_string();
    let weak = app.as_weak();
    std::thread::spawn(move || {
        let result = desktop.withdraw_queue_turn(&session, &queue_id);
        let _ = weak.upgrade_in_event_loop(move |app| {
            CHAT_STATE.with(|slot| {
                let Some(state) = slot.borrow().upgrade() else {
                    return;
                };
                let content = match result {
                    Ok(content) => Some(content),
                    Err(error) => {
                        app.set_status(format!("撤下失败：{error}").into());
                        None
                    }
                };
                if content.is_some() && !root_turn_id.is_empty() {
                    let mut st = state.borrow_mut();
                    if st.observation.remove_turn(&root_turn_id) {
                        let timeline = st.timeline.clone();
                        let live = foreground_live(&st, &session);
                        // A running turn keys its bubble by the client request
                        // id; republishing the durable history now would append
                        // the same question as a second bubble. The observer
                        // republishes once the foreground settles.
                        st.observation.publish(&app, &timeline, live);
                    }
                }
                if content.is_some() && !client_id.is_empty() {
                    let mut st = state.borrow_mut();
                    if let Some(index) = st
                        .parked
                        .iter()
                        .position(|entry| entry.client_message_id == client_id)
                    {
                        st.parked.remove(index);
                    }
                }
                refresh_queue_async(&app, &state, &session);
                // The draft belongs to the thread on screen; another selection
                // since the click means the text stays gone from the composer.
                if refill && app.get_active_session_id() == session {
                    if let Some(text) = content.filter(|text| !text.trim().is_empty()) {
                        let draft = app.get_draft().to_string();
                        let merged = if draft.trim().is_empty() {
                            text
                        } else {
                            format!("{draft}\n{text}")
                        };
                        app.set_draft(merged.into());
                        queue::reset_recall(&mut state.borrow_mut().recall);
                    }
                }
            });
        });
    });
}

/// The composer's queue strip and the ArrowUp/ArrowDown walk over the messages
/// this thread already sent.
fn bind_queue(app: &MainWindow, state: Rc<RefCell<State>>) {
    let weak = app.as_weak();
    let state_interject = state.clone();
    app.on_queue_interject(move |queue_id| {
        let Some(app) = weak.upgrade() else { return };
        let session = app.get_active_session_id().to_string();
        if session.is_empty() {
            return;
        }
        if let Some(client_message_id) = queue_id.as_str().strip_prefix("waiting-") {
            interject_waiting_turn(&app, &state_interject, &session, client_message_id);
            return;
        }
        // 插话 is a SQLite write; run it on a worker and post the outcome back.
        let (desktop, generation) = {
            let st = state_interject.borrow();
            (st.desktop.clone(), st.queue_generation.clone())
        };
        let weak = app.as_weak();
        std::thread::spawn(move || {
            let result = desktop.interject_queue_turn(&session, queue_id.as_str());
            let _ = weak.upgrade_in_event_loop(move |app| {
                match result {
                    Ok(()) => app.set_status("已插话，将在当前动作边界优先执行".into()),
                    Err(error) => app.set_status(format!("插话失败：{error}").into()),
                }
                request_queue_refresh(&app, desktop, session, generation);
            });
        });
    });

    let weak = app.as_weak();
    let state_remove = state.clone();
    app.on_queue_remove(move |queue_id| {
        let Some(app) = weak.upgrade() else { return };
        let session = app.get_active_session_id().to_string();
        if session.is_empty() {
            return;
        }
        withdraw_queue_turn(&app, &state_remove, &session, queue_id.as_str(), false);
    });

    let weak = app.as_weak();
    let state_edit = state.clone();
    app.on_queue_edit(move |queue_id| {
        let Some(app) = weak.upgrade() else { return };
        let session = app.get_active_session_id().to_string();
        if session.is_empty() {
            return;
        }
        withdraw_queue_turn(&app, &state_edit, &session, queue_id.as_str(), true);
    });

    let weak = app.as_weak();
    let state_reorder = state.clone();
    app.on_queue_move_by(move |queue_id, delta| {
        let Some(app) = weak.upgrade() else { return };
        let session = app.get_active_session_id().to_string();
        if session.is_empty() {
            return;
        }
        let ids = state_reorder
            .borrow()
            .queue_cache
            .iter()
            .map(|row| row.queue_id.clone())
            .collect::<Vec<_>>();
        let Some(next) = queue::move_within(&ids, queue_id.as_str(), delta) else {
            // The row vanished underneath the drag: take the order from the
            // engine instead of writing back a list it no longer recognises.
            refresh_queue_async(&app, &state_reorder, &session);
            return;
        };
        if next.is_empty() {
            return;
        }
        // 拖拽排序 writes the whole order back through SQLite; run it on a
        // worker and refresh the strip once the write lands.
        let (desktop, generation) = {
            let st = state_reorder.borrow();
            (st.desktop.clone(), st.queue_generation.clone())
        };
        let weak = app.as_weak();
        std::thread::spawn(move || {
            let result = desktop.reorder_queue_turns(&session, &next);
            let _ = weak.upgrade_in_event_loop(move |app| {
                if let Err(error) = result {
                    app.set_status(format!("顺序未保存：{error}").into());
                }
                request_queue_refresh(&app, desktop, session, generation);
            });
        });
    });

    // The walk is a pure read over this thread's timeline, so it needs neither
    // the window nor the runtime: the draft it returns is what the editor shows.
    app.on_recall_history(move |direction, cursor, anchor, draft| {
        let untouched = DraftRecall {
            handled: false,
            text: draft.clone(),
            caret: draft.as_str().len() as i32,
        };
        let timeline = state.borrow().timeline.clone();
        let history = timeline.borrow().recent_user_texts(queue::RECALL_DEPTH);
        let mut st = state.borrow_mut();
        queue::recall_step(
            &mut st.recall,
            &history,
            direction,
            cursor,
            anchor,
            draft.as_str(),
        )
        .unwrap_or(untouched)
    });
}

// Mutate just the matching thread row. Runtime state must not wait for catalogue polling.
fn set_session_status(app: &MainWindow, session: &str, status: &str, phase: Phase) {
    // 轮次结束后后台命令/子智能体仍在跑：线程不算完成，改写成运行中并记住
    // 原终态，后台工作结束后由 thread_background 的定时器恢复。
    let (status, phase) = crate::thread_background::project_status(session, status, phase);
    SESSION_STATUSES.with(|slot| slot.borrow_mut().record_local(session, &status));
    // A terminal is a durable outcome, not news that expires. Always write it:
    // an aged-out notice must never swallow the row's own result.
    write_session_row(app, session, &status, phase);
    // The hot→done completion gate must see every report, including repeated
    // ones, so it sits outside the row-change branch.
    crate::completion_notice::observe_status(app, session, phase);
    if phase.terminal() {
        crate::completion_notice::mark_recent_settle(session);
        schedule_settle_decay(app);
    }
}

/// 后台工作仍在跑时写入运行中状态。不触发完成通知：这不是终态。
pub(crate) fn publish_background_status(
    app: &MainWindow,
    session: &str,
    status: &str,
    phase: Phase,
) {
    SESSION_STATUSES.with(|slot| slot.borrow_mut().record_local(session, status));
    write_session_row(app, session, status, phase);
    crate::completion_notice::observe_status(app, session, phase);
}

/// 后台工作结束：恢复覆盖前的终态。该终态早已是该线程的结果，不再报一次完成。
pub(crate) fn restore_thread_status(
    app: &MainWindow,
    session: &str,
    status: &str,
    phase: Phase,
    settled_at: f32,
) {
    SESSION_STATUSES.with(|slot| slot.borrow_mut().record_local(session, status));
    write_session_row_settled(app, session, status, phase, Some(settled_at));
}

/// Report a thread's status as read back from storage. This is an observation,
/// not an event: the run ended when it ended, so a terminal here keeps the
/// settle time the catalogue recorded (falling back to the message timestamp
/// while that is still unknown) instead of re-stamping it as "just now".
/// Without this, merely opening a finished thread turned its idle dot into a
/// fresh green check the user had already seen.
pub(crate) fn observe_history_status(
    app: &MainWindow,
    session: &str,
    status: &str,
    phase: Phase,
    observed_at: f64,
) {
    if !phase.terminal() {
        // A live phase is real news whatever its source: a running thread must
        // still show running when it is reopened mid-run.
        set_session_status(app, session, status, phase);
        return;
    }
    let recorded = app
        .get_conversations()
        .iter()
        .find(|row| row.id == session)
        .map(|row| row.runtime_ended_at)
        .unwrap_or(0.0);
    write_session_row_settled(
        app,
        session,
        status,
        phase,
        Some(history_settle_time(recorded, observed_at)),
    );
    // Reading a finished thread back is an observation, not an event: it must
    // not start a celebration timer or re-fence the local status projection.
}

/// The settle time to present for a terminal reported from history. The
/// catalogue's recorded time wins; while it is still unknown (0) the message's
/// own timestamp stands in, which is still far better than "now": anything
/// older than this window stays a seen, idle thread instead of flashing a new
/// green check.
fn history_settle_time(recorded: f32, observed_at: f64) -> f32 {
    if recorded > 0.0 {
        recorded
    } else {
        observed_at as f32
    }
}

/// Retire the *notice* for one settlement without touching the row. The status
/// fence is released so a later catalogue read (or another instance's new run)
/// can be adopted, and the completion gate resets for the next turn. The row
/// keeps its durable outcome.
fn release_settle_fence(app: &MainWindow, session: &str) {
    SESSION_STATUSES.with(|slot| slot.borrow_mut().forget(session));
    crate::completion_notice::observe_status(app, session, Phase::Idle);
}

fn write_session_row(app: &MainWindow, session: &str, status: &str, phase: Phase) {
    write_session_row_settled(app, session, status, phase, None);
}

thread_local! {
    /// 每条线程最后一次「已经通知过工作目录结算」的持久化结算时刻。
    /// 观察者每次轮询都会把已结束那条线程的终态重新投影一遍，没有这道闸
    /// 就会每轮都触发一次整棵工作目录树的重列。
    static WORKDIR_SETTLE_FENCE: RefCell<std::collections::HashMap<String, f32>> =
        RefCell::new(std::collections::HashMap::new());
}

/// Ask the working directory to settle once per real terminal.
///
/// A live transition carries no settle time of its own and is always news. A
/// terminal read back from storage carries the turn's own timestamp, and the
/// durable poll re-reports that same value every tick — those repeats must not
/// re-list the tree.
fn note_workdir_settle(app: &MainWindow, session: &str, phase: Phase, settled_at: Option<f32>) {
    if !phase.terminal() {
        WORKDIR_SETTLE_FENCE.with(|slot| slot.borrow_mut().remove(session));
        return;
    }
    let Some(stamp) = settled_at else {
        crate::workspace_files::note_execution_finished(app);
        return;
    };
    let repeat = WORKDIR_SETTLE_FENCE.with(|slot| {
        let mut settled = slot.borrow_mut();
        if settled.get(session) == Some(&stamp) {
            return true;
        }
        settled.insert(session.to_string(), stamp);
        false
    });
    if !repeat {
        crate::workspace_files::note_execution_finished(app);
    }
}

/// Write one thread row. `settled_at` is the moment the turn actually ended:
/// `None` means "this just happened here" (a live transition), while `Some`
/// carries the settle time read back from storage. The distinction is what
/// keeps opening a finished thread from re-stamping its completion as news.
fn write_session_row_settled(
    app: &MainWindow,
    session: &str,
    status: &str,
    phase: Phase,
    settled_at: Option<f32>,
) {
    let rows = app.get_conversations();
    if let Some(index) = rows.iter().position(|row| row.id == session) {
        if let Some(mut row) = rows.row_data(index) {
            // The phrase is free-form; the phase is what every view reads. The
            // settle time travels with a terminal so a catalogue read that
            // arrives later can still tell whether the mark is news.
            let ended_at = if phase.terminal() {
                settled_at.unwrap_or_else(|| crate::native_chat::settled_now() as f32)
            } else {
                0.0
            };
            if row.runtime_status != status
                || row.runtime_phase != phase.code()
                || row.runtime_ended_at != ended_at
            {
                row.runtime_status = status.into();
                row.runtime_phase = phase.code();
                row.runtime_ended_at = ended_at;
                rows.set_row_data(index, row);
                update_active_thread_filter_model(app, &rows);
                crate::navigation_ui::project(app);
            }
        }
    }
    // The sidebar tree snapshots the conversation list, so it needs its own
    // point update; the periodic catalogue poll is only a backstop, not the
    // path a live transition should wait for.
    crate::navigation_ui::update_thread_status(app, session, status, phase, settled_at);
    // A terminal is the authoritative "this run is over" signal. Every
    // completion path writes it here, so the working directory catches up on
    // the artifacts even when this window never pumped the turn's stream
    // (a goal round, background work ending, a thread opened afterwards).
    // Repeated projections of the same stored terminal are fenced out.
    note_workdir_settle(app, session, phase, settled_at);
}

/// Settled news is short-lived; the row's outcome is not. This timer expires
/// only the companion/toast/fence bookkeeping, never the durable terminal,
/// and stops as soon as no news is pending so an idle app owns no timer.
const SETTLE_DECAY_TICK: Duration = Duration::from_millis(500);
/// Upper bound on any single loading flag. A flag wedged past this (a worker
/// that never returned, an event-loop callback that never ran) is treated as
/// stale so the next interaction self-heals instead of being silently eaten.
const LOADING_STALE: Duration = Duration::from_secs(30);

thread_local! {
    static SETTLE_DECAY: Timer = Timer::default();
}

fn schedule_settle_decay(app: &MainWindow) {
    let weak = app.as_weak();
    SETTLE_DECAY.with(|timer| {
        if timer.running() {
            return;
        }
        timer.start(TimerMode::Repeated, SETTLE_DECAY_TICK, move || {
            let Some(app) = weak.upgrade() else {
                return;
            };
            let (expired, pending) = crate::completion_notice::expire_recent_settles();
            for session in &expired {
                release_settle_fence(&app, session);
            }
            if !expired.is_empty() {
                crate::companion_pet::sync(&app);
            }
            // Nothing left to expire: an idle app owns no timer.
            if !pending {
                SETTLE_DECAY.with(|timer| timer.stop());
            }
        });
    });
}

// Keep the work-dock activity control in sync without inspecting message text.
// This mirrors the web task list: running wins over pending, and only running
// or pending threads contribute to the count and optional list filter.
fn update_active_thread_filter(app: &MainWindow, rows: impl IntoIterator<Item = Conversation>) {
    let mut count = 0;
    let mut running_count = 0;
    let mut running = false;
    for row in rows {
        // The phase decides what the reader sees in the title; a queued thread
        // counts as work in flight but not as a running one.
        match Phase::from_code(row.runtime_phase) {
            Phase::Running => {
                running = true;
                running_count += 1;
                count += 1;
            }
            Phase::Pending | Phase::Inquiry => count += 1,
            _ => {}
        }
    }
    app.set_active_thread_count(count);
    app.set_title_running_count(running_count);
    app.set_active_thread_status(
        if running {
            "running"
        } else if count > 0 {
            "pending"
        } else {
            "idle"
        }
        .into(),
    );
}

fn update_active_thread_filter_model(app: &MainWindow, rows: &ModelRc<Conversation>) {
    update_active_thread_filter(app, rows.iter());
}

fn bind_stop(app: &MainWindow, state: Rc<RefCell<State>>) {
    let weak = app.as_weak();
    app.on_stop_generation(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_cloud_chat_active() {
            crate::cloud_threads::cancel(&app, state.borrow().desktop.clone());
            return;
        }
        if app.get_stopping() {
            return;
        }
        let session = app.get_active_session_id().to_string();
        // Branch 1: a stream owned by this process is cancelled in place, so
        // the borrowed state must be released before the projection below. The
        // `current` guard lives to the end of this closure, hence the status is
        // handed out of the block instead of reprojected while it is held — a
        // second `borrow_mut`/`borrow` here aborts the process.
        let mut stopped: Option<(String, String, Phase)> = None;
        let mut stopped_submission = false;
        {
            let mut current = state.borrow_mut();
            // A message the user is still waiting to send belongs to the run
            // being stopped: it must not go out right after the stop. Its
            // bubble and its strip row leave the window together.
            let held: Vec<String> = current
                .waiting_turns
                .iter()
                .filter(|turn| turn.session == session)
                .map(|turn| turn.client_message_id.clone())
                .collect();
            if !held.is_empty() {
                current.waiting_turns.retain(|turn| turn.session != session);
                let mut timeline = current.timeline.borrow_mut();
                let mut removed = false;
                for client_message_id in &held {
                    removed |= timeline.remove_live_turn(client_message_id);
                }
                if removed {
                    publish_timeline_passive(&app, &timeline);
                }
                drop(timeline);
                queue::publish_rows_with_waiting(
                    &app,
                    &current.queue_cache,
                    &current.waiting_turns,
                );
            }
            if current
                .submitting
                .as_ref()
                .is_some_and(|pending| pending.session == session)
            {
                let pending = current.submitting.take().unwrap();
                pending.cancelled.store(true, Ordering::Release);
                current.cancelling_submission = Some(CancellingSubmission {
                    session: pending.session.clone(),
                    client_message_id: pending.client_message_id.clone(),
                    control_settled: false,
                    stream_settled: false,
                });
                let mut timeline = current.timeline.borrow_mut();
                timeline.remove_live_turn(&pending.client_message_id);
                publish_timeline_passive(&app, &timeline);
                crate::chat_split::release_live(&app, &session);
                stopped_submission = true;
            }
            if let Some(active) = current.active.as_mut() {
                app.set_stopping(true);
                active.stream.cancel();
                active.set_state("已停止", Phase::Stopped);
                active.timeline.borrow_mut().flush();
                stopped = Some((
                    active.session.clone(),
                    active.state().to_string(),
                    active.phase,
                ));
            }
        }
        if let Some((stopped_session, stopped_status, stopped_phase)) = stopped {
            set_session_status(&app, &stopped_session, &stopped_status, stopped_phase);
            app.set_status("正在停止…".into());
        } else if stopped_submission || app.get_busy() || app.get_goal_active() {
            app.set_stopping(true);
            if stopped_submission {
                app.set_busy(false);
                app.set_activity_running(false);
                set_session_status(&app, &session, "已停止", Phase::Stopped);
            }
            let desktop = state.borrow().desktop.clone();
            let cancel_session = session.clone();
            let weak = app.as_weak();
            let waits_for_submission_stream = stopped_submission;
            std::thread::spawn(move || {
                let result = desktop.cancel_chat(&cancel_session);
                let _ = weak.upgrade_in_event_loop(move |app| {
                    // A stopped submission can return a stream only after this
                    // control request did. Keep the composer fenced until that
                    // stream was cancelled and drained too; otherwise its
                    // session-wide cancellation can hit a new request
                    // submitted in the gap. Every other outcome — including an
                    // error and a thread switch mid-cancel — must drop the
                    // fence, or the stop button stays inert on the next visit.
                    if !waits_for_submission_stream {
                        app.set_stopping(false);
                    }
                    if app.get_active_session_id() == cancel_session {
                        match result {
                            Err(error) => app.set_status(format!("无法停止：{error}").into()),
                            Ok(()) => {
                                app.set_goal_active(false);
                                app.invoke_refresh_chat();
                            }
                        }
                    }
                    CHAT_STATE.with(|slot| {
                        if let Some(state) = slot.borrow().upgrade() {
                            settle_cancelling_submission(
                                &app,
                                &state,
                                &cancel_session,
                                "",
                                true,
                                false,
                            );
                        }
                    });
                });
            });
        }
        // Cancelling a thread also cancels its queued turns, so this window
        // drops their subscribers. The strip is re-read off the UI thread: the
        // pump may already have stopped, and a stale row would invite a click
        // on a turn the engine no longer has.
        {
            let mut current = state.borrow_mut();
            current.parked.retain(|entry| entry.session != session);
        }
        let desktop = state.borrow().desktop.clone();
        let weak = app.as_weak();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(500));
            let rows = desktop.list_queue_turns(&session).unwrap_or_default();
            let _ = weak.upgrade_in_event_loop(move |app| {
                if app.get_active_session_id() == session {
                    queue::publish_rows(&app, &rows);
                }
            });
        });
    });
}

/// Banner clock text: leading zero units are dropped so a fresh goal reads
/// seconds only and a marathon one reads hours.
fn goal_elapsed(seconds: i64) -> String {
    let hours = seconds / 3600;
    let minutes = (seconds % 3600) / 60;
    let rest = seconds % 60;
    if hours > 0 {
        format!("{hours}小时{minutes}分{rest}秒")
    } else if minutes > 0 {
        format!("{minutes}分{rest}秒")
    } else {
        format!("{rest}秒")
    }
}

/// Every goal clock write goes through here so the numeric seconds and the
/// formatted label can never disagree.
pub(crate) fn set_goal_clock(app: &MainWindow, seconds: i32) {
    app.set_goal_seconds(seconds);
    app.set_goal_elapsed(goal_elapsed(seconds as i64).into());
}

/// Local one-second tick. The backend observer pushes durable goal updates,
/// but only while it is allowed to run; this keeps the banner counting during
/// a foreground generation and corrects itself on the next durable update.
pub(super) fn start_goal_clock(app: slint::Weak<MainWindow>) {
    let should_start = GOAL_CLOCK_ARMED.with(|armed| {
        if armed.get() {
            false
        } else {
            armed.set(true);
            true
        }
    });
    if should_start {
        tick_goal_clock(app);
    }
}

fn tick_goal_clock(app: slint::Weak<MainWindow>) {
    slint::Timer::single_shot(Duration::from_secs(1), move || {
        let Some(app) = app.upgrade() else { return };
        if !app.get_goal_active() || app.get_goal_paused() || app.get_goal_objective().is_empty() {
            // Do not keep a recursive one-second wake-up alive for every
            // ordinary idle thread.  A goal update explicitly arms the clock
            // again when it becomes active.
            GOAL_CLOCK_ARMED.with(|armed| armed.set(false));
            return;
        }
        set_goal_clock(&app, app.get_goal_seconds() + 1);
        tick_goal_clock(app.as_weak());
    });
}

/// Goal banner controls reuse the slash-command pipeline: the work runs on a
/// worker, the outcome lands as feedback plus a refresh, and the refresh or
/// the observer goal tick corrects the banner state.
fn run_goal_command(
    app: &MainWindow,
    state: Rc<RefCell<State>>,
    session: String,
    command: NativeChatCommand,
) {
    let desktop = state.borrow().desktop.clone();
    let weak = app.as_weak();
    std::thread::spawn(move || {
        let result = desktop.execute_chat_command(&session, command);
        let _ = weak.upgrade_in_event_loop(move |app| {
            app.set_command_pending(false);
            if app.get_active_session_id() != session {
                return;
            }
            match result {
                Ok(message) => {
                    app.set_command_feedback(message.into());
                    app.invoke_refresh_chat();
                }
                Err(error) => app.set_command_feedback(format!("命令执行失败：{error}").into()),
            }
        });
    });
}

fn bind_goal(app: &MainWindow, state: Rc<RefCell<State>>) {
    let weak = app.as_weak();
    let state_save = state.clone();
    app.on_goal_save(move |objective| {
        let Some(app) = weak.upgrade() else { return };
        let objective = objective.trim().to_string();
        if objective.is_empty() {
            return;
        }
        let session = app.get_active_session_id().to_string();
        if session.is_empty() || app.get_command_pending() {
            return;
        }
        app.set_command_pending(true);
        app.set_goal_editing(false);
        run_goal_command(
            &app,
            state_save.clone(),
            session,
            NativeChatCommand::GoalEdit(objective),
        );
    });
    let weak = app.as_weak();
    let state_toggle = state.clone();
    app.on_goal_pause_toggle(move || {
        let Some(app) = weak.upgrade() else { return };
        let session = app.get_active_session_id().to_string();
        if session.is_empty() || app.get_command_pending() {
            return;
        }
        let command = if app.get_goal_paused()
            || app.get_goal_phase() == "blocked"
            || app.get_goal_activation() == "disarmed"
        {
            NativeChatCommand::GoalResume
        } else {
            NativeChatCommand::GoalPause
        };
        app.set_command_pending(true);
        run_goal_command(&app, state_toggle.clone(), session, command);
    });
    let weak = app.as_weak();
    app.on_goal_clear(move || {
        let Some(app) = weak.upgrade() else { return };
        let session = app.get_active_session_id().to_string();
        if session.is_empty() || app.get_command_pending() {
            return;
        }
        app.set_command_pending(true);
        app.set_goal_editing(false);
        run_goal_command(&app, state.clone(), session, NativeChatCommand::GoalClear);
    });
}

pub(crate) fn resume_rendering(app: &MainWindow) {
    if !app.get_cloud_chat_active() {
        app.invoke_native_thread_update_ready();
        app.invoke_split_thread_update_ready();
        CHAT_STATE.with(|slot| {
            let Some(state) = slot.borrow().upgrade() else {
                return;
            };
            let has_work = {
                let state = state.borrow();
                state.active.is_some() || !state.background.is_empty() || !state.parked.is_empty()
            };
            if has_work {
                pump_stream(app, &state);
                let restart = {
                    let state = state.borrow();
                    !state.timer.running()
                        && (state.active.is_some()
                            || !state.background.is_empty()
                            || !state.parked.is_empty())
                };
                if restart {
                    start_timer(app, state.clone());
                }
            }
        });
    }
    app.window().request_redraw();
}

fn start_timer(app: &MainWindow, state: Rc<RefCell<State>>) {
    let weak = app.as_weak();
    // The timer belongs to State: a weak callback avoids retaining the runtime
    // after the native window closes during a stream.
    let callback_state = Rc::downgrade(&state);
    state
        .borrow()
        .timer
        .start(TimerMode::Repeated, Duration::from_millis(33), move || {
            let (Some(app), Some(state)) = (weak.upgrade(), callback_state.upgrade()) else {
                return;
            };
            pump_stream(&app, &state);
        });
    start_stopwatch(app, &state);
}

/// 过程条右侧的耗时由自己的定时器推进，不跟着工具条目一起动。
///
/// 250ms 的采样只为一件事：整秒跳变尽快落到屏幕上。没有跳变的那几拍只做一次
/// 标签比较就返回，不发布、不重画；轮次结束后定时器停下，不再空转。
fn start_stopwatch(app: &MainWindow, state: &Rc<RefCell<State>>) {
    let weak = app.as_weak();
    let callback_state = Rc::downgrade(state);
    state
        .borrow()
        .stopwatch
        .start(TimerMode::Repeated, Duration::from_millis(250), move || {
            let (Some(app), Some(state)) = (weak.upgrade(), callback_state.upgrade()) else {
                return;
            };
            let foreground = {
                let state = state.borrow();
                for turn in state.background.iter() {
                    turn.timeline.borrow_mut().tick_elapsed();
                }
                state.active.as_ref().and_then(|turn| {
                    turn.timeline
                        .borrow_mut()
                        .tick_elapsed()
                        .then(|| (turn.session.clone(), turn.timeline.clone()))
                })
            };
            let Some((session, timeline)) = foreground else {
                return;
            };
            publish_live_frame(&app, &session, &timeline.borrow());
        });
}

fn pump_stream(app: &MainWindow, state: &Rc<RefCell<State>>) {
    let state_ref = Rc::clone(state);
    let mut state = state.borrow_mut();
    // Cloned before the active borrow so the reducer can hold the
    // timeline while the stream is polled.
    let timeline = state.timeline.clone();
    let desktop = state.desktop.clone();
    // ---- parked submissions ----
    // A parked turn stays silent until the engine starts its own root
    // turn, so the first parked stream that speaks is the turn that just
    // began: it takes the live slot, and whatever it had already
    // emitted replays through the normal pump below.
    let active_session = app.get_active_session_id().to_string();
    let mut promote: Option<ParkedTurn> = None;
    let mut parked_moved = false;
    let mut index = 0usize;
    while index < state.parked.len() {
        let signal = match state.parked.get_mut(index) {
            Some(entry) => drain_entry(entry, &active_session),
            None => break,
        };
        match signal {
            EntrySignal::Quiet => index += 1,
            EntrySignal::Announced => {
                queue::schedule_due(&mut state.queue_due, Duration::from_millis(250));
                index += 1;
            }
            EntrySignal::Ready => {
                if state.active.is_some() {
                    // The slot is still held: the event stays buffered
                    // in the entry and attaches when the turn settles.
                    break;
                }
                promote = state.parked.remove(index);
                parked_moved = true;
                break;
            }
            EntrySignal::Settled | EntrySignal::Failed(_) => {
                if let EntrySignal::Failed(message) = signal {
                    app.set_status(message.into());
                }
                state.parked.remove(index);
                parked_moved = true;
                queue::schedule_due(&mut state.queue_due, Duration::from_millis(0));
                break;
            }
        }
    }
    let mut pending: VecDeque<NativeChatEvent> = VecDeque::new();
    if let Some(entry) = promote {
        let session = entry.session.clone();
        let content = entry.content.clone();
        pending = entry.prelude.into();
        {
            let mut live = timeline.borrow_mut();
            if entry.settles_inquiry {
                live.settle_answered_inquiry();
            }
            let row = live.begin_turn(&entry.client_message_id, &content);
            echo_image_attachments(&app, &desktop, &mut live, row, &content, &entry.images);
            live.set_turn_status("请求中", 0);
            publish_timeline(&app, &live);
            drop(live);
        }
        let mut output = TurnOutput::new(session.clone(), timeline.clone());
        if let Some((explanation, steps)) = state.plans.get(&session) {
            output.plan_explanation = explanation.clone();
            output.plan_steps = steps.clone();
        }
        state.active = Some(Active {
            stream: entry.stream,
            output,
            client_message_id: entry.client_message_id,
        });
        app.set_busy(true);
        app.set_stopping(false);
        app.set_follow_output(true);
        app.set_activity_running(true);
        set_session_status(&app, &session, "正在生成…", Phase::Running);
        queue::schedule_due(&mut state.queue_due, Duration::from_millis(0));
    }
    if parked_moved || queue::due_arrived(&mut state.queue_due) {
        // Promotion is the point at which the request owns the live
        // slot. Hide its queue card immediately; the next refresh will
        // still use the engine snapshot for every other row.
        let promoted_client_id = state
            .active
            .as_ref()
            .map(|active| active.client_message_id.clone());
        if let Some(client_message_id) = promoted_client_id {
            queue::without_client_id(&mut state.queue_cache, client_message_id.as_str());
            queue::publish_rows_with_waiting(&app, &state.queue_cache, &state.waiting_turns);
        }
        let queue_generation = state.queue_generation.clone();
        request_queue_refresh(
            &app,
            desktop.clone(),
            active_session.clone(),
            queue_generation,
        );
    }
    // ---- the thread on screen ----
    let mut visible_done = false;
    if let Some(mut active) = state.active.take() {
        visible_done = drive_turn(app, &mut state, &mut active, &mut pending, true);
        if !visible_done {
            state.active = Some(active);
        }
    } else {
        // A parked subscriber of another thread can never be pumped from here,
        // and its bounded channel would only back-pressure the engine, so it
        // goes with the thread that was left behind.
        state.parked.retain(|entry| entry.session == active_session);
    }
    // ---- the threads the user left ----
    // Their streams stay attached: the runtime keeps writing into the same
    // reducer, so a thought and an answer keep growing off screen and coming
    // back shows the frame that is current at that instant. None of it reaches
    // the window — `visible` is what keeps a background frame out of the
    // transcript, the composer busy state and the plan dock.
    let mut background_index = 0;
    while background_index < state.background.len() {
        let mut active = state.background.remove(background_index);
        let done = drive_turn(app, &mut state, &mut active, &mut VecDeque::new(), false);
        if !done {
            state.background.insert(background_index, active);
            background_index += 1;
        }
    }
    let idle = state.active.is_none() && state.background.is_empty() && state.parked.is_empty();
    let durable_busy = state.observation.durable_busy();
    if idle {
        // Nothing left to pump: release the running state and stop the timer
        // until the next submission. The durable snapshot may already show a
        // successor turn (a goal round), and only it can say so — clearing the
        // flag here would let the next message run straight into the engine's
        // queue.
        if app.get_busy() && !durable_busy {
            app.set_busy(false);
            app.set_activity_running(false);
        }
        state.timer.stop();
        state.stopwatch.stop();
    }
    drop(state);
    if visible_done && !durable_busy {
        // The thread is free again: the message the user typed while it was
        // busy can finally go out. It was never submitted, so the engine
        // cannot have parked it — it simply waited in the composer. A durable
        // row that still shows work means the runtime moved on to the next
        // round, and the observer releases the waiting turn once that settles.
        release_next_waiting_turn(app, &state_ref);
    }
}

/// Pump one live turn: drain its stream into its own reducer and, when its
/// thread is the one on screen, publish the frame.
///
/// `visible` is the whole difference between the foreground turn and a turn the
/// user left behind: both reduce events into their own rows the same way, but
/// only the visible one may touch the transcript model, the composer busy
/// state, the plan dock and the follow-tail revision. That separation is what
/// lets a thread keep streaming while another thread is on screen.
///
/// Returns whether the turn finished (its stream closed).
fn drive_turn(
    app: &MainWindow,
    state: &mut State,
    active: &mut Active,
    pending: &mut VecDeque<NativeChatEvent>,
    visible: bool,
) -> bool {
    // The reducer of this turn, never the one on screen: a turn whose thread
    // the user left must keep growing its own rows.
    let timeline = active.timeline.clone();
    let desktop = state.desktop.clone();
    let last_plan_view = state.plan_view.clone();
    let started = Instant::now();
    let mut done = false;
    let mut dirty = false;
    if visible {
        app.set_stream_max_backlog(
            app.get_stream_max_backlog()
                .max(active.stream.pending_events() as i32),
        );
    }
    // One frame spends more time only when the stream is actually backed up,
    // and a text frame earns an extra slice on top: reasoning and the answer
    // must never sit in the queue behind tool plumbing. The hard cap keeps
    // input, selection and scrolling responsive through a burst.
    let mut budget = frame_budget(active.stream.pending_events() + pending.len());
    let mut processed = 0usize;
    loop {
        // A promoted parked turn may already hold events; they replay
        // first so the handover never loses a token.
        let event = match pending.pop_front() {
            Some(event) => event,
            None => match active.stream.try_recv() {
                Ok(Some(event)) => event,
                Ok(None) => break,
                Err(error) => {
                    if visible {
                        app.set_status(error.into());
                    }
                    active.set_state("执行失败", Phase::Error);
                    active.settlement_failed = true;
                    done = true;
                    break;
                }
            },
        };
        if is_text_frame(&event) {
            budget = (budget + TEXT_FRAME_EXTENSION).min(FRAME_HARD_CAP);
        }
        match event {
            NativeChatEvent::Event(event) => {
                update_active_stats(active, &event);
                if visible {
                    apply_context_usage(
                        &app,
                        wunder_desktop::NativeContextUsage::from_value(&event),
                    );
                }
                // Cloud queue visibility (§4.4.4): `cloud_queue`
                // incremental events carry the waiting position for the
                // turn; any other streamed event means the turn is
                // progressing again, so the banner hides.
                if event["event"].as_str() == Some("cloud_queue") {
                    let data = &event["data"];
                    let position = data["position"].as_i64().unwrap_or(0);
                    let queue_session = data["session_id"].as_str().unwrap_or("");
                    if queue_session.is_empty() || queue_session == active.session {
                        if visible {
                            app.set_cloud_queue_position(position.clamp(0, i32::MAX as i64) as i32);
                        }
                        active.set_state(
                            format!("模型请求正在排队 · 前方 {position} 个任务"),
                            Phase::Pending,
                        );
                    }
                } else if visible && app.get_cloud_queue_position() >= 0 {
                    app.set_cloud_queue_position(-1);
                }
                // A gate request carries the id the engine parked for this
                // turn. Queue it per thread and show only the oldest one; the
                // runtime is already waiting, so this is the only chance to
                // answer it.
                if event["event"].as_str() == Some("approval_request") {
                    if let Some(approval) = approval_from_payload(event_data(&event)) {
                        let session = active.session.clone();
                        let desktop = state.desktop.clone();
                        let queue = state.approvals.entry(session.clone()).or_default();
                        if !queue.iter().any(|entry| entry.id == approval.id) {
                            while queue.len() >= MAX_PENDING_APPROVALS {
                                let Some(stale) = queue.pop_front() else {
                                    break;
                                };
                                let _ = desktop.decide_chat_approval(&session, &stale.id, "deny");
                            }
                            queue.push_back(approval);
                        }
                        if app.get_active_session_id() == session.as_str() {
                            publish_approval(&app, &session, &state);
                        }
                    }
                } else if matches!(
                    event["event"].as_str(),
                    Some("approval_result" | "approval_resolved")
                ) {
                    let approval_id = event_data(&event)["approval_id"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string();
                    if !approval_id.is_empty() {
                        let session = active.session.clone();
                        let mut emptied = false;
                        if let Some(queue) = state.approvals.get_mut(&session) {
                            queue.retain(|entry| entry.id != approval_id);
                            emptied = queue.is_empty();
                        }
                        if emptied {
                            state.approvals.remove(&session);
                        }
                        if app.get_active_session_id() == session.as_str() {
                            publish_approval(&app, &session, &state);
                        }
                    }
                }
                // The 问询面板 tool publishes its questions once and the
                // turn ends right after, so the card is driven straight
                // from this event rather than from the per-frame flush.
                // The stream wraps every payload as
                // `{session_id, timestamp, data}`, so the questions sit
                // one level deeper than the raw emit.
                if event["event"].as_str() == Some("question_panel") {
                    if let Some(panel) = inquiry_from_payload(event_data(&event)) {
                        let session = active.session.clone();
                        // One live panel per thread, and threads are
                        // bounded by the conversation list; drop the
                        // oldest extras rather than grow without limit.
                        if state.inquiries.len() > 64 {
                            state.inquiries.clear();
                        }
                        let mut panel = panel;
                        panel.inquiry_turn_id = event_data(&event)
                            .get("turn_id")
                            .and_then(Value::as_str)
                            .or_else(|| event.get("turn_id").and_then(Value::as_str))
                            .unwrap_or_default()
                            .to_string();
                        let key = panel.consumption_key(&session);
                        let mut parked = false;
                        if !inquiry_was_consumed(&state, &key) {
                            state.inquiries.insert(session.clone(), panel);
                            parked = true;
                        }
                        if parked {
                            // The panel is the turn's state from this frame on:
                            // the engine ends the turn as waiting_input right
                            // after publishing it. Say so now so a background
                            // thread never paints 任务完成 between these frames.
                            active.set_state("等待用户输入", Phase::Inquiry);
                            dirty = true;
                        }
                        app.set_title_inquiry_count(state.inquiries.len() as i32);
                        if app.get_active_session_id() == session.as_str() {
                            publish_inquiry(&app, &session, &state);
                        }
                    }
                } else if event["event"].as_str() == Some("question_panel_clear") {
                    let session = active.session.clone();
                    state.inquiries.remove(&session);
                    if app.get_active_session_id() == session.as_str() {
                        publish_inquiry(&app, &session, &state);
                    }
                }
                let applied = {
                    let mut live = timeline.borrow_mut();
                    apply_event(active, &mut live, &event)
                };
                match applied {
                    Ok(changed) => dirty |= changed,
                    Err(error) => {
                        if visible {
                            app.set_status(error.into());
                        }
                        active.set_state("执行失败", Phase::Error);
                        active.settlement_failed = true;
                        done = true;
                    }
                }
                // A compaction that finished in this turn turns the context
                // gauge red immediately; the snapshot keeps it red after a
                // restart and on thread switches.
                if visible && active.compacted && !app.get_context_compacted() {
                    app.set_context_compacted(true);
                    dirty = true;
                }
            }
            NativeChatEvent::Queued => {
                active.set_state("任务已排队…", Phase::Pending);
                dirty = true;
                // Another device (or a goal round) held the thread, so
                // this turn went into the queue after all: show it.
                queue::schedule_due(&mut state.queue_due, Duration::from_millis(0));
            }
            NativeChatEvent::Failed(error) => {
                if visible {
                    app.set_status(error.clone().into());
                    app.set_cloud_queue_position(-1);
                }
                // The stream failed outside the structured event path,
                // so the sentence is the only diagnosis there is.
                timeline
                    .borrow_mut()
                    .upsert_error(&crate::error_card::generic(&error));
                active.set_state("执行失败", Phase::Error);
                active.settlement_failed = true;
                done = true;
            }
            NativeChatEvent::Finished => {
                done = true;
                if visible {
                    app.set_cloud_queue_position(-1);
                }
            }
        }
        processed += 1;
        if done || processed >= FRAME_EVENT_CAP || started.elapsed() >= budget {
            break;
        }
    }
    // 过程条右侧的耗时由秒表自己的定时器推进（见 start_stopwatch）：泵只在
    // 有事件时重画，不再为了让数字走而每 33ms 也做一次秒表采样。
    if dirty || done {
        // One frame flush: the active tail block and the measured
        // cells, never the whole history.
        let mut live = timeline.borrow_mut();
        live.flush();
        live.set_turn_status(active.state(), active.user_round);
        publish_live_frame(app, &active.session, &live);
        if visible {
            app.set_stream_bytes(live.body_len().min(i32::MAX as usize) as i32);
        }
        drop(live);
        set_session_status(app, &active.session, active.state(), active.phase);
        // Plan state is session data, not view state: the cache moves even
        // when this turn is off screen, because it is what seeds the thread's
        // next turn. A message queued behind this one must not start with a
        // hole where the checklist was.
        sync_plan_cache(
            &mut state.plans,
            &active.session,
            &active.plan_explanation,
            &active.plan_steps,
        );
        if visible {
            // Status dock: capsule state plus plan progress. The projection
            // records which thread's plan the rows hold, so a switch or a
            // reset can never leave a signature claiming rows that are gone.
            state.plan_view = Some(publish_activity(app, active, last_plan_view.as_ref()));
        }
    }
    if done {
        // The engine denies whatever this turn still had parked; the card
        // must not outlive the wait it belonged to.
        state.approvals.remove(&active.session);
        if app.get_active_session_id() == active.session.as_str() {
            publish_approval(app, &active.session, &state);
        }
        if active.state() == "正在生成…" {
            active.set_state("输出已结束", Phase::Done);
        }
        let settle = active.settle();
        // Markdown is intentionally parsed once, after the terminal
        // event; the frozen block keeps its parsed form from here on.
        let mut live = timeline.borrow_mut();
        live.finish(settle);
        live.set_turn_status(active.state(), active.user_round);
        live.flush();
        publish_live_frame(app, &active.session, &live);
        drop(live);
        crate::chat_split::finish_live(app, &active.session);
        set_session_status(app, &active.session, active.state(), active.phase);
        // A thread that settles off screen keeps its own row state; the window
        // belongs to whichever thread is on screen, so only the visible turn
        // may release the composer. The pump decides when the timer stops.
        if visible {
            app.set_stopping(false);
            let durable_busy = state.observation.durable_busy();
            if !durable_busy {
                app.set_busy(false);
                app.set_activity_running(false);
            }
        }
        // With parked submissions still waiting the pump keeps running:
        // the engine starts the successor as soon as this lease drops,
        // and the next tick hands it the live slot.
        crate::workspace_files::execution_finished(app, desktop.clone());
    }
    if visible {
        app.set_stream_max_ui_ms(
            app.get_stream_max_ui_ms()
                .max(started.elapsed().as_secs_f32() * 1000.0),
        );
    }
    done
}

/// Feed one reasoning chunk to the timeline, by position when the sender
/// addressed it.
///
/// The runtime publishes every chunk on two lanes, and the offset-addressed
/// tail always leaves first. Blind appending therefore wrote the chunk that the
/// tail had just applied a second time — the duplicated first token a thought
/// showed for as long as the round ran. Applying both lanes at the same cursor
/// makes the second arrival a no-op instead. A chunk without a cursor (an older
/// or replayed frame) keeps the plain append it always had.
fn apply_reasoning_chunk(
    timeline: &mut crate::timeline::Timeline,
    item_id: &str,
    data: &Value,
    text: &str,
) -> Result<bool, String> {
    match data["reasoning_offset"].as_u64() {
        Some(offset) if !item_id.is_empty() => {
            timeline.apply_reasoning_delta(item_id, offset as usize, text)
        }
        _ => {
            timeline.append_reasoning_item(item_id, text)?;
            Ok(true)
        }
    }
}

/// Reduce one runtime event into the live turn. `output` carries the turn's
/// statistics and identity, `timeline` the rows; they are passed separately so
/// a single call holds one mutable borrow of each.
fn apply_event(
    active: &mut TurnOutput,
    timeline: &mut crate::timeline::Timeline,
    event: &Value,
) -> Result<bool, String> {
    let raw_kind = event["event"].as_str().unwrap_or("");
    let envelope = &event["data"];
    let data = if envelope.get("tool").is_some() || envelope.get("tool_name").is_some() {
        envelope
    } else {
        envelope.get("data").unwrap_or(envelope)
    };
    // The runtime collapses every online *_delta frame into thread_item_delta
    // and keeps the semantic type in data.source_event.
    let kind = if raw_kind == "thread_item_delta" {
        data["source_event"].as_str().unwrap_or(raw_kind)
    } else {
        raw_kind
    };
    // Subagent control events carry the child's session_id, so the plain
    // session filter below would drop them; they belong to the parent turn and
    // say so through parent_session_id when one is present.
    let subagent_control = matches!(
        raw_kind,
        "subagent_dispatch_item_update"
            | "subagent_status"
            | "subagent_dispatch_finish"
            | "subagent_close"
            | "subagent_interrupt"
            | "subagent_resume"
    );
    if subagent_control {
        if data["parent_session_id"]
            .as_str()
            .is_some_and(|id| id != active.session)
        {
            return Ok(false);
        }
    } else if data["session_id"]
        .as_str()
        .is_some_and(|id| id != active.session)
    {
        return Ok(false);
    }
    // The engine names the turn as soon as it accepts it. Recording that name
    // lets the durable history replace the bubble already on screen instead of
    // adding a second one for the same message.
    // A turn that settled badly — failed or stopped by the user — freezes its
    // tail: nothing, not even a late `final`, may reopen it.
    if matches!(active.phase, Phase::Error | Phase::Stopped)
        || (active.terminal
            && kind != "native_execution_started"
            && (active.failed() || kind != "final"))
    {
        return Ok(false);
    }
    if let Some(round) = data["user_round"]
        .as_i64()
        .or_else(|| envelope["user_round"].as_i64())
        .filter(|round| *round > 0)
    {
        active.user_round = round;
    }
    if kind == "native_execution_started" {
        active.execution = data["turn_id"].as_str().unwrap_or_default().to_owned();
    } else if let Some(execution) = data["turn_id"].as_str().filter(|id| !id.is_empty()) {
        if active.execution.is_empty() {
            active.execution = execution.to_owned();
        } else if active.execution != execution
            && matches!(
                kind,
                "llm_output_delta"
                    | "llm_output"
                    | "llm_request"
                    | "delta"
                    | "reasoning"
                    | "reasoning_delta"
            )
        {
            return Ok(false);
        }
    }
    let round = data["model_round"].as_i64().unwrap_or(active.round);
    let reasoning_item = if active.execution.is_empty() {
        String::new()
    } else {
        format!("{}:text-{round}", active.execution)
    };
    if round < active.round
        && matches!(
            kind,
            "llm_output_delta" | "llm_output" | "delta" | "reasoning" | "reasoning_delta"
        )
    {
        return Ok(false);
    }
    // A new model round ends the previous round's segments. Some providers
    // begin the next round with reasoning directly (without an intervening
    // llm_request), so this boundary must apply to reasoning as well as text.
    if round > active.round && active.round > 0 {
        timeline.close_segments();
    }
    if matches!(
        kind,
        "llm_output_delta"
            | "llm_output"
            | "llm_request"
            | "delta"
            | "final"
            | "reasoning"
            | "reasoning_delta"
    ) {
        active.round = active.round.max(round);
    }
    // Every row this frame creates belongs to `round`; the fold prints it in
    // its right-hand columns so a long turn can be read round by round.
    timeline.set_model_round(i32::try_from(round).unwrap_or_default());
    match kind {
        "native_turn_identity" | "native_execution_identity" => {
            if let Some(root) = data["root_turn_id"].as_str() {
                timeline.set_process_root(root);
            }
            return Ok(true);
        }
        "thread_item_tail" => {
            // The repair lane: the same chunk the delta lane carried, addressed
            // by its own offset. The backend only forwards a tail that reaches
            // past what the delta lane delivered, and applying it by position
            // makes it idempotent — a repeated chunk cannot double the thought,
            // and a chunk that would leave a hole is refused here so the round's
            // finished text is what fills it.
            let field = data["field"].as_str().unwrap_or_default();
            let item_id = data["item_id"].as_str().unwrap_or_default();
            let offset = data["offset"].as_u64().unwrap_or(0) as usize;
            let text = data["text"].as_str().unwrap_or_default();
            if field == "reasoning" && timeline.apply_reasoning_tail(item_id, offset, text)? {
                active.set_state("正在思考…", Phase::Running);
                return Ok(true);
            }
            return Ok(false);
        }
        "reasoning" | "reasoning_delta" => {
            if let Some(delta) = data["delta"]
                .as_str()
                .or_else(|| data["reasoning_delta"].as_str())
            {
                apply_reasoning_chunk(timeline, &reasoning_item, data, delta)?;
                active.set_state("正在思考…", Phase::Running);
                return Ok(true);
            }
        }
        "native_execution_started" => {
            active.terminal = false;
            active.settlement_failed = false;
            if let Some(root) = data["root_turn_id"].as_str() {
                timeline.set_process_root(root);
            }
            // Background goal executions restart model_round at one while the
            // timeline keeps the earlier entries of the same user turn.
            active.round = 0;
            active.body_round = -1;
            timeline.close_segments();
            active.set_state("目标继续执行…", Phase::Running);
        }
        "native_execution_status" => {
            if let Some(root) = data["root_turn_id"].as_str() {
                timeline.set_process_root(root);
            }
            active.settlement_failed = matches!(
                data["status"].as_str(),
                Some("failed" | "error" | "rejected")
            );
            // The phase comes from the engine status, not from the phrase.
            let (text, phase) = match data["status"].as_str() {
                Some("queued") => ("正在排队", Phase::Pending),
                Some("running") => ("请求中", Phase::Running),
                Some("cancelled" | "interrupted") => ("已停止", Phase::Stopped),
                Some("failed") => ("执行失败", Phase::Error),
                Some("waiting_input" | "waiting_user_input") => ("等待用户输入", Phase::Inquiry),
                _ => ("目标继续执行…", Phase::Running),
            };
            active.set_state(text, phase);
        }
        "native_stats" => {
            // Background/native replay emits a compact stats snapshot as a
            // dedicated event.  It is already the stats object itself (unlike
            // llm_output/final, where it lives under `message_stats`), so do
            // not discard it.  Keeping this path in the reducer makes the
            // live footer match the durable footer before the watcher catches
            // up with the committed assistant item.
            let stats = crate::turn_stats::message_stats(data).unwrap_or(data);
            if !stats.is_null() {
                timeline.set_turn_stats(crate::timeline::stat_metrics(
                    &crate::turn_stats::with_user_round(
                        crate::turn_stats::metrics(stats),
                        active.user_round,
                    ),
                ));
                timeline.set_user_round(active.user_round);
            }
            return Ok(true);
        }
        "llm_request" => {
            // Admission of a model call: the answer block belongs to a new
            // round, so the previous segments settle here.
            timeline.close_segments();
            active.set_state("模型响应中", Phase::Running);
            return Ok(true);
        }
        "llm_output_delta" | "delta" => {
            let mut changed = false;
            if let Some(reasoning) = data["reasoning_delta"]
                .as_str()
                .filter(|value| !value.is_empty())
            {
                apply_reasoning_chunk(timeline, &reasoning_item, data, reasoning)?;
                active.set_state("正在思考…", Phase::Running);
                changed = true;
            }
            if let Some(delta) = data["delta"].as_str() {
                if delta.is_empty() {
                    return Ok(changed);
                }
                if active.round != active.body_round {
                    timeline.start_body_item(&reasoning_item, active.round);
                    active.body_round = active.round;
                }
                timeline.append_body(delta)?;
                active.set_state("正在生成…", Phase::Running);
                return Ok(true);
            }
            return Ok(changed);
        }
        "llm_output" | "final" => {
            // The round's usage and stream timing are known only now, so the
            // thinking row of this round receives its right-hand columns before
            // the answer body or a tool call moves the reducer on.
            let (round_tokens, round_duration) =
                wunder_desktop::NativeWorkflowEntry::model_round_metrics(data);
            timeline.set_reason_metrics(&round_tokens, &round_duration);
            // The round's own reasoning text is the authority over its chunks.
            // Chunks are dropped under backpressure on purpose (an answer can
            // be rebuilt from `content`, a thought cannot), so a live thought
            // could stop mid-sentence or never open at all. Every round ends
            // with this field, so adopting it heals the row here instead of
            // leaving the hole until the thread is reopened.
            if let Some(reasoning) = data["reasoning"].as_str().filter(|text| !text.is_empty()) {
                timeline.reconcile_reasoning(&reasoning_item, reasoning)?;
            }
            // A tool-only round still emits llm_output with empty content.
            // Materializing it opened a body block that stayed empty, and the
            // work process rendered that placeholder as a blank entry under
            // the round's thought. Empty rounds simply have no answer block.
            if let Some(text) = data["answer"]
                .as_str()
                .or_else(|| data["content"].as_str())
                .filter(|text| !text.is_empty())
            {
                if active.round != active.body_round {
                    timeline.start_body_item(&reasoning_item, active.round);
                    active.body_round = active.round;
                }
                timeline.replace_body(text)?;
            }
            // The runtime rides the turn's statistics on the final message, so
            // the footer appears as soon as the answer does rather than only
            // after a reload. Intermediate deltas carry nothing here.
            if let Some(stats) = crate::turn_stats::message_stats(data) {
                timeline.set_turn_stats(crate::timeline::stat_metrics(
                    &crate::turn_stats::with_user_round(
                        crate::turn_stats::metrics(stats),
                        active.user_round,
                    ),
                ));
            } else if kind == "final" {
                timeline.set_user_round(active.user_round);
            }
            if kind == "final" && !active.terminal {
                active.settlement_failed = false;
                active.set_state("任务完成", Phase::Done);
            }
            return Ok(true);
        }
        "turn_terminal" => {
            active.terminal = true;
            active.settlement_failed = matches!(
                data["status"].as_str(),
                Some("failed" | "error" | "rejected")
            );
            // A terminal event may be the only place a very short turn's
            // statistics arrive.
            if let Some(stats) = crate::turn_stats::message_stats(data) {
                timeline.set_turn_stats(crate::timeline::stat_metrics(
                    &crate::turn_stats::with_user_round(
                        crate::turn_stats::metrics(stats),
                        active.user_round,
                    ),
                ));
            } else {
                timeline.set_user_round(active.user_round);
            }
            let (text, phase) = match data["status"].as_str() {
                Some("cancelled" | "canceled" | "interrupted" | "stopped") => {
                    ("已停止", Phase::Stopped)
                }
                Some("failed" | "error" | "rejected") => ("执行失败", Phase::Error),
                Some("waiting_input" | "waiting_user_input") => ("等待用户输入", Phase::Inquiry),
                _ => ("任务完成", Phase::Done),
            };
            if active.settlement_failed {
                // The terminal frame carries the runtime's own payload, so the
                // card can name what failed instead of only settling the
                // status line. A frame without a payload still gets the plain
                // explanation rather than nothing.
                let card = crate::error_card::from_payload(&data["error"]).unwrap_or_else(|| {
                    crate::error_card::generic(data["error"].as_str().unwrap_or_default())
                });
                timeline.upsert_error(&card);
            }
            active.set_state(text, phase);
        }
        "queued" | "queue_update" => {
            active.set_state(
                data["wait_ahead"]
                    .as_i64()
                    .or_else(|| data["queue_ahead"].as_i64())
                    .map(|ahead| format!("模型请求正在排队 · 前方 {ahead} 个任务"))
                    .unwrap_or_else(|| "模型请求正在排队".into()),
                Phase::Pending,
            );
        }
        "queue_start" => active.set_state("正在生成…", Phase::Running),
        // The provider retry loop is otherwise invisible: a long 5xx streak
        // would leave the status line on "请求中" for minutes. Surface the
        // attempt count and the next backoff delay.
        "llm_stream_retry" => {
            let attempt = data["attempt"].as_i64().unwrap_or(0);
            let max_attempts = data["max_attempts"].as_i64().unwrap_or(0);
            let delay_s = data["delay_s"].as_f64().unwrap_or(0.0).max(0.0);
            let text = if attempt > 0 && max_attempts > 0 {
                format!(
                    "模型服务暂时不可用 · 正在重试 {attempt}/{max_attempts}（{:.0} 秒后）",
                    delay_s
                )
            } else {
                "模型服务暂时不可用 · 正在重试…".to_string()
            };
            active.set_state(text, Phase::Running);
        }
        "compaction" | "compaction_completed" | "compaction_start" | "compaction_progress" => {
            let summary = data["summary_text"].as_str().unwrap_or("上下文压缩中…");
            let running = matches!(kind, "compaction_start" | "compaction_progress")
                || matches!(data["status"].as_str(), Some("running"));
            if running {
                active.set_state("上下文压缩中…", Phase::Running);
            } else if matches!(
                data["status"].as_str(),
                Some("done" | "completed" | "fallback")
            ) {
                // The summary now stands in for the earlier turns: the gauge
                // turns red for the rest of this thread's life.
                active.compacted = true;
            }
            active.upsert_workflow(
                timeline,
                NativeWorkflowEntry::from_payload(
                    data["item_id"]
                        .as_str()
                        .or_else(|| data["compaction_id"].as_str())
                        .unwrap_or("compaction"),
                    "上下文压缩",
                    summary.into(),
                    if matches!(kind, "compaction_start" | "compaction_progress") {
                        "running"
                    } else {
                        data["status"].as_str().unwrap_or("completed")
                    },
                    data,
                ),
            );
        }
        "queue_finish" => active.set_state("任务完成", Phase::Done),
        "plan_update" => {
            // The plan tool publishes the whole checklist each time, so a
            // wholesale replace is correct. Bounded: a runaway plan must not
            // grow the dock model without limit.
            active.plan_explanation = data["explanation"].as_str().unwrap_or_default().to_string();
            active.plan_steps = data["plan"]
                .as_array()
                .map(|steps| {
                    steps
                        .iter()
                        .take(32)
                        .filter_map(|entry| {
                            let step = entry["step"].as_str()?;
                            Some((
                                step.to_string(),
                                entry["status"].as_str().unwrap_or("pending").to_string(),
                            ))
                        })
                        .collect()
                })
                .unwrap_or_default();
        }
        "tool_call" | "tool_start" | "tool_result" | "tool_output" => {
            let pending = matches!(kind, "tool_call" | "tool_start");
            if pending {
                active.set_state("正在执行工具…", Phase::Running);
            }
            let id = data
                .get("tool_call_id")
                .or_else(|| data.get("item_id"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            let tool = data["tool"]
                .as_str()
                .or_else(|| data["tool_name"].as_str())
                .unwrap_or("工具");
            let detail = event
                .get("display_result")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    wunder_server::tool_result_display::tool_result_display(tool, data, pending)
                });
            let failed = data["success"] == false
                || data["ok"] == false
                || data["result"]["ok"] == false
                || data["result"]["success"] == false;
            active.upsert_workflow(
                timeline,
                NativeWorkflowEntry::from_payload(
                    id,
                    tool,
                    detail,
                    if pending {
                        "running"
                    } else if failed {
                        "failed"
                    } else {
                        "completed"
                    },
                    data,
                ),
            );
        }
        "command_session_start"
        | "command_session_delta"
        | "command_session_status"
        | "command_session_exit"
        | "command_session_summary" => {
            // The runtime streams a running shell command as command_session_*
            // frames (id in `command_session_id`, one per `command_index`). They
            // describe the command the model already called, so they patch that
            // call's workflow row: keying them by the stream instead produced a
            // second row for the very same invocation. The scoped emitter stamps
            // `tool_call_id` on every frame, so live stdout grows the entry that
            // `tool_call`/`tool_result` own. A detached session without that id
            // keeps its own row.
            let session = data["command_session_id"].as_str().unwrap_or("");
            if !session.is_empty() {
                let index = data["command_index"].as_i64().unwrap_or(0);
                // Output accumulation stays per streamed command; only the row
                // identity is shared.
                let key = format!("{session}#{index}");
                let id = data["tool_call_id"]
                    .as_str()
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                    .unwrap_or(key.as_str());
                let tool = data["tool_display_name"]
                    .as_str()
                    .or_else(|| data["tool_runtime_name"].as_str())
                    .unwrap_or(crate::timeline_text::COMMAND_TOOL);
                if let Some(delta) = data["delta"].as_str() {
                    active.append_command_output(&key, delta);
                }
                // The retained tail is borrowed, then cut once: the row text,
                // the preview and the payload all read the same bounded excerpt
                // instead of each re-copying the buffer.
                let output = active.command_output_tail(&key).to_owned();
                let bounded = bound_command_output(&output);
                let command = data["command"].as_str().unwrap_or("");
                let terminal = matches!(kind, "command_session_exit" | "command_session_summary");
                let exit_code = data["exit_code"].as_i64();
                let failed = exit_code.map(|code| code != 0).unwrap_or(false)
                    || data["success"] == false
                    || data["ok"] == false
                    || matches!(data["status"].as_str(), Some("failed" | "failed_to_start"));
                let cancelled = matches!(data["status"].as_str(), Some("cancelled" | "canceled"));
                let status_label = if cancelled {
                    "已取消"
                } else if terminal && failed {
                    "失败"
                } else if terminal {
                    "完成"
                } else {
                    "运行中"
                };
                let mut lines = vec![format!("执行 · {status_label}")];
                if !command.is_empty() {
                    lines.push(command.chars().take(240).collect());
                }
                if !bounded.is_empty() {
                    lines.push(bounded.clone());
                }
                if let Some(code) = exit_code {
                    lines.push(format!("exit {code}"));
                }
                let mut command_payload = data.clone();
                command_payload["args"] = serde_json::json!({"command": command});
                command_payload["result"] = serde_json::json!({"data": {
                    "command": command, "output": bounded, "cwd": data["cwd"],
                    "status": data["status"], "exit_code": exit_code
                }});
                active.upsert_workflow(
                    timeline,
                    NativeWorkflowEntry::from_payload(
                        id,
                        tool,
                        lines.join("\n"),
                        if terminal {
                            if failed {
                                "failed"
                            } else {
                                "completed"
                            }
                        } else {
                            "running"
                        },
                        &command_payload,
                    ),
                );
                active.set_state("正在执行工具…", Phase::Running);
            }
        }
        "subagent_run" => {
            // One child run, one stable item: the card patches in place as the
            // runtime republishes it. The child's own status rules the row, so
            // the parent turn's state never rewrites it.
            let card = wunder_desktop::NativeSubagentCard::from_payload(data);
            match card {
                Some(card) => {
                    timeline.upsert_subagent(&card);
                }
                None => return Ok(false),
            }
        }
        "subagent_dispatch_item_update"
        | "subagent_status"
        | "subagent_dispatch_finish"
        | "subagent_close"
        | "subagent_interrupt"
        | "subagent_resume" => {
            // Child cards must show up the moment the parent spawns them, not
            // when the durable `subagent_run` item replays at turn end. The
            // control events carry the same identity either flat (dispatch,
            // interrupt, close) or under `items` (status / wait summaries);
            // both project into the same session-keyed card.
            let items: Vec<Value> = match data["items"].as_array() {
                Some(list) => list
                    .iter()
                    .filter(|item| item.get("session_id").is_some())
                    .cloned()
                    .collect(),
                None => vec![data.clone()],
            };
            let mut changed = false;
            for item in &items {
                if let Some(card) = wunder_desktop::NativeSubagentCard::from_dispatch_item(item) {
                    timeline.upsert_subagent(&card);
                    changed = true;
                }
            }
            if !changed {
                return Ok(false);
            }
        }
        "dive_hud" => {
            // 桌面控制标注走当前聊天流：普通聊天与 Dive 都能把覆盖层事件
            // 交给桌面端 HUD（标注按 TTL 自动消失）。
            crate::dive_hud::apply_event(data);
        }
        "error" | "queue_fail" => {
            active.settlement_failed = data["will_retry"].as_bool() != Some(true);
            let (text, phase) = if active.settlement_failed {
                ("执行失败", Phase::Error)
            } else {
                ("正在重试…", Phase::Running)
            };
            // A retry only ticks the status line; the final failure is the one
            // that belongs in the assistant's place.
            if active.settlement_failed {
                if let Some(card) = crate::error_card::from_payload(data) {
                    timeline.upsert_error(&card);
                }
            }
            active.set_state(text, phase);
        }
        _ => return Ok(false),
    }
    Ok(true)
}

/// Live command output is retained as a bounded tail; a watcher wants the newest
/// bytes and an unbounded buffer would keep a chatty command's row growing.
const COMMAND_OUTPUT_LIVE_LIMIT: usize = 4096;

/// Upper bound on the events one pump frame reduces, regardless of time.
const FRAME_EVENT_CAP: usize = 256;
/// A frame never spends longer than this, so a burst cannot stall input.
const FRAME_HARD_CAP: Duration = Duration::from_millis(20);
/// Extra slice granted to a text frame sitting on the budget edge.
const TEXT_FRAME_EXTENSION: Duration = Duration::from_millis(2);

/// Time one pump frame may spend reducing a stream, by queue depth.
///
/// A quiet stream only needs the original 5 ms slice. A backed-up one would
/// otherwise need many ticks to drain, which is exactly what a reader sees as
/// "nothing streams, then everything appears at once". Every tier stays well
/// under the 33 ms frame cadence, so typing and scrolling keep their turn.
fn frame_budget(backlog: usize) -> Duration {
    match backlog {
        0..=15 => Duration::from_millis(5),
        16..=63 => Duration::from_millis(9),
        _ => Duration::from_millis(14),
    }
}

/// Whether this event carries text a reader is watching grow.
///
/// `thread_item_delta` names its semantic type in `source_event`, one level
/// inside the stream envelope — the same unwrapping `apply_event` does. Every
/// `*_delta` frame becomes `thread_item_delta` (command output too), so the
/// envelope cannot decide this on its own.
fn is_text_frame(event: &NativeChatEvent) -> bool {
    let NativeChatEvent::Event(value) = event else {
        return false;
    };
    let raw = value["event"].as_str().unwrap_or_default();
    let envelope = &value["data"];
    let data = if envelope.get("tool").is_some() || envelope.get("tool_name").is_some() {
        envelope
    } else {
        envelope.get("data").unwrap_or(envelope)
    };
    let kind = if raw == "thread_item_delta" {
        data["source_event"].as_str().unwrap_or(raw)
    } else {
        raw
    };
    matches!(
        kind,
        "reasoning" | "reasoning_delta" | "delta" | "llm_output_delta"
    )
}

/// Mirror of the runtime's result preview: keep the first 16 lines under 2400
/// chars and mark a truncation, so a live command row stays a readable excerpt.
fn bound_command_output(text: &str) -> String {
    let mut chars = text.chars();
    let head: String = chars.by_ref().take(2400).collect();
    let truncated = chars.next().is_some();
    let mut lines = head.lines();
    let mut output = lines.by_ref().take(16).collect::<Vec<_>>().join("\n");
    if truncated || lines.next().is_some() {
        output.push_str("\n…");
    }
    output
}

fn event_data(event: &Value) -> &Value {
    let envelope = event.get("data").unwrap_or(event);
    envelope.get("data").unwrap_or(envelope)
}

fn stat_number(value: &Value, keys: &[&str]) -> Option<f64> {
    keys.iter()
        .find_map(|key| value.get(*key).and_then(Value::as_f64))
}

/// Interaction duration is the only per-turn number the timeline still shows;
/// every other statistic moved to the settings pages and thread log.
fn update_active_stats(active: &mut TurnOutput, event: &Value) {
    let data = event_data(event);
    let mut sources = vec![data];
    for key in ["stats", "usage", "round_usage", "context_usage"] {
        if let Some(value) = data.get(key) {
            sources.push(value);
        }
    }
    if let Some(seconds) = sources
        .iter()
        .find_map(|source| {
            stat_number(
                source,
                &["interaction_duration_s", "duration_s", "elapsed_s"],
            )
        })
        .filter(|value| *value > 0.0)
    {
        active.stats_duration = format_duration_value(seconds);
    }
}
fn format_duration_value(seconds: f64) -> String {
    if seconds < 60.0 {
        format!("{seconds:.1}s")
    } else {
        format!("{}m {:.0}s", (seconds / 60.0).floor(), seconds % 60.0)
    }
}

fn reset_context_usage(app: &MainWindow) {
    app.set_context_used(-1.0);
    app.set_context_capacity(-1.0);
    app.set_context_usage(0.0);
    app.set_context_known(false);
    app.set_context_counts("".into());
    app.set_context_compacted(false);
    // 卡片跟着线程走：换线程时关上，并丢掉上一线程的构成。
    crate::context_window::reset(app);
}

fn apply_context_usage(app: &MainWindow, usage: wunder_desktop::NativeContextUsage) {
    // Compaction is a per-thread fact that survives restarts, so it is taken
    // from the snapshot rather than re-derived from this window's events. It is
    // applied before the occupancy guard: a compacted thread with no token
    // numbers yet must still paint red.
    if usage.compacted {
        app.set_context_compacted(true);
    }
    if usage.used.is_none() && usage.capacity.is_none() {
        return;
    }
    if let Some(used) = usage.used {
        app.set_context_used(used as f32);
    }
    if let Some(capacity) = usage.capacity {
        app.set_context_capacity(capacity as f32);
    }
    let used = app.get_context_used();
    let capacity = app.get_context_capacity();
    app.set_context_known(used >= 0.0 && capacity > 0.0);
    app.set_context_usage(if app.get_context_known() {
        (used / capacity).clamp(0.0, 1.0)
    } else {
        0.0
    });
    let count = |value: f32| {
        if value >= 0.0 {
            format_count_i64(value as i64)
        } else {
            "—".into()
        }
    };
    app.set_context_counts(format!("{} / {} tokens", count(used), count(capacity)).into());
    // 卡片开着时，线程新的占用就重读一次构成：一轮落定后它立即跟上，
    // 而不是停在打开那一刻。
    if app.get_context_window_open() && !app.get_context_detail_open() {
        app.invoke_load_context_window();
    }
}

/// Row activity stamp: Unix seconds rendered as local `YYYY-MM-DD HH:MM`.
///
/// The sidebar appends it to the row tooltip so a half-forgotten thread can be
/// found by date. A never-touched record (0) stays empty rather than showing a
/// made-up time, and the value is only formatted once per catalogue refresh.
fn format_time(value: f64) -> String {
    if !(value > 0.0) {
        return String::new();
    }
    let millis = if value < 100_000_000_000.0 {
        (value * 1000.0) as i64
    } else {
        value as i64
    };
    match chrono::DateTime::from_timestamp_millis(millis) {
        Some(stamp) => stamp
            .with_timezone(&chrono::Local)
            .format("%Y-%m-%d %H:%M")
            .to_string(),
        None => String::new(),
    }
}

pub(crate) fn format_count_i64(value: i64) -> String {
    if value >= 1_000_000 {
        format!("{:.1}m", value as f64 / 1_000_000.0)
    } else if value >= 1_000 {
        format!("{:.1}k", value as f64 / 1_000.0)
    } else {
        value.max(0).to_string()
    }
}

#[cfg(test)]
mod turn_tests {
    use super::*;

    /// A backed-up stream earns a longer frame; a quiet one keeps the slice it
    /// always had. Every tier stays under the 33 ms cadence so typing and
    /// scrolling keep their turn.
    #[test]
    fn frame_budget_grows_only_with_a_backlog() {
        assert_eq!(frame_budget(0), Duration::from_millis(5));
        assert_eq!(frame_budget(15), Duration::from_millis(5));
        assert_eq!(frame_budget(16), Duration::from_millis(9));
        assert_eq!(frame_budget(63), Duration::from_millis(9));
        assert_eq!(frame_budget(64), Duration::from_millis(14));
        assert_eq!(frame_budget(usize::MAX), Duration::from_millis(14));
        assert!(FRAME_HARD_CAP < Duration::from_millis(33));
        assert!(FRAME_EVENT_CAP > 128);
    }

    /// Only reasoning and answer chunks earn the extra slice: every `*_delta`
    /// arrives as `thread_item_delta`, so the semantic name must be read from
    /// `source_event`. A streamed command output is a delta frame too, and it
    /// must not be able to extend the frame it is already expensive in.
    #[test]
    fn only_text_frames_earn_the_extra_slice() {
        let envelope = |source: &str, body: serde_json::Value| {
            NativeChatEvent::Event(serde_json::json!({
                "event": "thread_item_delta",
                "data": {"session_id": "thread-a", "data": {
                    "source_event": source, "body": body
                }}
            }))
        };
        assert!(is_text_frame(&envelope(
            "llm_output_delta",
            serde_json::json!({"reasoning_delta": "想"})
        )));
        assert!(is_text_frame(&envelope(
            "llm_output_delta",
            serde_json::json!({"delta": "答"})
        )));
        assert!(!is_text_frame(&envelope(
            "command_session_delta",
            serde_json::json!({"delta": "output"})
        )));
        let tool = NativeChatEvent::Event(serde_json::json!({
            "event": "tool_result",
            "data": {"tool": "读取文件", "tool_call_id": "call-1"}
        }));
        assert!(!is_text_frame(&tool));
        assert!(!is_text_frame(&NativeChatEvent::Finished));
    }

    /// Opening a finished thread must not turn its idle dot into a fresh green
    /// check. The settle time comes from storage (or, failing that, from the
    /// message itself) — never from "now", which is what made a read look like
    /// an event.
    #[test]
    fn a_terminal_read_back_from_history_keeps_its_own_settle_time() {
        // The catalogue already knows when the turn ended.
        assert_eq!(history_settle_time(1_800_000_000.0, 0.0), 1_800_000_000.0);
        // Not read yet: the earliest message timestamp stands in, so a thread
        // from yesterday still reads as old rather than as breaking news.
        assert_eq!(history_settle_time(0.0, 1_700_000_000.0), 1_700_000_000.0);
        // A recorded time always wins over the message timestamp.
        assert_eq!(
            history_settle_time(1_900_000_000.0, 1_700_000_000.0),
            1_900_000_000.0
        );
    }

    /// A message typed while the thread is busy is held in this window, not
    /// submitted: the strip lists it and the transcript shows one bare bubble
    /// for it. It is never an engine queue row, so nothing can label it
    /// 「排队中」before the engine has even seen it.
    #[test]
    fn a_message_held_while_busy_is_a_local_waiting_turn() {
        use wunder_desktop::NativeQueueTurn;
        let waiting = queue::WaitingTurn {
            client_message_id: "native-send-7".into(),
            text: "第二个问题".into(),
            attachments: 0,
            session: "thread-a".into(),
            content: "第二个问题".into(),
            payload: Vec::new(),
        };
        let (rows, hidden) = queue::project_rows_with_waiting(
            &[NativeQueueTurn {
                queue_id: "q-1".into(),
                client_message_id: "native-send-6".into(),
                content: "引擎里排着的".into(),
                attachment_count: 0,
                priority: 0,
                position: 0,
                root_turn_id: "root-6".into(),
            }],
            std::slice::from_ref(&waiting),
        );
        assert_eq!(hidden, 0);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].queue_id.as_str(), "waiting-native-send-7");
        assert!(rows[0].waiting, "a local hold is not an engine queue row");
        assert!(!rows[1].waiting, "engine rows keep their own identity");
        assert!(queue::waiting_is_full(
            &[
                waiting.clone(),
                waiting.clone(),
                waiting.clone(),
                waiting.clone(),
                waiting,
            ],
            "thread-a",
        ));
    }

    /// The durable header of an admitted-but-unstarted turn projects as
    /// nothing: it has not started, so it belongs to the composer's strip and
    /// never to the transcript.
    #[test]
    fn unstarted_durable_turn_stays_out_of_the_transcript() {
        let turn = panel_turn("root-waiting", None);
        let rows = crate::native_chat::project_history(&[turn]);
        assert!(rows.is_empty(), "a queued message is not a chat bubble yet");
    }

    fn panel_turn(root: &str, panel: Option<Value>) -> wunder_desktop::NativeChatTurn {
        let message = wunder_desktop::NativeMessage {
            turn_id: root.into(),
            text: String::new(),
            mine: false,
            created_at: 0.0,
            state: String::new(),
            stats_status: String::new(),
            user_round: 0,
            stats: Default::default(),
            attachments: Vec::new(),
        };
        wunder_desktop::NativeChatTurn {
            root_id: root.into(),
            user: wunder_desktop::NativeMessage {
                mine: true,
                ..message.clone()
            },
            assistant: message,
            rounds: Vec::new(),
            subagents: Vec::new(),
            process_steps: 0,
            plan: None,
            question_panel: panel,
            failure: None,
        }
    }

    /// The passive observer reconciles the composer card from durable turns.
    /// A background goal round never crosses a local stream, so this is the
    /// only path that can open (or close) its 问询面板.
    #[test]
    fn durable_inquiry_opens_only_an_unanswered_pending_panel() {
        let session = "fixture-session";
        let pending = serde_json::json!({
            "questions": [{
                "question": "继续吗？",
                "multiple": false,
                "options": [{"label": "继续"}, {"label": "暂停"}]
            }],
            "keep_open": true,
            "status": "pending",
            "turn_id": "fixture-round"
        });
        let turns = vec![panel_turn("fixture-root", Some(pending.clone()))];
        let opened = durable_inquiry(session, &turns, &VecDeque::new()).expect("pending panel");
        assert_eq!(opened.inquiry_turn_id, "fixture-round");
        assert_eq!(opened.questions.len(), 1);
        assert_eq!(opened.questions[0].options.len(), 2);

        let mut consumed = VecDeque::new();
        consumed.push_back(opened.consumption_key(session));
        assert!(
            durable_inquiry(session, &turns, &consumed).is_none(),
            "an answered panel must not reopen when the durable row lags"
        );

        let mut answered = pending;
        answered["status"] = serde_json::json!("answered");
        let settled = vec![panel_turn("fixture-root", Some(answered))];
        assert!(durable_inquiry(session, &settled, &VecDeque::new()).is_none());
        assert!(durable_inquiry(session, &[], &VecDeque::new()).is_none());
    }

    /// 侧栏行的活动时间必须是一个真实日期，不是占位的「刚刚」：悬停提示靠它
    /// 回答「这条线程最后什么时候干过活」。秒/毫秒两种存法都要认。
    #[test]
    fn row_activity_stamp_renders_a_real_date() {
        for raw in [1_700_000_000.0, 1_700_000_000_000.0] {
            let stamp = format_time(raw);
            assert_eq!(stamp.len(), 16, "{stamp}");
            assert_eq!(stamp.matches('-').count(), 2, "{stamp}");
            assert_eq!(stamp.matches(':').count(), 1, "{stamp}");
        }
        assert_eq!(format_time(0.0), "");
    }

    /// 计划面板「呼不出来」的根因：行被清空（切线程、重置）之后签名还活着，同一份
    /// 计划再发布时被判成「已经在屏上」，于是面板一直到计划文字改变才回来。
    #[test]
    fn a_cleared_dock_accepts_the_same_plan_again() {
        let sig = plan_signature("收拾行李", &[("列清单".into(), "pending".into())]);
        assert!(!sig.is_empty());
        let shown = PlanView {
            session: "a".into(),
            sig: sig.clone(),
        };
        assert!(
            !plan_view_stale(Some(&shown), "a", &sig),
            "an unmoved plan must not rebuild the rows"
        );
        assert!(
            plan_view_stale(None, "a", &sig),
            "the rows were emptied by a reset: this plan has to be republished"
        );
        assert!(
            plan_view_stale(Some(&shown), "b", &sig),
            "another thread's plan is never what the model holds"
        );
        let moved = plan_signature("收拾行李", &[("列清单".into(), "in_progress".into())]);
        assert!(plan_view_stale(Some(&shown), "a", &moved));
    }

    /// 排队等自动发送的那一轮必须接住上一轮的清单：缓存不能只在轮次可见时才写，
    /// 否则在别的线程里跑完的线程，其排队消息会从一个空计划开始。
    #[test]
    fn a_plan_streamed_off_screen_still_seeds_the_next_turn() {
        let mut plans = std::collections::HashMap::new();
        let steps = vec![("列清单".to_string(), "in_progress".to_string())];
        assert!(sync_plan_cache(&mut plans, "a", "收拾行李", &steps));
        assert_eq!(plans["a"].1.len(), 1);
        assert!(
            !sync_plan_cache(&mut plans, "a", "收拾行李", &steps),
            "an unmoved plan must not rewrite the cache every frame"
        );
        assert!(
            !sync_plan_cache(&mut plans, "b", "", &[]),
            "a thread with no plan must not gain an empty one"
        );
        assert!(!plans.contains_key("b"));
        assert!(
            sync_plan_cache(&mut plans, "a", "", &[]),
            "an explicit empty plan is a real publish and replaces the cache"
        );
        assert!(plans["a"].1.is_empty());
    }

    #[test]
    fn a_question_panel_terminal_parks_the_row_on_the_user() {
        let timeline = Rc::new(RefCell::new(crate::timeline::Timeline::new()));
        let mut output = TurnOutput::new("fixture-session".into(), timeline.clone());
        let mut live = timeline.borrow_mut();
        live.begin_turn("fixture-root", "Fixture input");
        apply_event(
            &mut output,
            &mut live,
            &serde_json::json!({
                "event":"turn_terminal",
                "data":{"status":"waiting_input","waiting_for_user_input":true}
            }),
        )
        .unwrap();
        assert_eq!(output.state(), "等待用户输入");
        assert_eq!(output.phase, Phase::Inquiry);
        assert!(
            output.phase.live(),
            "a parked question panel still owes the user an answer"
        );
    }

    #[test]
    fn cancelled_terminal_settles_open_tool_without_a_success_mark() {
        let timeline = Rc::new(RefCell::new(crate::timeline::Timeline::new()));
        let mut output = TurnOutput::new("fixture-session".into(), timeline.clone());
        let mut live = timeline.borrow_mut();
        live.begin_turn("fixture-root", "Fixture input");
        apply_event(&mut output, &mut live, &serde_json::json!({
            "event":"tool_call", "data":{"tool_call_id":"fixture-call","tool":"fixture_tool","args":{}}
        })).unwrap();
        apply_event(
            &mut output,
            &mut live,
            &serde_json::json!({
                "event":"turn_terminal", "data":{"status":"cancelled"}
            }),
        )
        .unwrap();
        live.finish(output.settle());
        live.set_turn_status(output.state(), 1);
        let rows: Vec<_> = live.model().iter().collect();
        assert_eq!(output.state(), "已停止");
        assert!(rows
            .iter()
            .all(|row| row.status_kind != crate::timeline::STATUS_RUNNING));
        assert!(rows.iter().any(|row| row.kind == crate::timeline::KIND_TOOL
            && row.status_kind == crate::timeline::STATUS_FAILED));
    }

    #[test]
    fn provider_retry_keeps_detailed_running_status() {
        let timeline = Rc::new(RefCell::new(crate::timeline::Timeline::new()));
        let mut output = TurnOutput::new("fixture-session".into(), timeline.clone());
        let mut live = timeline.borrow_mut();
        live.begin_turn("fixture-root", "Fixture input");
        apply_event(
            &mut output,
            &mut live,
            &serde_json::json!({
                "event":"llm_stream_retry", "data":{
                    "attempt":2, "max_attempts":5, "delay_s":4.0, "will_retry":true
                }
            }),
        )
        .unwrap();
        assert_eq!(output.phase, Phase::Running);
        assert_eq!(
            output.state(),
            "模型服务暂时不可用 · 正在重试 2/5（4 秒后）"
        );
        live.set_turn_status(output.state(), 1);
        let footer = live
            .model()
            .iter()
            .find(|row| row.kind == crate::timeline::KIND_FOOTER)
            .unwrap();
        assert_eq!(footer.status_kind, crate::timeline::STATUS_RUNNING);
        assert_eq!(
            footer.stats.row_data(0).unwrap().value,
            "模型服务暂时不可用 · 正在重试 2/5（4 秒后）"
        );
    }

    #[test]
    fn error_message_language_cannot_turn_failure_into_success() {
        let timeline = Rc::new(RefCell::new(crate::timeline::Timeline::new()));
        let mut output = TurnOutput::new("fixture-session".into(), timeline.clone());
        let mut live = timeline.borrow_mut();
        live.begin_turn("fixture-root", "Fixture input");
        apply_event(
            &mut output,
            &mut live,
            &serde_json::json!({
                "event":"error", "data":{"message":"fixture transport error"}
            }),
        )
        .unwrap();
        assert!(output.failed());
    }

    #[test]
    fn failed_terminal_rejects_late_output_without_reopening_the_turn() {
        let timeline = Rc::new(RefCell::new(crate::timeline::Timeline::new()));
        let mut output = TurnOutput::new("fixture-session".into(), timeline.clone());
        let mut live = timeline.borrow_mut();
        live.begin_turn("fixture-root", "Fixture input");
        apply_event(
            &mut output,
            &mut live,
            &serde_json::json!({
                "event":"turn_terminal", "data":{"status":"failed"}
            }),
        )
        .unwrap();
        assert!(!apply_event(
            &mut output,
            &mut live,
            &serde_json::json!({
                "event":"final", "data":{"answer":"fixture late answer"}
            })
        )
        .unwrap());
        assert!(output.failed());
        assert_eq!(output.state(), "执行失败");
    }

    #[test]
    fn completed_turn_does_not_invent_success_for_an_unreported_tool() {
        let timeline = Rc::new(RefCell::new(crate::timeline::Timeline::new()));
        let mut output = TurnOutput::new("fixture-session".into(), timeline.clone());
        let mut live = timeline.borrow_mut();
        live.begin_turn("fixture-root", "Fixture input");
        apply_event(&mut output, &mut live, &serde_json::json!({
            "event":"tool_call", "data":{"tool_call_id":"fixture-call","tool":"fixture_tool","args":{}}
        })).unwrap();
        apply_event(
            &mut output,
            &mut live,
            &serde_json::json!({
                "event":"turn_terminal", "data":{"status":"completed"}
            }),
        )
        .unwrap();
        live.finish(output.settle());
        assert!(live
            .model()
            .iter()
            .any(|row| row.kind == crate::timeline::KIND_TOOL
                && row.status_kind == crate::timeline::STATUS_FAILED));
        assert!(!output.failed());
    }

    #[test]
    fn explicit_execution_start_allows_a_goal_successor_after_completion() {
        let timeline = Rc::new(RefCell::new(crate::timeline::Timeline::new()));
        let mut output = TurnOutput::new("fixture-session".into(), timeline.clone());
        let mut live = timeline.borrow_mut();
        live.begin_turn("fixture-root", "Fixture input");
        apply_event(
            &mut output,
            &mut live,
            &serde_json::json!({
                "event":"turn_terminal", "data":{"status":"completed"}
            }),
        )
        .unwrap();
        assert!(apply_event(&mut output, &mut live, &serde_json::json!({
            "event":"native_execution_started", "data":{"root_turn_id":"fixture-root","turn_id":"fixture-next"}
        })).unwrap());
        assert!(apply_event(
            &mut output,
            &mut live,
            &serde_json::json!({
                "event":"llm_output_delta", "data":{"model_round":1,"delta":"fixture next answer"}
            })
        )
        .unwrap());
        live.flush();
        assert!(live
            .model()
            .iter()
            .any(|row| row.text == "fixture next answer"));
    }

    #[test]
    fn final_receipt_after_durable_terminal_keeps_answer_and_waiting_status() {
        for status in ["completed", "waiting_input"] {
            let timeline = Rc::new(RefCell::new(crate::timeline::Timeline::new()));
            let mut output = TurnOutput::new("fixture-session".into(), timeline.clone());
            let mut live = timeline.borrow_mut();
            live.begin_turn("fixture-root", "Fixture input");
            apply_event(
                &mut output,
                &mut live,
                &serde_json::json!({
                    "event":"turn_terminal", "data":{"status":status}
                }),
            )
            .unwrap();
            let expected = output.state().to_string();
            assert!(apply_event(
                &mut output,
                &mut live,
                &serde_json::json!({
                    "event":"final", "data":{"answer":"fixture final answer"}
                })
            )
            .unwrap());
            live.flush();
            assert!(live
                .model()
                .iter()
                .any(|row| row.text == "fixture final answer"));
            assert_eq!(output.state(), expected);
        }
    }

    #[test]
    fn runtime_reasoning_envelope_updates_the_live_process_before_body_or_final() {
        let timeline = Rc::new(RefCell::new(crate::timeline::Timeline::new()));
        let mut output = TurnOutput::new("fixture-session".into(), timeline.clone());
        let mut live = timeline.borrow_mut();
        live.begin_turn("fixture-root", "Fixture input");
        for (index, delta) in ["First thought", " continued"].iter().enumerate() {
            assert!(apply_event(
                &mut output,
                &mut live,
                &serde_json::json!({
                    "event":"thread_item_delta", "data":{"session_id":"fixture-session", "data":{
                        "source_event":"llm_output_delta", "model_round":1, "reasoning_delta":delta
                    }}
                })
            )
            .unwrap());
            live.flush();
            let bar = live
                .model()
                .iter()
                .find(|row| row.kind == crate::timeline::KIND_PROCESS)
                .unwrap();
            assert!(bar.visible);
            assert!(bar.process_local);
            assert!(!bar.process_paged);
            assert_eq!(bar.status_kind, crate::timeline::STATUS_RUNNING);
            assert_eq!(bar.process_entries.row_count(), 1);
            let reason = bar.process_entries.row_data(0).unwrap();
            assert_eq!(reason.status_kind, crate::timeline::STATUS_RUNNING);
            assert_eq!(
                reason.detail,
                if index == 0 {
                    "First thought"
                } else {
                    "First thought continued"
                }
            );
            assert_eq!(live.answer_count(), 0);
        }
    }

    /// 思考增量是尽力而为的：客户端队列满时运行时会丢掉 delta 帧，桌面的有界
    /// 通道也可能少一帧。轮末的 llm_output 带着这一轮完整的思考文本，取它为准
    /// 才不会出现「这一轮没有思考」。
    #[test]
    fn a_round_that_lost_its_reasoning_chunks_still_renders_the_thought() {
        let timeline = Rc::new(RefCell::new(crate::timeline::Timeline::new()));
        let mut output = TurnOutput::new("fixture-session".into(), timeline.clone());
        let mut live = timeline.borrow_mut();
        live.begin_turn("fixture-root", "Fixture input");
        // 只收到正文增量：这一段思考的每个增量都丢了。
        apply_event(
            &mut output,
            &mut live,
            &serde_json::json!({
                "event":"thread_item_delta", "data":{"session_id":"fixture-session", "data":{
                    "source_event":"llm_output_delta", "turn_id":"fixture-exec", "model_round":1, "delta":"答案"
                }}
            }),
        )
        .unwrap();
        apply_event(
            &mut output,
            &mut live,
            &serde_json::json!({
                "event":"llm_output", "data":{
                    "turn_id":"fixture-exec", "model_round":1, "content":"答案", "reasoning":"整段思考"
                }
            }),
        )
        .unwrap();
        live.flush();
        let reason = live
            .model()
            .iter()
            .find(|row| row.kind == crate::timeline::KIND_REASON)
            .expect("思考行必须存在");
        assert_eq!(reason.detail, "整段思考");
    }

    /// 排队消息被提到新执行之后，两个执行各自的思考都必须留在时间线上：
    /// 这是「排队/插话之后思考没了」的复现形态，也是轮末对齐必须覆盖的边界。
    #[test]
    fn an_interjected_execution_keeps_both_thoughts() {
        let timeline = Rc::new(RefCell::new(crate::timeline::Timeline::new()));
        let mut output = TurnOutput::new("fixture-session".into(), timeline.clone());
        let mut live = timeline.borrow_mut();
        live.begin_turn("fixture-root", "Fixture input");
        for (execution, thought) in [
            ("fixture-exec-1", "第一段思考"),
            ("fixture-exec-2", "第二段思考"),
        ] {
            apply_event(
                &mut output,
                &mut live,
                &serde_json::json!({
                    "event":"native_execution_started", "data":{
                        "turn_id":execution, "root_turn_id":"fixture-root"
                    }
                }),
            )
            .unwrap();
            apply_event(
                &mut output,
                &mut live,
                &serde_json::json!({
                    "event":"thread_item_delta", "data":{"session_id":"fixture-session", "data":{
                        "source_event":"llm_output_delta", "turn_id":execution, "model_round":1,
                        "reasoning_delta":thought
                    }}
                }),
            )
            .unwrap();
            apply_event(
                &mut output,
                &mut live,
                &serde_json::json!({
                    "event":"llm_output", "data":{
                        "turn_id":execution, "model_round":1, "content":"答案", "reasoning":thought
                    }
                }),
            )
            .unwrap();
        }
        live.flush();
        let thoughts: Vec<String> = live
            .model()
            .iter()
            .filter(|row| row.kind == crate::timeline::KIND_REASON)
            .map(|row| row.detail.to_string())
            .collect();
        assert_eq!(thoughts, vec!["第一段思考", "第二段思考"]);
    }

    /// 修复通道从后端进来时按 offset 落地：缺的一段补上，重复的一段不翻倍。
    #[test]
    fn a_reasoning_tail_frame_repairs_the_thought_by_offset() {
        let timeline = Rc::new(RefCell::new(crate::timeline::Timeline::new()));
        let mut output = TurnOutput::new("fixture-session".into(), timeline.clone());
        let mut live = timeline.borrow_mut();
        live.begin_turn("fixture-root", "Fixture input");
        apply_event(
            &mut output,
            &mut live,
            &serde_json::json!({
                "event":"thread_item_delta", "data":{"session_id":"fixture-session", "data":{
                    "source_event":"llm_output_delta", "turn_id":"fixture-exec", "model_round":1, "reasoning_delta":"想了"
                }}
            }),
        )
        .unwrap();
        // 后一段在 delta 通道丢了，tail 带回它自己的位置。
        apply_event(
            &mut output,
            &mut live,
            &serde_json::json!({
                "event":"thread_item_tail", "data":{"session_id":"fixture-session", "data":{
                    "item_id":"fixture-exec:text-1", "field":"reasoning", "offset":2, "text":"再动手"
                }}
            }),
        )
        .unwrap();
        // 同一条 tail 再来一次（重放）：不改变任何东西。
        apply_event(
            &mut output,
            &mut live,
            &serde_json::json!({
                "event":"thread_item_tail", "data":{"session_id":"fixture-session", "data":{
                    "item_id":"fixture-exec:text-1", "field":"reasoning", "offset":2, "text":"再动手"
                }}
            }),
        )
        .unwrap();
        live.flush();
        let row = live
            .model()
            .iter()
            .find(|row| row.kind == crate::timeline::KIND_REASON)
            .expect("思考行");
        assert_eq!(row.detail, "想了再动手");
    }

    /// 运行时的真实上线顺序是 tail 先、delta 后，两条带着同一段文本和同一个
    /// 游标。同一段文本只能让思考长一次：否则思考条目一出现，最前面的 token
    /// 就是重复的，要等轮末的完整文本才对。
    #[test]
    fn a_tail_that_leaves_first_never_doubles_the_first_token() {
        let timeline = Rc::new(RefCell::new(crate::timeline::Timeline::new()));
        let mut output = TurnOutput::new("fixture-session".into(), timeline.clone());
        let mut live = timeline.borrow_mut();
        live.begin_turn("fixture-root", "Fixture input");
        for (offset, text) in [(0, "想"), (1, "了")] {
            // 修复通道先到，按 offset 落地。
            apply_event(
                &mut output,
                &mut live,
                &serde_json::json!({
                    "event":"thread_item_tail", "data":{"session_id":"fixture-session", "data":{
                        "item_id":"fixture-exec:text-1", "field":"reasoning", "offset":offset, "text":text
                    }}
                }),
            )
            .unwrap();
            // 同一段的 delta 随后到达，带着同一个游标。
            apply_event(
                &mut output,
                &mut live,
                &serde_json::json!({
                    "event":"thread_item_delta", "data":{"session_id":"fixture-session", "data":{
                        "source_event":"llm_output_delta", "turn_id":"fixture-exec", "model_round":1,
                        "reasoning_offset":offset, "reasoning_delta":text
                    }}
                }),
            )
            .unwrap();
            live.flush();
        }
        let row = live
            .model()
            .iter()
            .find(|row| row.kind == crate::timeline::KIND_REASON)
            .expect("思考行");
        assert_eq!(row.detail, "想了");
    }

    #[test]
    fn continuation_with_restarted_model_round_keeps_both_bodies() {
        let timeline = Rc::new(RefCell::new(crate::timeline::Timeline::new()));
        let mut output = TurnOutput::new("fixture-session".into(), timeline.clone());
        let mut live = timeline.borrow_mut();
        live.begin_turn("fixture-root", "Fixture input");
        apply_event(
            &mut output,
            &mut live,
            &json!({"event":"llm_output","data":{"model_round":1,"content":"Earlier reply"}}),
        )
        .unwrap();
        apply_event(&mut output, &mut live, &json!({"event":"native_execution_started","data":{"root_turn_id":"fixture-root","turn_id":"fixture-child"}})).unwrap();
        apply_event(
            &mut output,
            &mut live,
            &json!({"event":"llm_output_delta","data":{"model_round":1,"delta":"Next reply"}}),
        )
        .unwrap();
        live.flush();
        let rows = live.model();
        let bodies = rows
            .iter()
            .filter(|row| row.kind == crate::timeline::KIND_BODY)
            .collect::<Vec<_>>();
        assert_eq!(bodies.len(), 2);
        assert_ne!(bodies[0].id, bodies[1].id);
        assert_eq!(bodies[0].text, "Earlier reply");
        assert_eq!(bodies[1].text, "Next reply");
    }
    use serde_json::json;

    #[test]
    fn a_late_reasoning_frame_cannot_reopen_an_older_round() {
        let timeline = Rc::new(RefCell::new(crate::timeline::Timeline::new()));
        let mut output = TurnOutput::new("fixture-session".into(), timeline.clone());
        let mut live = timeline.borrow_mut();
        live.begin_turn("fixture-root", "Fixture input");
        for (round, text) in [(1, "First thought"), (2, "Second thought"), (1, " stale")] {
            apply_event(
                &mut output,
                &mut live,
                &json!({
                    "event":"reasoning_delta","data":{"model_round":round,"delta":text}
                }),
            )
            .unwrap();
        }
        live.flush();
        let reasons: Vec<_> = live
            .model()
            .iter()
            .filter(|row| row.kind == crate::timeline::KIND_REASON)
            .collect();
        assert_eq!(reasons.len(), 2);
        assert_eq!(reasons[0].detail, "First thought");
        assert_eq!(reasons[1].detail, "Second thought");
    }

    #[test]
    fn canonical_thoughts_with_shared_text_keep_their_execution_identity() {
        let timeline = Rc::new(RefCell::new(crate::timeline::Timeline::new()));
        let mut output = TurnOutput::new("fixture-session".into(), timeline.clone());
        let mut live = timeline.borrow_mut();
        live.begin_turn("fixture-root", "Fixture input");
        for (round, text) in [(1, "Fixture repeated completed"), (2, "Fixture repeated")] {
            apply_event(&mut output, &mut live, &json!({"event":"thread_item_delta","data":{
                "source_event":"llm_output_delta","turn_id":"fixture-root","model_round":round,"reasoning_delta":text
            }})).unwrap();
            live.flush();
        }
        let bar = live
            .model()
            .iter()
            .find(|row| row.kind == crate::timeline::KIND_PROCESS)
            .unwrap();
        assert_eq!(bar.process_entries.row_count(), 2);
        assert_eq!(
            bar.process_entries.row_data(0).unwrap().id,
            "reason-fixture-root:text-1"
        );
        assert_eq!(
            bar.process_entries.row_data(0).unwrap().detail,
            "Fixture repeated completed"
        );
        assert_eq!(
            bar.process_entries.row_data(1).unwrap().id,
            "reason-fixture-root:text-2"
        );
        apply_event(
            &mut output,
            &mut live,
            &json!({"event":"native_execution_started","data":{
                "root_turn_id":"fixture-root","turn_id":"fixture-continuation"
            }}),
        )
        .unwrap();
        apply_event(
            &mut output,
            &mut live,
            &json!({"event":"reasoning_delta","data":{
                "turn_id":"fixture-continuation","model_round":1,"delta":"Fixture next execution"
            }}),
        )
        .unwrap();
        assert!(!apply_event(
            &mut output,
            &mut live,
            &json!({"event":"reasoning_delta","data":{
                "turn_id":"fixture-root","model_round":3,"delta":" stale"
            }})
        )
        .unwrap());
        live.flush();
        assert_eq!(bar.process_entries.row_count(), 3);
        assert_eq!(
            bar.process_entries.row_data(2).unwrap().id,
            "reason-fixture-continuation:text-1"
        );
        assert_eq!(
            bar.process_entries.row_data(2).unwrap().detail,
            "Fixture next execution"
        );
    }

    /// The statistics footer must land on the independent turn footer,
    /// both when the runtime rides it on the final answer and when it only
    /// arrives with the terminal event.
    #[test]
    fn turn_statistics_reach_the_footer_from_either_event() {
        let timeline = Rc::new(RefCell::new(crate::timeline::Timeline::new()));
        let mut output = TurnOutput::new("fixture-session".into(), timeline.clone());
        let mut live = timeline.borrow_mut();
        live.begin_turn("fixture-root", "Fixture input");
        drop(live);
        let reduce = |output: &mut TurnOutput, event: Value| {
            let mut live = timeline.borrow_mut();
            apply_event(output, &mut live, &event).unwrap()
        };

        // A delta carries no statistics: the footer must stay empty while the
        // answer is still streaming.
        reduce(
            &mut output,
            json!({"event":"llm_output_delta","data":{"model_round":1,"delta":"Fixture answer"}}),
        );
        {
            let mut live = timeline.borrow_mut();
            live.flush();
        }
        let footer_stats = |timeline: &Rc<RefCell<crate::timeline::Timeline>>| {
            let live = timeline.borrow();
            let model = live.model();
            let row = (0..slint::Model::row_count(&model))
                .filter_map(|index| slint::Model::row_data(&model, index))
                .find(|row| row.kind == crate::timeline::KIND_FOOTER)?;
            Some(
                row.stats
                    .iter()
                    .map(|metric| (metric.key.to_string(), metric.value.to_string()))
                    .collect::<Vec<_>>(),
            )
        };
        assert_eq!(
            footer_stats(&timeline),
            None,
            "streamed text alone does not create numeric metrics",
        );

        // The final answer carries the turn's statistics.
        reduce(
            &mut output,
            json!({"event":"final","data":{
                "answer":"Fixture answer",
                "user_round":57,
                "meta":{"message_stats":{
                    "interaction_duration_s": 12.44,
                    "request_consumed_tokens": 4096,
                    "toolCalls": 3,
                    "contextTokens": 12345,
                    "avg_model_round_speed_rounds": 2.0,
                    "avg_model_round_speed_tps": 68234.0,
                    "model_request_count": 4
                }}
            }}),
        );
        let metrics = footer_stats(&timeline).expect("a footer row");
        assert_eq!(
            metrics,
            vec![
                ("hashtag".to_string(), "57".to_string()),
                ("stopwatch".to_string(), "12s".to_string()),
                ("gauge-high".to_string(), "68234.0 t/s".to_string()),
                ("bolt".to_string(), "4.1k".to_string()),
                ("coins".to_string(), "4".to_string()),
            ],
            "the row mirrors the web messenger: icon key plus value, in order",
        );
    }

    /// A turn whose statistics only arrive with the terminal event still gets a
    /// footer: very short turns emit no separate final answer payload.
    #[test]
    fn terminal_only_statistics_still_produce_a_footer() {
        let timeline = Rc::new(RefCell::new(crate::timeline::Timeline::new()));
        let mut output = TurnOutput::new("fixture-session".into(), timeline.clone());
        let mut live = timeline.borrow_mut();
        live.begin_turn("fixture-root", "Fixture input");
        drop(live);
        let mut live = timeline.borrow_mut();
        apply_event(
            &mut output,
            &mut live,
            &json!({"event":"llm_output","data":{"model_round":1,"answer":"Fixture answer"}}),
        )
        .unwrap();
        apply_event(
            &mut output,
            &mut live,
            &json!({"event":"turn_terminal","data":{
                "status":"completed",
                "message_stats":{"interaction_duration_s": 1.5, "toolCalls": 0}
            }}),
        )
        .unwrap();
        let model = live.model();
        let metrics: Vec<(String, String)> = (0..slint::Model::row_count(&model))
            .filter_map(|index| slint::Model::row_data(&model, index))
            .find(|row| row.kind == crate::timeline::KIND_FOOTER)
            .map(|row| {
                row.stats
                    .iter()
                    .map(|metric| (metric.key.to_string(), metric.value.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        assert_eq!(
            metrics,
            vec![
                ("stopwatch".into(), "2s".into()),
                ("gauge-high".into(), "-".into()),
                ("bolt".into(), "--".into()),
                ("coins".into(), "--".into())
            ]
        );
    }

    /// A tool-only round ends with an llm_output whose content is empty. That
    /// frame must not leave an empty body block behind: the work process used
    /// to adopt the placeholder and render it as a blank entry under the
    /// round's thought.
    #[test]
    fn empty_tool_round_output_leaves_no_blank_process_entry() {
        let timeline = Rc::new(RefCell::new(crate::timeline::Timeline::new()));
        let mut output = TurnOutput::new("fixture-session".into(), timeline.clone());
        timeline
            .borrow_mut()
            .begin_turn("fixture-root", "Fixture input");
        let reduce = |output: &mut TurnOutput, event: Value| {
            let mut live = timeline.borrow_mut();
            apply_event(output, &mut live, &event).unwrap()
        };
        reduce(
            &mut output,
            json!({"event":"llm_request","data":{"turn_id":"fixture-root","model_round":1}}),
        );
        reduce(
            &mut output,
            json!({"event":"reasoning_delta","data":{"model_round":1,"delta":"Fixture thinking"}}),
        );
        reduce(
            &mut output,
            json!({"event":"llm_output","data":{"model_round":1,"content":""}}),
        );
        reduce(
            &mut output,
            json!({"event":"tool_call","data":{"tool_call_id":"fixture-tool","tool":"read_file","args":{"path":"example.txt"}}}),
        );
        reduce(
            &mut output,
            json!({"event":"tool_result","data":{"tool_call_id":"fixture-tool","tool":"read_file","args":{"path":"example.txt"},"result":{"ok":true,"data":{"content":"Fixture output"}}}}),
        );
        reduce(
            &mut output,
            json!({"event":"llm_request","data":{"turn_id":"fixture-root","model_round":2}}),
        );
        reduce(
            &mut output,
            json!({"event":"llm_output_delta","data":{"model_round":2,"delta":"Fixture answer"}}),
        );
        timeline.borrow_mut().flush();
        let live = timeline.borrow();
        let rows: Vec<_> = live.model().iter().collect();
        assert!(
            rows.iter()
                .all(|row| row.kind != crate::timeline::KIND_BODY || !row.text.is_empty()),
            "an empty round has no empty body block"
        );
        let bar = rows
            .iter()
            .find(|row| row.kind == crate::timeline::KIND_PROCESS)
            .unwrap();
        assert!(
            bar.process_entries
                .iter()
                .all(|entry| entry.kind != crate::timeline::KIND_BODY || !entry.text.is_empty()),
            "the fold never shows a blank entry"
        );
        assert_eq!(bar.text, crate::timeline_text::process_label(2));
    }

    /// One runtime round: admission, one reasoning segment, one tool, one
    /// answer block. The timeline must show exactly those entries, in order.
    #[test]
    fn one_tool_round_becomes_grouped_entries_and_frees_the_next_round() {
        let timeline = Rc::new(RefCell::new(crate::timeline::Timeline::new()));
        let mut output = TurnOutput::new("fixture-session".into(), timeline.clone());
        let mut live = timeline.borrow_mut();
        live.begin_turn("fixture-root", "Fixture input");
        drop(live);
        let reduce = |output: &mut TurnOutput, event: Value| {
            let mut live = timeline.borrow_mut();
            apply_event(output, &mut live, &event).unwrap()
        };
        reduce(
            &mut output,
            json!({"event":"llm_request","data":{"turn_id":"fixture-root","model_round":1}}),
        );
        reduce(
            &mut output,
            json!({"event":"reasoning_delta","data":{"model_round":1,"delta":"Fixture thinking"}}),
        );
        reduce(
            &mut output,
            json!({"event":"tool_call","data":{"tool_call_id":"fixture-tool","tool":"read_file","args":{"path":"example.txt"},"request_usage":{"total":2400}}}),
        );
        reduce(
            &mut output,
            json!({"event":"tool_result","data":{"tool_call_id":"fixture-tool","tool":"read_file","args":{"path":"example.txt"},"result":{"ok":true,"data":{"content":"Fixture output"}}}}),
        );
        reduce(
            &mut output,
            json!({"event":"llm_output_delta","data":{"model_round":1,"delta":"Fixture answer"}}),
        );
        // The frame flush is what publishes the streamed block, exactly as the
        // stream timer does once per tick.
        timeline.borrow_mut().flush();
        let live = timeline.borrow();
        let rows: Vec<_> = live.model().iter().collect();
        let kinds: Vec<_> = rows.iter().map(|row| row.kind).collect();
        assert_eq!(
            kinds,
            vec![
                crate::timeline::KIND_USER,
                crate::timeline::KIND_PROCESS,
                crate::timeline::KIND_GROUP,
                crate::timeline::KIND_REASON,
                crate::timeline::KIND_TOOL,
                crate::timeline::KIND_BODY,
            ]
        );
        let group = &rows[2];
        assert_eq!(group.text, "执行工具 1 次");
        assert!(
            !group.visible && group.group_open && group.group_idx == 0,
            "ownership batches have no second visible fold"
        );
        assert_eq!(rows[3].tool_name, "思考");
        assert_eq!(rows[3].status_kind, crate::timeline::STATUS_DONE);
        assert!(rows[3].detail.contains("Fixture thinking"));
        assert_eq!(rows[4].tool_name, "读取");
        assert_eq!(rows[4].target, "example.txt");
        assert_eq!(rows[4].status_kind, crate::timeline::STATUS_DONE);
        assert_eq!(rows[4].payload, 4);
        assert_eq!(rows[5].text, "Fixture answer");
        // The process is the sole handle from the first thought onward.
        assert_eq!(
            rows[1].text,
            crate::timeline_text::process_label(2),
            "the bar counts the steps it already holds",
        );
        assert!(rows[1].visible, "one batch uses the process bar");
        assert_eq!(rows[5].process_idx, crate::timeline::NO_PROCESS);
        // A second round freezes the first block and opens a new batch.
        drop(live);
        reduce(
            &mut output,
            json!({"event":"llm_request","data":{"turn_id":"fixture-root","model_round":2}}),
        );
        reduce(
            &mut output,
            json!({"event":"tool_call","data":{"tool_call_id":"fixture-tool-2","tool":"execute_command","args":{"command":"fixture"},"result":{"data":{"stdout":"ok","returncode":0}}}}),
        );
        reduce(
            &mut output,
            json!({"event":"llm_output_delta","data":{"model_round":2,"delta":"Second answer"}}),
        );
        timeline.borrow_mut().flush();
        let live = timeline.borrow();
        let rows: Vec<_> = live.model().iter().collect();
        assert_eq!(rows.len(), 9);
        assert!(rows[5].foldable, "the first answer block freezes");
        assert_eq!(rows[6].kind, crate::timeline::KIND_GROUP);
        assert_eq!(rows[6].group_idx, 1);
        assert_eq!(rows[8].kind, crate::timeline::KIND_BODY);
        assert_eq!(rows[8].text, "Second answer");
        // Two batches plus an intermediate note is a process: the bar takes
        // over, its batches come open with it, and only the newest answer stays
        // outside.
        assert!(rows[1].visible, "the process bar earns its place");
        assert_eq!(
            rows[1].text,
            crate::timeline_text::process_label(4),
            "thinking, one call, the frozen note and the second call",
        );
        assert!(
            !rows[1].summary.is_empty(),
            "the folded bar reads out what the turn last did"
        );
        for row in rows.iter().skip(2).take(6) {
            assert_eq!(row.process_idx, rows[1].process_idx, "step {row:?} escaped");
            assert!(
                row.process_open == rows[1].open
                    && (row.group_idx == crate::timeline::NO_GROUP || row.group_open),
                "the process follows its disclosure without a second batch gate"
            );
        }
        assert_eq!(rows[8].process_idx, crate::timeline::NO_PROCESS);
    }

    /// One `execute_command` call streams its stdout over `command_session_*`
    /// frames. They describe that call, so the work process must show one entry
    /// — not the command plus a separate command session.
    #[test]
    fn one_command_invocation_streams_into_a_single_process_entry() {
        let timeline = Rc::new(RefCell::new(crate::timeline::Timeline::new()));
        let mut output = TurnOutput::new("fixture-session".into(), timeline.clone());
        timeline
            .borrow_mut()
            .begin_turn("fixture-root", "Fixture input");
        let reduce = |output: &mut TurnOutput, event: Value| {
            let mut live = timeline.borrow_mut();
            apply_event(output, &mut live, &event).unwrap()
        };
        reduce(
            &mut output,
            json!({"event":"tool_call","data":{
                "tool_call_id":"fixture-call","tool":"执行命令","tool_display_name":"执行命令",
                "args":{"content":"fixture-command"}
            }}),
        );
        for event in [
            json!({"event":"command_session_start","data":{
                "tool_call_id":"fixture-call","tool_display_name":"执行命令",
                "command_session_id":"fixture-stream","command_index":0,
                "command":"fixture-command","status":"running"
            }}),
            json!({"event":"command_session_delta","data":{
                "tool_call_id":"fixture-call","tool_display_name":"执行命令",
                "command_session_id":"fixture-stream","command_index":0,
                "command":"fixture-command","delta":"fixture output\n"
            }}),
            json!({"event":"command_session_exit","data":{
                "tool_call_id":"fixture-call","tool_display_name":"执行命令",
                "command_session_id":"fixture-stream","command_index":0,
                "command":"fixture-command","exit_code":0,"status":"exited"
            }}),
            json!({"event":"tool_result","data":{
                "tool_call_id":"fixture-call","tool":"执行命令","tool_display_name":"执行命令",
                "args":{"content":"fixture-command"},
                "result":{"ok":true,"data":{"stdout":"fixture output\n","exit_code":0}}
            }}),
        ] {
            reduce(&mut output, event);
        }

        let live = timeline.borrow();
        let rows: Vec<_> = live.model().iter().collect();
        let tools: Vec<_> = rows
            .iter()
            .filter(|row| row.kind == crate::timeline::KIND_TOOL)
            .collect();
        assert_eq!(tools.len(), 1, "one invocation, one entry");
        // The settled label is the verb alone; "正在执行" is the running one.
        assert_eq!(tools[0].tool_name, "执行");
        assert_eq!(tools[0].status_kind, crate::timeline::STATUS_DONE);
        let bar = rows
            .iter()
            .find(|row| row.kind == crate::timeline::KIND_PROCESS)
            .expect("the work process bar");
        assert_eq!(
            bar.process_entries
                .iter()
                .filter(|entry| entry.kind == crate::timeline::KIND_TOOL)
                .count(),
            1,
            "the process holds one command step"
        );
    }

    /// The work process states a compaction by what it left behind: the
    /// occupancy after the summary replaced the earlier turns, and how long
    /// the compaction itself took. The model round alone says nothing about
    /// either, so the row and its fold entry must carry both columns.
    #[test]
    fn compaction_entry_states_after_occupancy_and_elapsed_time() {
        let timeline = Rc::new(RefCell::new(crate::timeline::Timeline::new()));
        let mut output = TurnOutput::new("fixture-session".into(), timeline.clone());
        timeline
            .borrow_mut()
            .begin_turn("fixture-root", "Fixture input");
        let reduce = |output: &mut TurnOutput, event: Value| {
            let mut live = timeline.borrow_mut();
            apply_event(output, &mut live, &event).unwrap()
        };
        reduce(
            &mut output,
            json!({"event":"compaction","data":{
                "item_id":"fixture-root:compaction-fixture",
                "status":"done","model_round":1,
                "context_tokens":48000,
                "context_tokens_after":12000,
                "duration_ms":7420,
                "summary_text":"Fixture summary"
            }}),
        );
        let live = timeline.borrow();
        let rows: Vec<_> = live.model().iter().collect();
        let row = rows
            .iter()
            .find(|row| row.kind == crate::timeline::KIND_TOOL)
            .expect("the compaction row");
        assert_eq!(row.tool_name, "压缩");
        assert_eq!(row.model_round, 1);
        assert_eq!(
            (row.tokens.as_str(), row.duration.as_str()),
            ("12k", "7.4s")
        );
        let bar = rows
            .iter()
            .find(|row| row.kind == crate::timeline::KIND_PROCESS)
            .expect("the work process bar");
        let entry = bar
            .process_entries
            .iter()
            .find(|entry| entry.id == row.id)
            .expect("the compaction fold entry");
        assert_eq!(
            (entry.tokens.as_str(), entry.duration.as_str()),
            ("12k", "7.4s"),
            "the fold prints the same two columns as the row"
        );
    }

    /// A stopped turn keeps the partial answer and marks the tail, and later
    /// events never reopen it.
    #[test]
    fn stop_and_terminal_state_freeze_the_tail_without_new_rows() {
        let timeline = Rc::new(RefCell::new(crate::timeline::Timeline::new()));
        let mut output = TurnOutput::new("fixture-session".into(), timeline.clone());
        timeline
            .borrow_mut()
            .begin_turn("fixture-root", "Fixture input");
        let mut live = timeline.borrow_mut();
        apply_event(
            &mut output,
            &mut live,
            &json!({"event":"llm_output_delta","data":{"model_round":1,"delta":"Fixture partial"}}),
        )
        .unwrap();
        apply_event(
            &mut output,
            &mut live,
            &json!({"event":"compaction","data":{"summary_text":"Fixture summary"}}),
        )
        .unwrap();
        // A call that is still running when the turn is cancelled must not keep
        // spinning: the settlement marks it failed.
        apply_event(
            &mut output,
                        &mut live,
            &json!({"event":"tool_call","data":{"tool_call_id":"fixture-open","tool":"execute_command","args":{"command":"fixture"}}}),
        )
        .unwrap();
        apply_event(
            &mut output,
            &mut live,
            &json!({"event":"turn_terminal","data":{"status":"cancelled"}}),
        )
        .unwrap();
        assert_eq!(output.state(), "已停止");
        let before = live.row_count();
        assert!(!apply_event(
            &mut output,
            &mut live,
            &json!({"event":"final","data":{"content":"Late answer"}}),
        )
        .unwrap());
        assert_eq!(live.row_count(), before);
        live.flush();
        live.finish(crate::timeline::Settle::Failed);
        let rows: Vec<_> = live.model().iter().collect();
        assert!(
            rows.iter().any(|row| row.kind == crate::timeline::KIND_TOOL
                && row.status_kind == crate::timeline::STATUS_FAILED),
            "a failed turn marks its running entries"
        );
        assert!(
            rows.iter()
                .all(|row| row.status_kind != crate::timeline::STATUS_RUNNING),
            "no entry keeps spinning after the turn settles"
        );
        let bodies: Vec<_> = rows
            .iter()
            .filter(|row| row.kind == crate::timeline::KIND_BODY)
            .collect();
        assert_eq!(bodies.len(), 1);
        assert_eq!(bodies[0].text, "Fixture partial");
    }

    fn fixture_panel() -> InquiryState {
        inquiry_from_payload(&json!({
            "questions": [
                {"question": "Fixture question one", "multiple": true, "options": [
                    {"label": "First", "description": "fixture note", "recommended": true},
                    {"label": "Second"},
                ]},
                {"question": "Fixture question two", "options": [
                    {"label": "Alpha"}, {"label": "Beta"},
                ]},
                {"question": "Fixture question three", "options": []},
            ]
        }))
        .expect("a payload with questions projects a panel")
    }

    /// The card is a projection of the payload: every question survives, an
    /// option-less one is dropped instead of rendering an empty page, and an
    /// empty payload means there is no card at all.
    #[test]
    fn inquiry_payload_projects_every_question() {
        let panel = fixture_panel();
        assert_eq!(panel.questions.len(), 2);
        assert!(panel.questions[0].multiple);
        assert!(!panel.questions[1].multiple);
        assert_eq!(panel.questions[0].options.len(), 2);
        assert_eq!(panel.questions[0].options[0].label, "First");
        assert_eq!(panel.questions[0].options[0].description, "fixture note");
        assert!(panel.questions[0].options[0].recommended);
        assert_eq!(panel.questions[1].options[1].label, "Beta");
        assert_eq!(panel.page, 0);
        assert!(inquiry_from_payload(&json!({"questions": []})).is_none());
        assert!(inquiry_from_payload(&json!({"questions": [{"question": "x"}]})).is_none());
    }

    /// One answered question already unlocks the send (the web client's gate:
    /// a user may answer in their own words and skip the rest), the answers
    /// become one message in the shape the model is fed, and the questions the
    /// user left alone say 未作答 instead of printing an empty answer.
    #[test]
    fn inquiry_answers_gate_the_send_and_compose_one_message() {
        let mut panel = fixture_panel();
        assert!(!panel.has_answer(), "an untouched panel is not an answer");
        assert!(!panel.all_answered());

        panel.move_page(1);
        panel.toggle_option(1, 1);
        assert!(!panel.questions[0].options.iter().any(|o| o.selected));
        assert!(
            panel.has_answer(),
            "one answered question is already a sendable answer"
        );
        assert!(!panel.all_answered(), "the first question is still open");
        assert_eq!(
            panel.reply(),
            "【问询面板选择】\n问题 1/2：Fixture question one\n答案：未作答\n问题 2/2：Fixture question two\n答案：Beta"
        );

        panel.move_page(-1);
        panel.toggle_option(0, 0);
        panel.toggle_option(0, 1);
        assert!(
            panel.questions[0].options.iter().all(|o| o.selected),
            "a multi choice keeps both ticks"
        );
        assert!(panel.all_answered());
        assert_eq!(
            panel.reply(),
            "【问询面板选择】\n问题 1/2：Fixture question one\n答案：First、Second\n问题 2/2：Fixture question two\n答案：Beta"
        );

        // Re-picking the only single choice takes that question's answer back
        // off; the panel stays sendable because the other one is answered.
        panel.move_page(1);
        panel.toggle_option(1, 1);
        assert!(!panel.all_answered());
        assert!(panel.has_answer());
        panel.toggle_option(1, 0);
        assert!(panel.questions[1].options[0].selected);
        assert!(!panel.questions[1].options[1].selected);
    }

    /// 翻页只是移动光标：它既不会顺手推进/提交面板，也不会被「当前这一页已答」
    /// 拉走。之前翻页走的是答题流程，点 ‹ 要么被 `advance_after_answer` 推到
    /// 更后面一页，要么（最后一页时）直接把整块面板提交掉，用户因此回不到第一题。
    #[test]
    fn inquiry_paging_never_advances_or_submits_by_itself() {
        let mut panel = inquiry_from_payload(&json!({
            "questions": [
                {"question": "Fixture one", "options": [{"label": "A"}, {"label": "B"}]},
                {"question": "Fixture two", "options": [{"label": "C"}, {"label": "D"}]},
                {"question": "Fixture three", "options": [{"label": "E"}, {"label": "F"}]},
            ]
        }))
        .expect("a three-question panel");
        panel.toggle_option(0, 0);
        assert!(
            !panel.advance_after_answer(0),
            "the flow moves to question 2"
        );
        assert_eq!(panel.page, 1);
        panel.questions[1].other = "fixture note".into();

        // The old handler: move the page, then run the answer flow for the
        // question just left. Its answer pushes the cursor off the page the
        // user picked.
        let mut wrong = panel.clone();
        let left = wrong.current_index();
        wrong.move_page(-1);
        wrong.advance_after_answer(left);
        assert_ne!(wrong.page, 0, "this is the ‹ that would not go back");

        // On the last question the same composition submits the whole panel.
        let mut last = fixture_panel();
        last.questions[0].options[0].selected = true;
        last.move_page(1);
        last.questions[1].other = "fixture note".into();
        let mut wrong = last.clone();
        let left = wrong.current_index();
        wrong.move_page(-1);
        assert!(
            wrong.advance_after_answer(left),
            "the old ‹ sent the panel instead of going back"
        );

        // The view path only moves the cursor.
        panel.move_page(-1);
        assert_eq!(panel.page, 0, "‹ lands on the previous question");
        assert!(panel.questions[0].options[0].selected, "answers survive");
        assert_eq!(panel.questions[1].other, "fixture note");
        assert!(panel.has_answer());
    }

    /// The expanded stack answers by question ordinal, not by page position,
    /// and 使用推荐 ticks the recommended option the way the quick menu does.
    #[test]
    fn inquiry_expanded_and_recommended_address_their_own_question() {
        let mut panel = fixture_panel();
        panel.expanded = true;
        panel.toggle_option(1, 1);
        assert!(panel.questions[1].options[1].selected);
        assert!(
            !panel.questions[0].options.iter().any(|o| o.selected),
            "the second question's tick never lands on the first"
        );

        panel.use_recommended(0);
        assert!(panel.questions[0].options[0].selected);
        assert!(
            !panel.questions[0].options[1].selected,
            "a single-choice quick answer keeps one tick"
        );
        panel.questions[0].multiple = true;
        panel.questions[0].options[0].selected = false;
        panel.use_recommended(0);
        assert!(panel.questions[0].options[0].selected);
    }

    /// 无偏好 is a full answer for its own question and nothing else, and the
    /// free text rides along with the ticks the user kept.
    #[test]
    fn inquiry_no_preference_and_free_text_answer_one_question() {
        let mut panel = fixture_panel();
        panel.toggle_option(0, 0);
        assert!(!InquiryState::is_answered(&panel.questions[1]));
        panel.questions[0].other = "  Fixture extra  ".into();
        assert!(
            InquiryState::is_answered(&panel.questions[0]),
            "free text alone answers a question"
        );
        assert!(panel.reply().contains("答案：First、Fixture extra"));

        panel.toggle_no_preference(0);
        assert!(panel.questions[0].no_preference);
        assert!(
            panel.questions[0]
                .options
                .iter()
                .all(|option| !option.selected),
            "无偏好 replaces the ticks of its own question"
        );
        assert!(panel.questions[0].other.is_empty());
        panel.move_page(1);
        panel.toggle_option(1, 0);
        assert!(panel.all_answered());
        assert_eq!(
            panel.reply(),
            "【问询面板选择】\n问题 1/2：Fixture question one\n答案：无偏好\n问题 2/2：Fixture question two\n答案：Alpha"
        );
        panel.move_page(-1);
        panel.toggle_no_preference(0);
        assert!(!panel.questions[0].no_preference);
        assert!(!panel.all_answered());
    }

    /// Paging is a cursor, not a reset: each question keeps what was chosen and
    /// the index never leaves the panel.
    #[test]
    fn inquiry_paging_keeps_answers_and_stays_in_range() {
        let mut panel = fixture_panel();
        panel.toggle_option(0, 1);
        panel.move_page(4);
        assert_eq!(panel.page, 1, "the cursor clamps at the last question");
        panel.questions[1].other = "fixture note".into();
        panel.move_page(-3);
        assert_eq!(panel.page, 0);
        assert!(panel.questions[0].options[1].selected);
        assert_eq!(panel.questions[1].other, "fixture note");
        assert_eq!(panel.current_index(), 0);
    }

    /// Two panels that ask the very same question in different turns are
    /// different panels: the replay guard keys on the waiting turn's identity,
    /// not on the wording, so a re-asked question still opens the card.
    #[test]
    fn inquiry_consumption_key_distinguishes_identical_questions() {
        let mut first = fixture_panel();
        first.inquiry_turn_id = "fixture-turn-a".into();
        let mut second = fixture_panel();
        second.inquiry_turn_id = "fixture-turn-b".into();
        assert_ne!(
            first.consumption_key("fixture-session"),
            second.consumption_key("fixture-session"),
            "identical wording in a new turn must survive the replay guard"
        );
        let mut replay = fixture_panel();
        replay.inquiry_turn_id = "fixture-turn-a".into();
        assert_eq!(
            first.consumption_key("fixture-session"),
            replay.consumption_key("fixture-session"),
            "the same turn republishing the same panel is one panel"
        );
    }

    /// The runtime wraps every payload as `{session_id, timestamp, data}`, so
    /// the panel reads the questions one level below the stream envelope.
    /// A finished plan checks off in the capsule and never spins again: the
    /// predicate that drives the pill keys on the steps, not on the phase.
    #[test]
    fn finished_plan_is_the_check_off_state() {
        let done = [("甲".to_string(), "completed".to_string())];
        assert!(plan_all_done(&done));
        let mixed = [
            ("甲".to_string(), "completed".to_string()),
            ("乙".to_string(), "in_progress".to_string()),
        ];
        assert!(!plan_all_done(&mixed));
        let pending = [("甲".to_string(), "pending".to_string())];
        assert!(!plan_all_done(&pending));
        // 没有计划就不该出现对勾：胶囊本身此时也隐藏。
        assert!(!plan_all_done(&[]));
    }

    #[test]
    fn inquiry_event_unwraps_the_stream_envelope() {
        let panel = inquiry_from_payload(event_data(&json!({
            "event": "question_panel",
            "data": {"session_id": "fixture", "timestamp": "0",
                     "data": {"questions": [
                        {"question": "Wrapped?", "options": [{"label": "Yes"}]}]}}
        })))
        .expect("the wrapped payload still projects a panel");
        assert_eq!(panel.questions.len(), 1);
        assert_eq!(panel.questions[0].question, "Wrapped?");
    }
}
