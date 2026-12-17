// 运行监控：记录会话状态、事件与系统资源指标，支持持久化恢复与取消控制。
use crate::config::ObservabilityConfig;
use crate::core::llm_speed::{build_llm_speed_summary, LlmSpeedEvent, LlmSpeedSummary};
use crate::i18n;
use crate::ops::sysinfo_compat::{
    collect_host_metrics, new_disks, new_system, MonitorDisks, MonitorSystem,
};
use crate::services::user_leveling::experience_from_runtime_seconds;
use crate::storage::{LogUsage, StorageBackend};
use chrono::{DateTime, Local, Utc};
use parking_lot::Mutex;
use serde::Serialize;
use serde_json::{json, Value};
use std::any::Any;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    mpsc::{self, SyncSender, TrySendError},
    Arc,
};
use std::thread;
use tracing::{error, warn};
use uuid::Uuid;
use walkdir::WalkDir;

mod event_projection;
mod model_request_usage;

const MIN_PAYLOAD_LIMIT: usize = 256;
const DEFAULT_PERSIST_INTERVAL_S: f64 = 15.0;
const DEFAULT_SYSTEM_SNAPSHOT_TTL_S: f64 = 1.0;
const DEFAULT_LOG_USAGE_TTL_S: f64 = 15.0;
const DEFAULT_WORKSPACE_USAGE_TTL_S: f64 = 10.0;
const DEFAULT_WORKSPACE_USAGE_FULL_SCAN_INTERVAL_S: f64 = 300.0;
const DEFAULT_WORKSPACE_USAGE_SCAN_BATCH_USERS: usize = 2;
const MONITOR_WRITE_QUEUE_SIZE: usize = 1024;
const MONITOR_WRITE_BATCH_SIZE: usize = 64;
// Keep startup bounded. Cold session logs are hydrated directly from durable
// storage when requested, so this cache limit never deletes historical logs.
const MONITOR_HISTORY_LOAD_LIMIT: i64 = 5000;
// Bound the in-memory per-session event queue; persistence and detail reads
// all consume this deque, so the cap also bounds stored payload growth.
const MONITOR_SESSION_EVENT_LIMIT: usize = 500;

#[derive(Debug, Clone)]
struct MonitorEvent {
    event_id: i64,
    timestamp: f64,
    event_type: String,
    data: Value,
}

impl MonitorEvent {
    fn from_storage(payload: &Value) -> Option<Self> {
        let event_id = payload.get("event_id").and_then(Value::as_i64).unwrap_or(0);
        let timestamp = payload
            .get("timestamp")
            .and_then(Value::as_f64)
            .unwrap_or_else(now_ts);
        let event_type = payload
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string();
        let data = payload
            .get("data")
            .map(event_projection::bounded)
            .unwrap_or(Value::Object(Default::default()));
        Some(Self {
            event_id,
            timestamp,
            event_type,
            data,
        })
    }

    fn to_dict(&self) -> Value {
        let mut data = self.data.clone();
        if let Value::Object(ref mut map) = data {
            if let Some(Value::String(summary)) = map.get("summary") {
                map.insert(
                    "summary".to_string(),
                    Value::String(localize_summary(summary)),
                );
            }
        }
        json!({
            "event_id": self.event_id,
            "timestamp": format_ts(self.timestamp),
            "type": self.event_type,
            "data": data,
        })
    }
}

enum MonitorWriteTask {
    Upsert(Value),
}

struct MonitorWriteQueue {
    sender: SyncSender<MonitorWriteTask>,
    dropped: AtomicU64,
    storage: Arc<dyn StorageBackend>,
}

impl MonitorWriteQueue {
    fn new(storage: Arc<dyn StorageBackend>) -> Self {
        let (sender, receiver) = mpsc::sync_channel(MONITOR_WRITE_QUEUE_SIZE);
        let writer_storage = storage.clone();
        if let Err(err) = thread::Builder::new()
            .name("wunder-monitor-writer".to_string())
            .spawn(move || {
                while let Ok(task) = receiver.recv() {
                    let mut batch = Vec::with_capacity(MONITOR_WRITE_BATCH_SIZE);
                    batch.push(task);
                    while batch.len() < MONITOR_WRITE_BATCH_SIZE {
                        match receiver.try_recv() {
                            Ok(task) => batch.push(task),
                            Err(mpsc::TryRecvError::Empty) => break,
                            Err(mpsc::TryRecvError::Disconnected) => break,
                        }
                    }
                    for task in batch {
                        if let Err(err) = Self::apply_write(&writer_storage, task) {
                            error!("monitor storage write failed: {err}");
                        }
                    }
                }
            })
        {
            warn!("failed to spawn monitor writer thread: {err}");
        }
        Self {
            sender,
            dropped: AtomicU64::new(0),
            storage,
        }
    }

    fn enqueue(&self, task: MonitorWriteTask) {
        match self.sender.try_send(task) {
            Ok(()) => {}
            Err(TrySendError::Full(task)) | Err(TrySendError::Disconnected(task)) => {
                if let Err(err) = Self::apply_write(&self.storage, task) {
                    let dropped = self.dropped.fetch_add(1, Ordering::Relaxed) + 1;
                    if dropped == 1 || dropped.is_multiple_of(1000) {
                        warn!(
                            "monitor write queue fallback failed, dropped {dropped} records: {err}"
                        );
                    }
                }
            }
        }
    }

    fn apply_write(
        storage: &Arc<dyn StorageBackend>,
        task: MonitorWriteTask,
    ) -> anyhow::Result<()> {
        match task {
            MonitorWriteTask::Upsert(payload) => storage.upsert_monitor_record(&payload),
        }
    }
}

#[derive(Debug, Clone)]
struct SessionRecord {
    session_id: String,
    user_id: String,
    agent_id: String,
    is_admin: bool,
    trace_id: String,
    question: String,
    status: String,
    stage: String,
    summary: String,
    start_time: f64,
    updated_time: f64,
    cancel_requested: bool,
    cancel_source: Option<String>,
    /// Live queue position while this thread waits for a global execution
    /// slot. `wait_ahead` is the user-facing rank (queued turns plus occupied
    /// slots); `queue_ahead` alone is zero for the first capacity waiter.
    queue_ahead: Option<i64>,
    wait_ahead: Option<i64>,
    queue_total: Option<i64>,
    ended_time: Option<f64>,
    // 实际运行时长：只累计 running 区间，轮次之间的空闲、排队和等待用户回答不计入。
    // None 表示旧记录未记录该字段，展示端按“未知”处理而不是用 wall clock 猜测。
    active_elapsed_s: Option<f64>,
    active_since: Option<f64>,
    speed_totals: Option<SpeedTotals>,
    user_rounds: i64,
    model_round_high_water: BTreeMap<i64, i64>,
    last_awarded_user_round: i64,
    pending_awarded_user_round: i64,
    context_tokens: i64,
    context_tokens_peak: i64,
    consumed_tokens: i64,
    tool_calls: i64,
    model_request_count: Option<i64>,
    model_cost: crate::ops::model_cost::ModelCost,
    next_event_id: i64,
    events: VecDeque<MonitorEvent>,
    dirty: bool,
    last_persisted: f64,
    round_floor_verified: bool,
    /// The admin monitor polls the full session list every few seconds. Building
    /// each summary re-scans up to 500 retained events for context/speed
    /// derivations; finished records never change, so reuse the last projection
    /// until a summary-relevant field or the event tail changes.
    summary_cache: Option<SummaryCacheEntry>,
}

#[derive(Debug, Clone)]
struct SummaryCacheEntry {
    fingerprint: u64,
    value: Value,
}

struct SessionRecordInit {
    session_id: String,
    user_id: String,
    agent_id: String,
    question: String,
    is_admin: bool,
    trace_id: String,
}

/// 会话内实际发生过的模型调用累计值：服务概览据此计算加权平均速度。
/// None 表示旧记录没有该字段，需要从保留的事件里回落计算。
#[derive(Debug, Clone, Copy, Default)]
struct SpeedTotals {
    prefill_tokens: i64,
    prefill_duration_s: f64,
    decode_tokens: i64,
    decode_duration_s: f64,
}

impl SpeedTotals {
    fn has_measurement(&self) -> bool {
        self.prefill_duration_s > 0.0 || self.decode_duration_s > 0.0
    }
}

/// Compact, display-ready monitor state for one session. Directory views read
/// these in batch; the type deliberately carries no event tail so a page of
/// threads costs no large object copies.
#[derive(Debug, Clone, Default)]
pub struct SessionUsageSummary {
    pub status: String,
    pub stage: String,
    pub activity: String,
    pub user_rounds: i64,
    pub context_tokens: i64,
    pub context_tokens_peak: i64,
    pub consumed_tokens: i64,
    pub tool_calls: i64,
    pub model_request_count: Option<i64>,
}

impl From<&SessionRecord> for SessionUsageSummary {
    fn from(record: &SessionRecord) -> Self {
        Self {
            status: record.status.clone(),
            stage: record.stage.clone(),
            activity: localize_summary(&record.summary),
            user_rounds: record.user_rounds,
            context_tokens: record.context_tokens.max(0),
            context_tokens_peak: record.context_tokens_peak.max(record.context_tokens).max(0),
            consumed_tokens: record.consumed_tokens.max(0),
            tool_calls: record.tool_calls.max(0),
            model_request_count: record.model_request_count,
        }
    }
}

impl SessionRecord {
    fn new(init: SessionRecordInit, now: f64) -> Self {
        let SessionRecordInit {
            session_id,
            user_id,
            agent_id,
            question,
            is_admin,
            trace_id,
        } = init;
        Self {
            session_id,
            user_id,
            agent_id,
            is_admin,
            trace_id,
            question: trim_text(&question, Some(2048)),
            status: MonitorState::STATUS_RUNNING.to_string(),
            stage: "received".to_string(),
            summary: i18n::t("monitor.summary.received"),
            start_time: now,
            updated_time: now,
            cancel_requested: false,
            cancel_source: None,
            queue_ahead: None,
            wait_ahead: None,
            queue_total: None,
            ended_time: None,
            active_elapsed_s: Some(0.0),
            active_since: Some(now),
            speed_totals: Some(SpeedTotals::default()),
            user_rounds: 1,
            model_round_high_water: BTreeMap::new(),
            last_awarded_user_round: 0,
            pending_awarded_user_round: 0,
            context_tokens: 0,
            context_tokens_peak: 0,
            consumed_tokens: 0,
            tool_calls: 0,
            model_request_count: Some(0),
            model_cost: Default::default(),
            next_event_id: 1,
            events: VecDeque::new(),
            dirty: true,
            last_persisted: 0.0,
            round_floor_verified: true,
            summary_cache: None,
        }
    }

    /// 进入新状态时结算运行区间。只有 running 计入耗时，其余状态（排队、
    /// 等待用户回答、取消中、终态）都视为空闲。
    fn set_status_at(&mut self, status: &str, now: f64) {
        if status == MonitorState::STATUS_RUNNING {
            if self.active_since.is_none() {
                self.active_since = Some(now);
                self.active_elapsed_s.get_or_insert(0.0);
            }
        } else if let Some(since) = self.active_since.take() {
            let span = (now - since).max(0.0);
            self.active_elapsed_s = Some(self.active_elapsed_s.unwrap_or(0.0) + span);
        }
        self.status = status.to_string();
        if status != MonitorState::STATUS_QUEUED {
            self.clear_queue_position();
        }
        // 终态会话不会再产生事件，管理端详情也从线程日志读取；保留 event
        // 队列只会让每个已完成会话继续占住最多 500×8KB。清空后 mark_status
        // 追加的终态事件仍保留一条，足够列表/排障查看最后状态。
        if !MonitorState::is_active_status(status) {
            self.events = VecDeque::new();
            self.summary_cache = None;
        }
    }

    fn clear_queue_position(&mut self) {
        self.queue_ahead = None;
        self.wait_ahead = None;
        self.queue_total = None;
    }

    /// Queue edges carry the only authoritative position. Preserve the last
    /// value when a position-less update (interjection, reorder) arrives.
    fn apply_queue_position(&mut self, data: &Value) {
        if let Some(value) = parse_i64_value(data.get("queue_ahead")) {
            self.queue_ahead = Some(value.max(0));
        }
        if let Some(value) = parse_i64_value(data.get("wait_ahead")) {
            self.wait_ahead = Some(value.max(0));
        }
        if let Some(value) = parse_i64_value(data.get("queue_total")) {
            self.queue_total = Some(value.max(0));
        }
    }

    fn elapsed_s_at(&self, at: f64) -> Option<f64> {
        match (self.active_elapsed_s, self.active_since) {
            (Some(total), Some(since)) => Some(total + (at - since).max(0.0)),
            (Some(total), None) => Some(total),
            (None, Some(since)) => Some((at - since).max(0.0)),
            (None, None) => None,
        }
    }

    fn elapsed_s(&self) -> Option<f64> {
        self.elapsed_s_at(now_ts())
    }

    /// 只统计带显式计时的模型调用；没有计时的调用无法区分预填充与生成，
    /// 不参与速度平均，避免把整次请求耗时摊到解码阶段。
    fn accumulate_speed_totals(&mut self, data: &Value) {
        let usage = data.get("usage");
        let prefill_tokens = parse_i64_value(usage.and_then(|value| value.get("input_tokens")))
            .or_else(|| parse_i64_value(data.get("input_tokens")))
            .filter(|value| *value > 0);
        let decode_tokens = parse_i64_value(data.get("decode_output_tokens"))
            .or_else(|| parse_i64_value(usage.and_then(|value| value.get("output_tokens"))))
            .or_else(|| parse_i64_value(data.get("output_tokens")))
            .filter(|value| *value > 0);
        let prefill_duration_s =
            parse_metric_f64(data.get("prefill_duration_s")).filter(|value| *value > 0.0);
        let decode_duration_s =
            parse_metric_f64(data.get("decode_duration_s")).filter(|value| *value > 0.0);
        let totals = self.speed_totals.get_or_insert_with(SpeedTotals::default);
        if let (Some(tokens), Some(duration)) = (prefill_tokens, prefill_duration_s) {
            totals.prefill_tokens = totals.prefill_tokens.saturating_add(tokens);
            totals.prefill_duration_s += duration;
        }
        if let (Some(tokens), Some(duration)) = (decode_tokens, decode_duration_s) {
            totals.decode_tokens = totals.decode_tokens.saturating_add(tokens);
            totals.decode_duration_s += duration;
        }
    }

    fn speed_totals_for_average(&self) -> Option<SpeedTotals> {
        if let Some(totals) = self.speed_totals {
            return totals.has_measurement().then_some(totals);
        }
        // 旧记录没有累计字段，只能从仍保留的事件回退；新记录以累计值为准，
        // 避免新轮次刚开始时误用上一轮的事件。
        let summary = llm_speed_summary_from_monitor_events(&self.events);
        let totals = SpeedTotals {
            prefill_tokens: summary.prefill_tokens.unwrap_or(0),
            prefill_duration_s: summary.prefill_duration_s.unwrap_or(0.0),
            decode_tokens: summary.decode_tokens.unwrap_or(0),
            decode_duration_s: summary.decode_duration_s.unwrap_or(0.0),
        };
        totals.has_measurement().then_some(totals)
    }

    /// 展示用速度：持久化累计值优先。历史记录不再保存事件明细，若只从
    /// 事件回退，线程列表与详情里的预填充/生成速度会永久缺失。
    fn speed_summary_for_display(&self) -> LlmSpeedSummary {
        let mut summary = llm_speed_summary_from_monitor_events(&self.events);
        let Some(totals) = self.speed_totals.filter(|totals| totals.has_measurement()) else {
            return summary;
        };
        summary.prefill_tokens = (totals.prefill_tokens > 0).then_some(totals.prefill_tokens);
        summary.prefill_duration_s =
            (totals.prefill_duration_s > 0.0).then_some(totals.prefill_duration_s);
        summary.prefill_speed_tps = match (totals.prefill_tokens, totals.prefill_duration_s) {
            (tokens, duration) if tokens > 0 && duration > 0.0 => Some(tokens as f64 / duration),
            _ => None,
        };
        summary.prefill_speed_lower_bound = false;
        summary.decode_tokens = (totals.decode_tokens > 0).then_some(totals.decode_tokens);
        summary.decode_duration_s =
            (totals.decode_duration_s > 0.0).then_some(totals.decode_duration_s);
        summary.decode_speed_tps = match (totals.decode_tokens, totals.decode_duration_s) {
            (tokens, duration) if tokens > 0 && duration > 0.0 => Some(tokens as f64 / duration),
            _ => None,
        };
        if summary.ttft_ms.is_none() {
            summary.ttft_ms = summary
                .prefill_duration_s
                .map(|duration| (duration * 1000.0).round() as u64);
        }
        summary
    }

    fn to_summary(&self) -> Value {
        let (context_tokens, context_tokens_peak) = derive_effective_context_tokens(&self.events)
            .unwrap_or((
                self.context_tokens,
                self.context_tokens_peak.max(self.context_tokens),
            ));
        let mut summary = json!({
            "session_id": self.session_id,
            "user_id": self.user_id,
            "agent_id": self.agent_id,
            "is_admin": self.is_admin,
            "trace_id": self.trace_id,
            "question": trim_text(&self.question, Some(2048)),
            "status": self.status,
            "stage": self.stage,
            "summary": trim_text(&localize_summary(&self.summary), Some(2048)),
            "start_time": format_ts(self.start_time),
            "updated_time": format_ts(self.updated_time),
            "elapsed_s": self.elapsed_s().map(round2),
            "cancel_requested": self.cancel_requested,
            "cancel_source": self.cancel_source,
            "queue_ahead": self.queue_ahead,
            "wait_ahead": self.wait_ahead,
            "queue_total": self.queue_total,
            "user_rounds": self.user_rounds,
            "context_tokens": context_tokens,
            "context_occupancy_tokens": context_tokens,
            "context_tokens_peak": context_tokens_peak,
            "context_occupancy_tokens_peak": context_tokens_peak,
            "consumed_tokens": self.consumed_tokens,
            "tool_calls": self.tool_calls,
            "model_request_count": self.model_request_count,
            "quota_used": self.model_request_count,
            "model_cost": self.model_cost.view(),
        });
        if let Value::Object(ref mut map) = summary {
            self.speed_summary_for_display().insert_into_map(map);
        }
        summary
    }

    /// Fingerprint of every field the display projection reads. `updated_time`
    /// covers in-place record updates and `events.len()` covers the retained
    /// tail; the remaining values make the key self-contained so a projection
    /// can never outlive the data it was built from.
    fn summary_fingerprint(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        self.updated_time.to_bits().hash(&mut hasher);
        self.events.len().hash(&mut hasher);
        self.question.hash(&mut hasher);
        self.status.hash(&mut hasher);
        self.stage.hash(&mut hasher);
        self.summary.hash(&mut hasher);
        self.start_time.to_bits().hash(&mut hasher);
        self.cancel_requested.hash(&mut hasher);
        self.cancel_source.hash(&mut hasher);
        self.ended_time.map(f64::to_bits).hash(&mut hasher);
        self.active_elapsed_s.map(f64::to_bits).hash(&mut hasher);
        self.active_since.map(f64::to_bits).hash(&mut hasher);
        self.queue_ahead.hash(&mut hasher);
        self.wait_ahead.hash(&mut hasher);
        self.queue_total.hash(&mut hasher);
        self.speed_totals
            .map(|totals| {
                (
                    totals.prefill_tokens,
                    totals.prefill_duration_s.to_bits(),
                    totals.decode_tokens,
                    totals.decode_duration_s.to_bits(),
                )
            })
            .hash(&mut hasher);
        self.user_rounds.hash(&mut hasher);
        self.model_request_count.hash(&mut hasher);
        self.model_cost.hash(&mut hasher);
        self.context_tokens.hash(&mut hasher);
        self.context_tokens_peak.hash(&mut hasher);
        self.consumed_tokens.hash(&mut hasher);
        self.tool_calls.hash(&mut hasher);
        // `elapsed_s` is derived from the wall clock while a session is inside a
        // running interval. Bucket by second so a live session keeps ticking
        // even when no events arrive; idle/finished records pay nothing.
        if self.active_since.is_some() {
            now_ts().floor().to_bits().hash(&mut hasher);
        }
        hasher.finish()
    }

    fn to_summary_cached(&mut self) -> Value {
        let fingerprint = self.summary_fingerprint();
        if let Some(cache) = self.summary_cache.as_ref() {
            if cache.fingerprint == fingerprint {
                return cache.value.clone();
            }
        }
        let value = self.to_summary();
        self.summary_cache = Some(SummaryCacheEntry {
            fingerprint,
            value: value.clone(),
        });
        value
    }

