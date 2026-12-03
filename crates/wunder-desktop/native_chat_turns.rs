//! Durable user-turn projection. Execution turns never allocate page rows.
use super::{
    attachment_from_value, message_from_value, NativeDesktop, NativeMessage, NativeSubagentCard,
    NativeWorkflowEntry,
};
use anyhow::{anyhow, Result};
use serde_json::{json, Value};
use wunder_server::{
    stable_core::thread_view::{ChatViewRow, ViewMessage},
    storage::StorageBackend,
};

/// Child-run cards one turn projects. A turn spawning more children than the
/// cap keeps the newest cards; the runtime list view remains the full index.
const MAX_TURN_SUBAGENTS: usize = 8;

#[derive(Debug, Clone, PartialEq)]
pub struct NativeChatTurn {
    pub root_id: String,
    pub user: NativeMessage,
    pub assistant: NativeMessage,
    /// The turn's model rounds in durable order. One round is the unit the
    /// runtime registers as a single `assistant_message` item, so it carries
    /// that round's thinking, its answer block and the tools it invoked.
    pub rounds: Vec<NativeChatRound>,
    /// Child runs spawned by this turn, in durable order. Cards render at the
    /// turn's tail, matching the web messenger's subagent panel.
    pub subagents: Vec<NativeSubagentCard>,
    /// Authoritative total, independent of the retained process page.
    pub process_steps: i64,
    /// The turn's latest durable plan, so the input-dock capsule survives a
    /// thread switch instead of living only in the live turn.
    pub plan: Option<NativePlanView>,
    /// A pending 问询面板 the turn stopped on. The panel is interactive
    /// metadata, independent of the reply body, so reopening a thread restores
    /// it exactly as it was published.
    pub question_panel: Option<Value>,
    /// Why the execution settled as a failure, when the runtime recorded one.
    /// Restored history renders the same error card the live stream showed.
    pub failure: Option<NativeChatFailure>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct NativeChatFailure {
    /// Runtime error code; surfaces classify it instead of parsing the text.
    pub code: String,
    pub message: String,
}

impl NativeChatFailure {
    fn from_view(
        view: &Option<wunder_server::stable_core::thread_view::ThreadFailureView>,
    ) -> Option<Self> {
        let view = view.as_ref()?;
        let message = view.message.trim();
        if message.is_empty() {
            return None;
        }
        Some(Self {
            code: view.code.clone(),
            message: message.to_owned(),
        })
    }

    /// A detailed turn carries the raw turn record, whose `payload` is the
    /// failure the executor committed when the execution settled.
    fn from_turn(status: &Value, root: &Value) -> Option<Self> {
        if !matches!(status.as_str(), Some("failed" | "rejected")) {
            return None;
        }
        let failure = wunder_server::stable_core::thread_view::ThreadFailureView::from_payload(
            &root["payload"],
        )?;
        Some(Self {
            code: failure.code,
            message: failure.message,
        })
    }
}

/// Bounded plan projection of one user turn: the same explanation and tri-state
/// steps the 计划面板 tool publishes.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NativePlanView {
    pub explanation: String,
    pub steps: Vec<NativePlanStep>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct NativePlanStep {
    pub step: String,
    pub status: String,
}

impl NativePlanView {
    fn from_payload(plan: &wunder_server::stable_core::thread_view::ThreadPlanView) -> Self {
        Self {
            explanation: plan.explanation.clone(),
            steps: plan
                .steps
                .iter()
                .map(|step| NativePlanStep {
                    step: step.step.clone(),
                    status: step.status.clone(),
                })
                .collect(),
        }
    }
}

/// Compact thread-open projection. It intentionally contains no process
/// entries: detailed tool history is keyset-paged when the user opens the
/// work-process bar, keeping initial selection fast on slow storage.
pub fn load_turn_headers(
    state: &wunder_server::state::AppState,
    user: &str,
    session: &str,
) -> Result<Vec<NativeChatTurn>> {
    let (turns, _, _) = load_turn_header_page(state, user, session, None)?;
    Ok(turns)
}

/// One bounded, chronological display page. `before` is the exclusive user
/// round of the oldest page already retained by the client.
pub fn load_turn_header_page(
    state: &wunder_server::state::AppState,
    user: &str,
    session: &str,
    before: Option<i64>,
) -> Result<(Vec<NativeChatTurn>, Option<i64>, bool)> {
    let (turns, before, has_more, _) = load_turn_header_snapshot(state, user, session, before)?;
    Ok((turns, before, has_more))
}

/// The page's durable waterline is captured in its storage read transaction,
/// before assembling rows. Replaying after this cursor cannot skip a commit
/// racing the initial history read.
pub(super) fn load_turn_header_snapshot(
    state: &wunder_server::state::AppState,
    user: &str,
    session: &str,
    before: Option<i64>,
) -> Result<(Vec<NativeChatTurn>, Option<i64>, bool, i64)> {
    let page = state
        .storage
        .thread_view_page(user, session, "chat", before, 12)?;
    let turns = page
        .chat
        .iter()
        .filter_map(|chat| load_turn_header(&*state.storage, user, session, chat))
        .collect::<Vec<_>>();
    Ok((turns, page.next_before, page.has_more, page.view_seq))
}

/// One model round of an assistant turn.
#[derive(Debug, Clone, PartialEq)]
pub struct NativeChatRound {
    /// Stable assistant item identity. Reasoning and process-page rows use
    /// this exact id, so a passive refresh updates the live thought instead of
    /// appending a second completed copy.
    pub item_id: String,
    pub round: i64,
    /// Model-round ordinals restart for a continuation execution.
    pub execution: String,
    /// Only the authoritative reply stays outside the work-process fold.
    pub is_answer: bool,
    pub reasoning: String,
    pub text: String,
    /// Folded-row metrics of this round, shown on its thinking row: context
    /// occupancy of the request and the measured thinking span.
    pub tokens: String,
    pub duration: String,
    pub items: Vec<NativeWorkflowEntry>,
}

impl NativeDesktop {
    pub fn load_chat_turns(&self, session: &str) -> Result<Vec<NativeChatTurn>> {
        load_turns(self.state(), self.user_id(), session)
    }

