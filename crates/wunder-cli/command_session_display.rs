use serde_json::Value;
use std::collections::{HashMap, HashSet, VecDeque};

const BUFFER_HEAD_CHARS: usize = 2_000;
const BUFFER_TAIL_CHARS: usize = 4_000;
const MAX_LIVE_PROVENANCE_CHUNKS: usize = 256;
const MAX_LIVE_PROVENANCE_CHARS: usize = 65_536;
const MAX_SEEN_LIVE_SEQS: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OutputStream {
    Stdout,
    Stderr,
    Pty,
}

impl OutputStream {
    fn parse(value: Option<&str>) -> Self {
        match value
            .unwrap_or("stdout")
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "stderr" => Self::Stderr,
            "pty" => Self::Pty,
            _ => Self::Stdout,
        }
    }
}

#[derive(Debug, Clone)]
struct LiveOutputDelta {
    seq: u64,
    stream: OutputStream,
    text: String,
    chars: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CommandSessionDisplayStatus {
    Pending,
    Running,
    FailedToStart,
    Exited,
}

impl Default for CommandSessionDisplayStatus {
    fn default() -> Self {
        Self::Pending
    }
}

#[derive(Debug, Clone, Default)]
struct BoundedTextBuffer {
    head: String,
    head_chars: usize,
    tail: VecDeque<char>,
    total_chars: usize,
    omitted_chars: usize,
}

impl BoundedTextBuffer {
    fn append(&mut self, text: &str) {
        for ch in text.chars() {
            self.total_chars = self.total_chars.saturating_add(1);
            if self.head_chars < BUFFER_HEAD_CHARS {
                self.head.push(ch);
                self.head_chars = self.head_chars.saturating_add(1);
            } else {
                self.tail.push_back(ch);
                if self.tail.len() > BUFFER_TAIL_CHARS {
                    self.tail.pop_front();
                    self.omitted_chars = self.omitted_chars.saturating_add(1);
                }
            }
        }
    }

    fn set_text(&mut self, text: &str) {
        *self = Self::default();
        self.append(text);
    }

    fn is_empty(&self) -> bool {
        self.total_chars == 0
    }

    fn preview(&self) -> String {
        if self.is_empty() {
            return String::new();
        }
        if self.omitted_chars == 0 {
            let mut text = self.head.clone();
            text.extend(self.tail.iter());
            return text;
        }
        let tail = self.tail.iter().collect::<String>();
        format!(
            "{}\n... omitted {} chars ...\n{}",
            self.head, self.omitted_chars, tail
        )
    }
}

#[derive(Debug, Clone, Default)]
struct CommandSessionRecord {
    primary_id: String,
    command_session_id: Option<String>,
    tool_call_id: Option<String>,
    command: String,
    cwd: Option<String>,
    status: CommandSessionDisplayStatus,
    exit_code: Option<i64>,
    timed_out: bool,
    error: Option<String>,
    interaction_input: Option<String>,
    /// 已并入卡片的工具结果窗口末端序号；更早的轮询窗口不再重放。
    last_seq: Option<u64>,
    /// 尚未被工具结果窗口确认的直播增量及其序号，用于按序号剥离窗口中的重合前缀。
    live_deltas: VecDeque<LiveOutputDelta>,
    live_delta_chars: usize,
    seen_live_seqs: HashSet<u64>,
    seen_live_order: VecDeque<u64>,
    duration_ms: Option<i64>,
    stdout: BoundedTextBuffer,
    stderr: BoundedTextBuffer,
    pty: BoundedTextBuffer,
    output: BoundedTextBuffer,
}

impl CommandSessionRecord {
    fn view(&self) -> CommandSessionView {
        CommandSessionView {
            primary_id: self.primary_id.clone(),
            command_session_id: self.command_session_id.clone(),
            tool_call_id: self.tool_call_id.clone(),
            command: self.command.clone(),
            cwd: self.cwd.clone(),
            status: self.status,
            exit_code: self.exit_code,
            timed_out: self.timed_out,
            error: self.error.clone(),
            interaction_input: self.interaction_input.clone(),
            duration_ms: self.duration_ms,
            stdout: self.stdout.preview(),
            stderr: self.stderr.preview(),
            pty: self.pty.preview(),
            output: self.output.preview(),
        }
    }