    fn to_storage(&self) -> Value {
        json!({
            "session_id": self.session_id,
            "user_id": self.user_id,
            "agent_id": self.agent_id,
            "is_admin": self.is_admin,
            "trace_id": self.trace_id,
            "question": trim_text(&self.question, Some(2048)),
            "status": self.status,
            "stage": self.stage,
            "summary": trim_text(&self.summary, Some(2048)),
            "start_time": self.start_time,
            "updated_time": self.updated_time,
            "ended_time": self.ended_time,
            "active_elapsed_s": self.active_elapsed_s,
            "active_since": self.active_since,
            "speed_prefill_tokens": self.speed_totals.map(|totals| totals.prefill_tokens),
            "speed_prefill_duration_s": self
                .speed_totals
                .map(|totals| totals.prefill_duration_s),
            "speed_decode_tokens": self.speed_totals.map(|totals| totals.decode_tokens),
            "speed_decode_duration_s": self
                .speed_totals
                .map(|totals| totals.decode_duration_s),
            "cancel_requested": self.cancel_requested,
            "cancel_source": self.cancel_source,
            "queue_ahead": self.queue_ahead,
            "wait_ahead": self.wait_ahead,
            "queue_total": self.queue_total,
            "user_rounds": self.user_rounds,
            "rounds": self.user_rounds,
            "model_round_high_water": self.model_round_high_water,
            "last_awarded_user_round": self.last_awarded_user_round,
            "context_tokens": self.context_tokens,
            "context_tokens_peak": self.context_tokens_peak,
            "consumed_tokens": self.consumed_tokens,
            "tool_calls": self.tool_calls,
            "model_request_count": self.model_request_count,
            "quota_used": self.model_request_count,
            "model_cost_accumulator": self.model_cost,
            "model_cost": self.model_cost.view(),
            "next_event_id": self.next_event_id,
        })
    }

