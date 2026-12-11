use super::background_task_footer::BackgroundTaskFooter;
use super::frame_scheduler::FrameRequester;
use anyhow::{anyhow, Result};
use chrono::TimeZone;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use futures::StreamExt;
use ratatui::layout::Position;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{self, error::TryRecvError};
use unicode_width::UnicodeWidthStr;
use wunder_server::approval::{
    new_channel as new_approval_channel, ApprovalRequest, ApprovalRequestKind, ApprovalResponse,
};
use wunder_server::interlink::client::Decision;
use wunder_server::schemas::StreamEvent;
use wunder_server::storage::ThreadOpenLeaseStatus;
use wunder_server::user_tools::UserMcpServer;
use wunder_server::ThreadChangeFrame;

const LOCAL_THREAD_LEASE_TTL_S: f64 = 15.0;

use crate::args::GlobalArgs;
use crate::command_session_display::{
    CommandSessionDisplayState, CommandSessionUpdate, CommandSessionView,
};
use crate::render::FinalEvent;
use crate::runtime::CliRuntime;
use crate::slash_command::{self, ParsedSlashCommand, SlashCommand};
use crate::tui::command_center::{CommandCenterState, ThreadStatusFilter};
use crate::tui::pointer::{wheel_direction, WheelScroll};
use crate::tui::thread_registry::ThreadRegistry;
use crate::tui::ui::centered_picker::{BodyLine, CenteredListSpec, PickerRow, MAX_VISIBLE_ROWS};

const MAX_LOG_ENTRIES: usize = super::transcript::MAX_TRANSCRIPT_CELLS;
const MAX_LOG_TOTAL_CHARS: usize = super::transcript::MAX_TRANSCRIPT_CHARS;
const MAX_PENDING_TEMP_TOOL_CELLS: usize = 32;
/// Durable replay page size; aligned with the shared feeder (根治方案 §3.3).
const REPLAY_PAGE_SIZE: usize = 200;
/// Bounded pages per replay pass so a stalled read never pins the UI (I6).
const MAX_REPLAY_PAGES: usize = 4;
/// Durable feed frames folded per thread per tick. The feed channel itself is
/// bounded, so this only caps how much work one tick takes.
const DURABLE_FEED_FRAMES_PER_TICK: usize = 64;
/// Feed depth proving this client is the slow side (根治方案 §3.4): stop the live
/// feed and catch up with one bounded replay pass instead of folding frame by
/// frame while the UI lags behind.
const DURABLE_FEED_SLOW_DEPTH: usize = 192;
/// Transcript cells a durable heal may fold into. A replayed item can only
/// overlap the text the interrupted stream wrote at the tail of the transcript,
/// so the scan stays bounded instead of searching the whole history.
const MAX_HEAL_SCAN_CELLS: usize = 64;
const MAX_DRAIN_MESSAGES_PER_TICK_BASE: usize = 400;
const MAX_DRAIN_MESSAGES_PER_TICK_CATCHUP: usize = 1400;
const STREAM_CATCHUP_ENTER_DEPTH: usize = 120;
const STREAM_CATCHUP_EXIT_DEPTH: usize = 48;
const STREAM_CATCHUP_ENTER_HOLD: Duration = Duration::from_millis(120);
const STREAM_CATCHUP_EXIT_HOLD: Duration = Duration::from_millis(260);
const CTRL_C_EXIT_WINDOW: Duration = Duration::from_millis(1500);
/// Rows one arrow key pages the transcript by while the reader is away from the
/// tail: one wheel notch, so the arrows and the wheel move the same distance.
const TRANSCRIPT_ARROW_SCROLL_ROWS: u16 = 3;
const MAX_PERSISTED_HISTORY: usize = 200;
const MAX_HISTORY_ENTRY_CHARS: usize = 4000;
const MAX_PERSISTED_POPUP_RECENTS: usize = 120;
const POPUP_VISIBLE_LIMIT: usize = 7;
const POPUP_MAX_CANDIDATES: usize = 120;
const LARGE_PASTE_CHAR_THRESHOLD: usize = 1000;
#[cfg(not(windows))]
const PASTE_BURST_CHAR_GAP: Duration = Duration::from_millis(8);
#[cfg(windows)]
const PASTE_BURST_CHAR_GAP: Duration = Duration::from_millis(30);
#[cfg(not(windows))]
const PASTE_BURST_ACTIVE_IDLE_TIMEOUT: Duration = Duration::from_millis(8);
#[cfg(windows)]
const PASTE_BURST_ACTIVE_IDLE_TIMEOUT: Duration = Duration::from_millis(60);
const SUPPRESSED_CLIPBOARD_PASTE_TIMEOUT: Duration = Duration::from_millis(1200);
mod commands;
#[path = "context_panel.rs"]
pub(crate) mod context_panel;
mod input_placeholders;
mod input_selection;
mod plan_panel;
mod text_selection;
mod thread_ui_state;
#[path = "trajectory.rs"]
pub(crate) mod trajectory;
mod transcript_rows;
mod transcript_search;
mod transcript_view;
use input_selection::MouseSelection;
use text_selection::build_transcript_hit_map;
use text_selection::TranscriptHitMap;
use text_selection::TranscriptSelection;
use text_selection::WindowPoint;
#[cfg(test)]
use text_selection::CLIPBOARD_WRITER;
use thread_ui_state::ThreadUiState;
use transcript_search::TranscriptSearch;

pub(super) mod helpers;
mod patch_log;
mod session_warnings;

use helpers::*;
use input_placeholders::*;
use patch_log::*;

/// The reasoning-effort ladder shared with the desktop input area. `Alt+,` and
/// `Alt+.` step through it; the value lands in `model_reasoning_effort`.
pub(crate) const REASONING_EFFORT_LADDER: [&str; 3] = ["low", "medium", "high"];
pub(crate) const DEFAULT_REASONING_EFFORT: &str = "medium";

/// Notice shown when a thread opens in read-only watch, and the same reason on a
/// refused send. Built in one place so the composer and the transcript cannot
/// disagree about why input is not accepted.
pub(crate) fn read_only_notice(is_zh: bool, reason: &str) -> String {
    if is_zh {
        format!("只读监视：该线程的写入权由蜂群运行持有，{reason}")
    } else {
        format!("read-only watch: an orchestration run holds this thread's write access; {reason}")
    }
}

pub(crate) fn read_only_refusal(is_zh: bool, reason: &str) -> String {
    if is_zh {
        format!("该线程处于只读监视，无法发送：{reason}")
    } else {
        format!("this thread is open in read-only watch; cannot send: {reason}")
    }
}

/// The lease is a write fence: a thread already open in another instance cannot
/// be taken over, and saying so is the whole answer. `swapped` marks the startup
/// case, where this terminal moves to a fresh thread instead of exiting.
pub(crate) fn thread_busy_notice(is_zh: bool, session_id: &str, swapped: bool) -> String {
    let mut text = if is_zh {
        format!("无法打开线程 {session_id}：它正被桌面版或其他命令行实例打开。")
    } else {
        format!(
            "cannot open thread {session_id}: it is open in the desktop or another CLI instance."
        )
    };
    text.push_str(if is_zh {
        if swapped {
            "已在新线程中启动；关闭占用它的实例后用 /resume 重新打开该线程。"
        } else {
            "关闭占用它的实例后再试。"
        }
    } else if swapped {
        " Started a fresh thread; close that instance and use /resume to reopen it."
    } else {
        " Close it and try again."
    });
    text
}

pub(crate) fn read_only_placeholder(is_zh: bool) -> &'static str {
    if is_zh {
        "⊘ 只读监视：该线程的写入权由蜂群运行持有"
    } else {
        "⊘ read-only watch: an orchestration run holds this thread's write access"
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogKind {
    Info,
    User,
    Assistant,
    Reasoning,
    Approval,
    Inquiry,
    Tool,
    /// The `update_plan` card: the model's execution plan, replaced in place.
    Plan,
    Error,
}

type LogEntry = super::transcript::TranscriptCell<LogKind, SpecialLogEntry, MarkdownCache>;

#[derive(Debug, Clone)]
struct MarkdownCache {
    width: u16,
    lines: Vec<Line<'static>>,
}

#[derive(Debug)]
struct StreamedMarkdownState {
    index: usize,
    wrap_width: usize,
    collector: super::markdown_stream::MarkdownStreamCollector,
    preview_lines: Vec<Line<'static>>,
}

#[derive(Debug, Clone, Copy)]
pub struct TranscriptRenderEntry {
    pub global_index: usize,
}

#[derive(Debug, Clone)]
pub struct TranscriptRenderWindow {
    pub entries: Vec<TranscriptRenderEntry>,
    /// Visual row counts of `entries`, in order. Click hit-testing maps a pointer row
    /// onto a card with these, the same numbers the window was chosen with.
    pub window_line_counts: Vec<usize>,
    pub local_scroll: u16,
    pub total_lines: usize,
}

#[derive(Debug, Clone)]
pub struct TranscriptRenderedView {
    /// Tab-projected display lines, shared with the cache so a frame only pays
    /// one Vec clone for the lines it is about to mark. The projection itself is
    /// done once per cache build, not once per frame.
    pub lines: Arc<Vec<Line<'static>>>,
    pub local_scroll: u16,
}

#[derive(Debug, Clone)]
struct TranscriptRenderCache {
    width: u16,
    height: u16,
    revision: u64,
    selected: Option<usize>,
    offset_from_bottom: usize,
    log_entries: usize,
    raw_output: bool,
    /// 欢迎头像升起动画的帧号，静止时为 `None`。相位是画出来的而不是转录内容
    /// 的一部分，所以必须进键：否则动画期间整帧复用，头像冻在首帧。
    reveal_frame: Option<u64>,
    /// Logical text (tabs intact): what copying, word picks and URL hits read.
    lines: Arc<Vec<Line<'static>>>,
    /// The same lines after eight-column tab projection: what the frame paints.
    projected: Arc<Vec<Line<'static>>>,
    local_scroll: u16,
}

/// One selectable popup line: what the user picks, and an optional aside that
/// says what it is. Command rows carry a one-line description on the right;
/// file, app and skill rows usually carry none.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PopupRow {
    pub label: String,
    pub detail: String,
}

#[derive(Debug, Clone)]
pub struct PopupView {
    pub lines: Vec<PopupRow>,
    pub selected_index: Option<usize>,
}

impl PopupRow {
    /// A row that is only a token (`@file`, `$app`, `#skill`): there is nothing
    /// to explain on the right, so the list renders it as a single column.
    pub(crate) fn from_label(label: String) -> Self {
        Self {
            label,
            detail: String::new(),
        }
    }
}

/// One frame's worth of composer content: the visible wrapped draft lines as styled
/// `Line`s, kept **logical** (tabs stay tabs, placeholders stay text), plus the caret in
/// the projected display space. The composer owns the last step before the screen —
/// placeholder span styling and the `text_tabs` tab projection — so copy and submit keep
/// reading the draft's own characters while the frame reaches eight-column stops. Carrying
/// `Line`s instead of a joined string is what lets a later selection pass paint spans
/// without the display layer reparsing text.
#[derive(Debug, Clone)]
pub struct InputView {
    pub lines: Vec<Line<'static>>,
    pub cursor_x: u16,
    pub cursor_y: u16,
}

/// Stable identity of one tool invocation inside a thread. The session scope is
/// implied: these maps live inside the thread-scoped view state and never cross
/// threads. Results are matched back to their card through this key only.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct ToolCallKey {
    pub turn_id: Option<String>,
    pub tool_call_id: String,
}

impl ToolCallKey {
    fn from_payload(payload: &Value) -> Option<Self> {
        let tool_call_id = payload
            .get("tool_call_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())?;
        let turn_id = payload
            .get("turn_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_string);
        Some(Self {
            turn_id,
            tool_call_id: tool_call_id.to_string(),
        })
    }
}

/// Which pending card flavor a temp cell stands in for. Cards created by events
/// without a stable `tool_call_id` are migrated explicitly once the result
/// carries one; same-kind FIFO keeps arrival order for fully ID-less streams.
#[derive(Debug, Clone, PartialEq, Eq)]
enum TempToolKind {
    Patch,
    Command,
    Generic(String),
}

impl TempToolKind {
    fn matches_result(&self, tool: &str, special: Option<&SpecialLogEntry>) -> bool {
        match self {
            Self::Patch => special.is_some_and(SpecialLogEntry::is_pending_patch),
            Self::Command => special.is_some_and(SpecialLogEntry::is_pending_command),
            Self::Generic(name) => {
                // A resumed thread can replay a row under a spelling the engine no longer
                // emits; compare the resolved name or a pending card never closes.
                crate::tool_presentation::canonical_tool_name(name)
                    == crate::tool_presentation::canonical_tool_name(tool)
                    && special.is_some_and(|entry| entry.is_pending_tool_named(name))
            }
        }
    }
}

#[derive(Debug, Clone)]
struct PendingTempToolCell {
    kind: TempToolKind,
    index: usize,
}

#[derive(Debug, Clone)]
pub struct CommandCenterRow {
    pub session_id: String,
    pub title: String,
    pub status: String,
    pub marker: char,
    pub updated_at: String,
    /// Workspace cell: the folder's display name, its colour, and the id it
    /// groups under. `agent` is gone with multi-agent: the row is a task.
    pub workspace: Option<String>,
    pub workspace_color: Option<String>,
    pub workspace_id: Option<String>,
    pub parent: Option<String>,
    pub spawn_label: Option<String>,
    pub unread_events: usize,
    pub needs_replay: bool,
    pub pending_approvals: usize,
    pub pending_events: usize,
    pub stream_active: bool,
    pub child_threads: i64,
    /// Durable user rounds read from the thread tail.
    pub user_round: i64,
    pub tool_calls: i64,
    pub context_tokens: i64,
    /// Last activity line from the catalog: stage while running, turn summary after.
    pub last_activity: Option<String>,
    /// Durable `change_seq` watermark of this thread in the catalog.
    pub change_seq: i64,
    /// Durable changes the local projection has not folded yet.
    pub durable_unread: i64,
    pub pending_reason: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CommandCenterView {
    pub rows: Vec<CommandCenterRow>,
    pub selected_session_id: Option<String>,
    pub filter: String,
    pub filter_counts: Vec<(String, usize)>,
    pub search: String,
    pub searching: bool,
    pub help: bool,
    pub group: String,
    /// Node-level interlink tunnel state. Kept off the rows: a tunnel belongs to
    /// this process, not to any one thread.
    pub tunnel: crate::interlink_tunnel::TunnelSummary,
}

/// Nothing the first frame needs, so it is computed after the terminal already
/// accepts input and applied as each item lands (codex's provisional composer).
pub(crate) enum StartupFill {
    WorkspaceFiles(Vec<IndexedFile>),
    PopupCatalog {
        app_hints: Vec<String>,
        skill_hints: Vec<String>,
        enabled_skill_names: HashSet<String>,
    },
    ModelStatus(ModelStatusSnapshot),
    SessionStats(crate::SessionStatsSnapshot),
}

/// The footer/status facts read from the engine config in one pass.
#[derive(Debug, Clone, Default)]
pub(crate) struct ModelStatusSnapshot {
    pub model_name: String,
    pub tool_call_mode: String,
    pub reasoning_effort: String,
    pub approval_mode: String,
    pub max_context: Option<u32>,
    pub max_rounds: u32,
}

pub(crate) enum StreamMessage {
    Event {
        session_id: String,
        event: StreamEvent,
    },
    Error {
        session_id: String,
        error: String,
    },
    Done {
        session_id: String,
    },
}

/// Collected fields of `/model add`, filled one answer at a time.
#[derive(Debug, Clone, Default)]
struct ModelWizardState {
    base_url: Option<String>,
    api_key: Option<String>,
    model_name: Option<String>,
}

#[derive(Debug, Clone, Copy)]
struct WrappedInputLine {
    start: usize,
    end: usize,
}

/// Who owns the pointer. `Capture` lets the app read clicks and the wheel, so
/// cards, disclosure rows and the composer respond. `Native` releases mouse
/// capture to the terminal, which is how a reader gets native selection, copy
/// and the console's own scrollback wheel back.
///
/// The default is a capability decision, not a preference. The main screen is
/// an inline viewport whose finished rows live in the console scrollback. A
/// legacy conhost stops scrolling that scrollback the moment mouse input is
/// captured, and does not reliably deliver wheel records to the app either —
/// exactly the "the wheel is dead" state. On such a console the pointer stays
/// native; a console that parses escapes can safely be captured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MouseMode {
    Capture,
    Native,
}

impl MouseMode {
    fn captures_mouse(self) -> bool {
        matches!(self, Self::Capture)
    }
}

fn default_mouse_mode() -> MouseMode {
    if cfg!(test) {
        // Pointer behaviour is exercised against a virtual terminal in tests;
        // it must not depend on the console the test runner happens to use.
        return MouseMode::Capture;
    }
    if cfg!(windows) && !super::console_parses_ansi() {
        MouseMode::Native
    } else {
        MouseMode::Capture
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FocusArea {
    Input,
    Transcript,
}

#[derive(Debug, Clone)]
struct ResumePickerState {
    sessions: Vec<wunder_server::ThreadSnapshot>,
    selected: usize,
    /// `/resume --all` 打开时列出所有工作区，标题下注明范围。
    all_workspaces: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HistorySearchDirection {
    Reverse,
    Forward,
}

/// State of the Ctrl+R / Ctrl+S composer history search.
#[derive(Debug, Clone)]
struct HistorySearchState {
    query: String,
    direction: HistorySearchDirection,
    match_index: Option<usize>,
    /// What the composer held before the search started, restored on cancel.
    original_input: String,
}

#[derive(Debug, Clone)]
struct InquiryRoute {
    label: String,
    description: Option<String>,
    recommended: bool,
}

/// 一题：问题正文 + 候选路线 + 是否多选。一次问询可含多题，终端里按全局编号
/// 连续出题，云端版前端则按页展示。
#[derive(Debug, Clone)]
struct InquiryQuestion {
    question: String,
    routes: Vec<InquiryRoute>,
    multiple: bool,
}

#[derive(Debug, Clone)]
struct InquiryPanelState {
    inquiry_turn_id: Option<String>,
    questions: Vec<InquiryQuestion>,
}

impl InquiryPanelState {
    /// 展平后的 (题序, 路线)，供全局编号、上下键移动与越界校验使用。
    fn flat_routes(&self) -> Vec<(usize, &InquiryRoute)> {
        self.questions
            .iter()
            .enumerate()
            .flat_map(|(question_index, question)| {
                question
                    .routes
                    .iter()
                    .map(move |route| (question_index, route))
            })
            .collect()
    }

    fn route_count(&self) -> usize {
        self.questions.iter().map(|item| item.routes.len()).sum()
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, Default)]
struct InputHistoryStore {
    entries: Vec<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, Default)]
struct PopupRecentStore {
    items: Vec<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct IndexedFile {
    path: String,
    lowered: String,
}

/// One follow-up held for the moment the thread frees. The attachment payload is
/// already converted, so a queued turn sends exactly what the composer had at
/// the time it was typed instead of re-reading files an edit may have changed.
#[derive(Debug, Clone)]
struct QueuedPrompt {
    prompt: String,
    user_echo: String,
    attachments: Option<Vec<wunder_server::schemas::AttachmentPayload>>,
    inquiry_turn_id: Option<String>,
}

pub struct TuiApp {
    runtime: CliRuntime,
    global: GlobalArgs,
    frame_requester: FrameRequester,
    display_language: String,
    session_id: String,
    /// The name of the thread on screen, read from the session record. It names
    /// the OS window too, so it is refreshed whenever the thread or its name
    /// changes rather than derived again from the transcript.
    session_title: String,
    input: String,
    input_cursor: usize,
    input_viewport_width: u16,
    transcript_viewport_width: u16,
    transcript_viewport_height: u16,
    transcript_rendered_lines: usize,
    transcript_render_revision: u64,
    transcript_render_cache: Option<TranscriptRenderCache>,
    /// What each addressable transcript row is made of: the card that owns it and the
    /// logical line under it. Rebuilt with the rendered view.
    transcript_hit: TranscriptHitMap,
    /// The range a pointer drag picked up. Releasing a non-empty range copies it, and the
    /// mark stays until the next click.
    transcript_selection: Option<TranscriptSelection>,
    /// Last press and how many of them landed within the double-click window, so the
    /// second click selects a word and the third a line.
    pointer_click_at: Option<Instant>,
    pointer_click_row: usize,
    pointer_click_column: usize,
    pointer_click_count: u8,
    /// Where the composer text actually got painted on the last frame, with the wrapped
    /// line ranges and scroll that go with it: a click is answered against the same wrap
    /// the reader saw, not against a re-wrap that could disagree with it.
    input_hit_area: Rect,
    input_hit_start: usize,
    input_hit_lines: Vec<WrappedInputLine>,
    /// A pointer gesture over the draft: the anchor and the unit it was cut to. Booked in
    /// byte offsets of the draft, so a scroll cannot orphan it and a resize does not have
    /// to re-point it.
    input_selection: Option<MouseSelection>,
    /// A manual top wrap row for the composer band, `None` while the band auto-follows the
    /// caret. The wheel and a drag that runs off the edge set it; any caret motion or edit
    /// hands the band back to the caret.
    input_scroll: Option<usize>,
    /// The composer's own click chain, kept apart from the transcript's so a double click
    /// in one region cannot chain into the other.
    input_click_at: Option<Instant>,
    input_click_row: usize,
    input_click_column: usize,
    input_click_count: u8,
    /// Rows each card takes at the current width, so choosing the window is a lookup
    /// rather than a re-wrap of the whole transcript.
    transcript_rows: transcript_rows::TranscriptRows,
    transcript_view: transcript_view::TranscriptView,
    trajectory_view: Option<trajectory::TrajectoryView>,
    /// `/context` composition overlay; `None` when closed.
    context_panel: Option<context_panel::ContextPanelState>,
    /// Shell-side unobserved-after-compaction flag for the visible thread.
    context_unobserved_after_compaction: bool,
    /// Cards the reader opened with Enter, keyed by cell identity so trimming the
    /// transcript cannot re-point an opening at an unrelated card.
    expanded_cards: std::collections::BTreeSet<u64>,
    /// Cards the transcript search opened so a hit inside them is readable. Kept apart from
    /// `expanded_cards` on purpose: that one is the reader's own ledger and survives a
    /// search, this one is borrowed for the length of the search and never written into the
    /// reader's. Same key (cell identity), so a trim cannot re-point an opening either.
    search_expanded_cards: std::collections::BTreeSet<u64>,
    /// Bumped whenever `search_expanded_cards` changes. It is the exact, cheap form of "which
    /// cards are open", which a scan's identity has to name: how many lines a card has, and
    /// therefore which line a collected hit points at, is a function of its fold state.
    search_expand_revision: u64,
    next_cell_id: u64,
    logs: Vec<LogEntry>,
    busy: bool,
    /// Follow-ups the user typed while the turn on screen was still running,
    /// oldest first. Codex keeps its own queue in the terminal pane instead of
    /// asking the engine to hold the input, and so does this: sending the oldest
    /// entry as soon as the thread frees keeps the running card's state intact
    /// and gives the composer something exact to show while the user waits.
    queued_prompts: VecDeque<QueuedPrompt>,
    /// The thread on screen belongs to an orchestration run that holds its write
    /// access. Reading, watching and copying stay available; only input is
    /// refused, and the engine's own reason is shown on the transcript.
    watch_only_reason: Option<String>,
    should_quit: bool,
    history: Vec<String>,
    history_cursor: Option<usize>,
    history_draft: String,
    /// Text removed by the kill keys, reinserted by Ctrl+Y.
    kill_buffer: String,
    /// Alt+R: render the transcript as plain text so a terminal selection
    /// copies what the model actually wrote, without card styling.
    raw_output: bool,
    pending_attachments: Vec<crate::attachments::PreparedAttachment>,
    pending_attachment_paths: VecDeque<String>,
    pending_paste: VecDeque<String>,
    pending_large_pastes: Vec<(String, String)>,
    large_paste_counters: HashMap<usize, usize>,
    workspace_files: Vec<IndexedFile>,
    active_assistant: Option<usize>,
    active_reasoning: Option<usize>,
    approval_queue: VecDeque<ApprovalRequest>,
    active_approval: Option<ApprovalRequest>,
    approval_selected_index: usize,
    approval_mode: String,
    /// A running round was asked to stop in this session; the exit summary says
    /// so instead of implying the turn finished.
    turn_was_interrupted: bool,
    /// Ctrl+R / Ctrl+S composer history search, `None` when idle.
    history_search: Option<HistorySearchState>,
    ctrl_c_hint_deadline: Option<Instant>,
    model_name: String,
    tool_call_mode: String,
    /// `low` / `medium` / `high`: the reasoning effort the next turn is sent with.
    reasoning_effort: String,
    model_max_rounds: u32,
    model_max_context: Option<u32>,
    session_stats: crate::SessionStatsSnapshot,
    last_usage: Option<String>,
    model_wizard: Option<ModelWizardState>,
    stream_saw_output: bool,
    stream_saw_final: bool,
    stream_received_content_delta: bool,
    stream_tool_markup_open: bool,
    /// Whether a reasoning stream has produced anything this round. The status
    /// row uses it as a phase label, never as a copy of the thinking text:
    /// repeating the last thought line above the card read as a duplicate block.
    reasoning_in_progress: bool,
    turn_final_answer: String,
    turn_final_stop_reason: Option<String>,
    transcript_offset_from_bottom: usize,
    session_stats_dirty: bool,
    shortcuts_visible: bool,
    mouse_mode: MouseMode,
    /// A console once refused capture. Retrying on every overlay would only
    /// produce the same error and keep flipping console modes.
    mouse_capture_refused: bool,
    /// Fractional wheel notches carried between frames.
    wheel: WheelScroll,
    focus_area: FocusArea,
    transcript_selected: Option<usize>,
    resume_picker: Option<ResumePickerState>,
    command_center: Option<CommandCenterState>,
    active_inquiry_panel: Option<InquiryPanelState>,
    inquiry_selected_index: usize,
    tool_phase_notice_emitted: bool,
    stream_catchup_mode: bool,
    stream_catchup_enter_since: Option<Instant>,
    stream_catchup_exit_since: Option<Instant>,
    terminal_focused: bool,
    key_paste_burst_buffer: String,
    key_paste_burst_last_at: Option<Instant>,
    plain_char_burst_last_at: Option<Instant>,
    plain_char_burst_len: usize,
    /// Terminals that cannot bracket a paste echo the clipboard back as key events
    /// after we already inserted it. `cursor` walks that text instead of rebuilding
    /// the remainder per key: swallowing an N-character paste used to be O(N^2).
    suppressed_clipboard_paste: String,
    suppressed_clipboard_paste_cursor: usize,
    suppressed_clipboard_paste_last_at: Option<Instant>,
    workspace_project_name: Option<String>,
    workspace_git_branch: Option<String>,
    transcript_mouse_region: Rect,
    input_mouse_region: Rect,
    app_hints: Vec<String>,
    skill_hints: Vec<String>,
    enabled_skill_names: HashSet<String>,
    popup_recents: Vec<String>,
    popup_selected_index: usize,
    popup_signature: String,
    /// Wall clock of the running turn, started the moment the prompt is submitted.
    /// The status clock reads this one: a turn spends most of its life in tools and
    /// approval waits, and a counter that only advances during model calls freezes
    /// for the reader and reports less time than the turn actually took.
    turn_started_at: Option<Instant>,
    turn_llm_started_at: Option<Instant>,
    turn_llm_active_secs: f64,
    turn_output_tokens: u64,
    turn_tool_calls: u64,
    last_turn_elapsed_secs: Option<f64>,
    last_turn_speed_tps: Option<f64>,
    last_turn_tool_calls: u64,
    assistant_markdown_stream: Option<StreamedMarkdownState>,
    reasoning_markdown_stream: Option<StreamedMarkdownState>,
    command_sessions: CommandSessionDisplayState,
    command_log_indices: HashMap<String, usize>,
    session_warnings: Vec<session_warnings::SessionWarning>,
    warning_panel_open: bool,
    tool_log_indices: HashMap<ToolCallKey, usize>,
    pending_temp_tool_cells: VecDeque<PendingTempToolCell>,
    /// Fills computed after the first frame; taken by the run loop.
    startup_rx: Option<tokio::sync::mpsc::Receiver<StartupFill>>,
    thread_registry: ThreadRegistry,
    thread_ui_cache: VecDeque<(String, ThreadUiState)>,
    active_stream_sessions: HashSet<String>,
    engine_queue_sessions: HashSet<String>,
    pending_thread_terminals: HashMap<String, StreamMessage>,
    /// Cloud composer notice (plan §6.2): queue/quota/expiry errors shown
    /// above the input until the next turn starts.
    cloud_error_notice: Option<String>,
    /// Interlink tunnel (互通方案 §7.3). Node-level state, never a thread's: it
    /// sits beside the cloud badge and shares its refresh window on purpose.
    tunnel: crate::interlink_tunnel::TunnelSummary,
    /// Whether this process opened the tunnel, so the poll stops paying for a
    /// link a signed-out or disabled node never has.
    tunnel_open: bool,
    tunnel_polled_at: Option<Instant>,
    /// The remote approval shown as a confirm row. `active_approval` stays the
    /// engine's own tool gate for this thread; the two are never merged.
    active_remote_approval: Option<crate::interlink_tunnel::RemoteApproval>,
    background_task_footer: BackgroundTaskFooter,
    /// Cached status-bar badge (`☁ alice · 980`), refreshed at most once per
    /// second so per-frame footer rebuilds never touch the cloud session.
    cloud_badge: Option<String>,
    cloud_badge_refreshed_at: Option<Instant>,
    /// Cached from the same status read as the badge: the footer paints the
    /// badge in the warning colour while the engine reports a reconnecting
    /// connection.
    cloud_badge_reconnecting: bool,
    /// The composer gap (codex `transcript_view/composer_gap.rs`): one optional row
    /// between the transcript and the draft, shared by the return-to-latest control and
    /// the copy feedback. The renderer owns the hit rectangle every frame, so a hidden
    /// control can never intercept a pointer.
    gap_hit_area: Rect,
    /// The last pointer the frame saw, so hover is a style the renderer can re-derive
    /// from its own rectangle rather than a second source of truth.
    gap_pointer: Option<Position>,
    gap_pressed: bool,
    /// Rows the tail grew while the reader was away from it. Cleared the moment the last
    /// row is visible again, and only ever incremented by the delta one frame observed,
    /// so no pass has to re-count the transcript.
    unseen_tail_lines: usize,
    /// `(viewport width, total rendered lines)` as of the last frame. The width is part of
    /// the key because a re-wrap changes the line count without any new content.
    tail_line_baseline: Option<(u16, usize)>,
    /// A copy that just landed, shown until it expires.
    copy_feedback: Option<CopyFeedback>,
    /// The transcript's own literal search: its query, the hits a bounded per-frame scan
    /// collected, and the reading position to hand back on exit.
    transcript_search: TranscriptSearch,
    open_instance_id: String,
    open_lease_token: u64,
    last_open_lease_touch: Instant,
    /// In-flight background lease touch/validation; the outcome is polled on a
    /// later frame so the key path never waits on storage. The session id and
    /// token ride along so a stale probe (taken before a switch) is dropped.
    lease_validation_rx: Option<tokio::sync::oneshot::Receiver<(String, u64, Result<bool>)>>,
    /// In-flight system clipboard reads and writes; completion is polled on a later frame.
    clipboard_paste_rx: Option<tokio::sync::oneshot::Receiver<Result<ClipboardSnapshot>>>,
    clipboard_write_rx: Option<tokio::sync::oneshot::Receiver<ClipboardWriteOutcome>>,
    /// The newest copy that arrived while a write was still in flight. One slot is enough:
    /// a burst of copies ends on the last one, which is the text the reader meant.
    pending_clipboard_write: Option<(String, ClipboardWriteKind)>,
    /// `!cmd` runs detached; each finished command lands here for the drain.
    pending_shell_results: Vec<tokio::sync::oneshot::Receiver<Result<Value>>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClipboardWriteKind {
    #[cfg(not(test))]
    Selection,
    LastReply,
}

#[derive(Debug)]
struct ClipboardWriteOutcome {
    characters: usize,
    result: Result<()>,
    kind: ClipboardWriteKind,
}

/// One copy result in the composer gap. `expires_at: None` is the shape a pending
/// (not yet confirmed) copy would take; completed writes always carry a deadline.
#[derive(Debug, Clone, Copy)]
struct CopyFeedback {
    characters: usize,
    /// A failed write reports through the same transient gap row instead of the
    /// transcript: one mouse gesture can attempt several copies, and an error log
    /// per attempt floods the scrollback with red lines.
    failed: bool,
    expires_at: Option<Instant>,
}

/// How long the gap keeps a copy result before it yields back to the reading control.
const COPY_FEEDBACK_TTL: Duration = Duration::from_secs(4);

impl TuiApp {
    pub async fn new(
        runtime: CliRuntime,
        global: GlobalArgs,
        session_override: Option<String>,
        frame_requester: FrameRequester,
    ) -> Result<Self> {
        let instance_id = runtime.instance_id.clone();
        let session_id =
            session_override.unwrap_or_else(|| runtime.resolve_session(global.session.as_deref()));
        let display_language = crate::locale::resolve_cli_language(&global);

        let mut app = Self {
            runtime,
            global,
            frame_requester,
            display_language,
            session_id: session_id.clone(),
            session_title: crate::CLI_DEFAULT_SESSION_TITLE.to_string(),
            input: String::new(),
            input_cursor: 0,
            input_viewport_width: 1,
            transcript_viewport_width: 1,
            transcript_viewport_height: 1,
            transcript_rendered_lines: 0,
            transcript_render_revision: 0,
            transcript_render_cache: None,
            transcript_hit: TranscriptHitMap::default(),
            transcript_selection: None,
            pointer_click_at: None,
            pointer_click_row: 0,
            pointer_click_column: 0,
            pointer_click_count: 0,
            input_hit_area: Rect::default(),
            input_hit_start: 0,
            input_hit_lines: Vec::new(),
            input_selection: None,
            input_scroll: None,
            input_click_at: None,
            input_click_row: 0,
            input_click_column: 0,
            input_click_count: 0,
            transcript_rows: transcript_rows::TranscriptRows::default(),
            transcript_view: Default::default(),
            trajectory_view: None,
            context_panel: None,
            context_unobserved_after_compaction: false,
            expanded_cards: Default::default(),
            search_expanded_cards: Default::default(),
            search_expand_revision: 0,
            next_cell_id: 1,
            logs: Vec::new(),
            busy: false,
            queued_prompts: VecDeque::new(),
            watch_only_reason: None,
            should_quit: false,
            history: Vec::new(),
            history_cursor: None,
            history_draft: String::new(),
            pending_attachments: Vec::new(),
            pending_attachment_paths: VecDeque::new(),
            pending_paste: VecDeque::new(),
            pending_large_pastes: Vec::new(),
            large_paste_counters: HashMap::new(),
            workspace_files: Vec::new(),
            active_assistant: None,
            active_reasoning: None,
            approval_queue: VecDeque::new(),
            active_approval: None,
            approval_selected_index: 0,
            approval_mode: "full_auto".to_string(),
            turn_was_interrupted: false,
            history_search: None,
            ctrl_c_hint_deadline: None,
            model_name: "<none>".to_string(),
            tool_call_mode: "tool_call".to_string(),
            reasoning_effort: DEFAULT_REASONING_EFFORT.to_string(),
            model_max_rounds: crate::CLI_MIN_MAX_ROUNDS,
            model_max_context: None,
            session_stats: crate::SessionStatsSnapshot::default(),
            last_usage: None,
            model_wizard: None,
            kill_buffer: String::new(),
            raw_output: false,
            stream_saw_output: false,
            stream_saw_final: false,
            stream_received_content_delta: false,
            stream_tool_markup_open: false,
            reasoning_in_progress: false,
            turn_final_answer: String::new(),
            turn_final_stop_reason: None,
            transcript_offset_from_bottom: 0,
            session_stats_dirty: false,
            shortcuts_visible: false,
            mouse_mode: default_mouse_mode(),
            mouse_capture_refused: false,
            wheel: WheelScroll::default(),
            focus_area: FocusArea::Input,
            transcript_selected: None,
            resume_picker: None,
            command_center: None,
            active_inquiry_panel: None,
            inquiry_selected_index: 0,
            tool_phase_notice_emitted: false,
            stream_catchup_mode: false,
            stream_catchup_enter_since: None,
            stream_catchup_exit_since: None,
            terminal_focused: true,
            key_paste_burst_buffer: String::new(),
            key_paste_burst_last_at: None,
            plain_char_burst_last_at: None,
            plain_char_burst_len: 0,
            suppressed_clipboard_paste: String::new(),
            suppressed_clipboard_paste_cursor: 0,
            suppressed_clipboard_paste_last_at: None,
            workspace_project_name: None,
            workspace_git_branch: None,
            transcript_mouse_region: Rect::default(),
            input_mouse_region: Rect::default(),
            app_hints: Vec::new(),
            skill_hints: Vec::new(),
            enabled_skill_names: HashSet::new(),
            popup_recents: Vec::new(),
            popup_selected_index: 0,
            popup_signature: String::new(),
            turn_started_at: None,
            turn_llm_started_at: None,
            turn_llm_active_secs: 0.0,
            turn_output_tokens: 0,
            turn_tool_calls: 0,
            last_turn_elapsed_secs: None,
            last_turn_speed_tps: None,
            last_turn_tool_calls: 0,
            assistant_markdown_stream: None,
            reasoning_markdown_stream: None,
            command_sessions: CommandSessionDisplayState::default(),
            command_log_indices: HashMap::new(),
            session_warnings: Vec::new(),
            warning_panel_open: false,
            tool_log_indices: HashMap::new(),
            pending_temp_tool_cells: VecDeque::new(),
            startup_rx: None,
            thread_registry: ThreadRegistry::new(session_id.clone()),
            thread_ui_cache: VecDeque::new(),
            active_stream_sessions: HashSet::new(),
            engine_queue_sessions: HashSet::new(),
            pending_thread_terminals: HashMap::new(),
            cloud_error_notice: None,
            tunnel: crate::interlink_tunnel::TunnelSummary::default(),
            tunnel_open: false,
            tunnel_polled_at: None,
            active_remote_approval: None,
            background_task_footer: BackgroundTaskFooter::new(&session_id),
            cloud_badge: None,
            cloud_badge_refreshed_at: None,
            cloud_badge_reconnecting: false,
            gap_hit_area: Rect::default(),
            gap_pointer: None,
            gap_pressed: false,
            unseen_tail_lines: 0,
            tail_line_baseline: None,
            copy_feedback: None,
            transcript_search: TranscriptSearch::default(),
            open_instance_id: instance_id,
            open_lease_token: 0,
            last_open_lease_touch: Instant::now(),
            lease_validation_rx: None,
            clipboard_paste_rx: None,
            clipboard_write_rx: None,
            pending_clipboard_write: None,
            pending_shell_results: Vec::new(),
        };
        // A thread open in the desktop (or another 命令行) keeps its write fence,
        // so this instance starts on a fresh thread instead of exiting. The
        // notice is queued until the banner is painted, so it reads as an answer
        // to the request rather than as output above the welcome.
        let mut startup_notice = None;
        if let Err(error) = app.acquire_thread_lease(session_id.as_str()).await {
            if !crate::thread_in_use(&error) {
                return Err(error);
            }
            app.adopt_fresh_thread_after_busy().await?;
            startup_notice = Some(thread_busy_notice(
                app.is_zh_language(),
                session_id.as_str(),
                true,
            ));
        }
        app.restore_engine_queue_follow().await;
        app.refresh_session_title().await;
        app.load_persisted_history();
        app.load_popup_recents();
        app.refresh_workspace_context();
        if !app.global.attachments.is_empty() {
            for raw in app.global.attachments.clone() {
                match crate::attachments::prepare_attachment_from_path(&app.runtime, raw.as_str())
                    .await
                {
                    Ok(prepared) => app.queue_prepared_attachment(prepared, false),
                    Err(err) => {
                        if app.is_zh_language() {
                            app.push_log(LogKind::Error, format!("预加载附件失败: {raw} ({err})"));
                        } else {
                            app.push_log(
                                LogKind::Error,
                                format!("failed to preload attachment: {raw} ({err})"),
                            );
                        }
                    }
                }
            }
        }
        // The first frame owns the terminal: the file index, the popup catalogs,
        // the model status and the session stats all arrive afterwards.
        app.display_language = crate::locale::resolve_cli_language(&app.global);
        app.spawn_startup_fills();
        let is_zh = app.is_zh_language();
        let brand = crate::session_header::brand_name(is_zh);
        let brand_summary = format!(
            "{} {brand} (v{})",
            crate::session_header::BRAND_MARK,
            env!("CARGO_PKG_VERSION")
        );
        // The welcome avatar is colourless relief: the grey head sits under the
        // brand header, centred and re-fitted to whatever width the transcript
        // is painted at, while the text keeps the left margin. `session_header`
        // stays the single owner of the text so the two never drift apart.
        let banner = crate::empty_state_animation::Banner::new(
            env!("CARGO_PKG_VERSION"),
            app.runtime.launch_dir.to_string_lossy().as_ref(),
            is_zh,
            app.runtime.wunder_home.as_path(),
        );
        app.push_special_log(
            LogKind::Tool,
            brand_summary.clone(),
            build_welcome_banner_log(brand_summary, banner),
        );
        if let Some(notice) = startup_notice {
            app.push_log(LogKind::Error, notice);
        }
        if !app.pending_attachments.is_empty() {
            app.push_log(
                LogKind::Info,
                crate::locale::tr(
                    app.display_language.as_str(),
                    "已预加载附件队列（下一轮自动发送）",
                    "preloaded attachment queue (auto-sent on next turn)",
                ),
            );
            let lines = app
                .pending_attachments
                .iter()
                .enumerate()
                .map(|(index, item)| {
                    crate::attachments::summarize_attachment(
                        item,
                        index,
                        app.display_language.as_str(),
                    )
                })
                .collect::<Vec<_>>();
            for line in lines {
                app.push_log(LogKind::Info, line);
            }
        }
        Ok(app)
    }

    /// Lease acquires gate a thread switch, so the caller awaits the result;
    /// the disk work itself runs on the engine's bounded blocking pool.
    async fn acquire_thread_lease(&mut self, session_id: &str) -> Result<()> {
        let session_id = session_id.trim().to_string();
        anyhow::ensure!(!session_id.is_empty(), "线程不存在");
        for attempt in 0..2 {
            let status = self.try_acquire_thread_lease(session_id.as_str()).await?;
            match status {
                ThreadOpenLeaseStatus::Acquired { fencing_token } => {
                    self.open_lease_token = fencing_token;
                    self.last_open_lease_touch = Instant::now();
                    return Ok(());
                }
                ThreadOpenLeaseStatus::Busy if attempt == 0 => {
                    // 持有者可能已经崩溃：实例存活文件能立刻给出结论，
                    // 不必等 15 秒 TTL；无法判断时保持等待。
                    if !self.reclaim_dead_thread_lease(session_id.as_str()).await {
                        break;
                    }
                }
                ThreadOpenLeaseStatus::Busy => break,
            }
        }
        Err(anyhow!(
            "THREAD_IN_USE: 线程正在由其他桌面版或命令行实例打开，关闭占用实例后重试"
        ))
    }

    async fn try_acquire_thread_lease(&self, session_id: &str) -> Result<ThreadOpenLeaseStatus> {
        let storage = self.runtime.state.storage.clone();
        let user_id = self.runtime.user_id.clone();
        let instance_id = self.open_instance_id.clone();
        let lease_session = session_id.to_string();
        wunder_server::blocking::run_db("cli.lease.acquire", move || {
            storage.try_acquire_thread_open_lease(
                &lease_session,
                &user_id,
                &instance_id,
                "cli",
                LOCAL_THREAD_LEASE_TTL_S,
            )
        })
        .await
    }

    async fn reclaim_dead_thread_lease(&self, session_id: &str) -> bool {
        let storage = self.runtime.state.storage.clone();
        let user_id = self.runtime.user_id.clone();
        let instance_id = self.open_instance_id.clone();
        let instance_dir = self.runtime.instance_dir();
        let session = session_id.to_string();
        wunder_server::blocking::run_db("cli.lease.reclaim", move || {
            let reclaimed = wunder_server::instance_liveness::reclaim_dead_thread_lease(
                storage.as_ref(),
                &user_id,
                &session,
                &instance_dir,
                &instance_id,
            );
            if reclaimed {
                // The previous owner is proven dead, so its execution lock is
                // stale too; otherwise reopening would still refuse the thread
                // for the remainder of the 120-second execution TTL.
                storage.force_release_session_lock(&session)?;
            }
            Ok(reclaimed)
        })
        .await
        .unwrap_or(false)
    }

    /// The requested thread belongs to another instance, so this process opens
    /// one it can own instead: a brand-new id is always writable, and the caller
    /// explains the swap. Ending the terminal would lose the user's whole
    /// session over a thread they can reopen in a moment.
    async fn adopt_fresh_thread_after_busy(&mut self) -> Result<()> {
        let fresh = uuid::Uuid::new_v4().simple().to_string();
        self.acquire_thread_lease(fresh.as_str()).await?;
        self.session_id = fresh;
        self.session_title = crate::CLI_DEFAULT_SESSION_TITLE.to_string();
        self.watch_only_reason = None;
        self.thread_registry.activate(self.session_id.as_str());
        Ok(())
    }

    /// The send-path fence. A lapsed lease (this process slept past the TTL, or
    /// the thread moved to another instance) is re-taken once; a thread that
    /// really belongs to someone else is reported and the caller keeps the
    /// draft, because no message may be lost to a lease verdict.
    async fn hold_thread_lease_for_send(&mut self) -> Result<bool> {
        match self.validate_thread_lease_async().await {
            Ok(()) => return Ok(true),
            Err(error) if !crate::thread_in_use(&error) => return Err(error),
            Err(_) => {}
        }
        let session_id = self.session_id.clone();
        match self.acquire_thread_lease(session_id.as_str()).await {
            Ok(()) => Ok(true),
            Err(error) if crate::thread_in_use(&error) => {
                self.push_thread_busy_notice(session_id.as_str());
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }

    /// A refused send hands the typed line back: the composer is empty by the
    /// time the fence is checked, and the text belongs to the user, not to the
    /// attempt that could not be made.
    fn restore_draft(&mut self, line: String) {
        if line.trim().is_empty() || !self.input.trim().is_empty() {
            return;
        }
        self.input = line;
        self.input_cursor = self.input.len();
    }

    /// Report a thread another instance owns and leave the thread on screen
    /// exactly as it is.
    fn push_thread_busy_notice(&mut self, session_id: &str) {
        let notice = thread_busy_notice(self.is_zh_language(), session_id, false);
        self.push_log(LogKind::Error, notice);
    }

    /// Switch-path release, awaited so the previous thread is freed in order.
    async fn release_thread_lease_async(&self, session_id: &str, fencing_token: u64) {
        let storage = self.runtime.state.storage.clone();
        let session_id = session_id.to_string();
        let instance_id = self.open_instance_id.clone();
        let _ = wunder_server::blocking::run_db("cli.lease.release", move || {
            storage.release_thread_open_lease(&session_id, &instance_id, fencing_token)
        })
        .await;
    }

    /// Shutdown release. Drop cannot await, and quitting must free the lease
    /// before the runtime stops, so this one stays synchronous.
    fn release_thread_lease(&self, session_id: &str, fencing_token: u64) {
        let _ = self.runtime.state.storage.release_thread_open_lease(
            session_id,
            &self.open_instance_id,
            fencing_token,
        );
    }

    #[cfg(test)]
    fn validate_thread_lease(&self) -> Result<()> {
        anyhow::ensure!(
            self.runtime.state.storage.touch_thread_open_lease(
                &self.session_id,
                &self.open_instance_id,
                self.open_lease_token,
                LOCAL_THREAD_LEASE_TTL_S
            )?,
            "THREAD_IN_USE: thread lease expired; reopen the thread"
        );
        Ok(())
    }

    /// Submit-path validation: the result gates the turn, so it is awaited,
    /// but the storage call runs on the blocking pool instead of in place.
    async fn validate_thread_lease_async(&self) -> Result<()> {
        let storage = self.runtime.state.storage.clone();
        let session_id = self.session_id.clone();
        let instance_id = self.open_instance_id.clone();
        let token = self.open_lease_token;
        let touched = wunder_server::blocking::run_db("cli.lease.validate", move || {
            storage.touch_thread_open_lease(
                &session_id,
                &instance_id,
                token,
                LOCAL_THREAD_LEASE_TTL_S,
            )
        })
        .await?;
        anyhow::ensure!(
            touched,
            "THREAD_IN_USE: thread lease expired; reopen the thread"
        );
        Ok(())
    }

    /// Fire-and-poll lease touch: the storage call runs on the blocking pool
    /// and the outcome lands on a later frame, so keys and renders never wait
    /// on disk. A touch doubles as validation, which is why Ctrl+C/Esc reuse it.
    fn request_lease_validation(&mut self) {
        if self.lease_validation_rx.is_some() {
            return;
        }
        self.last_open_lease_touch = Instant::now();
        let storage = self.runtime.state.storage.clone();
        let session_id = self.session_id.clone();
        let instance_id = self.open_instance_id.clone();
        let token = self.open_lease_token;
        let (tx, rx) = tokio::sync::oneshot::channel();
        let frames = self.frame_requester.clone();
        tokio::spawn(async move {
            let probe_session = session_id.clone();
            let result = wunder_server::blocking::run_db("cli.lease.touch", move || {
                storage.touch_thread_open_lease(
                    &probe_session,
                    &instance_id,
                    token,
                    LOCAL_THREAD_LEASE_TTL_S,
                )
            })
            .await;
            let _ = tx.send((session_id, token, result));
            frames.schedule_frame();
        });
        self.lease_validation_rx = Some(rx);
    }

    fn poll_lease_validation(&mut self) {
        let Some(rx) = self.lease_validation_rx.as_mut() else {
            return;
        };
        let outcome = match rx.try_recv() {
            Ok(outcome) => outcome,
            Err(tokio::sync::oneshot::error::TryRecvError::Empty) => return,
            Err(tokio::sync::oneshot::error::TryRecvError::Closed) => {
                self.lease_validation_rx = None;
                return;
            }
        };
        self.lease_validation_rx = None;
        let (session_id, token, result) = outcome;
        // A switch released the lease this probe touched; its verdict belongs
        // to the previous thread and must not quit the current one.
        if session_id != self.session_id || token != self.open_lease_token {
            return;
        }
        let error = match result {
            Ok(true) => return,
            Ok(false) => anyhow!("THREAD_IN_USE: thread lease expired; reopen the thread"),
            Err(error) => error,
        };
        self.push_log(LogKind::Error, error.to_string());
        self.should_quit = true;
    }

    fn touch_thread_lease_if_due(&mut self) {
        if self.last_open_lease_touch.elapsed() < Duration::from_secs(4) {
            return;
        }
        self.request_lease_validation();
    }

    pub fn should_quit(&self) -> bool {
        self.should_quit
    }

    /// What the shell is told after the TUI closes. A stopped round is named as
    /// such, and the resume command is always spelled out so the thread is easy
    /// to pick up again; codex prints the same shape on exit.
    pub fn exit_summary(&self) -> Vec<String> {
        let mut lines = Vec::new();
        if self.turn_was_interrupted && self.thread_is_running(self.session_id.as_str()) {
            lines.push(
                crate::locale::tr(
                    self.display_language.as_str(),
                    "当前轮次已停止",
                    "current turn was stopped",
                )
                .to_string(),
            );
        }
        if !self.logs.is_empty() {
            lines.push(format!("wunder-cli resume {}", self.session_id));
        }
        lines
    }

    pub fn is_zh_language(&self) -> bool {
        crate::locale::is_zh_language(self.display_language.as_str())
    }

    pub fn request_redraw(&self) {
        self.frame_requester.schedule_frame();
    }

    pub fn schedule_periodic_redraw_if_needed(&self) {
        // The opening frame rises from the bottom of the terminal; keep the
        // frames coming until it settles, then stop scheduling for it.
        if crate::empty_state_animation::reveal_active() {
            self.frame_requester
                .schedule_frame_in(crate::empty_state_animation::REVEAL_FRAME);
        }
        self.schedule_trajectory_redraw();
        // Keep the cross-process open lease alive even while the selected
        // thread is idle and no stream animation is running.
        self.frame_requester
            .schedule_frame_in(Duration::from_secs(10));
        let ctrl_c_pending = self
            .ctrl_c_hint_deadline
            .is_some_and(|deadline| Instant::now() <= deadline);
        // The tunnel is the only thing here with no local event to wait on, so
        // an open link keeps one slow tick alive on the existing frame
        // scheduler. A signed-out or disabled node schedules nothing.
        if self.tunnel_open {
            self.frame_requester
                .schedule_frame_in(crate::interlink_tunnel::POLL_INTERVAL);
        }
        // A live copy result owns the gap until it expires, and nothing else would
        // repaint it away, so the expiry itself schedules the next frame.
        if let Some(expiry) = self.copy_feedback.and_then(|feedback| feedback.expires_at) {
            self.frame_requester.schedule_frame_in(
                expiry
                    .saturating_duration_since(Instant::now())
                    .max(Duration::from_millis(50)),
            );
        }
        if self.transcript_selection_autoscroll_active() {
            self.frame_requester
                .schedule_frame_in(super::activity_indicator::RUNNING_ANIMATION_FRAME);
        }
        if self.thread_is_running(self.session_id.as_str()) {
            self.frame_requester
                .schedule_frame_in(super::activity_indicator::RUNNING_ANIMATION_FRAME);
            return;
        }
        if self
            .runtime
            .state
            .control
            .command_sessions
            .background_task_count(&self.runtime.user_id, &self.session_id)
            > 0
        {
            self.frame_requester
                .schedule_frame_in(Duration::from_millis(250));
            return;
        }
        if self.key_paste_burst_active() {
            self.frame_requester.schedule_frame_in(PASTE_BURST_CHAR_GAP);
            return;
        }
        if self.active_approval.is_some() || ctrl_c_pending {
            self.frame_requester
                .schedule_frame_in(Duration::from_millis(90));
        }
    }

    pub fn input_focus_active(&self) -> bool {
        self.focus_area == FocusArea::Input
    }

    pub fn input_is_empty(&self) -> bool {
        self.input.is_empty()
    }

    pub fn activity_highlighted(&self) -> bool {
        self.active_approval.is_some()
            || self.active_inquiry_panel.is_some()
            || self.resume_picker.is_some()
            || self
                .ctrl_c_hint_deadline
                .is_some_and(|deadline| Instant::now() <= deadline)
    }

    /// The working line carries the running state, so it must show while a turn is live
    /// Is there live work for this thread: a request we have submitted, or a stream channel
    /// still open for it. Independent of which thread is on screen.
    fn thread_has_live_work(&self, session_id: &str) -> bool {
        self.active_stream_sessions.contains(session_id)
            || self.thread_registry.has_stream(session_id)
    }

    /// The one question every gate should ask: is this thread mid-task? `busy` alone only
    /// describes the visible thread, and the two sets above also cover the window between
    /// submitting a prompt and the stream receiver existing.
    pub fn thread_is_running(&self, session_id: &str) -> bool {
        let is_visible = session_id == self.session_id.as_str();
        (is_visible && self.busy) || self.thread_has_live_work(session_id)
    }
    /// and not only when an approval or a hint highlights it.
    pub fn activity_visible(&self) -> bool {
        self.activity_highlighted() || self.thread_is_running(self.session_id.as_str())
    }

    pub fn activity_line(&self) -> String {
        let is_zh = self.is_zh_language();
        if self
            .ctrl_c_hint_deadline
            .is_some_and(|deadline| Instant::now() <= deadline)
        {
            return if is_zh {
                "再按一次 Ctrl+C 可退出当前终端会话".to_string()
            } else {
                "Press Ctrl+C again to exit this terminal session".to_string()
            };
        }

        if self.resume_picker.is_some() {
            return if is_zh {
                "会话恢复面板已打开 · Enter 恢复 · Esc 取消".to_string()
            } else {
                "Resume picker open · Enter resumes · Esc cancels".to_string()
            };
        }

        if self.active_approval.is_some() {
            let queued = self.approval_queue.len();
            return if is_zh {
                if queued > 0 {
                    format!("审批待确认 · Enter 确认 · Y/A/N 快速选择 · 待处理 {queued}")
                } else {
                    "审批待确认 · Enter 确认 · Y/A/N 快速选择".to_string()
                }
            } else if queued > 0 {
                format!("Approval pending · Enter confirms · Y/A/N quick choose · queued={queued}")
            } else {
                "Approval pending · Enter confirms · Y/A/N quick choose".to_string()
            };
        }

        if self.active_inquiry_panel.is_some() {
            return if is_zh {
                "路由面板已打开 · ↑↓ 选择 · Enter 发送 · Esc 关闭".to_string()
            } else {
                "Inquiry panel open · Up/Down select · Enter send · Esc close".to_string()
            };
        }

        if self.thread_is_running(self.session_id.as_str()) {
            return format_busy_activity_line(
                is_zh,
                self.running_elapsed_secs(),
                self.stream_catchup_mode,
                self.terminal_focused,
                self.reasoning_in_progress,
            );
        }

        String::new()
    }

    pub fn composer_hint_line(&self) -> String {
        let elapsed_label = self
            .status_elapsed_secs()
            .map(|value| format!("{value:.2} s"))
            .unwrap_or_else(|| "-".to_string());
        let speed_label = self
            .status_speed_tps()
            .map(|value| format!("{value:.2} token/s"))
            .unwrap_or_else(|| "-".to_string());
        let tool_calls = self.status_tool_calls();
        if self.is_zh_language() {
            format!("耗时={elapsed_label} | 速度={speed_label} | 工具={tool_calls}")
        } else {
            format!("elapsed={elapsed_label} | speed={speed_label} | tools={tool_calls}")
        }
    }

    /// Left side of the footer: where it runs and the key that opens the thread
    /// center. The thread name is not repeated here — the header line already
    /// shows it, and the footer stays short. The model and the context figure
    /// form the right cluster (`composer_footer_context`), so the two halves
    /// never compete for the same columns.
    pub fn composer_footer_items(&self) -> Vec<(String, String)> {
        // While a history search is running the footer reports the search instead
        // of the usual hints: the query, the direction and the way out.
        if let Some(search) = self.history_search.as_ref() {
            let is_zh = self.is_zh_language();
            let label = if search.direction == HistorySearchDirection::Reverse {
                if is_zh {
                    "反向历史搜索"
                } else {
                    "reverse-i-search"
                }
            } else if is_zh {
                "正向历史搜索"
            } else {
                "forward-i-search"
            };
            let query = if search.query.is_empty() {
                if is_zh {
                    "（输入以过滤）".to_string()
                } else {
                    "(type to filter)".to_string()
                }
            } else {
                format!("`{}`", search.query)
            };
            let position = match search.match_index {
                Some(index) => format!("{}/{}", index + 1, self.history.len()),
                None => if is_zh { "无匹配" } else { "no match" }.to_string(),
            };
            return vec![
                (format!("{label} {query}"), position),
                (
                    "Ctrl+R".to_string(),
                    if is_zh { "更早" } else { "older" }.to_string(),
                ),
                (
                    "Enter".to_string(),
                    if is_zh { "采用" } else { "accept" }.to_string(),
                ),
                (
                    "Esc".to_string(),
                    if is_zh { "取消" } else { "cancel" }.to_string(),
                ),
            ];
        }

        let mut items = Vec::new();

        let cwd_display = crate::path_display::format_directory_display(
            self.runtime.launch_dir.as_path(),
            Some(self.runtime.repo_root.as_path()),
            Some(28),
        );
        if !cwd_display.trim().is_empty() {
            items.push((String::new(), cwd_display));
        }

        // Discoverability gate (plan N6): the command-center entry must stay
        // visible in the composer footer; build_footer_spans drops the
        // description first when the terminal is narrow. The key is the arrow
        // itself, so the label carries the verb ("enter") and nobody has to
        // guess that the arrow means "press left" — and it must not repeat the
        // key as a trailing glyph.
        let hint = if self.is_zh_language() {
            "进入任务中心"
        } else {
            "enter thread center"
        };
        items.push(("←".to_string(), hint.to_string()));

        items
    }

    /// Read the thread name from the session record, the single owner of it.
    /// A failed read keeps the name already on screen: a window title is not
    /// worth failing a turn or a thread switch over.
    pub(crate) async fn refresh_session_title(&mut self) {
        match crate::session_title_of(&self.runtime, self.session_id.as_str()).await {
            Ok(Some(title)) if !title.trim().is_empty() => {
                self.session_title = title.trim().to_string();
            }
            Ok(_) => self.session_title = crate::CLI_DEFAULT_SESSION_TITLE.to_string(),
            Err(error) => tracing::debug!("[cli][title] session title read failed: {error}"),
        }
    }

    /// Take the name straight from the message that titled the thread, so the
    /// window follows the store without a second read on the first turn.
    pub(crate) fn adopt_auto_session_title(&mut self, prompt: &str) {
        if !crate::should_auto_title(self.session_title.as_str()) {
            return;
        }
        if let Some(title) = crate::build_session_title(prompt) {
            self.session_title = title;
        }
    }

    /// What the OS window is called: the thread on screen, so several terminals
    /// can be told apart. A thread that has no name yet falls back to the form
    /// name instead of the placeholder the store carries.
    pub fn window_title(&self) -> String {
        let name = self.session_title.trim();
        if name.is_empty() || crate::should_auto_title(name) {
            crate::session_header::brand_name(self.is_zh_language()).to_string()
        } else {
            name.to_string()
        }
    }

    /// Right-aligned footer context as styled spans: the model id, context figure
    /// and background-task summary keep the dim tone, while the cloud badge carries
    /// the warning colour when the engine reports a reconnecting connection.
    ///
    /// The model sits here rather than among the left hints because it qualifies
    /// the figure it precedes — "which model has used this much context". Each
    /// part is optional, so the separator is only pushed between real parts and
    /// a footer with nothing to report yields `None` instead of an empty group.
    pub fn composer_footer_context(&mut self) -> Option<Vec<Span<'static>>> {
        let mut spans = Vec::new();
        let model = self.model_name.trim();
        if !model.is_empty() && model != "<none>" {
            spans.push(Span::styled(
                self.model_name.clone(),
                super::theme::secondary_text(),
            ));
        }
        if let Some(summary) = format_footer_context_summary(
            self.session_stats.context_used_tokens,
            self.model_max_context,
        ) {
            push_footer_part(
                &mut spans,
                Span::styled(summary, super::theme::secondary_text()),
            );
        }
        if let Some(summary) = self.background_task_summary() {
            push_footer_part(
                &mut spans,
                Span::styled(summary, super::theme::secondary_text()),
            );
        }
        if let Some(badge) = self.cloud_badge() {
            let style = if self.cloud_badge_reconnecting {
                super::theme::warning_text()
            } else {
                super::theme::secondary_text()
            };
            push_footer_part(&mut spans, Span::styled(badge, style));
        }
        (!spans.is_empty()).then_some(spans)
    }

    fn background_task_summary(&mut self) -> Option<String> {
        let broker = &self.runtime.state.control.command_sessions;
        let user_id = &self.runtime.user_id;
        self.background_task_footer
            .summary(&self.session_id, self.is_zh_language(), || {
                broker.background_task_count(user_id, &self.session_id)
            })
    }

    /// Status-bar cloud badge (plan §6.2), cached for one second: the footer is
    /// rebuilt every frame, but the cloud session state must not be re-read at
    /// that pace.
    fn cloud_badge(&mut self) -> Option<String> {
        if self
            .cloud_badge_refreshed_at
            .is_some_and(|at| at.elapsed() < Duration::from_secs(1))
        {
            return self.cloud_badge.clone();
        }
        let is_zh = self.is_zh_language();
        let status = self.runtime.state.cloud.status();
        self.cloud_badge_reconnecting = crate::cloud_command::cloud_badge_is_reconnecting(&status);
        let badge = crate::cloud_command::cloud_badge_text(&status, is_zh);
        self.cloud_badge = badge.clone();
        self.cloud_badge_refreshed_at = Some(Instant::now());
        badge
    }

    /// Composer notice text for the current cloud failure, if any.
    pub fn cloud_error_notice(&self) -> Option<&str> {
        self.cloud_error_notice.as_deref()
    }

    /// Classify one model-call failure; unrelated errors leave the notice as is.
    /// The engine connection state decides whether a network failure is a
    /// transient interruption (already retrying) or a hard outage.
    pub(super) fn note_cloud_error(&mut self, error: &str) {
        let connection = self.runtime.state.cloud.status().connection;
        if let Some(text) = crate::cloud_command::cloud_error_notice(
            self.display_language.as_str(),
            error,
            connection,
        ) {
            self.cloud_error_notice = Some(text);
        }
    }

    /// The next turn clears the previous failure: the bar reports one problem
    /// at a time and never outlives the round that fixed it.
    pub(super) fn clear_cloud_error_notice(&mut self) {
        self.cloud_error_notice = None;
    }

    /// The TUI is the only form that may hold a tunnel open (互通方案 I9).
    pub fn set_tunnel_open(&mut self, open: bool) {
        self.tunnel_open = open;
    }

    /// One tunnel tick on the existing status window. Both engine reads are
    /// in-process bounded lookups, so this stays on the draw path like the
    /// cloud badge instead of becoming a second timer.
    pub fn poll_tunnel(&mut self) {
        if !self.tunnel_open {
            return;
        }
        if self
            .tunnel_polled_at
            .is_some_and(|at| at.elapsed() < crate::interlink_tunnel::POLL_INTERVAL)
        {
            return;
        }
        self.tunnel_polled_at = Some(Instant::now());
        let summary = crate::interlink_tunnel::snapshot();
        if summary.phase != self.tunnel.phase {
            let notice = crate::interlink_tunnel::phase_notice(
                self.tunnel.phase,
                summary.phase,
                self.is_zh_language(),
            );
            self.tunnel = summary;
            self.push_log(LogKind::Info, notice);
        } else {
            self.tunnel = summary;
        }
        // An empty queue is the common case, so the session read and the prompt
        // clone below only happen while a remote node is actually waiting.
        if self.tunnel.remote_pending_approvals == 0 {
            self.active_remote_approval = None;
            return;
        }
        self.pump_remote_approvals();
    }

    /// Surface or refuse the prompts the engine is holding. The queue is bounded
    /// by the engine's own `PENDING_MAX`, so this stays a small loop.
    fn pump_remote_approvals(&mut self) {
        let is_zh = self.is_zh_language();
        let pending = crate::interlink_tunnel::pending_approvals();
        // The row the operator is reading survives its own tick; the engine
        // keeps the queue oldest-first, so a vanished id means it was answered
        // or its window closed while this frame was away.
        if self.active_remote_approval.as_ref().is_some_and(|shown| {
            !pending
                .iter()
                .any(|item| item.approval_id == shown.approval_id)
        }) {
            self.active_remote_approval = None;
        }
        let policy = crate::interlink_tunnel::approval_default();
        match crate::interlink_tunnel::remote_approval_action(
            crate::interlink_tunnel::approval_surface(),
            policy.as_str(),
        ) {
            crate::interlink_tunnel::RemoteApprovalAction::Prompt => {
                if self.active_remote_approval.is_none() {
                    self.active_remote_approval = pending.into_iter().next();
                }
            }
            // No approver in this process: refuse now rather than let the
            // remote command idle out at the end of its window (§7.3).
            crate::interlink_tunnel::RemoteApprovalAction::Deny(reason) => {
                for approval in &pending {
                    if crate::interlink_tunnel::decide(
                        approval.approval_id.as_str(),
                        Decision::Deny,
                    ) {
                        let notice =
                            crate::interlink_tunnel::denied_notice(approval, reason, is_zh);
                        // This branch only runs with no approval surface, so the
                        // transcript cannot show it: stderr carries the reason.
                        eprintln!("{notice}");
                        self.push_log(LogKind::Approval, notice);
                    }
                }
                self.active_remote_approval = None;
            }
        }
    }

    /// 互通审批只收 `y`/`n`：不做高亮行，正文说明与剩余时间在面板头部。
    pub fn remote_approval_modal_spec(&self) -> Option<CenteredListSpec> {
        let approval = self.active_remote_approval.as_ref()?;
        let language = self.display_language.as_str();
        let mut body = crate::interlink_tunnel::remote_approval_lines(
            approval,
            crate::interlink_tunnel::unix_now(),
            self.is_zh_language(),
        )
        .into_iter()
        .map(BodyLine::dim)
        .collect::<Vec<_>>();
        if let Some(first) = body.first_mut() {
            first.style = super::theme::accent_text();
        }
        Some(CenteredListSpec {
            title: crate::locale::tr(language, "互通审批", "Interlink approval"),
            subtitle: None,
            body,
            rows: Vec::new(),
            selected: 0,
            footer_note: None,
            footer_hint: None,
            max_visible_rows: MAX_VISIBLE_ROWS,
        })
    }

    fn decide_remote_approval(&mut self, decision: Decision) {
        let Some(approval) = self.active_remote_approval.take() else {
            return;
        };
        let is_zh = self.is_zh_language();
        let approved = decision == Decision::Approve;
        if crate::interlink_tunnel::decide(approval.approval_id.as_str(), decision) {
            let notice = crate::interlink_tunnel::decision_notice(&approval, approved, is_zh);
            self.push_log(LogKind::Approval, notice);
        } else {
            self.push_log(
                LogKind::Error,
                if is_zh {
                    "该远程审批已失效，无需再处理".to_string()
                } else {
                    "that remote approval is already closed".to_string()
                },
            );
        }
    }

    pub fn inline_input_placeholders(&self) -> Vec<String> {
        let mut placeholders = attachment_placeholders(self.pending_attachments.as_slice());
        placeholders.extend(self.large_paste_placeholders());
        placeholders
    }

    pub fn shortcuts_visible(&self) -> bool {
        self.shortcuts_visible
    }

    pub fn set_terminal_focus(&mut self, focused: bool) {
        self.terminal_focused = focused;
    }

    pub fn mouse_capture_enabled(&self) -> bool {
        if self.mouse_capture_refused {
            return false;
        }
        // The Ctrl+T view and the trajectory view paint the whole frame and have
        // no scrollback of their own, so the app must own their wheel even on a
        // console that otherwise keeps the pointer native.
        self.mouse_mode.captures_mouse()
            || self.transcript_view_open()
            || self.trajectory_view_open()
    }

    fn refresh_workspace_context(&mut self) {
        self.workspace_project_name =
            crate::workspace_context::project_root_name(self.runtime.repo_root.as_path());
        self.workspace_git_branch =
            crate::workspace_context::read_git_branch(self.runtime.repo_root.as_path());
    }

    fn status_elapsed_secs(&self) -> Option<f64> {
        self.last_turn_elapsed_secs
    }

    fn status_speed_tps(&self) -> Option<f64> {
        self.last_turn_speed_tps
    }

    fn status_tool_calls(&self) -> u64 {
        self.last_turn_tool_calls
    }

    fn input_history_file(&self) -> PathBuf {
        let mut name = self
            .runtime
            .user_id
            .chars()
            .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '_' })
            .collect::<String>();
        if name.trim_matches('_').is_empty() {
            name = "cli_user".to_string();
        }
        self.runtime
            .temp_root
            .join(format!("sessions/input_history_{name}.json"))
    }

    fn load_persisted_history(&mut self) {
        let path = self.input_history_file();
        let Ok(text) = fs::read_to_string(path) else {
            return;
        };
        let Ok(store) = serde_json::from_str::<InputHistoryStore>(&text) else {
            return;
        };
        self.history = store
            .entries
            .into_iter()
            .map(|item| item.trim().to_string())
            .filter(|item| should_store_history_entry(item))
            .collect();
        if self.history.len() > MAX_PERSISTED_HISTORY {
            let keep_from = self.history.len().saturating_sub(MAX_PERSISTED_HISTORY);
            self.history = self.history.split_off(keep_from);
        }
    }

    fn persist_history(&self) {
        let path = self.input_history_file();
        let parent = path.parent().map(PathBuf::from);
        if let Some(parent) = parent {
            if fs::create_dir_all(parent).is_err() {
                return;
            }
        }
        let store = InputHistoryStore {
            entries: self.history.clone(),
        };
        let Ok(payload) = serde_json::to_vec_pretty(&store) else {
            return;
        };
        let _ = fs::write(path, payload);
    }

    fn popup_recent_file(&self) -> PathBuf {
        let mut name = self
            .runtime
            .user_id
            .chars()
            .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '_' })
            .collect::<String>();
        if name.trim_matches('_').is_empty() {
            name = "cli_user".to_string();
        }
        self.runtime
            .temp_root
            .join(format!("sessions/popup_recent_{name}.json"))
    }

    fn load_popup_recents(&mut self) {
        let path = self.popup_recent_file();
        let Ok(text) = fs::read_to_string(path) else {
            return;
        };
        let Ok(store) = serde_json::from_str::<PopupRecentStore>(&text) else {
            return;
        };
        self.popup_recents = dedupe_case_insensitive(store.items)
            .into_iter()
            .map(|item| item.trim().to_string())
            .filter(|item| !item.is_empty())
            .take(MAX_PERSISTED_POPUP_RECENTS)
            .collect();
    }

    fn persist_popup_recents(&self) {
        let path = self.popup_recent_file();
        if let Some(parent) = path.parent() {
            if fs::create_dir_all(parent).is_err() {
                return;
            }
        }
        let store = PopupRecentStore {
            items: self.popup_recents.clone(),
        };
        let Ok(payload) = serde_json::to_vec_pretty(&store) else {
            return;
        };
        let _ = fs::write(path, payload);
    }

    fn mark_popup_recent(&mut self, token: &str) {
        let cleaned = token.trim();
        if cleaned.is_empty() {
            return;
        }
        self.popup_recents
            .retain(|item| !item.eq_ignore_ascii_case(cleaned));
        self.popup_recents.insert(0, cleaned.to_string());
        if self.popup_recents.len() > MAX_PERSISTED_POPUP_RECENTS {
            self.popup_recents.truncate(MAX_PERSISTED_POPUP_RECENTS);
        }
        self.persist_popup_recents();
    }

    async fn reload_popup_catalogs(&mut self) {
        let (app_hints, skill_hints, enabled_skill_names) =
            crate::tui::app::commands::load_popup_catalog(&self.runtime).await;
        self.app_hints = app_hints;
        self.skill_hints = skill_hints;
        self.enabled_skill_names = enabled_skill_names;
    }

    /// Startup work that the first frame must not wait for. Each item is sent as
    /// soon as it is ready, and the run loop folds it into the visible state.
    fn spawn_startup_fills(&mut self) {
        let (tx, rx) = tokio::sync::mpsc::channel::<StartupFill>(4);
        self.startup_rx = Some(rx);

        let root = self.runtime.launch_dir.clone();
        tokio::task::spawn_blocking({
            let tx = tx.clone();
            move || {
                let files = build_workspace_file_index(&root);
                let _ = tx.blocking_send(StartupFill::WorkspaceFiles(files));
            }
        });

        let runtime = self.runtime.clone();
        let session_id = self.session_id.clone();
        let requested_model = self.global.model.clone();
        let approval_flag = self.global.approval_mode;
        tokio::spawn(async move {
            let (app_hints, skill_hints, enabled_skill_names) =
                crate::tui::app::commands::load_popup_catalog(&runtime).await;
            if tx
                .send(StartupFill::PopupCatalog {
                    app_hints,
                    skill_hints,
                    enabled_skill_names,
                })
                .await
                .is_err()
            {
                return;
            }
            let status = crate::tui::app::commands::compute_model_status(
                &runtime,
                requested_model.as_deref(),
                approval_flag,
            )
            .await;
            if tx.send(StartupFill::ModelStatus(status)).await.is_err() {
                return;
            }
            let stats = crate::load_session_stats(&runtime, &session_id).await;
            let _ = tx.send(StartupFill::SessionStats(stats)).await;
        });
    }

    /// Hand the fill channel to the run loop, which owns it from then on.
    pub(crate) fn take_startup_receiver(
        &mut self,
    ) -> Option<tokio::sync::mpsc::Receiver<StartupFill>> {
        self.startup_rx.take()
    }

    pub(crate) async fn apply_startup_fill(&mut self, fill: StartupFill) {
        match fill {
            StartupFill::WorkspaceFiles(files) => self.workspace_files = files,
            StartupFill::PopupCatalog {
                app_hints,
                skill_hints,
                enabled_skill_names,
            } => {
                self.app_hints = app_hints;
                self.skill_hints = skill_hints;
                self.enabled_skill_names = enabled_skill_names;
            }
            StartupFill::ModelStatus(snapshot) => {
                self.display_language = crate::locale::resolve_cli_language(&self.global);
                // §3.1: a missing model is a hint above the composer, never a
                // gate in front of it — the user can keep typing.
                let missing =
                    snapshot.model_name.trim().is_empty() || snapshot.model_name.trim() == "<none>";
                self.apply_model_status(snapshot);
                if missing {
                    self.push_log(
                        LogKind::Info,
                        crate::locale::tr(
                            self.display_language.as_str(),
                            "尚未配置模型：用 /model add 添加端点，或 /config edit 编辑 config.toml；现在也可以继续输入",
                            "no model configured yet: add an endpoint with /model add, or edit config.toml with /config edit; you can keep typing meanwhile",
                        ),
                    );
                    self.request_redraw();
                }
            }
            StartupFill::SessionStats(stats) => self.session_stats = stats,
        }
    }

    /// Tests need the filled state deterministically; production never calls it.
    #[cfg(test)]
    pub(crate) async fn complete_startup_fills(&mut self) {
        let Some(mut rx) = self.startup_rx.take() else {
            return;
        };
        while let Some(fill) = rx.recv().await {
            self.apply_startup_fill(fill).await;
        }
    }

    pub fn selected_transcript_index(&self) -> Option<usize> {
        self.transcript_selected
    }

    /// codex 的居中选择面板：线程恢复列出标题、更新时间与线程短号，
    /// 当前线程带 `(current)` 标记，底部给出按键提示。
    pub fn resume_picker_spec(&self) -> Option<CenteredListSpec> {
        let picker = self.resume_picker.as_ref()?;
        let language = self.display_language.as_str();
        let rows = picker
            .sessions
            .iter()
            .enumerate()
            .map(|(index, session)| {
                let mut name = if session.title.trim().is_empty() {
                    crate::locale::tr(language, "未命名线程", "Untitled thread")
                } else {
                    session.title.trim().to_string()
                };
                if session.session_id == self.session_id {
                    name.push_str(&crate::locale::tr(language, "（当前）", " (current)"));
                }
                let when =
                    format_session_timestamp(session.updated_at.max(session.last_message_at));
                let short_id: String = session.session_id.chars().take(8).collect();
                PickerRow::numbered(index, name, Some(format!("{when} · {short_id}")))
            })
            .collect::<Vec<_>>();
        let scope = if picker.all_workspaces {
            crate::locale::tr(language, "所有工作区", "all workspaces")
        } else {
            crate::locale::tr(language, "当前工作区", "this workspace")
        };
        Some(CenteredListSpec {
            title: crate::locale::tr(language, "恢复线程", "Resume a thread"),
            subtitle: Some(format!("{} · {scope}", picker.sessions.len())),
            body: Vec::new(),
            rows,
            selected: picker.selected,
            footer_note: None,
            footer_hint: Some(crate::locale::tr(
                language,
                "enter 恢复 · esc 返回",
                "enter resume · esc back",
            )),
            max_visible_rows: MAX_VISIBLE_ROWS,
        })
    }

    /// The catalog's normalization is the authority; this adds only what the service cannot
    /// see from inside this process — approvals this UI holds and streams this UI watches —
    /// and maps them onto the same canonical status values.
    fn live_thread_status(&self, session_id: &str) -> Option<wunder_server::ThreadStatus> {
        use super::thread_registry::ThreadRunState;
        use wunder_server::ThreadStatus;
        if let Some(terminal) = self.thread_registry.terminal_status(session_id) {
            return Some(match terminal {
                ThreadRunState::Failed => ThreadStatus::Failed,
                ThreadRunState::NeedsYou => ThreadStatus::NeedsYou,
                ThreadRunState::Finished => ThreadStatus::Finished,
                ThreadRunState::Working => ThreadStatus::Working,
                ThreadRunState::Ready => ThreadStatus::Ready,
            });
        }
        let queued_approvals = self.thread_registry.pending_approval_count(session_id)
            + if session_id == self.session_id.as_str() {
                self.approval_queue.len() + usize::from(self.active_approval.is_some())
            } else {
                0
            };
        if queued_approvals > 0 {
            return Some(ThreadStatus::NeedsYou);
        }
        let observed =
            self.thread_registry
                .projection(session_id)
                .map(|projection| match projection.status {
                    ThreadRunState::Working => ThreadStatus::Working,
                    ThreadRunState::NeedsYou => ThreadStatus::NeedsYou,
                    ThreadRunState::Ready => ThreadStatus::Ready,
                    ThreadRunState::Failed => ThreadStatus::Failed,
                    ThreadRunState::Finished => ThreadStatus::Finished,
                });
        if observed == Some(ThreadStatus::NeedsYou) {
            return Some(ThreadStatus::NeedsYou);
        }
        if self.thread_has_live_work(session_id) {
            return Some(ThreadStatus::Working);
        }
        observed
    }

    fn refresh_command_center_statuses(&mut self) {
        // Resolved first: `live_thread_status` reads `self`, while applying it needs the
        // command center mutably, and the two must not overlap.
        let resolved = self
            .command_center
            .as_ref()
            .map(|center| {
                center
                    .sessions
                    .iter()
                    .map(|item| self.live_thread_status(item.session_id.as_str()))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        // The durable watermark drives catch-up: a background thread whose catalog
        // cursor ran ahead of this projection asks for one replay pass. Resolved
        // before the mutable borrow because `thread_has_live_work` reads `self`.
        let lagging = self
            .command_center
            .as_ref()
            .map(|center| {
                center
                    .sessions
                    .iter()
                    .filter(|item| !self.thread_has_live_work(item.session_id.as_str()))
                    .map(|item| (item.session_id.clone(), item.change_seq))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let Some(center) = self.command_center.as_mut() else {
            return;
        };
        for (item, status) in center.sessions.iter_mut().zip(resolved) {
            if let Some(status) = status {
                item.status = status;
            }
        }
        center.reconcile_selection();
        for (session_id, change_seq) in lagging {
            self.thread_registry
                .flag_durable_lag(&session_id, change_seq);
        }
    }

    pub fn command_center_view(&self) -> Option<CommandCenterView> {
        let center = self.command_center.as_ref()?;
        let is_zh = self.is_zh_language();
        let visible = center.visible_indices();
        let mut rows = Vec::with_capacity(visible.len());
        for index in visible {
            let item = &center.sessions[index];
            let marker = crate::tui::command_center::status_marker(item.status);
            let status = crate::tui::command_center::status_label(item.status, is_zh);
            rows.push(CommandCenterRow {
                session_id: item.session_id.clone(),
                title: item.title.clone(),
                status: status.to_string(),
                marker,
                updated_at: format_session_timestamp(item.updated_at.max(item.last_message_at)),
                workspace: crate::tui::command_center::workspace_cell(item),
                workspace_color: item.workspace_color.clone(),
                workspace_id: item.workspace_id.clone(),
                parent: item.parent_session_id.clone(),
                spawn_label: item.spawn_label.clone().or_else(|| item.spawned_by.clone()),
                unread_events: self.thread_registry.unread_events(item.session_id.as_str()),
                needs_replay: self.thread_registry.needs_replay(item.session_id.as_str()),
                pending_approvals: self
                    .thread_registry
                    .pending_approval_count(&item.session_id)
                    + if item.session_id == self.session_id {
                        self.approval_queue.len() + usize::from(self.active_approval.is_some())
                    } else {
                        0
                    },
                pending_events: self
                    .thread_registry
                    .projection(&item.session_id)
                    .map_or(0, |projection| projection.pending_events.len()),
                stream_active: self.thread_registry.has_stream(&item.session_id),
                child_threads: item.child_threads,
                user_round: item.user_round,
                tool_calls: item.tool_calls,
                context_tokens: item.context_tokens,
                last_activity: item.last_activity.clone(),
                change_seq: item.change_seq,
                durable_unread: self
                    .thread_registry
                    .projection(&item.session_id)
                    .map(|projection| {
                        item.change_seq
                            .saturating_sub(projection.durable_cursor())
                            .max(0)
                    })
                    .unwrap_or(0),
                pending_reason: item.pending_reason.map(|reason| {
                    crate::tui::command_center::pending_reason_label(reason, is_zh).to_string()
                }),
            });
        }
        Some(CommandCenterView {
            rows,
            selected_session_id: center.selected_session_id(),
            filter: center.filter.label(is_zh).to_string(),
            filter_counts: ThreadStatusFilter::ALL
                .iter()
                .map(|filter| {
                    (
                        filter.label(is_zh).to_string(),
                        center.filter_count(*filter),
                    )
                })
                .collect(),
            search: center.search.clone(),
            searching: center.searching,
            help: center.help,
            group: center.group.label(is_zh).to_string(),
            tunnel: self.tunnel.clone(),
        })
    }

    pub fn command_center_open(&self) -> bool {
        self.command_center.is_some()
    }

    /// Why this thread refuses input, when it does. The composer uses it to state
    /// the reason instead of swallowing the keystroke.
    pub fn read_only_notice(&self) -> Option<&str> {
        self.watch_only_reason.as_deref()
    }

    /// codex 的居中选择面板：审批把命令详情放在面板头部，三个选项带快捷键
    /// 提示（`y`/`a`/`n`），`c` 与 `esc` 取消不占行，队列长度走底注。
    pub fn approval_modal_spec(&self) -> Option<CenteredListSpec> {
        let request = self.active_approval.as_ref()?;
        let is_zh = self.is_zh_language();
        let language = self.display_language.as_str();
        let summary = summarize_modal_text(request.summary.as_str(), 110);
        let detail = summarize_modal_text(compact_json(&request.detail).as_str(), 120);
        let args = summarize_modal_text(compact_json(&request.args).as_str(), 120);
        let mut body = vec![BodyLine::accent(approval_prompt_text(request, is_zh))];
        if !summary.trim().is_empty() {
            body.push(BodyLine::dim(summary));
        }
        if is_apply_patch_tool_name(request.tool.as_str()) {
            if let Some(preview) = format_apply_patch_approval_lines(&request.args, is_zh) {
                body.extend(patch_preview_body_lines(preview));
            }
        } else {
            body.push(BodyLine::dim(request.tool.clone()));
            if !detail.trim().is_empty() && detail != "{}" && detail != "null" {
                body.push(BodyLine::dim(detail));
            }
            if !args.trim().is_empty() && args != "{}" && args != "null" {
                body.push(BodyLine::dim(args));
            }
        }
        let rows = approval_option_labels(request, is_zh)
            .iter()
            .enumerate()
            .map(|(index, label)| {
                PickerRow::numbered(
                    index,
                    format!("{label} ({})", APPROVAL_PANEL_KEYS[index]),
                    None,
                )
            })
            .collect::<Vec<_>>();
        Some(CenteredListSpec {
            title: crate::locale::tr(language, "需要审批", "Approval required"),
            subtitle: None,
            body,
            rows,
            selected: self.approval_selected_index.min(2),
            footer_note: if self.approval_queue.is_empty() {
                None
            } else {
                Some(crate::locale::tr(
                    language,
                    &format!("还有 {} 个待处理请求", self.approval_queue.len()),
                    &format!("{} more pending request(s)", self.approval_queue.len()),
                ))
            },
            footer_hint: Some(crate::locale::tr(
                language,
                "enter 确认 · esc 取消",
                "enter confirm · esc cancel",
            )),
            max_visible_rows: MAX_VISIBLE_ROWS,
        })
    }

    /// codex 的居中选择面板：问询把题目放头部，候选路线全局编号、描述列
    /// 变暗、推荐项带标记；`左右` 在多题之间切换，`esc` 关闭。
    pub fn inquiry_modal_spec(&self) -> Option<CenteredListSpec> {
        let panel = self.active_inquiry_panel.as_ref()?;
        let flat = panel.flat_routes();
        if flat.is_empty() {
            return None;
        }
        let is_zh = self.is_zh_language();
        let language = self.display_language.as_str();
        let selected = self.inquiry_selected_index.min(flat.len() - 1);
        let question_total = panel.questions.len();
        let mut body = Vec::new();
        let mut rows = Vec::new();
        let mut global_index = 0usize;
        for (question_index, question) in panel.questions.iter().enumerate() {
            if !question.routes.is_empty() {
                if !body.is_empty() {
                    body.push(BodyLine::dim(String::new()));
                }
                let label = if question_total > 1 {
                    self.format_inquiry_question_label(
                        question_index,
                        question_total,
                        &question.question,
                    )
                } else {
                    question.question.clone()
                };
                body.push(BodyLine::accent(label));
            }
            for route in &question.routes {
                let mut name = route.label.clone();
                if route.recommended {
                    name.push_str(if is_zh {
                        "（推荐）"
                    } else {
                        " (recommended)"
                    });
                }
                rows.push(PickerRow::numbered(
                    global_index,
                    name,
                    route
                        .description
                        .clone()
                        .filter(|text| !text.trim().is_empty()),
                ));
                global_index += 1;
            }
        }
        Some(CenteredListSpec {
            title: crate::locale::tr(language, "需要你的选择", "Your input is needed"),
            subtitle: None,
            body,
            rows,
            selected,
            footer_note: None,
            footer_hint: Some(crate::locale::tr(
                language,
                "enter 选择 · 左右 切换问题 · esc 关闭",
                "enter select · left/right switch question · esc close",
            )),
            max_visible_rows: MAX_VISIBLE_ROWS,
        })
    }

    fn format_inquiry_question_label(
        &self,
        question_index: usize,
        question_total: usize,
        question: &str,
    ) -> String {
        if self.is_zh_language() {
            format!(
                "问题 {}/{}：{}",
                question_index + 1,
                question_total,
                question
            )
        } else {
            format!(
                "Question {}/{}: {}",
                question_index + 1,
                question_total,
                question
            )
        }
    }

    fn is_same_inquiry_panel(&self, left: &InquiryPanelState, right: &InquiryPanelState) -> bool {
        if left.questions.len() != right.questions.len() {
            return false;
        }
        left.questions
            .iter()
            .zip(right.questions.iter())
            .all(|(a, b)| {
                a.question.trim() == b.question.trim()
                    && a.multiple == b.multiple
                    && a.routes.len() == b.routes.len()
                    && a.routes
                        .iter()
                        .zip(b.routes.iter())
                        .all(|(x, y)| x.label == y.label && x.description == y.description)
            })
    }

    fn activate_inquiry_panel(&mut self, panel: InquiryPanelState, emit_log: bool) {
        let already_same = self
            .active_inquiry_panel
            .as_ref()
            .map(|existing| self.is_same_inquiry_panel(existing, &panel))
            .unwrap_or(false);
        let recommended_index = panel
            .questions
            .iter()
            .flat_map(|question| question.routes.iter())
            .position(|route| route.recommended)
            .unwrap_or(0);
        self.inquiry_selected_index = recommended_index;
        self.active_inquiry_panel = Some(panel.clone());
        self.thread_registry.set_status(
            &self.session_id,
            super::thread_registry::ThreadRunState::NeedsYou,
        );
        if emit_log && !already_same {
            self.show_inquiry_panel_prompt(&panel);
        }
    }

    fn parse_inquiry_panel_state(&self, payload: &Value) -> Option<InquiryPanelState> {
        let raw_items: Vec<Value> = match payload.get("questions").and_then(Value::as_array) {
            Some(items) => items.clone(),
            // 旧版扁平单题写法（含历史线程里的面板）。
            None => vec![payload.clone()],
        };
        let questions = raw_items
            .iter()
            .filter_map(|item| self.parse_inquiry_question(item))
            .collect::<Vec<_>>();
        if questions.is_empty() {
            return None;
        }
        Some(InquiryPanelState {
            inquiry_turn_id: payload
                .get("turn_id")
                .and_then(Value::as_str)
                .map(str::to_owned),
            questions,
        })
    }

    fn parse_inquiry_question(&self, payload: &Value) -> Option<InquiryQuestion> {
        let question = payload
            .get("question")
            .or_else(|| payload.get("prompt"))
            .or_else(|| payload.get("title"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        let routes = payload
            .get("options")
            .or_else(|| payload.get("routes"))
            .or_else(|| payload.get("choices"))
            .and_then(Value::as_array)?;
        let mut normalized_routes = Vec::new();
        for item in routes {
            let (label, description, recommended) = match item {
                Value::String(value) => (value.trim().to_string(), None, false),
                Value::Object(map) => {
                    let label = map
                        .get("label")
                        .or_else(|| map.get("title"))
                        .or_else(|| map.get("name"))
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .trim()
                        .to_string();
                    let description = map
                        .get("description")
                        .or_else(|| map.get("detail"))
                        .or_else(|| map.get("desc"))
                        .or_else(|| map.get("summary"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                        .map(ToString::to_string);
                    let recommended = map
                        .get("recommended")
                        .or_else(|| map.get("preferred"))
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    (label, description, recommended)
                }
                _ => continue,
            };
            if label.is_empty() {
                continue;
            }
            normalized_routes.push(InquiryRoute {
                label,
                description,
                recommended,
            });
        }
        if normalized_routes.is_empty() {
            return None;
        }
        let question = if question.is_empty() {
            crate::locale::tr(
                self.display_language.as_str(),
                "请选择继续方式",
                "Choose a route to continue",
            )
        } else {
            question
        };
        let multiple = payload
            .get("multiple")
            .or_else(|| payload.get("allow_multiple"))
            .or_else(|| payload.get("multi"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        Some(InquiryQuestion {
            question,
            routes: normalized_routes,
            multiple,
        })
    }

    fn parse_inquiry_panel_from_tool_result(&self, payload: &Value) -> Option<InquiryPanelState> {
        self.parse_inquiry_panel_state(payload)
            .or_else(|| {
                payload
                    .get("result")
                    .and_then(|value| self.parse_inquiry_panel_state(value))
            })
            .or_else(|| {
                payload
                    .get("output")
                    .and_then(|value| self.parse_inquiry_panel_state(value))
            })
            .or_else(|| {
                payload
                    .get("data")
                    .and_then(|value| self.parse_inquiry_panel_state(value))
            })
            .map(|mut panel| {
                panel.inquiry_turn_id = panel.inquiry_turn_id.or_else(|| {
                    payload
                        .get("turn_id")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                });
                panel
            })
    }

    fn show_inquiry_panel_prompt(&mut self, panel: &InquiryPanelState) {
        let question_total = panel.questions.len();
        let mut global_index = 0usize;
        for (question_index, question) in panel.questions.iter().enumerate() {
            let header = if question_index == 0 && question_total == 1 {
                if self.is_zh_language() {
                    format!("[问询面板] {}", question.question)
                } else {
                    format!("[Inquiry Panel] {}", question.question)
                }
            } else {
                self.format_inquiry_question_label(
                    question_index,
                    question_total,
                    &question.question,
                )
            };
            self.push_log(LogKind::Inquiry, header);
            for route in &question.routes {
                let badge = if route.recommended {
                    if self.is_zh_language() {
                        "（推荐）"
                    } else {
                        " (recommended)"
                    }
                } else {
                    ""
                };
                let line = if let Some(description) = route.description.as_deref() {
                    if self.is_zh_language() {
                        format!(
                            "  {}. {}{}：{}",
                            global_index + 1,
                            route.label,
                            badge,
                            description
                        )
                    } else {
                        format!(
                            "  {}. {}{}: {}",
                            global_index + 1,
                            route.label,
                            badge,
                            description
                        )
                    }
                } else {
                    format!("  {}. {}{}", global_index + 1, route.label, badge)
                };
                self.push_log(LogKind::Inquiry, line);
                global_index += 1;
            }
        }
        let mut hint = if panel.questions.iter().any(|item| item.multiple) {
            crate::locale::tr(
                self.display_language.as_str(),
                "输入多个编号并用逗号分隔（如 1,3）后回车；也可以直接输入自由文本继续。",
                "Type option numbers separated by commas (e.g. 1,3) then Enter; or send free text to continue.",
            )
        } else {
            crate::locale::tr(
                self.display_language.as_str(),
                "输入编号（如 1）后回车；也可以直接输入自由文本继续。",
                "Type an option number (e.g. 1) then Enter; or send free text to continue.",
            )
        };
        if question_total > 1 {
            hint.push_str(if self.is_zh_language() {
                " 编号跨题连续，未作答的题记为无偏好。"
            } else {
                " Numbers run across questions; questions left blank count as no preference."
            });
        }
        self.push_log(LogKind::Inquiry, hint);
    }

    fn try_handle_inquiry_panel_navigation_key(&mut self, key: KeyEvent) -> Option<Option<String>> {
        let panel = self.active_inquiry_panel.as_ref()?;
        if !self.input.trim().is_empty() {
            return None;
        }
        let route_len = panel.route_count();
        if route_len == 0 {
            return None;
        }
        match key.code {
            KeyCode::Up => {
                self.inquiry_selected_index = self.inquiry_selected_index.saturating_sub(1);
                Some(None)
            }
            KeyCode::Down => {
                self.inquiry_selected_index =
                    (self.inquiry_selected_index + 1).min(route_len.saturating_sub(1));
                Some(None)
            }
            KeyCode::Char('k') if key.modifiers.is_empty() => {
                self.inquiry_selected_index = self.inquiry_selected_index.saturating_sub(1);
                Some(None)
            }
            KeyCode::Char('j') if key.modifiers.is_empty() => {
                self.inquiry_selected_index =
                    (self.inquiry_selected_index + 1).min(route_len.saturating_sub(1));
                Some(None)
            }
            // codex moves between queued questions with the horizontal arrows
            // and the page keys; a question switch lands on its first option.
            KeyCode::Left | KeyCode::PageUp => {
                self.inquiry_move_question(-1);
                Some(None)
            }
            KeyCode::Right | KeyCode::PageDown => {
                self.inquiry_move_question(1);
                Some(None)
            }
            KeyCode::Char('h') if key.modifiers.is_empty() => {
                self.inquiry_move_question(-1);
                Some(None)
            }
            KeyCode::Char('l') if key.modifiers.is_empty() => {
                self.inquiry_move_question(1);
                Some(None)
            }
            KeyCode::Char('p') if key.modifiers == KeyModifiers::CONTROL => {
                self.inquiry_move_question(-1);
                Some(None)
            }
            KeyCode::Char('n') if key.modifiers == KeyModifiers::CONTROL => {
                self.inquiry_move_question(1);
                Some(None)
            }
            KeyCode::Enter => Some(Some((self.inquiry_selected_index + 1).to_string())),
            KeyCode::Esc => {
                self.active_inquiry_panel = None;
                self.inquiry_selected_index = 0;
                Some(None)
            }
            // Backspace and Delete drop the highlight back to the first option,
            // the way codex clears a selection before retyping an answer.
            KeyCode::Backspace | KeyCode::Delete => {
                self.inquiry_selected_index = 0;
                Some(None)
            }
            KeyCode::Char(ch)
                if key.modifiers == KeyModifiers::NONE && ch.is_ascii_digit() && ch != '0' =>
            {
                let index = (ch as usize).saturating_sub('1' as usize);
                if index < route_len {
                    self.inquiry_selected_index = index;
                    Some(Some((index + 1).to_string()))
                } else {
                    Some(None)
                }
            }
            _ => None,
        }
    }

    /// Remove the question holding the highlight. When the last question goes,
    /// the panel closes and the thread returns to whatever state it was in.
    fn inquiry_skip_current_question(&mut self) {
        let Some(panel) = self.active_inquiry_panel.as_mut() else {
            return;
        };
        let flat = panel.flat_routes();
        if flat.is_empty() {
            self.active_inquiry_panel = None;
            self.inquiry_selected_index = 0;
            return;
        }
        let question_index = flat[self.inquiry_selected_index.min(flat.len() - 1)].0;
        panel.questions.remove(question_index);
        self.inquiry_selected_index = 0;
        if panel.questions.iter().all(|item| item.routes.is_empty()) {
            self.active_inquiry_panel = None;
        }
        if self.active_inquiry_panel.is_none() {
            self.push_log(
                LogKind::Inquiry,
                crate::locale::tr(
                    self.display_language.as_str(),
                    "已跳过剩余问题，按无偏好继续",
                    "skipped the remaining questions; continuing with no preference",
                ),
            );
            self.thread_registry.set_status(
                &self.session_id,
                if self.thread_is_running(&self.session_id) {
                    super::thread_registry::ThreadRunState::Working
                } else {
                    super::thread_registry::ThreadRunState::Ready
                },
            );
        }
    }

    /// Move the highlight to the first option of the previous or next question.
    /// Questions are the unit codex pages through; individual options stay on
    /// the vertical keys.
    fn inquiry_move_question(&mut self, delta: isize) {
        let Some(panel) = self.active_inquiry_panel.as_ref() else {
            return;
        };
        let flat = panel.flat_routes();
        if flat.is_empty() {
            return;
        }
        let current_question = flat[self.inquiry_selected_index.min(flat.len() - 1)].0;
        let target_question = if delta < 0 {
            current_question.saturating_sub(delta.unsigned_abs())
        } else {
            (current_question.saturating_add(delta as usize)).min(panel.questions.len() - 1)
        };
        if let Some(index) = flat
            .iter()
            .position(|(question, _)| *question == target_question)
        {
            self.inquiry_selected_index = index;
        }
    }

    fn parse_inquiry_selection_indexes(
        &self,
        input: &str,
        max_routes: usize,
    ) -> Option<Vec<usize>> {
        let normalized = input.replace(['，', '、', ';', '；'], ",");
        let mut selected = Vec::new();
        for token in normalized.split(|ch: char| ch == ',' || ch.is_whitespace()) {
            let trimmed = token.trim();
            if trimmed.is_empty() {
                continue;
            }
            if !trimmed.chars().all(|ch| ch.is_ascii_digit()) {
                return None;
            }
            let Ok(index) = trimmed.parse::<usize>() else {
                return Some(Vec::new());
            };
            if index == 0 || index > max_routes {
                return Some(Vec::new());
            }
            let normalized_index = index - 1;
            if !selected.contains(&normalized_index) {
                selected.push(normalized_index);
            }
        }
        if selected.is_empty() {
            return None;
        }
        Some(selected)
    }

    fn try_convert_inquiry_input(&mut self, input: &str) -> Option<String> {
        let panel = self.active_inquiry_panel.clone()?;
        let route_len = panel.route_count();
        let selected_indexes = self.parse_inquiry_selection_indexes(input, route_len)?;
        if selected_indexes.is_empty() {
            self.push_log(
                LogKind::Error,
                crate::locale::tr(
                    self.display_language.as_str(),
                    "问询选择无效：编号超出范围。",
                    "invalid inquiry selection: index out of range.",
                ),
            );
            return Some(String::new());
        }
        // 全局编号 → (题序, 选项序)
        let mut flat: Vec<(usize, usize)> = Vec::with_capacity(route_len);
        for (question_index, question) in panel.questions.iter().enumerate() {
            for route_index in 0..question.routes.len() {
                flat.push((question_index, route_index));
            }
        }
        let mut picks: Vec<Vec<usize>> = vec![Vec::new(); panel.questions.len()];
        for index in selected_indexes {
            if let Some((question_index, route_index)) = flat.get(index) {
                picks[*question_index].push(*route_index);
            }
        }
        for (question_index, routes) in picks.iter().enumerate() {
            if routes.len() > 1 && !panel.questions[question_index].multiple {
                let message = if self.is_zh_language() {
                    format!("第 {} 题仅支持单选，请只提供一个编号。", question_index + 1)
                } else {
                    format!(
                        "question {} is single-select; provide one index only.",
                        question_index + 1
                    )
                };
                self.push_log(LogKind::Error, message);
                return Some(String::new());
            }
        }
        let question_total = panel.questions.len();
        let mut lines = Vec::new();
        if self.is_zh_language() {
            lines.push("[问询面板选择]".to_string());
        } else {
            lines.push("[Inquiry Panel Selection]".to_string());
        }
        for (question_index, question) in panel.questions.iter().enumerate() {
            lines.push(if question_total > 1 {
                self.format_inquiry_question_label(
                    question_index,
                    question_total,
                    &question.question,
                )
            } else if self.is_zh_language() {
                format!("问题：{}", question.question)
            } else {
                format!("Question: {}", question.question)
            });
            if picks[question_index].is_empty() {
                lines.push(if self.is_zh_language() {
                    "- 无偏好".to_string()
                } else {
                    "- No preference".to_string()
                });
                continue;
            }
            for route_index in &picks[question_index] {
                let Some(route) = question.routes.get(*route_index) else {
                    continue;
                };
                if let Some(description) = route.description.as_deref() {
                    if self.is_zh_language() {
                        lines.push(format!("- {}：{}", route.label, description));
                    } else {
                        lines.push(format!("- {}: {}", route.label, description));
                    }
                } else {
                    lines.push(format!("- {}", route.label));
                }
            }
        }
        self.active_inquiry_panel = None;
        self.inquiry_selected_index = 0;
        Some(lines.join("\n"))
    }

    /// The keys that insert a newline in the console the app is running in.
    /// A console that cannot report a modified Enter gets the Alt form, which
    /// it sends as `ESC CR`; elsewhere Shift+Enter arrives through the kitty
    /// keyboard protocol and stays the documented shortcut.
    fn newline_hint(enter_keeps_modifiers: bool, is_zh: bool) -> &'static str {
        match (enter_keeps_modifiers, is_zh) {
            (true, true) => "Shift + Enter / Ctrl + J 换行",
            (false, true) => "Alt + Enter / Ctrl + J 换行",
            (true, false) => "shift + enter or ctrl + j for a newline",
            (false, false) => "alt + enter or ctrl + j for a newline",
        }
    }

    pub fn shortcuts_lines(&self) -> Vec<String> {
        let enter_keeps_modifiers = super::console_reports_modified_enter();
        if self.is_zh_language() {
            let newline = format!(
                "{} · Ctrl + V 粘贴 · Ctrl + Y 取回删除的文本",
                Self::newline_hint(enter_keeps_modifiers, true)
            );
            return vec![
                "/ 命令 · Enter 发送 · Tab 补全 · ! 直接执行 shell".to_string(),
                newline,
                "@ 文件提及 · # 技能 · $ 工具 · 拖入图片或文件即可附加".to_string(),
                "Alt + , / Alt + . 降低/提高推理强度".to_string(),
                "Ctrl + R / Ctrl + S 搜索输入历史 · Ctrl + G 外部编辑器".to_string(),
                "Ctrl + O 复制最后回复 · Ctrl + L 清屏开新会话 · Ctrl + C 退出".to_string(),
                "Ctrl + T 完整转录 · Alt + R 原始输出（纯文本，便于复制）".to_string(),
                "Esc 中断当前轮次 · 空闲时清空输入草稿".to_string(),
                "F3 聚焦活动并选中卡片 · Enter 展开或收起 · F2 运行提醒 · F4 切换鼠标（原生滚轮 / 应用点击）".to_string(),
                "问询面板：↑↓ 或 j/k 选选项 · ←→ PgUp PgDn 切题 · 数字直选".to_string(),
                "Ctrl + ] 跳过当前问题 · Backspace 清除选择".to_string(),
                "列表与转录：j/k 移动 · Ctrl + B/F 翻页 · Ctrl + U/D 半页".to_string(),
                "Home / End 跳首尾 · q 退出转录 · Esc 关闭快捷键".to_string(),
            ];
        }
        let newline = format!(
            "{}       ctrl + y to yank killed text",
            Self::newline_hint(enter_keeps_modifiers, false)
        );
        vec![
            "/ for commands            enter to send            tab to complete".to_string(),
            "! to run a shell command                      ctrl + v to paste".to_string(),
            newline,
            "@ for files              # skills              $ tools            drag to attach".to_string(),
            "alt + , / alt + . to lower or raise reasoning effort".to_string(),
            "ctrl + r / ctrl + s to search the composer history                 ctrl + g editor".to_string(),
            "ctrl + o copies the last reply                ctrl + l clears into a new thread".to_string(),
            "click selects · drag copies · double click takes the word · ctrl+click opens".to_string(),
            "ctrl + t for the full transcript              alt + r for raw, copy-friendly output".to_string(),
            "esc to interrupt a running round              ctrl + c to exit".to_string(),
            "f3 focuses activity and selects cards         f2 run notices     f4 mouse mode (native wheel / app clicks)".to_string(),
            "questions: up/down or j/k choose              left/right, pgup/pgdn switch question".to_string(),
            "digits pick an option      ctrl + ] skips the question      backspace clears".to_string(),
            "lists: j/k move            ctrl + b/ctrl + f page           ctrl + u/ctrl + d half page".to_string(),
            "home / end jump            q leaves the transcript          esc closes shortcuts".to_string(),
        ]
    }

    pub fn set_mouse_regions(&mut self, transcript: Rect, input: Rect) {
        self.transcript_mouse_region = transcript;
        self.input_mouse_region = input;
    }

    pub fn set_input_viewport(&mut self, width: u16) {
        let width = width.max(1);
        if self.input_viewport_width != width {
            // A new width is a new wrap, so the row a manual offset pointed at is no longer
            // the row the text breaks at. The offset is dropped and the band follows the
            // caret again; the mark itself is byte-based and rides the re-wrap untouched.
            self.input_scroll = None;
            self.reset_input_clicks();
        }
        self.input_viewport_width = width;
    }

    /// The rect the composer text was painted into, prompt glyph excluded.
    pub fn set_input_hit_area(&mut self, area: Rect) {
        if usize::from(self.input_hit_area.height.max(1)) != usize::from(area.height.max(1)) {
            // Fewer rows to show, or more: the band's own geometry changed, so a manual
            // offset has to be re-anchored on the caret rather than clamped onto a view the
            // reader never asked for.
            self.input_scroll = None;
        }
        self.input_hit_area = area;
    }

    pub fn set_transcript_viewport(&mut self, width: u16, height: u16) {
        let width = width.max(1);
        let height = height.max(1);
        if self.transcript_viewport_width != width {
            self.finalize_all_markdown_streams();
            for index in [self.active_assistant, self.active_reasoning]
                .into_iter()
                .flatten()
            {
                if let Some(entry) = self.logs.get_mut(index) {
                    entry.markdown_cache = None;
                }
            }
        }
        if self.transcript_viewport_width != width || self.transcript_viewport_height != height {
            self.transcript_viewport_width = width;
            self.transcript_viewport_height = height;
            self.invalidate_transcript_metrics();
        }
    }

    pub fn set_transcript_rendered_lines(&mut self, lines: usize) {
        self.transcript_rendered_lines = lines;
    }

    /// Drop the derived row maps and the render cache so the next frame rebuilds them.
    /// A mark is not part of this: it is booked against a card and the line of it the
    /// reader picked, so an append, a fold or a resize leaves it where it was. A mark is
    /// retired by the card leaving the transcript, never by the numbers around it moving.
    fn invalidate_transcript_metrics(&mut self) {
        self.transcript_view.invalidate();
        self.transcript_rendered_lines = 0;
        self.transcript_hit = TranscriptHitMap::default();
        self.transcript_render_revision = self.transcript_render_revision.wrapping_add(1);
        self.transcript_render_cache = None;
    }

    /// Drop the derived frame — the cached lines, the row map, the line budget — without
    /// moving the document revision. This is what a fold needs: which lines a card paints is a
    /// function of the disclosure state, and the disclosure state is its own ledger, so
    /// opening a card is not a change to what the document says. Keeping the two apart is what
    /// lets the transcript search open a card and still retire its own scan through the fold
    /// part of the scan's identity, instead of by pretending the document moved.
    fn invalidate_transcript_frame(&mut self) {
        self.transcript_rendered_lines = 0;
        self.transcript_hit = TranscriptHitMap::default();
        self.transcript_render_cache = None;
    }

    fn clear_markdown_streams(&mut self) {
        self.assistant_markdown_stream = None;
        self.reasoning_markdown_stream = None;
    }

    fn clear_markdown_stream_for(&mut self, kind: LogKind, index: usize) {
        match kind {
            LogKind::Assistant => {
                if self
                    .assistant_markdown_stream
                    .as_ref()
                    .is_some_and(|state| state.index == index)
                {
                    self.assistant_markdown_stream = None;
                }
            }
            LogKind::Reasoning => {
                if self
                    .reasoning_markdown_stream
                    .as_ref()
                    .is_some_and(|state| state.index == index)
                {
                    self.reasoning_markdown_stream = None;
                }
            }
            _ => {}
        }
    }

    fn adjust_markdown_stream_indices_after_remove(&mut self, removed_index: usize) {
        if let Some(state) = self.assistant_markdown_stream.as_mut() {
            if state.index == removed_index {
                self.assistant_markdown_stream = None;
            } else if state.index > removed_index {
                state.index = state.index.saturating_sub(1);
            }
        }
        if let Some(state) = self.reasoning_markdown_stream.as_mut() {
            if state.index == removed_index {
                self.reasoning_markdown_stream = None;
            } else if state.index > removed_index {
                state.index = state.index.saturating_sub(1);
            }
        }
    }

    fn stream_markdown_delta(&mut self, kind: LogKind, index: usize, delta: &str) -> bool {
        let rebuilding = match kind {
            LogKind::Assistant => self.assistant_markdown_stream.as_ref(),
            LogKind::Reasoning => self.reasoning_markdown_stream.as_ref(),
            _ => return false,
        }
        .is_none_or(|state| {
            state.index != index
                || state.wrap_width
                    != markdown_stream_wrap_width(kind, self.transcript_viewport_width)
        });
        let source = if rebuilding {
            let Some(entry) = self.logs.get_mut(index) else {
                return false;
            };
            entry.markdown_cache = None;
            Some(entry.text.clone())
        } else {
            None
        };
        let Some(state) = self.ensure_markdown_stream_state(kind, index) else {
            return false;
        };
        if delta.is_empty() {
            return false;
        }
        let incoming = source.as_deref().unwrap_or(delta);
        state.collector.push_delta(incoming);
        let newly_completed = if incoming.contains('\n') {
            state.collector.commit_complete_lines()
        } else {
            Vec::new()
        };
        let preview = state.collector.pending_preview();
        let changed = !newly_completed.is_empty() || !preview.is_empty();
        if !newly_completed.is_empty() {
            self.append_stream_lines(kind, index, newly_completed);
        }
        let add_prefix = self
            .logs
            .get(index)
            .and_then(|entry| entry.markdown_cache.as_ref())
            .is_none_or(|cache| cache.lines.is_empty());
        let preview = style_markdown_lines(kind, preview, add_prefix);
        if let Some(state) = self.ensure_markdown_stream_state(kind, index) {
            state.preview_lines = preview;
        }
        changed
    }

    fn ensure_markdown_stream_state(
        &mut self,
        kind: LogKind,
        index: usize,
    ) -> Option<&mut StreamedMarkdownState> {
        let wrap_width = markdown_stream_wrap_width(kind, self.transcript_viewport_width);
        match kind {
            LogKind::Assistant => {
                let needs_reset = self
                    .assistant_markdown_stream
                    .as_ref()
                    .is_none_or(|state| state.index != index || state.wrap_width != wrap_width);
                if needs_reset {
                    self.assistant_markdown_stream = Some(StreamedMarkdownState {
                        index,
                        wrap_width,
                        collector: super::markdown_stream::MarkdownStreamCollector::new(Some(
                            wrap_width,
                        )),
                        preview_lines: Vec::new(),
                    });
                }
                self.assistant_markdown_stream.as_mut()
            }
            LogKind::Reasoning => {
                let needs_reset = self
                    .reasoning_markdown_stream
                    .as_ref()
                    .is_none_or(|state| state.index != index || state.wrap_width != wrap_width);
                if needs_reset {
                    self.reasoning_markdown_stream = Some(StreamedMarkdownState {
                        index,
                        wrap_width,
                        collector: super::markdown_stream::MarkdownStreamCollector::new(Some(
                            wrap_width,
                        )),
                        preview_lines: Vec::new(),
                    });
                }
                self.reasoning_markdown_stream.as_mut()
            }
            _ => None,
        }
    }

    fn append_stream_lines(&mut self, kind: LogKind, index: usize, lines: Vec<Line<'static>>) {
        let Some(entry) = self.logs.get_mut(index) else {
            return;
        };
        let width = self.transcript_viewport_width.max(1);
        let cache = entry.markdown_cache.get_or_insert(MarkdownCache {
            width,
            lines: Vec::new(),
        });
        if cache.width != width {
            cache.width = width;
            cache.lines.clear();
        }
        let add_prefix = cache.lines.is_empty();
        let mut styled = style_markdown_lines(kind, lines, add_prefix);
        cache.lines.append(&mut styled);
    }

    fn finalize_markdown_stream_for(&mut self, kind: LogKind, index: usize) {
        match kind {
            LogKind::Assistant => {
                if let Some(mut state) = self.assistant_markdown_stream.take() {
                    if state.index == index {
                        let remaining = state.collector.finalize_and_drain();
                        if !remaining.is_empty() {
                            self.append_stream_lines(kind, index, remaining);
                        }
                    } else {
                        self.assistant_markdown_stream = Some(state);
                    }
                }
            }
            LogKind::Reasoning => {
                if let Some(mut state) = self.reasoning_markdown_stream.take() {
                    if state.index == index {
                        let remaining = state.collector.finalize_and_drain();
                        if !remaining.is_empty() {
                            self.append_stream_lines(kind, index, remaining);
                        }
                    } else {
                        self.reasoning_markdown_stream = Some(state);
                    }
                }
            }
            _ => {}
        }
    }

    fn finalize_all_markdown_streams(&mut self) {
        if let Some(mut state) = self.assistant_markdown_stream.take() {
            let index = state.index;
            let remaining = state.collector.finalize_and_drain();
            if !remaining.is_empty() {
                self.append_stream_lines(LogKind::Assistant, index, remaining);
            }
        }
        if let Some(mut state) = self.reasoning_markdown_stream.take() {
            let index = state.index;
            let remaining = state.collector.finalize_and_drain();
            if !remaining.is_empty() {
                self.append_stream_lines(LogKind::Reasoning, index, remaining);
            }
        }
    }

    fn mouse_in_region(&self, mouse: &MouseEvent, region: Rect) -> bool {
        if region.width == 0 || region.height == 0 {
            return false;
        }
        let max_x = region.x.saturating_add(region.width);
        let max_y = region.y.saturating_add(region.height);
        mouse.column >= region.x
            && mouse.column < max_x
            && mouse.row >= region.y
            && mouse.row < max_y
    }

    /// Whether the pointer is on the transcript's rows, whatever the column. The margin
    /// either side of the text is the same reading surface, so a drag that starts there
    /// selects the line it is level with instead of falling through to nothing; the
    /// column is clamped into the text area where a point is taken.
    fn mouse_on_transcript_band(&self, mouse: &MouseEvent) -> bool {
        let area = self.transcript_mouse_region;
        if area.width == 0 || area.height == 0 {
            return false;
        }
        let bottom = area.y.saturating_add(area.height);
        mouse.row >= area.y && mouse.row < bottom
    }

    fn set_mouse_mode(&mut self, mode: MouseMode) {
        if self.mouse_mode == mode && !self.mouse_capture_refused {
            return;
        }
        self.mouse_mode = mode;
        // An explicit switch is also an explicit retry: a console may have
        // refused capture once and accept it after the user changes terminals.
        self.mouse_capture_refused = false;
        self.wheel.reset();
        let notice = match mode {
            MouseMode::Capture => {
                "mouse mode: capture (drag to select text, click details or place the cursor; the wheel scrolls the transcript)"
            }
            MouseMode::Native => {
                "mouse mode: native (the terminal keeps its own selection, copy and scrollback wheel)"
            }
        };
        self.push_log(LogKind::Info, notice.to_string());
    }

    fn toggle_mouse_mode(&mut self) {
        let next = match self.mouse_mode {
            MouseMode::Capture => MouseMode::Native,
            MouseMode::Native => MouseMode::Capture,
        };
        self.set_mouse_mode(next);
    }

    /// A console that refused the pointer: stay usable by handing it back for good and
    /// say once why the clicks are gone.
    pub fn give_up_mouse_capture(&mut self, reason: String) {
        // Mark the refusal even when the default mode is already native: an
        // overlay that asks for capture would otherwise retry on every open.
        self.mouse_capture_refused = true;
        self.mouse_mode = MouseMode::Native;
        self.wheel.reset();
        let hint = crate::locale::tr(
            self.display_language.as_str(),
            "终端不接受鼠标捕获，滚轮与选择交回终端原生滚动",
            "the terminal refused mouse capture; the wheel and selection are the console's own again",
        );
        self.push_log(LogKind::Info, format!("{hint}: {reason}"));
    }

    fn set_focus_area(&mut self, focus: FocusArea) {
        if self.focus_area == focus {
            return;
        }
        if focus == FocusArea::Input && self.transcript_search_is_editing() {
            self.cancel_transcript_search();
        }
        self.focus_area = focus;
        match self.focus_area {
            FocusArea::Input => {
                self.push_log(LogKind::Info, "focus switched to input".to_string());
            }
            FocusArea::Transcript => {
                if self.transcript_selected.is_none() && !self.logs.is_empty() {
                    self.transcript_selected = Some(self.logs.len().saturating_sub(1));
                }
                self.push_log(
                    LogKind::Info,
                    "focus switched to output (arrows now select transcript)".to_string(),
                );
            }
        }
    }

    fn toggle_focus_area(&mut self) {
        let next = if self.focus_area == FocusArea::Input {
            FocusArea::Transcript
        } else {
            FocusArea::Input
        };
        self.set_focus_area(next);
    }

    fn has_resume_picker(&self) -> bool {
        self.resume_picker.is_some()
    }

    /// The resume picker lists this workspace by default: threads belong to the
    /// folder they were started in, and codex filters its picker the same way.
    /// `all_workspaces` is the explicit escape hatch (`/resume --all`).
    async fn open_resume_picker(&mut self, all_workspaces: bool) -> Result<()> {
        let workspace = if all_workspaces {
            None
        } else {
            Some(self.runtime.workspace_id())
        };
        let sessions = crate::list_recent_sessions_in(&self.runtime, 40, None, workspace).await?;
        if sessions.is_empty() {
            if all_workspaces {
                self.push_log(LogKind::Info, "no historical sessions found".to_string());
                self.push_log(
                    LogKind::Info,
                    "tip: send a few messages first, then /resume to switch".to_string(),
                );
            } else {
                self.push_log(
                    LogKind::Info,
                    crate::locale::tr(
                        self.display_language.as_str(),
                        "当前工作区没有历史线程",
                        "no thread recorded in this workspace",
                    )
                    .to_string(),
                );
                self.push_log(
                    LogKind::Info,
                    crate::locale::tr(
                        self.display_language.as_str(),
                        "用 /resume --all 查看所有工作区的线程",
                        "use /resume --all to list every workspace",
                    )
                    .to_string(),
                );
            }
            return Ok(());
        }
        let selected = sessions
            .iter()
            .position(|session| session.session_id == self.session_id)
            .unwrap_or(0);
        self.shortcuts_visible = false;
        self.resume_picker = Some(ResumePickerState {
            sessions,
            selected,
            all_workspaces,
        });
        Ok(())
    }

    async fn open_command_center(&mut self) -> Result<()> {
        let sessions = crate::list_recent_sessions(&self.runtime, 120).await?;
        if sessions.is_empty() {
            self.push_log(
                LogKind::Info,
                crate::locale::tr(
                    self.display_language.as_str(),
                    "没有可显示的任务",
                    "no tasks to show",
                )
                .to_string(),
            );
            return Ok(());
        }
        self.shortcuts_visible = false;
        self.resume_picker = None;
        self.command_center = Some(CommandCenterState::new(sessions, self.session_id.as_str()));
        self.refresh_command_center_statuses();
        Ok(())
    }

    async fn refresh_command_center(&mut self) -> Result<()> {
        let Some(previous) = self.command_center.take() else {
            return self.open_command_center().await;
        };
        let selected_session_id = previous.selected_session_id();
        let search = previous.search.trim().to_string();
        // Keyword search runs at the catalog service level so matches beyond
        // the first store page are reachable; an empty term lists normally.
        let sessions = if search.is_empty() {
            crate::list_recent_sessions(&self.runtime, 120).await?
        } else {
            crate::list_recent_sessions_searched(&self.runtime, 100, Some(&search)).await?
        };
        let mut refreshed = CommandCenterState::new(sessions, self.session_id.as_str());
        refreshed.filter = previous.filter;
        refreshed.search = previous.search;
        refreshed.searching = previous.searching;
        refreshed.help = previous.help;
        refreshed.group = previous.group;
        if let Some(selected_session_id) = selected_session_id {
            if let Some(index) = refreshed
                .sessions
                .iter()
                .position(|item| item.session_id == selected_session_id)
            {
                refreshed.selected = index;
            }
        }
        refreshed.reconcile_selection();
        self.command_center = Some(refreshed);
        Ok(())
    }

    fn close_command_center(&mut self) {
        self.command_center = None;
    }

    async fn handle_command_center_key(&mut self, key: KeyEvent) -> Result<()> {
        self.refresh_command_center_statuses();
        if matches!(key.code, KeyCode::Char('r') | KeyCode::Char('R'))
            && self
                .command_center
                .as_ref()
                .is_some_and(|center| !center.help && !center.searching)
        {
            return self.refresh_command_center().await;
        }
        let Some(center) = self.command_center.as_mut() else {
            return Ok(());
        };
        if center.help {
            if matches!(key.code, KeyCode::Esc | KeyCode::Char('?')) {
                center.help = false;
            }
            return Ok(());
        }
        if center.searching {
            match key.code {
                KeyCode::Esc => {
                    center.searching = false;
                    center.search.clear();
                }
                // Confirming the search queries the catalog service; typing
                // keeps filtering the already-loaded bounded page locally.
                KeyCode::Enter => {
                    center.searching = false;
                    return self.refresh_command_center().await;
                }
                KeyCode::Backspace => {
                    center.search.pop();
                    center.reconcile_selection();
                }
                KeyCode::Char(ch)
                    if key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT =>
                {
                    center.search.push(ch);
                    center.reconcile_selection();
                }
                _ => {}
            }
            return Ok(());
        }
        match key.code {
            KeyCode::Esc | KeyCode::Left | KeyCode::Char('h') => self.close_command_center(),
            KeyCode::Up => center.move_selection(-1),
            KeyCode::Down => center.move_selection(1),
            KeyCode::PageUp => center.move_selection(-8),
            KeyCode::PageDown => center.move_selection(8),
            KeyCode::Home => {
                center.selected = center.visible_indices().first().copied().unwrap_or(0)
            }
            KeyCode::End => center.selected = center.visible_indices().last().copied().unwrap_or(0),
            KeyCode::Tab => {
                center.filter = center
                    .filter
                    .next(key.modifiers.contains(KeyModifiers::SHIFT));
                center.reconcile_selection();
            }
            // codex's list context: `k`/`j` and their Ctrl forms move the
            // selection, Ctrl+P/Ctrl+N and Ctrl+B/Ctrl+F page it, F3 and `/`
            // both start a search.
            KeyCode::Char('k') if key.modifiers.is_empty() => center.move_selection(-1),
            KeyCode::Char('j') if key.modifiers.is_empty() => center.move_selection(1),
            KeyCode::Char('p') | KeyCode::Char('k') if key.modifiers == KeyModifiers::CONTROL => {
                center.move_selection(-8)
            }
            KeyCode::Char('n') | KeyCode::Char('j') if key.modifiers == KeyModifiers::CONTROL => {
                center.move_selection(8)
            }
            KeyCode::Char('b') if key.modifiers == KeyModifiers::CONTROL => {
                center.move_selection(-8)
            }
            KeyCode::Char('f') if key.modifiers == KeyModifiers::CONTROL => {
                center.move_selection(8)
            }
            KeyCode::F(3) => center.searching = true,
            KeyCode::Char('/') => center.searching = true,
            KeyCode::Char('g') | KeyCode::Char('G') => {
                center.group = center.group.next();
                center.reconcile_selection();
            }
            KeyCode::Char('?') => center.help = true,
            KeyCode::Char('t') => {
                if let Some(target) = center.selected_session_id() {
                    self.open_trajectory_view(Some(target)).await?;
                }
            }
            KeyCode::Enter => {
                if let Some(target) = center.selected_session_id() {
                    self.close_command_center();
                    self.resume_to_session(target.as_str()).await?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn close_resume_picker(&mut self) {
        self.resume_picker = None;
    }

    fn move_resume_picker_selection(&mut self, step: isize) {
        let Some(picker) = self.resume_picker.as_mut() else {
            return;
        };
        if picker.sessions.is_empty() {
            picker.selected = 0;
            return;
        }
        let max_index = picker.sessions.len().saturating_sub(1);
        let next = if step < 0 {
            picker.selected.saturating_sub(step.unsigned_abs())
        } else {
            picker.selected.saturating_add(step as usize).min(max_index)
        };
        picker.selected = next;
    }

    fn selected_resume_session_id(&self) -> Option<String> {
        let picker = self.resume_picker.as_ref()?;
        picker
            .sessions
            .get(picker.selected)
            .map(|session| session.session_id.clone())
    }

    pub fn input_view(&mut self, viewport_width: u16, viewport_height: u16) -> InputView {
        self.sync_large_paste_placeholders();
        self.sync_attachment_placeholders();
        self.clamp_input_cursor_outside_attachment_placeholder();
        let width = viewport_width.max(1) as usize;
        let height = viewport_height.max(1) as usize;
        let lines = build_wrapped_input_lines(&self.input, width);

        let cursor = self.input_cursor.min(self.input.len());
        let (cursor_row, cursor_col) = normalize_wrapped_cursor_position(
            cursor_visual_position(&self.input, &lines, cursor),
            width,
        );

        let visual_line_count = lines.len().max(cursor_row.saturating_add(1));
        // A manual top row — the wheel, or a drag that ran off the band's edge — is eaten
        // before anything else, and the hit map below is recorded against it. The drag hit
        // test resolves a pointer against this same top row between frames, so the frame and
        // the gesture cannot disagree by a row, which is what makes an edge drag advance one
        // row at a time instead of sticking or jumping two.
        let start_line = match self.input_scroll {
            Some(offset) => offset.min(lines.len().saturating_sub(height)),
            None => {
                let mut start_line = visual_line_count.saturating_sub(height);
                if cursor_row < start_line {
                    start_line = cursor_row;
                }
                if cursor_row >= start_line.saturating_add(height) {
                    start_line = cursor_row.saturating_sub(height.saturating_sub(1));
                }
                start_line
            }
        };

        let end_line = (start_line + height).min(visual_line_count);
        let mut display_lines = Vec::with_capacity(end_line.saturating_sub(start_line));
        for line_index in start_line..end_line {
            if let Some(line) = lines.get(line_index) {
                display_lines.push(self.draft_row_for_view(*line));
            } else {
                display_lines.push(Line::from(String::new()));
            }
        }

        // The pointer answers against this exact wrap and scroll.
        self.input_hit_start = start_line;
        self.input_hit_lines = lines;

        let cursor_y = cursor_row.saturating_sub(start_line) as u16;
        let cursor_x = cursor_col as u16;
        InputView {
            lines: display_lines,
            cursor_x,
            cursor_y,
        }
    }

    pub(crate) fn composer_height(&mut self, width: u16, height: u16) -> u16 {
        // The rows have to be counted against the width the frame will actually paint
        // with, so both sides ask the composer for that one number.
        let text_width = usize::from(crate::tui::ui::composer::composer_text_width(width));
        let rows = wrapped_input_visual_rows(&self.input, self.input_cursor, text_width).max(1);
        // The reading control, a copy result and the search query paint in the layout's
        // own gap row, never inside this band: the band keeps one height whether the row
        // above it says something or nothing, so the transcript below the reader never
        // shifts by a row when a hint appears.
        let notices = usize::from(self.warning_notice(self.is_zh_language(), width).is_some())
            + usize::from(self.cloud_error_notice().is_some());
        (rows.min(8) + notices + 3).min(usize::from(height.saturating_sub(2).max(1))) as u16
    }

    pub fn transcript_render_window(&mut self, viewport_height: u16) -> TranscriptRenderWindow {
        let width = usize::from(self.transcript_viewport_width.max(1));
        let mut line_counts = Vec::with_capacity(self.logs.len());
        for index in 0..self.logs.len() {
            line_counts.push(self.entry_visual_line_count(index, width));
        }
        let window = compute_transcript_window_spec(
            line_counts.as_slice(),
            viewport_height,
            self.transcript_offset_from_bottom,
        );
        let entries = (window.start_entry..window.end_entry_exclusive)
            .map(|index| TranscriptRenderEntry {
                global_index: index,
            })
            .collect::<Vec<_>>();
        let window_line_counts =
            line_counts[window.start_entry..window.end_entry_exclusive].to_vec();

        TranscriptRenderWindow {
            entries,
            window_line_counts,
            local_scroll: window.local_scroll,
            total_lines: window.total_lines,
        }
    }

    pub fn transcript_rendered_view(
        &mut self,
        viewport_width: u16,
        viewport_height: u16,
        is_zh: bool,
    ) -> TranscriptRenderedView {
        let width = viewport_width.max(1);
        let height = viewport_height.max(1);
        self.set_transcript_viewport(width, height);

        let selected_transcript = self.selected_transcript_index();
        let reveal_frame = crate::empty_state_animation::reveal_frame();
        if let Some(cache) = self.transcript_render_cache.as_ref().filter(|cache| {
            cache.width == width
                && cache.height == height
                && cache.revision == self.transcript_render_revision
                && cache.selected == selected_transcript
                && cache.offset_from_bottom == self.transcript_offset_from_bottom
                && cache.log_entries == self.logs.len()
                && cache.raw_output == self.raw_output
                && cache.reveal_frame == reveal_frame
        }) {
            return TranscriptRenderedView {
                lines: Arc::clone(&cache.projected),
                local_scroll: cache.local_scroll,
            };
        }

        let mut render_window = self.transcript_render_window(height);
        let transcript_total_lines = render_window.total_lines;
        let transcript_scroll = render_window.local_scroll;
        // The gap's unread count rides the total this frame already had to know, so a
        // reader away from the tail learns how many rows the tail gained without a second
        // pass over the transcript.
        self.note_tail_activity(transcript_total_lines, width);
        // Alt+R drops the card styling and the markdown spans so a terminal
        // selection copies plain text; codex calls this raw scrollback mode.
        let raw_output = self.raw_output;
        let mut transcript_lines = Vec::new();
        render_window.window_line_counts.clear();
        for entry in &render_window.entries {
            let lines = if raw_output {
                raw_entry_lines(self.logs[entry.global_index].text.as_str())
            } else {
                self.render_entry_lines(
                    entry.global_index,
                    selected_transcript == Some(entry.global_index),
                    width,
                )
            };
            render_window.window_line_counts.push(lines.len());
            transcript_lines.extend(lines);
        }

        if transcript_lines.is_empty() {
            let placeholder = if is_zh {
                "还没有对话内容，输入提示词开始。"
            } else {
                "No conversation yet. Start by typing a prompt."
            };
            transcript_lines.push(Line::from(Span::styled(
                placeholder,
                super::theme::secondary_text(),
            )));
        }

        // Nothing below the last row the viewport can show is addressable, so the map
        // stops there instead of mirroring a long card's every row.
        let logical = Arc::new(transcript_lines);
        let next_hit = build_transcript_hit_map(
            logical.as_ref(),
            &render_window,
            self.logs.as_slice(),
            usize::from(transcript_scroll) + usize::from(height),
            usize::from(transcript_scroll),
            width,
        );
        // A mark is booked against the card and the line of it the reader picked, so a
        // rebuild that only moved the window keeps it: the mark goes when a card it names
        // has left the transcript, which is the one thing a row map cannot project back.
        if self.transcript_selection.is_some() && !self.transcript_selection_is_alive() {
            self.transcript_selection = None;
        }
        // The frame paints tab-projected text. Project once here rather than
        // once per frame: a drag used to re-expand every visible line on every
        // pointer event, on top of cloning the whole logical window.
        let projected = Arc::new(
            logical
                .iter()
                .map(crate::tui::text_tabs::expand_line)
                .collect::<Vec<_>>(),
        );
        self.transcript_hit = next_hit;
        self.set_transcript_rendered_lines(transcript_total_lines);
        self.transcript_render_cache = Some(TranscriptRenderCache {
            width,
            height,
            revision: self.transcript_render_revision,
            selected: selected_transcript,
            offset_from_bottom: self.transcript_offset_from_bottom,
            log_entries: self.logs.len(),
            raw_output,
            reveal_frame,
            lines: Arc::clone(&logical),
            projected: Arc::clone(&projected),
            local_scroll: transcript_scroll,
        });

        TranscriptRenderedView {
            lines: projected,
            local_scroll: transcript_scroll,
        }
    }

    /// Alt+R flips raw mode and invalidates the render cache, so the next frame
    /// redraws the transcript as plain text.
    fn toggle_raw_output(&mut self) {
        self.raw_output = !self.raw_output;
        self.invalidate_transcript_metrics();
        self.push_log(
            LogKind::Info,
            crate::locale::tr(
                self.display_language.as_str(),
                if self.raw_output {
                    "已开启原始输出：转录按纯文本渲染，便于复制"
                } else {
                    "已关闭原始输出：恢复卡片渲染"
                },
                if self.raw_output {
                    "raw output on: transcript renders as plain text for copy"
                } else {
                    "raw output off: back to card rendering"
                },
            ),
        );
    }

    // -------------------------------------------------------------- the composer gap
    //
    // One optional row between the transcript and the draft, shared by two signals in a
    // fixed order (codex `transcript_view/composer_gap.rs`): an unexpired copy result
    // first, then the return-to-latest control, then nothing at all. The band exists only
    // while it has content, so an idle composer never pays a row for it.

    /// Whether the tail's last row is on screen: the one state that makes a
    /// return-to-latest control meaningless.
    pub(crate) fn is_at_transcript_tail(&self) -> bool {
        self.transcript_offset_from_bottom == 0
    }

    /// Rows the tail gained since the reader left it. Updated from the line total a frame
    /// already computed, so it costs a subtraction, never a re-count of the transcript.
    fn note_tail_activity(&mut self, total_lines: usize, width: u16) {
        if self.is_at_transcript_tail() {
            self.unseen_tail_lines = 0;
        } else if let Some((baseline_width, baseline_total)) = self.tail_line_baseline {
            // A different width is a different wrap, not new content: re-anchor silently.
            if baseline_width == width {
                self.unseen_tail_lines = self
                    .unseen_tail_lines
                    .saturating_add(total_lines.saturating_sub(baseline_total));
            }
        }
        self.tail_line_baseline = Some((width, total_lines));
    }

    /// Whether a search editor owns the keyboard. codex hides the reading control while a
    /// transcript search is being edited: the row is the query's, and a control the reader
    /// cannot act on with the same keys would only compete with it for their attention.
    fn gap_search_editing(&self) -> bool {
        self.transcript_search.editing && self.focus_area == FocusArea::Transcript
    }

    /// Everything that retires the control for one frame: the tail is already visible, the
    /// Ctrl+T view or a modal owns the screen, or a search editor owns the keyboard.
    ///
    /// A mark in either region is deliberately not on this list. A mark outlives the
    /// gesture that made it — it stays until the next click — so retiring the control
    /// behind it meant that after any click in the transcript the reader could scroll away
    /// from the tail and find no way back but `End`. The control's own row is a fixed row
    /// (see the layout's gap slot), so showing it beside a mark costs the transcript
    /// nothing and moves nothing.
    fn gap_control_hidden(&mut self) -> bool {
        self.is_at_transcript_tail()
            || self.transcript_view_open()
            || self.modal_surface_open()
            || self.gap_search_editing()
    }

    /// The reading control's text, shed word by word until one row fits, the way codex
    /// picks its label. `None` means the control is hidden or nothing fits at all.
    fn follow_control_line(&mut self, width: u16, is_zh: bool) -> Option<Line<'static>> {
        if width == 0 || self.gap_control_hidden() {
            return None;
        }
        let count = self.unseen_tail_lines.to_string();
        let ladder: &[(&str, &[(&str, &str)])] = if self.unseen_tail_lines > 0 {
            &[
                ("gap_follow_full", &[("count", count.as_str())]),
                ("gap_follow_count", &[("count", count.as_str())]),
                ("gap_follow_min", &[]),
            ]
        } else {
            &[("gap_follow_back", &[]), ("gap_follow_min", &[])]
        };
        ladder
            .iter()
            .map(|(key, args)| crate::locale::ui_text(is_zh, key, args))
            .find(|text| UnicodeWidthStr::width(text.as_str()) <= usize::from(width))
            .map(|text| Line::from(Span::styled(text, super::theme::accent_text())))
    }

    /// What the gap paints this frame: a live copy result, else the search editor's own row,
    /// else the reading control. Returns `None` when the band holds nothing, which is also
    /// when it must not exist.
    ///
    /// This is also where the scan advances: the band is asked exactly once per frame, after
    /// the transcript has settled its viewport width, so one bounded step here costs nothing
    /// extra and the count it shows is the count this frame actually collected.
    pub(crate) fn composer_gap_line(&mut self, width: u16, is_zh: bool) -> Option<Line<'static>> {
        let budget = self.transcript_search.frame_budget;
        self.advance_transcript_search(budget);
        let now = Instant::now();
        if self
            .copy_feedback
            .is_some_and(|feedback| feedback.expires_at.is_some_and(|expiry| expiry <= now))
        {
            self.copy_feedback = None;
        }
        if let Some(feedback) = self.copy_feedback {
            if feedback.failed {
                let text = crate::locale::ui_text(is_zh, "gap_copy_failed", &[]);
                if UnicodeWidthStr::width(text.as_str()) <= usize::from(width) {
                    return Some(Line::from(Span::styled(text, super::theme::warning_text())));
                }
            } else {
                let count = feedback.characters.to_string();
                let ladder: &[(&str, &[(&str, &str)])] = &[
                    ("gap_copied", &[("count", count.as_str())]),
                    ("gap_copied_short", &[("count", count.as_str())]),
                    ("gap_copied_min", &[]),
                ];
                if let Some(text) = ladder
                    .iter()
                    .map(|(key, args)| crate::locale::ui_text(is_zh, key, args))
                    .find(|text| UnicodeWidthStr::width(text.as_str()) <= usize::from(width))
                {
                    return Some(Line::from(Span::styled(text, super::theme::accent_text())));
                }
            }
            // Even the shortest result does not fit: the band yields to what comes next.
        }
        if self.gap_search_editing() {
            return self.transcript_search_line(width, is_zh);
        }
        self.follow_control_line(width, is_zh)
    }

    /// The rectangle the control was painted into this frame. A hidden control writes an
    /// empty rect, and an empty rect answers `false` for every pointer, so a control the
    /// reader cannot see can never eat their click.
    pub(crate) fn set_gap_hit_area(&mut self, area: Rect) {
        self.gap_hit_area = area;
    }

    #[cfg(test)]
    pub(crate) fn gap_hit_area(&self) -> Rect {
        self.gap_hit_area
    }

    /// Whether the pointer sits on the gap control's own rectangle. While a search owns the
    /// row the band shows the query instead of a control, so nothing is hoverable: the row is
    /// the reader's status line, not a button.
    pub(crate) fn gap_hovered(&self, area: Rect) -> bool {
        !self.gap_search_editing()
            && self
                .gap_pointer
                .is_some_and(|point| !area.is_empty() && area.contains(point))
    }

    /// Leave the reading position and follow the tail again. This is the same boundary a
    /// `End` press and the wheel's last notch already reach, so the three cannot drift
    /// apart, and it deliberately does not select a card: coming back to the tail is a
    /// reading gesture, not a pick.
    pub(crate) fn return_to_latest(&mut self) {
        self.scroll_transcript_to_bottom();
        self.unseen_tail_lines = 0;
        self.request_redraw();
    }

    /// The gap's own pointer routing, answered before either region sees the event.
    /// `true` means the event belonged to the control. A search row is not a control: while
    /// the editor is up the band only reports, so a press there must not silently move the
    /// reader back to the tail.
    fn handle_gap_mouse(&mut self, mouse: &MouseEvent) -> bool {
        if self.modal_surface_open() || self.transcript_view_open() || self.gap_search_editing() {
            self.gap_pressed = false;
            return false;
        }
        let area = self.gap_hit_area;
        if area.is_empty() {
            self.gap_pressed = false;
            return false;
        }
        let point = Position::new(mouse.column, mouse.row);
        let inside = area.contains(point);
        let was_hovered = self
            .gap_pointer
            .is_some_and(|previous| area.contains(previous));
        self.gap_pointer = Some(point);
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) if inside => {
                self.gap_pressed = true;
                self.request_redraw();
                true
            }
            MouseEventKind::Up(MouseButton::Left) if self.gap_pressed => {
                self.gap_pressed = false;
                if inside {
                    self.return_to_latest();
                }
                self.request_redraw();
                true
            }
            MouseEventKind::Moved if inside != was_hovered => {
                self.request_redraw();
                false
            }
            _ => false,
        }
    }

    /// Show a copy result in the gap for a moment. Only the character count is kept, so a
    /// long copy never pins its text in the app state.
    fn show_copy_feedback(&mut self, characters: usize) {
        self.copy_feedback = Some(CopyFeedback {
            characters,
            failed: false,
            expires_at: Some(Instant::now() + COPY_FEEDBACK_TTL),
        });
    }

    fn show_copy_failure(&mut self) {
        self.copy_feedback = Some(CopyFeedback {
            characters: 0,
            failed: true,
            expires_at: Some(Instant::now() + COPY_FEEDBACK_TTL),
        });
    }

    fn scroll_transcript_up(&mut self, lines: u16) {
        let max_scroll =
            self.max_transcript_scroll(usize::from(self.transcript_viewport_height.max(1)));
        let current = self.transcript_offset_from_bottom.min(max_scroll);
        self.transcript_offset_from_bottom =
            current.saturating_add(usize::from(lines)).min(max_scroll);
    }

    fn scroll_transcript_down(&mut self, lines: u16) {
        let max_scroll =
            self.max_transcript_scroll(usize::from(self.transcript_viewport_height.max(1)));
        let current = self.transcript_offset_from_bottom.min(max_scroll);
        self.transcript_offset_from_bottom = current.saturating_sub(usize::from(lines));
    }

    fn scroll_transcript_to_top(&mut self) {
        self.transcript_offset_from_bottom =
            self.max_transcript_scroll(usize::from(self.transcript_viewport_height.max(1)));
    }

    fn scroll_transcript_to_bottom(&mut self) {
        self.transcript_offset_from_bottom = 0;
    }

    /// Whether the arrows belong to the transcript this keystroke. They do once the
    /// reader is away from the tail and no history recall is in flight. A draft stays
    /// untouched; multiline drafts get the arrow first only while their caret can move.
    fn transcript_arrows_scroll(&self) -> bool {
        self.history_cursor.is_none() && !self.is_at_transcript_tail()
    }

    fn max_transcript_scroll(&mut self, viewport_height: usize) -> usize {
        let viewport = viewport_height.max(1);
        self.total_transcript_lines().saturating_sub(viewport)
    }

    fn move_transcript_selection(&mut self, step: isize) {
        if self.logs.is_empty() {
            self.transcript_selected = None;
            return;
        }
        let max_index = self.logs.len().saturating_sub(1);
        let current = self.transcript_selected.unwrap_or(max_index).min(max_index);
        let next = if step < 0 {
            current.saturating_sub(step.unsigned_abs())
        } else {
            current.saturating_add(step as usize).min(max_index)
        };
        self.transcript_selected = Some(next);
        self.ensure_transcript_selection_visible(next);
    }

    fn select_transcript_boundary(&mut self, to_top: bool) {
        if self.logs.is_empty() {
            self.transcript_selected = None;
            return;
        }
        let index = if to_top {
            0
        } else {
            self.logs.len().saturating_sub(1)
        };
        self.transcript_selected = Some(index);
        self.ensure_transcript_selection_visible(index);
    }

    fn ensure_transcript_selection_visible(&mut self, selected_index: usize) {
        let viewport = usize::from(self.transcript_viewport_height.max(1));
        let max_scroll = self.max_transcript_scroll(viewport);
        let current_scroll =
            max_scroll.saturating_sub(self.transcript_offset_from_bottom.min(max_scroll));

        let width = usize::from(self.transcript_viewport_width.max(1));
        let mut start_line = 0usize;
        for index in 0..self.logs.len() {
            let line_count = self.entry_visual_line_count(index, width).max(1);
            let end_line = start_line.saturating_add(line_count.saturating_sub(1));
            if index == selected_index {
                let mut target_scroll = current_scroll;
                if start_line < current_scroll {
                    target_scroll = start_line;
                } else {
                    let viewport_end = current_scroll.saturating_add(viewport.saturating_sub(1));
                    if end_line > viewport_end {
                        target_scroll = end_line.saturating_sub(viewport.saturating_sub(1));
                    }
                }
                let clamped = target_scroll.min(max_scroll);
                self.transcript_offset_from_bottom = max_scroll.saturating_sub(clamped);
                return;
            }
            start_line = end_line.saturating_add(1);
        }
    }

    fn total_transcript_lines(&mut self) -> usize {
        if self.transcript_rendered_lines > 0 {
            return self.transcript_rendered_lines;
        }

        let width = usize::from(self.transcript_viewport_width.max(1));
        let mut total = 0usize;
        for index in 0..self.logs.len() {
            total = total.saturating_add(self.entry_visual_line_count(index, width));
        }
        total
    }

    /// A card is fully open when the reader pressed Enter on it, when the transcript search
    /// opened it to show a hit inside it, and always inside the Ctrl+T view. Metrics and
    /// rendering must agree, so both ask this one question — and the search's share of the
    /// answer stays in its own ledger, never in the reader's.
    fn card_is_expanded(&self, index: usize) -> bool {
        self.transcript_view_open()
            || self
                .logs
                .get(index)
                .is_some_and(|entry| self.card_id_is_expanded(entry.cell_id))
    }

    /// The union the rest of the transcript reads: opened by the reader, or opened by the
    /// search for as long as the search lasts.
    pub(super) fn card_id_is_expanded(&self, cell_id: u64) -> bool {
        self.expanded_cards.contains(&cell_id) || self.search_expanded_cards.contains(&cell_id)
    }

    /// Whether the search's own ledger holds this card.
    pub(super) fn card_is_expanded_by_search(&self, cell_id: u64) -> bool {
        self.search_expanded_cards.contains(&cell_id)
    }

    /// A cheap identity for what a card's row count depends on: its own text and the
    /// summary its card writes. Both change whenever the card is rebuilt, so a count
    /// measured before a tool result settled cannot outlive it.
    fn entry_row_stamp(&self, index: usize) -> u64 {
        let Some(entry) = self.logs.get(index) else {
            return 0;
        };
        let mut hash: u64 = entry.text.len() as u64;
        // Both ends and the length: a rewrite that changes what the card says changes one
        // of them, and the walk stays O(1) per card however long the card is.
        let bytes = entry.text.as_bytes();
        for byte in bytes.iter().take(96).chain(bytes.iter().rev().take(96)) {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        let mut mix = |bytes: &[u8]| {
            for byte in bytes {
                hash ^= u64::from(*byte);
                hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
            }
        };
        if let Some(special) = entry.special.as_ref() {
            mix(special.summary_text().as_bytes());
        }
        hash
    }

    /// How many rows a card takes. The ledger answers for a card that has settled, and the
    /// measurement below answers for one that can still move: a card is volatile exactly
    /// while it is streaming text or waiting on a tool result, and only then is its count
    /// allowed to change under the same key.
    fn entry_visual_line_count(&mut self, index: usize, width: usize) -> usize {
        let Some(kind) = self.logs.get(index).map(|entry| entry.kind) else {
            return 1;
        };
        let volatile = self.entry_is_streaming(kind, index)
            || self
                .logs
                .get(index)
                .and_then(|entry| entry.special.as_ref())
                .is_some_and(SpecialLogEntry::is_pending);
        let width_key = width.min(u16::MAX as usize) as u16;
        let expanded = self.card_is_expanded(index);
        let stamp = self.entry_row_stamp(index);
        self.transcript_rows.sync(self.logs.len());
        if !volatile {
            if let Some(rows) =
                self.transcript_rows
                    .get(index, width_key, self.raw_output, expanded, stamp)
            {
                return rows;
            }
        }
        let rows = self.measure_entry_rows(index, width);
        if !volatile {
            self.transcript_rows
                .put(index, width_key, self.raw_output, expanded, stamp, rows);
        }
        rows
    }

    /// How many lines an entry takes in the window, measured the way the frame renders it.
    /// Raw scrollback (`Alt+R`) drops the card styling and the blank separator row, so it
    /// counts the entry text alone: metrics, the row map and the selection identity all
    /// key on this number, and a second line budget here would mis-point every card after
    /// the first.
    fn measure_entry_rows(&mut self, index: usize, width: usize) -> usize {
        let Some(kind) = self.logs.get(index).map(|entry| entry.kind) else {
            return 1;
        };
        if self.raw_output {
            return raw_entry_lines(self.logs[index].text.as_str()).len();
        }
        let expanded = self.card_is_expanded(index);
        let streaming = self.entry_is_streaming(kind, index);
        let preview_rows = self.markdown_stream_preview(kind, index).len();
        let Some(entry) = self.logs.get_mut(index) else {
            return 1;
        };
        if let Some(special) = entry.special.as_ref() {
            return special.line_count(width.min(u16::MAX as usize) as u16, expanded)
                + transcript_entry_spacing_before(index);
        }
        if matches!(kind, LogKind::Assistant | LogKind::Reasoning) {
            let rows = if streaming {
                (entry
                    .markdown_cache
                    .as_ref()
                    .map(|cache| cache.lines.len())
                    .unwrap_or(0)
                    + preview_rows)
                    .max(1)
            } else {
                ensure_markdown_cache(entry, width as u16);
                entry
                    .markdown_cache
                    .as_ref()
                    .map(|cache| cache.lines.len())
                    .unwrap_or(1)
                    .max(1)
            };
            let rows = if kind == LogKind::Reasoning && !streaming {
                reasoning_folded_rows(rows, expanded)
            } else {
                rows
            };
            return rows + transcript_entry_spacing_before(index);
        }
        render_plain_lines(
            entry.kind,
            entry.text.as_str(),
            log_base_style(entry.kind),
            width as u16,
        )
        .len()
            + transcript_entry_spacing_before(index)
    }

    pub fn render_entry_lines(
        &mut self,
        index: usize,
        selected: bool,
        width: u16,
    ) -> Vec<Line<'static>> {
        let Some(kind) = self.logs.get(index).map(|entry| entry.kind) else {
            return Vec::new();
        };
        let expanded = self.card_is_expanded(index);
        let streaming = self.entry_is_streaming(kind, index);
        let stream_preview = self.markdown_stream_preview(kind, index).to_vec();
        let fold_is_zh = self.is_zh_language();
        let Some(entry) = self.logs.get_mut(index) else {
            return Vec::new();
        };
        let base_style = log_base_style(entry.kind);
        if let Some(special) = entry.special.as_ref() {
            let mut lines = special.render_lines_for_width(width, expanded);
            if selected {
                let selected_style = super::theme::transcript_selection(base_style);
                for line in &mut lines {
                    line.style = selected_style.patch(line.style);
                }
            }
            if index > 0 {
                lines.insert(0, Line::from(String::new()));
            }
            return lines;
        }
        let mut lines = if matches!(entry.kind, LogKind::Assistant | LogKind::Reasoning) {
            if streaming {
                entry
                    .markdown_cache
                    .as_ref()
                    .map(|cache| cache.lines.clone())
                    .unwrap_or_else(|| {
                        if stream_preview.is_empty() {
                            vec![Line::from(Span::styled(
                                log_prefix(entry.kind).to_string(),
                                super::theme::log_prefix_style(entry.kind),
                            ))]
                        } else {
                            Vec::new()
                        }
                    })
            } else {
                ensure_markdown_cache(entry, width);
                entry
                    .markdown_cache
                    .as_ref()
                    .map(|cache| cache.lines.clone())
                    .unwrap_or_else(|| {
                        render_plain_lines(entry.kind, entry.text.as_str(), base_style, width)
                    })
            }
        } else {
            render_plain_lines(entry.kind, entry.text.as_str(), base_style, width)
        };
        lines.extend(stream_preview);

        // Codex keeps thinking visible as a dim, italic margin note rather than a
        // second voice in the transcript. The status marker is not prose and stays upright.
        if entry.kind == LogKind::Reasoning {
            for line in &mut lines {
                for span in &mut line.spans {
                    span.style = span
                        .style
                        .add_modifier(ratatui::style::Modifier::DIM)
                        .add_modifier(ratatui::style::Modifier::ITALIC);
                }
            }
            if let Some(marker) = lines
                .first_mut()
                .and_then(|line| line.spans.first_mut())
                .filter(|span| span.content == log_prefix(entry.kind))
            {
                marker.style = marker
                    .style
                    .remove_modifier(ratatui::style::Modifier::ITALIC);
            }
        }

        // A finished thinking block is background noise in the transcript: keep its head,
        // let Enter open the rest, and never fold a block that is still arriving.
        if entry.kind == LogKind::Reasoning && !streaming {
            // A folded thinking block already carries its own `⋮ +N lines` and
            // `+ Show thinking` pair; only the open card needs the generic closer.
            if expanded {
                let fold =
                    (lines.len() > REASONING_FOLD_LINES).then_some(patch_log::Disclosure::Generic);
                if let Some(line) = patch_log::disclosure_line(true, fold, width, fold_is_zh) {
                    lines.push(line);
                }
            } else {
                fold_reasoning_lines(&mut lines, fold_is_zh);
            }
        }

        if selected {
            let selected_style = super::theme::transcript_selection(base_style);
            for line in &mut lines {
                line.style = selected_style.patch(line.style);
            }
        }

        if index > 0 {
            lines.insert(0, Line::from(String::new()));
        }

        lines
    }

    fn entry_is_streaming(&self, kind: LogKind, index: usize) -> bool {
        match kind {
            LogKind::Assistant => self
                .assistant_markdown_stream
                .as_ref()
                .is_some_and(|state| state.index == index),
            LogKind::Reasoning => self
                .reasoning_markdown_stream
                .as_ref()
                .is_some_and(|state| state.index == index),
            _ => false,
        }
    }

    fn markdown_stream_preview(&self, kind: LogKind, index: usize) -> &[Line<'static>] {
        let state = match kind {
            LogKind::Assistant => self.assistant_markdown_stream.as_ref(),
            LogKind::Reasoning => self.reasoning_markdown_stream.as_ref(),
            _ => None,
        };
        state
            .filter(|state| state.index == index)
            .map(|state| state.preview_lines.as_slice())
            .unwrap_or_default()
    }

    pub fn popup_view(&mut self) -> PopupView {
        let lines = self.popup_lines_full();
        self.sync_popup_selection(lines.len());
        if lines.is_empty() {
            return PopupView {
                lines: Vec::new(),
                selected_index: None,
            };
        }
        let selected = self.popup_selected_index.min(lines.len().saturating_sub(1));
        let (start, end) = Self::popup_window_bounds(lines.len(), selected);
        PopupView {
            lines: lines[start..end].to_vec(),
            selected_index: Some(selected.saturating_sub(start)),
        }
    }

    fn popup_lines_full(&self) -> Vec<PopupRow> {
        let trimmed = self.input.trim_start();
        if trimmed.starts_with('/') {
            let body = trimmed.trim_start_matches('/');
            return slash_command::suggestions_with_language(
                body,
                POPUP_MAX_CANDIDATES,
                self.display_language.as_str(),
            )
            .into_iter()
            .map(|entry| PopupRow {
                label: entry.label,
                detail: entry.detail,
            })
            .collect();
        }

        let cursor = self.input_cursor.min(self.input.len());
        let head = &self.input[..cursor];
        let token_start = head
            .rfind(char::is_whitespace)
            .map(|index| index.saturating_add(1))
            .unwrap_or(0);
        let token = &head[token_start..];
        if let Some(query) = token.strip_prefix('@') {
            return self.mention_popup_rows(query, POPUP_MAX_CANDIDATES);
        }
        if let Some(query) = token.strip_prefix('$') {
            return self.app_popup_rows(query, POPUP_MAX_CANDIDATES);
        }
        if let Some(query) = token.strip_prefix('#') {
            return self.skill_popup_rows(query, POPUP_MAX_CANDIDATES);
        }

        Vec::new()
    }

    fn popup_signature(&self) -> String {
        let trimmed = self.input.trim_start();
        if trimmed.starts_with('/') {
            return format!("/{}", trimmed.trim_start_matches('/').trim());
        }

        let cursor = self.input_cursor.min(self.input.len());
        let head = &self.input[..cursor];
        let token_start = head
            .rfind(char::is_whitespace)
            .map(|index| index.saturating_add(1))
            .unwrap_or(0);
        let token = &head[token_start..];
        if token.starts_with('@') || token.starts_with('$') || token.starts_with('#') {
            return token.trim().to_string();
        }
        String::new()
    }

    fn sync_popup_selection(&mut self, popup_len: usize) {
        let signature = self.popup_signature();
        if self.popup_signature != signature {
            self.popup_signature = signature;
            self.popup_selected_index = 0;
        }
        if popup_len == 0 {
            self.popup_selected_index = 0;
            return;
        }
        self.popup_selected_index = self.popup_selected_index.min(popup_len.saturating_sub(1));
    }

    fn popup_window_bounds(popup_len: usize, selected: usize) -> (usize, usize) {
        if popup_len <= POPUP_VISIBLE_LIMIT {
            return (0, popup_len);
        }
        let half = POPUP_VISIBLE_LIMIT / 2;
        let max_start = popup_len.saturating_sub(POPUP_VISIBLE_LIMIT);
        let start = selected.saturating_sub(half).min(max_start);
        (start, start.saturating_add(POPUP_VISIBLE_LIMIT))
    }

    fn move_popup_selection(&mut self, step: isize) -> bool {
        let lines = self.popup_lines_full();
        self.sync_popup_selection(lines.len());
        if lines.is_empty() {
            return false;
        }
        let max_index = lines.len().saturating_sub(1);
        if step < 0 {
            self.popup_selected_index = self
                .popup_selected_index
                .saturating_sub(step.unsigned_abs());
        } else {
            self.popup_selected_index = self
                .popup_selected_index
                .saturating_add(step as usize)
                .min(max_index);
        }
        true
    }

    pub fn popup_title(&self) -> &'static str {
        let trimmed = self.input.trim_start();
        if trimmed.starts_with('/') {
            return " Commands ";
        }
        let cursor = self.input_cursor.min(self.input.len());
        let head = &self.input[..cursor];
        let token_start = head
            .rfind(char::is_whitespace)
            .map(|index| index.saturating_add(1))
            .unwrap_or(0);
        let token = &head[token_start..];
        if token.starts_with('@') {
            return " Files ";
        }
        if token.starts_with('$') {
            return " Apps ";
        }
        if token.starts_with('#') {
            return " Skills ";
        }
        " Commands "
    }

    fn mention_popup_rows(&self, query: &str, limit: usize) -> Vec<PopupRow> {
        self.mention_popup_tokens(query, limit)
            .into_iter()
            .map(PopupRow::from_label)
            .collect()
    }

    fn app_popup_rows(&self, query: &str, limit: usize) -> Vec<PopupRow> {
        self.app_popup_tokens(query, limit)
            .into_iter()
            .map(PopupRow::from_label)
            .collect()
    }

    fn skill_popup_rows(&self, query: &str, limit: usize) -> Vec<PopupRow> {
        self.skill_popup_tokens(query, limit)
            .into_iter()
            .map(|token| {
                let detail = if self.is_skill_enabled_token(token.as_str()) {
                    String::new()
                } else if self.is_zh_language() {
                    "已禁用".to_string()
                } else {
                    "disabled".to_string()
                };
                PopupRow {
                    label: token,
                    detail,
                }
            })
            .collect()
    }

    fn mention_popup_tokens(&self, query: &str, limit: usize) -> Vec<String> {
        let lowered = query.trim().to_ascii_lowercase();
        let mut tokens = self.collect_recent_popup_tokens('@', lowered.as_str(), limit, |token| {
            self.workspace_token_exists(token)
        });
        for item in &self.workspace_files {
            if tokens.len() >= limit {
                break;
            }
            if !lowered.is_empty() && !item.lowered.contains(lowered.as_str()) {
                continue;
            }
            let token = format!("@{}", item.path);
            if !contains_token_case_insensitive(&tokens, token.as_str()) {
                tokens.push(token);
            }
        }
        tokens
    }

    fn app_popup_tokens(&self, query: &str, limit: usize) -> Vec<String> {
        let lowered = query.trim().to_ascii_lowercase();
        self.rank_catalog_tokens(&self.app_hints, '$', lowered.as_str(), limit)
    }

    fn skill_popup_tokens(&self, query: &str, limit: usize) -> Vec<String> {
        let lowered = query.trim().to_ascii_lowercase();
        self.rank_catalog_tokens(&self.skill_hints, '#', lowered.as_str(), limit)
    }

    fn rank_catalog_tokens(
        &self,
        catalog: &[String],
        prefix: char,
        lowered_query: &str,
        limit: usize,
    ) -> Vec<String> {
        let mut tokens = self.collect_recent_popup_tokens(prefix, lowered_query, limit, |token| {
            catalog.iter().any(|item| item.eq_ignore_ascii_case(token))
        });
        for item in catalog {
            if tokens.len() >= limit {
                break;
            }
            if !lowered_query.is_empty() && !item.to_ascii_lowercase().contains(lowered_query) {
                continue;
            }
            if !contains_token_case_insensitive(&tokens, item) {
                tokens.push(item.clone());
            }
        }
        tokens
    }

    fn collect_recent_popup_tokens<F>(
        &self,
        prefix: char,
        lowered_query: &str,
        limit: usize,
        exists: F,
    ) -> Vec<String>
    where
        F: Fn(&str) -> bool,
    {
        if limit == 0 {
            return Vec::new();
        }
        let mut output = Vec::new();
        for item in &self.popup_recents {
            if output.len() >= limit {
                break;
            }
            if !popup_token_matches(item, prefix, lowered_query) {
                continue;
            }
            if !exists(item.as_str()) {
                continue;
            }
            if !contains_token_case_insensitive(&output, item) {
                output.push(item.clone());
            }
        }
        output
    }

    fn workspace_token_exists(&self, token: &str) -> bool {
        let Some(path) = token.strip_prefix('@') else {
            return false;
        };
        self.workspace_files
            .iter()
            .any(|item| item.path.eq_ignore_ascii_case(path))
    }

    fn is_skill_enabled_token(&self, token: &str) -> bool {
        let Some(name) = token.strip_prefix('#') else {
            return false;
        };
        let lowered = name.trim().to_ascii_lowercase();
        self.enabled_skill_names.contains(lowered.as_str())
    }

    pub async fn drain_stream_events(&mut self) {
        self.poll_trajectory_results();
        self.touch_thread_lease_if_due();
        self.poll_lease_validation();
        self.poll_clipboard_paste();
        self.poll_clipboard_write();
        self.poll_direct_shell_results().await;
        self.flush_key_paste_burst_if_due(false);
        self.flush_pending_paste();
        self.drain_pending_attachment_paths().await;
        self.drain_approval_requests();
        let current_session = self.session_id.clone();
        self.replay_thread_events_if_needed(&current_session).await;
        if !self.thread_registry.needs_replay(&current_session) {
            for event in self
                .thread_registry
                .take_pending_events(&current_session, 512)
            {
                self.apply_stream_event(event);
            }
        }
        if !self.thread_registry.needs_replay(&current_session)
            && self
                .thread_registry
                .projection(&current_session)
                .is_none_or(|projection| projection.pending_events.is_empty())
        {
            if let Some(terminal) = self.pending_thread_terminals.remove(&current_session) {
                self.handle_stream_message(terminal);
            }
        }
        let drain_budget = self.stream_drain_budget();
        self.drain_durable_feeds();
        let sessions = self.thread_registry.stream_session_ids();
        let mut drained = 0usize;
        for session_id in sessions {
            while drained < drain_budget {
                let received = self
                    .thread_registry
                    .stream_receiver_mut(session_id.as_str())
                    .map(|receiver| receiver.try_recv());
                match received {
                    Some(Ok(message)) => self.handle_stream_message(message),
                    Some(Err(TryRecvError::Empty)) => break,
                    Some(Err(TryRecvError::Disconnected)) => {
                        self.thread_registry.remove_stream(session_id.as_str());
                        self.finish_disconnected_stream(session_id.as_str());
                        break;
                    }
                    None => break,
                }
                drained = drained.saturating_add(1);
            }
            if drained >= drain_budget {
                break;
            }
        }

        self.refresh_command_center_statuses();
        if self.session_stats_dirty {
            self.reload_session_stats().await;
            self.session_stats_dirty = false;
        }
    }

    async fn reload_session_stats(&mut self) {
        self.session_stats = crate::load_session_stats(&self.runtime, &self.session_id).await;
    }

    fn drain_approval_requests(&mut self) {
        let session_ids = self.thread_registry.approval_session_ids();
        for session_id in session_ids {
            loop {
                let received = self
                    .thread_registry
                    .approval_receiver_mut(session_id.as_str())
                    .map(|receiver| receiver.try_recv());
                match received {
                    Some(Ok(request)) => {
                        self.thread_registry.set_status(
                            &session_id,
                            super::thread_registry::ThreadRunState::NeedsYou,
                        );
                        if session_id == self.session_id {
                            self.enqueue_approval_request(request);
                        } else {
                            self.thread_registry
                                .queue_approval(session_id.as_str(), request);
                            self.thread_registry.record_event(session_id.as_str(), 0);
                        }
                    }
                    Some(Err(TryRecvError::Empty)) => break,
                    Some(Err(TryRecvError::Disconnected)) => {
                        self.thread_registry
                            .remove_approval_stream(session_id.as_str());
                        break;
                    }
                    None => break,
                }
            }
        }
    }

    fn enqueue_approval_request(&mut self, request: ApprovalRequest) {
        let notice = if self.is_zh_language() {
            format!("待审批：{}", request.summary)
        } else {
            format!("Approval required: {}", request.summary)
        };
        self.push_log(LogKind::Approval, notice);
        // Ensure the approval overlay is not obscured by other modal states.
        self.shortcuts_visible = false;
        self.resume_picker = None;

        if self.active_approval.is_none() {
            self.active_approval = Some(request);
            self.approval_selected_index = 0;
            return;
        }
        self.approval_queue.push_back(request);
    }

    fn reset_stream_catchup_state(&mut self) {
        self.stream_catchup_mode = false;
        self.stream_catchup_enter_since = None;
        self.stream_catchup_exit_since = None;
    }

    fn stream_drain_budget(&mut self) -> usize {
        let depth = self.thread_registry.total_stream_depth();
        if depth == 0 {
            self.reset_stream_catchup_state();
            return MAX_DRAIN_MESSAGES_PER_TICK_BASE;
        }
        let now = Instant::now();
        if self.stream_catchup_mode {
            if depth <= STREAM_CATCHUP_EXIT_DEPTH {
                if let Some(since) = self.stream_catchup_exit_since {
                    if now.saturating_duration_since(since) >= STREAM_CATCHUP_EXIT_HOLD {
                        self.reset_stream_catchup_state();
                    }
                } else {
                    self.stream_catchup_exit_since = Some(now);
                }
            } else {
                self.stream_catchup_exit_since = None;
            }
        } else if depth >= STREAM_CATCHUP_ENTER_DEPTH {
            if let Some(since) = self.stream_catchup_enter_since {
                if now.saturating_duration_since(since) >= STREAM_CATCHUP_ENTER_HOLD {
                    self.stream_catchup_mode = true;
                    self.stream_catchup_exit_since = None;
                }
            } else {
                self.stream_catchup_enter_since = Some(now);
            }
        } else {
            self.stream_catchup_enter_since = None;
        }

        if self.stream_catchup_mode {
            MAX_DRAIN_MESSAGES_PER_TICK_CATCHUP
        } else {
            MAX_DRAIN_MESSAGES_PER_TICK_BASE
        }
    }

    fn flush_pending_paste(&mut self) {
        while let Some(chunk) = self.pending_paste.pop_front() {
            self.apply_pasted_text(chunk.as_str());
        }
    }

    fn apply_pasted_text(&mut self, pasted: &str) {
        let char_count = pasted.chars().count();
        if char_count > LARGE_PASTE_CHAR_THRESHOLD {
            let placeholder =
                next_large_paste_placeholder(&mut self.large_paste_counters, char_count);
            self.insert_text_at_cursor(placeholder.as_str());
            self.pending_large_pastes
                .push((placeholder, pasted.to_string()));
            return;
        }
        self.insert_text_at_cursor(pasted);
    }

    fn key_paste_burst_active(&self) -> bool {
        !self.key_paste_burst_buffer.is_empty()
    }

    fn clear_input_draft(&mut self) -> bool {
        let had_draft = !self.input.is_empty()
            || !self.pending_paste.is_empty()
            || !self.pending_large_pastes.is_empty()
            || !self.pending_attachments.is_empty()
            || self.key_paste_burst_active()
            || self.suppressed_clipboard_paste_pending();
        if !had_draft {
            return false;
        }
        self.input.clear();
        self.input_cursor = 0;
        // The draft is gone: a mark on its bytes would point at nothing (or at the next
        // draft's bytes), so the whole gesture is retired, not re-pointed.
        self.forget_input_gesture();
        self.pending_paste.clear();
        self.pending_large_pastes.clear();
        self.clear_pending_attachments();
        self.key_paste_burst_buffer.clear();
        self.key_paste_burst_last_at = None;
        self.clear_suppressed_clipboard_paste();
        self.history_cursor = None;
        self.reset_plain_char_burst();
        true
    }

    fn flush_key_paste_burst(&mut self) -> bool {
        if self.key_paste_burst_buffer.is_empty() {
            self.key_paste_burst_last_at = None;
            return false;
        }
        let burst = std::mem::take(&mut self.key_paste_burst_buffer);
        self.key_paste_burst_last_at = None;
        self.on_paste(burst);
        self.flush_pending_paste();
        self.reset_plain_char_burst();
        true
    }

    fn flush_key_paste_burst_if_due(&mut self, force: bool) -> bool {
        let Some(last) = self.key_paste_burst_last_at else {
            return false;
        };
        let timeout = if self.key_paste_burst_active() {
            PASTE_BURST_ACTIVE_IDLE_TIMEOUT
        } else {
            PASTE_BURST_CHAR_GAP
        };
        if !force && Instant::now().saturating_duration_since(last) <= timeout {
            return false;
        }
        self.flush_key_paste_burst()
    }

    fn sync_large_paste_placeholders(&mut self) {
        if self.pending_large_pastes.is_empty() {
            return;
        }
        // Pruning the badge list cannot move a byte of the draft, so a pointer mark stays
        // valid here — unlike the attachment relabel below, which rewrites the draft.
        self.pending_large_pastes
            .retain(|(placeholder, _)| self.input.contains(placeholder));
    }

    pub fn large_paste_placeholders(&self) -> Vec<String> {
        self.pending_large_pastes
            .iter()
            .map(|(placeholder, _)| placeholder.clone())
            .collect()
    }

    fn sync_attachment_placeholders(&mut self) {
        if self.pending_attachments.is_empty() {
            return;
        }
        let previous = self.pending_attachments.clone();
        self.pending_attachments = previous
            .iter()
            .enumerate()
            .filter(|(index, item)| {
                let placeholder = attachment_placeholder(item, *index);
                self.input.contains(placeholder.as_str())
            })
            .map(|(_, item)| item.clone())
            .collect();
        if previous.len() != self.pending_attachments.len() {
            self.input = replace_attachment_placeholders(
                self.input.as_str(),
                previous.as_slice(),
                self.pending_attachments.as_slice(),
            );
            // Relabelling the placeholders rewrote the draft, so every byte offset a
            // gesture picked now names different text: the mark goes with the rewrite.
            self.forget_input_gesture();
            self.input_cursor = clamp_cursor_out_of_attachment_placeholder(
                self.input.as_str(),
                self.input_cursor.min(self.input.len()),
                self.pending_attachments.as_slice(),
            );
        }
    }

    fn clamp_input_cursor_outside_attachment_placeholder(&mut self) {
        self.input_cursor = clamp_cursor_out_of_attachment_placeholder(
            self.input.as_str(),
            self.input_cursor.min(self.input.len()),
            self.pending_attachments.as_slice(),
        );
    }

    fn insert_attachment_placeholder_at_cursor(&mut self, placeholder: &str) {
        self.clamp_input_cursor_outside_attachment_placeholder();
        let cursor = self.input_cursor.min(self.input.len());
        let needs_leading_space = cursor > 0
            && self
                .input
                .get(..cursor)
                .and_then(|value| value.chars().next_back())
                .is_some_and(|ch| !ch.is_whitespace());
        let needs_trailing_space = self
            .input
            .get(cursor..)
            .and_then(|value| value.chars().next())
            .map(|ch| !ch.is_whitespace())
            .unwrap_or(true);
        let mut token = String::new();
        if needs_leading_space {
            token.push(' ');
        }
        token.push_str(placeholder);
        if needs_trailing_space {
            token.push(' ');
        }
        self.insert_text_at_cursor(token.as_str());
    }

    fn remove_pending_attachment_at(
        &mut self,
        index: usize,
    ) -> Option<crate::attachments::PreparedAttachment> {
        if index >= self.pending_attachments.len() {
            return None;
        }
        let previous = self.pending_attachments.clone();
        let removed = self.pending_attachments.remove(index);
        self.input = replace_attachment_placeholders(
            self.input.as_str(),
            previous.as_slice(),
            self.pending_attachments.as_slice(),
        );
        // Dropping an attachment rewrites the draft around it, which strands the byte
        // offsets a pointer gesture chose.
        self.forget_input_gesture();
        self.input_cursor = clamp_cursor_out_of_attachment_placeholder(
            self.input.as_str(),
            self.input_cursor.min(self.input.len()),
            self.pending_attachments.as_slice(),
        );
        Some(removed)
    }

    fn remove_attachment_placeholder_match(&mut self, matched: AttachmentPlaceholderMatch) {
        let mut remove_start = matched.start;
        let mut remove_end = matched.end;
        if self
            .input
            .get(remove_end..)
            .is_some_and(|value| value.starts_with(' '))
        {
            remove_end = next_char_boundary(&self.input, remove_end);
        } else if remove_start > 0
            && self
                .input
                .get(..remove_start)
                .and_then(|value| value.chars().next_back())
                .is_some_and(char::is_whitespace)
        {
            remove_start = prev_char_boundary(&self.input, remove_start);
        }
        self.input.replace_range(remove_start..remove_end, "");
        self.input_cursor = remove_start;
        self.forget_input_gesture();

        let previous = self.pending_attachments.clone();
        self.pending_attachments.remove(matched.index);
        self.input = replace_attachment_placeholders(
            self.input.as_str(),
            previous.as_slice(),
            self.pending_attachments.as_slice(),
        );
        // Same reason as the other placeholder rewrites: the draft changed under the mark.
        self.forget_input_gesture();
        self.input_cursor = clamp_cursor_out_of_attachment_placeholder(
            self.input.as_str(),
            self.input_cursor.min(self.input.len()),
            self.pending_attachments.as_slice(),
        );
    }

    fn clear_pending_attachments(&mut self) {
        if self.pending_attachments.is_empty() {
            return;
        }
        let previous = self.pending_attachments.clone();
        self.pending_attachments.clear();
        self.input = replace_attachment_placeholders(self.input.as_str(), previous.as_slice(), &[]);
        self.forget_input_gesture();
        self.input_cursor = self.input_cursor.min(self.input.len());
    }

    /// Consume one echoed character of a suppressed clipboard paste. The cursor
    /// always lands on a char boundary, so each key costs a borrow and one
    /// `chars().next()` — never a rebuild of the remaining text (which made a
    /// long paste quadratic on terminals that echo Ctrl+V as key events).
    fn consume_suppressed_paste_char(text: &str, cursor: &mut usize, key: KeyEvent) -> bool {
        let Some(expected) = text.get(*cursor..).and_then(|tail| tail.chars().next()) else {
            return false;
        };
        let matches = match key.code {
            KeyCode::Char(ch) => ch == expected,
            KeyCode::Enter => expected == '\n',
            _ => false,
        };
        if matches {
            *cursor += expected.len_utf8();
        }
        matches
    }

    fn suppressed_clipboard_paste_pending(&self) -> bool {
        self.suppressed_clipboard_paste_cursor < self.suppressed_clipboard_paste.len()
    }

    fn clear_suppressed_clipboard_paste(&mut self) {
        self.suppressed_clipboard_paste.clear();
        self.suppressed_clipboard_paste_cursor = 0;
        self.suppressed_clipboard_paste_last_at = None;
    }

    fn set_suppressed_clipboard_paste(&mut self, text: String) {
        self.suppressed_clipboard_paste = text;
        self.suppressed_clipboard_paste_cursor = 0;
        self.suppressed_clipboard_paste_last_at = Some(Instant::now());
    }

    fn try_consume_suppressed_clipboard_key(&mut self, key: KeyEvent) -> bool {
        if !self.suppressed_clipboard_paste_pending() {
            return false;
        }
        let now = Instant::now();
        if self.suppressed_clipboard_paste_last_at.is_some_and(|last| {
            now.saturating_duration_since(last) > SUPPRESSED_CLIPBOARD_PASTE_TIMEOUT
        }) {
            self.clear_suppressed_clipboard_paste();
            return false;
        }
        if !Self::consume_suppressed_paste_char(
            self.suppressed_clipboard_paste.as_str(),
            &mut self.suppressed_clipboard_paste_cursor,
            key,
        ) {
            self.clear_suppressed_clipboard_paste();
            return false;
        }
        self.suppressed_clipboard_paste_last_at = Some(now);
        if !self.suppressed_clipboard_paste_pending() {
            self.clear_suppressed_clipboard_paste();
        }
        true
    }

    async fn drain_pending_attachment_paths(&mut self) {
        while let Some(raw_path) = self.pending_attachment_paths.pop_front() {
            let prepared = match crate::attachments::prepare_attachment_from_path(
                &self.runtime,
                raw_path.as_str(),
            )
            .await
            {
                Ok(prepared) => prepared,
                Err(err) => {
                    self.push_log(LogKind::Error, err.to_string());
                    continue;
                }
            };
            self.queue_prepared_attachment(prepared, false);
        }
    }

    fn queue_prepared_attachment(
        &mut self,
        prepared: crate::attachments::PreparedAttachment,
        emit_feedback: bool,
    ) {
        let previous = self.pending_attachments.clone();
        let existing_placeholder = previous
            .iter()
            .enumerate()
            .find(|(_, item)| item.source.eq_ignore_ascii_case(prepared.source.as_str()))
            .map(|(index, item)| attachment_placeholder(item, index));
        if let Some(existing) = self
            .pending_attachments
            .iter()
            .position(|item| item.source.eq_ignore_ascii_case(prepared.source.as_str()))
        {
            self.pending_attachments.remove(existing);
        }
        self.pending_attachments.push(prepared);
        self.input = replace_attachment_placeholders(
            self.input.as_str(),
            previous.as_slice(),
            self.pending_attachments.as_slice(),
        );
        // Attaching relabels every placeholder token in the draft, so a mark picked against
        // the old byte layout cannot be trusted to name the same run any more.
        self.forget_input_gesture();
        self.input_cursor = clamp_cursor_out_of_attachment_placeholder(
            self.input.as_str(),
            self.input_cursor.min(self.input.len()),
            self.pending_attachments.as_slice(),
        );
        let placeholder_already_visible = existing_placeholder
            .as_deref()
            .is_some_and(|placeholder| self.input.contains(placeholder));
        if !placeholder_already_visible {
            let placeholder_index = self.pending_attachments.len().saturating_sub(1);
            if let Some(item) = self.pending_attachments.get(placeholder_index) {
                let placeholder = attachment_placeholder(item, placeholder_index);
                self.insert_attachment_placeholder_at_cursor(placeholder.as_str());
            }
        }
        self.history_cursor = None;
        if emit_feedback {
            if let Some(last) = self.pending_attachments.last() {
                let summary = crate::attachments::summarize_attachment(
                    last,
                    self.pending_attachments.len().saturating_sub(1),
                    self.display_language.as_str(),
                );
                let message = if self.is_zh_language() {
                    format!("attachment queued (auto-send on next turn): {summary}")
                } else {
                    format!("attachment queued (auto-send on next turn): {summary}")
                };
                self.push_log(LogKind::Info, message);
            }
        }
    }

    pub fn on_paste(&mut self, text: String) {
        if self.trajectory_view_open() {
            self.paste_trajectory_search(&text);
            return;
        }
        let Some(normalized) = normalize_clipboard_text(text) else {
            return;
        };
        self.key_paste_burst_buffer.clear();
        self.key_paste_burst_last_at = None;
        self.clear_suppressed_clipboard_paste();
        if let Some(paths) =
            detect_pasted_attachment_paths(self.runtime.launch_dir.as_path(), normalized.as_str())
        {
            self.pending_attachment_paths.extend(paths);
            return;
        }
        self.pending_paste.push_back(normalized);
    }

    /// Ctrl+V: the system clipboard probe (one PowerShell process for image
    /// and text together) runs off the event loop; the result lands on a
    /// later frame and is applied exactly where the sync read used to apply it.
    fn paste_from_system_clipboard(&mut self) {
        if self.clipboard_paste_rx.is_some() {
            return;
        }
        #[cfg(target_os = "windows")]
        {
            // A native text read costs microseconds. Apply it in this very event
            // instead of hopping through a blocking task and a later frame: that
            // hop is what made a right-click paste feel sticky. An image-only
            // clipboard still needs the slow probe, which stays off the loop.
            if let Some(text) = read_native_clipboard_text() {
                self.apply_clipboard_snapshot(ClipboardSnapshot {
                    text: Some(text),
                    ..Default::default()
                });
                self.request_redraw();
                return;
            }
        }
        let (tx, rx) = tokio::sync::oneshot::channel();
        let frames = self.frame_requester.clone();
        tokio::task::spawn_blocking(move || {
            let _ = tx.send(read_system_clipboard_snapshot());
            frames.schedule_frame();
        });
        self.clipboard_paste_rx = Some(rx);
    }

    fn poll_clipboard_paste(&mut self) {
        let Some(rx) = self.clipboard_paste_rx.as_mut() else {
            return;
        };
        let outcome = match rx.try_recv() {
            Ok(outcome) => outcome,
            Err(tokio::sync::oneshot::error::TryRecvError::Empty) => return,
            Err(tokio::sync::oneshot::error::TryRecvError::Closed) => {
                self.clipboard_paste_rx = None;
                return;
            }
        };
        self.clipboard_paste_rx = None;
        match outcome {
            Ok(snapshot) => self.apply_clipboard_snapshot(snapshot),
            Err(error) => {
                let hint = crate::locale::tr(
                    self.display_language.as_str(),
                    "读取系统剪贴板文本失败，请确认终端允许粘贴且剪贴板中包含文本",
                    "failed to read text from system clipboard; ensure terminal paste is allowed and clipboard has text",
                );
                self.push_log(LogKind::Info, format!("{hint}: {error}"));
            }
        }
        self.request_redraw();
    }

    fn apply_clipboard_snapshot(&mut self, snapshot: ClipboardSnapshot) {
        if let Some(path) = snapshot.image_path {
            self.pending_attachment_paths.push_back(path);
            return;
        }
        if let Some(text) = snapshot.text {
            // The reader normalised this text already. One copy swallows the
            // terminal's echo of Ctrl+V, the other goes into the draft; a large
            // paste no longer pays for a second full normalisation pass.
            let suppressed = text.clone();
            self.on_paste(text);
            self.flush_pending_paste();
            self.set_suppressed_clipboard_paste(suppressed);
        }
        if let Some(error) = snapshot.image_error {
            let hint = crate::locale::tr(
                self.display_language.as_str(),
                "读取系统剪贴板图片失败，请确认剪贴板中包含图片且 PowerShell 可访问系统剪贴板",
                "failed to read image from system clipboard; ensure the clipboard contains an image and PowerShell can access it",
            );
            self.push_log(LogKind::Info, format!("{hint}: {error}"));
        }
    }

    fn reset_plain_char_burst(&mut self) {
        self.plain_char_burst_last_at = None;
        self.plain_char_burst_len = 0;
    }

    fn record_plain_char_burst(&mut self) {
        let now = Instant::now();
        self.plain_char_burst_len = if self
            .plain_char_burst_last_at
            .is_some_and(|last| now.saturating_duration_since(last) <= PASTE_BURST_CHAR_GAP)
        {
            self.plain_char_burst_len.saturating_add(1)
        } else {
            1
        };
        self.plain_char_burst_last_at = Some(now);
    }

    fn should_treat_enter_as_paste_newline(&self) -> bool {
        // Legacy Windows console input exposes a paste as key events rather
        // than Event::Paste. A rapid run followed immediately by Enter is a
        // pasted newline; an Enter after the burst settles still sends.
        self.plain_char_burst_len >= 4
            && self
                .plain_char_burst_last_at
                .is_some_and(|last| last.elapsed() <= PASTE_BURST_CHAR_GAP)
    }

    pub async fn on_key(&mut self, key: KeyEvent) -> Result<()> {
        if self
            .ctrl_c_hint_deadline
            .map(|deadline| Instant::now() > deadline)
            .unwrap_or(false)
        {
            self.ctrl_c_hint_deadline = None;
        }
        self.clamp_input_cursor_outside_attachment_placeholder();
        if self.try_consume_suppressed_clipboard_key(key) {
            return Ok(());
        }

        let plain_char_input = matches!(key.code, KeyCode::Char(_))
            && (matches!(key.modifiers, KeyModifiers::NONE | KeyModifiers::SHIFT)
                || is_altgr(key.modifiers));
        let interrupt_key = key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('d'));
        let enter_may_extend_paste = matches!(key.code, KeyCode::Enter)
            && (self.key_paste_burst_active() || self.should_treat_enter_as_paste_newline());
        if !plain_char_input && !interrupt_key && !enter_may_extend_paste {
            self.flush_key_paste_burst_if_due(true);
        }

        if self.active_approval.is_some() {
            self.reset_plain_char_burst();
            self.handle_approval_key(key);
            return Ok(());
        }

        // A remote approval takes y/n only: Enter still submits and Esc still
        // interrupts, so an inbound prompt can never eat a local keystroke.
        if self.active_remote_approval.is_some() {
            if let Some(decision) = crate::interlink_tunnel::remote_approval_choice(key.code) {
                self.reset_plain_char_burst();
                self.decide_remote_approval(decision);
                return Ok(());
            }
        }

        if self.context_panel_open() {
            let _ = self.handle_context_panel_key(key).await?;
            return Ok(());
        }

        if self.trajectory_view_open() {
            if let Some(action) = self.try_handle_inquiry_panel_navigation_key(key) {
                if let Some(selection) = action {
                    self.submit_line(selection).await?;
                }
                return Ok(());
            }
            let _ = self.handle_trajectory_view_key(key).await?;
            return Ok(());
        }

        if self.warning_panel_open() && matches!(key.code, KeyCode::Esc) {
            self.close_warning_panel();
            return Ok(());
        }

        if self.handle_transcript_view_key(key) {
            return Ok(());
        }

        // A transcript search editor is a modal reader: it answers every key that is not the
        // app-wide interrupt and exit, and it answers them *before* the composer's emacs
        // arms, so Ctrl+U clears its query instead of the draft and a typed character never
        // becomes a slash command.
        if self.transcript_search_is_editing()
            && self.focus_area == FocusArea::Transcript
            && self.handle_transcript_search_key(key)
        {
            return Ok(());
        }

        if self.history_search.is_none()
            && key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('s'))
            && self.has_immediate_send_action()
        {
            self.reset_plain_char_burst();
            self.send_queued_prompt_now().await?;
            return Ok(());
        }

        // Ctrl+R / Ctrl+S own the composer's own history search while it runs.
        if self.handle_history_search_key(key) {
            return Ok(());
        }

        if is_paste_shortcut(key) {
            self.reset_plain_char_burst();
            self.focus_area = FocusArea::Input;
            self.paste_from_system_clipboard();
            return Ok(());
        }

        if key.modifiers == KeyModifiers::NONE {
            match key.code {
                KeyCode::Char('\u{0002}') => {
                    self.move_cursor_left();
                    return Ok(());
                }
                KeyCode::Char('\u{0006}') => {
                    self.move_cursor_right();
                    return Ok(());
                }
                KeyCode::Char('\u{0010}') => {
                    if self.should_use_multiline_navigation(-1) {
                        self.move_cursor_up();
                    } else {
                        self.history_up();
                    }
                    return Ok(());
                }
                KeyCode::Char('\u{000e}') => {
                    if self.should_use_multiline_navigation(1) {
                        self.move_cursor_down();
                    } else {
                        self.history_down();
                    }
                    return Ok(());
                }
                KeyCode::Char('\u{0016}') => {
                    self.reset_plain_char_burst();
                    self.focus_area = FocusArea::Input;
                    self.paste_from_system_clipboard();
                    return Ok(());
                }
                _ => {}
            }
        }

        if key.modifiers.contains(KeyModifiers::CONTROL) {
            self.reset_plain_char_burst();
            match key.code {
                KeyCode::Char('c') | KeyCode::Char('d') => {
                    self.handle_ctrl_c();
                    return Ok(());
                }
                KeyCode::Char('l') => {
                    self.clear_transcript();
                    self.switch_to_new_session().await;
                    return Ok(());
                }
                // codex: Ctrl+O copies the last reply, Ctrl+G opens the editor.
                KeyCode::Char('o') => {
                    self.copy_last_reply();
                    return Ok(());
                }
                KeyCode::Char('g') => {
                    self.open_editor_for_draft();
                    return Ok(());
                }
                KeyCode::Char('n') => {
                    self.switch_to_new_session().await;
                    return Ok(());
                }
                KeyCode::Char('j') => {
                    if !self.shortcuts_visible && self.model_wizard.is_none() {
                        self.insert_char_at_cursor('\n');
                        return Ok(());
                    }
                }
                KeyCode::Char('a') => {
                    self.move_cursor_to_line_start_with_wrap(true);
                    return Ok(());
                }
                KeyCode::Char('e') => {
                    self.move_cursor_to_line_end_with_wrap(true);
                    return Ok(());
                }
                KeyCode::Char('b') => {
                    self.move_cursor_left();
                    return Ok(());
                }
                KeyCode::Char('f') => {
                    self.move_cursor_right();
                    return Ok(());
                }
                KeyCode::Char('h') => {
                    self.backspace_at_cursor();
                    return Ok(());
                }
                KeyCode::Char('p') => {
                    if self.should_use_multiline_navigation(-1) {
                        self.move_cursor_up();
                    } else {
                        self.history_up();
                    }
                    return Ok(());
                }
                KeyCode::Char('w') => {
                    self.delete_word_left();
                    return Ok(());
                }
                KeyCode::Char('u') => {
                    self.delete_to_line_start();
                    return Ok(());
                }
                KeyCode::Char('k') => {
                    self.delete_to_line_end();
                    return Ok(());
                }
                // Ctrl+Y yanks what Ctrl+U / Ctrl+K / Ctrl+W removed, matching
                // codex's editor kill ring behaviour.
                KeyCode::Char('y') => {
                    self.yank_kill_buffer();
                    return Ok(());
                }
                // Ctrl+] skips the focused question in an open inquiry panel.
                KeyCode::Char(']') if self.active_inquiry_panel.is_some() => {
                    self.inquiry_skip_current_question();
                    return Ok(());
                }
                _ => {}
            }
        }

        if key.modifiers.contains(KeyModifiers::ALT) {
            self.reset_plain_char_burst();
            match key.code {
                // Alt+, / Alt+. step the reasoning effort, like the desktop
                // input area's strength control.
                // Alt+R toggles raw scrollback, like codex's toggle_raw_output.
                KeyCode::Char('r') => {
                    self.toggle_raw_output();
                    return Ok(());
                }
                KeyCode::Char(',') => {
                    self.step_reasoning_effort(-1).await;
                    return Ok(());
                }
                KeyCode::Char('.') => {
                    self.step_reasoning_effort(1).await;
                    return Ok(());
                }
                KeyCode::Char('b') => {
                    self.move_cursor_word_left();
                    return Ok(());
                }
                KeyCode::Char('f') => {
                    self.move_cursor_word_right();
                    return Ok(());
                }
                KeyCode::Left => {
                    self.move_cursor_word_left();
                    return Ok(());
                }
                KeyCode::Right => {
                    self.move_cursor_word_right();
                    return Ok(());
                }
                // Alt+Up pulls the newest queued follow-up back into the draft
                // (codex's edit_queued_message), so a message sent mid-turn can be
                // corrected instead of cancelled.
                KeyCode::Up => {
                    self.edit_last_queued_prompt();
                    return Ok(());
                }
                KeyCode::Backspace => {
                    self.delete_word_left();
                    return Ok(());
                }
                KeyCode::Delete => {
                    self.delete_word_right();
                    return Ok(());
                }
                _ => {}
            }
        }

        if self.shortcuts_visible {
            self.reset_plain_char_burst();
            if matches!(key.code, KeyCode::Esc) {
                self.shortcuts_visible = false;
            }
            return Ok(());
        }

        if self.command_center_open() {
            self.reset_plain_char_burst();
            self.handle_command_center_key(key).await?;
            return Ok(());
        }

        if self.has_resume_picker() {
            self.reset_plain_char_burst();
            self.handle_resume_picker_key(key).await?;
            return Ok(());
        }

        // codex's `skip_question` binding: drop the focused question and keep
        // the rest. A skipped question is answered as "no preference", which is
        // the same outcome the panel logs for a question left blank.
        if self.active_inquiry_panel.is_some()
            && key.modifiers == KeyModifiers::CONTROL
            && matches!(key.code, KeyCode::Char(']'))
        {
            self.reset_plain_char_burst();
            self.inquiry_skip_current_question();
            return Ok(());
        }

        if let Some(action) = self.try_handle_inquiry_panel_navigation_key(key) {
            self.reset_plain_char_burst();
            if let Some(selection) = action {
                self.submit_line(selection).await?;
            }
            return Ok(());
        }

        if self.focus_area == FocusArea::Transcript {
            self.reset_plain_char_burst();
            if self.handle_transcript_focus_key(key) {
                return Ok(());
            }
            self.focus_area = FocusArea::Input;
        }

        match key.code {
            KeyCode::Esc => {
                // The reading control in the composer gap prints this key on its face, so
                // while that control is on screen Esc is what the control says: back to
                // latest. It outranks the interrupt because a jump loses nothing while an
                // interrupt discards the running round, and a key the reader was promised
                // must never be the destructive one. Interrupting stays one press away —
                // the jump lands on the tail, and the next Esc there is the interrupt.
                // Quitting stays on Ctrl+C, so Esc can never close the session.
                if !self.gap_control_hidden() {
                    self.return_to_latest();
                } else if self.thread_is_running(self.session_id.as_str()) {
                    self.request_esc_interrupt();
                } else {
                    self.clear_input_draft();
                }
            }
            KeyCode::Left if key.modifiers.is_empty() && self.input.trim().is_empty() => {
                self.open_command_center().await?;
            }
            KeyCode::Enter => {
                if self.key_paste_burst_active() {
                    self.key_paste_burst_buffer.push('\n');
                    self.key_paste_burst_last_at = Some(Instant::now());
                    return Ok(());
                }
                if self.model_wizard.is_none()
                    && key
                        .modifiers
                        .intersects(KeyModifiers::SHIFT | KeyModifiers::ALT | KeyModifiers::CONTROL)
                {
                    // The Windows console reports a pasted LF as Ctrl+Enter.
                    // Preserve it as a draft newline, including short lines
                    // that cannot be identified by the burst heuristic.
                    self.insert_char_at_cursor('\n');
                    return Ok(());
                }
                if self.model_wizard.is_none()
                    && !self.input.trim_start().starts_with('/')
                    && self.should_treat_enter_as_paste_newline()
                {
                    self.insert_char_at_cursor('\n');
                    return Ok(());
                }
                // An empty draft while the reader is away from the tail is not a send, it
                // is the same request the gap control answers with a click (codex's empty
                // Enter returns to latest). A draft with text in it still submits.
                if self.model_wizard.is_none()
                    && self.input.trim().is_empty()
                    && !self.is_at_transcript_tail()
                {
                    self.return_to_latest();
                    return Ok(());
                }
                self.reset_plain_char_burst();
                self.flush_key_paste_burst_if_due(true);
                self.flush_pending_paste();

                if self.model_wizard.is_none() && !self.popup_lines_full().is_empty() {
                    let slash_command = self.input.trim_start().starts_with('/');
                    self.apply_first_suggestion();
                    if !slash_command {
                        return Ok(());
                    }
                }

                let raw_line = std::mem::take(&mut self.input);
                self.input_cursor = 0;
                // Submitting empties the draft, so the gesture that made it is retired with
                // it rather than left to mark the next draft's bytes.
                self.forget_input_gesture();
                self.history_cursor = None;
                if self.model_wizard.is_some() || !raw_line.trim().is_empty() {
                    self.submit_line(raw_line).await?;
                }
            }
            KeyCode::Backspace => {
                self.reset_plain_char_burst();
                self.backspace_at_cursor();
            }
            KeyCode::Delete => {
                self.reset_plain_char_burst();
                self.delete_at_cursor();
            }
            KeyCode::Left => {
                self.reset_plain_char_burst();
                if key.modifiers.contains(KeyModifiers::CONTROL) {
                    self.move_cursor_word_left();
                } else {
                    self.move_cursor_left();
                }
            }
            KeyCode::Right => {
                self.reset_plain_char_burst();
                if key.modifiers.contains(KeyModifiers::CONTROL) {
                    self.move_cursor_word_right();
                } else {
                    self.move_cursor_right();
                }
            }
            KeyCode::Tab => {
                self.reset_plain_char_burst();
                self.apply_first_suggestion();
            }
            KeyCode::F(2) => {
                self.reset_plain_char_burst();
                self.toggle_warning_panel();
            }
            KeyCode::F(4) => {
                self.reset_plain_char_burst();
                self.toggle_mouse_mode();
            }
            KeyCode::F(3) => {
                self.reset_plain_char_burst();
                self.toggle_focus_area();
            }
            KeyCode::PageUp => {
                self.reset_plain_char_burst();
                self.scroll_transcript_up(8);
            }
            KeyCode::PageDown => {
                self.reset_plain_char_burst();
                self.scroll_transcript_down(8);
            }
            KeyCode::Home => {
                self.reset_plain_char_burst();
                if key.modifiers.contains(KeyModifiers::CONTROL) {
                    self.scroll_transcript_to_top();
                } else {
                    self.move_cursor_to_line_start_with_wrap(false);
                }
            }
            KeyCode::End => {
                self.reset_plain_char_burst();
                if key.modifiers.contains(KeyModifiers::CONTROL) {
                    self.scroll_transcript_to_bottom();
                } else {
                    self.move_cursor_to_line_end_with_wrap(false);
                }
            }
            KeyCode::Up => {
                self.reset_plain_char_burst();
                if !self.queued_prompts.is_empty() && self.input.trim().is_empty() {
                    self.edit_last_queued_prompt();
                    return Ok(());
                }
                if self.move_popup_selection(-1) {
                    return Ok(());
                }
                if self.should_use_multiline_navigation(-1) {
                    self.move_cursor_up();
                } else if self.transcript_arrows_scroll() {
                    self.scroll_transcript_up(TRANSCRIPT_ARROW_SCROLL_ROWS);
                } else {
                    self.history_up();
                }
            }
            KeyCode::Down => {
                self.reset_plain_char_burst();
                if self.move_popup_selection(1) {
                    return Ok(());
                }
                if self.should_use_multiline_navigation(1) {
                    self.move_cursor_down();
                } else if self.transcript_arrows_scroll() {
                    self.scroll_transcript_down(TRANSCRIPT_ARROW_SCROLL_ROWS);
                } else {
                    self.history_down();
                }
            }
            KeyCode::Char('?') => {
                if self.input.is_empty() {
                    self.shortcuts_visible = true;
                } else {
                    self.insert_char_at_cursor('?');
                    self.record_plain_char_burst();
                }
            }
            KeyCode::Char(ch) => {
                if matches!(key.modifiers, KeyModifiers::NONE | KeyModifiers::SHIFT)
                    || is_altgr(key.modifiers)
                {
                    self.insert_char_at_cursor(ch);
                    self.record_plain_char_burst();
                }
            }
            _ => self.reset_plain_char_burst(),
        }
        Ok(())
    }

    fn handle_ctrl_c(&mut self) {
        // A stolen lease still quits, but the interrupt keys never wait on
        // storage: validation runs detached and lands on a later frame.
        self.request_lease_validation();
        if self.model_wizard.is_some() {
            self.cancel_model_wizard();
            return;
        }
        if self.clear_input_draft() {
            return;
        }

        let now = Instant::now();
        if self.thread_is_running(self.session_id.as_str()) {
            if self
                .ctrl_c_hint_deadline
                .map(|deadline| deadline >= now)
                .unwrap_or(false)
            {
                self.should_quit = true;
                return;
            }
            if self.runtime.state.monitor.cancel(&self.session_id) {
                self.turn_was_interrupted = true;
                self.push_log(
                    LogKind::Info,
                    "interrupt requested, waiting for running round to stop...".to_string(),
                );
            } else {
                self.push_log(
                    LogKind::Info,
                    "no cancellable round found, press Ctrl+C again to exit".to_string(),
                );
            }
            self.ctrl_c_hint_deadline = Some(now + CTRL_C_EXIT_WINDOW);
            return;
        }

        if self
            .ctrl_c_hint_deadline
            .map(|deadline| deadline >= now)
            .unwrap_or(false)
        {
            self.should_quit = true;
            return;
        }

        self.ctrl_c_hint_deadline = Some(now + CTRL_C_EXIT_WINDOW);
        self.push_log(
            LogKind::Info,
            "press Ctrl+C again to exit (or wait to continue)".to_string(),
        );
    }

    /// Esc asks the running round to stop. It never quits the app and never arms the
    /// exit window: both belong to Ctrl+C, and a user reaching for Esc expects neither.
    fn request_esc_interrupt(&mut self) {
        self.request_lease_validation();
        if self.runtime.state.monitor.cancel(&self.session_id) {
            self.turn_was_interrupted = true;
            self.push_log(
                LogKind::Info,
                "interrupt requested, waiting for running round to stop...".to_string(),
            );
            return;
        }
        self.push_log(
            LogKind::Info,
            "no cancellable round found; the thread is finishing on its own".to_string(),
        );
    }

    fn handle_approval_key(&mut self, key: KeyEvent) {
        if self.active_approval.is_none() {
            return;
        }

        match key.code {
            KeyCode::Up => {
                self.approval_selected_index = self.approval_selected_index.saturating_sub(1);
                return;
            }
            KeyCode::Down => {
                self.approval_selected_index = (self.approval_selected_index + 1).min(2);
                return;
            }
            _ => {}
        }

        let Some((response, cancelled)) =
            approval_response_for_key(key.code, self.approval_selected_index)
        else {
            return;
        };

        let Some(request) = self.active_approval.take() else {
            return;
        };

        let _ = request.respond_to.send(response);
        if cancelled {
            self.push_log(
                LogKind::Approval,
                if self.is_zh_language() {
                    format!("已取消本次操作：{}", request.summary)
                } else {
                    format!("cancelled the request: {}", request.summary)
                },
            );
            return;
        }
        match response {
            ApprovalResponse::ApproveOnce => self.push_log(
                LogKind::Approval,
                if self.is_zh_language() {
                    format!("审批通过（仅本次）：{}", request.summary)
                } else {
                    format!("approved once: {}", request.summary)
                },
            ),
            ApprovalResponse::ApproveSession => self.push_log(
                LogKind::Approval,
                if self.is_zh_language() {
                    format!("审批通过（本会话）：{}", request.summary)
                } else {
                    format!("approved for session: {}", request.summary)
                },
            ),
            ApprovalResponse::Deny => {
                let message = if self.is_zh_language() {
                    format!("已拒绝：{}", request.summary)
                } else {
                    format!("denied: {}", request.summary)
                };
                self.note_session_warning(message.as_str());
                self.push_log(LogKind::Approval, message)
            }
        };

        self.active_approval = self
            .approval_queue
            .pop_front()
            .or_else(|| self.thread_registry.take_pending_approval(&self.session_id));
        self.approval_selected_index = 0;
        self.thread_registry.set_status(
            &self.session_id,
            if self.active_approval.is_some() || self.active_inquiry_panel.is_some() {
                super::thread_registry::ThreadRunState::NeedsYou
            } else if self.thread_is_running(&self.session_id) {
                super::thread_registry::ThreadRunState::Working
            } else {
                super::thread_registry::ThreadRunState::Ready
            },
        );
    }

    async fn handle_resume_picker_key(&mut self, key: KeyEvent) -> Result<()> {
        match key.code {
            KeyCode::Esc | KeyCode::Char('h') => {
                self.close_resume_picker();
            }
            KeyCode::Up => self.move_resume_picker_selection(-1),
            KeyCode::Down => self.move_resume_picker_selection(1),
            KeyCode::PageUp => self.move_resume_picker_selection(-8),
            KeyCode::PageDown => self.move_resume_picker_selection(8),
            // Same list bindings as the command center: `k`/`j` move one row,
            // Ctrl+P/Ctrl+N, Ctrl+B/Ctrl+F and Ctrl+K/Ctrl+J page or move.
            KeyCode::Char('k') if key.modifiers.is_empty() => self.move_resume_picker_selection(-1),
            KeyCode::Char('j') if key.modifiers.is_empty() => self.move_resume_picker_selection(1),
            KeyCode::Char('p') | KeyCode::Char('b') if key.modifiers == KeyModifiers::CONTROL => {
                self.move_resume_picker_selection(-8)
            }
            KeyCode::Char('n') | KeyCode::Char('f') if key.modifiers == KeyModifiers::CONTROL => {
                self.move_resume_picker_selection(8)
            }
            KeyCode::Char('k') if key.modifiers == KeyModifiers::CONTROL => {
                self.move_resume_picker_selection(-1)
            }
            KeyCode::Char('j') if key.modifiers == KeyModifiers::CONTROL => {
                self.move_resume_picker_selection(1)
            }
            KeyCode::Home => {
                if let Some(picker) = self.resume_picker.as_mut() {
                    picker.selected = 0;
                }
            }
            KeyCode::End => {
                if let Some(picker) = self.resume_picker.as_mut() {
                    picker.selected = picker.sessions.len().saturating_sub(1);
                }
            }
            // codex 的列表键：数字直接高亮对应行，Enter 确认。
            KeyCode::Char(ch) if key.modifiers.is_empty() && ch.is_ascii_digit() && ch != '0' => {
                if let Some(picker) = self.resume_picker.as_mut() {
                    let index = (ch as usize).saturating_sub('1' as usize);
                    if index < picker.sessions.len() {
                        picker.selected = index;
                    }
                }
            }
            KeyCode::Enter => {
                if let Some(target) = self.selected_resume_session_id() {
                    self.close_resume_picker();
                    self.resume_to_session(target.as_str()).await?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn handle_transcript_focus_key(&mut self, key: KeyEvent) -> bool {
        if key.modifiers.contains(KeyModifiers::CONTROL) && matches!(key.code, KeyCode::Char('c')) {
            return false;
        }
        match key.code {
            KeyCode::Esc => {
                self.focus_area = FocusArea::Input;
                true
            }
            KeyCode::Enter => {
                if !self.toggle_selected_card() && !self.prefill_selected_user_message() {
                    self.focus_area = FocusArea::Input;
                }
                true
            }
            KeyCode::Up => {
                self.move_transcript_selection(-1);
                true
            }
            KeyCode::Down => {
                self.move_transcript_selection(1);
                true
            }
            KeyCode::Left => {
                if !self.set_selected_card_expanded(false) {
                    self.scroll_transcript_up(1);
                }
                true
            }
            KeyCode::Right => {
                if !self.set_selected_card_expanded(true) {
                    self.scroll_transcript_down(1);
                }
                true
            }
            KeyCode::PageUp => {
                self.move_transcript_selection(-8);
                true
            }
            KeyCode::PageDown => {
                self.move_transcript_selection(8);
                true
            }
            KeyCode::Home => {
                self.select_transcript_boundary(true);
                true
            }
            KeyCode::End => {
                self.select_transcript_boundary(false);
                true
            }
            KeyCode::F(3) => {
                self.toggle_focus_area();
                true
            }
            // codex puts transcript search on F3; this client already spent that key on the
            // focus toggle, so the entry point is `/` while the transcript holds the keyboard
            // — where it cannot be mistaken for the draft's slash command.
            KeyCode::Char('/') if Self::transcript_search_opener(key) => {
                self.begin_transcript_search();
                true
            }
            // codex's pager bindings that the transcript focus did not answer:
            // `k`/`j` scroll a row, Space and Ctrl+F/Ctrl+B page, Ctrl+U/Ctrl+D
            // move half a page, and `q` leaves the transcript.
            KeyCode::Char('k') if key.modifiers.is_empty() => {
                self.move_transcript_selection(-1);
                true
            }
            KeyCode::Char('j') if key.modifiers.is_empty() => {
                self.move_transcript_selection(1);
                true
            }
            KeyCode::Char(' ') if key.modifiers.is_empty() => {
                self.move_transcript_selection(8);
                true
            }
            KeyCode::Char(' ') if key.modifiers == KeyModifiers::SHIFT => {
                self.move_transcript_selection(-8);
                true
            }
            KeyCode::Char('f') if key.modifiers == KeyModifiers::CONTROL => {
                self.move_transcript_selection(8);
                true
            }
            KeyCode::Char('b') if key.modifiers == KeyModifiers::CONTROL => {
                self.move_transcript_selection(-8);
                true
            }
            KeyCode::Char('d') if key.modifiers == KeyModifiers::CONTROL => {
                self.move_transcript_selection(4);
                true
            }
            KeyCode::Char('u') if key.modifiers == KeyModifiers::CONTROL => {
                self.move_transcript_selection(-4);
                true
            }
            KeyCode::Char('q') if key.modifiers.is_empty() => {
                self.focus_area = FocusArea::Input;
                true
            }
            _ => false,
        }
    }

    fn prefill_selected_user_message(&mut self) -> bool {
        let Some(index) = self.transcript_selected else {
            return false;
        };
        let Some(entry) = self.logs.get(index) else {
            return false;
        };
        let Some(text) = backtrack_user_text(entry) else {
            return false;
        };
        self.input = text;
        self.input_cursor = self.input.len();
        // A draft that arrives from somewhere else (a card, an editor, another thread) is
        // not the text a gesture was made on, so its marks cannot carry over.
        self.forget_input_gesture();
        self.pending_large_pastes.clear();
        self.history_cursor = None;
        self.history_search = None;
        self.focus_area = FocusArea::Input;
        self.push_log(
            LogKind::Info,
            crate::locale::tr(
                self.display_language.as_str(),
                "已将选中的用户消息填入输入框，可继续编辑后发送",
                "selected user message loaded into input; edit and send",
            ),
        );
        true
    }

    /// Ctrl+O: copy the last assistant reply. The transcript is the source, so
    /// what is copied is exactly what the user sees. The write itself runs off
    /// the event loop; its result log lands on a later frame.
    pub(super) fn copy_last_reply(&mut self) {
        let Some(text) = self
            .logs
            .iter()
            .rev()
            .find(|entry| entry.kind == LogKind::Assistant)
            .map(|entry| entry.text.trim().to_string())
            .filter(|text| !text.is_empty())
        else {
            self.push_log(
                LogKind::Info,
                crate::locale::tr(
                    self.display_language.as_str(),
                    "还没有可复制的回复",
                    "no reply to copy yet",
                ),
            );
            return;
        };
        self.start_clipboard_write(text, ClipboardWriteKind::LastReply);
    }

    /// Begin a clipboard write. One write runs at a time, and a copy that arrives while
    /// one is still running waits in a single slot instead of being dropped: a dropped copy
    /// left the clipboard on the text copied before it, which read as a copy that did
    /// nothing.
    fn start_clipboard_write(&mut self, text: String, kind: ClipboardWriteKind) {
        if self.clipboard_write_rx.is_some() {
            self.pending_clipboard_write = Some((text, kind));
            return;
        }
        let characters = text.chars().count();
        #[cfg(target_os = "windows")]
        {
            // A native SetClipboardData takes microseconds. Finish the copy in
            // the same event as the right click: no task hop, no extra frame,
            // and the reader sees the copy feedback immediately.
            let result = write_system_clipboard_text(text.as_str());
            self.finish_clipboard_write(ClipboardWriteOutcome {
                characters,
                result,
                kind,
            });
        }
        #[cfg(not(target_os = "windows"))]
        {
            let (tx, rx) = tokio::sync::oneshot::channel();
            let frames = self.frame_requester.clone();
            tokio::task::spawn_blocking(move || {
                let result = write_system_clipboard_text(text.as_str());
                let _ = tx.send(ClipboardWriteOutcome {
                    characters,
                    result,
                    kind,
                });
                frames.schedule_frame();
            });
            self.clipboard_write_rx = Some(rx);
        }
    }

    fn poll_clipboard_write(&mut self) {
        let Some(rx) = self.clipboard_write_rx.as_mut() else {
            return;
        };
        let outcome = match rx.try_recv() {
            Ok(outcome) => outcome,
            Err(tokio::sync::oneshot::error::TryRecvError::Empty) => return,
            Err(tokio::sync::oneshot::error::TryRecvError::Closed) => {
                self.clipboard_write_rx = None;
                return;
            }
        };
        self.clipboard_write_rx = None;
        self.finish_clipboard_write(outcome);
    }

    fn finish_clipboard_write(&mut self, outcome: ClipboardWriteOutcome) {
        match outcome.kind {
            #[cfg(not(test))]
            ClipboardWriteKind::Selection => match outcome.result {
                Ok(()) => self.show_copy_feedback(outcome.characters),
                Err(_) => self.show_copy_failure(),
            },
            ClipboardWriteKind::LastReply => match outcome.result {
                Ok(()) => {
                    let chars = outcome.characters;
                    self.push_log(
                        LogKind::Info,
                        crate::locale::tr(
                            self.display_language.as_str(),
                            &format!("已复制最后一条回复（{chars} 字符）"),
                            &format!("copied the last reply ({chars} chars)"),
                        ),
                    );
                }
                Err(error) => {
                    self.push_log(
                        LogKind::Error,
                        crate::locale::tr(
                            self.display_language.as_str(),
                            &format!("复制失败: {error}"),
                            &format!("copy failed: {error}"),
                        ),
                    );
                }
            },
        }
        self.request_redraw();
        // The slot behind the finished write, if any, goes next: the reader's last copy is
        // the one they meant, so it lands after the one that was already running.
        if let Some((text, kind)) = self.pending_clipboard_write.take() {
            self.start_clipboard_write(text, kind);
        }
    }

    /// Ctrl+G: the same external-editor round trip `/edit` performs.
    pub(super) fn open_editor_for_draft(&mut self) {
        let seed = self.input.clone();
        let edited = match crate::open_external_editor(&self.runtime, Some(seed.as_str())) {
            Ok(text) => text,
            Err(err) => {
                self.push_log(LogKind::Error, err.to_string());
                return;
            }
        };
        let cleaned = edited.trim().to_string();
        if cleaned.is_empty() {
            self.push_log(
                LogKind::Info,
                crate::locale::tr(
                    self.display_language.as_str(),
                    "编辑结果为空，已取消",
                    "editor output is empty, cancelled",
                ),
            );
            return;
        }
        self.input = cleaned;
        self.input_cursor = self.input.len();
        // The editor's text replaces the draft wholesale: the gesture that was made on the
        // old bytes goes.
        self.forget_input_gesture();
        self.focus_area = FocusArea::Input;
        self.push_log(
            LogKind::Info,
            crate::locale::tr(
                self.display_language.as_str(),
                "已将编辑器内容回填到输入框",
                "editor content loaded into input box",
            ),
        );
    }

    /// Drop the visible transcript and its derived indices. Ctrl+L and `/clear`
    /// both start from an empty screen.
    pub(super) fn clear_transcript(&mut self) {
        self.logs.clear();
        self.expanded_cards.clear();
        self.search_expanded_cards.clear();
        self.command_log_indices.clear();
        self.tool_log_indices.clear();
        self.pending_temp_tool_cells.clear();
        self.transcript_rows.clear();
        self.invalidate_transcript_metrics();
        self.active_assistant = None;
        self.active_reasoning = None;
        self.reasoning_in_progress = false;
        self.transcript_offset_from_bottom = 0;
        self.transcript_selected = None;
    }

    async fn resume_to_session(&mut self, target: &str) -> Result<()> {
        let cleaned = target.trim();
        if cleaned.is_empty() {
            self.push_log(
                LogKind::Error,
                crate::locale::tr(
                    self.display_language.as_str(),
                    "会话 ID 不能为空",
                    "session id is empty",
                ),
            );
            return Ok(());
        }
        if cleaned == self.session_id {
            if self.is_zh_language() {
                self.push_log(LogKind::Info, format!("当前已处于会话: {cleaned}"));
            } else {
                self.push_log(LogKind::Info, format!("already using session: {cleaned}"));
            }
            return Ok(());
        }

        if !crate::session_exists(&self.runtime, cleaned).await? {
            if self.is_zh_language() {
                self.push_log(LogKind::Error, format!("会话不存在: {cleaned}"));
                self.push_log(LogKind::Info, "提示：使用 /resume 列出可用会话".to_string());
            } else {
                self.push_log(LogKind::Error, format!("session not found: {cleaned}"));
                self.push_log(
                    LogKind::Info,
                    "tip: /resume to list available sessions".to_string(),
                );
            }
            return Ok(());
        }

        self.switch_to_existing_session(cleaned).await?;
        Ok(())
    }

    async fn switch_to_existing_session(&mut self, session_id: &str) -> Result<()> {
        if session_id == self.session_id {
            return Ok(());
        }
        let previous_session_id = self.session_id.clone();
        // The write-access verdict is read first: a thread whose input belongs to an
        // orchestration run opens in read-only watch, honoring the same rule the
        // 服务端 HTTP layer applies. A failed read leaves the thread writable - the
        // engine still enforces its own per-thread rules.
        let watch_only = {
            let catalog = wunder_server::ThreadCatalogService::new((*self.runtime.state).clone());
            catalog
                .write_access(self.runtime.user_id.as_str(), session_id)
                .await
                .ok()
                .filter(|access| !access.writable)
                .and_then(|access| access.reason)
        };
        // Read before moving any visible state: a storage failure leaves it intact.
        // The durable baseline is taken before the history read, so a commit that
        // lands while the transcript loads is folded in (or recognized as already
        // present by the item-identity guard) instead of being skipped.
        let durable_baseline = self.durable_watermark(session_id).await;
        let cached_index = self
            .thread_ui_cache
            .iter()
            .position(|(id, _)| id == session_id);
        if cached_index.is_none()
            && self.thread_ui_cache.len() >= super::thread_registry::MAX_THREAD_PROJECTIONS - 1
        {
            let evict = self
                .thread_ui_cache
                .iter()
                .position(|(id, _)| {
                    !self.thread_is_running(id)
                        && !self.pending_thread_terminals.contains_key(id)
                        && self.thread_registry.pending_approval_count(id) == 0
                })
                .ok_or_else(|| {
                    anyhow!("thread display cache is full; finish a running thread first")
                })?;
            self.thread_ui_cache.remove(evict);
        }
        // Acquire the new lease only after all fallible reads and capacity
        // checks have completed. If another instance owns it, the current
        // thread remains untouched and no lease is leaked on a read error.
        let previous_lease_token = self.open_lease_token;
        if let Err(error) = self.acquire_thread_lease(session_id).await {
            if !crate::thread_in_use(&error) {
                return Err(error);
            }
            // Another instance owns this thread. The thread on screen keeps its
            // lease and its content; the user gets the reason instead of an
            // exit code.
            self.push_thread_busy_notice(session_id);
            return Ok(());
        }
        let history = if cached_index.is_none() {
            match crate::load_session_history_entries(&self.runtime, session_id, 0).await {
                Ok(history) => Some(history),
                Err(error) => {
                    self.release_thread_lease_async(session_id, self.open_lease_token)
                        .await;
                    self.open_lease_token = previous_lease_token;
                    return Err(error);
                }
            }
        } else {
            None
        };

        let target_state = cached_index.and_then(|index| self.thread_ui_cache.remove(index));
        self.thread_registry.save_view_state(
            previous_session_id.as_str(),
            self.input.clone(),
            self.transcript_offset_from_bottom,
        );
        let previous_state = ThreadUiState::take(self);
        self.thread_ui_cache
            .push_back((self.session_id.clone(), previous_state));
        if let Some(request) = self.active_approval.take() {
            self.thread_registry
                .queue_approval(previous_session_id.as_str(), request);
        }
        for request in self.approval_queue.drain(..) {
            self.thread_registry
                .queue_approval(previous_session_id.as_str(), request);
        }
        self.session_id = session_id.to_string();
        // The name belongs to the thread that is now on screen; the store read
        // below replaces the placeholder once the switch has settled.
        self.session_title = crate::CLI_DEFAULT_SESSION_TITLE.to_string();
        self.release_thread_lease_async(&previous_session_id, previous_lease_token)
            .await;
        self.thread_registry.activate(session_id);
        self.busy = self.thread_has_live_work(session_id);
        let (draft, saved_scroll) = self.thread_registry.view_state(session_id);
        self.input = draft;
        self.input_cursor = self.input.len();
        // Switching threads swaps the draft for another thread's, so the gesture made on
        // the previous one is retired rather than re-pointed at unknown bytes.
        self.forget_input_gesture();
        self.pending_large_pastes.clear();
        self.history_cursor = None;
        self.history_search = None;
        self.model_wizard = None;
        self.last_usage = None;
        self.reset_turn_metrics_snapshot();
        self.active_assistant = None;
        self.active_reasoning = None;
        self.stream_saw_output = false;
        self.stream_saw_final = false;
        self.stream_received_content_delta = false;
        self.stream_tool_markup_open = false;
        self.turn_final_answer.clear();
        self.turn_final_stop_reason = None;
        self.tool_phase_notice_emitted = false;
        self.reset_stream_catchup_state();
        self.reset_plain_char_burst();
        self.active_approval = None;
        self.approval_queue.clear();
        self.approval_selected_index = 0;
        self.ctrl_c_hint_deadline = None;
        self.transcript_offset_from_bottom = saved_scroll;
        self.transcript_selected = None;
        self.focus_area = FocusArea::Input;
        self.resume_picker = None;
        self.active_inquiry_panel = None;
        self.inquiry_selected_index = 0;
        self.context_panel = None;
        self.context_unobserved_after_compaction = false;
        if let Some(request) = self.thread_registry.take_pending_approval(session_id) {
            self.active_approval = Some(request);
        }
        self.logs.clear();
        self.expanded_cards.clear();
        self.search_expanded_cards.clear();
        self.command_sessions = CommandSessionDisplayState::default();
        self.command_log_indices.clear();
        self.tool_log_indices.clear();
        self.pending_temp_tool_cells.clear();
        self.transcript_rows.clear();
        self.invalidate_transcript_metrics();

        let restored = if let Some((_, state)) = target_state {
            state.restore(self);
            self.logs.len()
        } else {
            self.restore_transcript_from_history(history.unwrap_or_default())
        };
        while let Some(request) = self.thread_registry.take_pending_approval(session_id) {
            self.approval_queue.push_back(request);
        }
        self.replay_thread_events_if_needed(session_id).await;
        if !self.thread_registry.needs_replay(session_id) {
            for event in self.thread_registry.take_pending_events(session_id, 512) {
                self.apply_stream_event(event);
            }
        }
        self.session_stats = crate::SessionStatsSnapshot::default();
        self.reload_session_stats().await;
        self.refresh_session_title().await;
        if self.is_zh_language() {
            self.push_log(
                LogKind::Info,
                format!("已恢复会话 {}（已恢复 {restored} 条消息）", self.session_id),
            );
        } else {
            self.push_log(
                LogKind::Info,
                format!("resumed session: {} ({restored} messages)", self.session_id),
            );
        }
        self.watch_only_reason = watch_only;
        // Only the thread on screen holds a durable feed. The outgoing thread
        // catches up through the catalog watermark when it is opened again; the
        // incoming one resumes from the baseline above when work is still live.
        self.thread_registry
            .detach_durable_feed(previous_session_id.as_str());
        self.thread_registry
            .mark_durable_applied(session_id, durable_baseline);
        // The visible thread always keeps its durable feed, live work or not: a
        // timer delivery must be able to surface in an idle terminal.
        let from = self.thread_registry.durable_cursor(session_id);
        let target = session_id.to_string();
        self.follow_durable_thread(target.as_str(), from).await;
        self.restore_engine_queue_follow().await;
        if let Some(reason) = self.watch_only_reason.as_deref() {
            self.push_log(
                LogKind::Info,
                read_only_notice(self.is_zh_language(), reason.as_ref()),
            );
        }
        Ok(())
    }

    /// The thread's durable watermark: the tip of `thread_log_changes.change_seq`.
    async fn durable_watermark(&self, session_id: &str) -> i64 {
        let workspace = self.runtime.state.workspace.clone();
        let target = session_id.to_string();
        tokio::task::spawn_blocking(move || {
            workspace
                .latest_thread_change_seq(&target)
                .unwrap_or(0)
                .max(0)
        })
        .await
        .unwrap_or(0)
    }

    /// Attach the runtime's shared durable feeder to one thread (根治方案 M1-C).
    /// `after_seq` is the durable cursor the stream started from (§3.2), so only
    /// commits after that point reach the transcript. Attaching twice replaces the
    /// first feed: a thread never has two writers.
    async fn follow_durable_thread(&mut self, session_id: &str, after_seq: i64) {
        let visible = session_id == self.session_id.as_str();
        if !visible || self.thread_registry.durable_feed_attached(session_id) {
            return;
        }
        let state = self.runtime.state.clone();
        let target = session_id.to_string();
        let feed =
            wunder_server::watch_thread_changes(state, target.clone(), after_seq.max(0), None)
                .await;
        if let Ok(receiver) = feed {
            self.thread_registry.insert_durable_feed(target, receiver);
        }
    }

    /// Re-attach the visible thread's durable feed after it was dropped (idle
    /// catch-up, overflow or a slow fold). A replay in flight already owns the
    /// cursor, so it must not be duplicated by a fresh feeder.
    pub async fn ensure_durable_follow(&mut self) {
        let session = self.session_id.clone();
        if self.thread_registry.durable_feed_attached(&session)
            || self.thread_registry.needs_replay(&session)
        {
            return;
        }
        let from = self.thread_registry.durable_cursor(&session);
        self.follow_durable_thread(session.as_str(), from).await;
    }

    async fn restore_engine_queue_follow(&mut self) {
        let session = self.session_id.clone();
        if self.thread_registry.has_stream(&session) {
            return;
        }
        let pending = self
            .runtime
            .state
            .kernel
            .thread_runtime
            .list_user_queue_tasks(&self.runtime.user_id, &session)
            .await
            .ok()
            .and_then(|payload| payload.get("total").and_then(Value::as_u64))
            .unwrap_or(0);
        if pending == 0 {
            return;
        }
        self.engine_queue_sessions.insert(session.clone());
        let events = self
            .runtime
            .state
            .kernel
            .orchestrator
            .subscribe_thread_live(&session);
        self.attach_engine_stream(session, events);
        self.busy = true;
    }

    pub async fn ensure_engine_queue_follow(&mut self) {
        let session = self.session_id.clone();
        if !self.engine_queue_sessions.contains(&session)
            || self.thread_registry.has_stream(&session)
        {
            return;
        }
        let runtime = self.runtime.state.kernel.thread_runtime.clone();
        let live_work = runtime
            .session_has_live_work(&self.runtime.user_id, &session)
            .await;
        let pending = runtime
            .list_user_queue_tasks(&self.runtime.user_id, &session)
            .await
            .ok()
            .and_then(|payload| payload.get("total").and_then(Value::as_u64))
            .unwrap_or(0);
        if live_work || pending > 0 {
            let events = self
                .runtime
                .state
                .kernel
                .orchestrator
                .subscribe_thread_live(&session);
            self.attach_engine_stream(session, events);
            return;
        }
        self.engine_queue_sessions.remove(&session);
        self.active_stream_sessions.remove(&session);
        self.busy = false;
        self.thread_registry.set_status(
            &session,
            crate::tui::thread_registry::ThreadRunState::Finished,
        );
    }

    /// Whether the visible thread's feed has frames waiting. Used by the idle
    /// tick to wake the render loop for deliveries the user did not type.
    pub fn durable_feed_pending(&self) -> bool {
        self.thread_registry
            .durable_feed_session_ids()
            .iter()
            .any(|id| self.thread_registry.durable_feed_depth(id) > 0)
    }

    /// Fold the durable feed of the thread on screen. Token deltas stay the fast
    /// path; the durable frames are the correctness path, and both land in one
    /// transcript because the fold is keyed by the item's stable identity.
    fn drain_durable_feeds(&mut self) {
        let current = self.session_id.clone();
        for session_id in self.thread_registry.durable_feed_session_ids() {
            if session_id != current {
                // Only the visible thread is folded; an away thread catches up
                // through the catalog watermark when it is opened again.
                self.thread_registry
                    .detach_durable_feed(session_id.as_str());
                continue;
            }
            let mut frames: Vec<Value> = Vec::with_capacity(DURABLE_FEED_FRAMES_PER_TICK);
            let mut reload_snapshot = false;
            let mut lost = false;
            while frames.len() < DURABLE_FEED_FRAMES_PER_TICK {
                let received = self
                    .thread_registry
                    .durable_feed_receiver_mut(session_id.as_str())
                    .map(|receiver| receiver.try_recv());
                match received {
                    Some(Ok(ThreadChangeFrame::Change { event, data, .. })) => {
                        frames.push(json!({"event": event, "data": data}));
                    }
                    // The durable window was trimmed, or this client fell too far
                    // behind: both resolve to the atomic snapshot (I5/§3.4).
                    Some(Ok(ThreadChangeFrame::SnapshotRequired { .. }))
                    | Some(Ok(ThreadChangeFrame::Overflow { .. })) => {
                        reload_snapshot = true;
                        break;
                    }
                    Some(Err(TryRecvError::Empty)) => break,
                    Some(Err(TryRecvError::Disconnected)) | None => {
                        lost = true;
                        break;
                    }
                }
            }
            if !frames.is_empty() {
                let session = session_id.clone();
                self.apply_durable_heal_frames(session.as_str(), &frames);
            }
            if reload_snapshot || lost {
                self.thread_registry
                    .detach_durable_feed(session_id.as_str());
                if reload_snapshot {
                    self.thread_registry
                        .demand_durable_replay(session_id.as_str());
                }
                return;
            }
            if self.thread_registry.durable_feed_depth(session_id.as_str())
                >= DURABLE_FEED_SLOW_DEPTH
            {
                // Slow client: stop subscribing and take one bounded replay pass
                // from the durable cursor this fold already advanced.
                self.thread_registry
                    .detach_durable_feed(session_id.as_str());
                self.thread_registry
                    .demand_durable_replay(session_id.as_str());
                return;
            }
            // An idle thread keeps its feeder attached on purpose. A timer
            // delivery can land while nobody is typing, and the only way the TUI
            // learns about it is this feed; the feeder waits on the change hub
            // instead of polling, so an attached idle feed costs no frames.
        }
    }

    async fn replay_thread_events_if_needed(&mut self, session_id: &str) {
        if !self.thread_registry.needs_replay(session_id) {
            return;
        }
        // I6: only one outstanding durable replay per suppression window.
        if self
            .thread_registry
            .replay_in_suppression_window(session_id)
        {
            return;
        }
        let after_seq = self.thread_registry.durable_cursor(session_id);
        self.thread_registry.mark_durable_replay_attempt(session_id);
        // Durable pages come from the directory façade, the single place that knows
        // how to page ThreadLog frames by `change_seq`.
        let catalog = wunder_server::ThreadCatalogService::new((*self.runtime.state).clone());
        let target = session_id.to_string();
        let mut cursor = after_seq;
        for _ in 0..MAX_REPLAY_PAGES {
            let records = match catalog
                .changes(&target, cursor, REPLAY_PAGE_SIZE as i64)
                .await
            {
                Ok(records) => records,
                // Retain the cursor: a failed read must never acknowledge replay.
                Err(_) => return,
            };
            if records.is_empty() {
                // Caught up to the durable tip.
                self.thread_registry.clear_replay(session_id);
                return;
            }
            // I5 snapshot guard: the durable window was trimmed; reload the
            // atomic snapshot instead of guessing at a cursor.
            if records.iter().any(|record| {
                record.get("event").and_then(Value::as_str) == Some("thread_snapshot_required")
            }) {
                self.notify_replay_history_expired(session_id);
                if self.reload_transcript_from_snapshot(session_id).await {
                    self.thread_registry.clear_replay(session_id);
                }
                return;
            }
            let mut progressed = false;
            for record in &records {
                let frame_cursor = record
                    .get("data")
                    .and_then(|data| data.get("cursor"))
                    .and_then(Value::as_i64)
                    .unwrap_or(cursor);
                if frame_cursor > cursor {
                    cursor = frame_cursor;
                    progressed = true;
                }
            }
            // Heal durable frames into the transcript: only item_upsert frames
            // embed the authoritative item content/reasoning; text_block frames
            // are durable but are skipped here per I3 (they are recovered through
            // the item payload).
            self.apply_durable_heal_frames(session_id, &records);
            if progressed {
                self.thread_registry
                    .mark_durable_applied(session_id, cursor);
            }
            // A short or non-progressing page means we reached the durable tip.
            if records.len() < REPLAY_PAGE_SIZE || !progressed {
                self.thread_registry.clear_replay(session_id);
                return;
            }
        }
        // Bounded loop exhausted: keep needs_replay so the next resume retries,
        // but retain the cursor so we never acknowledge more than we applied.
    }

    /// I5: rebuild the transcript from the atomic `{cursor,turns,items,blocks}`
    /// snapshot (one read transaction) when the durable change window was
    /// trimmed. Returns true when the replay signal is resolved: the snapshot
    /// was applied, or it is stale relative to the local cursor so there is
    /// nothing left to replay. A failed read returns false and retains the
    /// cursor so a later resume retries.
    async fn reload_transcript_from_snapshot(&mut self, session_id: &str) -> bool {
        let user_id = self.runtime.user_id.clone();
        let workspace = self.runtime.state.workspace.clone();
        let target = session_id.to_string();
        let page = tokio::task::spawn_blocking(move || {
            workspace.try_load_thread_snapshot(&user_id, &target)
        })
        .await;
        let snapshot = match page {
            Ok(Ok(snapshot)) => snapshot,
            _ => return false,
        };
        let cursor = snapshot.get("cursor").and_then(Value::as_i64).unwrap_or(0);
        if cursor <= 0 {
            return false;
        }
        if cursor < self.thread_registry.durable_cursor(session_id) {
            // The snapshot predates what this projection already applied;
            // keep local state and continue from the durable watermark.
            return true;
        }
        let history = snapshot_history_records(&snapshot);
        self.logs.clear();
        self.expanded_cards.clear();
        self.search_expanded_cards.clear();
        self.active_assistant = None;
        self.active_reasoning = None;
        // The transcript is rebuilt from an atomic snapshot; drop the per-projection
        // durable healing state so a later watch re-establishes from the snapshot.
        self.thread_registry.clear_durable_heal_state(session_id);
        self.restore_transcript_from_history(history);
        self.thread_registry
            .mark_durable_applied(session_id, cursor);
        true
    }

    /// Heal durable `item_upsert` frames into the transcript. An `item_upsert`
    /// payload is the complete committed `thread_items` row (根治方案 I1), so the
    /// text is authoritative and the identity is stable; snapshot recovery reads
    /// the same row shape through the same projection. Only assistant and reasoning
    /// bodies are healed here — tool, approval and model-private items stay in
    /// storage and degrade to the readable transcript text.
    fn apply_durable_heal_frames(&mut self, session_id: &str, frames: &[Value]) {
        for record in frames {
            let Some(data) = record.get("data") else {
                continue;
            };
            let cursor = data.get("cursor").and_then(Value::as_i64).unwrap_or(0);
            if cursor > 0 {
                self.thread_registry
                    .mark_durable_applied(session_id, cursor);
            }
            if data.get("change_type").and_then(Value::as_str) != Some("item_upsert") {
                continue;
            }
            let Some(row) = data.get("payload") else {
                continue;
            };
            let Some(item_id) = row.get("item_id").and_then(Value::as_str) else {
                continue;
            };
            let Some(history_record) = item_row_history_record(row) else {
                continue;
            };
            for (kind, text) in record_transcript_lines(&history_record) {
                if matches!(kind, LogKind::Assistant | LogKind::Reasoning) {
                    self.heal_durable_line(kind, text.as_str(), item_id);
                }
            }
        }
    }

    fn notify_replay_history_expired(&mut self, session_id: &str) {
        if self.session_id != session_id {
            return;
        }
        let message = if self.is_zh_language() {
            "该线程的实时事件已超出保留期，无法回放此前的运行记录；当前显示会话历史中保留的消息。"
                .to_string()
        } else {
            "this thread's stream events passed the retention window and cannot be replayed; only retained conversation history is shown".to_string()
        };
        self.note_session_warning(message.as_str());
        self.push_log(LogKind::Info, message);
    }

    fn restore_transcript_from_history(&mut self, history: Vec<Value>) -> usize {
        let mut restored = 0usize;
        for record in history {
            let Some(role) = record.get("role").and_then(Value::as_str) else {
                continue;
            };
            if role == "user" || role == "assistant" {
                for (kind, text) in record_transcript_lines(&record) {
                    self.push_log(kind, text);
                    restored = restored.saturating_add(1);
                }
                continue;
            }

            let content = history_content_to_text(record.get("content"));
            match role {
                "tool" => {
                    if self.restore_tool_card_from_history(&record) {
                        restored = restored.saturating_add(1);
                        continue;
                    }
                    let cleaned = content.trim();
                    if !cleaned.is_empty() {
                        let (preview, truncated) = truncate_by_chars(cleaned, 500);
                        let mut line = format!("[history] {preview}");
                        if truncated {
                            line.push_str(" ...");
                        }
                        self.push_log(LogKind::Tool, line);
                        restored = restored.saturating_add(1);
                    }
                }
                _ => {
                    let cleaned = content.trim();
                    if !cleaned.is_empty() {
                        self.push_log(LogKind::Info, format!("[{role}] {cleaned}"));
                        restored = restored.saturating_add(1);
                    }
                }
            }
        }

        if restored == 0 {
            self.push_log(
                LogKind::Info,
                crate::locale::tr(
                    self.display_language.as_str(),
                    "当前会话暂无历史消息",
                    "history is empty for this session",
                ),
            );
        }
        restored
    }

    /// Rebuild the card a finished tool call had while it ran. A durable tool
    /// item keeps its tool name, arguments and result payload, so the builders
    /// the live stream uses produce the same card on resume instead of a raw
    /// `[history] ...` text preview. A record with no tool name (the plain
    /// model-message form) returns false and keeps that fallback.
    fn restore_tool_card_from_history(&mut self, record: &Value) -> bool {
        let Some(tool) = ["tool", "tool_name", "name"]
            .iter()
            .find_map(|key| record.get(*key).and_then(Value::as_str))
            .map(str::trim)
            .filter(|name| !name.is_empty())
        else {
            return false;
        };
        let is_zh = self.is_zh_language();
        // A finished write lands on the diff card, exactly as the live stream
        // routes it; a failed write keeps the tool card that can show the error.
        let landed = record
            .get("ok")
            .or_else(|| record.get("result").and_then(|value| value.get("ok")))
            .and_then(Value::as_bool)
            .unwrap_or(true);
        if is_apply_patch_tool_name(tool)
            || (crate::tool_presentation::is_write_tool_name(tool) && landed)
        {
            let special = build_completed_patch_log(record, is_zh);
            let text = special.summary_text();
            self.push_special_log(LogKind::Tool, text, special);
            return true;
        }
        if is_execute_command_tool_name(tool) {
            if let Some(special) = build_completed_command_log(record, is_zh) {
                let text = special.summary_text();
                self.push_special_log(LogKind::Tool, text, special);
                return true;
            }
            // The same fallback the live stream uses for a command that never
            // reported output: a failed call turns its head line into an error.
            let mut lines = format_tool_result_lines(tool, record, is_zh);
            let head_kind = if crate::render::tool_result_failed(record) {
                LogKind::Error
            } else {
                LogKind::Tool
            };
            if !lines.is_empty() {
                let head = lines.remove(0);
                self.push_log(head_kind, head);
            }
            for line in lines {
                self.push_log(LogKind::Tool, line);
            }
            return true;
        }
        let special = build_completed_tool_log(tool, record, is_zh, None);
        let text = special.summary_text();
        self.push_special_log(LogKind::Tool, text, special);
        true
    }

    pub fn on_mouse(&mut self, mouse: MouseEvent) {
        if self.trajectory_view_open() {
            self.trajectory_mouse(mouse);
            return;
        }
        if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Right)) {
            // The right button copies what is marked, the way a terminal does it, and only
            // reaches for the clipboard when nothing is. Either region's mark goes through
            // the same clipboard channel as the other.
            //
            // Which mark a click copies follows the pointer when both regions carry one. A
            // lone mark answers wherever the click lands: the reader marked it, so a right
            // click anywhere in the app means "copy that", and a mark that a drag carried
            // outside its own band is still copyable.
            let input_mark = self.has_input_selection();
            let transcript_mark = self
                .transcript_selection
                .is_some_and(|selection| selection.carries_text());
            let on_composer = self.mouse_in_composer_region(&mouse);
            let on_transcript = self.mouse_on_transcript_band(&mouse);
            if input_mark && (on_composer || !transcript_mark) {
                self.copy_input_selection();
                return;
            }
            if transcript_mark && (on_transcript || !input_mark) {
                self.copy_transcript_selection();
                return;
            }
            if self.transcript_search_is_editing() {
                self.cancel_transcript_search();
            }
            self.focus_area = FocusArea::Input;
            self.paste_from_system_clipboard();
            return;
        }

        // One wheel path for the whole app, deliberately not gated on a hit rect.
        // A gated notch dies when the regions have not been painted yet, when a
        // popup changed the layout, or when a console reports wheel coordinates
        // that do not line up with the last frame. With capture enabled that is
        // fatal: the console has already given up its own scrollback scrolling,
        // so a dropped notch leaves the reader with a completely dead wheel.
        // The transcript is the default owner; only a composer that can actually
        // move its own band takes the notch away from it.
        if let Some(direction) = wheel_direction(mouse.kind) {
            let rows = self.wheel.notch(direction);
            if rows == 0 {
                return;
            }
            self.pause_transcript_selection_autoscroll();
            if self.transcript_view_open() {
                self.scroll_transcript_view(rows);
                return;
            }
            // Native mode belongs to the console: its scrollback wheel is the
            // only one reading, so an unexpected event must not double-scroll.
            if self.mouse_capture_refused || !self.mouse_mode.captures_mouse() {
                return;
            }
            // A one-line draft cannot scroll: fall through to the transcript
            // instead of swallowing the notch.
            if self.mouse_in_composer_region(&mouse)
                && self.scroll_input_at_pointer(rows.signum() as i32)
            {
                return;
            }
            self.scroll_transcript_by(rows);
            return;
        }

        if self.transcript_view_open() {
            return;
        }

        // Native mode leaves the pointer to the terminal; no capture means no events,
        // and saying so here keeps a stale event from moving anything.
        if !self.mouse_mode.captures_mouse() {
            return;
        }

        // The gap answers before either region: its rectangle is the one the last frame
        // painted, so a hidden control — which paints no rectangle at all — cannot take
        // the click meant for the transcript or the draft under it.
        if self.handle_gap_mouse(&mouse) {
            return;
        }

        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => self.handle_pointer_press(&mouse),
            MouseEventKind::Drag(MouseButton::Left) => self.handle_pointer_drag(&mouse),
            MouseEventKind::Up(MouseButton::Left) => self.handle_pointer_release(),
            _ => {}
        }
    }

    /// Signed wheel delta to a transcript move. The wheel owns a single signed
    /// row count; turning it into two separate clamped moves here keeps the
    /// tail-follow boundary identical for mouse and keyboard scrolling.
    fn scroll_transcript_by(&mut self, rows: isize) {
        let lines = rows.unsigned_abs().min(usize::from(u16::MAX)) as u16;
        if rows < 0 {
            self.scroll_transcript_up(lines);
        } else {
            self.scroll_transcript_down(lines);
        }
    }

    /// A surface above the transcript owns the screen: a click there must not fall
    /// through to the cards hidden underneath it.
    fn modal_surface_open(&mut self) -> bool {
        self.trajectory_view_open()
            || self.context_panel_open()
            || self.command_center.is_some()
            || self.resume_picker.is_some()
            || self.shortcuts_visible
            || self.active_approval.is_some()
            || self.active_remote_approval.is_some()
            || self.active_inquiry_panel.is_some()
            || !self.popup_view().lines.is_empty()
    }

    /// Where a press lands. The composer answers first, the way codex routes the textarea
    /// ahead of the transcript: a click inside it puts the caret under the pointer.
    /// Otherwise the transcript row owns a card, and the card's last row is its disclosure
    /// control, so that click folds or unfolds; a second or third click on text picks up
    /// the word or the line instead, and a shift+click moves only the free end of a range
    /// the reader already has.
    fn handle_pointer_press(&mut self, mouse: &MouseEvent) {
        if self.modal_surface_open() {
            return;
        }
        // Ctrl+click is the link gesture, the way codex routes it: it opens what is under
        // the pointer and claims nothing else.
        if mouse
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::SUPER)
        {
            if let Some(point) = self.transcript_point(mouse) {
                let url = {
                    let lines = self.transcript_window_lines();
                    self.url_at_point(lines, point)
                };
                if let Some(url) = url {
                    self.open_transcript_url(url);
                }
            }
            return;
        }
        if self.mouse_in_composer_region(mouse) {
            // The composer answers first and counts its own clicks: a double click here
            // never chains with one in the transcript, and the gesture is cut before the
            // caret is placed, so the second press takes a word and the third a line.
            if self.transcript_search_is_editing() {
                self.cancel_transcript_search();
            }
            self.focus_area = FocusArea::Input;
            self.transcript_selection = None;
            if let Some(hit) = self.input_hit(mouse) {
                let clicks = self.count_input_click(hit.row, hit.column);
                self.press_input_at(hit, clicks);
            } else {
                self.reset_input_clicks();
                self.clear_input_selection();
            }
            self.request_redraw();
            return;
        }
        if !self.mouse_on_transcript_band(mouse) {
            return;
        }
        let Some(point) = self.transcript_point(mouse) else {
            return;
        };
        // Pointer selection does not move keyboard focus or the keyboard's selected card.
        // In particular, a following `/` still belongs to the composer, not transcript search.
        self.clear_input_selection();
        // Shift+click extends, it does not restart: the anchor stays where the reader put
        // it. codex also drops the click counter here, so a shift+click never feeds a
        // double or triple click, and it never reaches for a disclosure row (exactly
        // codex's rule that only a plain click toggles a card).
        if mouse.modifiers == KeyModifiers::SHIFT {
            self.reset_pointer_clicks();
            if self.has_selection_range() {
                self.extend_selection_at(point);
                self.request_redraw();
            }
            return;
        }
        self.transcript_selection = None;
        if let Some(index) = self.transcript_hit.rows.get(point.row).copied().flatten() {
            let next = self
                .transcript_hit
                .rows
                .get(point.row + 1)
                .copied()
                .flatten();
            let is_card_last_row = next.is_none_or(|next| next != index);
            if is_card_last_row && self.toggle_card(index) {
                self.reset_pointer_clicks();
                return;
            }
        }
        let clicks = self.count_pointer_click(point);
        self.begin_selection_at(point, clicks);
        self.note_transcript_selection_pointer(mouse);
        self.request_redraw();
    }

    /// The raw hit of a pointer on the current window: a document row of that window and
    /// a display column inside it. The gesture turns it into a stable address straight
    /// away, so nothing downstream may keep this row.
    fn transcript_point(&self, mouse: &MouseEvent) -> Option<WindowPoint> {
        let row = self.transcript_row_at(self.transcript_mouse_region, mouse.row)?;
        if row >= self.transcript_hit.rows.len() {
            return None;
        }
        // A pointer on the margin still names the row's first or last cell, so a drag
        // that starts or ends beside the text selects whole lines instead of nothing.
        let column = usize::from(mouse.column.saturating_sub(self.transcript_mouse_region.x)).min(
            usize::from(self.transcript_mouse_region.width.saturating_sub(1)),
        );
        Some(WindowPoint { row, column })
    }

    fn reset_pointer_clicks(&mut self) {
        self.pointer_click_at = None;
        self.pointer_click_count = 0;
        self.pointer_click_row = 0;
        self.pointer_click_column = 0;
    }

    /// Presses within the double-click window and on the same cell count up; anything
    /// else restarts the count.
    fn count_pointer_click(&mut self, point: WindowPoint) -> u8 {
        let repeated = self.pointer_click_at.is_some_and(|at| {
            Instant::now().saturating_duration_since(at).as_millis() < 400
                && self.pointer_click_row == point.row
                && self.pointer_click_column == point.column
        });
        self.pointer_click_count = if repeated {
            (self.pointer_click_count + 1).min(3)
        } else {
            1
        };
        self.pointer_click_at = Some(Instant::now());
        self.pointer_click_row = point.row;
        self.pointer_click_column = point.column;
        self.pointer_click_count
    }

    /// Extend a drag over the transcript, or keep moving the caret when it started in the
    /// composer. The moving end takes a stable address, so a drag that runs while the
    /// window is sliding underneath it still marks the text it started on.
    fn handle_pointer_drag(&mut self, mouse: &MouseEvent) {
        if self
            .transcript_selection
            .as_ref()
            .is_some_and(|selection| selection.dragging)
        {
            self.note_transcript_selection_pointer(mouse);
            if self.transcript_selection_autoscroll_active() {
                self.tick_transcript_selection_autoscroll();
                self.request_redraw();
                return;
            }
            let Some(point) = self.transcript_point(mouse) else {
                return;
            };
            if self.extend_selection_at(point) {
                self.request_redraw();
            }
            return;
        }
        if self
            .input_selection
            .as_ref()
            .is_some_and(|selection| selection.dragging)
            && self.drag_input_to(mouse)
        {
            self.request_redraw();
        }
    }

    /// A release only ends the drag: the mark stays where the reader put it and the
    /// clipboard is left alone. Marking text is a reading gesture — the reader says when
    /// it becomes a copy, with a right click on the mark (the right button's own path in
    /// `on_mouse`). A release that never moved is a plain click and gives the composer
    /// its gesture back.
    fn handle_pointer_release(&mut self) {
        if let Some(selection) = self.transcript_selection.as_mut() {
            if selection.dragging {
                selection.dragging = false;
                selection.pointer = None;
                return;
            }
        }
        self.release_input_gesture();
    }

    /// Open what a Ctrl+click landed on. A link that silently does nothing reads as a
    /// broken client, so a refusal goes on the transcript.
    fn open_transcript_url(&mut self, url: String) {
        if let Err(error) = open_url_in_browser(url.as_str()) {
            let hint = crate::locale::tr(
                self.display_language.as_str(),
                "打开链接失败",
                "could not open the link",
            );
            self.push_log(LogKind::Error, format!("{hint}: {error}"));
        }
        self.request_redraw();
    }

    /// Borrow the cached logical lines. Copying a selection, picking a word and
    /// resolving a URL used to clone every line of the visible window first.
    fn transcript_window_lines(&self) -> &[Line<'static>] {
        self.transcript_render_cache
            .as_ref()
            .map(|cache| cache.lines.as_slice())
            .unwrap_or_default()
    }

    /// Copy the marked range. A successful copy says nothing on the transcript: the mark
    /// is the feedback, and a log line here would rebuild the window and erase it. The
    /// gap row above the draft carries the count instead, for a moment.
    fn copy_transcript_selection(&mut self) {
        let text = self.transcript_document_selection_text();
        self.publish_clipboard_text(text.as_str());
    }

    /// The one selection clipboard channel. On Windows the native write completes
    /// in this event; other platforms still run beside the event loop so a slow
    /// clipboard owner cannot freeze pointer and keyboard handling. Tests use the
    /// synchronous `CLIPBOARD_WRITER` seam instead of touching the machine clipboard.
    fn publish_clipboard_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        #[cfg(not(test))]
        self.start_clipboard_write(text.to_string(), ClipboardWriteKind::Selection);
        #[cfg(test)]
        {
            let writer = *CLIPBOARD_WRITER
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let outcome = match writer {
                Some(write) => write(text),
                None => Ok(()),
            };
            match outcome {
                Ok(()) => self.show_copy_feedback(text.chars().count()),
                Err(_) => self.show_copy_failure(),
            }
        }
        self.request_redraw();
    }

    pub async fn submit_line(&mut self, line: String) -> Result<()> {
        if !self.hold_thread_lease_for_send().await? {
            self.restore_draft(line);
            return Ok(());
        }
        self.flush_pending_paste();
        self.sync_attachment_placeholders();
        let visible_line = line.trim_end().to_string();
        let expanded_line =
            expand_large_paste_placeholders(visible_line.as_str(), &self.pending_large_pastes);
        self.pending_large_pastes.clear();
        if self.model_wizard.is_some() {
            return self.handle_model_wizard_input(expanded_line.trim()).await;
        }
        self.shortcuts_visible = false;
        self.resume_picker = None;
        self.focus_area = FocusArea::Input;

        self.drain_pending_attachment_paths().await;
        self.sync_attachment_placeholders();

        let has_attachments = !self.pending_attachments.is_empty();
        let mut prompt = strip_attachment_placeholders(
            expanded_line.as_str(),
            self.pending_attachments.as_slice(),
        )
        .trim_end()
        .to_string();
        let mut user_echo = visible_line;
        if prompt.trim().is_empty() && !has_attachments {
            return Ok(());
        }
        let is_command = slash_command::is_command_input(&prompt);
        let inquiry_turn_id = self
            .active_inquiry_panel
            .as_ref()
            .filter(|_| !is_command)
            .and_then(|panel| panel.inquiry_turn_id.clone());
        if let Some(converted) = self.try_convert_inquiry_input(prompt.as_str()) {
            if converted.trim().is_empty() && !has_attachments {
                return Ok(());
            }
            prompt = converted.clone();
            if !has_attachments {
                user_echo = converted;
            }
        } else if self.active_inquiry_panel.is_some() && !is_command {
            self.active_inquiry_panel = None;
            self.inquiry_selected_index = 0;
        }

        self.scroll_transcript_to_bottom();
        self.track_popup_tokens_from_text(prompt.as_str());

        if is_command {
            return self.handle_slash_command(prompt.trim().to_string()).await;
        }
        // `!<command>` runs a shell command directly, without spending a model
        // turn on it (codex's shell escape).
        if let Some(command) = prompt.trim_start().strip_prefix('!') {
            let command = command.trim().to_string();
            if !command.is_empty() {
                if !prompt.trim().is_empty() {
                    self.push_history(user_echo.trim());
                }
                self.run_direct_shell_command(command, user_echo.trim().to_string())
                    .await;
                return Ok(());
            }
        }
        if !prompt.trim().is_empty() {
            self.push_history(user_echo.trim());
        }

        let request_attachments =
            crate::attachments::to_request_attachments(&self.pending_attachments);
        if let Err(err) = crate::input_guard::validate_request_text_input_size(
            self.display_language.as_str(),
            prompt.as_str(),
            request_attachments.as_deref(),
        ) {
            self.push_log(LogKind::Error, err.to_string());
            return Ok(());
        }

        // A follow-up typed mid-turn is not a mistake and is never dropped: hold
        // it and send it the moment the turn on screen settles (codex's queued
        // prompt). The running card's state is left exactly as it is, so the
        // queue costs this turn nothing.
        if self.thread_is_running(self.session_id.as_str()) {
            self.enqueue_prompt(prompt, user_echo, request_attachments, inquiry_turn_id);
            return Ok(());
        }

        self.last_usage = None;
        self.stream_saw_output = false;
        self.stream_saw_final = false;
        self.stream_received_content_delta = false;
        self.stream_tool_markup_open = false;
        self.turn_final_answer.clear();
        self.turn_final_stop_reason = None;
        self.tool_phase_notice_emitted = false;
        self.clear_cloud_error_notice();
        self.start_stream_request(prompt, user_echo, request_attachments, inquiry_turn_id)
            .await?;
        self.clear_pending_attachments();
        Ok(())
    }

    /// Hold one follow-up until the thread frees. The transcript says what is
    /// waiting and where in line it stands, so the user never has to guess whether
    /// the message was taken; the oldest entry leaves the queue on the next idle
    /// tick, in the order it was typed.
    fn enqueue_prompt(
        &mut self,
        prompt: String,
        user_echo: String,
        attachments: Option<Vec<wunder_server::schemas::AttachmentPayload>>,
        inquiry_turn_id: Option<String>,
    ) {
        const MAX_QUEUED_PROMPTS: usize = 8;
        let is_zh = self.is_zh_language();
        if self.queued_prompts.len() >= MAX_QUEUED_PROMPTS {
            self.push_log(
                LogKind::Error,
                if is_zh {
                    format!("排队已达上限（{MAX_QUEUED_PROMPTS} 条），这条消息没有加入队列")
                } else {
                    format!(
                        "queue is full ({MAX_QUEUED_PROMPTS} items); this message was not queued"
                    )
                },
            );
            return;
        }
        let position = self.queued_prompts.len() + 1;
        let preview = queued_prompt_preview(prompt.as_str());
        self.queued_prompts.push_back(QueuedPrompt {
            prompt,
            user_echo,
            attachments,
            inquiry_turn_id,
        });
        self.push_log(
            LogKind::Info,
            if is_zh {
                format!("等待发送 {position} 条：{preview} · ↑ 编辑 · Ctrl+S 立即发送")
            } else {
                format!("waiting to send #{position}: {preview} · ↑ edit · Ctrl+S send now")
            },
        );
        self.request_redraw();
    }

    /// Up / Alt+Up: pull the newest queued follow-up back into the composer, the way
    /// codex's edit_queued_message does, so a message typed too early can be
    /// changed instead of cancelled.
    fn edit_last_queued_prompt(&mut self) {
        let is_zh = self.is_zh_language();
        let Some(last) = self.queued_prompts.pop_back() else {
            return;
        };
        if !self.input.trim().is_empty() {
            self.input.push('\n');
        }
        self.input.push_str(last.user_echo.as_str());
        self.input_cursor = self.input.len();
        self.forget_input_gesture();
        let note = if last.attachments.is_some_and(|items| !items.is_empty()) {
            if is_zh {
                "已取回最后一条排队消息；附件需要重新添加"
            } else {
                "pulled back the last queued message; re-add its attachments"
            }
        } else if is_zh {
            "已取回最后一条排队消息"
        } else {
            "pulled back the last queued message"
        };
        self.push_log(LogKind::Info, note.to_string());
        self.request_redraw();
    }

    fn has_immediate_send_action(&self) -> bool {
        !self.input.trim().is_empty()
            || !self.queued_prompts.is_empty()
            || self
                .engine_queue_sessions
                .contains(self.session_id.as_str())
    }

    async fn send_queued_prompt_now(&mut self) -> Result<()> {
        if !self.input.trim().is_empty() {
            let draft = std::mem::take(&mut self.input);
            self.input_cursor = 0;
            self.submit_line(draft).await?;
        }
        if !self.queued_prompts.is_empty() {
            if self.thread_is_running(self.session_id.as_str()) {
                // This is an explicit interjection, not Esc: the queue must stay
                // intact and the oldest follow-up dispatches as soon as the old
                // execution settles instead of returning to the composer.
                self.turn_was_interrupted = false;
                self.runtime
                    .state
                    .kernel
                    .thread_runtime
                    .interject_session(&self.runtime.user_id, &self.session_id, "user_interject")
                    .await?;
                self.push_log(
                    LogKind::Info,
                    crate::locale::tr(
                        self.display_language.as_str(),
                        "正在中断当前轮次并立即发送最早的排队消息",
                        "interrupting the current turn to send the oldest queued message now",
                    )
                    .to_string(),
                );
            } else {
                self.flush_queued_prompts().await;
            }
            self.request_redraw();
            return Ok(());
        }
        if self
            .engine_queue_sessions
            .contains(self.session_id.as_str())
        {
            let payload = self
                .runtime
                .state
                .kernel
                .thread_runtime
                .list_user_queue_tasks(&self.runtime.user_id, &self.session_id)
                .await?;
            if let Some(queue_id) = payload
                .get("items")
                .and_then(Value::as_array)
                .and_then(|items| items.first())
                .and_then(|item| item.get("queue_id"))
                .and_then(Value::as_str)
            {
                self.runtime
                    .state
                    .kernel
                    .thread_runtime
                    .prioritize_queued_task(&self.runtime.user_id, &self.session_id, queue_id)
                    .await?;
                self.push_log(
                    LogKind::Info,
                    crate::locale::tr(
                        self.display_language.as_str(),
                        "已将最早的排队消息提到立即执行",
                        "moved the oldest queued message to immediate execution",
                    )
                    .to_string(),
                );
                self.request_redraw();
            }
        }
        Ok(())
    }

    /// A turn the user stopped does not hand its queued follow-ups to the engine: the
    /// queue comes back down into the composer instead, joined by newlines in the order
    /// it was typed and with the current draft last. That is codex's
    /// `on_interrupted_turn`: an interrupt means "hold on", so the next message must
    /// wait for a human keypress rather than fire the instant the interrupted stream
    /// closes. Attachment payloads cannot be spelled back into text, so a queued turn
    /// that carried them says so and asks for them again.
    ///
    /// Returns whether anything was restored.
    fn restore_queued_prompts_into_draft(&mut self) -> bool {
        if self.queued_prompts.is_empty() {
            return false;
        }
        let is_zh = self.is_zh_language();
        let mut restored: Vec<String> = Vec::new();
        let mut with_attachments = 0usize;
        while let Some(queued) = self.queued_prompts.pop_front() {
            if queued
                .attachments
                .as_ref()
                .is_some_and(|items| !items.is_empty())
            {
                with_attachments += 1;
            }
            restored.push(queued.prompt);
        }
        let count = restored.len();
        let draft = std::mem::take(&mut self.input);
        if !draft.trim().is_empty() {
            restored.push(draft);
        }
        self.input = restored.join("\n");
        // The caret belongs at the end of the text it just received, and no gesture
        // mark or scroll offset from before the interrupt still names a live byte.
        self.input_cursor = self.input.len();
        self.input_scroll = None;
        self.forget_input_gesture();
        let note = if is_zh {
            if with_attachments > 0 {
                format!("本轮已中断：{count} 条排队消息已放回输入区，附件需要重新添加")
            } else {
                format!("本轮已中断：{count} 条排队消息已放回输入区，修改后回车再发送")
            }
        } else if with_attachments > 0 {
            format!(
                "turn interrupted: {count} queued message(s) went back into the composer; re-add their attachments"
            )
        } else {
            format!(
                "turn interrupted: {count} queued message(s) went back into the composer; edit, then press enter"
            )
        };
        self.push_log(LogKind::Info, note);
        self.request_redraw();
        true
    }

    /// Send the oldest queued follow-up once nothing is running on this thread.
    /// The idle tick calls this, so a turn that ends without a keystroke still
    /// lets the queue advance.
    pub async fn flush_queued_prompts(&mut self) {
        if self.queued_prompts.is_empty() || self.thread_is_running(self.session_id.as_str()) {
            return;
        }
        let Some(next) = self.queued_prompts.pop_front() else {
            return;
        };
        let remaining = self.queued_prompts.len();
        let is_zh = self.is_zh_language();
        let preview = queued_prompt_preview(next.prompt.as_str());
        self.push_log(
            LogKind::Info,
            if is_zh {
                if remaining > 0 {
                    format!("发送排队消息：{preview} · 还剩 {remaining} 条")
                } else {
                    format!("发送排队消息：{preview}")
                }
            } else if remaining > 0 {
                format!("sending queued prompt: {preview} · {remaining} left")
            } else {
                format!("sending queued prompt: {preview}")
            },
        );
        let result = self
            .start_stream_request(
                next.prompt,
                next.user_echo,
                next.attachments,
                next.inquiry_turn_id,
            )
            .await;
        if let Err(error) = result {
            self.push_log(LogKind::Error, error.to_string());
        }
        self.request_redraw();
    }

    /// What the queue contributes to the busy row, painted on that row's right
    /// edge: how many messages are held, and — when the frame has the columns —
    /// the two keys that act on them. 「等待发送」 rather than queue jargon: these
    /// messages are held here, `↑` edits one, `Ctrl+S` sends one immediately.
    pub fn queued_prompt_hint(&self, with_keys: bool) -> Option<String> {
        let count = self.queued_prompts.len();
        if count == 0 {
            return None;
        }
        Some(match (self.is_zh_language(), with_keys) {
            (true, true) => format!("等待发送 {count} 条 · ↑ 编辑 · Ctrl+S 立即发送"),
            (true, false) => format!("等待发送 {count} 条"),
            (false, true) => format!("{count} waiting · ↑ edit · Ctrl+S send now"),
            (false, false) => format!("{count} waiting"),
        })
    }

    /// Whether the idle tick owes this thread a redraw for a queued follow-up.
    pub fn has_queued_prompts(&self) -> bool {
        !self.queued_prompts.is_empty()
    }

    async fn start_stream_request(
        &mut self,
        prompt: String,
        user_echo: String,
        attachments: Option<Vec<wunder_server::schemas::AttachmentPayload>>,
        inquiry_turn_id: Option<String>,
    ) -> Result<()> {
        // Write access can change between the switch and this send (an orchestration
        // run may claim or release the thread), so the verdict is re-read here and
        // the cached flag only carries the notice shown so far. A failed read leaves
        // the thread writable rather than locking the user out of their own machine.
        {
            let catalog = wunder_server::ThreadCatalogService::new((*self.runtime.state).clone());
            self.watch_only_reason = match catalog
                .write_access(self.runtime.user_id.as_str(), self.session_id.as_str())
                .await
            {
                Ok(access) if !access.writable => access.reason,
                Ok(_) => None,
                Err(_) => None,
            };
        }
        if let Some(reason) = self.watch_only_reason.clone() {
            self.push_log(
                LogKind::Error,
                read_only_refusal(self.is_zh_language(), reason.as_str()),
            );
            return Ok(());
        }
        if self.thread_is_running(self.session_id.as_str()) {
            self.push_log(
                LogKind::Error,
                "a streamed thread is still running; wait for completion before sending a new prompt"
                    .to_string(),
            );
            return Ok(());
        }

        self.ctrl_c_hint_deadline = None;
        self.turn_was_interrupted = false;
        self.active_inquiry_panel = None;
        self.inquiry_selected_index = 0;
        self.push_log(LogKind::User, user_echo);
        self.busy = true;
        self.active_stream_sessions.insert(self.session_id.clone());
        self.thread_registry.set_status(
            self.session_id.as_str(),
            crate::tui::thread_registry::ThreadRunState::Working,
        );
        self.active_assistant = None;
        self.active_reasoning = None;
        self.command_sessions = CommandSessionDisplayState::default();
        self.command_log_indices.clear();
        self.tool_log_indices.clear();
        self.pending_temp_tool_cells.clear();
        self.turn_final_answer.clear();
        self.turn_final_stop_reason = None;
        self.begin_turn_metrics();
        self.request_redraw();

        let (approval_tx, approval_rx) = new_approval_channel();
        self.thread_registry
            .insert_approval_stream(self.session_id.clone(), approval_rx);
        self.approval_queue.clear();
        self.active_approval = None;
        self.approval_selected_index = 0;

        let mut request = crate::build_wunder_request(
            &self.runtime,
            &self.global,
            &prompt,
            &self.session_id,
            attachments,
        )
        .await?;
        // Building the request is also what names an untitled thread from this
        // first message, so the window title follows the store immediately.
        self.adopt_auto_session_title(prompt.as_str());
        request.config_overrides.get_or_insert_with(|| json!({}))["__local_open_lease"] =
            json!({"owner":self.open_instance_id,"token":self.open_lease_token});
        if let Some(inquiry_turn_id) = inquiry_turn_id {
            request.config_overrides.get_or_insert_with(|| json!({}))["__inquiry_turn_id"] =
                json!(inquiry_turn_id);
        }
        request.approval_tx = Some(approval_tx);
        // 命令行 is a resident local form, so the composer message means "say it
        // now": it must not be queued behind an inquiry panel it is answering.
        request.config_overrides.get_or_insert_with(|| json!({}))["__interactive_chat"] =
            json!(true);

        // §3.2 start 基线：接受轮次之前记录 durable 游标，随后的折叠只会看到这次提交
        // 之后的不可变行，历史文本不会被二次写入转录。每次发送都重挂 feeder，让它从
        // 新基线开始，而不是把基线以下的旧帧再送一遍。
        let resume_from_seq = self.durable_watermark(self.session_id.as_str()).await;
        self.thread_registry
            .mark_durable_applied(self.session_id.as_str(), resume_from_seq);
        self.thread_registry
            .detach_durable_feed(self.session_id.as_str());
        let follow_target = self.session_id.clone();
        self.follow_durable_thread(follow_target.as_str(), resume_from_seq)
            .await;

        // Admit through the shared thread runtime instead of streaming straight
        // from the orchestrator. The runtime is the single place that decides who
        // owns a session, so the composer, queued work and timer deliveries
        // contend for the same fence; a direct stream bypassed it and let a
        // scheduled delivery collide with the turn the user could see.
        let thread_runtime = self.runtime.state.kernel.thread_runtime.clone();
        let orchestrator = self.runtime.state.kernel.orchestrator.clone();
        let queued_events = orchestrator.subscribe_thread_live(self.session_id.as_str());
        let (request, lease) = match thread_runtime.submit_user_request(request).await {
            Ok(wunder_server::ThreadSubmitOutcome::Run(request, lease)) => {
                drop(queued_events);
                (*request, lease)
            }
            Ok(wunder_server::ThreadSubmitOutcome::Queued(info)) => {
                self.engine_queue_sessions.insert(self.session_id.clone());
                self.attach_engine_stream(self.session_id.clone(), queued_events);
                self.finish_queued_turn(info.wait_ahead);
                return Ok(());
            }
            Err(err) => {
                self.abandon_started_turn(format!("提交失败: {err}"));
                return Ok(());
            }
        };
        let frame_requester = self.frame_requester.clone();
        let stream_session_id = self.session_id.clone();
        // A bounded queue makes the producer apply backpressure instead of
        // allowing a fast model/tool stream to grow memory without limit.
        const STREAM_CHANNEL_CAPACITY: usize = 1024;
        let (tx, rx) = mpsc::channel::<StreamMessage>(STREAM_CHANNEL_CAPACITY);
        self.thread_registry
            .insert_stream(stream_session_id.clone(), rx);

        tokio::spawn(async move {
            // The admission lease must outlive the stream pump: dropping it early
            // would let a scheduled delivery preempt a turn that is still writing.
            let _lease = lease;
            match orchestrator.stream(request).await {
                Ok(mut stream) => {
                    while let Some(item) = stream.next().await {
                        let event = item.expect("infallible stream event");
                        if tx
                            .send(StreamMessage::Event {
                                session_id: stream_session_id.clone(),
                                event,
                            })
                            .await
                            .is_err()
                        {
                            return;
                        }
                        frame_requester.schedule_frame();
                    }
                }
                Err(err) => {
                    let _ = tx
                        .send(StreamMessage::Error {
                            session_id: stream_session_id.clone(),
                            error: err.to_string(),
                        })
                        .await;
                    frame_requester.schedule_frame();
                    return;
                }
            }
            let _ = tx
                .send(StreamMessage::Done {
                    session_id: stream_session_id,
                })
                .await;
            frame_requester.schedule_frame();
        });

        Ok(())
    }

    fn attach_engine_stream(
        &mut self,
        session_id: String,
        mut events: tokio::sync::broadcast::Receiver<StreamEvent>,
    ) {
        const STREAM_CHANNEL_CAPACITY: usize = 1024;
        let (tx, rx) = mpsc::channel::<StreamMessage>(STREAM_CHANNEL_CAPACITY);
        self.thread_registry.insert_stream(session_id.clone(), rx);
        self.active_stream_sessions.insert(session_id.clone());
        self.thread_registry.set_status(
            session_id.as_str(),
            crate::tui::thread_registry::ThreadRunState::Working,
        );
        let frames = self.frame_requester.clone();
        tokio::spawn(async move {
            loop {
                match events.recv().await {
                    Ok(event) => {
                        let is_final = event.event == "final";
                        let is_error = event.event == "error";
                        let error = event
                            .data
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("execution failed")
                            .to_string();
                        if tx
                            .send(StreamMessage::Event {
                                session_id: session_id.clone(),
                                event,
                            })
                            .await
                            .is_err()
                        {
                            return;
                        }
                        frames.schedule_frame();
                        if is_final || is_error {
                            let terminal = if is_error {
                                StreamMessage::Error { session_id, error }
                            } else {
                                StreamMessage::Done { session_id }
                            };
                            let _ = tx.send(terminal).await;
                            frames.schedule_frame();
                            return;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        // The durable feeder repairs completed items; keep the
                        // subscription for subsequent live deltas.
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                        let _ = tx.send(StreamMessage::Done { session_id }).await;
                        frames.schedule_frame();
                        return;
                    }
                }
            }
        });
    }

    /// The turn was accepted as a queue item instead of running now. Its live
    /// event subscription stays active while the durable task waits and runs.
    fn finish_queued_turn(&mut self, ahead: usize) {
        self.finalize_turn_metrics();
        self.busy = true;
        self.active_assistant = None;
        self.active_reasoning = None;
        self.turn_final_answer.clear();
        self.turn_final_stop_reason = None;
        self.thread_registry.set_status(
            self.session_id.as_str(),
            crate::tui::thread_registry::ThreadRunState::Working,
        );
        let notice = if self.is_zh_language() {
            format!("等待发送（前方 {ahead} 条），线程空闲后自动发送；Ctrl+S 立即发送")
        } else {
            format!("waiting to send behind {ahead} item(s); Ctrl+S sends the oldest now")
        };
        self.push_log(LogKind::Info, notice);
        self.session_stats_dirty = true;
        self.request_redraw();
    }

    /// Admission failed before a stream existed: the transcript echo is already
    /// printed, so only the live-turn state has to be unwound.
    fn abandon_started_turn(&mut self, message: String) {
        self.finalize_all_markdown_streams();
        self.finalize_turn_metrics();
        self.busy = false;
        self.active_stream_sessions.remove(self.session_id.as_str());
        self.active_assistant = None;
        self.active_reasoning = None;
        self.turn_final_answer.clear();
        self.turn_final_stop_reason = None;
        self.thread_registry.set_status(
            self.session_id.as_str(),
            crate::tui::thread_registry::ThreadRunState::Failed,
        );
        self.push_log(LogKind::Error, message);
        self.session_stats_dirty = true;
        self.request_redraw();
    }

    fn apply_first_suggestion(&mut self) {
        // Completion rewrites the token under the caret (or the whole draft for a slash
        // command), so a mark picked against the current bytes is retired first.
        self.forget_input_gesture();
        let trimmed = self.input.trim_start();
        if trimmed.starts_with('/') {
            let body = trimmed.trim_start_matches('/');
            if body.contains(char::is_whitespace) {
                return;
            }
            let suggestions = slash_command::command_completions(body, POPUP_MAX_CANDIDATES);
            self.sync_popup_selection(suggestions.len());
            let Some(suggestion) = suggestions
                .get(
                    self.popup_selected_index
                        .min(suggestions.len().saturating_sub(1)),
                )
                .cloned()
            else {
                return;
            };
            self.input = format!("/{suggestion} ");
            self.input_cursor = self.input.len();
            // Completing a slash command rewrites the draft from scratch.
            self.forget_input_gesture();
            self.pending_large_pastes.clear();
            return;
        }

        let cursor = self.input_cursor.min(self.input.len());
        let token_start = self
            .input
            .get(..cursor)
            .and_then(|text| text.rfind(char::is_whitespace))
            .map(|index| index.saturating_add(1))
            .unwrap_or(0);
        let token = &self.input[token_start..cursor];
        let suggestions = if let Some(query) = token.strip_prefix('@') {
            self.mention_popup_tokens(query, POPUP_MAX_CANDIDATES)
        } else if let Some(query) = token.strip_prefix('$') {
            self.app_popup_tokens(query, POPUP_MAX_CANDIDATES)
        } else if let Some(query) = token.strip_prefix('#') {
            self.skill_popup_tokens(query, POPUP_MAX_CANDIDATES)
        } else {
            return;
        };
        self.sync_popup_selection(suggestions.len());
        let Some(selected) = suggestions
            .get(
                self.popup_selected_index
                    .min(suggestions.len().saturating_sub(1)),
            )
            .cloned()
        else {
            return;
        };
        let replacement = format!("{selected} ");
        self.input.replace_range(token_start..cursor, &replacement);
        self.input_cursor = token_start.saturating_add(replacement.len());
        self.mark_popup_recent(selected.as_str());
    }

    fn should_use_multiline_navigation(&self, delta: i8) -> bool {
        if self.model_wizard.is_some() {
            return false;
        }
        let cursor = self.input_cursor.min(self.input.len());
        move_cursor_vertical(
            &self.input,
            usize::from(self.input_viewport_width.max(1)),
            cursor,
            delta,
        ) != cursor
    }

    fn history_up(&mut self) {
        if self.history.is_empty() {
            return;
        }
        if self.history_cursor.is_none() {
            self.history_draft = self.input.clone();
            self.history_cursor = Some(self.history.len().saturating_sub(1));
        } else if let Some(cursor) = self.history_cursor {
            self.history_cursor = Some(cursor.saturating_sub(1));
        }
        if let Some(cursor) = self.history_cursor {
            self.input = self.history.get(cursor).cloned().unwrap_or_default();
            self.input_cursor = self.input.len();
            // A history step replaces the draft wholesale, so the mark cannot follow.
            self.forget_input_gesture();
            self.pending_large_pastes.clear();
        }
    }

    fn history_down(&mut self) {
        let Some(cursor) = self.history_cursor else {
            return;
        };
        let next = cursor + 1;
        if next >= self.history.len() {
            self.history_cursor = None;
            self.input = self.history_draft.clone();
            self.input_cursor = self.input.len();
            self.forget_input_gesture();
            self.pending_large_pastes.clear();
            return;
        }
        self.history_cursor = Some(next);
        self.input = self.history.get(next).cloned().unwrap_or_default();
        self.input_cursor = self.input.len();
        self.forget_input_gesture();
        self.pending_large_pastes.clear();
    }

    fn push_history(&mut self, value: &str) {
        if !should_store_history_entry(value) {
            return;
        }
        let cleaned = value.trim();
        let cleaned = if cleaned.chars().count() > MAX_HISTORY_ENTRY_CHARS {
            let mut shortened = cleaned
                .chars()
                .take(MAX_HISTORY_ENTRY_CHARS)
                .collect::<String>();
            shortened.push_str("...(truncated)");
            shortened
        } else {
            cleaned.to_string()
        };
        if self
            .history
            .last()
            .map(|existing| existing == &cleaned)
            .unwrap_or(false)
        {
            return;
        }
        self.history.push(cleaned);
        if self.history.len() > MAX_PERSISTED_HISTORY {
            let keep_from = self.history.len().saturating_sub(MAX_PERSISTED_HISTORY);
            self.history = self.history.split_off(keep_from);
        }
        self.persist_history();
    }

    /// Ctrl+R / Ctrl+S: search the composer's own history. The matched entry is
    /// written into the composer as a live preview, so Enter accepts exactly
    /// what is on screen and Esc restores whatever was being typed.
    fn handle_history_search_key(&mut self, key: KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let reverse = ctrl && matches!(key.code, KeyCode::Char('r'));
        let forward = ctrl && matches!(key.code, KeyCode::Char('s'));

        if self.history_search.is_none() {
            if !reverse && !forward {
                return false;
            }
            if self.history.is_empty() {
                self.push_log(
                    LogKind::Info,
                    crate::locale::tr(
                        self.display_language.as_str(),
                        "输入历史为空，先发送一条消息再搜索",
                        "input history is empty; send a message first",
                    )
                    .to_string(),
                );
                return true;
            }
            self.history_search = Some(HistorySearchState {
                query: String::new(),
                direction: if reverse {
                    HistorySearchDirection::Reverse
                } else {
                    HistorySearchDirection::Forward
                },
                match_index: None,
                original_input: self.input.clone(),
            });
            self.select_history_search_match(None);
            return true;
        }

        if reverse {
            self.select_history_search_match_towards(HistorySearchDirection::Reverse);
            return true;
        }
        if forward {
            self.select_history_search_match_towards(HistorySearchDirection::Forward);
            return true;
        }

        match key.code {
            KeyCode::Esc => {
                self.cancel_history_search();
                true
            }
            KeyCode::Enter if !ctrl => {
                self.accept_history_search();
                true
            }
            KeyCode::Backspace => {
                if let Some(search) = self.history_search.as_mut() {
                    search.query.pop();
                }
                let from = self
                    .history_search
                    .as_ref()
                    .and_then(|search| search.match_index);
                self.select_history_search_match(from);
                true
            }
            KeyCode::Char(ch)
                if !ctrl && !key.modifiers.contains(KeyModifiers::ALT) && !ch.is_control() =>
            {
                if let Some(search) = self.history_search.as_mut() {
                    search.query.push(ch);
                }
                self.select_history_search_match(None);
                true
            }
            // Any other key ends the search and then acts on the accepted text.
            _ => {
                self.accept_history_search();
                false
            }
        }
    }

    fn select_history_search_match(&mut self, from: Option<usize>) {
        self.select_history_search_match_towards_from(from, None);
    }

    fn select_history_search_match_towards(&mut self, direction: HistorySearchDirection) {
        let from = self
            .history_search
            .as_ref()
            .and_then(|search| search.match_index);
        self.select_history_search_match_towards_from(from, Some(direction));
    }

    fn select_history_search_match_towards_from(
        &mut self,
        from: Option<usize>,
        direction_override: Option<HistorySearchDirection>,
    ) {
        let Some(search) = self.history_search.as_ref() else {
            return;
        };
        let query = search.query.to_ascii_lowercase();
        let direction = direction_override.unwrap_or(search.direction);
        let len = self.history.len();
        let start = match (direction, from) {
            // Reverse search walks towards older entries; a fresh query starts
            // from the newest entry.
            (HistorySearchDirection::Reverse, Some(index)) => index.min(len),
            (HistorySearchDirection::Reverse, None) => len,
            (HistorySearchDirection::Forward, Some(index)) => (index + 1).min(len),
            (HistorySearchDirection::Forward, None) => 0,
        };
        let found = match direction {
            HistorySearchDirection::Reverse => (0..start)
                .rev()
                .find(|index| self.history[*index].to_ascii_lowercase().contains(&query)),
            HistorySearchDirection::Forward => (start..len)
                .find(|index| self.history[*index].to_ascii_lowercase().contains(&query)),
        };
        if let Some(search) = self.history_search.as_mut() {
            search.direction = direction;
            if found.is_some() {
                search.match_index = found;
            } else if from.is_none() {
                // A query with no match keeps the previous text and reports the miss.
                search.match_index = None;
            }
        }
        if let Some(index) = found {
            self.input = self.history.get(index).cloned().unwrap_or_default();
            self.input_cursor = self.input.len();
            self.forget_input_gesture();
            self.pending_large_pastes.clear();
            self.history_cursor = None;
        }
    }

    fn accept_history_search(&mut self) {
        self.history_search = None;
        self.input_cursor = self.input.len();
        // The preview replaced the draft while the search ran; the mark made on either
        // version names the wrong bytes now.
        self.forget_input_gesture();
    }

    fn cancel_history_search(&mut self) {
        if let Some(search) = self.history_search.take() {
            self.input = search.original_input;
            self.input_cursor = self.input.len();
            self.forget_input_gesture();
        }
    }

    fn track_popup_tokens_from_text(&mut self, text: &str) {
        for raw in text.split_whitespace() {
            if let Some(token) = normalize_popup_token(raw) {
                self.mark_popup_recent(token.as_str());
            }
        }
    }

    fn insert_char_at_cursor(&mut self, ch: char) {
        // A mark first: what the reader picked is what a typed character replaces, and the
        // caret ends up after the replacement, not inside the run it removed.
        let mut buffer = [0u8; 4];
        let encoded = ch.encode_utf8(&mut buffer);
        if self.replace_input_selection_with(encoded) {
            return;
        }
        self.clamp_input_cursor_outside_attachment_placeholder();
        if self.input_cursor > self.input.len() {
            self.input_cursor = self.input.len();
        }
        if !self.input.is_char_boundary(self.input_cursor) {
            self.input_cursor = prev_char_boundary(&self.input, self.input_cursor);
        }
        self.input.insert(self.input_cursor, ch);
        self.input_cursor += ch.len_utf8();
    }

    fn insert_text_at_cursor(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        // The same rule as a typed character: pasted text, a badge or an attachment
        // placeholder all replace the marked run and leave the caret past it.
        if self.replace_input_selection_with(text) {
            return;
        }
        self.clamp_input_cursor_outside_attachment_placeholder();
        if self.input_cursor > self.input.len() {
            self.input_cursor = self.input.len();
        }
        if !self.input.is_char_boundary(self.input_cursor) {
            self.input_cursor = prev_char_boundary(&self.input, self.input_cursor);
        }
        self.input.insert_str(self.input_cursor, text);
        self.input_cursor = self.input_cursor.saturating_add(text.len());
    }

    fn backspace_at_cursor(&mut self) {
        // Backspace on a mark removes the whole run rather than one character of it.
        if self.delete_input_selection() {
            return;
        }
        if self.input_cursor == 0 {
            return;
        }
        if let Some(matched) = find_attachment_placeholder_covering_cursor(
            self.input.as_str(),
            self.input_cursor.min(self.input.len()),
            self.pending_attachments.as_slice(),
            true,
        ) {
            self.remove_attachment_placeholder_match(matched);
            return;
        }
        let prev = prev_char_boundary(&self.input, self.input_cursor);
        self.input.replace_range(prev..self.input_cursor, "");
        self.input_cursor = prev;
    }

    fn delete_at_cursor(&mut self) {
        // Same as backspace: a mark is one deletion.
        if self.delete_input_selection() {
            return;
        }
        if self.input_cursor >= self.input.len() {
            return;
        }
        if let Some(matched) = find_attachment_placeholder_covering_cursor(
            self.input.as_str(),
            self.input_cursor.min(self.input.len()),
            self.pending_attachments.as_slice(),
            false,
        ) {
            self.remove_attachment_placeholder_match(matched);
            return;
        }
        let next = next_char_boundary(&self.input, self.input_cursor);
        self.input.replace_range(self.input_cursor..next, "");
    }

    fn move_cursor_left(&mut self) {
        // A caret move collapses the mark and hands the band back to the caret;
        // the caret itself keeps the place the gesture left it at.
        self.note_input_caret_motion();
        if self.input_cursor == 0 {
            return;
        }
        self.input_cursor = prev_char_boundary(&self.input, self.input_cursor);
        self.clamp_input_cursor_outside_attachment_placeholder();
    }

    fn move_cursor_right(&mut self) {
        // A caret move collapses the mark and hands the band back to the caret;
        // the caret itself keeps the place the gesture left it at.
        self.note_input_caret_motion();
        if self.input_cursor >= self.input.len() {
            return;
        }
        self.input_cursor = next_char_boundary(&self.input, self.input_cursor);
        self.clamp_input_cursor_outside_attachment_placeholder();
    }

    fn line_start_index(&self) -> usize {
        self.input
            .get(..self.input_cursor)
            .and_then(|value| value.rfind('\n').map(|idx| idx + 1))
            .unwrap_or(0)
    }

    fn line_end_index(&self) -> usize {
        self.input
            .get(self.input_cursor..)
            .and_then(|value| value.find('\n').map(|offset| self.input_cursor + offset))
            .unwrap_or(self.input.len())
    }

    fn move_cursor_to_line_start_with_wrap(&mut self, move_up_at_bol: bool) {
        // A caret move collapses the mark and hands the band back to the caret;
        // the caret itself keeps the place the gesture left it at.
        self.note_input_caret_motion();
        let line_start = self.line_start_index();
        if move_up_at_bol && self.input_cursor == line_start && line_start > 0 {
            let prev_end = line_start.saturating_sub(1);
            let prev_start = self
                .input
                .get(..prev_end)
                .and_then(|value| value.rfind('\n').map(|idx| idx + 1))
                .unwrap_or(0);
            self.input_cursor = prev_start;
        } else {
            self.input_cursor = line_start;
        }
        self.clamp_input_cursor_outside_attachment_placeholder();
    }

    fn move_cursor_to_line_end_with_wrap(&mut self, move_down_at_eol: bool) {
        // A caret move collapses the mark and hands the band back to the caret;
        // the caret itself keeps the place the gesture left it at.
        self.note_input_caret_motion();
        let line_end = self.line_end_index();
        if move_down_at_eol && self.input_cursor == line_end && line_end < self.input.len() {
            let next_start = line_end + 1;
            let next_end = self
                .input
                .get(next_start..)
                .and_then(|value| value.find('\n').map(|offset| next_start + offset))
                .unwrap_or(self.input.len());
            self.input_cursor = next_end;
        } else {
            self.input_cursor = line_end;
        }
        self.clamp_input_cursor_outside_attachment_placeholder();
    }

    fn move_cursor_word_left(&mut self) {
        // A caret move collapses the mark and hands the band back to the caret;
        // the caret itself keeps the place the gesture left it at.
        self.note_input_caret_motion();
        let mut cursor = self.input_cursor.min(self.input.len());
        if cursor == 0 {
            return;
        }

        while cursor > 0 {
            let prev = prev_char_boundary(&self.input, cursor);
            let ch = self.input[prev..cursor].chars().next().unwrap_or(' ');
            if !ch.is_whitespace() {
                break;
            }
            cursor = prev;
        }
        if cursor == 0 {
            self.input_cursor = 0;
            return;
        }

        let prev = prev_char_boundary(&self.input, cursor);
        let ch = self.input[prev..cursor].chars().next().unwrap_or(' ');
        let word = is_word_char(ch);
        cursor = prev;

        while cursor > 0 {
            let before = prev_char_boundary(&self.input, cursor);
            let current = self.input[before..cursor].chars().next().unwrap_or(' ');
            if current.is_whitespace() || is_word_char(current) != word {
                break;
            }
            cursor = before;
        }

        self.input_cursor = cursor;
        self.clamp_input_cursor_outside_attachment_placeholder();
    }

    fn move_cursor_word_right(&mut self) {
        // A caret move collapses the mark and hands the band back to the caret;
        // the caret itself keeps the place the gesture left it at.
        self.note_input_caret_motion();
        let mut cursor = self.input_cursor.min(self.input.len());
        let len = self.input.len();
        if cursor >= len {
            return;
        }

        while cursor < len {
            let next = next_char_boundary(&self.input, cursor);
            let ch = self.input[cursor..next].chars().next().unwrap_or(' ');
            if !ch.is_whitespace() {
                break;
            }
            cursor = next;
        }
        if cursor >= len {
            self.input_cursor = len;
            return;
        }

        let next = next_char_boundary(&self.input, cursor);
        let ch = self.input[cursor..next].chars().next().unwrap_or(' ');
        let word = is_word_char(ch);
        cursor = next;

        while cursor < len {
            let next = next_char_boundary(&self.input, cursor);
            let current = self.input[cursor..next].chars().next().unwrap_or(' ');
            if current.is_whitespace() || is_word_char(current) != word {
                break;
            }
            cursor = next;
        }

        self.input_cursor = cursor;
        self.clamp_input_cursor_outside_attachment_placeholder();
    }

    fn delete_word_left(&mut self) {
        // A kill key on a mark cuts the marked run instead of extending the gesture
        // from the caret, so Ctrl+Y yanks back exactly what the reader removed.
        if self.cut_input_selection() {
            return;
        }
        let end = self.input_cursor.min(self.input.len());
        if end == 0 {
            return;
        }
        if let Some(matched) = find_attachment_placeholder_covering_cursor(
            self.input.as_str(),
            end,
            self.pending_attachments.as_slice(),
            true,
        ) {
            self.remove_attachment_placeholder_match(matched);
            return;
        }

        let mut start = end;
        while start > 0 {
            let prev = prev_char_boundary(&self.input, start);
            let ch = self.input[prev..start].chars().next().unwrap_or(' ');
            if !ch.is_whitespace() {
                break;
            }
            start = prev;
        }

        if start == 0 {
            self.kill_range(0, end);
            self.input_cursor = 0;
            return;
        }

        let prev = prev_char_boundary(&self.input, start);
        let ch = self.input[prev..start].chars().next().unwrap_or(' ');
        let word = is_word_char(ch);
        start = prev;

        while start > 0 {
            let before = prev_char_boundary(&self.input, start);
            let current = self.input[before..start].chars().next().unwrap_or(' ');
            if current.is_whitespace() || is_word_char(current) != word {
                break;
            }
            start = before;
        }

        self.kill_range(start, end);
        self.input_cursor = start;
    }

    fn delete_word_right(&mut self) {
        // A kill key on a mark cuts the marked run instead of extending the gesture
        // from the caret, so Ctrl+Y yanks back exactly what the reader removed.
        if self.cut_input_selection() {
            return;
        }
        let start = self.input_cursor.min(self.input.len());
        let len = self.input.len();
        if start >= len {
            return;
        }
        if let Some(matched) = find_attachment_placeholder_covering_cursor(
            self.input.as_str(),
            start,
            self.pending_attachments.as_slice(),
            false,
        ) {
            self.remove_attachment_placeholder_match(matched);
            return;
        }

        let mut end = start;
        while end < len {
            let next = next_char_boundary(&self.input, end);
            let ch = self.input[end..next].chars().next().unwrap_or(' ');
            if !ch.is_whitespace() {
                break;
            }
            end = next;
        }

        if end >= len {
            self.input.replace_range(start..len, "");
            self.input_cursor = start;
            return;
        }

        let next = next_char_boundary(&self.input, end);
        let ch = self.input[end..next].chars().next().unwrap_or(' ');
        let word = is_word_char(ch);
        end = next;

        while end < len {
            let next = next_char_boundary(&self.input, end);
            let current = self.input[end..next].chars().next().unwrap_or(' ');
            if current.is_whitespace() || is_word_char(current) != word {
                break;
            }
            end = next;
        }

        self.input.replace_range(start..end, "");
        self.input_cursor = start;
    }

    fn delete_to_line_start(&mut self) {
        // A kill key on a mark cuts the marked run instead of extending the gesture
        // from the caret, so Ctrl+Y yanks back exactly what the reader removed.
        if self.cut_input_selection() {
            return;
        }
        let end = self.input_cursor.min(self.input.len());
        if let Some(matched) = find_attachment_placeholder_covering_cursor(
            self.input.as_str(),
            end,
            self.pending_attachments.as_slice(),
            true,
        ) {
            self.remove_attachment_placeholder_match(matched);
            return;
        }
        let start = self.line_start_index();
        if start < end {
            self.kill_range(start, end);
            self.input_cursor = start;
        }
    }

    fn delete_to_line_end(&mut self) {
        // A kill key on a mark cuts the marked run instead of extending the gesture
        // from the caret, so Ctrl+Y yanks back exactly what the reader removed.
        if self.cut_input_selection() {
            return;
        }
        let start = self.input_cursor.min(self.input.len());
        if let Some(matched) = find_attachment_placeholder_covering_cursor(
            self.input.as_str(),
            start,
            self.pending_attachments.as_slice(),
            false,
        ) {
            self.remove_attachment_placeholder_match(matched);
            return;
        }
        let end = self.line_end_index();
        if start < end {
            self.kill_range(start, end);
        }
    }

    /// Delete `start..end` and keep the text in the kill buffer, the way
    /// codex's `Ctrl+U`/`Ctrl+K`/`Ctrl+W` feed a buffer that `Ctrl+Y` yanks
    /// back. Consecutive kills append, so `Ctrl+K Ctrl+K` yanks both lines.
    fn kill_range(&mut self, start: usize, end: usize) {
        // Any byte range that leaves the draft shifts every offset a gesture picked, so the
        // mark goes with it rather than pointing at different words afterwards.
        self.clear_input_selection();
        let end = end.min(self.input.len());
        if start >= end {
            return;
        }
        let killed = self.input[start..end].to_string();
        self.kill_buffer.push_str(killed.as_str());
        self.input.replace_range(start..end, "");
    }

    /// Ctrl+Y: reinsert what the last kills removed at the cursor.
    fn yank_kill_buffer(&mut self) {
        if self.kill_buffer.is_empty() {
            return;
        }
        let text = self.kill_buffer.clone();
        // Yanking into a mark replaces it, the way any other insertion does.
        if self.replace_input_selection_with(text.as_str()) {
            self.history_cursor = None;
            return;
        }
        let at = self.input_cursor.min(self.input.len());
        self.input.insert_str(at, text.as_str());
        self.input_cursor = at + text.len();
        self.history_cursor = None;
        self.clamp_input_cursor_outside_attachment_placeholder();
    }

    fn move_cursor_up(&mut self) {
        // A caret move collapses the mark and hands the band back to the caret;
        // the caret itself keeps the place the gesture left it at.
        self.note_input_caret_motion();
        self.input_cursor = move_cursor_vertical(
            &self.input,
            usize::from(self.input_viewport_width.max(1)),
            self.input_cursor,
            -1,
        );
        self.clamp_input_cursor_outside_attachment_placeholder();
    }

    fn move_cursor_down(&mut self) {
        // A caret move collapses the mark and hands the band back to the caret;
        // the caret itself keeps the place the gesture left it at.
        self.note_input_caret_motion();
        self.input_cursor = move_cursor_vertical(
            &self.input,
            usize::from(self.input_viewport_width.max(1)),
            self.input_cursor,
            1,
        );
        self.clamp_input_cursor_outside_attachment_placeholder();
    }

    fn begin_turn_metrics(&mut self) {
        self.turn_started_at = Some(Instant::now());
        self.turn_llm_started_at = None;
        self.turn_llm_active_secs = 0.0;
        self.turn_output_tokens = 0;
        self.turn_tool_calls = 0;
    }

    fn reset_turn_metrics_snapshot(&mut self) {
        self.turn_started_at = None;
        self.turn_llm_started_at = None;
        self.turn_llm_active_secs = 0.0;
        self.turn_output_tokens = 0;
        self.turn_tool_calls = 0;
        self.last_turn_elapsed_secs = None;
        self.last_turn_speed_tps = None;
        self.last_turn_tool_calls = 0;
    }

    fn start_llm_active_window(&mut self) {
        if self.turn_llm_started_at.is_none() {
            self.turn_llm_started_at = Some(Instant::now());
        }
    }

    fn stop_llm_active_window(&mut self) {
        if let Some(started) = self.turn_llm_started_at.take() {
            self.turn_llm_active_secs += started.elapsed().as_secs_f64();
        }
    }

    fn finalize_turn_metrics(&mut self) {
        self.stop_llm_active_window();
        let active_secs = self.turn_llm_active_secs;
        // The turn's own clock is what a reader compares against: it opened when the
        // prompt was submitted, so tool phases and approval waits count instead of
        // being skipped. Speed stays measured over the windows the model actually ran,
        // which is the pace a reader can compare between models.
        let elapsed = self
            .turn_started_at
            .take()
            .map(|started| started.elapsed().as_secs_f64())
            .filter(|seconds| *seconds > f64::EPSILON)
            .or_else(|| (active_secs > f64::EPSILON).then_some(active_secs));
        self.last_turn_elapsed_secs = elapsed;
        self.last_turn_tool_calls = self.turn_tool_calls;
        self.last_turn_speed_tps =
            (active_secs > f64::EPSILON).then(|| self.turn_output_tokens as f64 / active_secs);
        self.turn_llm_started_at = None;
        self.turn_llm_active_secs = 0.0;
        self.turn_output_tokens = 0;
        self.turn_tool_calls = 0;
    }

    /// Seconds on the running clock. The turn's own wall clock is the anchor: it keeps
    /// counting while a tool or an approval holds the turn. The model's active window
    /// only stands in when the turn began before this view owned it (a thread picked up
    /// mid-flight), where the wall clock was never recorded.
    fn running_elapsed_secs(&self) -> u64 {
        match self.turn_started_at {
            Some(started) => started.elapsed().as_secs(),
            None => {
                current_activity_elapsed_secs(self.turn_llm_started_at, self.turn_llm_active_secs)
            }
        }
    }

    fn handle_stream_message(&mut self, message: StreamMessage) {
        let terminal = match &message {
            StreamMessage::Done { session_id } => Some((session_id.clone(), false)),
            StreamMessage::Error { session_id, .. } => Some((session_id.clone(), true)),
            StreamMessage::Event { .. } => None,
        };
        if let Some((session_id, failed)) = terminal {
            if failed {
                self.thread_registry
                    .record_terminal(&session_id, super::thread_registry::ThreadRunState::Failed);
            }
            let has_pending = self
                .thread_registry
                .projection(&session_id)
                .is_some_and(|projection| !projection.pending_events.is_empty());
            if session_id != self.session_id
                || has_pending
                || self.thread_registry.needs_replay(&session_id)
            {
                self.thread_registry.remove_stream(&session_id);
                self.active_stream_sessions.remove(&session_id);
                self.thread_registry.set_status(
                    &session_id,
                    if failed {
                        super::thread_registry::ThreadRunState::Failed
                    } else if let Some(status) = self.thread_registry.terminal_status(&session_id) {
                        status
                    } else if self.thread_registry.projection(&session_id).is_some_and(
                        |projection| {
                            projection.status == super::thread_registry::ThreadRunState::NeedsYou
                        },
                    ) {
                        super::thread_registry::ThreadRunState::NeedsYou
                    } else {
                        super::thread_registry::ThreadRunState::Finished
                    },
                );
                if failed
                    || !matches!(
                        self.pending_thread_terminals.get(&session_id),
                        Some(StreamMessage::Error { .. })
                    )
                {
                    self.pending_thread_terminals.insert(session_id, message);
                }
                return;
            }
        }
        match message {
            StreamMessage::Event { session_id, event } => {
                if session_id == self.session_id
                    && !self.thread_registry.needs_replay(&session_id)
                    && self
                        .thread_registry
                        .projection(&session_id)
                        .is_none_or(|projection| projection.pending_events.is_empty())
                {
                    self.apply_stream_event(event);
                } else {
                    self.queue_background_event(session_id.as_str(), event);
                }
            }
            StreamMessage::Error { session_id, error } => {
                self.active_stream_sessions.remove(session_id.as_str());
                self.thread_registry.remove_stream(session_id.as_str());
                self.thread_registry.record_terminal(
                    session_id.as_str(),
                    crate::tui::thread_registry::ThreadRunState::Failed,
                );
                if session_id != self.session_id {
                    self.queue_background_event(
                        session_id.as_str(),
                        StreamEvent {
                            event: "thread_error".to_string(),
                            data: serde_json::json!({"error": error}),
                            id: None,
                            timestamp: None,
                        },
                    );
                    return;
                }
                self.finalize_all_markdown_streams();
                self.push_log(LogKind::Error, error.clone());
                self.interrupt_pending_tools();
                self.note_cloud_error(&error);
                self.finalize_turn_metrics();
                self.busy = false;
                self.active_assistant = None;
                self.active_reasoning = None;
                self.active_approval = None;
                self.approval_queue.clear();
                self.approval_selected_index = 0;
                self.stream_saw_output = false;
                self.stream_saw_final = false;
                self.stream_received_content_delta = false;
                self.stream_tool_markup_open = false;
                self.turn_final_answer.clear();
                self.turn_final_stop_reason = None;
                self.tool_phase_notice_emitted = false;
                self.session_stats_dirty = true;
                self.refresh_workspace_context();
                // A round the user stopped hands its queued follow-ups back to the
                // composer instead of sending the next one the moment this stream
                // closes (codex's on_interrupted_turn).
                if self.turn_was_interrupted {
                    self.restore_queued_prompts_into_draft();
                }
            }
            StreamMessage::Done { session_id } => {
                self.active_stream_sessions.remove(session_id.as_str());
                self.thread_registry.remove_stream(session_id.as_str());
                self.thread_registry.set_status(
                    session_id.as_str(),
                    if let Some(status) = self.thread_registry.terminal_status(&session_id) {
                        status
                    } else if self.active_inquiry_panel.is_some() {
                        crate::tui::thread_registry::ThreadRunState::NeedsYou
                    } else {
                        crate::tui::thread_registry::ThreadRunState::Finished
                    },
                );
                if session_id != self.session_id {
                    return;
                }
                self.finalize_all_markdown_streams();
                self.interrupt_pending_tools();
                self.maybe_emit_tool_only_final_summary();
                if !self.stream_saw_output
                    && !self.stream_saw_final
                    && self.thread_registry.terminal_status(&session_id)
                        != Some(super::thread_registry::ThreadRunState::Failed)
                {
                    self.push_log(
                        LogKind::Error,
                        "stream ended without model output or final answer".to_string(),
                    );
                }
                let final_event = self.notification_final_event();
                crate::emit_turn_complete_notification(
                    &self.runtime,
                    self.session_id.as_str(),
                    &final_event,
                    "tui",
                    Some(self.terminal_focused),
                );
                self.finalize_turn_metrics();
                self.busy = false;
                self.active_assistant = None;
                self.active_reasoning = None;
                self.active_approval = None;
                self.approval_queue.clear();
                self.approval_selected_index = 0;
                self.stream_saw_output = false;
                self.stream_saw_final = false;
                self.stream_received_content_delta = false;
                self.stream_tool_markup_open = false;
                self.turn_final_answer.clear();
                self.turn_final_stop_reason = None;
                self.tool_phase_notice_emitted = false;
                self.session_stats_dirty = true;
                self.refresh_workspace_context();
                // A round the user stopped hands its queued follow-ups back to the
                // composer instead of sending the next one the moment this stream
                // closes (codex's on_interrupted_turn).
                if self.turn_was_interrupted {
                    self.restore_queued_prompts_into_draft();
                }
            }
        }
    }

    fn finish_disconnected_stream(&mut self, session_id: &str) {
        self.handle_stream_message(StreamMessage::Error {
            session_id: session_id.to_string(),
            error: "stream disconnected before completion".to_string(),
        });
    }

    fn interrupt_pending_tools(&mut self) {
        let indices: std::collections::HashSet<_> = self
            .tool_log_indices
            .values()
            .copied()
            .chain(self.command_log_indices.values().copied())
            .chain(self.pending_temp_tool_cells.iter().map(|cell| cell.index))
            .collect();
        let mut changed = false;
        for index in indices {
            if let Some(entry) = self.logs.get_mut(index) {
                if let Some(special) = entry.special.as_mut() {
                    if special.interrupt_pending() {
                        entry.text = special.summary_text();
                        changed = true;
                    }
                }
            }
        }
        if changed {
            self.invalidate_transcript_metrics();
        }
    }

    fn notification_final_event(&self) -> FinalEvent {
        let answer = if !self.turn_final_answer.trim().is_empty() {
            self.turn_final_answer.clone()
        } else {
            self.logs
                .iter()
                .rev()
                .find(|entry| matches!(entry.kind, LogKind::Assistant))
                .map(|entry| entry.text.clone())
                .unwrap_or_default()
        };
        FinalEvent {
            answer,
            usage: None,
            stop_reason: self.turn_final_stop_reason.clone(),
        }
    }

    fn maybe_emit_tool_only_final_summary(&mut self) {
        if !self.stream_saw_final
            || !self.turn_final_answer.trim().is_empty()
            || self.turn_tool_calls == 0
            || !self
                .logs
                .last()
                .is_some_and(|entry| matches!(entry.kind, LogKind::Tool))
        {
            return;
        }

        let message = if self.is_zh_language() {
            "已完成本轮任务，结果见上方工具输出。"
        } else {
            "Done. Review the tool results above."
        }
        .to_string();
        self.turn_final_answer = message.clone();
        self.stream_saw_output = true;
        self.push_log(LogKind::Assistant, message);
    }

    fn apply_stream_event(&mut self, event: StreamEvent) {
        let event_id = stream_event_id(&event);
        if !self
            .thread_registry
            .mark_event_applied(self.session_id.as_str(), event_id)
        {
            return;
        }
        let payload_event_id = event
            .data
            .get("event_id")
            .and_then(Value::as_i64)
            .or_else(|| {
                event
                    .data
                    .get("data")
                    .and_then(|value| value.get("event_id"))
                    .and_then(Value::as_i64)
            });
        if let Some(event_id) = event
            .id
            .as_deref()
            .and_then(|value| value.parse::<i64>().ok())
            .or(payload_event_id)
        {
            let session_id = self.session_id.clone();
            self.thread_registry
                .record_event(session_id.as_str(), event_id);
        }
        let payload = event_payload(&event.data);
        // The runtime collapses every `*_delta` frame into `thread_item_delta`
        // and keeps the semantic stream type in `source_event`; resolve it back
        // so the streaming arms below keep receiving live deltas.
        let kind = payload
            .get("source_event")
            .and_then(Value::as_str)
            .unwrap_or_else(|| event.event.as_str());
        match kind {
            "turn_terminal" => {
                let Some(status) = payload
                    .get("status")
                    .and_then(Value::as_str)
                    .and_then(super::thread_registry::ThreadRunState::from_terminal)
                else {
                    return;
                };
                self.thread_registry
                    .record_terminal(&self.session_id, status);
            }
            "llm_output_delta" => {
                if let Some(reasoning_delta) =
                    payload.get("reasoning_delta").and_then(Value::as_str)
                {
                    if !reasoning_delta.is_empty() {
                        self.stream_saw_output = true;
                        self.merge_reasoning_delta(reasoning_delta);
                    }
                }

                if let Some(delta) = payload.get("delta").and_then(Value::as_str) {
                    let cleaned_delta = sanitize_assistant_delta_streaming(
                        delta,
                        &mut self.stream_tool_markup_open,
                    );
                    if !cleaned_delta.is_empty() {
                        self.stream_saw_output = true;
                        self.stream_received_content_delta = true;
                        self.merge_assistant_delta(cleaned_delta.as_str());
                    }
                }
            }
            "llm_output" => {
                // A tool round still carries the assistant's spoken preamble — the
                // sentence that says what it is about to do. Land it with the same
                // rules as a final answer *before* the tool phase retires the stream:
                // a provider that answers in one piece (no deltas at all) otherwise
                // loses that sentence completely, leaving only thoughts and tools.
                if let Some(reasoning) = payload.get("reasoning").and_then(Value::as_str) {
                    let cleaned_reasoning = sanitize_reasoning_text(reasoning);
                    if !cleaned_reasoning.is_empty() {
                        self.stream_saw_output = true;
                        self.merge_reasoning_content(cleaned_reasoning.as_str());
                    }
                }

                if let Some(content) = payload.get("content").and_then(Value::as_str) {
                    let cleaned = sanitize_assistant_text(content);
                    if !cleaned.is_empty() {
                        self.stream_saw_output = true;
                        if self.stream_received_content_delta {
                            self.replace_assistant_content(cleaned.as_str());
                        } else {
                            self.merge_assistant_content(cleaned.as_str());
                        }
                    }
                }

                self.stream_tool_markup_open = false;

                if payload_has_tool_calls(payload) {
                    // The tool phase owns the transcript from here on; the preamble
                    // above keeps its own card instead of being reset with the stream.
                    self.emit_tool_phase_notice();
                    self.active_assistant = None;
                    self.active_reasoning = None;
                    self.stream_tool_markup_open = false;
                }
            }
            "progress" => {
                // Skip progress events in tool-only workflow rendering.
            }
            "llm_request" => {
                self.finalize_all_markdown_streams();
                self.session_stats.model_calls = self.session_stats.model_calls.saturating_add(1);
                self.active_assistant = None;
                self.active_reasoning = None;
                self.reasoning_in_progress = false;
                self.stream_received_content_delta = false;
                self.stream_tool_markup_open = false;
                self.tool_phase_notice_emitted = false;
                self.clear_markdown_streams();
                self.stop_llm_active_window();
                self.start_llm_active_window();
            }
            "context_usage" => {
                if let Some(tokens) = payload.get("context_tokens").and_then(Value::as_i64) {
                    let normalized = tokens.max(0);
                    self.session_stats.context_used_tokens = normalized;
                    self.session_stats.context_peak_tokens =
                        self.session_stats.context_peak_tokens.max(normalized);
                }
                if let Some(source) = payload.get("context_usage_source").and_then(Value::as_str) {
                    match source {
                        "unobserved_after_compaction" => {
                            self.context_unobserved_after_compaction = true;
                        }
                        "provider_observed" | "provider_input" | "request_projection" => {
                            self.context_unobserved_after_compaction = false;
                        }
                        _ => {}
                    }
                }
            }
            "token_usage" => {
                let input_tokens = payload
                    .get("input_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let output_tokens = payload
                    .get("output_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let total_tokens = payload
                    .get("total_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(input_tokens.saturating_add(output_tokens));
                self.session_stats.total_input_tokens = self
                    .session_stats
                    .total_input_tokens
                    .saturating_add(input_tokens);
                self.session_stats.total_output_tokens = self
                    .session_stats
                    .total_output_tokens
                    .saturating_add(output_tokens);
                self.session_stats.total_tokens =
                    self.session_stats.total_tokens.saturating_add(total_tokens);
                let speed_tokens = if output_tokens > 0 {
                    output_tokens
                } else {
                    total_tokens
                };
                self.turn_output_tokens = self.turn_output_tokens.saturating_add(speed_tokens);
                if total_tokens > 0 {
                    self.last_usage = Some(total_tokens.to_string());
                }
            }
            "tool_call" => {
                self.stop_llm_active_window();
                self.session_stats.tool_calls = self.session_stats.tool_calls.saturating_add(1);
                self.turn_tool_calls = self.turn_tool_calls.saturating_add(1);
                if !self.tool_phase_notice_emitted {
                    self.emit_tool_phase_notice();
                }
                self.active_assistant = None;
                self.active_reasoning = None;
                self.stream_tool_markup_open = false;
                let tool = payload
                    .get("tool")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown");
                let args = payload.get("args").unwrap_or(&Value::Null);
                let tool_call_key = ToolCallKey::from_payload(payload);
                if is_apply_patch_tool_name(tool) {
                    if !self.push_patch_call_log(args, tool_call_key.clone()) {
                        self.push_generic_tool_call_log(tool, args, tool_call_key);
                    }
                } else if is_execute_command_tool_name(tool) {
                    let update = self.command_sessions.register_tool_call(payload);
                    if let Some(update) = update {
                        self.upsert_command_session_log(&update);
                    } else if !self.push_command_call_log(args, tool_call_key.clone()) {
                        self.push_generic_tool_call_log(tool, args, tool_call_key);
                    }
                } else if crate::tool_presentation::is_command_session_tool_name(tool) {
                    // The original command card already carries the live process. The
                    // completed wait/write arrives as its own interaction card below.
                } else {
                    self.push_generic_tool_call_log(tool, args, tool_call_key);
                }
            }
            "command_session_start" => {
                self.stop_llm_active_window();
                self.stream_saw_output = true;
                if !self.tool_phase_notice_emitted {
                    self.emit_tool_phase_notice();
                }
                self.active_assistant = None;
                self.active_reasoning = None;
                self.stream_tool_markup_open = false;
                if let Some(update) = self.command_sessions.register_start(payload) {
                    self.upsert_command_session_log(&update);
                }
            }
            "command_session_delta" => {
                self.stream_saw_output = true;
                if let Some(update) = self.command_sessions.register_delta(payload) {
                    self.upsert_command_session_log(&update);
                }
            }
            "command_session_status" | "command_session_exit" | "command_session_summary" => {
                self.stream_saw_output = true;
                if let Some(update) = self.command_sessions.register_status(payload) {
                    self.upsert_command_session_log(&update);
                }
            }
            "tool_result" => {
                self.session_stats.tool_results = self.session_stats.tool_results.saturating_add(1);
                let tool = payload
                    .get("tool")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown");
                let is_zh = self.is_zh_language();
                if let Some(note) = session_warnings::repaired_arguments_note(tool, payload, is_zh)
                {
                    self.note_session_warning(note.as_str());
                }
                // A finished write carries the same applied-diff shape as a patch, so it
                // belongs on the diff card; a failed write keeps the tool card that can show
                // its error note instead.
                let write_landed = crate::tool_presentation::is_write_tool_name(tool)
                    && payload
                        .get("ok")
                        .or_else(|| payload.get("result").and_then(|value| value.get("ok")))
                        .and_then(Value::as_bool)
                        .unwrap_or(true);
                if is_apply_patch_tool_name(tool) || write_landed {
                    self.complete_patch_log(payload);
                } else if crate::tool_presentation::is_command_session_tool_name(tool) {
                    for update in self.command_sessions.register_tool_result_all(payload) {
                        self.upsert_command_session_log(&update);
                    }
                } else if is_execute_command_tool_name(tool) {
                    let updates = self.command_sessions.register_tool_result_all(payload);
                    if !updates.is_empty() {
                        for update in updates {
                            self.upsert_command_session_log(&update);
                        }
                    } else if !self.complete_command_log(payload) {
                        // The head carries the state as an icon: a failed call becomes an
                        // error cell (red ✕) instead of a line that spells "failed" out.
                        let mut lines = format_tool_result_lines(tool, payload, is_zh);
                        let head_kind = if crate::render::tool_result_failed(payload) {
                            LogKind::Error
                        } else {
                            LogKind::Tool
                        };
                        if !lines.is_empty() {
                            let head = lines.remove(0);
                            self.push_log(head_kind, head);
                        }
                        for line in lines {
                            self.push_log(LogKind::Tool, line);
                        }
                    }
                } else {
                    self.complete_generic_tool_log(tool, payload);
                }
                if let Some(panel) = self.parse_inquiry_panel_from_tool_result(payload) {
                    self.activate_inquiry_panel(panel, true);
                }
            }
            "question_panel" => {
                if let Some(panel) = self.parse_inquiry_panel_state(payload) {
                    self.activate_inquiry_panel(panel, true);
                }
            }
            "plan_update" => {
                self.apply_plan_update(payload);
            }
            "error" => {
                let message = parse_error_message(payload);
                self.thread_registry.record_terminal(
                    &self.session_id,
                    super::thread_registry::ThreadRunState::Failed,
                );
                self.push_log(LogKind::Error, format!("[error] {message}"));
                self.note_cloud_error(&message);
            }
            "final" => {
                self.stop_llm_active_window();
                self.stream_saw_final = true;
                self.turn_final_stop_reason = payload
                    .get("stop_reason")
                    .and_then(Value::as_str)
                    .map(ToString::to_string);
                if let Some(reasoning) = payload.get("reasoning").and_then(Value::as_str) {
                    let cleaned_reasoning = sanitize_reasoning_text(reasoning);
                    if !cleaned_reasoning.is_empty() {
                        self.stream_saw_output = true;
                        self.merge_reasoning_content(cleaned_reasoning.as_str());
                    }
                }
                let answer = payload
                    .get("answer")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if !answer.trim().is_empty() {
                    self.stream_saw_output = true;
                    let cleaned = sanitize_assistant_text(answer);
                    self.turn_final_answer = cleaned.clone();
                    self.merge_final_answer(cleaned.as_str());
                }
                self.stream_tool_markup_open = false;
                self.last_usage = payload
                    .get("usage")
                    .and_then(|value| value.get("total_tokens"))
                    .and_then(Value::as_u64)
                    .map(|total| total.to_string());
            }
            _ => {}
        }
    }

    fn queue_background_event(&mut self, session_id: &str, event: StreamEvent) {
        let payload = event.data.get("data").unwrap_or(&event.data);
        if event.event == "turn_terminal" {
            if let Some(status) = payload
                .get("status")
                .and_then(Value::as_str)
                .and_then(super::thread_registry::ThreadRunState::from_terminal)
            {
                self.thread_registry.record_terminal(session_id, status);
            }
        }
        if (event.event == "question_panel" && self.parse_inquiry_panel_state(payload).is_some())
            || (event.event == "tool_result"
                && self.parse_inquiry_panel_from_tool_result(payload).is_some())
        {
            self.thread_registry
                .set_status(session_id, super::thread_registry::ThreadRunState::NeedsYou);
        }
        let event_id = stream_event_id(&event);
        self.thread_registry.record_event(session_id, event_id);
        self.thread_registry
            .projection_mut(session_id)
            .queue_event(event);
    }

    fn ensure_assistant_entry(&mut self) -> usize {
        if let Some(index) = self.active_assistant {
            return index;
        }
        let index = self.push_log(LogKind::Assistant, String::new());
        self.active_assistant = Some(index);
        index
    }

    fn ensure_reasoning_entry(&mut self) -> usize {
        if let Some(index) = self.active_reasoning {
            return index;
        }
        let index = self.push_log(LogKind::Reasoning, String::new());
        self.active_reasoning = Some(index);
        index
    }

    fn remove_log_entry(&mut self, index: usize) {
        if index >= self.logs.len() {
            return;
        }
        let dropped = self.logs.remove(index);
        self.transcript_rows.remove(index);
        // A mark that named this card has no text to name any more.
        self.forget_transcript_selection_of(dropped.cell_id);
        if let Some(active) = self.active_assistant {
            self.active_assistant = if active == index {
                None
            } else if active > index {
                Some(active.saturating_sub(1))
            } else {
                Some(active)
            };
        }
        if let Some(active) = self.active_reasoning {
            self.active_reasoning = if active == index {
                None
            } else if active > index {
                Some(active.saturating_sub(1))
            } else {
                Some(active)
            };
        }
        self.adjust_markdown_stream_indices_after_remove(index);
        self.adjust_command_log_indices_after_remove(index);
        self.adjust_tool_log_indices_after_remove(index);
        self.adjust_temp_tool_cells_after_remove(index);
        if self.logs.is_empty() {
            self.transcript_rows.clear();
        }
        self.invalidate_transcript_metrics();
    }

    fn pop_oldest_log_entry(&mut self) {
        if self.logs.is_empty() {
            return;
        }
        let dropped = self.logs.remove(0);
        self.transcript_rows.remove(0);
        self.expanded_cards.remove(&dropped.cell_id);
        // The card is gone, so is any mark on it: it must not be re-pointed at whatever
        // now sits in the slot it left behind.
        self.forget_transcript_selection_of(dropped.cell_id);
        // And so is an opening the search borrowed: a stale id would leave the search's
        // ledger holding a card that no longer exists, and the numbering of every card
        // behind it has moved with the rows it took away.
        self.retract_search_expansion(dropped.cell_id);
        if let Some(index) = self.active_assistant.as_mut() {
            *index = index.saturating_sub(1);
        }
        if let Some(index) = self.active_reasoning.as_mut() {
            *index = index.saturating_sub(1);
        }
        if let Some(index) = self.transcript_selected.as_mut() {
            *index = index.saturating_sub(1);
        }
        self.adjust_markdown_stream_indices_after_remove(0);
        self.adjust_command_log_indices_after_remove(0);
        self.adjust_tool_log_indices_after_remove(0);
        self.adjust_temp_tool_cells_after_remove(0);
        if self.logs.is_empty() {
            self.transcript_rows.clear();
        }
        self.invalidate_transcript_metrics();
    }

    fn adjust_command_log_indices_after_remove(&mut self, removed_index: usize) {
        self.command_log_indices.retain(|_, index| {
            if *index == removed_index {
                false
            } else {
                if *index > removed_index {
                    *index = index.saturating_sub(1);
                }
                true
            }
        });
    }

    fn adjust_tool_log_indices_after_remove(&mut self, removed_index: usize) {
        self.tool_log_indices.retain(|_, index| {
            if *index == removed_index {
                false
            } else {
                if *index > removed_index {
                    *index = index.saturating_sub(1);
                }
                true
            }
        });
    }

    fn adjust_temp_tool_cells_after_remove(&mut self, removed_index: usize) {
        self.pending_temp_tool_cells.retain_mut(|cell| {
            if cell.index == removed_index {
                false
            } else {
                if cell.index > removed_index {
                    cell.index = cell.index.saturating_sub(1);
                }
                true
            }
        });
    }

    fn total_log_chars(&self) -> usize {
        self.logs
            .iter()
            .map(|entry| entry.text.chars().count())
            .sum()
    }

    fn emit_tool_phase_notice(&mut self) {
        if self.tool_phase_notice_emitted {
            return;
        }

        let mut has_meaningful_assistant = false;
        if let Some(index) = self.active_assistant {
            if let Some(entry) = self.logs.get_mut(index) {
                let cleaned = sanitize_assistant_text(entry.text.as_str());
                if !cleaned.is_empty() && !looks_like_tool_payload(cleaned.as_str()) {
                    entry.text = cleaned;
                    entry.markdown_cache = None;
                    self.invalidate_transcript_metrics();
                    has_meaningful_assistant = true;
                }
            }
            if !has_meaningful_assistant {
                self.clear_markdown_stream_for(LogKind::Assistant, index);
                self.remove_log_entry(index);
            }
            if has_meaningful_assistant {
                self.clear_markdown_stream_for(LogKind::Assistant, index);
            }
        }

        self.tool_phase_notice_emitted = true;
    }

    fn merge_assistant_delta(&mut self, delta: &str) {
        if delta.is_empty() {
            return;
        }

        let index = self.ensure_assistant_entry();
        let appended = if let Some(entry) = self.logs.get_mut(index) {
            merge_stream_text_with_delta(&mut entry.text, delta)
        } else {
            None
        };
        let Some(appended) = appended else {
            return;
        };
        self.stream_markdown_delta(LogKind::Assistant, index, appended.as_str());
        self.invalidate_transcript_metrics();
    }

    fn replace_assistant_content(&mut self, content: &str) {
        let cleaned = sanitize_assistant_text(content);
        if cleaned.is_empty() {
            return;
        }

        let index = self.ensure_assistant_entry();
        let streaming_active = self.entry_is_streaming(LogKind::Assistant, index);
        let mut updated = false;
        if let Some(entry) = self.logs.get_mut(index) {
            if is_equivalent_text(entry.text.as_str(), cleaned.as_str())
                && entry.text.chars().count() >= cleaned.chars().count()
            {
                updated = false;
            } else {
                entry.text = cleaned;
                entry.markdown_cache = None;
                updated = true;
            }
        }
        let mut needs_invalidate = updated;
        if streaming_active {
            if updated {
                self.clear_markdown_stream_for(LogKind::Assistant, index);
            } else {
                self.finalize_markdown_stream_for(LogKind::Assistant, index);
                needs_invalidate = true;
            }
        }
        if needs_invalidate {
            self.invalidate_transcript_metrics();
        }
    }

    fn merge_reasoning_delta(&mut self, delta: &str) {
        if delta.is_empty() {
            return;
        }

        let index = self.ensure_reasoning_entry();
        let appended = if let Some(entry) = self.logs.get_mut(index) {
            merge_stream_text_with_delta(&mut entry.text, delta)
        } else {
            None
        };
        let Some(appended) = appended else {
            return;
        };
        // Phase only. Extracting the last thought line here used to feed a
        // second copy of the thinking text into the status row and forced a
        // status change on every token.
        self.reasoning_in_progress = true;
        self.stream_markdown_delta(LogKind::Reasoning, index, appended.as_str());
        self.invalidate_transcript_metrics();
    }

    fn merge_reasoning_content(&mut self, reasoning: &str) {
        let cleaned = sanitize_reasoning_text(reasoning);
        if cleaned.is_empty() {
            return;
        }

        let index = self.ensure_reasoning_entry();
        let streaming_active = self.entry_is_streaming(LogKind::Reasoning, index);
        let decision = self
            .logs
            .get(index)
            .map(|entry| reconcile_authoritative_text(entry.text.as_str(), cleaned.as_str()))
            .unwrap_or(AuthoritativeMerge::Replace);
        let replaced = decision == AuthoritativeMerge::Replace;
        if replaced {
            if let Some(entry) = self.logs.get_mut(index) {
                entry.text = cleaned;
                entry.markdown_cache = None;
            }
        }
        if streaming_active {
            // A complete frame closes the stream. Drop the incremental
            // collector and its partial cache so the card is rendered from the
            // one authoritative text, never from "streamed lines + full text".
            self.clear_markdown_stream_for(LogKind::Reasoning, index);
            if let Some(entry) = self.logs.get_mut(index) {
                entry.markdown_cache = None;
            }
            self.invalidate_transcript_metrics();
        } else if replaced {
            self.invalidate_transcript_metrics();
        }
        self.reasoning_in_progress = true;
    }

    fn merge_assistant_content(&mut self, content: &str) {
        let cleaned = sanitize_assistant_text(content);
        if cleaned.is_empty() {
            return;
        }

        let index = self.ensure_assistant_entry();
        let streaming_active = self.entry_is_streaming(LogKind::Assistant, index);
        let mut updated = false;
        if let Some(entry) = self.logs.get_mut(index) {
            let current = entry.text.trim();
            if current.is_empty() {
                entry.text = cleaned;
                entry.markdown_cache = None;
                updated = true;
            } else if is_equivalent_text(current, cleaned.as_str())
                || compact_text_for_compare(current)
                    .ends_with(compact_text_for_compare(cleaned.as_str()).as_str())
            {
                updated = false;
            } else if compact_text_for_compare(cleaned.as_str())
                .starts_with(compact_text_for_compare(current).as_str())
            {
                entry.text = cleaned;
                entry.markdown_cache = None;
                updated = true;
            } else {
                if !entry.text.ends_with('\n') {
                    entry.text.push('\n');
                }
                entry.text.push_str(cleaned.as_str());
                entry.markdown_cache = None;
                updated = true;
            }
        }
        let mut needs_invalidate = updated;
        if streaming_active {
            if updated {
                self.clear_markdown_stream_for(LogKind::Assistant, index);
            } else {
                self.finalize_markdown_stream_for(LogKind::Assistant, index);
                needs_invalidate = true;
            }
        }
        if needs_invalidate {
            self.invalidate_transcript_metrics();
        }
    }

    fn merge_final_answer(&mut self, answer: &str) {
        let cleaned = sanitize_assistant_text(answer);
        if cleaned.is_empty() {
            return;
        }

        let index = self.ensure_assistant_entry();
        let streaming_active = self.entry_is_streaming(LogKind::Assistant, index);
        let mut updated = false;
        if let Some(entry) = self.logs.get_mut(index) {
            let current = entry.text.trim();
            if current.is_empty() {
                entry.text = cleaned;
                entry.markdown_cache = None;
                updated = true;
            } else if is_equivalent_text(current, cleaned.as_str())
                || compact_text_for_compare(current)
                    .ends_with(compact_text_for_compare(cleaned.as_str()).as_str())
            {
                if cleaned.chars().count() > current.chars().count() {
                    entry.text = cleaned;
                    entry.markdown_cache = None;
                    updated = true;
                }
            } else if compact_text_for_compare(cleaned.as_str())
                .starts_with(compact_text_for_compare(current).as_str())
            {
                entry.text = cleaned;
                entry.markdown_cache = None;
                updated = true;
            } else {
                if !entry.text.ends_with("\n\n") {
                    if !entry.text.ends_with('\n') {
                        entry.text.push('\n');
                    }
                    entry.text.push('\n');
                }
                entry.text.push_str(cleaned.as_str());
                entry.markdown_cache = None;
                updated = true;
            }
        }
        let mut needs_invalidate = updated;
        if streaming_active {
            if updated {
                self.clear_markdown_stream_for(LogKind::Assistant, index);
            } else {
                self.finalize_markdown_stream_for(LogKind::Assistant, index);
                needs_invalidate = true;
            }
        }
        if needs_invalidate {
            self.invalidate_transcript_metrics();
        }
    }

    fn push_log(&mut self, kind: LogKind, text: String) -> usize {
        self.push_stamped_log(kind, text, None)
    }

    fn push_stamped_log(&mut self, kind: LogKind, text: String, durable_id: Option<&str>) -> usize {
        let text = if matches!(kind, LogKind::Info | LogKind::Error) {
            localize_cli_notice(self.display_language.as_str(), text.as_str())
        } else {
            text
        };
        self.logs.push(LogEntry {
            cell_id: self.next_cell_id,
            kind,
            text,
            special: None,
            markdown_cache: None,
            durable_id: durable_id.map(str::to_string),
        });
        self.next_cell_id = self.next_cell_id.wrapping_add(1);
        self.invalidate_transcript_metrics();
        while self.logs.len() > MAX_LOG_ENTRIES {
            self.pop_oldest_log_entry();
        }
        while self.logs.len() > 1 && self.total_log_chars() > MAX_LOG_TOTAL_CHARS {
            self.pop_oldest_log_entry();
        }

        if self.logs.is_empty() {
            self.transcript_selected = None;
        } else if self.focus_area == FocusArea::Transcript {
            self.transcript_selected = Some(self.logs.len().saturating_sub(1));
        } else if let Some(index) = self.transcript_selected {
            let max_index = self.logs.len().saturating_sub(1);
            self.transcript_selected = Some(index.min(max_index));
        }

        self.logs.len().saturating_sub(1)
    }

    fn push_special_log(&mut self, kind: LogKind, text: String, special: SpecialLogEntry) -> usize {
        self.logs.push(LogEntry {
            cell_id: self.next_cell_id,
            kind,
            text,
            special: Some(special),
            markdown_cache: None,
            durable_id: None,
        });
        self.next_cell_id = self.next_cell_id.wrapping_add(1);
        self.invalidate_transcript_metrics();
        while self.logs.len() > MAX_LOG_ENTRIES {
            self.pop_oldest_log_entry();
        }
        while self.logs.len() > 1 && self.total_log_chars() > MAX_LOG_TOTAL_CHARS {
            self.pop_oldest_log_entry();
        }

        if self.logs.is_empty() {
            self.transcript_selected = None;
            0
        } else {
            if self.focus_area == FocusArea::Transcript {
                self.transcript_selected = Some(self.logs.len().saturating_sub(1));
            } else if let Some(index) = self.transcript_selected {
                let max_index = self.logs.len().saturating_sub(1);
                self.transcript_selected = Some(index.min(max_index));
            }
            self.logs.len().saturating_sub(1)
        }
    }

    fn push_patch_call_log(&mut self, args: &Value, key: Option<ToolCallKey>) -> bool {
        let Some(special) = build_pending_patch_log(args, self.is_zh_language()) else {
            return false;
        };
        let text = special.summary_text();
        let index = self.push_special_log(LogKind::Tool, text, special);
        self.register_created_tool_card(key, TempToolKind::Patch, index);
        true
    }

    fn push_command_call_log(&mut self, args: &Value, key: Option<ToolCallKey>) -> bool {
        let Some(special) = build_pending_command_log(args, self.is_zh_language()) else {
            return false;
        };
        let text = special.summary_text();
        let index = self.push_special_log(LogKind::Tool, text, special);
        self.register_created_tool_card(key, TempToolKind::Command, index);
        true
    }

    fn upsert_command_session_log(&mut self, update: &CommandSessionUpdate) {
        let primary = self.command_sessions.primary_for_view(&update.view);
        let special = build_command_session_log(&update.view, self.is_zh_language());
        let text = special.summary_text();

        if let Some(index) = self
            .command_log_indices
            .get(primary.as_str())
            .copied()
            .filter(|index| *index < self.logs.len())
        {
            if let Some(entry) = self.logs.get_mut(index) {
                entry.text = text;
                entry.special = Some(special);
                entry.markdown_cache = None;
            }
            self.register_command_log_refs(&update.view, index);
            self.invalidate_transcript_metrics();
            return;
        }

        if let Some(index) = update
            .view
            .tool_call_id
            .as_deref()
            .and_then(|tool_call_id| self.command_log_indices.get(tool_call_id).copied())
            .filter(|index| *index < self.logs.len())
        {
            if let Some(entry) = self.logs.get_mut(index) {
                entry.text = text;
                entry.special = Some(special);
                entry.markdown_cache = None;
            }
            self.register_command_log_refs(&update.view, index);
            self.invalidate_transcript_metrics();
            return;
        }

        let index = self.push_special_log(LogKind::Tool, text, special);
        self.register_command_log_refs(&update.view, index);
    }

    fn register_command_log_refs(&mut self, view: &CommandSessionView, index: usize) {
        if view.command_session_id.is_some() {
            if let Some(tool_call_id) = view.tool_call_id.as_deref() {
                self.command_log_indices.remove(tool_call_id);
            }
        }
        for reference in view.ref_ids() {
            self.command_log_indices
                .insert(reference.to_string(), index);
        }
    }

    fn push_generic_tool_call_log(&mut self, tool: &str, args: &Value, key: Option<ToolCallKey>) {
        let special = build_pending_tool_log(tool, args, self.is_zh_language());
        let text = special.summary_text();
        let index = self.push_special_log(LogKind::Tool, text, special);
        self.register_created_tool_card(key, TempToolKind::Generic(tool.to_string()), index);
    }

    /// The engine sends the whole plan on every `update_plan`, so the card the
    /// reader already has is rewritten rather than joined by a second one. A
    /// plan that no longer sits at the tail starts a new card, the way a later
    /// thought does.
    fn apply_plan_update(&mut self, payload: &Value) {
        let is_zh = self.is_zh_language();
        let Some(parsed) = plan_panel::PlanLogEntry::parse(payload, is_zh) else {
            return;
        };
        let special = SpecialLogEntry::Plan(parsed);
        let text = special.summary_text();
        let tail = self.logs.len().checked_sub(1);
        if let Some(index) = tail {
            let is_plan_card = self.logs[index]
                .special
                .as_ref()
                .is_some_and(|entry| matches!(entry, SpecialLogEntry::Plan(_)));
            if is_plan_card {
                self.logs[index].special = Some(special);
                self.logs[index].text = text;
                self.invalidate_transcript_metrics();
                return;
            }
        }
        self.push_special_log(LogKind::Plan, text, special);
    }

    fn register_created_tool_card(
        &mut self,
        key: Option<ToolCallKey>,
        kind: TempToolKind,
        index: usize,
    ) {
        if let Some(key) = key {
            self.tool_log_indices.insert(key, index);
            return;
        }
        self.pending_temp_tool_cells
            .push_back(PendingTempToolCell { kind, index });
        while self.pending_temp_tool_cells.len() > MAX_PENDING_TEMP_TOOL_CELLS {
            self.pending_temp_tool_cells.pop_front();
        }
    }

    fn complete_patch_log(&mut self, payload: &Value) {
        let mut special = build_completed_patch_log(payload, self.is_zh_language());
        let key = ToolCallKey::from_payload(payload);
        if let Some(index) = self.resolve_pending_tool_cell("", key.as_ref()) {
            let previous_special = self.logs.get(index).and_then(|entry| entry.special.clone());
            if let Some(previous_special) = previous_special.as_ref() {
                special.inherit_pending_context_from(previous_special);
            }
            self.write_completed_tool_cell(index, special);
            return;
        }
        let text = special.summary_text();
        self.push_special_log(LogKind::Tool, text, special);
    }

    fn complete_command_log(&mut self, payload: &Value) -> bool {
        let Some(special) = build_completed_command_log(payload, self.is_zh_language()) else {
            return false;
        };
        let key = ToolCallKey::from_payload(payload);
        if let Some(index) = self.resolve_pending_tool_cell("", key.as_ref()) {
            self.write_completed_tool_cell(index, special);
            return true;
        }
        self.push_special_log(LogKind::Tool, special.summary_text(), special);
        true
    }

    fn complete_generic_tool_log(&mut self, tool: &str, payload: &Value) {
        let key = ToolCallKey::from_payload(payload);
        if let Some(index) = self.resolve_pending_tool_cell(tool, key.as_ref()) {
            // The pending card already resolved its verb, and a settled sub-agent
            // call reads differently ("Waiting for" becomes "Finished waiting").
            let inherited = self.presentation_at(index);
            let mut special =
                build_completed_tool_log(tool, payload, self.is_zh_language(), inherited);
            if let Some(previous) = self
                .logs
                .get(index)
                .and_then(|entry| entry.special.as_ref())
            {
                special.inherit_pending_context_from(previous);
            }
            self.write_completed_tool_cell(index, special);
            return;
        }
        let special = build_completed_tool_log(tool, payload, self.is_zh_language(), None);
        self.push_special_log(LogKind::Tool, special.summary_text(), special);
    }

    /// The verb the card at `index` was built with, so a result can settle it
    /// into the right tense instead of re-deriving one from the tool name.
    fn presentation_at(&self, index: usize) -> Option<crate::tool_presentation::ToolPresentation> {
        match self.logs.get(index)?.special.as_ref()? {
            SpecialLogEntry::Tool(entry) => Some(entry.presentation),
            _ => None,
        }
    }

    /// Locate the pending card a tool result belongs to. Stable `tool_call_id`
    /// keys always win. Cards created before an ID was known are migrated
    /// explicitly once the result carries the stable ID; fully ID-less streams
    /// consume pending cards in arrival order. Name-and-position reverse search
    /// is never used to associate results.
    fn resolve_pending_tool_cell(
        &mut self,
        result_tool: &str,
        key: Option<&ToolCallKey>,
    ) -> Option<usize> {
        if let Some(key) = key {
            if let Some(index) = self
                .tool_log_indices
                .get(key)
                .copied()
                .filter(|index| *index < self.logs.len())
            {
                return Some(index);
            }
            let position = self.pending_temp_tool_cell_position(result_tool)?;
            let cell = self.pending_temp_tool_cells.remove(position)?;
            self.tool_log_indices.insert(key.clone(), cell.index);
            return Some(cell.index);
        }
        let position = self.pending_temp_tool_cell_position(result_tool)?;
        self.pending_temp_tool_cells
            .remove(position)
            .map(|cell| cell.index)
    }

    fn pending_temp_tool_cell_position(&self, result_tool: &str) -> Option<usize> {
        self.pending_temp_tool_cells.iter().position(|cell| {
            cell.index < self.logs.len()
                && cell
                    .kind
                    .matches_result(result_tool, self.logs[cell.index].special.as_ref())
        })
    }

    fn write_completed_tool_cell(&mut self, index: usize, special: SpecialLogEntry) {
        if let Some(entry) = self.logs.get_mut(index) {
            entry.text = special.summary_text();
            entry.special = Some(special);
            entry.markdown_cache = None;
        }
        self.invalidate_transcript_metrics();
    }

    /// Fold one durable line into the transcript by item identity. A cell already
    /// stamped with this `item_id` carries an earlier revision of the same answer,
    /// so it is overwritten in place; an unstamped tail cell that the interrupted
    /// stream only partly filled is completed and adopted. Neither case may append,
    /// otherwise replay would show the same answer twice (根治方案 §10 去重).
    fn heal_durable_line(&mut self, kind: LogKind, text: &str, item_id: &str) {
        let cleaned = text.trim();
        if cleaned.is_empty() {
            return;
        }
        let start = self.logs.len().saturating_sub(MAX_HEAL_SCAN_CELLS);
        for (index, entry) in self.logs.iter().enumerate().skip(start).rev() {
            if entry.kind != kind {
                continue;
            }
            if entry.durable_id.as_deref() == Some(item_id) {
                self.fold_durable_cell(index, cleaned, item_id);
                return;
            }
            // Already on screen in full: the stream or an earlier pass wrote it.
            if entry.text.contains(cleaned) {
                return;
            }
            if entry.durable_id.is_none() && cleaned.starts_with(entry.text.trim()) {
                self.fold_durable_cell(index, cleaned, item_id);
                return;
            }
        }
        self.push_stamped_log(kind, cleaned.to_string(), Some(item_id));
    }

    /// Overwrite one transcript cell with the authoritative durable text and bind
    /// it to the item it came from. A cell that already holds more than this
    /// revision keeps its own text: the local stream saw the longer tail.
    fn fold_durable_cell(&mut self, index: usize, text: &str, item_id: &str) {
        let Some(entry) = self.logs.get_mut(index) else {
            return;
        };
        if entry.text.contains(text) {
            if entry.durable_id.is_none() {
                entry.durable_id = Some(item_id.to_string());
            }
            return;
        }
        entry.text = text.to_string();
        entry.durable_id = Some(item_id.to_string());
        entry.markdown_cache = None;
        self.invalidate_transcript_metrics();
    }
}

impl Drop for TuiApp {
    fn drop(&mut self) {
        self.release_thread_lease(&self.session_id, self.open_lease_token);
    }
}

/// Transcript lines carried by one projected history record, in display order:
/// reasoning first, then the answer. Snapshot recovery and durable replay share
/// this projection so both paths land identical text (根治方案 §10).
/// Raw mode drops every span and card prefix: one styled-free line per source
/// line, so a terminal mouse selection copies the text and nothing else.
fn raw_entry_lines(text: &str) -> Vec<Line<'static>> {
    if text.is_empty() {
        return vec![Line::from(String::new())];
    }
    text.lines()
        .map(|line| Line::from(line.to_string()))
        .collect()
}

fn record_transcript_lines(record: &Value) -> Vec<(LogKind, String)> {
    let role = record.get("role").and_then(Value::as_str).unwrap_or("");
    let content = history_content_to_text(record.get("content"));
    let reasoning = record
        .get("reasoning_content")
        .or_else(|| record.get("reasoning"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    match role {
        "user" => {
            let text = content.trim();
            if text.is_empty() {
                return Vec::new();
            }
            vec![(LogKind::User, text.to_string())]
        }
        "assistant" => {
            let mut lines = Vec::new();
            if !reasoning.is_empty() {
                lines.push((LogKind::Reasoning, reasoning.to_string()));
            }
            let cleaned = sanitize_assistant_text(content.as_str());
            if !cleaned.is_empty() {
                lines.push((LogKind::Assistant, cleaned));
            }
            lines
        }
        _ => Vec::new(),
    }
}

fn log_base_style(kind: LogKind) -> Style {
    super::theme::log_style(kind)
}

// Keep plain transcript cells visually close to Codex: one leading bullet
// on the first line, then hanging indents for wrapped and explicit newline content.
fn render_plain_lines(kind: LogKind, text: &str, style: Style, width: u16) -> Vec<Line<'static>> {
    let prefix = log_prefix(kind);
    let prefix_style = super::theme::log_prefix_style(kind);
    let prefix_width = UnicodeWidthStr::width(prefix).max(1);
    let leading_indent = Line::from(Span::styled(prefix.to_string(), prefix_style));
    let continuation_indent = Line::from(Span::styled(" ".repeat(prefix_width), style));
    let body_indent = Line::from(Span::styled(" ".repeat(prefix_width), style));
    let wrap_width = usize::from(width.max(1));
    let mut lines = Vec::new();

    for (segment_index, segment) in text.split('\n').enumerate() {
        let initial_indent = if segment_index == 0 {
            leading_indent.clone()
        } else {
            body_indent.clone()
        };
        let content = Line::from(vec![Span::styled(segment.to_string(), style)]);
        let wrapped = super::wrapping::word_wrap_line(
            &content,
            super::wrapping::RtOptions::new(wrap_width)
                .initial_indent(initial_indent)
                .subsequent_indent(continuation_indent.clone()),
        );

        if wrapped.is_empty() {
            lines.push(Line::from(Span::styled(prefix.to_string(), prefix_style)));
        } else {
            super::line_utils::push_owned_lines(wrapped.as_slice(), &mut lines);
        }
    }

    if lines.is_empty() {
        lines.push(Line::from(Span::styled(prefix.to_string(), prefix_style)));
    }
    lines
}
fn render_markdown_lines(kind: LogKind, text: &str, width: u16) -> Vec<Line<'static>> {
    let prefix = log_prefix(kind);
    let prefix_width = UnicodeWidthStr::width(prefix);
    let wrap_width = usize::from(width.max(1))
        .saturating_sub(prefix_width)
        .max(1);
    let style = log_base_style(kind);
    let rendered = super::markdown_render::render_markdown_text_with_width(text, Some(wrap_width));
    let mut lines = rendered.lines;
    if lines.is_empty() {
        return vec![Line::from(Span::styled(
            prefix.to_string(),
            super::theme::log_prefix_style(kind),
        ))];
    }
    lines[0].spans.insert(
        0,
        Span::styled(prefix.to_string(), super::theme::log_prefix_style(kind)),
    );
    for line in &mut lines {
        line.style = style.patch(line.style);
    }
    lines
}

fn markdown_stream_wrap_width(kind: LogKind, width: u16) -> usize {
    let prefix = log_prefix(kind);
    let prefix_width = UnicodeWidthStr::width(prefix);
    usize::from(width.max(1))
        .saturating_sub(prefix_width)
        .max(1)
}

fn style_markdown_lines(
    kind: LogKind,
    mut lines: Vec<Line<'static>>,
    add_prefix: bool,
) -> Vec<Line<'static>> {
    if lines.is_empty() {
        return Vec::new();
    }
    let style = log_base_style(kind);
    if add_prefix {
        let prefix = log_prefix(kind);
        lines[0].spans.insert(
            0,
            Span::styled(prefix.to_string(), super::theme::log_prefix_style(kind)),
        );
    }
    for line in &mut lines {
        line.style = style.patch(line.style);
    }
    lines
}

fn ensure_markdown_cache(entry: &mut LogEntry, width: u16) {
    let needs_refresh = entry
        .markdown_cache
        .as_ref()
        .is_none_or(|cache| cache.width != width);
    if !needs_refresh {
        return;
    }
    let lines = render_markdown_lines(entry.kind, entry.text.as_str(), width);
    entry.markdown_cache = Some(MarkdownCache { width, lines });
}

fn summarize_modal_text(text: &str, max_chars: usize) -> String {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let compact = normalized
        .split('\n')
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let compact = compact.split_whitespace().collect::<Vec<_>>().join(" ");
    let (mut output, truncated) = truncate_by_chars(compact.as_str(), max_chars);
    if truncated {
        output.push_str("...");
    }
    output
}

fn approval_prompt_text(request: &ApprovalRequest, is_zh: bool) -> String {
    match request.kind {
        ApprovalRequestKind::Patch => {
            if is_zh {
                "是否允许应用以下修改？".to_string()
            } else {
                "Would you like to make the following edits?".to_string()
            }
        }
        ApprovalRequestKind::Exec => {
            if is_zh {
                "是否允许执行这个命令？".to_string()
            } else {
                "Would you like to run this command?".to_string()
            }
        }
        ApprovalRequestKind::Control => {
            if is_apply_patch_tool_name(request.tool.as_str()) {
                if is_zh {
                    "是否允许应用以下修改？".to_string()
                } else {
                    "Would you like to make the following edits?".to_string()
                }
            } else if is_execute_command_tool_name(request.tool.as_str()) {
                if is_zh {
                    "是否允许执行这个命令？".to_string()
                } else {
                    "Would you like to run this command?".to_string()
                }
            } else if is_zh {
                "是否允许继续此次工具调用？".to_string()
            } else {
                "Would you like to continue with this tool call?".to_string()
            }
        }
    }
}

/// The codex approval-panel keys, in the order the three options are listed.
const APPROVAL_PANEL_KEYS: [char; 3] = ['y', 'a', 'n'];

/// 补丁预览行按首标记着色：增删行沿用 diff 配色，其余保持 dim。
fn patch_preview_body_lines(lines: Vec<String>) -> Vec<BodyLine> {
    lines
        .into_iter()
        .map(|line| {
            let style = match line.trim_start().chars().next() {
                Some('+') | Some('A') => super::theme::success_text(),
                Some('-') | Some('D') => super::theme::danger_text(),
                Some('M') => super::theme::warning_text(),
                Some('R') => super::theme::brand_text(),
                _ if line.trim_start().starts_with("@@")
                    || line.trim_start().starts_with("diff ") =>
                {
                    super::theme::accent_text()
                }
                _ => super::theme::secondary_text(),
            };
            BodyLine { text: line, style }
        })
        .collect()
}

/// Which answer a key sends. codex uses `y`/`a`/`n`/`c`; the engine only has
/// three answers, so `c` denies like `n` but is reported as a cancellation.
/// `Enter` keeps the highlighted row usable for keyboard-only users.
fn approval_response_for_key(
    code: KeyCode,
    selected_index: usize,
) -> Option<(ApprovalResponse, bool)> {
    match code {
        KeyCode::Esc | KeyCode::Char('c') | KeyCode::Char('C') => {
            Some((ApprovalResponse::Deny, true))
        }
        KeyCode::Char('n') | KeyCode::Char('N') => Some((ApprovalResponse::Deny, false)),
        KeyCode::Char('y') | KeyCode::Char('Y') => Some((ApprovalResponse::ApproveOnce, false)),
        KeyCode::Char('a') | KeyCode::Char('A') => Some((ApprovalResponse::ApproveSession, false)),
        KeyCode::Enter => Some((
            match selected_index.min(2) {
                1 => ApprovalResponse::ApproveSession,
                2 => ApprovalResponse::Deny,
                _ => ApprovalResponse::ApproveOnce,
            },
            false,
        )),
        _ => None,
    }
}

fn approval_option_labels(request: &ApprovalRequest, is_zh: bool) -> [String; 3] {
    match request.kind {
        ApprovalRequestKind::Patch => {
            if is_zh {
                [
                    "是，应用这些修改".to_string(),
                    "是，本会话内不再询问".to_string(),
                    "否，并告诉 Wunder 如何调整".to_string(),
                ]
            } else {
                [
                    "Yes, make the edits".to_string(),
                    "Yes, and don't ask again this session".to_string(),
                    "No, and tell Wunder what to do differently".to_string(),
                ]
            }
        }
        ApprovalRequestKind::Exec => {
            if is_zh {
                [
                    "是，仅执行这一次".to_string(),
                    "是，本会话内允许执行".to_string(),
                    "否，并告诉 Wunder 如何调整".to_string(),
                ]
            } else {
                [
                    "Yes, run it once".to_string(),
                    "Yes, allow it for this session".to_string(),
                    "No, and tell Wunder what to do differently".to_string(),
                ]
            }
        }
        ApprovalRequestKind::Control => {
            if is_execute_command_tool_name(request.tool.as_str()) {
                if is_zh {
                    [
                        "是，仅执行这一次".to_string(),
                        "是，本会话内允许执行".to_string(),
                        "否，并告诉 Wunder 如何调整".to_string(),
                    ]
                } else {
                    [
                        "Yes, run it once".to_string(),
                        "Yes, allow it for this session".to_string(),
                        "No, and tell Wunder what to do differently".to_string(),
                    ]
                }
            } else if is_zh {
                [
                    "是，继续".to_string(),
                    "是，本会话内持续允许".to_string(),
                    "否，并告诉 Wunder 如何调整".to_string(),
                ]
            } else {
                [
                    "Yes, continue".to_string(),
                    "Yes, allow it for this session".to_string(),
                    "No, and tell Wunder what to do differently".to_string(),
                ]
            }
        }
    }
}

fn next_large_paste_placeholder(counters: &mut HashMap<usize, usize>, char_count: usize) -> String {
    let base = format!("[Pasted Content {char_count} chars]");
    let next_suffix = counters.entry(char_count).or_insert(0);
    *next_suffix += 1;
    if *next_suffix == 1 {
        base
    } else {
        format!("{base} #{next_suffix}")
    }
}

fn expand_large_paste_placeholders(text: &str, pending: &[(String, String)]) -> String {
    if pending.is_empty() || text.is_empty() {
        return text.to_string();
    }

    let mut expanded = text.to_string();
    for (placeholder, actual) in pending {
        if expanded.contains(placeholder) {
            expanded = expanded.replacen(placeholder, actual, 1);
        }
    }
    expanded
}

// Keep one spacer row before every transcript entry after the first so the
// chat stream breathes more like the reference Codex TUI while preserving
// correct scroll math.
fn transcript_entry_spacing_before(index: usize) -> usize {
    usize::from(index > 0)
}

/// Rows a collapsed thinking block keeps before its fold and disclosure rows.
const REASONING_FOLD_LINES: usize = 3;

/// The metrics side of the thinking fold: a collapsed block keeps its head plus the two
/// hint rows, an open one carries a single row that closes it, and a short block carries
/// neither.
fn reasoning_folded_rows(full_rows: usize, expanded: bool) -> usize {
    if full_rows <= REASONING_FOLD_LINES {
        return full_rows;
    }
    if expanded {
        full_rows.saturating_add(1)
    } else {
        REASONING_FOLD_LINES + 2
    }
}

fn fold_reasoning_lines(lines: &mut Vec<Line<'static>>, is_zh: bool) {
    if lines.len() <= REASONING_FOLD_LINES {
        return;
    }
    let omitted = lines.len().saturating_sub(REASONING_FOLD_LINES);
    lines.truncate(REASONING_FOLD_LINES);
    lines.push(fold_marker_line(if is_zh {
        format!("+{omitted} 行")
    } else {
        format!("+{omitted} lines")
    }));
    lines.push(Line::from(Span::styled(
        if is_zh {
            "  + 展开思考 (enter)".to_string()
        } else {
            "  + Show thinking (enter)".to_string()
        },
        super::theme::tool_fold_hint(),
    )));
}

fn current_activity_elapsed_secs(started_at: Option<Instant>, settled_secs: f64) -> u64 {
    let live_secs = started_at
        .map(|started| settled_secs + started.elapsed().as_secs_f64())
        .unwrap_or(settled_secs);
    live_secs.max(0.0).round() as u64
}

/// How a complete ("authoritative") frame reconciles with text accumulated from
/// live deltas. A full frame is never an append: appending it to the delta text
/// is what makes a whole thinking block appear twice, and a second full frame
/// (`llm_output` followed by `final`) then appends it a third time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AuthoritativeMerge {
    Keep,
    Replace,
}

fn reconcile_authoritative_text(current: &str, incoming: &str) -> AuthoritativeMerge {
    if incoming.trim().is_empty() {
        return AuthoritativeMerge::Keep;
    }
    let current_compact = compact_text_for_compare(current);
    let incoming_compact = compact_text_for_compare(incoming);
    if current_compact.is_empty() {
        return AuthoritativeMerge::Replace;
    }
    if current_compact == incoming_compact {
        // Prefer the fuller spelling (markdown/whitespace) without changing
        // what the reader sees.
        return if incoming.chars().count() > current.chars().count() {
            AuthoritativeMerge::Replace
        } else {
            AuthoritativeMerge::Keep
        };
    }
    if incoming_compact.starts_with(current_compact.as_str()) {
        // The full frame is the delta text plus its tail: the same block.
        return AuthoritativeMerge::Replace;
    }
    if current_compact.starts_with(incoming_compact.as_str()) {
        // The live stream already holds more text than this frame; do not rewind.
        return AuthoritativeMerge::Keep;
    }
    // Neither contains the other. One turn owns one thinking block, so the
    // complete frame wins over the incremental draft. Absolutely no append.
    AuthoritativeMerge::Replace
}

/// One short line naming a queued message: whitespace is flattened so a pasted
/// paragraph still fits the transcript row it is announced on.
fn queued_prompt_preview(prompt: &str) -> String {
    const PREVIEW_CHARS: usize = 48;
    let flat = prompt.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= PREVIEW_CHARS {
        return flat;
    }
    let mut preview: String = flat.chars().take(PREVIEW_CHARS).collect();
    preview.push('…');
    preview
}

fn format_busy_activity_line(
    is_zh: bool,
    elapsed_secs: u64,
    stream_catchup_mode: bool,
    terminal_focused: bool,
    reasoning_active: bool,
) -> String {
    let elapsed = fmt_elapsed_compact(elapsed_secs);
    // The thinking text lives in the transcript card and nowhere else. The
    // status row only names the phase: echoing the last thought line here made
    // the same sentence appear twice and repaint on every reasoning token.
    let label = match (is_zh, reasoning_active) {
        (true, true) => "思考",
        (true, false) => "运行中",
        (false, true) => "Thinking",
        (false, false) => "Working",
    };
    let hint = if is_zh {
        "Esc 可中断"
    } else {
        "esc to interrupt"
    };
    let mut parts = vec![format!(
        "{} {label} ({elapsed} · {hint})",
        super::activity_indicator::RUNNING_INDICATOR
    )];
    if stream_catchup_mode {
        parts.push(if is_zh {
            "追帧中".to_string()
        } else {
            "catch-up".to_string()
        });
    }
    if !terminal_focused {
        parts.push(if is_zh {
            "未聚焦".to_string()
        } else {
            "unfocused".to_string()
        });
    }
    parts.join(" · ")
}

/// Compact elapsed time: `41s`, then `1m 53s`, then `1h 02m 03s`. A seconds-only counter
/// is unreadable past a minute and a padded clock wastes width in a one-line status.
fn fmt_elapsed_compact(elapsed_secs: u64) -> String {
    match elapsed_secs {
        0..60 => format!("{elapsed_secs}s"),
        60..=3599 => format!("{}m {:02}s", elapsed_secs / 60, elapsed_secs % 60),
        _ => format!(
            "{}h {:02}m {:02}s",
            elapsed_secs / 3600,
            (elapsed_secs % 3600) / 60,
            elapsed_secs % 60
        ),
    }
}

fn stream_event_id(event: &StreamEvent) -> i64 {
    event
        .id
        .as_deref()
        .and_then(|value| value.parse::<i64>().ok())
        .or_else(|| event.data.get("event_id").and_then(Value::as_i64))
        .or_else(|| {
            event
                .data
                .get("data")
                .and_then(|value| value.get("event_id"))
                .and_then(Value::as_i64)
        })
        .unwrap_or(0)
}

/// Appends one part of the footer's right cluster, keeping the dot only between
/// parts that actually exist.
fn push_footer_part(spans: &mut Vec<Span<'static>>, span: Span<'static>) {
    if !spans.is_empty() {
        spans.push(Span::raw(" · "));
    }
    spans.push(span);
}

/// The context figure the footer closes with: used over total, `1.2k/128k`.
///
/// The pair carries its own meaning, so no label sits beside it in either
/// language and the footer spends its columns on the numbers instead. When the
/// window size is unknown only what has been used is shown, and when nothing has
/// been recorded at all the figure is left out rather than faked as a percentage.
fn format_footer_context_summary(used_tokens: i64, max_context: Option<u32>) -> Option<String> {
    let used = used_tokens.max(0);
    if let Some(max) = max_context.filter(|max| *max > 0) {
        return Some(format!(
            "{}/{}",
            format_compact_tokens(used),
            format_compact_tokens(i64::from(max))
        ));
    }
    (used > 0).then(|| format_compact_tokens(used))
}

/// Token count in the footer's own unit: exact below a thousand, then `k` and
/// `M`. A decimal is kept only while it carries meaning, so 1000 reads `1k` and
/// 1200 reads `1.2k`.
fn format_compact_tokens(tokens: i64) -> String {
    let tokens = tokens.max(0);
    let (value, unit) = if tokens >= 1_000_000 {
        (tokens as f64 / 1_000_000.0, "M")
    } else if tokens >= 1_000 {
        (tokens as f64 / 1_000.0, "k")
    } else {
        return tokens.to_string();
    };
    let mut rounded = if value >= 10.0 {
        format!("{:.0}", value)
    } else {
        format!("{:.1}", value)
    };
    if rounded.ends_with(".0") {
        rounded.truncate(rounded.len() - 2);
    }
    format!("{}{}", rounded, unit)
}

#[cfg(test)]
mod queue_tests;
#[cfg(test)]
pub(crate) mod snapshot_tests;
#[cfg(test)]
mod tests;