    fn has_output(&self) -> bool {
        !self.output.is_empty()
            || !self.stdout.is_empty()
            || !self.stderr.is_empty()
            || !self.pty.is_empty()
    }

    fn mark_live_seq(&mut self, seq: u64) -> bool {
        if !self.seen_live_seqs.insert(seq) {
            return false;
        }
        self.seen_live_order.push_back(seq);
        while self.seen_live_order.len() > MAX_SEEN_LIVE_SEQS {
            if let Some(old) = self.seen_live_order.pop_front() {
                self.seen_live_seqs.remove(&old);
            }
        }
        true
    }

    fn remember_live_delta(&mut self, seq: u64, stream: OutputStream, text: &str) {
        let chars = text.chars().count();
        if chars > MAX_LIVE_PROVENANCE_CHARS {
            return;
        }
        self.live_deltas.push_back(LiveOutputDelta {
            seq,
            stream,
            text: text.to_string(),
            chars,
        });
        self.live_delta_chars = self.live_delta_chars.saturating_add(chars);
        while self.live_deltas.len() > MAX_LIVE_PROVENANCE_CHUNKS
            || self.live_delta_chars > MAX_LIVE_PROVENANCE_CHARS
        {
            let Some(old) = self.live_deltas.pop_front() else {
                break;
            };
            self.live_delta_chars = self.live_delta_chars.saturating_sub(old.chars);
        }
    }

    fn drop_provenance_through(&mut self, seq: u64) {
        self.live_deltas.retain(|delta| delta.seq > seq);
        self.live_delta_chars = self
            .live_deltas
            .iter()
            .map(|delta| delta.chars)
            .sum::<usize>();
        self.seen_live_seqs.retain(|seen| *seen > seq);
        self.seen_live_order.retain(|seen| *seen > seq);
    }

    fn clear_provenance(&mut self) {
        self.last_seq = None;
        self.live_deltas.clear();
        self.live_delta_chars = 0;
        self.seen_live_seqs.clear();
        self.seen_live_order.clear();
    }
}

#[derive(Debug, Clone)]
pub(crate) struct CommandSessionView {
    pub(crate) primary_id: String,
    pub(crate) command_session_id: Option<String>,
    pub(crate) tool_call_id: Option<String>,
    pub(crate) command: String,
    pub(crate) cwd: Option<String>,
    pub(crate) status: CommandSessionDisplayStatus,
    pub(crate) exit_code: Option<i64>,
    pub(crate) timed_out: bool,
    pub(crate) error: Option<String>,
    /// 最近一次调用写给进程的 stdin（命令会话只有写入时才有值）。
    pub(crate) interaction_input: Option<String>,
    pub(crate) duration_ms: Option<i64>,
    pub(crate) stdout: String,
    pub(crate) stderr: String,
    pub(crate) pty: String,
    pub(crate) output: String,
}

impl CommandSessionView {
    pub(crate) fn success(&self) -> bool {
        self.status == CommandSessionDisplayStatus::Exited
            && self.exit_code.unwrap_or(0) == 0
            && !self.timed_out
            && self
                .error
                .as_deref()
                .map(str::trim)
                .unwrap_or("")
                .is_empty()
    }

    pub(crate) fn is_terminal(&self) -> bool {
        matches!(
            self.status,
            CommandSessionDisplayStatus::Exited | CommandSessionDisplayStatus::FailedToStart
        )
    }

    pub(crate) fn has_output(&self) -> bool {
        !self.output.trim().is_empty()
            || !self.stdout.trim().is_empty()
            || !self.stderr.trim().is_empty()
            || !self.pty.trim().is_empty()
    }