    fn from_storage(payload: &Value) -> Option<Self> {
        let session_id = payload
            .get("session_id")
            .and_then(Value::as_str)?
            .to_string();
        let user_id = payload
            .get("user_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let agent_id = payload
            .get("agent_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let is_admin = payload
            .get("is_admin")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let trace_id = payload
            .get("trace_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
            .unwrap_or_else(build_monitor_trace_id);
        let question = trim_text(
            payload
                .get("question")
                .and_then(Value::as_str)
                .unwrap_or(""),
            Some(2048),
        );
        let status = payload
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("finished")
            .to_string();
        let stage = trim_text(
            payload.get("stage").and_then(Value::as_str).unwrap_or(""),
            Some(256),
        );
        let summary = trim_text(
            payload.get("summary").and_then(Value::as_str).unwrap_or(""),
            Some(2048),
        );
        let start_time = payload
            .get("start_time")
            .and_then(Value::as_f64)
            .unwrap_or_else(now_ts);
        let updated_time = payload
            .get("updated_time")
            .and_then(Value::as_f64)
            .unwrap_or_else(now_ts);
        let ended_time = payload.get("ended_time").and_then(Value::as_f64);
        let active_elapsed_s = payload
            .get("active_elapsed_s")
            .and_then(Value::as_f64)
            .filter(|value| value.is_finite())
            .map(|value| value.max(0.0));
        let active_since = payload
            .get("active_since")
            .and_then(Value::as_f64)
            .filter(|value| value.is_finite());
        let speed_prefill_tokens = payload.get("speed_prefill_tokens").and_then(Value::as_i64);
        let speed_prefill_duration_s = payload
            .get("speed_prefill_duration_s")
            .and_then(Value::as_f64)
            .filter(|value| value.is_finite());
        let speed_decode_tokens = payload.get("speed_decode_tokens").and_then(Value::as_i64);
        let speed_decode_duration_s = payload
            .get("speed_decode_duration_s")
            .and_then(Value::as_f64)
            .filter(|value| value.is_finite());
        let speed_totals = if speed_prefill_tokens.is_some()
            || speed_prefill_duration_s.is_some()
            || speed_decode_tokens.is_some()
            || speed_decode_duration_s.is_some()
        {
            Some(SpeedTotals {
                prefill_tokens: speed_prefill_tokens.unwrap_or(0).max(0),
                prefill_duration_s: speed_prefill_duration_s.unwrap_or(0.0).max(0.0),
                decode_tokens: speed_decode_tokens.unwrap_or(0).max(0),
                decode_duration_s: speed_decode_duration_s.unwrap_or(0.0).max(0.0),
            })
        } else {
            None
        };
        let cancel_requested = payload
            .get("cancel_requested")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let cancel_source = payload
            .get("cancel_source")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        let queue_ahead = payload.get("queue_ahead").and_then(Value::as_i64);
        let wait_ahead = payload.get("wait_ahead").and_then(Value::as_i64);
        let queue_total = payload.get("queue_total").and_then(Value::as_i64);
        let user_rounds = payload
            .get("user_rounds")
            .or_else(|| payload.get("rounds"))
            .and_then(Value::as_i64)
            .unwrap_or(1);
        let last_awarded_user_round = payload
            .get("last_awarded_user_round")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let context_tokens = payload
            .get("context_tokens")
            .or_else(|| payload.get("token_usage"))
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let context_tokens_peak = payload
            .get("context_tokens_peak")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let consumed_tokens = payload
            .get("consumed_tokens")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let mut events = VecDeque::new();
        if let Some(Value::Array(items)) = payload.get("events") {
            for item in items
                .iter()
                .skip(items.len().saturating_sub(MONITOR_SESSION_EVENT_LIMIT))
            {
                if let Some(event) = MonitorEvent::from_storage(item) {
                    events.push_back(event);
                }
            }
        }
        let mut model_round_high_water: BTreeMap<i64, i64> = payload
            .get("model_round_high_water")
            .cloned()
            .and_then(|value| serde_json::from_value(value).ok())
            .unwrap_or_default();
        for event in &events {
            update_model_round_high_water(&mut model_round_high_water, &event.data);
        }
        while model_round_high_water.len() > 64 {
            model_round_high_water.pop_first();
        }
        // Legacy records may exceed the cap; keep only the newest events.
        while events.len() > MONITOR_SESSION_EVENT_LIMIT {
            events.pop_front();
        }
        let mut cursor = 1_i64;
        for event in &mut events {
            if event.event_id <= 0 {
                event.event_id = cursor;
            }
            cursor = event.event_id.saturating_add(1);
        }
        // Backfill consumed_tokens from events for sessions persisted before the field existed
        let consumed_tokens = if consumed_tokens > 0 {
            consumed_tokens
        } else {
            let mut total = 0_i64;
            for event in &events {
                if event.event_type == "model_usage"
                    || (event.event_type == "round_usage"
                        && event.data.get("usage_accounted").and_then(Value::as_bool) != Some(true))
                {
                    let tokens = if event.event_type == "model_usage" {
                        parse_usage_billing_tokens(&event.data["usage"])
                    } else {
                        parse_usage_billing_tokens(&event.data)
                    };
                    if tokens > 0 {
                        total = total.saturating_add(tokens);
                    }
                }
            }
            total
        };
        let derived_tool_calls = events
            .iter()
            .filter(|event| event.event_type == "tool_call")
            .count() as i64;
        // Only explicit request totals can recover this projection; old generic
        // quota fields may have represented Token counts and are not inferred.
        let model_request_count = payload
            .get("model_request_count")
            .or_else(|| payload.get("quota_used"))
            .and_then(Value::as_i64)
            .into_iter()
            .chain(
                events
                    .iter()
                    .filter(|event| {
                        event.event_type == "quota_usage"
                            || event.event_type == "model_request_usage"
                    })
                    .filter_map(|event| {
                        event
                            .data
                            .get("session_request_count")
                            .or_else(|| event.data.get("session_quota_used"))
                            .and_then(Value::as_i64)
                    }),
            )
            .filter(|value| *value >= 0)
            .max();
        let tool_calls = payload
            .get("tool_calls")
            .and_then(Value::as_i64)
            .unwrap_or(0)
            .max(derived_tool_calls)
            .max(0);
        let next_event_id = payload
            .get("next_event_id")
            .and_then(Value::as_i64)
            .unwrap_or(1)
            .max(cursor)
            .max(1);
        Some(Self {
            session_id,
            user_id,
            agent_id,
            is_admin,
            trace_id,
            question,
            status,
            stage,
            summary,
            start_time,
            updated_time,
            cancel_requested,
            cancel_source,
            queue_ahead,
            wait_ahead,
            queue_total,
            ended_time,
            active_elapsed_s,
            active_since,
            speed_totals,
            user_rounds,
            model_round_high_water,
            last_awarded_user_round,
            pending_awarded_user_round: 0,
            context_tokens,
            context_tokens_peak: context_tokens_peak.max(context_tokens),
            consumed_tokens,
            tool_calls,
            model_request_count,
            model_cost: serde_json::from_value(payload["model_cost_accumulator"].clone())
                .unwrap_or_default(),
            next_event_id,
            events,
            dirty: false,
            last_persisted: updated_time,
            round_floor_verified: false,
            summary_cache: None,
        })
    }
}

#[derive(Debug, Clone)]
struct PendingExperienceAward {
    session_id: String,
    user_id: String,
    user_round: i64,
    delta: i64,
    updated_time: f64,
}

fn derive_effective_context_tokens(events: &VecDeque<MonitorEvent>) -> Option<(i64, i64)> {
    let mut latest: Option<i64> = None;
    let mut peak = 0_i64;
    for event in events {
        if event.event_type == "context_usage" || event.event_type == "round_usage" {
            let context_tokens = parse_context_occupancy_tokens(&event.data);
            if !has_context_occupancy(&event.data) {
                continue;
            }
            latest = Some(context_tokens);
            if context_tokens > peak {
                peak = context_tokens;
            }
        }
    }
    latest.map(|tokens| (tokens, peak.max(tokens)))
}

#[derive(Debug, Clone, Serialize)]
pub struct SystemSnapshot {
    pub cpu_percent: f32,
    pub memory_total: u64,
    pub memory_used: u64,
    pub memory_available: u64,
    pub process_rss: u64,
    pub process_cpu_percent: f32,
    /// Docker/cgroup view; the host memory above is not the container limit.
    pub cgroup: crate::core::memory::CgroupMemory,
    pub load_avg_1: f64,
    pub load_avg_5: f64,
    pub load_avg_15: f64,
    pub disk_total: u64,
    pub disk_used: u64,
    pub disk_free: u64,
    pub disk_percent: f32,
    /// Total persisted log footprint: thread transcripts plus diagnostics.
    pub log_used: u64,
    pub log_thread_used: u64,
    pub log_diag_used: u64,
    pub workspace_used: u64,
    pub uptime_s: u64,
}

impl Default for SystemSnapshot {
    fn default() -> Self {
        Self {
            cpu_percent: 0.0,
            memory_total: 0,
            memory_used: 0,
            memory_available: 0,
            process_rss: 0,
            process_cpu_percent: 0.0,
            cgroup: crate::core::memory::CgroupMemory::default(),
            load_avg_1: 0.0,
            load_avg_5: 0.0,
            load_avg_15: 0.0,
            disk_total: 0,
            disk_used: 0,
            disk_free: 0,
            disk_percent: 0.0,
            log_used: 0,
            log_thread_used: 0,
            log_diag_used: 0,
            workspace_used: 0,
            uptime_s: 0,
        }
    }
}

#[derive(Debug, Default, Clone, Copy)]
struct UsageCache {
    value: u64,
    updated_ts: f64,
}

#[derive(Debug, Default, Clone, Copy)]
struct LogUsageCache {
    value: LogUsage,
    updated_ts: f64,
}

#[derive(Debug, Default)]
struct WorkspaceUsageScanState {
    per_user: HashMap<String, u64>,
    user_order: Vec<String>,
    cursor: usize,
    initialized: bool,
    last_full_scan_ts: f64,
}

pub struct MonitorState {
    pub(crate) mailboxes: Arc<crate::services::runtime::thread::mailbox::Mailboxes>,
    pub(crate) run_signals: crate::services::runtime::thread::signals::RunSignals,
    child_runs: Arc<crate::services::runtime::thread::child_runs::ChildRuns>,
    sessions: Mutex<HashMap<String, SessionRecord>>,
    forced_cancelled: Mutex<HashSet<String>>,
    storage: Arc<dyn StorageBackend>,
    write_queue: MonitorWriteQueue,
    system: Mutex<MonitorSystem>,
    disks: Mutex<MonitorDisks>,
    system_snapshot_cache: Mutex<Option<(SystemSnapshot, f64)>>,
    system_snapshot_ttl_s: f64,
    // Host and mount refreshes can block in container runtimes.  Keep exactly
    // one refresh off the request path and let callers read the last sample.
    system_snapshot_refreshing: AtomicBool,
    workspace_root: PathBuf,
    log_usage_cache: Mutex<LogUsageCache>,
    workspace_usage_cache: Mutex<UsageCache>,
    workspace_usage_scan_state: Mutex<WorkspaceUsageScanState>,
    log_usage_ttl_s: f64,
    workspace_usage_ttl_s: f64,
    workspace_usage_full_scan_interval_s: f64,
    workspace_usage_scan_batch_users: usize,
    payload_limit: Option<usize>,
    persist_interval_s: f64,
    history_dir: PathBuf,
    history_ready: AtomicBool,
    history_loading: AtomicBool,
    history_lock: Mutex<()>,
    app_start_ts: Mutex<f64>,
}

/// 持久缓存里的「在途」状态词。
///
/// 它只描述*某个进程当时*在做什么，不等于现在还有执行器：进程被杀之后
/// running/queued/waiting 会一直留在缓存里。目录与侧栏拿它当「是否还在跑」
/// 之前，必须先用会话锁/执行器核对，否则崩溃过的线程会永久显示为运行中。
pub fn status_is_live_text(status: &str) -> bool {
    matches!(
        status.trim().to_ascii_lowercase().as_str(),
        "running" | "cancelling" | "queued" | "waiting"
    )
}

impl MonitorState {
    pub const STATUS_RUNNING: &'static str = "running";
    pub const STATUS_WAITING: &'static str = "waiting";
    pub const STATUS_QUEUED: &'static str = "queued";
    pub const STATUS_FINISHED: &'static str = "finished";
    pub const STATUS_ERROR: &'static str = "error";
    pub const STATUS_CANCELLED: &'static str = "cancelled";
    pub const STATUS_CANCELLING: &'static str = "cancelling";

    pub fn new(
        storage: Arc<dyn StorageBackend>,
        observability: ObservabilityConfig,
        workspace_root: String,
    ) -> Self {
        let system = new_system();
        let disks = new_disks();
        let payload_limit = resolve_payload_limit(observability.monitor_payload_max_chars);
        let persist_interval_s = DEFAULT_PERSIST_INTERVAL_S;
        let history_dir = PathBuf::from("config/data/historys/monitor");
        let workspace_root = PathBuf::from(workspace_root);
        if let Err(err) = storage.ensure_initialized() {
            warn!("monitor storage initialization failed: {err}");
        }
        let write_queue = MonitorWriteQueue::new(storage.clone());
        Self {
            sessions: Mutex::new(HashMap::new()),
            child_runs: Arc::default(),
            mailboxes: Arc::default(),
            run_signals: Default::default(),
            forced_cancelled: Mutex::new(HashSet::new()),
            storage,
            write_queue,
            system: Mutex::new(system),
            disks: Mutex::new(disks),
            system_snapshot_cache: Mutex::new(None),
            system_snapshot_ttl_s: DEFAULT_SYSTEM_SNAPSHOT_TTL_S,
            system_snapshot_refreshing: AtomicBool::new(false),
            workspace_root,
            log_usage_cache: Mutex::new(LogUsageCache::default()),
            workspace_usage_cache: Mutex::new(UsageCache::default()),
            workspace_usage_scan_state: Mutex::new(WorkspaceUsageScanState::default()),
            log_usage_ttl_s: DEFAULT_LOG_USAGE_TTL_S,
            workspace_usage_ttl_s: DEFAULT_WORKSPACE_USAGE_TTL_S,
            workspace_usage_full_scan_interval_s: DEFAULT_WORKSPACE_USAGE_FULL_SCAN_INTERVAL_S,
            workspace_usage_scan_batch_users: DEFAULT_WORKSPACE_USAGE_SCAN_BATCH_USERS,
            payload_limit,
            persist_interval_s,
            history_dir,
            history_ready: AtomicBool::new(false),
            history_loading: AtomicBool::new(false),
            history_lock: Mutex::new(()),
            app_start_ts: Mutex::new(now_ts()),
        }
    }

    pub fn warm_history(self: &Arc<Self>, background: bool) -> bool {
        self.run_guarded(
            "monitor.warm_history",
            || false,
            || {
                if self.history_ready.load(Ordering::SeqCst) {
                    return true;
                }
                let _guard = self.history_lock.lock();
                if self.history_ready.load(Ordering::SeqCst) {
                    return true;
                }
                if self.history_loading.swap(true, Ordering::SeqCst) {
                    return false;
                }
                let this = Arc::clone(self);
                if background {
                    thread::spawn(move || {
                        this.run_guarded(
                            "monitor.load_history_background",
                            || (),
                            || {
                                this.load_history();
                            },
                        );
                        this.history_loading.store(false, Ordering::SeqCst);
                        this.history_ready.store(true, Ordering::SeqCst);
                    });
                    return false;
                }
                this.run_guarded(
                    "monitor.load_history",
                    || (),
                    || {
                        this.load_history();
                    },
                );
                this.history_loading.store(false, Ordering::SeqCst);
                this.history_ready.store(true, Ordering::SeqCst);
                true
            },
        )
    }

    pub fn register(
        &self,
        session_id: &str,
        user_id: &str,
        agent_id: &str,
        question: &str,
        is_admin: bool,
    ) -> i64 {
        self.run_guarded(
            "monitor.register",
            || 1,
            || {
                let now = now_ts();
                let cleaned_session_id = session_id.trim().to_string();
                if cleaned_session_id.is_empty() {
                    return 1;
                }
                let needs_hydration = {
                    let sessions = self.sessions.lock();
                    !sessions.contains_key(cleaned_session_id.as_str())
                };
                let needs_round_floor_verification = if needs_hydration {
                    false
                } else {
                    let sessions = self.sessions.lock();
                    sessions
                        .get(cleaned_session_id.as_str())
                        .map(|record| !record.round_floor_verified)
                        .unwrap_or(false)
                };
                let hydrated_record = if needs_hydration {
                    self.hydrate_session_record_for_register(cleaned_session_id.as_str())
                } else {
                    None
                };
                let persisted_round_floor = if needs_hydration {
                    hydrated_record
                        .as_ref()
                        .map(|record| record.user_rounds)
                        .unwrap_or_else(|| {
                            self.persisted_user_round_floor(cleaned_session_id.as_str())
                        })
                } else if needs_round_floor_verification {
                    self.persisted_user_round_floor(cleaned_session_id.as_str())
                } else {
                    0
                };
                let mut sessions = self.sessions.lock();
                if let Some(hydrated) = hydrated_record {
                    sessions
                        .entry(cleaned_session_id.clone())
                        .or_insert(hydrated);
                }
                let (to_persist, user_round) = self.register_locked(
                    &mut sessions,
                    cleaned_session_id.as_str(),
                    user_id,
                    agent_id,
                    question,
                    is_admin,
                    now,
                    false,
                    persisted_round_floor,
                    true,
                );
                drop(sessions);
                if let Some(record) = to_persist {
                    self.save_record(record);
                }
                user_round
            },
        )
    }

    pub fn register_queued(
        &self,
        session_id: &str,
        user_id: &str,
        agent_id: &str,
        question: &str,
        is_admin: bool,
        queue_payload: &Value,
    ) -> i64 {
        self.run_guarded(
            "monitor.register_queued",
            || 1,
            || {
                let now = now_ts();
                let cleaned_session_id = session_id.trim().to_string();
                if cleaned_session_id.is_empty() {
                    return 1;
                }
                let needs_hydration = {
                    let sessions = self.sessions.lock();
                    !sessions.contains_key(cleaned_session_id.as_str())
                };
                let hydrated_record = if needs_hydration {
                    self.hydrate_session_record_for_register(cleaned_session_id.as_str())
                } else {
                    None
                };
                let persisted_round_floor = if needs_hydration {
                    hydrated_record
                        .as_ref()
                        .map(|record| record.user_rounds)
                        .unwrap_or_else(|| {
                            self.persisted_user_round_floor(cleaned_session_id.as_str())
                        })
                } else {
                    0
                };
                let (to_persist, user_round) = {
                    let mut sessions = self.sessions.lock();
                    if let Some(hydrated) = hydrated_record {
                        sessions
                            .entry(cleaned_session_id.clone())
                            .or_insert(hydrated);
                    }
                    let (registered, user_round) = self.register_locked(
                        &mut sessions,
                        cleaned_session_id.as_str(),
                        user_id,
                        agent_id,
                        question,
                        is_admin,
                        now,
                        false,
                        persisted_round_floor,
                        false,
                    );
                    if let Some(record) = sessions.get_mut(cleaned_session_id.as_str()) {
                        record.set_status_at(Self::STATUS_QUEUED, now);
                        record.stage = "queued".to_string();
                        record.summary = i18n::t("monitor.summary.queued");
                        record.apply_queue_position(queue_payload);
                        record.updated_time = now;
                        record.ended_time = None;
                        self.append_event(record, "queue_enter", queue_payload, now);
                        record.dirty = true;
                        let queued = self.maybe_persist_record(record, now, true);
                        (queued.or(registered), user_round)
                    } else {
                        (registered, user_round)
                    }
                };
                if let Some(record) = to_persist {
                    self.save_record(record);
                }
                user_round
            },
        )
    }

    /// Register an internal continuation on an already visible user round.
    /// Goal wake-ups are execution continuations, not new user messages; they
    /// must retain the command's round identity so workflow events stay in the
    /// same bubble and cancellation can settle that bubble.
    pub fn register_continuation(
        &self,
        session_id: &str,
        user_id: &str,
        agent_id: &str,
        question: &str,
        is_admin: bool,
        user_round: i64,
    ) -> i64 {
        self.run_guarded(
            "monitor.register_continuation",
            || user_round.max(1),
            || {
                let cleaned = session_id.trim().to_string();
                let requested_round = user_round.max(1);
                if cleaned.is_empty() {
                    return requested_round;
                }
                let hydrated = {
                    let sessions = self.sessions.lock();
                    !sessions.contains_key(cleaned.as_str())
                };
                let hydrated_record = if hydrated {
                    self.hydrate_session_record_for_register(cleaned.as_str())
                } else {
                    None
                };
                let persisted_floor = hydrated_record
                    .as_ref()
                    .map(|record| record.user_rounds)
                    .unwrap_or(0);
                let mut sessions = self.sessions.lock();
                if let Some(record) = hydrated_record {
                    sessions.entry(cleaned.clone()).or_insert(record);
                }
                let record = sessions.entry(cleaned.clone()).or_insert_with(|| {
                    SessionRecord::new(
                        SessionRecordInit {
                            session_id: cleaned.clone(),
                            user_id: user_id.to_string(),
                            agent_id: agent_id.to_string(),
                            question: question.to_string(),
                            is_admin,
                            trace_id: build_monitor_trace_id(),
                        },
                        now_ts(),
                    )
                });
                let starts_new_round = requested_round > record.user_rounds;
                record.user_rounds = record.user_rounds.max(persisted_floor).max(requested_round);
                if starts_new_round {
                    // 每个用户轮次重新计量速度，避免长生命周期线程的旧调用
                    // 长期稀释服务概览里的当前模型速度。
                    record.speed_totals = Some(SpeedTotals::default());
                }
                // 线程问题保持首条用户消息：连续轮次沿用线程既有问题，不逐轮覆盖。
                if record.question.trim().is_empty() {
                    record.question = trim_text(question, Some(2048));
                }
                record.is_admin = is_admin;
                if !agent_id.trim().is_empty() {
                    record.agent_id = agent_id.trim().to_string();
                }
                let now = now_ts();
                record.set_status_at(Self::STATUS_RUNNING, now);
                record.stage = "running".to_string();
                record.summary = i18n::t("monitor.summary.received");
                record.updated_time = now;
                record.ended_time = None;
                record.cancel_requested = false;
                record.cancel_source = None;
                record.context_tokens = 0;
                let round = requested_round;
                self.append_event(
                    record,
                    "round_resume",
                    &json!({
                        "user_round": round,
                        "question": question,
                        "hidden_internal_user": true,
                    }),
                    now,
                );
                record.dirty = true;
                let to_persist = self.maybe_persist_record(record, now, false);
                drop(sessions);
                if let Some(record) = to_persist {
                    self.save_record(record);
                }
                round
            },
        )
    }

    pub fn record_event(&self, session_id: &str, event_type: &str, data: &Value) {
        self.run_guarded(
            "monitor.record_event",
            || (),
            || {
                let now = now_ts();
                let (to_persist, pending_award) = {
                    let mut sessions = self.sessions.lock();
                    let Some(record) = sessions.get_mut(session_id) else {
                        return;
                    };
                    let mut pending_award = None;
                    record.updated_time = now;
                    if matches!(event_type, "queued" | "queue_enter" | "queue_update") {
                        record.apply_queue_position(data);
                    } else if matches!(
                        event_type,
                        "queue_start" | "queue_finish" | "queue_cancel" | "queue_fail"
                    ) {
                        record.clear_queue_position();
                    }
                    if event_type == "quota_usage" || event_type == "model_request_usage" {
                        if let Some(total) = data
                            .get("session_request_count")
                            .or_else(|| data.get("session_quota_used"))
                            .and_then(Value::as_i64)
                            .filter(|value| *value >= 0)
                        {
                            record.model_request_count =
                                Some(record.model_request_count.unwrap_or(0).max(total));
                        }
                    }
                    if event_type == "context_usage" && has_context_occupancy(data) {
                        if let Some(total) = parse_i64_value(
                            data.get("context_occupancy_tokens")
                                .or_else(|| data.get("context_tokens"))
                                .or_else(|| data.get("persisted_context_tokens")),
                        ) {
                            record.context_tokens = total;
                            if total > record.context_tokens_peak {
                                record.context_tokens_peak = total;
                            }
                        }
                    }
                    if event_type == "llm_output" {
                        record.accumulate_speed_totals(data);
                    }
                    if event_type == "progress" {
                        if let Some(stage) = data.get("stage").and_then(Value::as_str) {
                            record.stage = trim_text(stage, Some(256));
                        }
                        if let Some(summary) = data.get("summary").and_then(Value::as_str) {
                            record.summary = trim_text(summary, Some(2048));
                        }
                    } else if event_type == "tool_call" {
                        record.tool_calls = record.tool_calls.saturating_add(1);
                        record.stage = "tool_call".to_string();
                        let tool = data.get("tool").and_then(Value::as_str).unwrap_or("");
                        let summary_key = if data.get("repair").is_some() {
                            "monitor.summary.tool_call_repaired"
                        } else {
                            "monitor.summary.tool_call"
                        };
                        record.summary = i18n::t_with_params(
                            summary_key,
                            &HashMap::from([("tool".to_string(), tool.to_string())]),
                        );
                    } else if event_type == "plan_update" {
                        record.stage = "plan_update".to_string();
                        record.summary = i18n::t("monitor.summary.plan_update");
                    } else if event_type == "question_panel" {
                        record.stage = "question_panel".to_string();
                        record.summary = i18n::t("monitor.summary.question_panel");
                    } else if event_type == "approval_request" {
                        record.stage = "approval_pending".to_string();
                        record.summary = data
                            .get("summary")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|value| !value.is_empty())
                            .map(str::to_string)
                            .unwrap_or_else(|| i18n::t("monitor.summary.question_panel"));
                    } else if event_type == "approval_result" {
                        record.stage = "approval_result".to_string();
                        record.summary = data
                            .get("summary")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|value| !value.is_empty())
                            .map(str::to_string)
                            .unwrap_or_else(|| i18n::t("monitor.summary.model_call"));
                    } else if event_type == "llm_request" {
                        record.stage = "llm_request".to_string();
                        record.summary = if data.get("repair").is_some() {
                            i18n::t("monitor.summary.model_call_repaired_history")
                        } else {
                            i18n::t("monitor.summary.model_call")
                        };
                    } else if event_type == "final" {
                        record.stage = "final".to_string();
                        record.summary = i18n::t("monitor.summary.finished");
                    } else if event_type == "error" {
                        record.stage = "error".to_string();
                        record.summary = data
                            .get("message")
                            .and_then(Value::as_str)
                            .map(str::to_string)
                            .unwrap_or_else(|| i18n::t("monitor.summary.exception"));
                    }
                    if event_type == "turn_terminal" {
                        pending_award = self.prepare_user_experience_settlement(record, data, now);
                    }
                    record.summary = trim_text(&record.summary, Some(2048));
                    self.append_event(record, event_type, data, now);
                    record.dirty = true;
                    (self.maybe_persist_record(record, now, false), pending_award)
                };
                if let Some(record) = to_persist {
                    self.save_record(record);
                }
                if let Some(award) = pending_award {
                    self.finalize_user_experience_settlement(award);
                }
            },
        );
    }

    fn prepare_user_experience_settlement(
        &self,
        record: &mut SessionRecord,
        data: &Value,
        now: f64,
    ) -> Option<PendingExperienceAward> {
        let status = data
            .get("status")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_ascii_lowercase();
        if matches!(status.as_str(), "" | "rejected") {
            return None;
        }

        let user_round = data
            .get("user_round")
            .or_else(|| data.get("userRound"))
            .and_then(Value::as_i64)
            .unwrap_or(record.user_rounds);
        if user_round <= 0
            || user_round <= record.last_awarded_user_round
            || user_round == record.pending_awarded_user_round
        {
            return None;
        }

        let delta = experience_from_runtime_seconds((now - record.start_time).max(0.0));
        if delta <= 0 {
            record.last_awarded_user_round = user_round;
            record.pending_awarded_user_round = 0;
            return None;
        }
        if record.user_id.trim().is_empty() {
            record.last_awarded_user_round = user_round;
            record.pending_awarded_user_round = 0;
            return None;
        }

        // Award once per completed user round so concurrent agent completions do not double count.
        record.pending_awarded_user_round = user_round;
        Some(PendingExperienceAward {
            session_id: record.session_id.clone(),
            user_id: record.user_id.clone(),
            user_round,
            delta,
            updated_time: now,
        })
    }

    fn finalize_user_experience_settlement(&self, award: PendingExperienceAward) {
        match self
            .storage
            .add_user_experience(&award.user_id, award.delta, award.updated_time)
        {
            Ok(_settlement) => {
                let to_persist = {
                    let mut sessions = self.sessions.lock();
                    let Some(record) = sessions.get_mut(&award.session_id) else {
                        return;
                    };
                    if record.pending_awarded_user_round != award.user_round {
                        return;
                    }
                    record.updated_time = record.updated_time.max(award.updated_time);
                    record.pending_awarded_user_round = 0;
                    record.last_awarded_user_round = award.user_round;
                    record.dirty = true;
                    self.maybe_persist_record(record, award.updated_time, true)
                };
                if let Some(record) = to_persist {
                    self.save_record(record);
                }
            }
            Err(err) => {
                let to_persist = {
                    let mut sessions = self.sessions.lock();
                    let Some(record) = sessions.get_mut(&award.session_id) else {
                        warn!(
                            "settle user experience failed after session disappeared: session_id={}, user_id={}, round={}, delta={}, error={err}",
                            award.session_id, award.user_id, award.user_round, award.delta
                        );
                        return;
                    };
                    if record.pending_awarded_user_round == award.user_round {
                        record.updated_time = record.updated_time.max(award.updated_time);
                        record.pending_awarded_user_round = 0;
                        record.dirty = true;
                    }
                    self.maybe_persist_record(record, award.updated_time, true)
                };
                if let Some(record) = to_persist {
                    self.save_record(record);
                }
                warn!(
                    "settle user experience failed: session_id={}, user_id={}, round={}, delta={}, error={err}",
                    award.session_id, award.user_id, award.user_round, award.delta
                );
            }
        }
    }

    pub fn mark_finished(&self, session_id: &str) {
        self.mark_status(session_id, Self::STATUS_FINISHED, None);
    }

    pub fn mark_question_panel(&self, session_id: &str) {
        self.mark_status(
            session_id,
            Self::STATUS_WAITING,
            Some(&i18n::t("monitor.summary.question_panel")),
        );
    }

    pub fn mark_approval_pending(&self, session_id: &str, summary: Option<&str>) {
        self.mark_status(session_id, Self::STATUS_WAITING, summary);
    }

    pub fn mark_queued(&self, session_id: &str, summary: Option<&str>) {
        self.mark_status(session_id, Self::STATUS_QUEUED, summary);
    }

    pub fn mark_running(&self, session_id: &str, summary: Option<&str>) {
        self.mark_status(session_id, Self::STATUS_RUNNING, summary);
    }

    pub fn mark_error(&self, session_id: &str, message: &str) {
        self.mark_status(session_id, Self::STATUS_ERROR, Some(message));
    }

    pub fn mark_cancelled(&self, session_id: &str) {
        self.mark_cancelled_with_source(session_id, "runtime_cancel");
    }

    pub fn mark_cancelled_with_source(&self, session_id: &str, source: &str) {
        let normalized_source = source.trim();
        self.run_guarded(
            "monitor.mark_cancelled_with_source",
            || (),
            || {
                let now = now_ts();
                let to_persist = {
                    let mut sessions = self.sessions.lock();
                    let Some(record) = sessions.get_mut(session_id) else {
                        return;
                    };
                    // 终态记录不再改写为 cancelled：停止晚于完成/失败到达时，结清结果优先
                    // （对应 runtime.rs:858-863 尾部补写的适用前提）。
                    if record.status == Self::STATUS_FINISHED || record.status == Self::STATUS_ERROR
                    {
                        return;
                    }
                    if record.cancel_source.is_none() && !normalized_source.is_empty() {
                        record.cancel_source = Some(normalized_source.to_string());
                    }
                    let cancel_source = record.cancel_source.clone();
                    record.cancel_requested = true;
                    record.set_status_at(Self::STATUS_CANCELLED, now);
                    record.stage = "cancelled".to_string();
                    record.summary = i18n::t("monitor.summary.cancelled");
                    record.updated_time = now;
                    record.ended_time = Some(now);
                    let summary = record.summary.clone();
                    self.append_event(
                        record,
                        Self::STATUS_CANCELLED,
                        &json!({
                            "summary": summary,
                            "cancel_source": cancel_source,
                        }),
                        now,
                    );
                    record.dirty = true;
                    self.maybe_persist_record(record, now, true)
                };
                if let Some(record) = to_persist {
                    self.save_record(record);
                }
            },
        );
    }

    pub fn cancel_with_source(&self, session_id: &str, source: &str) -> bool {
        self.run_guarded(
            "monitor.cancel",
            || false,
            || {
                let to_persist = {
                    let mut sessions = self.sessions.lock();
                    // Serialize cancellation with child admission, even before monitor registration.
                    let children_cancelled = self.child_runs.cancel_tree(session_id) > 0;
                    self.run_signals.notify(session_id);
                    let Some(record) = sessions.get_mut(session_id) else {
                        return children_cancelled;
                    };
                    if record.status != Self::STATUS_RUNNING
                        && record.status != Self::STATUS_CANCELLING
                        && record.status != Self::STATUS_QUEUED
                        && record.status != Self::STATUS_WAITING
                    {
                        return children_cancelled;
                    }
                    let normalized_source = source.trim();
                    record.cancel_requested = true;
                    record.cancel_source = if normalized_source.is_empty() {
                        None
                    } else {
                        Some(normalized_source.to_string())
                    };
                    let now = now_ts();
                    record.set_status_at(Self::STATUS_CANCELLING, now);
                    record.updated_time = now;
                    let updated_time = record.updated_time;
                    let cancel_source = record.cancel_source.clone();
                    self.append_event(
                        record,
                        "cancel",
                        &json!({
                            "summary": i18n::t("monitor.summary.cancel_requested"),
                            "cancel_source": cancel_source,
                        }),
                        updated_time,
                    );
                    record.dirty = true;
                    self.maybe_persist_record(record, updated_time, true)
                };
                if let Some(record) = to_persist {
                    self.save_record(record);
                }
                true
            },
        )
    }

    pub(crate) fn register_child_run(
        &self,
        session_id: &str,
        parent: &str,
    ) -> anyhow::Result<crate::services::runtime::thread::child_runs::ChildRunGuard> {
        // Keep durable ancestry when a sibling dispatches work or ancestors are unloaded.
        // Database reads stay outside the monitor lock.
        let parent_user = self
            .sessions
            .lock()
            .get(parent)
            .map(|record| record.user_id.clone());
        let durable_ancestors = if let Some(user) = parent_user.as_deref() {
            if self.storage.get_chat_session(user, session_id)?.is_some() {
                crate::services::subagents::tree::ancestors(
                    self.storage.as_ref(),
                    user,
                    session_id,
                )?
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };
        let sessions = self.sessions.lock();
        if std::iter::once(parent)
            .chain(durable_ancestors.iter().map(String::as_str))
            .any(|ancestor| {
                sessions
                    .get(ancestor)
                    .is_some_and(|record| record.cancel_requested)
            })
        {
            anyhow::bail!("parent run was interrupted");
        }
        self.child_runs
            .register_with_ancestors(session_id, parent, &durable_ancestors)
    }

    /// 仍有子运行在执行的线程集合（线程状态与目录投影使用）。
    pub fn running_child_run_parents(&self) -> std::collections::HashSet<String> {
        self.child_runs.running_parents()
    }

    /// 该线程是否还有执行中的子运行（含更深层后代）。
    pub fn has_running_child_runs(&self, session_id: &str) -> bool {
        self.child_runs.has_running_descendant(session_id)
    }

    /// 该线程自身或其下任意一层仍在执行的子运行数量（状态栏指示使用）。
    pub fn running_child_run_count(&self, session_id: &str) -> usize {
        self.child_runs.running_descendant_count(session_id)
    }

    pub fn cancel(&self, session_id: &str) -> bool {
        self.cancel_with_source(session_id, "monitor_cancel")
    }

    pub(crate) fn child_run_token(
        &self,
        session_id: &str,
    ) -> Option<tokio_util::sync::CancellationToken> {
        self.child_runs.token(session_id)
    }

    pub fn delete_session(&self, session_id: &str) -> bool {
        self.run_guarded(
            "monitor.delete_session",
            || false,
            || {
                let mut sessions = self.sessions.lock();
                if let Some(record) = sessions.get(session_id) {
                    if record.status == Self::STATUS_RUNNING
                        || record.status == Self::STATUS_CANCELLING
                        || record.status == Self::STATUS_QUEUED
                        || record.status == Self::STATUS_WAITING
                    {
                        return false;
                    }
                } else {
                    return false;
                }
                sessions.remove(session_id);
                let _ = self.storage.delete_monitor_record(session_id);
                true
            },
        )
    }

    pub fn purge_session(&self, session_id: &str) -> bool {
        self.run_guarded(
            "monitor.purge_session",
            || false,
            || {
                let cleaned = session_id.trim();
                if cleaned.is_empty() {
                    return false;
                }
                let mut force_cancel = false;
                {
                    let sessions = self.sessions.lock();
                    if let Some(record) = sessions.get(cleaned) {
                        if record.status == Self::STATUS_RUNNING
                            || record.status == Self::STATUS_CANCELLING
                            || record.status == Self::STATUS_QUEUED
                            || record.status == Self::STATUS_WAITING
                        {
                            force_cancel = true;
                        }
                    }
                }
                if !force_cancel {
                    if let Ok(Some(record)) = self.storage.get_monitor_record(cleaned) {
                        let status = record.get("status").and_then(Value::as_str).unwrap_or("");
                        if status == Self::STATUS_RUNNING
                            || status == Self::STATUS_CANCELLING
                            || status == Self::STATUS_QUEUED
                            || status == Self::STATUS_WAITING
                        {
                            force_cancel = true;
                        }
                    }
                }
                let mut sessions = self.sessions.lock();
                let existed = sessions.remove(cleaned).is_some();
                drop(sessions);
                if force_cancel {
                    let mut forced = self.forced_cancelled.lock();
                    forced.insert(cleaned.to_string());
                }
                let deleted = self.storage.delete_monitor_record(cleaned).is_ok();
                existed || deleted
            },
        )
    }

    /// Remove only the in-process projection. Durable monitor history is kept
    /// until an administrator explicitly deletes it.
    pub fn forget_session(&self, session_id: &str) -> bool {
        self.run_guarded(
            "monitor.forget_session",
            || false,
            || {
                let cleaned = session_id.trim();
                if cleaned.is_empty() {
                    return false;
                }
                self.sessions.lock().remove(cleaned).is_some()
            },
        )
    }

    pub fn purge_user_sessions(&self, user_id: &str) -> HashMap<String, i64> {
        self.run_guarded(
            "monitor.purge_user_sessions",
            || {
                HashMap::from([
                    ("cancelled".to_string(), 0),
                    ("deleted".to_string(), 0),
                    ("deleted_storage".to_string(), 0),
                ])
            },
            || {
                let cleaned = user_id.trim();
                if cleaned.is_empty() {
                    return HashMap::from([
                        ("cancelled".to_string(), 0),
                        ("deleted".to_string(), 0),
                        ("deleted_storage".to_string(), 0),
                    ]);
                }
                let mut cancelled = 0;
                let mut session_ids = Vec::new();
                let mut forced = Vec::new();
                let mut sessions = self.sessions.lock();
                for (session_id, record) in sessions.iter_mut() {
                    if record.user_id != cleaned {
                        continue;
                    }
                    session_ids.push(session_id.clone());
                    if record.status == Self::STATUS_RUNNING
                        || record.status == Self::STATUS_CANCELLING
                    {
                        record.cancel_requested = true;
                        let now = now_ts();
                        record.set_status_at(Self::STATUS_CANCELLING, now);
                        record.updated_time = now;
                        let updated_time = record.updated_time;
                        self.append_event(
                            record,
                            "cancel",
                            &json!({ "summary": i18n::t("monitor.summary.user_deleted_cancel") }),
                            updated_time,
                        );
                        cancelled += 1;
                        forced.push(session_id.clone());
                    }
                }
                for session_id in &session_ids {
                    sessions.remove(session_id);
                }
                drop(sessions);
                if !forced.is_empty() {
                    let mut forced_guard = self.forced_cancelled.lock();
                    for session_id in forced {
                        forced_guard.insert(session_id);
                    }
                }
                let deleted_storage = self
                    .storage
                    .delete_monitor_records_by_user(cleaned)
                    .unwrap_or(0);
                HashMap::from([
                    ("cancelled".to_string(), cancelled),
                    ("deleted".to_string(), session_ids.len() as i64),
                    ("deleted_storage".to_string(), deleted_storage),
                ])
            },
        )
    }

    pub fn is_cancelled(&self, session_id: &str) -> bool {
        if self.child_runs.is_cancelled(session_id) {
            return true;
        }
        self.run_guarded(
            "monitor.is_cancelled",
            || false,
            || {
                {
                    let forced = self.forced_cancelled.lock();
                    if forced.contains(session_id) {
                        return true;
                    }
                }
                let sessions = self.sessions.lock();
                sessions
                    .get(session_id)
                    .map(|record| record.cancel_requested)
                    .unwrap_or(false)
            },
        )
    }

    /// Diagnostics only: how much session/event state this process keeps without
    /// serialising a single event. `event_bytes_upper_bound` multiplies the live
    /// event count by the per-event projection cap, so it is a ceiling rather
    /// than a measurement.
    pub fn memory_stats(&self) -> Value {
        let sessions = self.sessions.lock();
        let mut by_status: BTreeMap<String, usize> = BTreeMap::new();
        let mut events = 0usize;
        let mut max_events_per_session = 0usize;
        let mut question_bytes = 0usize;
        let mut summary_bytes = 0usize;
        let mut summary_cache_entries = 0usize;
        let mut summary_cache_bytes = 0usize;
        let mut active_sessions = 0usize;
        for record in sessions.values() {
            *by_status.entry(record.status.clone()).or_insert(0) += 1;
            if Self::is_active_status(&record.status) {
                active_sessions += 1;
            }
            events += record.events.len();
            max_events_per_session = max_events_per_session.max(record.events.len());
            question_bytes += record.question.len();
            summary_bytes += record.summary.len();
            if let Some(cache) = record.summary_cache.as_ref() {
                summary_cache_entries += 1;
                summary_cache_bytes += serde_json::to_vec(&cache.value)
                    .map(|bytes| bytes.len())
                    .unwrap_or(0);
            }
        }
        json!({
            "sessions": sessions.len(),
            "active_sessions": active_sessions,
            "sessions_by_status": by_status,
            "events": events,
            "max_events_per_session": max_events_per_session,
            "event_limit_per_session": MONITOR_SESSION_EVENT_LIMIT,
            "event_bytes_upper_bound": events.saturating_mul(event_projection::MAX_EVENT_BYTES),
            "event_projection_max_bytes": event_projection::MAX_EVENT_BYTES,
            "question_bytes": question_bytes,
            "summary_bytes": summary_bytes,
            "summary_cache_entries": summary_cache_entries,
            "summary_cache_bytes": summary_cache_bytes,
            "history_ready": self.history_ready.load(Ordering::SeqCst),
        })
    }

    /// Admin-only memory release: terminal sessions keep their listing fields
    /// but no longer hold event or projection payloads. Active sessions are not
    /// touched because their events feed the live view.
    pub fn release_memory_caches(&self) -> Value {
        let mut sessions = self.sessions.lock();
        let mut terminal_sessions = 0usize;
        let mut cleared_events = 0usize;
        let mut cleared_summary_caches = 0usize;
        for record in sessions.values_mut() {
            if Self::is_active_status(&record.status) {
                continue;
            }
            terminal_sessions += 1;
            cleared_events += record.events.len();
            record.events = VecDeque::new();
            if record.summary_cache.take().is_some() {
                cleared_summary_caches += 1;
            }
        }
        json!({
            "terminal_sessions": terminal_sessions,
            "cleared_events": cleared_events,
            "cleared_summary_caches": cleared_summary_caches,
        })
    }

    pub fn list_sessions(&self, active_only: bool) -> Vec<Value> {
        self.run_guarded("monitor.list_sessions", Vec::new, || {
            let mut sessions = self.sessions.lock();
            sessions
                .values_mut()
                .filter(|record| !active_only || Self::is_active_status(&record.status))
                .map(SessionRecord::to_summary_cached)
                .collect()
        })
    }

    /// Admin monitor projection: active means executing work only
    /// (running/cancelling); waiting and queued remain separate statuses.
    /// Optional time bounds use the same timestamp rule as the admin overview
    /// (updated_time, falling back to start_time).
    pub fn list_admin_sessions(
        &self,
        active_only: bool,
        since_time: Option<f64>,
        until_time: Option<f64>,
    ) -> Vec<Value> {
        self.run_guarded("monitor.list_admin_sessions", Vec::new, || {
            let mut sessions = self.sessions.lock();
            sessions
                .values_mut()
                .filter(|record| {
                    if active_only
                        && !matches!(
                            record.status.as_str(),
                            Self::STATUS_RUNNING | Self::STATUS_CANCELLING
                        )
                    {
                        return false;
                    }
                    if since_time.is_none() && until_time.is_none() {
                        return true;
                    }
                    let mut timestamp = record.updated_time;
                    if timestamp <= 0.0 {
                        timestamp = record.start_time;
                    }
                    if timestamp <= 0.0 {
                        return false;
                    }
                    since_time.is_none_or(|start| timestamp >= start)
                        && until_time.is_none_or(|end| timestamp <= end)
                })
                .map(SessionRecord::to_summary_cached)
                .collect()
        })
    }

    /// How many sessions `list_sessions(true)` would return, without building a
    /// single summary. The tunnel calls this on its 2 s shadow tick and on every
    /// presence frame, so it must not pay for per-session JSON and LLM speed
    /// recomputation just to read a count.
    pub fn count_active_sessions(&self) -> usize {
        self.run_guarded(
            "monitor.count_active_sessions",
            || 0usize,
            || {
                let sessions = self.sessions.lock();
                sessions
                    .values()
                    .filter(|record| Self::is_active_status(&record.status))
                    .count()
            },
        )
    }

    fn is_active_status(status: &str) -> bool {
        status == Self::STATUS_RUNNING
            || status == Self::STATUS_CANCELLING
            || status == Self::STATUS_WAITING
            || status == Self::STATUS_QUEUED
    }

    pub fn load_records_by_user(
        &self,
        user_id: &str,
        statuses: Option<&[&str]>,
        since_time: Option<f64>,
        limit: i64,
    ) -> Vec<Value> {
        let cleaned = user_id.trim().to_string();
        if cleaned.is_empty() || limit <= 0 {
            return Vec::new();
        }
        self.run_guarded("monitor.load_records_by_user", Vec::new, || {
            self.storage
                .load_monitor_records_by_user(&cleaned, statuses, since_time, limit)
                .unwrap_or_default()
        })
    }

    /// 嵌入式进程重启后的显示收敛：上一进程已结束，但把它当时的
    /// running/cancelling/queued 写进了持久缓存。若不修正，目录和重新打开的
    /// 线程会永久显示为“运行中”。调用方须先确认该会话没有被其它存活的本地
    /// 客户端持有；这里只改诊断缓存，不触碰会话锁、任务或线程日志。
    pub fn settle_restarted_session(&self, session_id: &str) -> bool {
        let cleaned = session_id.trim().to_string();
        if cleaned.is_empty() {
            return false;
        }
        self.run_guarded(
            "monitor.settle_restarted_session",
            || false,
            || {
                if self.sessions.lock().contains_key(&cleaned) {
                    // 本进程内有同一会话的活动记录时不覆盖。
                    return false;
                }
                let Some(mut record) = self.hydrate_session_record_for_register(&cleaned) else {
                    return false;
                };
                if !matches!(
                    record.status.as_str(),
                    Self::STATUS_RUNNING
                        | Self::STATUS_CANCELLING
                        | Self::STATUS_QUEUED
                        // 上一个进程停在问询/审批上的线程同样没有执行器：
                        // 不收敛就会一直显示「等待回答」并挡住归档。
                        | Self::STATUS_WAITING
                ) {
                    return false;
                }
                record.set_status_at(Self::STATUS_CANCELLED, record.updated_time);
                record.stage = Self::STATUS_CANCELLED.to_string();
                record.summary = i18n::t("monitor.summary.restarted");
                record.cancel_requested = false;
                record.cancel_source = None;
                record.ended_time = Some(record.updated_time);
                record.dirty = false;
                let payload = self.build_persisted_record_payload(&record);
                if let Err(error) = self.storage.upsert_monitor_record(&payload) {
                    warn!("monitor restart settle failed for session {cleaned}: {error}");
                    return false;
                }
                true
            },
        )
    }

    /// 无执行器残留诊断行的强制收敛入口。与 `settle_restarted_session`
    /// 不同，内存里已有该会话时也把状态落为 cancelled；仅供进程启动清扫和
    /// 管理端终止兜底使用，调用方须先确认没有存活会话锁或执行器。
    pub fn force_settle_session(&self, session_id: &str) -> bool {
        let cleaned = session_id.trim().to_string();
        if cleaned.is_empty() {
            return false;
        }
        self.run_guarded(
            "monitor.force_settle_session",
            || false,
            || {
                let now = now_ts();
                let mut sessions = self.sessions.lock();
                if !sessions.contains_key(&cleaned) {
                    let Some(record) = self.hydrate_session_record_for_register(&cleaned) else {
                        return false;
                    };
                    sessions.insert(cleaned.clone(), record);
                }
                let Some(record) = sessions.get_mut(&cleaned) else {
                    return false;
                };
                if matches!(
                    record.status.as_str(),
                    Self::STATUS_FINISHED | Self::STATUS_ERROR | Self::STATUS_CANCELLED
                ) {
                    return false;
                }
                let summary = i18n::t("monitor.summary.restarted");
                record.set_status_at(Self::STATUS_CANCELLED, now);
                record.stage = Self::STATUS_CANCELLED.to_string();
                record.summary = summary.clone();
                record.cancel_requested = false;
                record.cancel_source = None;
                record.updated_time = now;
                record.ended_time = Some(now);
                self.append_event(record, "cancelled", &json!({ "summary": summary }), now);
                record.dirty = true;
                if let Some(payload) = self.maybe_persist_record(record, now, true) {
                    self.save_record(payload);
                }
                true
            },
        )
    }

    pub fn sum_consumed_tokens_by_user(&self, user_id: &str) -> i64 {
        let cleaned = user_id.trim().to_string();
        if cleaned.is_empty() {
            return 0;
        }
        self.run_guarded(
            "monitor.sum_consumed_tokens_by_user",
            || 0,
            || {
                self.storage
                    .sum_monitor_consumed_tokens_by_user(&cleaned)
                    .unwrap_or(0)
                    .max(0)
            },
        )
    }

    /// Return bounded per-session usage summaries without exposing monitor event payloads.
    /// Hot records are read from memory; cold records fall back to the indexed monitor store.
    /// Compact per-session state for directory views. One lock pass over the
    /// live cache, one bounded storage read for the rest; never carries the
    /// event tail, so a page of threads costs no large object copies.
    pub fn session_usage_summaries(
        &self,
        session_ids: &[String],
    ) -> HashMap<String, SessionUsageSummary> {
        let ids = session_ids
            .iter()
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
            .collect::<Vec<_>>();
        if ids.is_empty() {
            return HashMap::new();
        }
        let mut output = HashMap::with_capacity(ids.len());
        let mut missing = Vec::new();
        {
            let sessions = self.sessions.lock();
            for session_id in &ids {
                match sessions.get(*session_id) {
                    Some(record) => {
                        output.insert((*session_id).to_string(), SessionUsageSummary::from(record));
                    }
                    None => missing.push((*session_id).to_string()),
                }
            }
        }
        let missing_records = self
            .storage
            .load_monitor_records_by_session_ids(&missing)
            .unwrap_or_default();
        for payload in missing_records {
            let Some(session_id) = payload
                .get("session_id")
                .and_then(Value::as_str)
                .map(str::to_string)
            else {
                continue;
            };
            // Reuse the canonical storage hydration path so legacy records also
            // backfill usage from their persisted events.
            if let Some(record) = SessionRecord::from_storage(&payload) {
                output.insert(session_id, SessionUsageSummary::from(&record));
            }
        }
        output
    }

    pub fn get_detail(&self, session_id: &str) -> Option<Value> {
        self.get_detail_page(session_id, 0, usize::MAX)
    }

    /// Serialize only one compact page so a long session cannot stall the admin UI.
    pub fn get_detail_page(&self, session_id: &str, offset: usize, limit: usize) -> Option<Value> {
        self.run_guarded(
            "monitor.get_detail_page",
            || None,
            || {
                let active_detail = {
                    let sessions = self.sessions.lock();
                    sessions
                        .get(session_id)
                        .map(|record| Self::build_detail_page(record, offset, limit))
                };
                if let Some(detail) = active_detail {
                    return Some(detail);
                }
                let record = self
                    .storage
                    .get_monitor_record(session_id)
                    .ok()
                    .flatten()
                    .and_then(|payload| SessionRecord::from_storage(&payload))?;
                Some(Self::build_detail_page(&record, offset, limit))
            },
        )
    }

    fn build_detail_page(record: &SessionRecord, offset: usize, limit: usize) -> Value {
        let event_total = record.events.len();
        let events = record
            .events
            .iter()
            .skip(offset)
            .take(limit)
            .map(|event| event.to_dict())
            .collect::<Vec<_>>();
        let events_has_more = offset.saturating_add(events.len()) < event_total;
        let session = record.to_summary();
        json!({
            "session": session,
            "events": events,
            "event_offset": offset,
            "event_limit": limit.min(event_total),
            "event_total": event_total,
            "events_has_more": events_has_more,
        })
    }

    /// Cheap in-memory status probe for scheduler decisions. It never hydrates
    /// from storage: a status that is not loaded here cannot arbitrate a queue.
    pub fn session_status(&self, session_id: &str) -> Option<String> {
        let cleaned = session_id.trim();
        if cleaned.is_empty() {
            return None;
        }
        self.sessions
            .lock()
            .get(cleaned)
            .map(|record| record.status.clone())
    }

    /// Whether this process has a live monitor record for the session. Queue
    /// admission uses this to decide between updating an existing record and
    /// registering a brand-new thread before publishing its wait position.
    pub fn contains_session(&self, session_id: &str) -> bool {
        let cleaned = session_id.trim();
        !cleaned.is_empty() && self.sessions.lock().contains_key(cleaned)
    }

    pub fn get_record(&self, session_id: &str) -> Option<Value> {
        self.run_guarded(
            "monitor.get_record",
            || None,
            || {
                let cleaned = session_id.trim();
                if cleaned.is_empty() {
                    return None;
                }
                if let Some(record) = self.sessions.lock().get(cleaned) {
                    return Some(record.to_storage());
                }
                self.storage
                    .get_monitor_record(cleaned)
                    .ok()
                    .flatten()
                    .and_then(|payload| SessionRecord::from_storage(&payload))
                    .map(|record| record.to_storage())
            },
        )
    }

    pub fn get_recent_events(&self, session_id: &str, limit: usize) -> Vec<Value> {
        let sessions = self.sessions.lock();
        let Some(record) = sessions.get(session_id.trim()) else {
            return Vec::new();
        };
        record.events.iter().skip(record.events.len().saturating_sub(limit.min(64)))
            .map(|event| json!({"event_id":event.event_id,"timestamp":event.timestamp,"type":event.event_type,"data":event.data})).collect()
    }

    pub fn max_model_round_for_user_round(&self, session_id: &str, user_round: i64) -> i64 {
        if let Some(round) = self
            .sessions
            .lock()
            .get(session_id)
            .and_then(|record| record.model_round_high_water.get(&user_round))
            .copied()
        {
            return round;
        }
        // Old monitor summaries use the stream-event round index and one aggregate query.
        self.storage
            .max_session_model_round(session_id, user_round)
            .unwrap_or(0)
    }

    /// Navigation counters without cloning or decoding diagnostic events.
    pub fn get_session_stats(
        &self,
        session_id: &str,
    ) -> Option<crate::storage::MonitorSessionStats> {
        let sessions = self.sessions.lock();
        if let Some(record) = sessions.get(session_id.trim()) {
            return Some(crate::storage::MonitorSessionStats {
                status: record.status.clone(),
                consumed_tokens: record.consumed_tokens.max(0),
                tool_calls: record.tool_calls.max(0),
                model_request_count: record.model_request_count.unwrap_or(0).max(0),
                ended_at: record.ended_time,
            });
        }
        drop(sessions);
        if let Ok(Some(stats)) = self.storage.get_monitor_session_stats(session_id.trim()) {
            return Some(stats);
        }
        // Only old rows lack the small projection. Decode one old record when
        // it is actually opened; current records never deserialize events.
        self.storage
            .get_monitor_record(session_id.trim())
            .ok()
            .flatten()
            .and_then(|payload| SessionRecord::from_storage(&payload))
            .map(|record| crate::storage::MonitorSessionStats {
                status: record.status,
                consumed_tokens: record.consumed_tokens.max(0),
                tool_calls: record.tool_calls.max(0),
                model_request_count: record.model_request_count.unwrap_or(0).max(0),
                ended_at: record.ended_time,
            })
    }

    /// Return bounded metrics shared by user and admin log views.
    /// Keep trace IDs and raw event payloads out of this projection.
    pub fn get_log_overview(&self, session_id: &str) -> Option<Value> {
        self.run_guarded(
            "monitor.get_log_overview",
            || None,
            || {
                let sessions = self.sessions.lock();
                if let Some(record) = sessions.get(session_id.trim()) {
                    return Some(Self::build_log_overview(record));
                }
                drop(sessions);
                let record = self
                    .storage
                    .get_monitor_record(session_id.trim())
                    .ok()
                    .flatten()
                    .and_then(|payload| SessionRecord::from_storage(&payload))?;
                Some(Self::build_log_overview(&record))
            },
        )
    }

    fn build_log_overview(record: &SessionRecord) -> Value {
        // Keep the user-facing projection deliberately small.  The monitor summary
        // also contains trace/user/admin fields that are useful to operators but must
        // never be copied into a regular user's session response.
        let speed = record.speed_summary_for_display();
        let mut overview = serde_json::Map::new();
        overview.insert("session_id".to_string(), json!(record.session_id.clone()));
        overview.insert("agent_id".to_string(), json!(record.agent_id.clone()));
        overview.insert("status".to_string(), json!(record.status.clone()));
        overview.insert(
            "elapsed_s".to_string(),
            json!(record.elapsed_s().map(round2)),
        );
        overview.insert("user_rounds".to_string(), json!(record.user_rounds.max(0)));
        overview.insert("tool_calls".to_string(), json!(record.tool_calls.max(0)));
        overview.insert("model_cost".to_string(), record.model_cost.view());
        overview.insert(
            "model_request_count".to_string(),
            json!(record.model_request_count.unwrap_or(0).max(0)),
        );
        // Legacy alias mirroring the monitor summary shape.
        overview.insert(
            "quota_used".to_string(),
            json!(record.model_request_count.unwrap_or(0).max(0)),
        );
        overview.insert(
            "consumed_tokens".to_string(),
            json!(record.consumed_tokens.max(0)),
        );
        overview.insert("event_total".to_string(), json!(record.events.len()));
        overview.insert("ttft_ms".to_string(), json!(speed.ttft_ms));
        overview.insert(
            "prefill_speed_tps".to_string(),
            json!(speed.prefill_speed_tps),
        );
        overview.insert(
            "prefill_speed_lower_bound".to_string(),
            json!(speed.prefill_speed_lower_bound),
        );
        overview.insert(
            "decode_speed_tps".to_string(),
            json!(speed.decode_speed_tps),
        );
        Value::Object(overview)
    }

    pub fn list_records(&self) -> Vec<Value> {
        self.run_guarded("monitor.list_records", Vec::new, || {
            let mut map = HashMap::new();
            if let Ok(records) = self.storage.load_monitor_records() {
                for record in records {
                    if let Some(session_id) = record.get("session_id").and_then(Value::as_str) {
                        map.insert(session_id.to_string(), record);
                    }
                }
            }
            let sessions = self.sessions.lock();
            for (session_id, record) in sessions.iter() {
                map.insert(session_id.clone(), record.to_storage());
            }
            map.into_values().collect()
        })
    }

    pub fn delete_logs_by_time_range(
        &self,
        start_time: f64,
        end_time: f64,
    ) -> Result<HashMap<String, i64>, String> {
        self.run_guarded(
            "monitor.delete_logs_by_time_range",
            || Err("monitor log cleanup failed".to_string()),
            || {
                let start = start_time.min(end_time);
                let end = start_time.max(end_time);
                if !start.is_finite() || !end.is_finite() || start < 0.0 || end <= start {
                    return Err("invalid log cleanup time range".to_string());
                }
                let deleted = self
                    .storage
                    .delete_logs_by_time_range(start, end)
                    .map_err(|err| err.to_string())?;
                {
                    let mut log_cache = self.log_usage_cache.lock();
                    *log_cache = LogUsageCache::default();
                }
                {
                    let mut snapshot_cache = self.system_snapshot_cache.lock();
                    *snapshot_cache = None;
                }
                {
                    let mut sessions = self.sessions.lock();
                    sessions.retain(|_, record| {
                        let in_range = record.updated_time >= start && record.updated_time <= end;
                        let active = record.status == Self::STATUS_RUNNING
                            || record.status == Self::STATUS_CANCELLING
                            || record.status == Self::STATUS_QUEUED
                            || record.status == Self::STATUS_WAITING;
                        !in_range || active
                    });
                }
                Ok(deleted)
            },
        )
    }

    pub fn get_system_metrics(self: &Arc<Self>) -> SystemSnapshot {
        self.run_guarded(
            "monitor.get_system_metrics",
            || self.fallback_system_snapshot(),
            || {
                let now = now_ts();
                {
                    let cache = self.system_snapshot_cache.lock();
                    if let Some((snapshot, ts)) = cache.as_ref() {
                        if now - *ts < self.system_snapshot_ttl_s {
                            return snapshot.clone();
                        }
                    }
                }
                let previous = self.fallback_system_snapshot();
                if self.system_snapshot_refreshing.swap(true, Ordering::SeqCst) {
                    return previous;
                }
                let monitor = Arc::clone(self);
                thread::spawn(move || {
                    monitor.run_guarded(
                        "monitor.refresh_system_snapshot",
                        || (),
                        || {
                            let snapshot = monitor.collect_system_snapshot();
                            let sampled_at = now_ts();
                            *monitor.system_snapshot_cache.lock() = Some((snapshot, sampled_at));
                        },
                    );
                    monitor
                        .system_snapshot_refreshing
                        .store(false, Ordering::SeqCst);
                });
                previous
            },
        )
    }

    fn resolve_log_usage(&self, now: f64) -> LogUsage {
        {
            let cache = self.log_usage_cache.lock();
            if cache.updated_ts > 0.0 && now - cache.updated_ts < self.log_usage_ttl_s {
                return cache.value;
            }
        }
        let value = self.calc_log_usage();
        let mut cache = self.log_usage_cache.lock();
        cache.value = value;
        cache.updated_ts = now;
        value
    }

    fn resolve_workspace_usage(&self, now: f64) -> u64 {
        {
            let cache = self.workspace_usage_cache.lock();
            if cache.updated_ts > 0.0 && now - cache.updated_ts < self.workspace_usage_ttl_s {
                return cache.value;
            }
        }
        let value = self.calc_workspace_usage_incremental(now);
        let mut cache = self.workspace_usage_cache.lock();
        cache.value = value;
        cache.updated_ts = now;
        value
    }

    fn calc_log_usage(&self) -> LogUsage {
        match self.storage.get_log_usage() {
            Ok(value) => value,
            Err(error) => {
                warn!("monitor log usage query failed: {error}");
                LogUsage::default()
            }
        }
    }

    fn calc_workspace_usage_incremental(&self, now: f64) -> u64 {
        let user_dirs = self.collect_workspace_user_dirs();
        let mut scan_state = self.workspace_usage_scan_state.lock();
        if !scan_state.initialized {
            // Keep cold-start monitor requests responsive by avoiding a full recursive scan here.
            // We bootstrap with a bounded incremental pass and fill the rest across later polls.
            update_workspace_usage_state_incremental(
                &mut scan_state,
                &user_dirs,
                self.workspace_usage_scan_batch_users,
            );
            scan_state.initialized = true;
            scan_state.last_full_scan_ts = now;
            return workspace_usage_total(scan_state.per_user.values().copied());
        }
        if now - scan_state.last_full_scan_ts >= self.workspace_usage_full_scan_interval_s {
            // Restart the incremental cycle instead of forcing a synchronous full rebuild on the
            // request path. This keeps the admin monitor responsive even when workspaces grow.
            scan_state.cursor = 0;
            scan_state.last_full_scan_ts = now;
        }
        update_workspace_usage_state_incremental(
            &mut scan_state,
            &user_dirs,
            self.workspace_usage_scan_batch_users,
        );
        workspace_usage_total(scan_state.per_user.values().copied())
    }

    fn collect_workspace_user_dirs(&self) -> Vec<(String, PathBuf)> {
        let entries = match fs::read_dir(&self.workspace_root) {
            Ok(entries) => entries,
            Err(_) => return Vec::new(),
        };
        let mut dirs = Vec::new();
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if !file_type.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().trim().to_string();
            if !is_workspace_usage_dir_name(&name) {
                continue;
            }
            dirs.push((name, entry.path()));
        }
        dirs.sort_by(|left, right| left.0.cmp(&right.0));
        dirs
    }

    fn collect_system_snapshot(&self) -> SystemSnapshot {
        let mut system = self.system.lock();
        let mut disks = self.disks.lock();
        let host = collect_host_metrics(&mut system, &mut disks, &self.workspace_root);
        drop(disks);
        drop(system);

        let now = now_ts();
        let log_usage = self.resolve_log_usage(now);
        let workspace_used = self.resolve_workspace_usage(now);
        let uptime_s = {
            let start = *self.app_start_ts.lock();
            (now - start).max(0.0) as u64
        };
        SystemSnapshot {
            cpu_percent: host.cpu_percent,
            memory_total: host.memory_total,
            memory_used: host.memory_used,
            memory_available: host.memory_available,
            process_rss: host.process_rss,
            process_cpu_percent: host.process_cpu_percent,
            cgroup: crate::core::memory::cgroup_memory(),
            load_avg_1: host.load_avg_1,
            load_avg_5: host.load_avg_5,
            load_avg_15: host.load_avg_15,
            disk_total: host.disk_total,
            disk_used: host.disk_used,
            disk_free: host.disk_free,
            disk_percent: host.disk_percent,
            log_used: log_usage.total(),
            log_thread_used: log_usage.thread_bytes,
            log_diag_used: log_usage.diagnostic_bytes,
            workspace_used,
            uptime_s,
        }
    }

    pub fn get_service_metrics(
        &self,
        recent_window_s: Option<f64>,
        current_ts: Option<f64>,
    ) -> Value {
        self.run_guarded(
            "monitor.get_service_metrics",
            || self.fallback_service_metrics(),
            || {
                let now = current_ts.unwrap_or_else(now_ts);
                let window = recent_window_s.unwrap_or(3600.0).max(1.0);
                let window_start = now - window;
                let sessions = self.sessions.lock();
                let mut total_sessions = 0;
                let mut active_sessions = 0;
                let mut queued_sessions = 0;
                let mut waiting_sessions = 0;
                let mut finished_sessions = 0;
                let mut error_sessions = 0;
                let mut cancelled_sessions = 0;
                let mut consumed_tokens_total: i64 = 0;
                let mut elapsed_total = 0.0;
                let mut elapsed_count = 0.0;
                let mut prefill_tokens_total = 0.0;
                let mut prefill_duration_total = 0.0;
                let mut decode_tokens_total = 0.0;
                let mut decode_duration_total = 0.0;
                for record in sessions.values() {
                    let mut record_ts = record.updated_time;
                    if record_ts <= 0.0 {
                        record_ts = record.start_time;
                    }
                    if record_ts < window_start || record_ts > now {
                        continue;
                    }
                    total_sessions += 1;
                    consumed_tokens_total =
                        consumed_tokens_total.saturating_add(record.consumed_tokens.max(0));
                    if let Some(totals) = record.speed_totals_for_average() {
                        prefill_tokens_total += totals.prefill_tokens.max(0) as f64;
                        prefill_duration_total += totals.prefill_duration_s;
                        decode_tokens_total += totals.decode_tokens.max(0) as f64;
                        decode_duration_total += totals.decode_duration_s;
                    }
                    if record.status == Self::STATUS_RUNNING
                        || record.status == Self::STATUS_CANCELLING
                    {
                        active_sessions += 1;
                        continue;
                    }
                    if record.status == Self::STATUS_WAITING {
                        // A question/approval panel is an interactive pause,
                        // not a capacity wait. Counting it as queued made the
                        // admin overview report waiting threads as queued.
                        waiting_sessions += 1;
                        continue;
                    }
                    if record.status == Self::STATUS_QUEUED {
                        queued_sessions += 1;
                        continue;
                    }
                    let is_terminal = if record.status == Self::STATUS_FINISHED {
                        finished_sessions += 1;
                        true
                    } else if record.status == Self::STATUS_ERROR {
                        error_sessions += 1;
                        true
                    } else if record.status == Self::STATUS_CANCELLED {
                        cancelled_sessions += 1;
                        true
                    } else {
                        false
                    };
                    if !is_terminal {
                        continue;
                    }
                    let end_ts = record.ended_time.unwrap_or(record.updated_time);
                    if let Some(elapsed) = record.elapsed_s_at(end_ts) {
                        elapsed_total += elapsed;
                        elapsed_count += 1.0;
                    }
                }
                let history_sessions = finished_sessions + error_sessions + cancelled_sessions;
                let avg_elapsed = if elapsed_count > 0.0 {
                    round2(elapsed_total / elapsed_count)
                } else {
                    0.0
                };
                let avg_prefill_speed =
                    if prefill_tokens_total > 0.0 && prefill_duration_total > 0.0 {
                        Some(prefill_tokens_total / prefill_duration_total)
                    } else {
                        None
                    };
                let avg_decode_speed = if decode_tokens_total > 0.0 && decode_duration_total > 0.0 {
                    Some(decode_tokens_total / decode_duration_total)
                } else {
                    None
                };
                let avg_consumed_tokens = (total_sessions > 0)
                    .then(|| round2(consumed_tokens_total as f64 / total_sessions as f64));
                json!({
                    "active_sessions": active_sessions,
                    "queued_sessions": queued_sessions,
                    "waiting_sessions": waiting_sessions,
                    "history_sessions": history_sessions,
                    "finished_sessions": finished_sessions,
                    "error_sessions": error_sessions,
                    "cancelled_sessions": cancelled_sessions,
                    "total_sessions": total_sessions,
                    "avg_consumed_tokens": avg_consumed_tokens,
                    "avg_elapsed_s": avg_elapsed,
                    "avg_prefill_speed_tps": avg_prefill_speed,
                    "avg_decode_speed_tps": avg_decode_speed,
                })
            },
        )
    }

    pub fn get_sandbox_metrics(&self, since_time: Option<f64>, until_time: Option<f64>) -> Value {
        self.run_guarded(
            "monitor.get_sandbox_metrics",
            || self.fallback_sandbox_metrics(),
            || {
                let mut call_count = 0;
                let mut session_ids = HashSet::new();
                let sessions = self.sessions.lock();
                for record in sessions.values() {
                    for event in &record.events {
                        if event.event_type != "tool_result" {
                            continue;
                        }
                        if !event
                            .data
                            .get("sandbox")
                            .and_then(Value::as_bool)
                            .unwrap_or(false)
                        {
                            continue;
                        }
                        if let Some(since) = since_time {
                            if event.timestamp < since {
                                continue;
                            }
                        }
                        if let Some(until) = until_time {
                            if event.timestamp > until {
                                continue;
                            }
                        }
                        call_count += 1;
                        session_ids.insert(record.session_id.clone());
                    }
                }
                json!({
                    "mode": "sandbox",
                    "network": "bridge",
                    "readonly_rootfs": crate::sandbox::sandbox_readonly_rootfs(),
                    "idle_ttl_s": crate::sandbox::sandbox_idle_ttl_seconds(),
                    "timeout_s": crate::sandbox::sandbox_timeout_seconds(),
                    "endpoint": crate::sandbox::DEFAULT_SANDBOX_ENDPOINT,
                    "resources": {
                        "cpu": crate::sandbox::sandbox_cpu_limit(),
                        "memory_mb": crate::sandbox::sandbox_memory_mb(),
                        "pids": crate::sandbox::sandbox_pids_limit(),
                    },
                    "recent_calls": call_count,
                    "recent_sessions": session_ids.len(),
                })
            },
        )
    }

    fn run_guarded<T, F, G>(&self, label: &'static str, fallback: G, f: F) -> T
    where
        F: FnOnce() -> T,
        G: FnOnce() -> T,
    {
        match panic::catch_unwind(AssertUnwindSafe(f)) {
            Ok(value) => value,
            Err(payload) => {
                let message = format_panic_payload(payload.as_ref());
                error!("monitor panic in {label}: {message}");
                fallback()
            }
        }
    }

    fn fallback_system_snapshot(&self) -> SystemSnapshot {
        if let Some((snapshot, _)) = self.system_snapshot_cache.lock().as_ref() {
            return snapshot.clone();
        }
        SystemSnapshot::default()
    }

    fn fallback_service_metrics(&self) -> Value {
        json!({
            "active_sessions": 0,
            "queued_sessions": 0,
            "waiting_sessions": 0,
            "history_sessions": 0,
            "finished_sessions": 0,
            "error_sessions": 0,
            "cancelled_sessions": 0,
            "total_sessions": 0,
            "avg_consumed_tokens": Value::Null,
            "avg_elapsed_s": 0.0,
            "avg_prefill_speed_tps": Value::Null,
            "avg_decode_speed_tps": Value::Null,
        })
    }

    fn fallback_sandbox_metrics(&self) -> Value {
        json!({
            "mode": "sandbox",
            "network": "bridge",
            "readonly_rootfs": crate::sandbox::sandbox_readonly_rootfs(),
            "idle_ttl_s": crate::sandbox::sandbox_idle_ttl_seconds(),
            "timeout_s": crate::sandbox::sandbox_timeout_seconds(),
            "endpoint": crate::sandbox::DEFAULT_SANDBOX_ENDPOINT,
            "resources": {
                "cpu": crate::sandbox::sandbox_cpu_limit(),
                "memory_mb": crate::sandbox::sandbox_memory_mb(),
                "pids": crate::sandbox::sandbox_pids_limit(),
            },
            "recent_calls": 0,
            "recent_sessions": 0,
        })
    }

    fn load_history(&self) {
        self.migrate_legacy_history();
        let records = if MONITOR_HISTORY_LOAD_LIMIT <= 0 {
            self.storage.load_monitor_records().unwrap_or_default()
        } else {
            self.storage
                .load_recent_monitor_records(MONITOR_HISTORY_LOAD_LIMIT)
                .unwrap_or_default()
        };
        let now = now_ts();
        // A running/cancelling row is only abandoned when no live session lock
        // holds it. Replicas share PostgreSQL, so another instance's sessions
        // must keep their status; a failed lock read also stays conservative.
        let mut live_locks: HashMap<String, Option<HashSet<String>>> = HashMap::new();
        for payload in &records {
            let Some(record) = SessionRecord::from_storage(payload) else {
                continue;
            };
            if !matches!(
                record.status.as_str(),
                Self::STATUS_RUNNING | Self::STATUS_CANCELLING
            ) || live_locks.contains_key(&record.user_id)
            {
                continue;
            }
            let locks = self
                .storage
                .list_session_locks_by_user(&record.user_id)
                .ok()
                .map(|locks| {
                    locks
                        .into_iter()
                        .filter(|lock| lock.expires_at > now)
                        .map(|lock| lock.session_id.trim().to_string())
                        .collect::<HashSet<_>>()
                });
            live_locks.insert(record.user_id.clone(), locks);
        }
        let mut rebuilt = HashMap::new();
        let mut persist = Vec::new();
        for payload in records {
            let Some(mut record) = SessionRecord::from_storage(&payload) else {
                continue;
            };
            if record.status == Self::STATUS_RUNNING || record.status == Self::STATUS_CANCELLING {
                let live = match live_locks.get(&record.user_id) {
                    Some(Some(locks)) => locks.contains(record.session_id.trim()),
                    _ => true,
                };
                if !live {
                    record.set_status_at(Self::STATUS_ERROR, record.updated_time);
                    record.summary = i18n::t("monitor.summary.restarted");
                    record.ended_time = Some(record.updated_time);
                    let summary = record.summary.clone();
                    let updated_time = record.updated_time;
                    self.append_event(
                        &mut record,
                        "restart",
                        &json!({ "summary": summary }),
                        updated_time,
                    );
                    record.dirty = true;
                    persist.push(self.build_persisted_record_payload(&record));
                }
            }
            if record.status == Self::STATUS_FINISHED {
                record.stage = "final".to_string();
                record.summary = i18n::t("monitor.summary.finished");
            } else if record.status == Self::STATUS_ERROR {
                record.stage = "error".to_string();
            } else if record.status == Self::STATUS_CANCELLED {
                record.stage = "cancelled".to_string();
            } else if record.status == Self::STATUS_CANCELLING {
                record.stage = "cancelling".to_string();
            }
            rebuilt.insert(record.session_id.clone(), record);
        }
        // 早期诊断持久化不保存速度累计值。终态线程从 ThreadLog 的最新回复
        // 回填一次，避免历史线程列表长期缺少预填充/生成速度。
        let missing_speed_ids = rebuilt
            .values()
            .filter(|record| {
                matches!(
                    record.status.as_str(),
                    Self::STATUS_FINISHED | Self::STATUS_ERROR | Self::STATUS_CANCELLED
                ) && !record
                    .speed_totals
                    .is_some_and(|totals| totals.has_measurement())
            })
            .map(|record| record.session_id.clone())
            .collect::<Vec<_>>();
        if !missing_speed_ids.is_empty() {
            match self.storage.thread_latest_speed_totals(&missing_speed_ids) {
                Ok(speeds) => {
                    for (session_id, totals) in speeds {
                        if let Some(record) = rebuilt.get_mut(&session_id) {
                            record.speed_totals = Some(SpeedTotals {
                                prefill_tokens: totals.prefill_tokens,
                                prefill_duration_s: totals.prefill_duration_s,
                                decode_tokens: totals.decode_tokens,
                                decode_duration_s: totals.decode_duration_s,
                            });
                        }
                    }
                }
                Err(error) => warn!(%error, "monitor speed backfill failed"),
            }
        }
        if rebuilt.is_empty() {
            return;
        }
        let mut sessions = self.sessions.lock();
        for (session_id, record) in rebuilt {
            if let Some(current) = sessions.get(&session_id) {
                if current.status == Self::STATUS_RUNNING
                    || current.status == Self::STATUS_CANCELLING
                {
                    continue;
                }
                if current.updated_time >= record.updated_time {
                    continue;
                }
            }
            sessions.insert(session_id, record);
        }
        drop(sessions);
        for payload in persist {
            self.save_record(payload);
        }
    }

    fn migrate_legacy_history(&self) {
        let migration_key = "monitor_migrated";
        if self
            .storage
            .get_meta(migration_key)
            .ok()
            .flatten()
            .as_deref()
            == Some("1")
        {
            return;
        }
        if !self.history_dir.exists() {
            let _ = self.storage.set_meta(migration_key, "1");
            return;
        }
        if let Ok(entries) = std::fs::read_dir(&self.history_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                    continue;
                }
                let content = match std::fs::read_to_string(&path) {
                    Ok(content) => content,
                    Err(_) => continue,
                };
                let Ok(payload) = serde_json::from_str::<Value>(&content) else {
                    continue;
                };
                if payload.is_object() {
                    let _ = self.storage.upsert_monitor_record(&payload);
                }
            }
        }
        let _ = self.storage.set_meta(migration_key, "1");
    }