    /// Passive detail refresh: sample the durable cursor *before* reading rows,
    /// so a concurrent commit is either included or picked up on the next tick.
    /// A stable child needs only the indexed cursor lookup, not its entire tail.
    pub fn load_changed_chat_turns(
        &self,
        session: &str,
        previous: Option<i64>,
    ) -> Result<Option<(i64, Vec<NativeChatTurn>)>> {
        let cursor = self
            .state()
            .storage
            .latest_thread_change_seq_by_session(session)?;
        if previous == Some(cursor) {
            return Ok(None);
        }
        Ok(Some((cursor, self.load_chat_turns(session)?)))
    }

    pub fn load_chat_history_page(
        &self,
        session: &str,
        before: i64,
    ) -> Result<(Vec<NativeChatTurn>, Option<i64>, bool)> {
        load_turn_header_page(self.state(), self.user_id(), session, Some(before))
    }
}

pub(super) fn load_turns(
    state: &wunder_server::state::AppState,
    user: &str,
    session: &str,
) -> Result<Vec<NativeChatTurn>> {
    let mut roots = state.storage.list_thread_turns(user, session, None, 50)?;
    roots.reverse();
    roots
        .iter()
        .filter_map(|root| load_turn(state, user, session, root).transpose())
        .collect()
}

pub(super) fn load_turn(
    state: &wunder_server::state::AppState,
    user: &str,
    session: &str,
    root: &Value,
) -> Result<Option<NativeChatTurn>> {
    let storage = &state.storage;
    let id = root["turn_id"]
        .as_str()
        .ok_or_else(|| anyhow!("missing root identity"))?;
    // Read a bounded tail. The process has its own bidirectional pager; opening
    // a conversation must never replay a whole long-running turn or reject it
    // because it contains more items than the initial display window.
    let detail =
        storage.get_thread_turn_page(user, session, id, Some(i64::MAX), None, 24, false)?;
    let mut items = detail
        .as_ref()
        .and_then(|v| v["items"].as_array())
        .cloned()
        .unwrap_or_default();
    if !items
        .iter()
        .any(|item| item["kind"] == "user_message" && item["turn_id"] == id)
    {
        if let Some(first) = storage.get_thread_turn(user, session, id, -1, 1, false)? {
            if let Some(input) = first["items"].as_array().and_then(|rows| rows.first()) {
                items.insert(0, input.clone());
            }
        }
    }
    // The latest answer can precede hundreds of tools. Resolve its stable
    // identity from the bounded presentation projection, not the tail window.
    let chat = super::chat_process::chat_row(state, user, session, root)?;
    if let Some(chat) = &chat {
        if !chat.assistant.item_id.is_empty()
            && !items
                .iter()
                .any(|item| item["item_id"] == chat.assistant.item_id)
        {
            if let Some(answer) =
                storage.get_thread_item(user, session, &chat.assistant.item_id, false)?
            {
                items.push(answer);
            }
        }
    }
    if !items
        .iter()
        .any(|item| item["kind"] == "user_message" && item["turn_id"] == id)
    {
        // Accepted input stays queue control state until execution commits it.
        // The chat row already projects that pending body, so a queued turn (or
        // one that failed before its first commit) still shows its message.
        if let Some(chat) = &chat {
            if !chat.user.item_id.is_empty() {
                items.push(json!({
                    "kind": "user_message",
                    "turn_id": id,
                    "item_id": chat.user.item_id,
                    "status": "completed",
                    "payload": {
                        "content": chat.user.content,
                        "attachments": chat.user.attachments,
                    },
                }));
            }
        }
    }
    sort_process_items(&mut items, |item| item);
    // A stop can land before an assistant item is committed, leaving that round
    // with an empty payload while its streamed text is already durable as
    // blocks. Recover every round's own fields: the timeline is per round, so
    // reviving only the newest answer silently drops the earlier ones.
    recover_fields(&**storage, user, session, &mut items)?;
    let mut projected = project_turn(root, &items);
    if let (Some(turn), Some(chat)) = (&mut projected, chat) {
        turn.process_steps = chat
            .process_count
            .unwrap_or(chat.workflow_count + chat.reasoning_count);
        if let Some(stats) = &chat.assistant.stats {
            turn.assistant.stats = super::NativeMessageStats::from_payload(stats);
        }
        // Cards are presentation metadata, independent of the process tail.
        if !chat.subagents.is_empty() {
            turn.subagents = chat
                .subagents
                .iter()
                .rev()
                .take(MAX_TURN_SUBAGENTS)
                .filter_map(|card| {
                    let mut runtime = card.clone();
                    runtime["can_terminate"] = card["canTerminate"].clone();
                    NativeSubagentCard::from_payload(
                        &json!({"item_id":card["key"],"runtime":runtime}),
                    )
                })
                .collect();
            turn.subagents.reverse();
        }
        turn.plan = chat.plan.as_ref().map(NativePlanView::from_payload);
        turn.question_panel = pending_question_panel(&chat);
    }
    Ok(projected)
}

/// Whether a projected row carries only the head of its durable body.
///
/// The chat view keeps `content` to a byte-bounded preview and leaves the rest
/// to the lazy `body` reference. Because the preview is byte bounded, a long
/// Chinese answer stops mid-sentence instead of degrading to a whole paragraph.
fn preview_is_partial(message: &ViewMessage) -> bool {
    !message.item_id.is_empty()
        && message
            .body
            .as_ref()
            .is_some_and(|body| body.bytes > message.content.len())
}

/// Restore the whole message text for a projected row.
///
/// The desktop renders and copies the answer the row carries, so a row whose
/// preview stops short of its durable body is resolved once from the indexed
/// item. Reading the item (instead of paging the body) keeps the repair to a
/// single lookup per truncated message.
fn durable_text(
    storage: &dyn StorageBackend,
    user: &str,
    session: &str,
    message: &ViewMessage,
) -> String {
    if !preview_is_partial(message) {
        return message.content.clone();
    }
    let Ok(Some(item)) = storage.get_thread_item(user, session, &message.item_id, false) else {
        return message.content.clone();
    };
    let payload = item.get("payload").unwrap_or(&item);
    payload
        .get("content")
        .and_then(wunder_server::stable_core::thread_view::message_content_text)
        .unwrap_or_else(|| message.content.clone())
}

fn load_turn_header(
    storage: &dyn StorageBackend,
    user: &str,
    session: &str,
    chat: &ChatViewRow,
) -> Option<NativeChatTurn> {
    let id = chat.root_turn_id.as_str();
    if id.is_empty() {
        return None;
    }
    let mut user_text = durable_text(storage, user, session, &chat.user);
    let mut user_attachments = chat
        .user
        .attachments
        .iter()
        .filter_map(attachment_from_value)
        .collect::<Vec<_>>();
    if user_text.is_empty() && !chat.user.item_id.is_empty() {
        // Rows projected before multipart content was flattened kept an empty
        // preview. Repair just those rows from the indexed durable item.
        if let Ok(Some(item)) = storage.get_thread_item(user, session, &chat.user.item_id, false) {
            let payload = item.get("payload").unwrap_or(&item);
            if let Some(text) = payload
                .get("content")
                .and_then(wunder_server::stable_core::thread_view::message_content_text)
            {
                user_text = text;
            }
            if user_attachments.is_empty() {
                user_attachments = payload
                    .get("attachments")
                    .and_then(Value::as_array)
                    .map(|items| items.iter().filter_map(attachment_from_value).collect())
                    .unwrap_or_default();
            }
        }
    }
    let user_message = NativeMessage {
        turn_id: id.to_string(),
        text: user_text,
        mine: true,
        created_at: chat.created_time,
        state: String::new(),
        stats_status: String::new(),
        user_round: chat.user_round,
        stats: super::NativeMessageStats::default(),
        attachments: user_attachments,
    };
    let state_label = match chat.status.as_str() {
        "cancelled" | "interrupted" | "stopped" => "已停止",
        "failed" | "rejected" => "执行失败",
        "queued" => "正在排队",
        "waiting_input" | "waiting_user_input" => "等待用户输入",
        "waiting_approval" => "等待确认",
        "completed" => "任务完成",
        _ => "正在生成…",
    };
    let assistant = NativeMessage {
        turn_id: id.to_string(),
        text: durable_text(storage, user, session, &chat.assistant),
        mine: false,
        created_at: chat.updated_time,
        state: state_label.to_string(),
        stats_status: state_label.to_string(),
        user_round: chat.user_round,
        stats: super::NativeMessageStats::from_payload(
            &chat.assistant.stats.clone().unwrap_or(Value::Null),
        ),
        attachments: Vec::new(),
    };
    let subagents = chat
        .subagents
        .iter()
        .rev()
        .take(MAX_TURN_SUBAGENTS)
        .filter_map(|card| {
            let mut runtime = card.clone();
            runtime["can_terminate"] = card["canTerminate"].clone();
            NativeSubagentCard::from_payload(&json!({"item_id":card["key"],"runtime":runtime}))
        })
        .collect::<Vec<_>>();
    Some(NativeChatTurn {
        root_id: id.to_string(),
        user: user_message,
        assistant,
        rounds: Vec::new(),
        subagents,
        process_steps: chat
            .process_count
            .unwrap_or(chat.workflow_count + chat.reasoning_count),
        plan: chat.plan.as_ref().map(NativePlanView::from_payload),
        question_panel: pending_question_panel(chat),
        failure: NativeChatFailure::from_view(&chat.assistant.failure),
    })
}

/// The panel an assistant row is still waiting on. The runtime keeps the panel
/// on the message meta; a resolved (`answered`) panel is history, not an input
/// affordance, so only the pending form is projected.
fn pending_question_panel(chat: &ChatViewRow) -> Option<Value> {
    let panel = chat.assistant.question_panel.as_ref()?;
    if panel.questions.is_empty() {
        return None;
    }
    let status = panel.status.trim();
    if !status.is_empty() && status != "pending" {
        return None;
    }
    // The composer answers against the waiting execution row (a goal round is
    // its own turn under the same root), so the panel carries that identity;
    // replay suppression keys on it as well.
    let waiting_turn = if chat.execution_turn_id.is_empty() {
        chat.root_turn_id.as_str()
    } else {
        chat.execution_turn_id.as_str()
    };
    Some(json!({
        "questions": panel.questions.iter().map(|question| json!({
            "question": question.question,
            "multiple": question.multiple,
            "options": question.options.iter().map(|option| json!({
                "label": option.label,
                "description": option.description,
                "recommended": option.recommended,
            })).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
        "keep_open": panel.keep_open,
        "status": if status.is_empty() { "pending" } else { status },
        "turn_id": waiting_turn,
    }))
}

pub(super) fn sort_process_items<Item>(items: &mut [Item], value: impl Fn(&Item) -> &Value) {
    let mut anchors = std::collections::HashMap::<String, i64>::new();
    for item in items.iter().map(&value) {
        let index = item["item_index"].as_i64().unwrap_or(i64::MAX);
        anchors
            .entry(item["turn_id"].as_str().unwrap_or_default().to_owned())
            .and_modify(|anchor| *anchor = (*anchor).min(index))
            .or_insert(index);
    }
    items.sort_by_cached_key(|item| {
        let item = value(item);
        let turn = item["turn_id"].as_str().unwrap_or_default();
        let index = item["item_index"].as_i64().unwrap_or(i64::MAX);
        let sequence = item["payload"]["process_seq"].as_i64();
        (
            anchors.get(turn).copied().unwrap_or(index),
            turn.to_owned(),
            sequence.is_some(),
            sequence.unwrap_or(index),
            index,
        )
    });
}

pub(super) fn recover_fields(
    storage: &dyn StorageBackend,
    user: &str,
    session: &str,
    items: &mut [Value],
) -> Result<()> {
    for item in items
        .iter_mut()
        .filter(|item| item["kind"] == "assistant_message")
    {
        wunder_server::hydrate_thread_item_text(storage, user, session, &mut item["payload"])?;
    }
    Ok(())
}

fn stable_answer(item: &Value) -> bool {
    let turn = item["turn_id"].as_str().unwrap_or_default();
    let round = item["payload"]["model_round"].as_i64().unwrap_or(1);
    item["kind"] == "assistant_message" && item["item_id"] == format!("{turn}:text-{round}")
}

fn project_turn(root: &Value, items: &[Value]) -> Option<NativeChatTurn> {
    let id = root["turn_id"].as_str()?;
    let input = items
        .iter()
        .find(|item| item["kind"] == "user_message" && item["turn_id"] == id)?;
    let mut user_payload = input["payload"].clone();
    user_payload["role"] = json!("user");
    user_payload["turn_id"] = json!(id);
    user_payload["user_round"] = root["user_turn_index"].clone();
    let user = message_from_value(user_payload)?;
    let latest = items
        .iter()
        .rev()
        .find(|item| stable_answer(item) && !has_tool_calls(item));
    let mut payload = latest
        .map(|item| item["payload"].clone())
        .unwrap_or_else(|| json!({"content":""}));
    payload["role"] = json!("assistant");
    payload["turn_id"] = json!(id);
    payload["user_round"] = root["user_turn_index"].clone();
    let status =
        if root["status"] == "completed" && latest.is_some_and(|item| item["turn_id"] != id) {
            latest
                .map(|item| &item["status"])
                .unwrap_or(&root["status"])
        } else {
            // A completed model action does not settle its owning user turn.
            &root["status"]
        };
    let state = match status.as_str().unwrap_or_default() {
        "cancelled" | "interrupted" | "stopped" => "已停止",
        "failed" | "rejected" => "执行失败",
        "queued" => "正在排队",
        "waiting_input" | "waiting_user_input" => "等待用户输入",
        "waiting_approval" => "等待确认",
        "completed" => "任务完成",
        _ => "正在生成…",
    };
    payload["status"] = json!(state);
    let mut assistant = message_from_value(payload)?;
    if state == "正在排队" {
        if let Some(ahead) = items
            .iter()
            .rev()
            .find(|item| item["kind"] == "queue")
            .and_then(|item| {
                let payload = &item["payload"];
                payload["wait_ahead"]
                    .as_i64()
                    .or_else(|| payload["queue_ahead"].as_i64())
            })
        {
            assistant.stats_status = format!("正在排队 · 前方 {ahead} 名");
        }
    }
    // Rounds in durable order: every `assistant_message` item is one model
    // round, and every tool or compaction entry belongs to the round that
    // admitted it. Keeping that grouping is what lets a reloaded turn rebuild
    // the same batches and answer blocks the live stream produced.
    let mut rounds: Vec<NativeChatRound> = Vec::new();
    let mut subagents: Vec<NativeSubagentCard> = Vec::new();
    let mut last_round = 1;
    for item in items {
        let kind = item["kind"].as_str().unwrap_or_default();
        let data = &item["payload"];
        let round = item_round(item).unwrap_or(last_round);
        let execution = item["turn_id"].as_str().unwrap_or(id);
        if kind == "assistant_message" {
            if !stable_answer(item) {
                continue;
            }
            last_round = round;
            let reasoning = data["reasoning"].as_str().unwrap_or_default().to_string();
            let text = data["content"].as_str().unwrap_or_default().to_string();
            if reasoning.is_empty() && text.is_empty() {
                // A round admitted by `llm_request` and never answered carries
                // no timeline entry of its own.
                continue;
            }
            let (tokens, duration) = NativeWorkflowEntry::model_round_metrics(data);
            match rounds
                .iter_mut()
                .rev()
                .find(|slot| slot.round == round && slot.execution == execution)
            {
                Some(slot) => {
                    slot.item_id = item["item_id"].as_str().unwrap_or_default().to_owned();
                    slot.text = text;
                    slot.reasoning = reasoning;
                    slot.tokens = tokens;
                    slot.duration = duration;
                    slot.is_answer =
                        latest.is_some_and(|latest| latest["item_id"] == item["item_id"]);
                }
                None => rounds.push(NativeChatRound {
                    item_id: item["item_id"].as_str().unwrap_or_default().to_owned(),
                    round,
                    execution: execution.into(),
                    is_answer: latest.is_some_and(|latest| latest["item_id"] == item["item_id"]),
                    reasoning,
                    text,
                    tokens,
                    duration,
                    items: Vec::new(),
                }),
            }
            continue;
        }
        if kind == "subagent_run" {
            // Child runs render as cards at the turn's tail; each progress
            // revision rewrites one stable item, so a single pass yields one
            // card per child.
            let mut data = data.clone();
            if let Some(id) = item["item_id"].as_str() {
                data["item_id"] = json!(id);
            }
            if let Some(card) = NativeSubagentCard::from_payload(&data) {
                if subagents.len() >= MAX_TURN_SUBAGENTS {
                    subagents.remove(0);
                }
                subagents.push(card);
            }
            continue;
        }
        if !matches!(kind, "tool_call" | "compaction") {
            continue;
        }
        let entry = if kind == "compaction" {
            let detail = data["summary_text"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            if latest.is_none() {
                assistant.text = detail.clone();
            }
            NativeWorkflowEntry::from_payload(
                item["item_id"].as_str().unwrap_or("compaction"),
                "上下文压缩",
                detail,
                item["status"].as_str().unwrap_or_default(),
                data,
            )
        } else {
            let tool = data["tool"]
                .as_str()
                .or_else(|| data["tool_name"].as_str())
                .or_else(|| data["name"].as_str())
                .unwrap_or("工具");
            let detail = wunder_server::tool_result_display::tool_result_display(
                tool,
                data,
                matches!(item["status"].as_str(), Some("running" | "queued")),
            );
            NativeWorkflowEntry::from_payload(
                data["tool_call_id"]
                    .as_str()
                    .filter(|id| !id.is_empty())
                    .or_else(|| item["item_id"].as_str())
                    .unwrap_or(tool),
                tool,
                detail,
                item["status"].as_str().unwrap_or_default(),
                data,
            )
        };
        match rounds
            .iter_mut()
            .rev()
            .find(|slot| slot.round == round && slot.execution == execution)
        {
            Some(slot) => slot.items.push(entry),
            None => rounds.push(NativeChatRound {
                item_id: String::new(),
                round,
                execution: execution.into(),
                is_answer: false,
                reasoning: String::new(),
                text: String::new(),
                tokens: String::new(),
                duration: String::new(),
                items: vec![entry],
            }),
        }
    }
    Some(NativeChatTurn {
        root_id: id.into(),
        user,
        assistant,
        rounds,
        subagents,
        process_steps: 0,
        plan: None,
        question_panel: None,
        failure: NativeChatFailure::from_turn(status, root),
    })
}

fn has_tool_calls(item: &Value) -> bool {
    [
        &item["payload"]["tool_calls"],
        &item["payload"]["meta"]["tool_calls"],
    ]
    .iter()
    .any(|calls| calls.as_array().is_some_and(|calls| !calls.is_empty()))
}

/// The model round a durable item was recorded against. Envelope fields are
/// kept inside `payload` by thread-log storage; the stable answer identity
/// repeats the round in its item id, which older records lean on.
fn item_round(item: &Value) -> Option<i64> {
    if let Some(round) = item["payload"]["model_round"].as_i64() {
        return Some(round);
    }
    item["item_id"]
        .as_str()
        .and_then(|id| id.rsplit(":text-").next())
        .and_then(|tail| tail.parse::<i64>().ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A row that carries only the head of its body must be repaired, otherwise
    /// the answer is rendered (and copied) cut at the byte-bounded preview.
    #[test]
    fn preview_shorter_than_the_durable_body_is_partial() {
        use wunder_server::stable_core::thread_view::BodyRef;
        let body = |bytes: usize| {
            Some(BodyRef {
                body_id: "fixture-root:text-1|content".into(),
                revision: 1,
                bytes,
            })
        };
        let mut message = ViewMessage {
            item_id: "fixture-root:text-1".into(),
            content: "截断的预览".to_owned(),
            body: body(4096),
            ..ViewMessage::default()
        };
        assert!(preview_is_partial(&message));
        message.body = body(message.content.len());
        assert!(!preview_is_partial(&message));
        message.body = body(4096);
        message.item_id.clear();
        assert!(
            !preview_is_partial(&message),
            "a row without identity cannot be repaired"
        );
        message.item_id = "fixture-root:text-1".into();
        message.body = None;
        assert!(!preview_is_partial(&message));
    }

    #[test]
    fn multipart_user_message_keeps_text_and_attachments() {
        let root = json!({"turn_id":"fixture-root", "status":"completed", "user_turn_index":3});
        let items = vec![
            json!({"kind":"user_message","turn_id":"fixture-root","payload":{
                "content":[
                    {"type":"text","text":"fixture question"},
                    {"type":"image_url","image_url":{"url":"data:image/png;base64,QUJD"}}
                ],
                "attachments":[{"name":"fixture.png","content_type":"image/png","public_path":"/workspaces/fixture/chat_attachments/fixture.png"}]
            }}),
            json!({"kind":"assistant_message","item_id":"fixture-root:text-1","turn_id":"fixture-root","status":"completed","payload":{"content":"Fixture answer","model_round":1}}),
        ];
        let turn = project_turn(&root, &items).unwrap();
        assert_eq!(turn.user.text, "fixture question");
        assert_eq!(turn.user.attachments.len(), 1);
        assert_eq!(turn.user.attachments[0].name, "fixture.png");
        assert_eq!(turn.user.attachments[0].content_type, "image/png");
        assert_eq!(
            turn.user.attachments[0].public_path,
            "/workspaces/fixture/chat_attachments/fixture.png"
        );
    }
    #[test]
    fn durable_footer_keeps_thread_round_and_unrounded_statistics() {
        let turn = project_turn(
            &json!({"turn_id":"fixture-root", "status":"completed", "user_turn_index":57}),
            &[
                json!({"kind":"user_message", "turn_id":"fixture-root", "payload":{"content":"Fixture input"}}),
                json!({"kind":"assistant_message", "turn_id":"fixture-root", "item_id":"fixture-root:text-1", "status":"completed", "payload":{
                    "content":"Fixture answer", "meta":{"message_stats":{
                        "interaction_duration_s":125.4, "decode_speed_tps":42.75,
                        "contextTokens":0, "toolCalls":0, "model_request_count":4, "account_credits_consumed":0
                    }}
                }})
            ],
        ).unwrap();
        assert_eq!(turn.assistant.user_round, 57);
        assert_eq!(turn.assistant.stats.duration_s, Some(125.4));
        assert_eq!(turn.assistant.stats.speed_tps, Some(42.75));
        assert_eq!(turn.assistant.stats.tool_calls, Some(0.0));
        assert_eq!(turn.assistant.stats.credits, Some(4.0));
    }
    #[test]
    fn intermediate_tool_call_body_never_replaces_the_reply() {
        let turn = project_turn(&json!({"turn_id":"fixture-root", "status":"running"}), &[
            json!({"kind":"user_message","turn_id":"fixture-root","payload":{"content":"Fixture input"}}),
            json!({"kind":"assistant_message","item_id":"fixture-root:text-1","turn_id":"fixture-root","payload":{"content":"Earlier reply","model_round":1}}),
            json!({"kind":"assistant_message","item_id":"fixture-root:text-2","turn_id":"fixture-root","payload":{"content":"Intermediate note","model_round":2,"tool_calls":[{"id":"fixture-call"}]}}),
        ]).unwrap();
        assert_eq!(turn.assistant.text, "Earlier reply");
        assert!(turn.rounds[0].is_answer);
        assert!(!turn.rounds[1].is_answer);
    }
    #[test]
    fn compact_command_replay_keeps_failure_details_without_summary() {
        let turn = project_turn(&json!({"turn_id":"fixture-root", "status":"failed"}), &[
            json!({"kind":"user_message", "turn_id":"fixture-root", "payload":{"content":"/compact"}}),
            json!({"kind":"compaction", "item_id":"fixture-compact", "turn_id":"fixture-root", "status":"failed", "payload":{"status":"failed", "reason":"manual", "error_message":"fixture failure"}})
        ]).unwrap();
        assert_eq!(turn.user.text, "/compact");
        assert_eq!(turn.rounds[0].items.len(), 1);
        assert_eq!(turn.rounds[0].items[0].state, "failed");
        assert!(turn.rounds[0].items[0]
            .sections
            .iter()
            .any(|section| section.kind == "error"));
    }

    #[test]
    fn goal_command_round_survives_full_chat_projection() {
        let root = json!({"turn_id":"fixture-goal", "status":"completed"});
        let items = vec![json!({
            "kind":"user_message",
            "turn_id":"fixture-goal",
            "payload":{
                "role":"user",
                "content":"/goal Fixture objective",
                "meta":{"type":"goal_command", "goal_command":true}
            }
        })];
        let turn = project_turn(&root, &items).unwrap();
        assert_eq!(turn.user.text, "/goal Fixture objective");
        assert!(turn.assistant.text.is_empty());
    }
    #[test]
    fn replay_keeps_tool_request_usage_from_durable_result() {
        let root = json!({"turn_id":"fixture-root", "status":"completed"});
        let items = vec![
            json!({"kind":"user_message","turn_id":"fixture-root","payload":{"content":"Fixture input"}}),
            json!({"kind":"tool_call","item_id":"fixture-tool","turn_id":"fixture-root","status":"completed","payload":{
                "tool":"read_file","request_context_tokens":1800,"request_usage":{"total":2400},
                "meta":{"duration_ms":1200},"data":{"consumed_tokens":99999,"content":"Fixture output"}
            }}),
        ];
        let turn = project_turn(&root, &items).unwrap();
        assert_eq!(turn.rounds[0].items[0].tokens, "1.8k");
        assert_eq!(turn.rounds[0].items[0].duration, "1.2s");
    }

    /// The timeline is rebuilt per model round: dropping everything but the
    /// newest answer is what made a finished reply lose its thinking and its
    /// earlier blocks.
    #[test]
    fn replay_keeps_every_rounds_thinking_answer_and_tools() {
        let root = json!({"turn_id":"fixture-root", "status":"completed"});
        let items = vec![
            json!({"kind":"user_message","turn_id":"fixture-root","payload":{"content":"Fixture input"}}),
            json!({"kind":"assistant_message","item_id":"fixture-root:text-1","turn_id":"fixture-root",
                   "status":"completed","payload":{"content":"先做第一步", "reasoning":"想想第一步", "model_round":1}}),
            json!({"kind":"tool_call","item_id":"fixture-tool","turn_id":"fixture-root","status":"completed",
                   "payload":{"tool":"read_file","model_round":1,"data":{"content":"Fixture output"}}}),
            json!({"kind":"assistant_message","item_id":"fixture-root:text-2","turn_id":"fixture-root",
                   "status":"completed","payload":{"content":"结论", "reasoning":"想想第二步", "model_round":2}}),
        ];
        let turn = project_turn(&root, &items).unwrap();
        assert_eq!(turn.rounds.len(), 2);
        assert_eq!(turn.rounds[0].reasoning, "想想第一步");
        assert_eq!(turn.rounds[0].text, "先做第一步");
        assert_eq!(turn.rounds[0].items.len(), 1);
        assert_eq!(turn.rounds[1].reasoning, "想想第二步");
        assert_eq!(turn.rounds[1].text, "结论");
        assert!(turn.rounds[1].items.is_empty());
        assert_eq!(turn.assistant.text, "结论");
    }
    #[test]
    fn finished_model_action_does_not_settle_running_channel_turn() {
        let root = json!({"turn_id":"fixture-root", "status":"running"});
        let items = vec![
            json!({"kind":"user_message","turn_id":"fixture-root","payload":{"content":"Fixture input"}}),
            json!({"kind":"assistant_message","item_id":"fixture-root:text-1","turn_id":"fixture-root","status":"completed","payload":{"content":"Fixture action", "model_round":1}}),
        ];
        assert_eq!(
            project_turn(&root, &items).unwrap().assistant.stats_status,
            "正在生成…"
        );
    }
    #[test]
    fn rejected_scheduled_turn_has_terminal_status_without_model_text() {
        let root = json!({"turn_id":"fixture-rejected", "status":"rejected"});
        let items = vec![json!({"kind":"user_message","turn_id":"fixture-rejected",
            "payload":{"content":"Fixture scheduled input"}})];
        let turn = project_turn(&root, &items).unwrap();
        assert_eq!(turn.assistant.stats_status, "执行失败");
    }

    #[test]
    fn continuation_and_model_actions_fill_one_root_pair() {
        let root = json!({"turn_id": "fixture-root", "status": "completed"});
        let items = vec![
            json!({"kind":"user_message","turn_id":"fixture-root","payload":{"content":"Fixture input"}}),
            json!({"kind":"assistant_message","item_id":"fixture-root:text-1","turn_id":"fixture-root","status":"completed","payload":{"content":"Earlier", "model_round":1}}),
            json!({"kind":"assistant_message","item_id":"fixture-child:text-1","turn_id":"fixture-child","status":"cancelled","payload":{"content":"Retained partial", "model_round":1}}),
        ];
        let turn = project_turn(&root, &items).unwrap();
        assert_eq!(turn.root_id, "fixture-root");
        assert!(turn.user.mine);
        assert!(!turn.assistant.mine);
        assert_eq!(turn.assistant.text, "Retained partial");
        assert_eq!(turn.assistant.stats_status, "已停止");
        assert_eq!(turn.rounds.len(), 2);
        assert_ne!(turn.rounds[0].execution, turn.rounds[1].execution);
        assert!(project_turn(&root, &items[1..]).is_none());
    }

    #[test]
    fn subagent_run_items_project_into_child_cards() {
        let root = json!({"turn_id": "fixture-root", "status": "running"});
        let items = vec![
            json!({"kind":"user_message","turn_id":"fixture-root","payload":{"content":"Fixture input"}}),
            json!({"kind":"subagent_run","item_id":"fixture-root:sub-fixture-run","turn_id":"fixture-root",
                   "status":"completed","visibility":"user",
                   "payload":{"session_id":"fixture-parent","turn_id":"fixture-root","user_round":1,
                              "item_id":"fixture-root:sub-fixture-run","kind":"subagent_run",
                              "status":"completed","visibility":"user","runtime":{
                                  "session_id":"fixture-child","run_id":"fixture-run","title":"资料整理",
                                  "status":"running","terminal":false,"failed":false,
                                  "latest_message":"正在读取资料","can_terminate":true,
                                  "model":"fixture-model",
                                  "metrics":{"tool_calls":2,"model_request_count":1,
                                             "account_credits_consumed":0,"credits":1,
                                             "context_tokens":1024}}}}),
        ];
        let turn = project_turn(&root, &items).unwrap();
        assert_eq!(turn.subagents.len(), 1);
        let card = &turn.subagents[0];
        assert_eq!(card.session_id, "fixture-child");
        assert_eq!(card.item_id, "fixture-root:sub-fixture-run");
        assert_eq!(card.title, "资料整理");
        assert!(card.is_running());
        assert!(card.can_terminate);
        assert_eq!(card.tool_calls, 2);
        assert_eq!(card.context_tokens, 1024);
        assert_eq!(card.model, "fixture-model");
        assert_eq!(card.credits, 1);
        // A card without a child identity cannot render anything useful.
        let broken = vec![
            items[0].clone(),
            json!({"kind":"subagent_run","item_id":"fixture-root:sub-broken","turn_id":"fixture-root",
                   "status":"completed","payload":{"runtime":{"title":"无身份"}}}),
        ];
        assert!(project_turn(&root, &broken).unwrap().subagents.is_empty());
    }
}