    pub(crate) fn ref_ids(&self) -> Vec<&str> {
        let mut refs = vec![self.primary_id.as_str()];
        if let Some(command_session_id) = self.command_session_id.as_deref() {
            if !refs.contains(&command_session_id) {
                refs.push(command_session_id);
            }
        }
        if self.command_session_id.is_some() {
            return refs;
        }
        if let Some(tool_call_id) = self.tool_call_id.as_deref() {
            if !refs.contains(&tool_call_id) {
                refs.push(tool_call_id);
            }
        }
        refs
    }
}

#[derive(Debug, Clone)]
pub(crate) struct CommandSessionUpdate {
    pub(crate) view: CommandSessionView,
    pub(crate) had_output_before: bool,
}

#[derive(Debug, Default)]
pub(crate) struct CommandSessionDisplayState {
    records: HashMap<String, CommandSessionRecord>,
    aliases: HashMap<String, String>,
}

impl CommandSessionDisplayState {
    pub(crate) fn register_tool_call(&mut self, payload: &Value) -> Option<CommandSessionUpdate> {
        let tool_call_id = string_field(payload, "tool_call_id")?;
        let args = payload.get("args").unwrap_or(&Value::Null);
        let command = extract_command_input(args).unwrap_or_default();
        let update = self.upsert_for_ref(tool_call_id.as_str());
        let record = self.records.get_mut(update.primary.as_str())?;
        record.tool_call_id.get_or_insert(tool_call_id.clone());
        if record.command.trim().is_empty() && !command.trim().is_empty() {
            record.command = command;
        }
        Some(CommandSessionUpdate {
            view: record.view(),
            had_output_before: update.had_output_before,
        })
    }

    pub(crate) fn register_start(&mut self, payload: &Value) -> Option<CommandSessionUpdate> {
        let command_session_id = string_field(payload, "command_session_id")?;
        let tool_call_id = string_field(payload, "tool_call_id");
        let update = self
            .claim_pending_tool_call_record(tool_call_id.as_deref(), command_session_id.as_str())
            .unwrap_or_else(|| self.upsert_for_ref(command_session_id.as_str()));
        let record = self.records.get_mut(update.primary.as_str())?;
        record.status = CommandSessionDisplayStatus::Running;
        record.command_session_id = Some(command_session_id.clone());
        if let Some(tool_call_id) = tool_call_id {
            record.tool_call_id = Some(tool_call_id.clone());
            self.aliases
                .entry(tool_call_id)
                .or_insert_with(|| update.primary.clone());
        }
        self.aliases
            .insert(command_session_id.clone(), update.primary.clone());
        merge_text_field(&mut record.command, payload, "command");
        merge_optional_text_field(&mut record.cwd, payload, "cwd");
        Some(CommandSessionUpdate {
            view: record.view(),
            had_output_before: update.had_output_before,
        })
    }

    pub(crate) fn register_delta(&mut self, payload: &Value) -> Option<CommandSessionUpdate> {
        let command_session_id = string_field(payload, "command_session_id");
        let tool_call_id = string_field(payload, "tool_call_id");
        let primary_ref = command_session_id.as_deref().or(tool_call_id.as_deref())?;
        let update = self.upsert_for_ref(primary_ref);
        let record = self.records.get_mut(update.primary.as_str())?;
        if let Some(command_session_id) = command_session_id {
            record.command_session_id = Some(command_session_id.clone());
            self.aliases
                .insert(command_session_id, update.primary.clone());
        }
        if let Some(tool_call_id) = tool_call_id {
            record.tool_call_id = Some(tool_call_id.clone());
            self.aliases
                .entry(tool_call_id)
                .or_insert_with(|| update.primary.clone());
        }
        if record.status == CommandSessionDisplayStatus::Pending {
            record.status = CommandSessionDisplayStatus::Running;
        }
        merge_text_field(&mut record.command, payload, "command");
        merge_optional_text_field(&mut record.cwd, payload, "cwd");
        let delta = payload
            .get("delta")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let stream = OutputStream::parse(payload.get("stream").and_then(Value::as_str));
        let seq = payload.get("seq").and_then(Value::as_u64);
        let duplicate = seq.is_some_and(|seq| {
            record.last_seq.is_some_and(|last| seq <= last) || !record.mark_live_seq(seq)
        });
        if !duplicate {
            if let Some(seq) = seq {
                record.remember_live_delta(seq, stream, delta);
            }
            record.output.append(delta);
            match stream {
                OutputStream::Stderr => record.stderr.append(delta),
                OutputStream::Pty => record.pty.append(delta),
                OutputStream::Stdout => record.stdout.append(delta),
            }
        }
        Some(CommandSessionUpdate {
            view: record.view(),
            had_output_before: update.had_output_before,
        })
    }