    #[allow(clippy::too_many_arguments)]
    fn register_locked(
        &self,
        sessions: &mut HashMap<String, SessionRecord>,
        session_id: &str,
        user_id: &str,
        agent_id: &str,
        question: &str,
        is_admin: bool,
        now: f64,
        append_received: bool,
        persisted_round_floor: i64,
        reuse_queued_round: bool,
    ) -> (Option<Value>, i64) {
        if session_id.trim().is_empty() {
            return (None, 1);
        }
        let cleaned_agent = agent_id.trim();
        {
            let mut forced = self.forced_cancelled.lock();
            forced.remove(session_id);
        }
        if let Some(record) = sessions.get_mut(session_id) {
            if !record.round_floor_verified {
                record.user_rounds = record.user_rounds.max(persisted_round_floor);
                record.round_floor_verified = true;
            }
            if reuse_queued_round
                && record.status == Self::STATUS_QUEUED
                && record.stage == "queued"
            {
                if record.question.trim().is_empty() && !question.trim().is_empty() {
                    record.question = trim_text(question, Some(2048));
                }
                record.is_admin = is_admin;
                let trace_id = if record.trace_id.trim().is_empty() {
                    let generated = build_monitor_trace_id();
                    record.trace_id = generated.clone();
                    generated
                } else {
                    record.trace_id.clone()
                };
                if !cleaned_agent.is_empty() {
                    record.agent_id = cleaned_agent.to_string();
                }
                record.set_status_at(Self::STATUS_RUNNING, now);
                record.stage = "running".to_string();
                record.summary = i18n::t("monitor.summary.received");
                record.updated_time = now;
                record.ended_time = None;
                record.cancel_requested = false;
                record.cancel_source = None;
                record.context_tokens = 0;
                let summary = record.summary.clone();
                let user_round = record.user_rounds.max(1);
                record.user_rounds = user_round;
                self.append_event(
                    record,
                    "queue_start",
                    &json!({
                        "summary": summary,
                        "user_round": user_round,
                        "question": question,
                        "trace_id": trace_id,
                    }),
                    now,
                );
                record.dirty = true;
                return (self.maybe_persist_record(record, now, false), user_round);
            }
            record.user_rounds += 1;
            record.speed_totals = Some(SpeedTotals::default());
            if record.question.trim().is_empty() {
                record.question = trim_text(question, Some(2048));
            }
            record.is_admin = is_admin;
            let trace_id = if record.trace_id.trim().is_empty() {
                let generated = build_monitor_trace_id();
                record.trace_id = generated.clone();
                generated
            } else {
                record.trace_id.clone()
            };
            if !cleaned_agent.is_empty() {
                record.agent_id = cleaned_agent.to_string();
            }
            record.set_status_at(Self::STATUS_RUNNING, now);
            record.stage = "received".to_string();
            record.summary = i18n::t("monitor.summary.received");
            record.start_time = now;
            record.updated_time = now;
            record.ended_time = None;
            record.cancel_requested = false;
            record.cancel_source = None;
            record.context_tokens = 0;
            let summary = record.summary.clone();
            let user_round = record.user_rounds;
            self.append_event(
                record,
                "round_start",
                &json!({
                    "summary": summary,
                    "user_round": user_round,
                    "question": question,
                    "trace_id": trace_id,
                }),
                now,
            );
            if !question.trim().is_empty() {
                self.append_event(
                    record,
                    "user_input",
                    &json!({
                        "summary": question,
                        "message": question,
                        "question": question,
                        "user_round": user_round,
                        "trace_id": trace_id,
                    }),
                    now,
                );
            }
            record.dirty = true;
            return (self.maybe_persist_record(record, now, false), user_round);
        }
        let trace_id = build_monitor_trace_id();
        let mut record = SessionRecord::new(
            SessionRecordInit {
                session_id: session_id.to_string(),
                user_id: user_id.to_string(),
                agent_id: cleaned_agent.to_string(),
                question: question.to_string(),
                is_admin,
                trace_id: trace_id.clone(),
            },
            now,
        );
        if persisted_round_floor > 0 {
            record.user_rounds = record
                .user_rounds
                .max(persisted_round_floor.saturating_add(1));
        }
        record.round_floor_verified = true;
        let event_type = if append_received {
            "received"
        } else {
            "round_start"
        };
        let summary = record.summary.clone();
        let user_round = record.user_rounds;
        self.append_event(
            &mut record,
            event_type,
            &json!({
                "summary": summary,
                "user_round": user_round,
                "question": question,
                "trace_id": trace_id,
            }),
            now,
        );
        if !question.trim().is_empty() {
            self.append_event(
                &mut record,
                "user_input",
                &json!({
                    "summary": question,
                    "message": question,
                    "question": question,
                    "user_round": user_round,
                    "trace_id": trace_id,
                }),
                now,
            );
        }
        record.dirty = true;
        let to_persist = self.maybe_persist_record(&mut record, now, false);
        sessions.insert(session_id.to_string(), record);
        (to_persist, user_round)
    }