    pub(crate) fn register_status(&mut self, payload: &Value) -> Option<CommandSessionUpdate> {
        let command_session_id = string_field(payload, "command_session_id");
        let tool_call_id = string_field(payload, "tool_call_id");
        let primary_ref = command_session_id.as_deref().or(tool_call_id.as_deref())?;
        let update = self.upsert_for_ref(primary_ref);
        let record = self.records.get_mut(update.primary.as_str())?;
        if let Some(command_session_id) = command_session_id {
            record.command_session_id = Some(command_session_id.clone());
            self.aliases
                .insert(command_session_id, update.primary.clone());
        }
        if let Some(tool_call_id) = tool_call_id {
            record.tool_call_id = Some(tool_call_id.clone());
            self.aliases
                .entry(tool_call_id)
                .or_insert_with(|| update.primary.clone());
        }
        merge_text_field(&mut record.command, payload, "command");
        merge_optional_text_field(&mut record.cwd, payload, "cwd");
        apply_status_fields(record, payload);
        Some(CommandSessionUpdate {
            view: record.view(),
            had_output_before: update.had_output_before,
        })
    }

    pub(crate) fn register_tool_result_all(
        &mut self,
        payload: &Value,
    ) -> Vec<CommandSessionUpdate> {
        let result = payload.get("result").unwrap_or(payload);
        let data = result.get("data").unwrap_or(result);
        let items = data
            .get("results")
            .and_then(Value::as_array)
            .map(|items| items.iter().collect::<Vec<_>>())
            .unwrap_or_else(|| vec![data]);
        let tool_call_id = string_field(payload, "tool_call_id");
        let mut updates = Vec::new();
        for item in items {
            if let Some(update) =
                self.register_tool_result_item(payload, result, item, tool_call_id.as_deref())
            {
                updates.push(update);
            }
        }
        updates
    }

    fn register_tool_result_item(
        &mut self,
        payload: &Value,
        result: &Value,
        item: &Value,
        tool_call_id: Option<&str>,
    ) -> Option<CommandSessionUpdate> {
        let command_session_id = string_field(item, "command_session_id")
            .or_else(|| string_field(payload, "command_session_id"));
        let fallback_tool_call_id = string_field(payload, "tool_call_id");
        let primary_ref = command_session_id
            .as_deref()
            .or(tool_call_id)
            .or(fallback_tool_call_id.as_deref())?;
        let update = self.upsert_for_ref(primary_ref);
        if let Some(command_session_id) = command_session_id.as_ref() {
            self.aliases
                .insert(command_session_id.clone(), update.primary.clone());
        }
        if let Some(tool_call_id) = tool_call_id {
            self.aliases
                .entry(tool_call_id.to_string())
                .or_insert_with(|| update.primary.clone());
        }
        let record = self.records.get_mut(update.primary.as_str())?;
        if let Some(tool_call_id) = tool_call_id {
            record.tool_call_id = Some(tool_call_id.to_string());
        }
        if let Some(command_session_id) = command_session_id {
            record.command_session_id = Some(command_session_id.clone());
            self.aliases
                .insert(command_session_id, update.primary.clone());
        }
        merge_text_field(&mut record.command, item, "command");
        if record.command.trim().is_empty() {
            merge_text_field(&mut record.command, payload, "command");
        }
        if let Some(exit_code) = number_field(item, "exit_code")
            .or_else(|| number_field(item, "returncode"))
            .or_else(|| nested_number_field(result, &["meta", "exit_code"]))
        {
            record.exit_code = Some(exit_code);
        }
        if let Some(timed_out) = item.get("timed_out").and_then(Value::as_bool) {
            record.timed_out = timed_out;
        }
        if let Some(input) = item
            .get("interaction_input")
            .or_else(|| payload.get("interaction_input"))
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
        {
            record.interaction_input = Some(input.to_string());
        }
        if let Some(duration_ms) = nested_number_field(result, &["meta", "duration_ms"]) {
            record.duration_ms = Some(duration_ms);
        }
        record.status = if item.get("status").and_then(Value::as_str) == Some("running") {
            CommandSessionDisplayStatus::Running
        } else if result.get("ok").and_then(Value::as_bool) == Some(false)
            && record.exit_code.is_none()
        {
            CommandSessionDisplayStatus::FailedToStart
        } else {
            CommandSessionDisplayStatus::Exited
        };
        if let Some(error) = result
            .get("error")
            .and_then(Value::as_str)
            .or_else(|| item.get("error").and_then(Value::as_str))
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            record.error = Some(error.to_string());
        }
        // 工具结果只带回「自上次读取以来」的输出，而直播增量早已把同一段追加进卡片：
        // 带 seq 的轮询窗口按序号判断是否已经见过，只在没见过时补增量，绝不整段覆盖，
        // 否则卡片只剩最后一次轮询的窗口，早先的输出凭空消失；不带 seq 的完整捕获
        // （一次执行的结果）仍以它为准整段替换。
        let item_seq = item.get("seq").and_then(Value::as_u64);
        let fresh_output =
            item_seq.map_or(true, |seq| record.last_seq.is_none_or(|last| seq > last));
        if fresh_output {
            match item_seq {
                Some(seq) if append_poll_ranges(record, item, seq) => {
                    record.last_seq = Some(seq);
                    record.drop_provenance_through(seq);
                }
                Some(seq) => {
                    append_tool_result_stream(
                        &mut record.stdout,
                        item.get("stdout"),
                        Some(OutputStream::Stdout),
                        seq,
                        &record.live_deltas,
                    );
                    append_tool_result_stream(
                        &mut record.stderr,
                        item.get("stderr"),
                        Some(OutputStream::Stderr),
                        seq,
                        &record.live_deltas,
                    );
                    append_tool_result_stream(
                        &mut record.pty,
                        item.get("pty"),
                        Some(OutputStream::Pty),
                        seq,
                        &record.live_deltas,
                    );
                    append_tool_result_stream(
                        &mut record.output,
                        item.get("output"),
                        None,
                        seq,
                        &record.live_deltas,
                    );
                    record.last_seq = Some(seq);
                    record.drop_provenance_through(seq);
                }
                None => {
                    replace_tool_result_stream(&mut record.stdout, item.get("stdout"));
                    replace_tool_result_stream(&mut record.stderr, item.get("stderr"));
                    replace_tool_result_stream(&mut record.pty, item.get("pty"));
                    replace_tool_result_stream(&mut record.output, item.get("output"));
                    record.clear_provenance();
                }
            }
            if record.output.is_empty() {
                let stdout = record.stdout.preview();
                let stderr = record.stderr.preview();
                let output = [stdout, stderr]
                    .into_iter()
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n");
                record.output.set_text(&output);
            }
        }

        Some(CommandSessionUpdate {
            view: record.view(),
            had_output_before: update.had_output_before,
        })
    }

    pub(crate) fn primary_for_view(&self, view: &CommandSessionView) -> String {
        self.resolve_alias(view.primary_id.as_str())
            .unwrap_or_else(|| view.primary_id.clone())
    }

    /// Read one command's current view by its primary id (or any alias).
    pub(crate) fn view_for(&self, reference: &str) -> Option<CommandSessionView> {
        let primary = self
            .resolve_alias(reference)
            .unwrap_or_else(|| reference.to_string());
        self.records
            .get(primary.as_str())
            .map(|record| record.view())
    }

    fn upsert_for_ref(&mut self, reference: &str) -> UpsertInfo {
        let primary = self
            .resolve_alias(reference)
            .unwrap_or_else(|| reference.to_string());
        let had_output_before = self
            .records
            .get(primary.as_str())
            .is_some_and(CommandSessionRecord::has_output);
        self.records
            .entry(primary.clone())
            .or_insert_with(|| CommandSessionRecord {
                primary_id: primary.clone(),
                ..CommandSessionRecord::default()
            });
        self.aliases.insert(reference.to_string(), primary.clone());
        UpsertInfo {
            primary,
            had_output_before,
        }
    }

    fn resolve_alias(&self, reference: &str) -> Option<String> {
        let cleaned = reference.trim();
        if cleaned.is_empty() {
            return None;
        }
        self.aliases.get(cleaned).cloned().or_else(|| {
            self.records
                .contains_key(cleaned)
                .then(|| cleaned.to_string())
        })
    }