    fn hydrate_session_record_for_register(&self, session_id: &str) -> Option<SessionRecord> {
        let cleaned = session_id.trim();
        if cleaned.is_empty() {
            return None;
        }
        let payload = match self.storage.get_monitor_record(cleaned) {
            Ok(Some(payload)) => payload,
            Ok(None) => return None,
            Err(err) => {
                warn!("monitor register failed to hydrate session {cleaned}: {err}");
                return None;
            }
        };
        let mut record = SessionRecord::from_storage(&payload)?;
        let thread_round_floor = self.persisted_user_round_floor(cleaned);
        record.user_rounds = max_known_user_round_for_monitor_payload(&payload)
            .max(thread_round_floor)
            .max(record.user_rounds)
            .max(1);
        record.dirty = false;
        record.last_persisted = 0.0;
        record.round_floor_verified = true;
        Some(record)
    }

    fn persisted_user_round_floor(&self, session_id: &str) -> i64 {
        self.storage
            .latest_thread_user_round_by_session(session_id)
            .unwrap_or(0)
    }

    fn mark_status(&self, session_id: &str, status: &str, summary: Option<&str>) {
        self.run_guarded(
            "monitor.mark_status",
            || (),
            || {
                let now = now_ts();
                let to_persist = {
                    let mut sessions = self.sessions.lock();
                    let Some(record) = sessions.get_mut(session_id) else {
                        return;
                    };
                    record.set_status_at(status, now);
                    record.updated_time = now;
                    record.ended_time = if status == Self::STATUS_WAITING
                        || status == Self::STATUS_RUNNING
                        || status == Self::STATUS_QUEUED
                        || status == Self::STATUS_CANCELLING
                    {
                        None
                    } else {
                        Some(now)
                    };
                    match status {
                        Self::STATUS_FINISHED => {
                            record.stage = "final".to_string();
                            record.summary = summary
                                .map(str::to_string)
                                .unwrap_or_else(|| i18n::t("monitor.summary.finished"));
                        }
                        Self::STATUS_RUNNING => {
                            record.stage = "running".to_string();
                            if let Some(summary) = summary {
                                record.summary = summary.to_string();
                            }
                        }
                        Self::STATUS_QUEUED => {
                            record.stage = "queued".to_string();
                            record.summary = summary
                                .map(str::to_string)
                                .unwrap_or_else(|| i18n::t("monitor.summary.queued"));
                        }
                        Self::STATUS_WAITING => {
                            record.stage = "question_panel".to_string();
                            record.summary = summary
                                .map(str::to_string)
                                .unwrap_or_else(|| i18n::t("monitor.summary.question_panel"));
                        }
                        Self::STATUS_ERROR => {
                            record.stage = "error".to_string();
                            if let Some(summary) = summary {
                                record.summary = summary.to_string();
                            }
                        }
                        Self::STATUS_CANCELLED => {
                            record.stage = "cancelled".to_string();
                            if let Some(summary) = summary {
                                record.summary = summary.to_string();
                            }
                        }
                        Self::STATUS_CANCELLING => {
                            record.stage = "cancelling".to_string();
                            if let Some(summary) = summary {
                                record.summary = summary.to_string();
                            }
                        }
                        _ => {
                            if let Some(summary) = summary {
                                record.summary = summary.to_string();
                            }
                        }
                    }
                    record.summary = trim_text(&record.summary, Some(2048));
                    let summary = record.summary.clone();
                    self.append_event(record, status, &json!({ "summary": summary }), now);
                    record.dirty = true;
                    self.maybe_persist_record(record, now, true)
                };
                if let Some(record) = to_persist {
                    self.save_record(record);
                }
            },
        );
    }