    fn claim_pending_tool_call_record(
        &mut self,
        tool_call_id: Option<&str>,
        command_session_id: &str,
    ) -> Option<UpsertInfo> {
        let tool_call_id = tool_call_id?.trim();
        if tool_call_id.is_empty()
            || tool_call_id == command_session_id
            || self.records.contains_key(command_session_id)
        {
            return None;
        }
        let Some(mut record) = self.records.remove(tool_call_id) else {
            return None;
        };
        let can_claim = record.command_session_id.is_none()
            && !record.has_output()
            && record.status == CommandSessionDisplayStatus::Pending;
        if !can_claim {
            self.records.insert(tool_call_id.to_string(), record);
            return None;
        }
        let had_output_before = record.has_output();
        record.primary_id = command_session_id.to_string();
        self.records.insert(command_session_id.to_string(), record);
        for primary in self.aliases.values_mut() {
            if primary == tool_call_id {
                *primary = command_session_id.to_string();
            }
        }
        self.aliases.insert(
            command_session_id.to_string(),
            command_session_id.to_string(),
        );
        Some(UpsertInfo {
            primary: command_session_id.to_string(),
            had_output_before,
        })
    }
}

struct UpsertInfo {
    primary: String,
    had_output_before: bool,
}

pub(crate) fn extract_command_input(value: &Value) -> Option<String> {
    if let Value::String(text) = value {
        let cleaned = text.trim();
        if !cleaned.is_empty() {
            return Some(cleaned.to_string());
        }
    }
    let object = value.as_object()?;
    for key in ["content", "command", "cmd", "text"] {
        if let Some(text) = object
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            return Some(text.to_string());
        }
    }
    None
}

pub(crate) fn compact_text_preview(text: &str, max_chars: usize) -> (String, bool) {
    if max_chars == 0 {
        return (String::new(), !text.is_empty());
    }
    let char_count = text.chars().count();
    if char_count <= max_chars {
        return (text.to_string(), false);
    }
    if max_chars <= 16 {
        return (text.chars().take(max_chars).collect(), true);
    }
    let head_chars = max_chars / 2;
    let tail_chars = max_chars.saturating_sub(head_chars);
    let head = text.chars().take(head_chars).collect::<String>();
    let tail = text
        .chars()
        .rev()
        .take(tail_chars)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<String>();
    let omitted = char_count.saturating_sub(head_chars + tail_chars);
    (
        format!("{head}\n... omitted {omitted} chars ...\n{tail}"),
        true,
    )
}

fn apply_status_fields(record: &mut CommandSessionRecord, payload: &Value) {
    if let Some(status) = payload.get("status").and_then(Value::as_str) {
        record.status = match status {
            "failed_to_start" => CommandSessionDisplayStatus::FailedToStart,
            "exited" => CommandSessionDisplayStatus::Exited,
            "running" => CommandSessionDisplayStatus::Running,
            _ => record.status,
        };
    }
    if let Some(exit_code) = number_field(payload, "exit_code") {
        record.exit_code = Some(exit_code);
    }
    if let Some(duration_ms) = number_field(payload, "duration_ms") {
        record.duration_ms = Some(duration_ms);
    }
    if let Some(timed_out) = payload.get("timed_out").and_then(Value::as_bool) {
        record.timed_out = timed_out;
    }
    if let Some(error) = payload
        .get("error")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        record.error = Some(error.to_string());
    }
}

/// New broker responses label the exact byte ranges in their combined output.
/// Validate the entire window before applying it. Older servers use the text fallback.
fn append_poll_ranges(record: &mut CommandSessionRecord, item: &Value, end_seq: u64) -> bool {
    let (Some(text), Some(ranges)) = (
        item.get("output").and_then(Value::as_str),
        item.get("output_ranges").and_then(Value::as_array),
    ) else {
        return false;
    };
    let mut cursor = 0;
    let mut previous = 0;
    let parsed = ranges
        .iter()
        .map(|range| {
            let fields = range.as_array()?;
            let seq = fields.first()?.as_u64()?;
            let stream = OutputStream::parse(Some(fields.get(1)?.as_str()?));
            let start = usize::try_from(fields.get(2)?.as_u64()?).ok()?;
            let end = usize::try_from(fields.get(3)?.as_u64()?).ok()?;
            if seq <= previous || seq > end_seq || start != cursor || start >= end {
                return None;
            }
            let chunk = text.get(start..end)?;
            previous = seq;
            cursor = end;
            Some((seq, stream, chunk))
        })
        .collect::<Option<Vec<_>>>();
    let Some(parsed) = parsed.filter(|_| cursor == text.len()) else {
        return false;
    };
    for (seq, stream, chunk) in parsed {
        if record.last_seq.is_some_and(|last| seq <= last) || !record.mark_live_seq(seq) {
            continue;
        }
        record.output.append(chunk);
        match stream {
            OutputStream::Stderr => record.stderr.append(chunk),
            OutputStream::Pty => record.pty.append(chunk),
            OutputStream::Stdout => record.stdout.append(chunk),
        }
    }
    true
}

/// 把工具结果窗口接到卡片上：窗口与直播增量可能重合，但只有「本次窗口末端
/// 序号内、此前已展示的完整直播前缀」才剥离；否则可能是合法重复的新输出，全部追加。
fn append_tool_result_stream(
    target: &mut BoundedTextBuffer,
    value: Option<&Value>,
    stream: Option<OutputStream>,
    end_seq: u64,
    live_deltas: &VecDeque<LiveOutputDelta>,
) {
    let Some(text) = value.and_then(Value::as_str) else {
        return;
    };
    if text.is_empty() {
        return;
    }
    let mut known = live_deltas
        .iter()
        .filter(|delta| {
            delta.seq <= end_seq && stream.is_none_or(|expected| delta.stream == expected)
        })
        .collect::<Vec<_>>();
    known.sort_by_key(|delta| delta.seq);
    let mut offset = 0usize;
    if !known.is_empty() {
        let mut matched = true;
        for delta in known {
            if text[offset..].starts_with(&delta.text) {
                offset += delta.text.len();
            } else {
                matched = false;
                break;
            }
        }
        if !matched {
            offset = 0;
        }
    }
    let rest = &text[offset..];
    if rest.is_empty() {
        return;
    }
    if target.is_empty() {
        target.set_text(rest);
    } else {
        target.append(rest);
    }
}

/// 一次执行的完整捕获：以它为准整段替换直播攒下的内容（截断窗口不会和增量叠加）。
fn replace_tool_result_stream(target: &mut BoundedTextBuffer, value: Option<&Value>) {
    let Some(text) = value.and_then(Value::as_str) else {
        return;
    };
    if !text.is_empty() || target.is_empty() {
        target.set_text(text);
    }
}

fn string_field(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(ToString::to_string)
}

fn merge_text_field(target: &mut String, value: &Value, key: &str) {
    if let Some(text) = string_field(value, key) {
        *target = text;
    }
}

fn merge_optional_text_field(target: &mut Option<String>, value: &Value, key: &str) {
    if let Some(text) = string_field(value, key) {
        *target = Some(text);
    }
}

fn number_field(value: &Value, key: &str) -> Option<i64> {
    value.get(key).and_then(value_as_i64)
}

fn nested_number_field(value: &Value, path: &[&str]) -> Option<i64> {
    let mut current = value;
    for key in path {
        current = current.get(*key)?;
    }
    value_as_i64(current)
}