    fn append_event(
        &self,
        record: &mut SessionRecord,
        event_type: &str,
        data: &Value,
        timestamp: f64,
    ) {
        update_model_round_high_water(&mut record.model_round_high_water, data);
        let mut sanitized = self.sanitize_event_data(event_type, data);
        if let Value::Object(ref mut map) = sanitized {
            map.entry("trace_id".to_string())
                .or_insert_with(|| Value::String(record.trace_id.clone()));
        }
        if let Some(previous) = record.events.back_mut() {
            if should_merge_monitor_event(previous, event_type, &sanitized) {
                previous.timestamp = timestamp;
                previous.data = sanitized;
                return;
            }
        }
        // Each response is counted once, including rejected calls and compaction.
        // Legacy turns without per-response accounting still use round_usage.
        if event_type == "model_usage"
            || (event_type == "round_usage"
                && data.get("usage_accounted").and_then(Value::as_bool) != Some(true))
        {
            let tokens = if event_type == "model_usage" {
                record.model_cost.record_event(data);
                parse_usage_billing_tokens(&data["usage"])
            } else {
                parse_usage_billing_tokens(data)
            };
            if tokens > 0 {
                record.consumed_tokens = record.consumed_tokens.saturating_add(tokens);
            }
        }
        let event_id = record.next_event_id.max(1);
        record.next_event_id = event_id.saturating_add(1);
        record.events.push_back(MonitorEvent {
            event_id,
            timestamp,
            event_type: event_type.to_string(),
            data: sanitized,
        });
        while record.events.len() > MONITOR_SESSION_EVENT_LIMIT {
            record.events.pop_front();
        }
    }

    fn sanitize_event_data(&self, event_type: &str, data: &Value) -> Value {
        if event_type == "llm_request" {
            return event_projection::bounded(&summarize_llm_request_event(
                data,
                Some(self.payload_limit.unwrap_or(2048).min(2048)),
            ));
        }
        let bounded = event_projection::bounded(data);
        match self.payload_limit {
            Some(limit) => {
                event_projection::bounded(&trim_json_value(&bounded, Some(limit.min(2048)), 0))
            }
            None => bounded,
        }
    }

    fn maybe_persist_record(
        &self,
        record: &mut SessionRecord,
        now: f64,
        force: bool,
    ) -> Option<Value> {
        if !record.dirty && !force {
            return None;
        }
        let should_persist = force
            || record.last_persisted <= 0.0
            || now - record.last_persisted >= self.persist_interval_s;
        if !should_persist {
            return None;
        }
        record.dirty = false;
        record.last_persisted = now;
        Some(self.build_persisted_record_payload(record))
    }

    fn save_record(&self, payload: Value) {
        self.write_queue.enqueue(MonitorWriteTask::Upsert(payload));
    }

    fn build_persisted_record_payload(&self, record: &SessionRecord) -> Value {
        // Build only bounded diagnostic facts at the producer. Copying the
        // event deque here would serialize execution bodies solely for the
        // storage boundary to discard them again.
        crate::storage::runtime_logs::monitor_facts(&json!({
            "session_id": record.session_id,
            "user_id": record.user_id,
            "agent_id": record.agent_id,
            "is_admin": record.is_admin,
            "trace_id": record.trace_id,
            "status": record.status,
            "stage": record.stage,
            "start_time": record.start_time,
            "updated_time": record.updated_time,
            "ended_time": record.ended_time,
            "active_elapsed_s": record.active_elapsed_s,
            "active_since": record.active_since,
            "speed_prefill_tokens": record.speed_totals.map(|totals| totals.prefill_tokens),
            "speed_prefill_duration_s": record
                .speed_totals
                .map(|totals| totals.prefill_duration_s),
            "speed_decode_tokens": record.speed_totals.map(|totals| totals.decode_tokens),
            "speed_decode_duration_s": record
                .speed_totals
                .map(|totals| totals.decode_duration_s),
            "cancel_requested": record.cancel_requested,
            "user_rounds": record.user_rounds,
            "rounds": record.user_rounds,
            "model_round_high_water": record.model_round_high_water,
            "last_awarded_user_round": record.last_awarded_user_round,
            "context_tokens": record.context_tokens,
            "context_tokens_peak": record.context_tokens_peak,
            "consumed_tokens": record.consumed_tokens,
            "tool_calls": record.tool_calls,
            "model_request_count": record.model_request_count,
            "quota_used": record.model_request_count,
            "model_cost": record.model_cost.view(),
            "next_event_id": record.next_event_id,
        }))
    }
}

fn update_model_round_high_water(rounds: &mut BTreeMap<i64, i64>, data: &Value) {
    if let (Some(user), Some(model)) = (
        data.get("user_round")
            .and_then(Value::as_i64)
            .filter(|round| *round > 0),
        data.get("model_round")
            .and_then(Value::as_i64)
            .filter(|round| *round > 0),
    ) {
        let maximum = rounds.entry(user).or_default();
        *maximum = (*maximum).max(model);
        while rounds.len() > 64 {
            rounds.pop_first();
        }
    }
}

fn llm_speed_summary_from_monitor_events(
    events: &VecDeque<MonitorEvent>,
) -> crate::core::llm_speed::LlmSpeedSummary {
    let normalized_events = events
        .iter()
        .map(|event| LlmSpeedEvent {
            event_type: event.event_type.as_str(),
            timestamp_s: Some(event.timestamp),
            data: &event.data,
        })
        .collect::<Vec<_>>();
    build_llm_speed_summary(&normalized_events)
}

fn parse_i64_value(value: Option<&Value>) -> Option<i64> {
    value
        .and_then(Value::as_i64)
        .or_else(|| value.and_then(Value::as_u64).map(|value| value as i64))
}

fn parse_metric_f64(value: Option<&Value>) -> Option<f64> {
    value
        .and_then(Value::as_f64)
        .or_else(|| value.and_then(Value::as_i64).map(|value| value as f64))
        .or_else(|| value.and_then(Value::as_u64).map(|value| value as f64))
        .filter(|value| value.is_finite() && *value >= 0.0)
}

fn parse_positive_i64_value(value: Option<&Value>) -> Option<i64> {
    let parsed = parse_i64_value(value)
        .or_else(|| {
            value
                .and_then(Value::as_f64)
                .filter(|value| value.is_finite())
                .map(|value| value.trunc() as i64)
        })
        .or_else(|| {
            value
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .and_then(|value| value.parse::<i64>().ok())
        })?;
    (parsed > 0).then_some(parsed)
}

fn has_context_occupancy(data: &Value) -> bool {
    [
        "context_occupancy_tokens",
        "context_tokens",
        "persisted_context_tokens",
    ]
    .iter()
    .any(|key| parse_i64_value(data.get(*key)).is_some())
        || data.get("context_usage").is_some_and(|usage| {
            ["context_occupancy_tokens", "context_tokens"]
                .iter()
                .any(|key| parse_i64_value(usage.get(*key)).is_some())
        })
}

fn parse_context_occupancy_tokens(data: &Value) -> i64 {
    parse_i64_value(data.get("context_occupancy_tokens"))
        .or_else(|| parse_i64_value(data.get("context_tokens")))
        .or_else(|| parse_i64_value(data.get("persisted_context_tokens")))
        .or_else(|| {
            data.get("context_usage")
                .and_then(|usage| parse_i64_value(usage.get("context_occupancy_tokens")))
        })
        .or_else(|| {
            data.get("context_usage")
                .and_then(|usage| parse_i64_value(usage.get("context_tokens")))
        })
        .unwrap_or(0)
        .max(0)
}

/// Total includes reasoning; context occupancy is never a billing fallback.
pub(crate) fn parse_usage_billing_tokens(data: &Value) -> i64 {
    if let Some(total) = parse_i64_value(data.get("total_tokens"))
        .or_else(|| {
            data.get("usage")
                .and_then(|usage| parse_i64_value(usage.get("total_tokens")))
        })
        .filter(|total| *total > 0)
    {
        return total;
    }
    let value = data.get("usage").unwrap_or(data);
    ["input_tokens", "output_tokens", "reasoning_tokens"]
        .iter()
        .map(|key| parse_i64_value(value.get(*key)).unwrap_or(0).max(0))
        .fold(0_i64, i64::saturating_add)
}

fn format_panic_payload(payload: &(dyn Any + Send)) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        return (*message).to_string();
    }
    if let Some(message) = payload.downcast_ref::<String>() {
        return message.clone();
    }
    "unknown panic payload".to_string()
}

fn resolve_payload_limit(raw: i64) -> Option<usize> {
    if raw <= 0 {
        return None;
    }
    let value = raw as usize;
    if value == 0 {
        None
    } else {
        Some(value.max(MIN_PAYLOAD_LIMIT))
    }
}

fn build_monitor_trace_id() -> String {
    format!("trace_{}", Uuid::new_v4().simple())
}

fn should_merge_monitor_event(previous: &MonitorEvent, event_type: &str, data: &Value) -> bool {
    if previous.event_type != event_type {
        return false;
    }
    match event_type {
        "context_usage" => true,
        "progress" => {
            previous.data.get("stage") == data.get("stage")
                && previous.data.get("user_round") == data.get("user_round")
                && previous.data.get("model_round") == data.get("model_round")
        }
        _ => false,
    }
}

fn summarize_llm_request_event(data: &Value, limit: Option<usize>) -> Value {
    let Some(map) = data.as_object() else {
        return event_projection::bounded(data);
    };
    let mut summary = serde_json::Map::new();
    for (key, value) in map.iter().take(32) {
        if key == "payload" {
            continue;
        }
        summary.insert(
            trim_text(key, Some(128)),
            summarize_request_json_value(value, limit),
        );
    }
    if let Some(payload) = map.get("payload") {
        let (message_count, payload_summary) = summarize_llm_request_payload(payload, limit);
        summary.insert("message_count".to_string(), json!(message_count));
        summary.insert("payload_summary".to_string(), payload_summary);
        summary.remove("payload_omitted");
    }
    Value::Object(summary)
}

fn summarize_llm_request_payload(payload: &Value, limit: Option<usize>) -> (usize, Value) {
    let Some(map) = payload.as_object() else {
        return (0, event_projection::bounded(payload));
    };
    let message_count = map
        .get("messages")
        .and_then(Value::as_array)
        .map(|items| items.len())
        .or_else(|| {
            map.get("input")
                .and_then(Value::as_array)
                .map(|items| items.len())
        })
        .unwrap_or(0);
    let mut summary = serde_json::Map::new();
    for (key, value) in map.iter().take(32) {
        let compact = match key.as_str() {
            "messages" | "input" => summarize_request_message_array(value),
            "tools" | "functions" => summarize_request_tool_array(value),
            _ => summarize_request_json_value(value, limit),
        };
        summary.insert(trim_text(key, Some(128)), compact);
    }
    (message_count, Value::Object(summary))
}

fn summarize_request_message_array(value: &Value) -> Value {
    let Some(items) = value.as_array() else {
        return event_projection::bounded(value);
    };
    let mut role_counts: HashMap<String, usize> = HashMap::new();
    for item in items.iter().take(32) {
        let role = item
            .get("role")
            .and_then(Value::as_str)
            .or_else(|| item.get("type").and_then(Value::as_str))
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or("unknown")
            .chars()
            .take(64)
            .collect::<String>();
        *role_counts.entry(role).or_default() += 1;
    }
    let mut summary = serde_json::Map::new();
    summary.insert("count".to_string(), json!(items.len()));
    summary.insert("truncated".to_string(), json!(items.len() > 32));
    if !role_counts.is_empty() {
        let mut roles = serde_json::Map::new();
        let mut keys = role_counts.keys().cloned().collect::<Vec<_>>();
        keys.sort();
        for key in keys {
            roles.insert(key.clone(), json!(role_counts[&key]));
        }
        summary.insert("role_counts".to_string(), Value::Object(roles));
    }
    Value::Object(summary)
}

fn summarize_request_tool_array(value: &Value) -> Value {
    let Some(items) = value.as_array() else {
        return event_projection::bounded(value);
    };
    let preview = items
        .iter()
        .take(12)
        .map(summarize_request_tool_item)
        .collect::<Vec<_>>();
    json!({
        "count": items.len(),
        "preview": preview,
        "truncated": items.len() > 12
    })
}

fn summarize_request_tool_item(value: &Value) -> Value {
    let Some(map) = value.as_object() else {
        return event_projection::bounded(value);
    };
    let mut summary = serde_json::Map::new();
    if let Some(value) = map.get("type") {
        summary.insert("type".to_string(), event_projection::bounded(value));
    }
    if let Some(value) = map.get("name") {
        summary.insert("name".to_string(), event_projection::bounded(value));
    }
    if let Some(function) = map.get("function").and_then(Value::as_object) {
        let mut compact = serde_json::Map::new();
        if let Some(value) = function.get("name") {
            compact.insert("name".to_string(), event_projection::bounded(value));
        }
        if !compact.is_empty() {
            summary.insert("function".to_string(), Value::Object(compact));
        }
    }
    if summary.is_empty() {
        return Value::String("tool".to_string());
    }
    Value::Object(summary)
}

fn summarize_request_json_value(value: &Value, limit: Option<usize>) -> Value {
    trim_json_value(&event_projection::bounded(value), limit, 0)
}

fn trim_text(text: &str, limit: Option<usize>) -> String {
    let Some(limit) = limit else {
        return text.to_string();
    };
    if text.len() <= limit {
        return text.to_string();
    }
    let mut end = limit;
    while end > 0 && !text.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    format!("{}...(truncated)", &text[..end])
}

fn trim_string_fields(data: &Value, limit: Option<usize>) -> Value {
    trim_json_value(data, limit, 0)
}

fn trim_json_value(value: &Value, limit: Option<usize>, depth: usize) -> Value {
    const MAX_DEPTH: usize = 16;
    if depth >= MAX_DEPTH {
        return value.clone();
    }
    match value {
        Value::String(text) => Value::String(trim_text(text, limit)),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| trim_json_value(item, limit, depth + 1))
                .collect(),
        ),
        Value::Object(map) => {
            let mut output = serde_json::Map::new();
            for (key, item) in map {
                output.insert(key.clone(), trim_json_value(item, limit, depth + 1));
            }
            Value::Object(output)
        }
        _ => value.clone(),
    }
}

fn workspace_usage_total<I>(sizes: I) -> u64
where
    I: IntoIterator<Item = u64>,
{
    sizes
        .into_iter()
        .fold(0_u64, |acc, value| acc.saturating_add(value))
}

fn update_workspace_usage_state_incremental(
    scan_state: &mut WorkspaceUsageScanState,
    user_dirs: &[(String, PathBuf)],
    batch_users: usize,
) {
    let mut current_map: HashMap<&str, &PathBuf> = HashMap::with_capacity(user_dirs.len());
    for (user, path) in user_dirs {
        current_map.insert(user.as_str(), path);
    }

    scan_state
        .per_user
        .retain(|user, _| current_map.contains_key(user.as_str()));
    scan_state
        .user_order
        .retain(|user| current_map.contains_key(user.as_str()));

    let mut has_new_user = false;
    for (user, _path) in user_dirs {
        if scan_state.per_user.contains_key(user) {
            continue;
        }
        // Defer expensive size traversal to the batched scan loop below.
        scan_state.per_user.insert(user.clone(), 0);
        scan_state.user_order.push(user.clone());
        has_new_user = true;
    }
    if has_new_user {
        scan_state.user_order.sort();
        scan_state.cursor = 0;
    }

    if scan_state.user_order.is_empty() {
        scan_state.cursor = 0;
        return;
    }

    if scan_state.cursor >= scan_state.user_order.len() {
        scan_state.cursor = 0;
    }

    let scan_count = batch_users.max(1).min(scan_state.user_order.len());
    for _ in 0..scan_count {
        if scan_state.cursor >= scan_state.user_order.len() {
            scan_state.cursor = 0;
        }
        let user = scan_state.user_order[scan_state.cursor].clone();
        scan_state.cursor += 1;
        if scan_state.cursor >= scan_state.user_order.len() {
            scan_state.cursor = 0;
        }
        let Some(path) = current_map.get(user.as_str()) else {
            continue;
        };
        let size = calc_dir_size(path.as_path(), None);
        scan_state.per_user.insert(user, size);
    }
}

fn is_workspace_usage_dir_name(name: &str) -> bool {
    let cleaned = name.trim();
    if cleaned.is_empty() || cleaned.starts_with('.') {
        return false;
    }
    cleaned
        .bytes()
        .all(|value| value.is_ascii_alphanumeric() || value == b'-' || value == b'_')
}

fn calc_dir_size(path: &Path, extensions: Option<&[&str]>) -> u64 {
    if !path.exists() {
        return 0;
    }
    let mut total: u64 = 0;
    for entry in WalkDir::new(path).into_iter().filter_map(Result::ok) {
        if !entry.file_type().is_file() {
            continue;
        }
        if let Some(extensions) = extensions {
            let ext = entry
                .path()
                .extension()
                .and_then(|value| value.to_str())
                .unwrap_or("");
            if !extensions
                .iter()
                .any(|allowed| ext.eq_ignore_ascii_case(allowed))
            {
                continue;
            }
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        total = total.saturating_add(metadata.len());
    }
    total
}

fn max_known_user_round_for_monitor_payload(payload: &Value) -> i64 {
    let mut max_round = parse_positive_i64_value(payload.get("user_rounds"))
        .or_else(|| parse_positive_i64_value(payload.get("rounds")))
        .unwrap_or(0);
    max_round = max_round.max(max_known_user_round_in_value(payload));
    if let Some(events) = payload.get("events").and_then(Value::as_array) {
        for event in events {
            max_round = max_round.max(max_known_user_round_in_value(event));
        }
    }
    max_round
}

fn max_known_user_round_for_stream_events<'a>(
    events: impl IntoIterator<Item = &'a Value>,
) -> Option<i64> {
    let mut max_round = 0_i64;
    for event in events {
        max_round = max_round.max(max_known_user_round_in_value(event));
    }
    (max_round > 0).then_some(max_round)
}

fn max_known_user_round_in_value(value: &Value) -> i64 {
    let mut max_round = parse_positive_i64_value(value.get("user_round"))
        .or_else(|| parse_positive_i64_value(value.get("userRound")))
        .or_else(|| parse_positive_i64_value(value.get("user_turn_index")))
        .or_else(|| parse_positive_i64_value(value.get("userTurnIndex")))
        .unwrap_or(0);
    if let Some(data) = value.get("data") {
        max_round = max_round.max(max_known_user_round_in_value(data));
    }
    if let Some(payload) = value.get("payload") {
        max_round = max_round.max(max_known_user_round_in_value(payload));
    }
    if let Some(events) = value.get("events").and_then(Value::as_array) {
        for event in events {
            max_round = max_round.max(max_known_user_round_in_value(event));
        }
    }
    if let Some(segments) = value.get("segments").and_then(Value::as_array) {
        for segment in segments {
            max_round = max_round.max(max_known_user_round_in_value(segment));
        }
    }
    max_round
}

fn now_ts() -> f64 {
    Utc::now().timestamp_millis() as f64 / 1000.0
}

fn format_ts(ts: f64) -> String {
    if ts <= 0.0 {
        return String::new();
    }
    let Some(dt) = DateTime::<Utc>::from_timestamp(ts as i64, 0) else {
        return String::new();
    };
    dt.with_timezone(&Local).to_rfc3339()
}