fn value_as_i64(value: &Value) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_u64().map(|item| item.min(i64::MAX as u64) as i64))
        .or_else(|| value.as_str().and_then(|text| text.trim().parse().ok()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn start_links_tool_call_and_command_session_refs() {
        let mut state = CommandSessionDisplayState::default();
        let call = state
            .register_tool_call(&json!({
                "tool_call_id": "call_1",
                "args": { "content": "echo hi" }
            }))
            .expect("tool call");
        assert_eq!(call.view.primary_id, "call_1");

        let start = state
            .register_start(&json!({
                "tool_call_id": "call_1",
                "command_session_id": "cmd_1",
                "command": "echo hi"
            }))
            .expect("start");
        assert_eq!(start.view.primary_id, "cmd_1");

        let delta = state
            .register_delta(&json!({
                "command_session_id": "cmd_1",
                "stream": "stdout",
                "delta": "ok\n"
            }))
            .expect("delta");
        assert_eq!(delta.view.primary_id, "cmd_1");
        assert_eq!(delta.view.stdout, "ok\n");
        let warning = state
            .register_delta(&json!({
                "command_session_id": "cmd_1",
                "stream": "stderr",
                "delta": "warning\n"
            }))
            .expect("stderr delta");
        assert_eq!(warning.view.output, "ok\nwarning\n");
    }

    #[test]
    fn buffers_keep_head_and_tail() {
        let mut state = CommandSessionDisplayState::default();
        state
            .register_start(&json!({
                "command_session_id": "cmd_1",
                "command": "demo"
            }))
            .expect("start");
        state
            .register_delta(&json!({
                "command_session_id": "cmd_1",
                "stream": "stdout",
                "delta": "a".repeat(BUFFER_HEAD_CHARS + BUFFER_TAIL_CHARS + 24)
            }))
            .expect("delta");
        let view = state
            .register_status(&json!({
                "command_session_id": "cmd_1",
                "status": "exited",
                "exit_code": 0
            }))
            .expect("status")
            .view;
        assert!(view.stdout.starts_with('a'));
        assert!(view.stdout.contains("omitted 24 chars"));
        assert!(view.stdout.ends_with('a'));
    }

    #[test]
    fn tool_result_replaces_live_output_without_losing_refs() {
        let mut state = CommandSessionDisplayState::default();
        state
            .register_start(&json!({
                "tool_call_id": "call_1",
                "command_session_id": "cmd_1",
                "command": "demo"
            }))
            .expect("start");
        state
            .register_delta(&json!({
                "command_session_id": "cmd_1",
                "stream": "stdout",
                "delta": "live"
            }))
            .expect("delta");
        let mut updates = state.register_tool_result_all(&json!({
            "tool": "execute_command",
            "tool_call_id": "call_1",
            "result": {
                "ok": true,
                "data": {
                    "results": [{
                        "command": "demo",
                        "command_session_id": "cmd_1",
                        "returncode": 0,
                        "stdout": "final",
                        "stderr": ""
                    }]
                },
                "meta": { "duration_ms": 12 }
            }
        }));
        assert_eq!(updates.len(), 1);
        let update = updates.remove(0);
        assert!(update.had_output_before);
        assert_eq!(update.view.stdout, "final");
        assert_eq!(update.view.exit_code, Some(0));
        assert_eq!(update.view.duration_ms, Some(12));
        assert!(update.view.ref_ids().contains(&"cmd_1"));
    }

    #[test]
    fn shared_tool_call_id_keeps_distinct_command_sessions() {
        let mut state = CommandSessionDisplayState::default();
        state
            .register_tool_call(&json!({
                "tool_call_id": "call_1",
                "args": { "content": "first\nsecond" }
            }))
            .expect("tool call");
        let first = state
            .register_start(&json!({
                "tool_call_id": "call_1",
                "command_session_id": "cmd_1",
                "command": "first"
            }))
            .expect("first");
        let second = state
            .register_start(&json!({
                "tool_call_id": "call_1",
                "command_session_id": "cmd_2",
                "command": "second"
            }))
            .expect("second");

        assert_eq!(first.view.primary_id, "cmd_1");
        assert_eq!(second.view.primary_id, "cmd_2");

        let updates = state.register_tool_result_all(&json!({
            "tool": "execute_command",
            "tool_call_id": "call_1",
            "result": {
                "ok": true,
                "data": {
                    "results": [
                        {
                            "command": "first",
                            "command_session_id": "cmd_1",
                            "returncode": 0,
                            "stdout": "one",
                            "stderr": ""
                        },
                        {
                            "command": "second",
                            "command_session_id": "cmd_2",
                            "returncode": 0,
                            "stdout": "two",
                            "stderr": ""
                        }
                    ]
                }
            }
        }));

        assert_eq!(updates.len(), 2);
        assert_eq!(updates[0].view.primary_id, "cmd_1");
        assert_eq!(updates[0].view.stdout, "one");
        assert_eq!(updates[1].view.primary_id, "cmd_2");
        assert_eq!(updates[1].view.stdout, "two");
    }

    mod stream_merge;
}