fn round2(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

fn split_tool_summary_template(template: &str) -> (String, String) {
    if let Some((prefix, suffix)) = template.split_once("{tool}") {
        return (prefix.to_string(), suffix.to_string());
    }
    (template.to_string(), String::new())
}

fn localize_summary(summary: &str) -> String {
    let cleaned = summary.trim();
    if cleaned.is_empty() {
        return String::new();
    }
    let tool_templates = i18n::get_known_prefixes("monitor.summary.tool_call")
        .into_iter()
        .map(|item| split_tool_summary_template(&item))
        .collect::<Vec<_>>();
    for (prefix, suffix) in tool_templates {
        if prefix.is_empty() {
            continue;
        }
        if !cleaned.starts_with(&prefix) {
            continue;
        }
        if !suffix.is_empty() && !cleaned.ends_with(&suffix) {
            continue;
        }
        let mut tool_name = cleaned[prefix.len()..].to_string();
        if !suffix.is_empty() && cleaned.len() >= suffix.len() {
            tool_name = cleaned[prefix.len()..cleaned.len() - suffix.len()].to_string();
        }
        return i18n::t_with_params(
            "monitor.summary.tool_call",
            &HashMap::from([("tool".to_string(), tool_name.trim().to_string())]),
        );
    }
    let summary_keys = [
        "monitor.summary.restarted",
        "monitor.summary.finished",
        "monitor.summary.received",
        "monitor.summary.model_call",
        "monitor.summary.queued",
        "monitor.summary.subagent_wait",
        "monitor.summary.exception",
        "monitor.summary.cancelled",
        "monitor.summary.cancel_requested",
        "monitor.summary.user_deleted_cancel",
    ];
    for key in summary_keys {
        if i18n::get_known_prefixes(key)
            .iter()
            .any(|item| item == cleaned)
        {
            return i18n::t(key);
        }
    }
    cleaned.to_string()
}
#[cfg(test)]
mod tests {
    use super::{
        derive_effective_context_tokens, is_workspace_usage_dir_name,
        llm_speed_summary_from_monitor_events, resolve_payload_limit, trim_string_fields,
        update_workspace_usage_state_incremental, MonitorEvent, MonitorState,
        PendingExperienceAward, SessionRecord, SessionRecordInit, WorkspaceUsageScanState,
        MIN_PAYLOAD_LIMIT,
    };
    use crate::config::ObservabilityConfig;
    use crate::i18n;
    use crate::services::user_store::UserStore;
    use crate::storage::{SqliteStorage, StorageBackend};
    use chrono::Local;
    use serde_json::json;
    use std::{collections::VecDeque, fs, sync::Arc};
    use tempfile::tempdir;

    #[test]
    fn monitor_long_run_metadata_never_copies_event_bodies() {
        let temp = tempdir().unwrap();
        let storage: Arc<dyn StorageBackend> = Arc::new(SqliteStorage::new(
            temp.path().join("sample.db").to_string_lossy().into(),
        ));
        let monitor = MonitorState::new(
            storage,
            ObservabilityConfig::default(),
            temp.path().to_string_lossy().into(),
        );
        monitor.register(
            "sample-thread",
            "sample-owner",
            "sample-agent",
            "sample input",
            false,
        );
        let input = json!({"content":"sample output".repeat(100_000),"user_round":1,"model_round":100,"usage":{"total_tokens":17}});
        for _ in 0..600 {
            monitor.record_event("sample-thread", "model_usage", &input);
        }
        let record = monitor.get_record("sample-thread").unwrap();
        assert!(record.get("events").is_none());
        assert!(serde_json::to_vec(&record).unwrap().len() < 8192);
        assert_eq!(record["consumed_tokens"], 600 * 17);
        assert_eq!(record["model_round_high_water"]["1"], 100);
        let detail = monitor.get_detail("sample-thread").unwrap();
        assert_eq!(
            detail["events"].as_array().unwrap().len(),
            super::MONITOR_SESSION_EVENT_LIMIT
        );
        assert!(
            serde_json::to_vec(&detail).unwrap().len()
                < super::MONITOR_SESSION_EVENT_LIMIT
                    * (super::event_projection::MAX_EVENT_BYTES + 1024)
        );
        assert_eq!(
            monitor.get_log_overview("sample-thread").unwrap()["consumed_tokens"],
            600 * 17
        );
        let mut samples = Vec::new();
        for _ in 0..100 {
            let started = std::time::Instant::now();
            let metadata = monitor.get_record("sample-thread").unwrap();
            assert!(metadata.get("events").is_none());
            samples.push(started.elapsed().as_secs_f64() * 1000.0);
        }
        samples.sort_by(f64::total_cmp);
        println!(
            "{}",
            json!({"monitor_metadata":{"retained_events":500,"incoming_body_bytes":input["content"].as_str().unwrap().len(),"response_bytes":serde_json::to_vec(&record).unwrap().len(),"samples":100,"p50_ms":samples[49],"p95_ms":samples[94]}})
        );
    }

    /// 进程重启后监控缓存仍记着上一进程的 running。嵌入式形态没有 warm
    /// history，若不收敛，目录和重新打开的线程会永久显示“运行中”。
    #[test]
    fn restart_settle_demotes_persisted_running_record() {
        let root = tempdir().unwrap();
        let storage: Arc<dyn StorageBackend> = Arc::new(SqliteStorage::new(
            root.path().join("sample.db").to_string_lossy().into(),
        ));
        let updated_time = chrono::Utc::now().timestamp_millis() as f64 / 1000.0;
        storage
            .upsert_monitor_record(&json!({
                "session_id":"sample-thread",
                "user_id":"sample-owner",
                "agent_id":"sample-agent",
                "status":"running",
                "stage":"running",
                "updated_time":updated_time,
            }))
            .unwrap();
        // 新进程没有任何内存记录，冷读取会原样返回上一进程的 running。
        let restarted = MonitorState::new(
            storage.clone(),
            ObservabilityConfig::default(),
            root.path().to_string_lossy().into(),
        );
        assert_eq!(
            restarted.get_session_stats("sample-thread").unwrap().status,
            "running"
        );
        assert!(restarted.settle_restarted_session("sample-thread"));
        assert_eq!(
            restarted.get_session_stats("sample-thread").unwrap().status,
            "cancelled"
        );
        assert_eq!(
            storage
                .get_monitor_record("sample-thread")
                .unwrap()
                .unwrap()["status"],
            "cancelled"
        );
        // 已落终态后重复收敛是幂等空操作。
        assert!(!restarted.settle_restarted_session("sample-thread"));
    }

    /// 耗时只累计 running 区间：轮次之间的空闲、排队和等待回答都不能计入。
    #[test]
    fn elapsed_counts_only_running_spans() {
        let mut record = SessionRecord::new(
            SessionRecordInit {
                session_id: "sample-thread".to_string(),
                user_id: "sample-owner".to_string(),
                agent_id: "sample-agent".to_string(),
                question: "sample input".to_string(),
                is_admin: false,
                trace_id: "sample-trace".to_string(),
            },
            100.0,
        );
        assert_eq!(record.elapsed_s_at(130.0), Some(30.0));
        record.set_status_at(MonitorState::STATUS_FINISHED, 130.0);
        assert_eq!(
            record.elapsed_s_at(10_000.0),
            Some(30.0),
            "finished thread must not keep growing while idle"
        );
        record.set_status_at(MonitorState::STATUS_RUNNING, 10_000.0);
        assert_eq!(record.elapsed_s_at(10_020.0), Some(50.0));
        record.set_status_at(MonitorState::STATUS_WAITING, 10_020.0);
        assert_eq!(
            record.elapsed_s_at(20_000.0),
            Some(50.0),
            "waiting for user input is not execution time"
        );
    }

    /// 终态会话不再产生事件，事件尾部必须立即释放，否则每个已完成会话
    /// 会继续常驻最多 500 条 × 8KB 的诊断数据。
    #[test]
    fn terminal_status_releases_event_tail() {
        let mut record = SessionRecord::new(
            SessionRecordInit {
                session_id: "sample-thread".to_string(),
                user_id: "sample-owner".to_string(),
                agent_id: "sample-agent".to_string(),
                question: "sample input".to_string(),
                is_admin: false,
                trace_id: "sample-trace".to_string(),
            },
            100.0,
        );
        for event_id in 1..=10 {
            record.events.push_back(MonitorEvent {
                event_id,
                timestamp: 100.0 + event_id as f64,
                event_type: "progress".to_string(),
                data: json!({"summary": "sample"}),
            });
        }
        assert_eq!(record.events.len(), 10);
        record.set_status_at(MonitorState::STATUS_FINISHED, 200.0);
        assert_eq!(record.events.capacity(), 0);
    }

    #[test]
    fn legacy_monitor_record_without_active_fields_reports_unknown_elapsed() {
        let root = tempdir().unwrap();
        let storage: Arc<dyn StorageBackend> = Arc::new(SqliteStorage::new(
            root.path().join("sample.db").to_string_lossy().into(),
        ));
        storage
            .upsert_monitor_record(&json!({
                "session_id": "sample-thread",
                "user_id": "sample-owner",
                "agent_id": "sample-agent",
                "status": "finished",
                "start_time": 1.0,
                "updated_time": 5000.0,
                "ended_time": 5000.0,
            }))
            .unwrap();
        let monitor = MonitorState::new(
            storage,
            ObservabilityConfig::default(),
            root.path().to_string_lossy().into(),
        );
        let overview = monitor.get_log_overview("sample-thread").unwrap();
        assert!(
            overview["elapsed_s"].is_null(),
            "legacy wall-clock elapsed must not be presented as execution time"
        );
    }

    #[test]
    fn session_summary_cache_reuses_projection_and_invalidates_on_events() {
        let mut record = SessionRecord::from_storage(&json!({
            "session_id": "cache-thread",
            "user_id": "sample-owner",
            "status": "finished",
            "start_time": 1.0,
            "updated_time": 2.0
        }))
        .expect("record");
        let first = record.to_summary_cached();
        assert!(record.summary_cache.is_some());
        let cached_fingerprint = record
            .summary_cache
            .as_ref()
            .expect("cache entry")
            .fingerprint;
        let second = record.to_summary_cached();
        assert_eq!(first, second);
        assert_eq!(
            cached_fingerprint,
            record
                .summary_cache
                .as_ref()
                .expect("cache entry")
                .fingerprint
        );

        // The retained event tail feeds the derived context/speed values; an
        // append must invalidate the cached projection even when no scalar
        // field changes.
        record.events.push_back(MonitorEvent {
            event_id: 1,
            timestamp: 3.0,
            event_type: "context_usage".to_string(),
            data: json!({ "context_tokens": 4321 }),
        });
        let third = record.to_summary_cached();
        assert_eq!(third["context_tokens"], json!(4321));
        assert_ne!(
            cached_fingerprint,
            record
                .summary_cache
                .as_ref()
                .expect("cache entry")
                .fingerprint
        );
    }

    #[test]
    fn service_metrics_average_measured_speeds_and_consumed_tokens() {
        let temp = tempdir().expect("tempdir");
        let storage: Arc<dyn StorageBackend> = Arc::new(SqliteStorage::new(
            temp.path()
                .join("monitor-service-speed.db")
                .to_string_lossy()
                .into(),
        ));
        storage.ensure_initialized().expect("initialize storage");
        let monitor = MonitorState::new(
            storage,
            ObservabilityConfig::default(),
            temp.path().to_string_lossy().to_string(),
        );

        for (session, input_tokens, output_tokens, prefill_s, decode_s) in
            [("sess-a", 100, 20, 0.5, 2.0), ("sess-b", 300, 40, 1.5, 4.0)]
        {
            monitor.register(session, "user", "agent", "question", true);
            monitor.record_event(
                session,
                "llm_output",
                &json!({
                    "usage": {
                        "input_tokens": input_tokens,
                        "output_tokens": output_tokens,
                        "total_tokens": input_tokens + output_tokens,
                    },
                    "decode_output_tokens": output_tokens,
                    "prefill_duration_s": prefill_s,
                    "decode_duration_s": decode_s,
                }),
            );
            monitor.record_event(
                session,
                "model_usage",
                &json!({
                    "usage": {
                        "input_tokens": input_tokens,
                        "output_tokens": output_tokens,
                        "total_tokens": input_tokens + output_tokens,
                    },
                }),
            );
            monitor.mark_finished(session);
        }

        let metrics = monitor.get_service_metrics(None, None);
        let prefill_speed = metrics["avg_prefill_speed_tps"]
            .as_f64()
            .unwrap_or_default();
        let decode_speed = metrics["avg_decode_speed_tps"].as_f64().unwrap_or_default();
        let avg_tokens = metrics["avg_consumed_tokens"].as_f64().unwrap_or_default();
        assert!((prefill_speed - 200.0).abs() < 0.01, "{prefill_speed}");
        assert!((decode_speed - 10.0).abs() < 0.01, "{decode_speed}");
        assert!((avg_tokens - 230.0).abs() < 0.01, "{avg_tokens}");
    }

    #[test]
    fn speed_totals_survive_persistence_and_fall_back_to_events() {
        let mut record = SessionRecord::new(
            SessionRecordInit {
                session_id: "sample-thread".to_string(),
                user_id: "sample-owner".to_string(),
                agent_id: "sample-agent".to_string(),
                question: "sample input".to_string(),
                is_admin: false,
                trace_id: "sample-trace".to_string(),
            },
            100.0,
        );
        record.accumulate_speed_totals(&json!({
            "usage": {"input_tokens": 100, "output_tokens": 20, "total_tokens": 120},
            "decode_output_tokens": 20,
            "prefill_duration_s": 0.5,
            "decode_duration_s": 2.0,
        }));
        let restored = SessionRecord::from_storage(&record.to_storage()).unwrap();
        let totals = restored.speed_totals.unwrap();
        assert_eq!(totals.prefill_tokens, 100);
        assert!((totals.prefill_duration_s - 0.5).abs() < f64::EPSILON);
        assert_eq!(totals.decode_tokens, 20);
        assert!((totals.decode_duration_s - 2.0).abs() < f64::EPSILON);

        // 历史记录不再持久化事件，摘要仍应使用累计值给出速度。
        assert!(restored.events.is_empty());
        let summary = restored.to_summary();
        assert_eq!(summary["prefill_speed_tps"], json!(200.0));
        assert_eq!(summary["decode_speed_tps"], json!(10.0));
        assert_eq!(summary["ttft_ms"], json!(500));

        let legacy = SessionRecord::from_storage(&json!({
            "session_id": "legacy-thread",
            "user_id": "sample-owner",
            "status": "finished",
            "start_time": 1.0,
            "updated_time": 2.0,
            "events": [
                {"event_id": 1, "timestamp": 1.0, "type": "llm_request", "data": {"model_round": 1}},
                {"event_id": 2, "timestamp": 1.1, "type": "llm_output", "data": {
                    "model_round": 1,
                    "usage": {"input_tokens": 100, "output_tokens": 20, "total_tokens": 120},
                    "decode_output_tokens": 20,
                    "prefill_duration_s": 0.5,
                    "decode_duration_s": 2.0
                }}
            ]
        }))
        .unwrap();
        let fallback = legacy.speed_totals_for_average().unwrap();
        assert_eq!(fallback.prefill_tokens, 100);
        assert_eq!(fallback.decode_tokens, 20);
    }

    /// 旧的诊断记录没有速度累计值，历史加载时应从 ThreadLog 最新回复补齐，
    /// 否则线程状态窗口里的历史线程永远没有预填充/生成速度。
    #[test]
    fn history_load_backfills_terminal_speed_from_thread_log() {
        let root = tempdir().expect("tempdir");
        let storage: Arc<dyn StorageBackend> = Arc::new(SqliteStorage::new(
            root.path()
                .join("monitor-speed-backfill.db")
                .to_string_lossy()
                .into(),
        ));
        storage.ensure_initialized().expect("initialize storage");
        let admitted = storage
            .accept_thread_turn(
                "sample-owner",
                "sample-thread",
                &json!({"content":"sample input"}),
            )
            .expect("admit turn");
        let turn = admitted["turn_id"].as_str().expect("turn id");
        crate::storage::test_support::freeze_thread(root.path(), "sample-owner", "sample-thread");
        crate::storage::test_support::begin_turn(
            root.path(),
            "sample-owner",
            "sample-thread",
            turn,
        );
        storage
            .append_thread_item(
                "sample-owner",
                &json!({"session_id":"sample-thread","turn_id":turn,
                    "item_id":"assistant-speed","kind":"assistant_message","model_round":1,
                    "content":"sample answer","status":"completed",
                    "prefill_duration_s":0.5,"decode_duration_s":2.0,
                    "decode_output_tokens":20,"usage":{"input_tokens":100,"output_tokens":20}}),
            )
            .expect("append assistant item");
        storage
            .upsert_monitor_record(&json!({
                "session_id":"sample-thread",
                "user_id":"sample-owner",
                "status":"finished",
                "start_time":1.0,
                "updated_time":2.0
            }))
            .expect("persist monitor record");

        let monitor = Arc::new(MonitorState::new(
            storage,
            ObservabilityConfig::default(),
            root.path().to_string_lossy().to_string(),
        ));
        assert!(monitor.warm_history(false));
        let session = monitor
            .list_sessions(false)
            .into_iter()
            .find(|session| session["session_id"] == json!("sample-thread"))
            .expect("terminal session");
        assert_eq!(session["prefill_speed_tps"], json!(200.0));
        assert_eq!(session["decode_speed_tps"], json!(10.0));
        assert_eq!(session["ttft_ms"], json!(500));
    }

    #[test]
    fn speed_totals_reset_when_a_new_user_round_starts() {
        let temp = tempdir().expect("tempdir");
        let storage: Arc<dyn StorageBackend> = Arc::new(SqliteStorage::new(
            temp.path()
                .join("monitor-speed-reset.db")
                .to_string_lossy()
                .into(),
        ));
        storage.ensure_initialized().expect("initialize storage");
        let monitor = MonitorState::new(
            storage,
            ObservabilityConfig::default(),
            temp.path().to_string_lossy().to_string(),
        );
        monitor.register("sample-thread", "user", "agent", "first", true);
        monitor.record_event(
            "sample-thread",
            "llm_output",
            &json!({
                "usage": {"input_tokens": 100, "output_tokens": 20, "total_tokens": 120},
                "prefill_duration_s": 0.5,
                "decode_duration_s": 2.0,
            }),
        );
        let first = monitor.get_record("sample-thread").unwrap();
        assert_eq!(first["speed_prefill_tokens"], json!(100));

        monitor.register_continuation("sample-thread", "user", "agent", "second", true, 2);
        let second = monitor.get_record("sample-thread").unwrap();
        assert_eq!(second["speed_prefill_tokens"], json!(0));
        assert_eq!(second["speed_prefill_duration_s"], json!(0.0));
        assert_eq!(second["speed_decode_tokens"], json!(0));
        assert_eq!(second["speed_decode_duration_s"], json!(0.0));
    }

    /// 管理端终止兜底：监控行仍在本进程内存中，也要能强制收敛并持久化。
    #[test]
    fn force_settle_closes_in_memory_running_record_and_persists() {
        let root = tempdir().unwrap();
        let storage: Arc<dyn StorageBackend> = Arc::new(SqliteStorage::new(
            root.path().join("sample.db").to_string_lossy().into(),
        ));
        let monitor = MonitorState::new(
            storage.clone(),
            ObservabilityConfig::default(),
            root.path().to_string_lossy().into(),
        );
        monitor.register(
            "sample-thread",
            "sample-owner",
            "sample-agent",
            "sample input",
            false,
        );
        assert_eq!(
            monitor.get_record("sample-thread").unwrap()["status"],
            "running"
        );
        assert!(monitor.force_settle_session("sample-thread"));
        assert_eq!(
            monitor.get_record("sample-thread").unwrap()["status"],
            "cancelled"
        );
        assert!(!monitor.force_settle_session("sample-thread"));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            let persisted = storage
                .get_monitor_record("sample-thread")
                .ok()
                .flatten()
                .and_then(|record| record.get("status").cloned());
            if persisted.as_ref().and_then(|value| value.as_str()) == Some("cancelled") {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "force settle must persist the cancelled status"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    #[test]
    fn monitor_usage_accounting_reads_original_facts_not_diagnostic_projection() {
        let root = tempdir().unwrap();
        let storage: Arc<dyn StorageBackend> = Arc::new(SqliteStorage::new(
            root.path().join("sample.db").to_string_lossy().into(),
        ));
        let monitor = MonitorState::new(
            storage,
            ObservabilityConfig::default(),
            root.path().to_string_lossy().into(),
        );
        monitor.register(
            "sample-thread",
            "sample-owner",
            "sample-agent",
            "sample input",
            false,
        );
        let mut usage = serde_json::Map::new();
        for index in 0..64 {
            usage.insert(
                format!("sample-{index}"),
                json!("sample output".repeat(1000)),
            );
        }
        usage.insert("total_tokens".into(), json!(23));
        monitor.record_event(
            "sample-thread",
            "model_usage",
            &json!({"usage":usage,"content":"sample output".repeat(10000)}),
        );
        assert_eq!(
            monitor.get_record("sample-thread").unwrap()["consumed_tokens"],
            23
        );
    }

    #[test]
    fn trim_string_fields_recursively_applies_limit() {
        let payload = json!({
            "outer": "abcdefg",
            "nested": {
                "inner": "hijklmn"
            },
            "arr": ["opqrst", {"deep": "uvwxyz"}]
        });
        let trimmed = trim_string_fields(&payload, Some(4));
        assert_eq!(trimmed["outer"], json!("abcd...(truncated)"));
        assert_eq!(trimmed["nested"]["inner"], json!("hijk...(truncated)"));
        assert_eq!(trimmed["arr"][0], json!("opqr...(truncated)"));
        assert_eq!(trimmed["arr"][1]["deep"], json!("uvwx...(truncated)"));
    }

    #[test]
    fn resolve_payload_limit_zero_disables_truncation() {
        assert_eq!(resolve_payload_limit(0), None);
        assert_eq!(resolve_payload_limit(-1), None);
        assert_eq!(resolve_payload_limit(64), Some(MIN_PAYLOAD_LIMIT));
        assert_eq!(resolve_payload_limit(4096), Some(4096));
    }

    #[test]
    fn derive_effective_context_tokens_prefers_context_occupancy() {
        let mut events = VecDeque::new();
        events.push_back(MonitorEvent {
            event_id: 1,
            timestamp: 1.0,
            event_type: "context_usage".to_string(),
            data: json!({ "context_tokens": 290821 }),
        });
        events.push_back(MonitorEvent {
            event_id: 2,
            timestamp: 2.0,
            event_type: "token_usage".to_string(),
            data: json!({ "input_tokens": 5620, "output_tokens": 88, "total_tokens": 5708 }),
        });
        events.push_back(MonitorEvent {
            event_id: 3,
            timestamp: 3.0,
            event_type: "round_usage".to_string(),
            data: json!({
                "input_tokens": 5750,
                "output_tokens": 32,
                "total_tokens": 5782,
                "context_occupancy_tokens": 291004
            }),
        });
        assert_eq!(
            derive_effective_context_tokens(&events),
            Some((291004, 291004))
        );
    }

    #[test]
    fn derive_effective_context_tokens_ignores_billing_token_usage_total() {
        let mut events = VecDeque::new();
        events.push_back(MonitorEvent {
            event_id: 1,
            timestamp: 1.0,
            event_type: "token_usage".to_string(),
            data: json!({ "input_tokens": 5620, "output_tokens": 88, "total_tokens": 5708 }),
        });
        events.push_back(MonitorEvent {
            event_id: 2,
            timestamp: 2.0,
            event_type: "round_usage".to_string(),
            data: json!({ "input_tokens": 5750, "output_tokens": 32, "total_tokens": 5782 }),
        });
        assert_eq!(derive_effective_context_tokens(&events), None);
    }

    #[test]
    fn derive_effective_context_tokens_reads_context_usage_events() {
        let mut events = VecDeque::new();
        events.push_back(MonitorEvent {
            event_id: 1,
            timestamp: 1.0,
            event_type: "context_usage".to_string(),
            data: json!({ "context_tokens": 1234 }),
        });
        assert_eq!(derive_effective_context_tokens(&events), Some((1234, 1234)));
    }

    #[test]
    fn monitor_record_event_prefers_explicit_context_occupancy() {
        let temp = tempdir().expect("tempdir");
        let db_path = temp.path().join("monitor-context-occupancy.db");
        let storage: Arc<dyn StorageBackend> =
            Arc::new(SqliteStorage::new(db_path.to_string_lossy().to_string()));
        storage.ensure_initialized().expect("initialize storage");
        let monitor = MonitorState::new(
            storage,
            ObservabilityConfig::default(),
            temp.path().to_string_lossy().to_string(),
        );
        let session_id = "sess-ctx";
        monitor.register(session_id, "user", "agent", "question", true);
        monitor.record_event(
            session_id,
            "context_usage",
            &json!({
                "context_occupancy_tokens": 4321,
                "context_tokens": 1234,
                "total_tokens": 9999
            }),
        );
        let detail = monitor.get_detail(session_id).expect("session detail");
        assert_eq!(detail["session"]["context_tokens"], json!(4321));
        assert_eq!(detail["session"]["context_occupancy_tokens"], json!(4321));
        assert_eq!(detail["session"]["context_tokens_peak"], json!(4321));
    }

    #[test]
    fn monitor_register_hydrates_cold_session_round_from_storage() {
        let temp = tempdir().expect("tempdir");
        let db_path = temp.path().join("monitor-round-hydrate.db");
        let storage: Arc<dyn StorageBackend> =
            Arc::new(SqliteStorage::new(db_path.to_string_lossy().to_string()));
        storage.ensure_initialized().expect("initialize storage");
        storage
            .upsert_monitor_record(&json!({
                "session_id": "sess-round-hydrate",
                "user_id": "user",
                "agent_id": "agent",
                "status": "finished",
                "updated_time": 10.0,
                "user_rounds": 3,
                "rounds": 3,
                "last_awarded_user_round": 2,
                "events": [
                    { "event_id": 1, "timestamp": 8.0, "type": "round_start", "data": { "user_round": 3 } },
                    { "event_id": 2, "timestamp": 9.0, "type": "final", "data": { "user_round": 3 } }
                ]
            }))
            .expect("seed monitor record");
        let monitor = MonitorState::new(
            storage.clone(),
            ObservabilityConfig::default(),
            temp.path().to_string_lossy().to_string(),
        );

        let round = monitor.register(" sess-round-hydrate ", "user", "agent", "next", true);

        assert_eq!(round, 4);
        let record = monitor.get_record("sess-round-hydrate").expect("record");
        assert_eq!(record["user_rounds"], json!(4));
        let detail = monitor.get_detail("sess-round-hydrate").unwrap();
        assert!(record.get("events").is_none());
        assert!(detail["events"].as_array().is_some_and(|events| events
            .iter()
            .any(
                |event| event["type"] == "round_start" && event["data"]["user_round"] == json!(4)
            )));
    }

    #[test]
    fn monitor_register_hydrates_round_floor_from_admissions_without_monitor_record() {
        let temp = tempdir().expect("tempdir");
        let db_path = temp.path().join("monitor-stream-round-hydrate.db");
        let storage: Arc<dyn StorageBackend> =
            Arc::new(SqliteStorage::new(db_path.to_string_lossy().to_string()));
        storage.ensure_initialized().expect("initialize storage");
        // Accepted inputs, including those not yet executed, own round
        // identity. Live transport events are not durable history anymore.
        for _ in 0..5 {
            storage
                .accept_thread_turn(
                    "user",
                    "sess-stream-round-hydrate",
                    &json!({"role": "user", "content": "Fixture input"}),
                )
                .expect("seed accepted round");
        }
        let monitor = MonitorState::new(
            storage.clone(),
            ObservabilityConfig::default(),
            temp.path().to_string_lossy().to_string(),
        );

        let round = monitor.register("sess-stream-round-hydrate", "user", "agent", "next", true);

        assert_eq!(round, 6);
        let record = monitor
            .get_record("sess-stream-round-hydrate")
            .expect("record");
        assert_eq!(record["user_rounds"], json!(6));
    }

    #[test]
    fn monitor_cancel_source_is_recorded_in_summary_events_and_storage() {
        let temp = tempdir().expect("tempdir");
        let db_path = temp.path().join("monitor-cancel-source.db");
        let storage: Arc<dyn StorageBackend> =
            Arc::new(SqliteStorage::new(db_path.to_string_lossy().to_string()));
        storage.ensure_initialized().expect("initialize storage");
        let monitor = MonitorState::new(
            storage,
            ObservabilityConfig::default(),
            temp.path().to_string_lossy().to_string(),
        );
        let session_id = "sess-cancel-source";
        monitor.register(session_id, "user", "agent", "question", true);

        assert!(monitor.cancel_with_source(session_id, "client_abort"));
        let detail = monitor.get_detail(session_id).expect("session detail");
        assert_eq!(detail["session"]["cancel_source"], json!("client_abort"));
        assert_eq!(detail["session"]["status"], json!("cancelling"));
        assert!(detail["events"]
            .as_array()
            .is_some_and(|events| events.iter().any(|event| event["type"] == "cancel"
                && event["data"]["cancel_source"] == "client_abort")));

        monitor.mark_cancelled(session_id);
        let record = monitor.get_record(session_id).expect("session record");
        assert_eq!(record["status"], json!("cancelled"));
        assert_eq!(record["cancel_source"], json!("client_abort"));
        let detail = monitor.get_detail(session_id).unwrap();
        assert!(record.get("events").is_none());
        assert!(detail["events"].as_array().is_some_and(|events| events
            .iter()
            .any(|event| event["type"] == "cancelled"
                && event["data"]["cancel_source"] == "client_abort")));
    }

    #[test]
    fn service_metrics_counts_queued_sessions_separately() {
        let temp = tempdir().expect("tempdir");
        let db_path = temp.path().join("monitor-service-queued.db");
        let storage: Arc<dyn StorageBackend> =
            Arc::new(SqliteStorage::new(db_path.to_string_lossy().to_string()));
        storage.ensure_initialized().expect("initialize storage");
        let monitor = MonitorState::new(
            storage,
            ObservabilityConfig::default(),
            temp.path().to_string_lossy().to_string(),
        );

        monitor.register("sess-running", "user", "agent", "question", true);
        let queued_round = monitor.register_queued(
            "sess-queued",
            "user",
            "agent",
            "question",
            true,
            &json!({
                "summary": i18n::t("monitor.summary.queued"),
                "queue_id": "queue-test",
                "queue_ahead": 1,
                "queue_total": 2
            }),
        );
        monitor.register("sess-finished", "user", "agent", "question", true);
        monitor.mark_finished("sess-finished");
        monitor.register("sess-error", "user", "agent", "question", true);
        monitor.mark_error("sess-error", "error");
        monitor.register("sess-cancelled", "user", "agent", "question", true);
        monitor.mark_cancelled("sess-cancelled");

        let metrics = monitor.get_service_metrics(None, None);
        let active_sessions = monitor.list_sessions(true);
        let queued = active_sessions
            .iter()
            .find(|item| item["session_id"] == json!("sess-queued"))
            .expect("queued session should be visible in active monitor list");

        assert_eq!(queued_round, 1);
        assert_eq!(queued["status"], json!("queued"));
        assert_eq!(queued["stage"], json!("queued"));
        assert_eq!(metrics["active_sessions"], json!(1));
        assert_eq!(metrics["queued_sessions"], json!(1));
        assert_eq!(metrics["history_sessions"], json!(3));
        assert_eq!(metrics["finished_sessions"], json!(1));
        assert_eq!(metrics["error_sessions"], json!(1));
        assert_eq!(metrics["cancelled_sessions"], json!(1));
        assert_eq!(metrics["total_sessions"], json!(5));

        let running_round = monitor.register("sess-queued", "user", "agent", "question", true);
        let running = monitor.get_record("sess-queued").expect("running record");
        assert_eq!(running_round, 1);
        assert_eq!(running["status"], json!("running"));
        assert_eq!(running["user_rounds"], json!(1));
    }

    mod admin_window;

    #[test]
    fn llm_speed_summary_prefers_decode_output_tokens() {
        let mut events = VecDeque::new();
        events.push_back(MonitorEvent {
            event_id: 1,
            timestamp: 1.0,
            event_type: "llm_request".to_string(),
            data: json!({ "model_round": 1 }),
        });
        events.push_back(MonitorEvent {
            event_id: 2,
            timestamp: 3.0,
            event_type: "token_usage".to_string(),
            data: json!({
                "model_round": 1,
                "input_tokens": 100,
                "output_tokens": 20,
                "decode_output_tokens": 120,
                "prefill_duration_s": 0.5,
                "decode_duration_s": 2.0
            }),
        });
        let summary = llm_speed_summary_from_monitor_events(&events);
        assert_eq!(summary.decode_tokens, Some(120));
        assert_eq!(summary.decode_duration_s, Some(2.0));
        assert_eq!(summary.decode_speed_tps, Some(60.0));
    }

    #[test]
    fn log_overview_is_a_safe_metrics_only_projection() {
        let temp = tempdir().expect("tempdir");
        let db_path = temp.path().join("monitor-log-overview.db");
        let storage: Arc<dyn StorageBackend> =
            Arc::new(SqliteStorage::new(db_path.to_string_lossy().to_string()));
        storage.ensure_initialized().expect("initialize storage");
        let monitor = MonitorState::new(
            storage,
            ObservabilityConfig::default(),
            temp.path().to_string_lossy().to_string(),
        );
        monitor.register(
            "sess-log-overview",
            "private-user",
            "agent-id",
            "question",
            true,
        );
        monitor.record_event("sess-log-overview", "tool_call", &json!({ "tool": "read" }));
        monitor.record_event(
            "sess-log-overview",
            "model_request_usage",
            &json!({ "session_request_count": 3 }),
        );
        monitor.record_event(
            "sess-log-overview",
            "llm_request",
            &json!({ "model_round": 1 }),
        );
        monitor.record_event(
            "sess-log-overview",
            "llm_output",
            &json!({
                "model_round": 1,
                "usage": {
                    "input_tokens": 120,
                    "output_tokens": 30
                },
                "decode_output_tokens": 30,
                "prefill_duration_s": 0.5,
                "decode_duration_s": 1.5
            }),
        );
        let detail = monitor
            .get_detail("sess-log-overview")
            .expect("monitor detail");
        assert_eq!(
            detail["session"]["prefill_speed_tps"],
            json!(240.0),
            "monitor events must retain one measured request"
        );

        let overview = monitor
            .get_log_overview("sess-log-overview")
            .expect("log overview");
        let object = overview.as_object().expect("overview object");
        assert_eq!(object["session_id"], json!("sess-log-overview"));
        assert_eq!(object["agent_id"], json!("agent-id"));
        assert_eq!(object["tool_calls"], json!(1));
        assert_eq!(object["quota_used"], json!(3));
        assert!(object["event_total"]
            .as_u64()
            .is_some_and(|total| total >= 4));
        assert_eq!(object["prefill_speed_tps"], json!(240.0));
        assert_eq!(object["decode_speed_tps"], json!(20.0));
        assert!(!object.contains_key("trace_id"));
        assert!(!object.contains_key("user_id"));
        assert!(!object.contains_key("events"));
        assert!(!object.contains_key("is_admin"));
        assert!(!object.contains_key("log_profile"));
    }

    #[test]
    fn workspace_usage_dir_name_filters_hidden_cache_dirs() {
        assert!(!is_workspace_usage_dir_name(""));
        assert!(!is_workspace_usage_dir_name(".cache"));
        assert!(!is_workspace_usage_dir_name(".fontconfig"));
        assert!(!is_workspace_usage_dir_name("cache.dir"));
        assert!(is_workspace_usage_dir_name("admin"));
        assert!(is_workspace_usage_dir_name("zhang__c__1"));
        assert!(is_workspace_usage_dir_name("worker_agent"));
    }

    #[test]
    fn workspace_usage_incremental_scan_respects_batch_size() {
        let temp = tempdir().expect("tempdir");
        let alpha = temp.path().join("alpha");
        let beta = temp.path().join("beta");
        let gamma = temp.path().join("gamma");
        fs::create_dir_all(&alpha).expect("create alpha");
        fs::create_dir_all(&beta).expect("create beta");
        fs::create_dir_all(&gamma).expect("create gamma");
        fs::write(alpha.join("a.txt"), vec![b'a'; 3]).expect("write alpha");
        fs::write(beta.join("b.txt"), vec![b'b'; 5]).expect("write beta");
        fs::write(gamma.join("c.txt"), vec![b'c'; 7]).expect("write gamma");

        let user_dirs = vec![
            ("alpha".to_string(), alpha),
            ("beta".to_string(), beta),
            ("gamma".to_string(), gamma),
        ];
        let mut scan_state = WorkspaceUsageScanState::default();
        update_workspace_usage_state_incremental(&mut scan_state, &user_dirs, 1);
        assert_eq!(scan_state.per_user.get("alpha").copied(), Some(3));
        assert_eq!(scan_state.per_user.get("beta").copied(), Some(0));
        assert_eq!(scan_state.per_user.get("gamma").copied(), Some(0));

        update_workspace_usage_state_incremental(&mut scan_state, &user_dirs, 1);
        assert_eq!(scan_state.per_user.get("beta").copied(), Some(5));
        assert_eq!(scan_state.per_user.get("gamma").copied(), Some(0));
    }

    #[test]
    fn finalize_user_experience_settlement_does_not_grant_quota() {
        let temp = tempdir().expect("tempdir");
        let db_path = temp.path().join("monitor-level-up.db");
        let storage: Arc<dyn StorageBackend> =
            Arc::new(SqliteStorage::new(db_path.to_string_lossy().to_string()));
        storage.ensure_initialized().expect("initialize storage");
        let user_store = UserStore::new(storage.clone());
        let user = user_store
            .create_user(
                "alice",
                None,
                "password",
                None,
                None,
                vec!["user".to_string()],
                "active",
                false,
            )
            .expect("create user");
        let today = Local::now().format("%Y-%m-%d").to_string();
        let mut seeded = storage
            .get_user_account(&user.user_id)
            .expect("load user")
            .expect("user exists");
        seeded.experience_total = 267;
        seeded.quota_balance = 10;
        seeded.quota_granted_total = 10;
        seeded.last_quota_grant_date = Some(today.clone());
        storage
            .upsert_user_account(&seeded)
            .expect("seed user account");

        let monitor = MonitorState::new(
            storage.clone(),
            ObservabilityConfig::default(),
            temp.path().to_string_lossy().to_string(),
        );
        monitor.finalize_user_experience_settlement(PendingExperienceAward {
            session_id: "missing-session".to_string(),
            user_id: user.user_id.clone(),
            user_round: 1,
            delta: 1,
            updated_time: 123.0,
        });

        let updated = storage
            .get_user_account(&user.user_id)
            .expect("reload user")
            .expect("user exists");
        assert_eq!(updated.experience_total, 268);
        assert_eq!(updated.quota_balance, 10);
        assert_eq!(updated.quota_granted_total, 10);
        assert_eq!(updated.quota_used_total, 0);
        assert_eq!(
            updated.last_quota_grant_date.as_deref(),
            Some(today.as_str())
        );
    }
    #[test]
    fn token_accounting_includes_reasoning_and_accepts_zero_context_reset() {
        assert_eq!(
            super::parse_usage_billing_tokens(&json!({"input_tokens":10,
            "output_tokens":0,"reasoning_tokens":30,"total_tokens":40})),
            40
        );
        assert_eq!(
            super::parse_usage_billing_tokens(&json!({"usage":{"reasoning_tokens":30}})),
            30
        );
        let events = VecDeque::from([
            MonitorEvent {
                event_id: 1,
                timestamp: 1.0,
                event_type: "context_usage".into(),
                data: json!({"context_tokens":100}),
            },
            MonitorEvent {
                event_id: 2,
                timestamp: 2.0,
                event_type: "context_usage".into(),
                data: json!({"context_tokens":0}),
            },
        ]);
        assert_eq!(derive_effective_context_tokens(&events), Some((0, 100)));
    }
}
