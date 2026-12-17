use crate::storage_bridge::*;
use crate::storage_records::*;
use anyhow::Result;
use serde_json::Value;
use std::collections::HashMap;

/// Bounded read window for an atomic canonical thread snapshot.
///
/// The snapshot is retained for execution/native recovery; web pages use display views. An
/// unbounded read on a million-row thread can exhaust memory. Every
/// reader therefore materializes only the MOST RECENT `max_turns` turns (plus
/// their completed items, independently capped) and reports whether older
/// data was dropped. `before_turn_index` pages strictly older windows.
#[derive(Debug, Clone)]
pub struct ThreadSnapshotWindow {
    /// Maximum number of trailing turns to return (ordered by user turn).
    pub max_turns: usize,
    /// Hard cap on item rows materialized across the selected turns.
    pub max_items: usize,
    /// Exclusive upper bound: only turns with `user_turn_index < this` are read.
    pub before_turn_index: Option<i64>,
}

impl ThreadSnapshotWindow {
    pub const MAX_TURNS: usize = 200;
    pub const MAX_ITEMS: usize = 20_000;

    /// Clamp caller input into safe bounds, always preserving the tail window.
    pub fn clamped(mut self) -> Self {
        self.max_turns = self.max_turns.clamp(1, Self::MAX_TURNS);
        self.max_items = self.max_items.clamp(1, Self::MAX_ITEMS);
        self
    }
}

impl Default for ThreadSnapshotWindow {
    fn default() -> Self {
        Self {
            max_turns: Self::MAX_TURNS,
            max_items: Self::MAX_ITEMS,
            before_turn_index: None,
        }
    }
}

/// Domain-scoped storage abstractions for persistent runtime data.

/// Storage backend lifecycle and schema readiness checks.
pub trait StorageLifecycle {
    fn ensure_initialized(&self) -> Result<()>;
    /// Roll forward time partitions covering the current window (PostgreSQL
    /// only; other backends keep whole-table storage and do nothing).
    fn ensure_time_partitions_current(&self) -> Result<()> {
        let _ = self;
        Ok(())
    }
    /// Emit a WARN log for the worst statements recorded by the backend's
    /// query statistics (PostgreSQL pg_stat_statements; no-op elsewhere).
    fn report_slow_queries(&self) -> Result<()> {
        let _ = self;
        Ok(())
    }
}

/// Persistent metadata key/value store.
pub trait MetaStore {
    fn get_meta(&self, key: &str) -> Result<Option<String>>;
    fn set_meta(&self, key: &str, value: &str) -> Result<()>;
    /// Atomically replace a metadata value only when its current value matches
    /// `expected`. `None` represents a missing key. The replacement is removed
    /// when `value` is `None`.
    fn compare_and_swap_meta(
        &self,
        key: &str,
        expected: Option<&str>,
        value: Option<&str>,
    ) -> Result<bool>;
    fn list_meta_prefix(&self, prefix: &str) -> Result<Vec<(String, String)>>;
    fn delete_meta_prefix(&self, prefix: &str) -> Result<usize>;
}

/// Chat, tool, and artifact log storage.
///
/// Model input is derived from ThreadLog message Items (including hidden
/// internal rows). No duplicate conversation history is stored.
pub trait ConversationLogStore {
    fn append_chat(&self, user_id: &str, payload: &Value) -> Result<()>;
    fn append_tool_log(&self, user_id: &str, payload: &Value) -> Result<()>;
    fn append_artifact_log(&self, user_id: &str, payload: &Value) -> Result<()>;
    fn load_artifact_logs(&self, user_id: &str, session_id: &str, limit: i64)
        -> Result<Vec<Value>>;
}

/// Durable thread timeline storage.  The timeline is intentionally separate
/// from the short lived stream event buffer: turns are the pagination unit and
/// items are stable, idempotently replaceable records.
pub trait ThreadLogStore {
    /// Bidirectional keyset window; `before` and `after` are mutually exclusive.
    fn thread_view_window(
        &self,
        user_id: &str,
        session_id: &str,
        kind: &str,
        before: Option<i64>,
        after: Option<i64>,
        root_turn_id: Option<&str>,
        limit: usize,
    ) -> Result<crate::thread_view::ThreadViewPage>;
    /// Presentation pages select only precomputed, bounded summaries.
    fn thread_view_page(
        &self,
        user_id: &str,
        session_id: &str,
        kind: &str,
        before: Option<i64>,
        limit: usize,
    ) -> Result<crate::thread_view::ThreadViewPage>;
    fn thread_view_trajectory_page(
        &self,
        user_id: &str,
        session_id: &str,
        before: Option<i64>,
        root_turn_id: Option<&str>,
        limit: usize,
    ) -> Result<crate::thread_view::ThreadViewPage> {
        let _ = root_turn_id;
        self.thread_view_page(user_id, session_id, "trajectory", before, limit)
    }
    fn thread_view_changes(
        &self,
        user_id: &str,
        session_id: &str,
        after: i64,
    ) -> Result<crate::thread_view::ThreadViewChanges>;
    fn thread_body_page(
        &self,
        user_id: &str,
        session_id: &str,
        body_id: &str,
        revision: i64,
        cursor: i64,
    ) -> Result<crate::thread_view::ThreadBodyPage>;
    fn thread_view_search(
        &self,
        user_id: &str,
        session_id: &str,
        query: &str,
    ) -> Result<crate::thread_view::ThreadSearchPage>;
    /// Offline/background seek rebuild; never invoked by a presentation read.
    fn rebuild_thread_view_page(
        &self,
        user_id: &str,
        session_id: &str,
        after: i64,
    ) -> Result<(i64, bool)>;
    fn pending_thread_view_rebuilds(&self) -> Result<Vec<(String, String, i64)>>;
    /// Bounded quoted background: visible user/assistant text from recent root user turns.
    /// Implementations truncate text in SQL before materializing rows.
    fn load_subagent_context(
        &self,
        user_id: &str,
        session_id: &str,
        turns: i64,
    ) -> Result<Vec<Value>>;

    /// Build a bounded model-context projection from durable Turn/Item rows.
    /// Implementations keep pagination in the storage layer; callers never
    /// reconstruct context by replaying stream events.
    /// Atomically fork all durable records through a root round into an empty thread.
    /// Identities are session-scoped and remain stable within the copied graph.
    fn fork_thread_log(
        &self,
        user_id: &str,
        source_session_id: &str,
        target_session_id: &str,
        through_round: i64,
    ) -> Result<()>;
    fn load_thread_context_items(
        &self,
        user_id: &str,
        session_id: &str,
        limit: i64,
        include_internal: bool,
    ) -> Result<Vec<Value>>;
    /// User-visible message projection ordered by durable Item creation sequence.
    fn list_thread_visible_messages(
        &self,
        user_id: &str,
        session_id: &str,
        before_seq: Option<i64>,
        limit: i64,
    ) -> Result<Vec<Value>>;

    /// Execution history excludes queued turns and the current turn's admission
    /// message. The executor appends the fully prepared current input once.
    fn load_thread_execution_context(
        &self,
        user_id: &str,
        session_id: &str,
        turn_id: &str,
        limit: i64,
    ) -> Result<Vec<Value>>;

    /// The newest committed compaction checkpoint of a thread, reduced to the
    /// summary the model really received plus its identity.
    ///
    /// This is deliberately not "read the model context and find the summary":
    /// that costs a full context read and fails once the input is over its
    /// budget. One checkpoint record is enough, and it is the only thing that
    /// can say whether a thread's visible history is still a summary.
    ///
    /// Backends that cannot answer return `Ok(None)`; callers then show
    /// nothing instead of guessing from the thread's `compacted` flag.
    fn latest_compaction_checkpoint(
        &self,
        user_id: &str,
        session_id: &str,
    ) -> Result<Option<crate::thread_store::LatestCompactionCheckpoint>> {
        let _ = (user_id, session_id);
        Ok(None)
    }

    fn find_thread_turn_id(
        &self,
        user_id: &str,
        session_id: &str,
        user_turn_index: i64,
    ) -> Result<Option<String>>;
    /// Atomically allocate a root user round or an execution attached to an existing root.
    fn accept_thread_turn(&self, user_id: &str, session_id: &str, input: &Value) -> Result<Value>;
    /// Update a turn and settle its visible bubble / unfinished items in one
    /// transaction. Returns true when the call allocated at least one durable
    /// change (turn status change, user bubble sync, or settled terminal items).
    /// An unchanged turn is a no-op: Ok(false) with no change_seq advance.
    fn update_thread_turn(
        &self,
        user_id: &str,
        session_id: &str,
        turn_id: &str,
        status: &str,
        summary: &str,
        payload: &Value,
    ) -> Result<bool>;
    /// Indexed, bounded identities only; used to settle active/waiting turns
    /// without loading conversation payloads or scanning completed history.
    fn list_thread_turn_ids_by_status(
        &self,
        user_id: &str,
        session_id: &str,
        status: &str,
        limit: usize,
    ) -> Result<Vec<String>>;
    fn append_thread_item(&self, user_id: &str, payload: &Value) -> Result<()>;
    /// Return a committed change receipt; an idempotent no-op returns None.
    fn commit_thread_item(&self, user_id: &str, payload: &Value) -> Result<Option<Value>>;
    fn list_thread_turns(
        &self,
        user_id: &str,
        session_id: &str,
        before_user_turn: Option<i64>,
        limit: i64,
    ) -> Result<Vec<Value>>;
    /// Return the durable user-turn and item totals without materializing the timeline.
    fn get_thread_log_counts(
        &self,
        user_id: &str,
        session_id: &str,
        include_internal: bool,
    ) -> Result<(i64, i64)>;
    fn latest_thread_user_round_by_session(&self, session_id: &str) -> Result<i64>;
    /// Privileged administration projection: the first visible user question
    /// text for each requested thread, read from canonical history. Diagnostic
    /// persistence never stores questions, so administration reads them here
    /// instead. Callers must authorize administration before invoking.
    fn thread_first_user_questions(
        &self,
        session_ids: &[String],
    ) -> Result<HashMap<String, String>>;
    /// Privileged administration projection: latest assistant response timing
    /// aggregates for each requested thread. Used to backfill speed metrics
    /// that older diagnostic monitor records never persisted. Callers must
    /// authorize administration before invoking.
    fn thread_latest_speed_totals(
        &self,
        session_ids: &[String],
    ) -> Result<HashMap<String, ThreadSpeedTotals>>;
    /// Return the durable user-turn tail and ThreadLog change cursor for each
    /// requested session in one batch. The result is bounded by the supplied
    /// session ids and is used by the session catalog so detached threads
    /// retain their terminal state, round number and replay watermark.
    fn thread_turn_tails(
        &self,
        user_id: &str,
        session_ids: &[String],
    ) -> Result<HashMap<String, ThreadTurnTail>>;
    fn get_thread_turn(
        &self,
        user_id: &str,
        session_id: &str,
        turn_id: &str,
        after: i64,
        limit: i64,
        include_internal: bool,
    ) -> Result<Option<Value>>;
    /// Read a bounded item page from one turn using an exclusive keyset
    /// cursor. `before` returns the page immediately older than the cursor,
    /// while `after` returns the page immediately newer than it. Results are
    /// chronological; absent cursors start at the beginning of the turn.
    fn get_thread_turn_page(
        &self,
        user_id: &str,
        session_id: &str,
        turn_id: &str,
        before: Option<i64>,
        after: Option<i64>,
        limit: i64,
        include_internal: bool,
    ) -> Result<Option<Value>>;
    /// Read one stable Item by identity for long-content hydration and other
    /// targeted projections. Ownership and visibility are enforced in the
    /// storage query; callers use stable Item IDs.
    fn get_thread_item(
        &self,
        user_id: &str,
        session_id: &str,
        item_id: &str,
        include_internal: bool,
    ) -> Result<Option<Value>>;
    /// Persist one immutable user feedback decision on a visible assistant
    /// Item. Returns None when a decision was already recorded.
    fn set_thread_item_feedback(
        &self,
        user_id: &str,
        session_id: &str,
        item_id: &str,
        vote: &str,
    ) -> Result<Option<Value>>;
    fn list_thread_changes(
        &self,
        user_id: &str,
        session_id: &str,
        after_seq: i64,
        limit: i64,
    ) -> Result<Vec<Value>>;
    /// Internal recovery projection; callers must perform authorization before invoking.
    fn list_thread_changes_by_session(
        &self,
        session_id: &str,
        after_seq: i64,
        limit: i64,
    ) -> Result<Vec<Value>>;
    /// Return the latest durable ThreadLog change cursor without materializing changes.
    fn latest_thread_change_seq_by_session(&self, session_id: &str) -> Result<i64>;
    /// Atomic thread snapshot for v2 resume (根治方案 I5): cursor, turns,
    /// items and text blocks read inside one transaction so a concurrent
    /// commit can never produce a torn projection.
    ///
    /// Readers are always BOUNDED: implementations return the trailing
    /// [`ThreadSnapshotWindow`] tail plus `truncated`/`has_older` metadata, so a
    /// million-row thread can never materialize unbounded.
    fn thread_snapshot(&self, user_id: &str, session_id: &str) -> Result<Value>;

    /// Tail-windowed snapshot. Default forwards to `thread_snapshot` (itself
    /// bounded) so backends that never specialized the window stay correct.
    fn thread_snapshot_window(
        &self,
        user_id: &str,
        session_id: &str,
        window: &ThreadSnapshotWindow,
    ) -> Result<Value> {
        let _ = window;
        self.thread_snapshot(user_id, session_id)
    }
    fn thread_preview_snapshot(&self, user_id: &str, session_id: &str) -> Result<Value> {
        self.thread_snapshot(user_id, session_id)
    }
    /// Preview snapshot with an explicit (paged) window.
    ///
    /// Inspection surfaces page a long thread instead of loading its tail
    /// once: `before_turn_index` walks strictly older windows, and previews
    /// carry bounded `preview_json` payloads rather than full item bodies.
    fn thread_preview_snapshot_window(
        &self,
        user_id: &str,
        session_id: &str,
        window: &ThreadSnapshotWindow,
    ) -> Result<Value> {
        let _ = window;
        self.thread_snapshot_window(user_id, session_id, window)
    }
    fn delete_thread_log_by_session(&self, user_id: &str, session_id: &str) -> Result<i64>;
}

/// Persisted log footprint split by where the bytes come from. Thread logs are
/// the durable transcript/event history of agent threads; diagnostic logs are
/// the bounded operational records (tool metrics, monitor sessions, stream
/// events, artifact logs) that the admin log cleanup owns.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LogUsage {
    pub thread_bytes: u64,
    pub diagnostic_bytes: u64,
}

impl LogUsage {
    pub fn total(&self) -> u64 {
        self.thread_bytes.saturating_add(self.diagnostic_bytes)
    }
}

/// Log usage, statistics, and cleanup storage.
pub trait LogStatsStore {
    fn get_user_chat_stats(&self) -> Result<HashMap<String, HashMap<String, i64>>>;
    fn get_user_tool_stats(&self) -> Result<HashMap<String, HashMap<String, i64>>>;
    fn get_tool_usage_stats(
        &self,
        since_time: Option<f64>,
        until_time: Option<f64>,
    ) -> Result<HashMap<String, i64>>;
    fn get_tool_session_usage(
        &self,
        tool: &str,
        since_time: Option<f64>,
        until_time: Option<f64>,
    ) -> Result<Vec<HashMap<String, Value>>>;
    fn get_log_usage(&self) -> Result<LogUsage>;
    fn delete_logs_by_time_range(
        &self,
        start_time: f64,
        end_time: f64,
    ) -> Result<HashMap<String, i64>>;
    fn delete_thread_logs_by_user(&self, user_id: &str) -> Result<i64>;
    fn delete_tool_logs(&self, user_id: &str) -> Result<i64>;
    fn delete_tool_logs_by_session(&self, user_id: &str, session_id: &str) -> Result<i64>;
    fn delete_artifact_logs(&self, user_id: &str) -> Result<i64>;
    fn delete_artifact_logs_by_session(&self, user_id: &str, session_id: &str) -> Result<i64>;
    /// Tombstone for a user-deleted session: its durable logs are purged once
    /// the grace window elapses instead of at deletion time.
    fn mark_deleted_session_log_grace(
        &self,
        user_id: &str,
        session_id: &str,
        deleted_at: f64,
    ) -> Result<()>;
    /// Tombstones whose grace window fully elapsed (`deleted_at <= cutoff`),
    /// returned as `(user_id, session_id)` pairs.
    fn list_expired_deleted_session_log_grace(
        &self,
        cutoff: f64,
        limit: i64,
    ) -> Result<Vec<(String, String)>>;
    fn delete_deleted_session_log_grace(&self, user_id: &str, session_id: &str) -> Result<()>;
    /// O(1) read of the per-user usage summary maintained by
    /// `reconcile_user_usage`. Returns `(chat_records, tool_records)` keyed by
    /// user id. Never scans the underlying log tables.
    fn get_user_usage_summary(&self) -> Result<HashMap<String, (i64, i64)>>;
    /// Reconcile the usage summary against the log tables. `full=true`
    /// recomputes every user from scratch; `full=false` aggregates only rows
    /// past the stored watermarks. Runs on the maintenance path only.
    fn reconcile_user_usage(&self, full: bool) -> Result<()>;
}

/// Runtime monitor record storage.
pub trait MonitorStore {
    fn upsert_monitor_record(&self, payload: &Value) -> Result<()>;
    fn get_monitor_record(&self, session_id: &str) -> Result<Option<Value>>;
    fn get_monitor_session_stats(&self, session_id: &str) -> Result<Option<MonitorSessionStats>> {
        Ok(self
            .get_monitor_record(session_id)?
            .as_ref()
            .map(MonitorSessionStats::from_payload))
    }
    fn load_monitor_records_by_session_ids(&self, session_ids: &[String]) -> Result<Vec<Value>> {
        let mut records = Vec::with_capacity(session_ids.len());
        for session_id in session_ids {
            if let Some(record) = self.get_monitor_record(session_id)? {
                records.push(record);
            }
        }
        Ok(records)
    }
    fn load_monitor_records(&self) -> Result<Vec<Value>>;
    fn load_recent_monitor_records(&self, limit: i64) -> Result<Vec<Value>> {
        if limit <= 0 {
            return Ok(Vec::new());
        }
        let mut records = self.load_monitor_records()?;
        records.sort_by(|left, right| {
            monitor_record_updated_time(right).total_cmp(&monitor_record_updated_time(left))
        });
        records.truncate(limit as usize);
        Ok(records)
    }
    fn load_monitor_records_by_user(
        &self,
        user_id: &str,
        statuses: Option<&[&str]>,
        since_time: Option<f64>,
        limit: i64,
    ) -> Result<Vec<Value>> {
        let cleaned_user = user_id.trim();
        if cleaned_user.is_empty() || limit <= 0 {
            return Ok(Vec::new());
        }
        let status_set = statuses
            .unwrap_or(&[])
            .iter()
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
            .collect::<std::collections::HashSet<_>>();
        let since_time = since_time.filter(|value| value.is_finite() && *value > 0.0);

        let mut records = self
            .load_monitor_records()?
            .into_iter()
            .filter(|record| {
                record
                    .get("user_id")
                    .and_then(Value::as_str)
                    .map(|value| value.trim() == cleaned_user)
                    .unwrap_or(false)
            })
            .filter(|record| {
                if status_set.is_empty() {
                    return true;
                }
                record
                    .get("status")
                    .and_then(Value::as_str)
                    .map(|value| status_set.contains(value.trim()))
                    .unwrap_or(false)
            })
            .filter(|record| {
                let Some(since) = since_time else {
                    return true;
                };
                monitor_record_updated_time(record) >= since
            })
            .collect::<Vec<_>>();
        records.sort_by(|left, right| {
            monitor_record_updated_time(right).total_cmp(&monitor_record_updated_time(left))
        });
        records.truncate(limit as usize);
        Ok(records)
    }
    fn sum_monitor_consumed_tokens_by_user(&self, user_id: &str) -> Result<i64> {
        let cleaned_user = user_id.trim();
        if cleaned_user.is_empty() {
            return Ok(0);
        }
        Ok(self
            .load_monitor_records()?
            .into_iter()
            .filter(|record| {
                record
                    .get("user_id")
                    .and_then(Value::as_str)
                    .is_some_and(|value| value.trim() == cleaned_user)
            })
            .filter_map(|record| record.get("consumed_tokens").and_then(Value::as_i64))
            .fold(0_i64, |total, value| total.saturating_add(value.max(0))))
    }
    fn delete_monitor_record(&self, session_id: &str) -> Result<()>;
    fn delete_monitor_records_by_user(&self, user_id: &str) -> Result<i64>;
    /// Quota credits spent per local calendar day (`YYYY-MM-DD`), oldest
    /// first. One credit is charged per admitted model request, so this is the
    /// credits a user spends, not the tokens they move. A session's accumulated
    /// credits land on the day it was last active, since there is no per-day
    /// credit ledger. Idle days are omitted.
    fn sum_monitor_quota_used_by_day(
        &self,
        user_id: &str,
        since_at: f64,
    ) -> Result<Vec<(String, i64)>>;
}

/// Session concurrency lock storage.
///
/// `try_acquire_session_lock` 颁发一次性 `lock_token`；`touch`/`release` 只作用于
/// 同代次行，过期被接管后旧持有者的迟到操作不会删除或续期新持有者的锁。
pub trait SessionLockStore {
    fn try_acquire_session_lock(
        &self,
        session_id: &str,
        user_id: &str,
        agent_id: &str,
        ttl_s: f64,
        max_sessions: i64,
    ) -> Result<SessionLockStatus>;
    /// 续期自己这一代锁；返回 false 表示锁已丢失（过期被接管或被管理面清除）。
    fn touch_session_lock(&self, session_id: &str, lock_token: &str, ttl_s: f64) -> Result<bool>;
    /// 释放自己这一代锁；代次不匹配时不做任何事。
    fn release_session_lock(&self, session_id: &str, lock_token: &str) -> Result<()>;
    /// 管理面强删：销毁线程数据等场景显式清除任意代次的锁行，不是执行结束路径。
    fn force_release_session_lock(&self, session_id: &str) -> Result<()>;
    fn delete_session_locks_by_user(&self, user_id: &str) -> Result<i64>;
    fn count_session_locks(&self) -> Result<i64>;
    fn list_session_locks_by_user(&self, user_id: &str) -> Result<Vec<SessionLockRecord>>;
}

/// Cross-process ownership for a locally opened thread. This is separate from
/// `session_locks`, which protects a running model turn.
pub trait ThreadOpenLeaseStore {
    fn try_acquire_thread_open_lease(
        &self,
        session_id: &str,
        user_id: &str,
        owner_instance_id: &str,
        client_kind: &str,
        ttl_s: f64,
    ) -> Result<ThreadOpenLeaseStatus> {
        let _ = (
            self,
            session_id,
            user_id,
            owner_instance_id,
            client_kind,
            ttl_s,
        );
        Ok(ThreadOpenLeaseStatus::Busy)
    }
    /// 显式接管本地 UI 的写入租约，保留正在执行的 session lock。
    fn takeover_thread_open_lease(
        &self,
        session_id: &str,
        user_id: &str,
        owner_instance_id: &str,
        client_kind: &str,
        ttl_s: f64,
    ) -> Result<ThreadOpenLeaseStatus> {
        let _ = (
            self,
            session_id,
            user_id,
            owner_instance_id,
            client_kind,
            ttl_s,
        );
        Ok(ThreadOpenLeaseStatus::Busy)
    }
    fn touch_thread_open_lease(
        &self,
        session_id: &str,
        owner_instance_id: &str,
        fencing_token: u64,
        ttl_s: f64,
    ) -> Result<bool> {
        let _ = (self, session_id, owner_instance_id, fencing_token, ttl_s);
        Ok(false)
    }
    fn release_thread_open_lease(
        &self,
        session_id: &str,
        owner_instance_id: &str,
        fencing_token: u64,
    ) -> Result<bool> {
        let _ = (self, session_id, owner_instance_id, fencing_token);
        Ok(false)
    }
    /// 本地用户显式强制终止时撤销任意实例的打开租约。执行锁由调用方先清除，
    /// 因此本方法返回后新实例即可取得一个全新的 fencing token。
    fn force_release_thread_open_lease(&self, session_id: &str, user_id: &str) -> Result<bool> {
        let _ = (self, session_id, user_id);
        Ok(false)
    }
    fn get_thread_open_lease(
        &self,
        session_id: &str,
        user_id: &str,
    ) -> Result<Option<ThreadOpenLeaseRecord>> {
        let _ = (self, session_id, user_id);
        Ok(None)
    }
    /// 启动清扫：删除所有过期租约，并释放同一 `client_kind` 下非
    /// `owner_instance_id` 持有的租约。
    ///
    /// 只允许在“该 client_kind 在本机保证单实例”的调用方使用（桌面版由
    /// 单实例锁保证）。崩溃/强杀后上一进程来不及释放租约，若不清扫，线程
    /// 要等 15 秒 TTL 才能重新打开；多开语义的客户端（命令行）不得调用。
    fn purge_thread_open_leases(&self, client_kind: &str, owner_instance_id: &str) -> Result<i64> {
        let _ = (self, client_kind, owner_instance_id);
        Ok(0)
    }
}

/// Agent thread, task queue, and stream event storage.
pub trait AgentRuntimeStore {
    fn claim_agent_task(&self, task_id: &str, now: f64) -> Result<bool>;
    fn promote_agent_task(&self, task_id: &str, now: f64) -> Result<bool>;
    /// Rewrite the dispatch rank (retry_at) of not-yet-started tasks to the given
    /// order; returns how many rows were re-ranked.
    fn reorder_agent_tasks(&self, task_ids: &[String], now: f64) -> Result<usize>;
    fn update_agent_task_queue_payload(&self, task_id: &str, payload: &Value) -> Result<bool>;
    fn set_session_lock_suspended(
        &self,
        session_id: &str,
        suspended: bool,
        max_active: i64,
    ) -> Result<bool>;
    fn insert_agent_task(&self, record: &AgentTaskRecord) -> Result<()>;
    /// Atomic insert-only admission with per-thread backpressure and retry idempotency.
    fn insert_agent_message_task(&self, record: &AgentTaskRecord, pending_limit: i64)
        -> Result<()>;
    fn get_agent_task(&self, task_id: &str) -> Result<Option<AgentTaskRecord>>;
    fn list_pending_agent_tasks(&self, limit: i64) -> Result<Vec<AgentTaskRecord>>;
    /// Earliest pending or retry task deadline, including future retries. A
    /// dispatcher may sleep until this instant only when no task is due.
    fn next_agent_task_retry_at(&self) -> Result<Option<f64>>;
    fn count_pending_agent_tasks(&self) -> Result<i64>;
    fn count_pending_agent_tasks_ahead(
        &self,
        retry_at: f64,
        created_at: f64,
        task_id: &str,
    ) -> Result<i64>;
    fn list_agent_tasks_by_thread(
        &self,
        thread_id: &str,
        status: Option<&str>,
        limit: i64,
    ) -> Result<Vec<AgentTaskRecord>>;
    /// 一个用户的非终态任务行（`pending` / `retry` / `running`），最近更新的
    /// 在前。目录投影与启动清扫靠它一次读完「还有谁在等队列」，不必按线程逐
    /// 个查询。
    fn list_user_agent_tasks_in_statuses(
        &self,
        user_id: &str,
        statuses: &[&str],
        limit: i64,
    ) -> Result<Vec<AgentTaskRecord>>;
    fn update_agent_task_status(&self, params: UpdateAgentTaskStatusParams<'_>) -> Result<()>;
    fn get_max_stream_event_id(&self, session_id: &str) -> Result<i64>;
    fn append_stream_event(
        &self,
        session_id: &str,
        user_id: &str,
        event_id: i64,
        payload: &Value,
    ) -> Result<()>;
    fn load_stream_events(
        &self,
        session_id: &str,
        after_event_id: i64,
        limit: i64,
    ) -> Result<Vec<Value>>;
    fn load_recent_stream_events(&self, session_id: &str, limit: i64) -> Result<Vec<Value>>;
    /// Return the highest model action ordinal for one visible user round.
    fn max_session_model_round(&self, session_id: &str, user_round: i64) -> Result<i64>;
    fn load_session_workflow_events(
        &self,
        session_id: &str,
        from_user_round: i64,
        to_user_round: i64,
    ) -> Result<Vec<Value>>;
    /// Load a bounded, stable event-id ordered page of workflow events.
    fn load_session_workflow_events_page(
        &self,
        session_id: &str,
        from_user_round: i64,
        to_user_round: i64,
        offset: i64,
        limit: i64,
    ) -> Result<Vec<Value>>;
    fn count_session_workflow_events(
        &self,
        session_id: &str,
        from_user_round: i64,
        to_user_round: i64,
    ) -> Result<i64>;
    fn delete_stream_events_before(&self, before_time: f64) -> Result<i64>;
    fn delete_stream_events_by_user(&self, user_id: &str) -> Result<i64>;
    fn delete_stream_events_by_session(&self, session_id: &str) -> Result<i64>;
    /// Fold a finished user round: drop persisted streaming rows of the given
    /// event types (e.g. `llm_output_delta`). The final text is durable in
    /// ThreadLog; delta rows only serve in-flight replay.
    fn delete_stream_events_by_round(
        &self,
        session_id: &str,
        user_round: i64,
        event_types: &[&str],
    ) -> Result<i64>;
}

/// Vector knowledge document storage.
pub trait VectorDocumentStore {
    fn upsert_vector_document(&self, record: &VectorDocumentRecord) -> Result<()>;
    fn get_vector_document(
        &self,
        owner_id: &str,
        base_name: &str,
        doc_id: &str,
    ) -> Result<Option<VectorDocumentRecord>>;
    fn list_vector_document_summaries(
        &self,
        owner_id: &str,
        base_name: &str,
    ) -> Result<Vec<VectorDocumentSummaryRecord>>;
    fn delete_vector_document(&self, owner_id: &str, base_name: &str, doc_id: &str)
        -> Result<bool>;
    fn delete_vector_documents_by_base(&self, owner_id: &str, base_name: &str) -> Result<i64>;
    fn upsert_vector_chunk_embeddings(&self, records: &[VectorChunkEmbeddingRecord]) -> Result<()>;
    fn list_vector_chunk_embeddings(
        &self,
        owner_id: &str,
        base_name: &str,
        embedding_model: &str,
        limit: i64,
    ) -> Result<Vec<VectorChunkEmbeddingRecord>>;
    fn delete_vector_chunk_embedding(&self, chunk_id: &str) -> Result<bool>;
    fn delete_vector_chunk_embeddings_by_doc(
        &self,
        owner_id: &str,
        base_name: &str,
        doc_id: &str,
    ) -> Result<i64>;
    fn delete_vector_chunk_embeddings_by_base(
        &self,
        owner_id: &str,
        base_name: &str,
    ) -> Result<i64>;
}

/// Long-term memory settings, records, fragments, hits, and jobs storage.
pub trait MemoryRecordStore {
    fn get_memory_enabled(&self, user_id: &str) -> Result<Option<bool>>;
    fn set_memory_enabled(&self, user_id: &str, enabled: bool) -> Result<()>;
    fn load_memory_settings(&self) -> Result<Vec<HashMap<String, Value>>>;
    fn upsert_memory_record(
        &self,
        user_id: &str,
        session_id: &str,
        summary: &str,
        max_records: i64,
        now_ts: f64,
    ) -> Result<()>;
    fn load_memory_records(
        &self,
        user_id: &str,
        limit: i64,
        order_desc: bool,
    ) -> Result<Vec<HashMap<String, Value>>>;
    fn get_memory_record_stats(&self) -> Result<Vec<HashMap<String, Value>>>;
    fn delete_memory_record(&self, user_id: &str, session_id: &str) -> Result<i64>;
    fn delete_memory_records_by_user(&self, user_id: &str) -> Result<i64>;
    fn delete_memory_settings_by_user(&self, user_id: &str) -> Result<i64>;
    fn upsert_memory_task_log(&self, params: UpsertMemoryTaskLogParams<'_>) -> Result<()>;
    fn load_memory_task_logs(&self, limit: Option<i64>) -> Result<Vec<HashMap<String, Value>>>;
    fn load_memory_task_log_by_task_id(
        &self,
        task_id: &str,
    ) -> Result<Option<HashMap<String, Value>>>;
    fn delete_memory_task_log(&self, user_id: &str, session_id: &str) -> Result<i64>;
    fn delete_memory_task_logs_by_user(&self, user_id: &str) -> Result<i64>;
    fn upsert_memory_fragment(&self, record: &MemoryFragmentRecord) -> Result<()>;
    fn get_memory_fragment(
        &self,
        user_id: &str,
        agent_id: &str,
        memory_id: &str,
    ) -> Result<Option<MemoryFragmentRecord>>;
    fn list_memory_fragments(
        &self,
        user_id: &str,
        agent_id: &str,
    ) -> Result<Vec<MemoryFragmentRecord>>;
    fn get_memory_fragment_embedding(
        &self,
        user_id: &str,
        agent_id: &str,
        memory_id: &str,
        embedding_model: &str,
        content_hash: &str,
    ) -> Result<Option<MemoryFragmentEmbeddingRecord>>;
    fn upsert_memory_fragment_embedding(
        &self,
        record: &MemoryFragmentEmbeddingRecord,
    ) -> Result<()>;
    fn delete_memory_fragment_embeddings(
        &self,
        user_id: &str,
        agent_id: &str,
        memory_id: &str,
    ) -> Result<i64>;
    fn delete_memory_fragment(&self, user_id: &str, agent_id: &str, memory_id: &str)
        -> Result<i64>;
    fn insert_memory_hit(&self, record: &MemoryHitRecord) -> Result<()>;
    fn list_memory_hits(
        &self,
        user_id: &str,
        agent_id: &str,
        session_id: Option<&str>,
        limit: i64,
    ) -> Result<Vec<MemoryHitRecord>>;
    fn list_memory_hit_counts(&self, user_id: &str, agent_id: &str)
        -> Result<HashMap<String, i64>>;
    fn has_memory_hit_event(
        &self,
        user_id: &str,
        agent_id: &str,
        memory_id: &str,
        session_id: &str,
        round_id: Option<&str>,
        query_text: Option<&str>,
    ) -> Result<bool>;
    fn upsert_memory_job(&self, record: &MemoryJobRecord) -> Result<()>;
    fn list_memory_jobs(
        &self,
        user_id: &str,
        agent_id: &str,
        limit: i64,
    ) -> Result<Vec<MemoryJobRecord>>;
}

/// Benchmark run, attempt, and aggregate storage.
pub trait BenchmarkStore {
    fn create_benchmark_run(&self, payload: &Value) -> Result<()>;
    fn update_benchmark_run(&self, run_id: &str, payload: &Value) -> Result<()>;
    fn upsert_benchmark_attempt(&self, run_id: &str, payload: &Value) -> Result<()>;
    fn upsert_benchmark_task_aggregate(&self, run_id: &str, payload: &Value) -> Result<()>;
    fn load_benchmark_runs(
        &self,
        user_id: Option<&str>,
        status: Option<&str>,
        model_name: Option<&str>,
        since_time: Option<f64>,
        until_time: Option<f64>,
        limit: Option<i64>,
    ) -> Result<Vec<Value>>;
    fn load_benchmark_run(&self, run_id: &str) -> Result<Option<Value>>;
    fn load_benchmark_attempts(&self, run_id: &str) -> Result<Vec<Value>>;
    fn load_benchmark_task_aggregates(&self, run_id: &str) -> Result<Vec<Value>>;
    fn delete_benchmark_run(&self, run_id: &str) -> Result<i64>;
}

/// Outcome of one orphan-log sweep pass.
#[derive(Debug, Default, Clone)]
pub struct OrphanSweepResult {
    /// Deleted row counts keyed by table name.
    pub deleted: HashMap<String, i64>,
    /// True when every interval up to the cutoff was fully drained. False
    /// means the pass spent its time budget mid-interval and the next pass
    /// resumes from the persisted watermark; it is progress, not a failure.
    pub completed: bool,
    /// Epoch seconds the sweep has fully covered. The next pass resumes from
    /// here, so a value that stops moving means rows in that interval cannot
    /// be removed.
    pub swept_until: f64,
    /// True when the pass yielded because usage reconciliation held the
    /// coordination lock. This is an expected maintenance deferral, not a
    /// storage failure; the caller should retry after a backoff.
    pub deferred: bool,
}

impl OrphanSweepResult {
    /// Total rows removed across every table.
    pub fn removed(&self) -> i64 {
        self.deleted.values().copied().sum()
    }
}

/// Retention cleanup storage.
pub trait RetentionStore {
    /// Delete ephemeral stream events created before `cutoff_epoch_s`
    /// (seconds since the Unix epoch). A cutoff <= 0 disables cleanup.
    /// User-visible chat history is durable and never deleted here.
    /// Returns deleted row counts keyed by table name.
    fn cleanup_retention(&self, cutoff_epoch_s: f64) -> Result<HashMap<String, i64>>;
    /// Delete thread/tool log rows whose session no longer exists in the
    /// durable catalog. Only rows created before `cutoff_epoch_s` are
    /// considered, so in-flight sessions are never touched, and sessions
    /// inside the deletion-grace window are preserved. Returns deleted row
    /// counts keyed by table name plus whether the sweep reached the cutoff.
    fn cleanup_orphan_session_logs(&self, cutoff_epoch_s: f64) -> Result<OrphanSweepResult>;
}

/// User, organization, token, external link, and session-scope storage.
pub trait UserAccountStore {
    /// Update identity fields without overwriting concurrent quota or experience changes.
    fn update_user_account_profile(&self, record: &UserAccountRecord) -> Result<()>;
    fn upsert_user_account(&self, record: &UserAccountRecord) -> Result<()>;
    fn upsert_user_accounts(&self, records: &[UserAccountRecord]) -> Result<()>;
    fn get_user_account(&self, user_id: &str) -> Result<Option<UserAccountRecord>>;
    fn get_user_account_by_username(&self, username: &str) -> Result<Option<UserAccountRecord>>;
    fn get_user_account_by_email(&self, email: &str) -> Result<Option<UserAccountRecord>>;
    fn list_user_accounts(
        &self,
        keyword: Option<&str>,
        unit_ids: Option<&[String]>,
        offset: i64,
        limit: i64,
    ) -> Result<(Vec<UserAccountRecord>, i64)>;
    fn add_user_experience(
        &self,
        user_id: &str,
        delta: i64,
        updated_at: f64,
    ) -> Result<UserExperienceUpdateResult>;
    fn delete_user_account(&self, user_id: &str) -> Result<i64>;
    fn list_org_units(&self) -> Result<Vec<OrgUnitRecord>>;
    fn get_org_unit(&self, unit_id: &str) -> Result<Option<OrgUnitRecord>>;
    fn upsert_org_unit(&self, record: &OrgUnitRecord) -> Result<()>;
    fn delete_org_unit(&self, unit_id: &str) -> Result<i64>;
    fn upsert_external_link(&self, record: &ExternalLinkRecord) -> Result<()>;
    fn get_external_link(&self, link_id: &str) -> Result<Option<ExternalLinkRecord>>;
    fn list_external_links(&self, include_disabled: bool) -> Result<Vec<ExternalLinkRecord>>;
    fn delete_external_link(&self, link_id: &str) -> Result<i64>;
    fn create_user_token(&self, record: &UserTokenRecord) -> Result<()>;
    fn get_user_token(&self, token: &str) -> Result<Option<UserTokenRecord>>;
    fn token_auth_snapshot(
        &self,
        token: &str,
        now: f64,
    ) -> Result<Option<(UserTokenRecord, UserAccountRecord)>> {
        let Some(record) = self.get_user_token(token)? else {
            return Ok(None);
        };
        if record.expires_at <= now {
            let _ = self.delete_user_token(&record.token);
            return Ok(None);
        }
        let Some(user) = self.get_user_account(&record.user_id)? else {
            return Ok(None);
        };
        if self
            .get_user_session_scope(&record.user_id, &record.session_scope)?
            .is_some_and(|scope| record.created_at + 0.000_001 < scope.last_login_at)
        {
            let _ = self.delete_user_token(&record.token);
            return Ok(None);
        }
        if !user.status.trim().eq_ignore_ascii_case("active") {
            return Ok(None);
        }
        Ok(Some((record, user)))
    }
    fn touch_user_token(&self, token: &str, last_used_at: f64) -> Result<()>;
    fn delete_user_token(&self, token: &str) -> Result<i64>;
    /// Delete every access token bound to a refresh-token rotation family.
    /// Used by rotation (retire the previous access token) and by reuse
    /// detection (burn the whole chain). Returns the removed row count.
    fn delete_user_tokens_by_family(&self, family_id: &str) -> Result<u64>;
    fn upsert_user_session_scope(&self, record: &UserSessionScopeRecord) -> Result<()>;
    fn get_user_session_scope(
        &self,
        user_id: &str,
        session_scope: &str,
    ) -> Result<Option<UserSessionScopeRecord>>;
}

/// Refresh-token rotation storage for local (desktop/cli) sessions.
pub trait UserRefreshTokenStore {
    /// Consume one refresh token and replace its family's access/refresh pair
    /// in one transaction. False means the token was consumed or revoked.
    fn rotate_user_refresh_token(
        &self,
        presented: &str,
        access: &UserTokenRecord,
        refresh: &UserRefreshTokenRecord,
    ) -> Result<bool>;
    fn bind_user_session_device(&self, record: &UserSessionDeviceRecord) -> Result<()>;
    fn get_user_session_device(&self, family_id: &str) -> Result<Option<UserSessionDeviceRecord>>;
    fn create_user_refresh_token(&self, record: &UserRefreshTokenRecord) -> Result<()>;
    fn get_user_refresh_token(&self, refresh_token: &str)
        -> Result<Option<UserRefreshTokenRecord>>;
    /// Flag a single refresh token as revoked; the row is kept so replaying
    /// it can be detected as reuse.
    fn revoke_refresh_token(&self, refresh_token: &str) -> Result<()>;
    /// Revoke every refresh token of one rotation family. Returns the number
    /// of newly revoked rows.
    fn revoke_refresh_token_family(&self, family_id: &str) -> Result<u64>;
    /// Revoke every live refresh-token family of one (user, session_scope)
    /// pair and delete the access tokens bound to those families. Used when a
    /// new login replaces the previous session of the same scope, so a stale
    /// family cannot be resurrected via rotation. Returns the number of newly
    /// revoked refresh tokens.
    fn revoke_refresh_token_families_by_user_scope(
        &self,
        user_id: &str,
        session_scope: &str,
    ) -> Result<u64>;
    /// Delete rows that expired before `cutoff` or that were revoked and last
    /// used before `cutoff`. Returns the removed row count.
    fn cleanup_expired_refresh_tokens(&self, cutoff: f64) -> Result<u64>;
}

/// Chat session catalog storage.
pub trait ChatSessionStore {
    /// User work catalog: exclude model-created children before counting/pagination.
    fn list_work_chat_sessions(
        &self,
        user_id: &str,
        agent_id: Option<&str>,
        status: Option<&str>,
        offset: i64,
        limit: i64,
    ) -> Result<(Vec<ChatSessionRecord>, i64)>;
    /// One page of the work catalog with the same filters, visibility and order
    /// as [`Self::list_work_chat_sessions`], but no total count.
    ///
    /// Thread lists render a bounded page and never show how many threads exist,
    /// so the catalog-wide `COUNT(*)` is pure overhead for them. Backends that
    /// can skip it override this; the default keeps the counting contract's rows
    /// so a backend that does not override stays correct.
    fn list_work_chat_sessions_page(
        &self,
        user_id: &str,
        agent_id: Option<&str>,
        status: Option<&str>,
        offset: i64,
        limit: i64,
    ) -> Result<Vec<ChatSessionRecord>> {
        Ok(self
            .list_work_chat_sessions(user_id, agent_id, status, offset, limit)?
            .0)
    }
    /// Global ownership lookup for privileged administration only.
    fn get_chat_session_owner(&self, session_id: &str) -> Result<Option<String>>;
    fn list_chat_session_titles(
        &self,
        session_owners: &[(String, String)],
    ) -> Result<HashMap<String, String>>;
    /// Resolve a bounded set of active catalog entries within one user's scope.
    fn list_active_chat_session_ids(
        &self,
        user_id: &str,
        session_ids: &[String],
    ) -> Result<Vec<String>>;
    fn upsert_chat_session(&self, record: &ChatSessionRecord) -> Result<()>;
    fn insert_chat_session_if_absent(&self, record: &ChatSessionRecord) -> Result<bool>;
    fn get_chat_session(
        &self,
        user_id: &str,
        session_id: &str,
    ) -> Result<Option<ChatSessionRecord>>;
    fn list_chat_sessions(
        &self,
        user_id: &str,
        agent_id: Option<&str>,
        parent_session_id: Option<&str>,
        offset: i64,
        limit: i64,
    ) -> Result<(Vec<ChatSessionRecord>, i64)>;
    /// Count child threads grouped by parent session for one user. Only parents
    /// present in the result are returned; missing parents simply have no child.
    fn count_child_chat_sessions(
        &self,
        user_id: &str,
        parent_session_ids: &[String],
    ) -> Result<Vec<(String, i64)>>;
    /// Threads filtered by status, one bounded page at a time.
    ///
    /// An `archived` listing is ordered by archive time (most recently archived
    /// first) because it is a history surface; every other listing keeps
    /// creation order, which the thread tree relies on.
    fn list_chat_sessions_by_status(
        &self,
        user_id: &str,
        agent_id: Option<&str>,
        parent_session_id: Option<&str>,
        status: Option<&str>,
        offset: i64,
        limit: i64,
    ) -> Result<(Vec<ChatSessionRecord>, i64)>;
    /// One page of a parent thread's children in creation order, no total.
    ///
    /// The subagent dock pages through everything a parent ever spawned; it
    /// never shows a total and must not pay a per-parent `COUNT(*)` on every
    /// scroll, so this mirrors [`Self::list_chat_sessions_by_workspace_page`].
    /// Backends override it to skip the count; the default keeps the rows.
    fn list_child_chat_sessions_page(
        &self,
        user_id: &str,
        parent_session_id: &str,
        status: Option<&str>,
        offset: i64,
        limit: i64,
    ) -> Result<Vec<ChatSessionRecord>> {
        Ok(self
            .list_chat_sessions_by_status(
                user_id,
                None,
                Some(parent_session_id),
                status,
                offset,
                limit,
            )?
            .0)
    }
    fn list_chat_session_agent_ids(&self, user_id: &str) -> Result<Vec<String>>;
    /// Cheap activity rollup for one user's active threads.
    ///
    /// The desktop profile card shows a thread count, a seven-day count and the
    /// last activity stamp. Reading the whole session table to derive three
    /// numbers made the profile load scale with accumulated history; backends
    /// that can aggregate in SQL should override this.
    fn chat_thread_activity(&self, user_id: &str, since: f64) -> Result<ChatThreadActivity> {
        let (records, total) =
            self.list_chat_sessions_by_status(user_id, None, None, Some("active"), 0, 0)?;
        Ok(ChatThreadActivity::from_records(&records, total, since))
    }
    fn update_chat_session_title(
        &self,
        user_id: &str,
        session_id: &str,
        title: &str,
        updated_at: f64,
    ) -> Result<()>;
    fn touch_chat_session(
        &self,
        user_id: &str,
        session_id: &str,
        updated_at: f64,
        last_message_at: f64,
    ) -> Result<()>;
    /// Threads of one workspace, newest activity first. An empty workspace id
    /// selects the default root, including legacy NULL bindings.
    fn list_chat_sessions_by_workspace(
        &self,
        user_id: &str,
        workspace_id: &str,
        status: Option<&str>,
        offset: i64,
        limit: i64,
    ) -> Result<(Vec<ChatSessionRecord>, i64)>;
    /// One page of one workspace with the same filters, visibility and order as
    /// [`Self::list_chat_sessions_by_workspace`], but no total count.
    ///
    /// The desktop workspace tree only ever renders a page, so the
    /// workspace-wide `COUNT(*)` never reaches the user. The default keeps the
    /// counting contract's rows for backends that do not override it.
    fn list_chat_sessions_by_workspace_page(
        &self,
        user_id: &str,
        workspace_id: &str,
        status: Option<&str>,
        offset: i64,
        limit: i64,
    ) -> Result<Vec<ChatSessionRecord>> {
        Ok(self
            .list_chat_sessions_by_workspace(user_id, workspace_id, status, offset, limit)?
            .0)
    }
    /// Active thread counts grouped by workspace for one user.
    ///
    /// Counts only threads the work catalogue can list: model/subagent child
    /// threads, cron trace threads and channel conversations are excluded, so a
    /// workspace badge always matches the rows its tree actually shows.
    fn count_chat_sessions_by_workspace(&self, user_id: &str) -> Result<Vec<(String, i64)>>;
    /// Thread starts bucketed by local calendar day (`YYYY-MM-DD`), oldest
    /// first. Model-created child threads are excluded so the series matches
    /// the threads a user actually opened. Days without activity are omitted.
    fn count_chat_sessions_by_day(
        &self,
        user_id: &str,
        since_at: f64,
    ) -> Result<Vec<(String, i64)>>;
    /// Move every thread of one workspace to another (workspace deletion).
    fn reassign_chat_sessions_workspace(
        &self,
        user_id: &str,
        from_workspace: &str,
        to_workspace: &str,
        updated_at: f64,
    ) -> Result<u64>;
    fn delete_chat_session(&self, user_id: &str, session_id: &str) -> Result<i64>;
    /// Delete the durable directory and its bindings when explicitly clearing a user.
    fn delete_chat_sessions_by_user(&self, user_id: &str) -> Result<i64>;
}

/// Desktop workspace directory storage.
pub trait WorkspaceStore {
    fn upsert_workspace(&self, record: &WorkspaceRecord) -> Result<()>;
    fn get_workspace(&self, user_id: &str, workspace_id: &str) -> Result<Option<WorkspaceRecord>>;
    /// Full list ordered by sort_index then creation time.
    fn list_workspaces(&self, user_id: &str) -> Result<Vec<WorkspaceRecord>>;
    /// The workspace whose folder is this exact path, if any.
    fn find_workspace_by_root(
        &self,
        user_id: &str,
        root_path: &str,
    ) -> Result<Option<WorkspaceRecord>>;
    /// Next sort index for inserting at the end of the sidebar.
    fn next_workspace_sort_index(&self, user_id: &str) -> Result<i64>;
    fn delete_workspace(&self, user_id: &str, workspace_id: &str) -> Result<i64>;
    /// Remember the binding of a workspace that is being removed.
    ///
    /// Threads archived together with their workspace keep the `workspace_id`,
    /// so the row is gone but this snapshot still says where those threads came
    /// from and which folder to reattach them to when one is restored.
    /// Backends that do not persist the snapshot leave the archive list
    /// unlabeled instead of failing the delete.
    fn remember_workspace_binding(&self, record: &WorkspaceRecord) -> Result<()> {
        let _ = record;
        Ok(())
    }
    /// Snapshots of removed workspace bindings. Only rows still owning at least
    /// one thread are returned, so a snapshot disappears once its last thread
    /// is deleted.
    fn removed_workspace_bindings(&self, user_id: &str) -> Result<Vec<RemovedWorkspaceRecord>> {
        let _ = user_id;
        Ok(Vec::new())
    }
    /// Drop remembered snapshots whose threads are all gone.
    fn purge_unused_workspace_names(&self, user_id: &str) -> Result<()> {
        let _ = user_id;
        Ok(())
    }
}

/// Session goal durable state: one row per session, mutated by CAS on revision.
pub trait SessionGoalStore {
    fn upsert_session_goal(&self, record: &SessionGoalRecord) -> Result<()>;
    /// Compare-and-set: replace the row only when the stored revision matches
    /// `expected_revision`; `Ok(false)` means a concurrent mutation won.
    fn update_session_goal(
        &self,
        record: &SessionGoalRecord,
        expected_revision: i64,
    ) -> Result<bool>;
    fn get_session_goal(
        &self,
        user_id: &str,
        session_id: &str,
    ) -> Result<Option<SessionGoalRecord>>;
    fn list_session_goals(
        &self,
        user_id: &str,
        session_ids: &[String],
    ) -> Result<Vec<SessionGoalRecord>>;
    fn delete_session_goal(&self, user_id: &str, session_id: &str) -> Result<i64>;
}

/// User-world direct and group conversation storage.
pub trait UserWorldStore {
    fn resolve_or_create_user_world_direct_conversation(
        &self,
        user_a: &str,
        user_b: &str,
        now: f64,
    ) -> Result<UserWorldConversationRecord>;
    fn create_user_world_group(
        &self,
        owner_user_id: &str,
        group_name: &str,
        member_user_ids: &[String],
        now: f64,
    ) -> Result<UserWorldConversationRecord>;
    fn get_user_world_conversation(
        &self,
        conversation_id: &str,
    ) -> Result<Option<UserWorldConversationRecord>>;
    fn get_user_world_member(
        &self,
        conversation_id: &str,
        user_id: &str,
    ) -> Result<Option<UserWorldMemberRecord>>;
    fn list_user_world_conversations(
        &self,
        user_id: &str,
        offset: i64,
        limit: i64,
    ) -> Result<(Vec<UserWorldConversationSummaryRecord>, i64)>;
    fn list_user_world_messages(
        &self,
        conversation_id: &str,
        before_message_id: Option<i64>,
        limit: i64,
    ) -> Result<Vec<UserWorldMessageRecord>>;
    fn send_user_world_message(
        &self,
        conversation_id: &str,
        sender_user_id: &str,
        content: &str,
        content_type: &str,
        client_msg_id: Option<&str>,
        now: f64,
    ) -> Result<UserWorldSendMessageResult>;
    fn mark_user_world_read(
        &self,
        conversation_id: &str,
        user_id: &str,
        last_read_message_id: Option<i64>,
        now: f64,
    ) -> Result<Option<UserWorldReadResult>>;
    fn list_user_world_events(
        &self,
        conversation_id: &str,
        after_event_id: i64,
        limit: i64,
    ) -> Result<Vec<UserWorldEventRecord>>;
    fn list_user_world_groups(
        &self,
        user_id: &str,
        offset: i64,
        limit: i64,
    ) -> Result<(Vec<UserWorldGroupRecord>, i64)>;
    fn get_user_world_group_by_id(&self, group_id: &str) -> Result<Option<UserWorldGroupRecord>>;
    fn update_user_world_group_announcement(
        &self,
        group_id: &str,
        announcement: Option<&str>,
        announcement_updated_at: Option<f64>,
        updated_at: f64,
    ) -> Result<Option<UserWorldGroupRecord>>;
    fn list_user_world_member_user_ids(&self, conversation_id: &str) -> Result<Vec<String>>;
}

/// External channel account and binding directory storage.
pub trait ChannelDirectoryStore {
    fn upsert_channel_account(&self, record: &ChannelAccountRecord) -> Result<()>;
    fn get_channel_account(
        &self,
        channel: &str,
        account_id: &str,
    ) -> Result<Option<ChannelAccountRecord>>;
    fn list_channel_accounts(
        &self,
        channel: Option<&str>,
        status: Option<&str>,
    ) -> Result<Vec<ChannelAccountRecord>>;
    fn delete_channel_account(&self, channel: &str, account_id: &str) -> Result<i64>;
    fn upsert_channel_binding(&self, record: &ChannelBindingRecord) -> Result<()>;
    fn list_channel_bindings(&self, channel: Option<&str>) -> Result<Vec<ChannelBindingRecord>>;
    fn delete_channel_binding(&self, binding_id: &str) -> Result<i64>;
    fn upsert_channel_user_binding(&self, record: &ChannelUserBindingRecord) -> Result<()>;
    fn get_channel_user_binding(
        &self,
        channel: &str,
        account_id: &str,
        peer_kind: &str,
        peer_id: &str,
    ) -> Result<Option<ChannelUserBindingRecord>>;
    fn list_channel_user_bindings(
        &self,
        query: ListChannelUserBindingsQuery<'_>,
    ) -> Result<(Vec<ChannelUserBindingRecord>, i64)>;
    fn delete_channel_user_binding(
        &self,
        channel: &str,
        account_id: &str,
        peer_kind: &str,
        peer_id: &str,
    ) -> Result<i64>;
}

/// External channel session, message, and outbox storage.
pub trait ChannelRuntimeStore {
    fn upsert_channel_session(&self, record: &ChannelSessionRecord) -> Result<()>;
    fn get_channel_session(
        &self,
        channel: &str,
        account_id: &str,
        peer_kind: &str,
        peer_id: &str,
        thread_id: Option<&str>,
    ) -> Result<Option<ChannelSessionRecord>>;
    fn list_channel_sessions(
        &self,
        channel: Option<&str>,
        account_id: Option<&str>,
        peer_id: Option<&str>,
        session_id: Option<&str>,
        offset: i64,
        limit: i64,
    ) -> Result<(Vec<ChannelSessionRecord>, i64)>;
    fn insert_channel_message(&self, record: &ChannelMessageRecord) -> Result<()>;
    fn list_channel_messages(
        &self,
        channel: Option<&str>,
        session_id: Option<&str>,
        limit: i64,
    ) -> Result<Vec<ChannelMessageRecord>>;
    fn get_channel_message_stats(
        &self,
        channel: &str,
        account_id: &str,
    ) -> Result<ChannelMessageStats>;
    fn get_channel_outbox_stats(
        &self,
        channel: &str,
        account_id: &str,
    ) -> Result<ChannelOutboxStats>;
    fn delete_channel_sessions(&self, channel: &str, account_id: &str) -> Result<i64>;
    fn delete_channel_messages(&self, channel: &str, account_id: &str) -> Result<i64>;
    fn delete_channel_outbox(&self, channel: &str, account_id: &str) -> Result<i64>;
    fn enqueue_channel_outbox(&self, record: &ChannelOutboxRecord) -> Result<()>;
    fn get_channel_outbox(&self, outbox_id: &str) -> Result<Option<ChannelOutboxRecord>>;
    fn list_pending_channel_outbox(&self, limit: i64) -> Result<Vec<ChannelOutboxRecord>>;
    /// Earliest undelivered outbox deadline, including future retries.
    fn next_channel_outbox_retry_at(&self) -> Result<Option<f64>>;
    fn update_channel_outbox_status(
        &self,
        params: UpdateChannelOutboxStatusParams<'_>,
    ) -> Result<()>;
}

/// Bridge center, route, delivery log, and audit log storage.
pub trait BridgeStore {
    fn upsert_bridge_center(&self, record: &BridgeCenterRecord) -> Result<()>;
    fn get_bridge_center(&self, center_id: &str) -> Result<Option<BridgeCenterRecord>>;
    fn get_bridge_center_by_code(&self, code: &str) -> Result<Option<BridgeCenterRecord>>;
    fn list_bridge_centers(
        &self,
        query: ListBridgeCentersQuery<'_>,
    ) -> Result<(Vec<BridgeCenterRecord>, i64)>;
    fn delete_bridge_center(&self, center_id: &str) -> Result<i64>;
    fn upsert_bridge_center_account(&self, record: &BridgeCenterAccountRecord) -> Result<()>;
    fn get_bridge_center_account(
        &self,
        center_account_id: &str,
    ) -> Result<Option<BridgeCenterAccountRecord>>;
    fn get_bridge_center_account_by_channel_account(
        &self,
        channel: &str,
        account_id: &str,
    ) -> Result<Option<BridgeCenterAccountRecord>>;
    fn list_bridge_center_accounts(
        &self,
        query: ListBridgeCenterAccountsQuery<'_>,
    ) -> Result<(Vec<BridgeCenterAccountRecord>, i64)>;
    fn delete_bridge_center_account(&self, center_account_id: &str) -> Result<i64>;
    fn delete_bridge_center_accounts_by_center(&self, center_id: &str) -> Result<i64>;
    fn upsert_bridge_user_route(&self, record: &BridgeUserRouteRecord) -> Result<()>;
    fn get_bridge_user_route(&self, route_id: &str) -> Result<Option<BridgeUserRouteRecord>>;
    fn get_bridge_user_route_by_identity(
        &self,
        center_account_id: &str,
        external_identity_key: &str,
    ) -> Result<Option<BridgeUserRouteRecord>>;
    fn list_bridge_user_routes(
        &self,
        query: ListBridgeUserRoutesQuery<'_>,
    ) -> Result<(Vec<BridgeUserRouteRecord>, i64)>;
    fn delete_bridge_user_route(&self, route_id: &str) -> Result<i64>;
    fn delete_bridge_user_routes_by_center(&self, center_id: &str) -> Result<i64>;
    fn delete_bridge_user_routes_by_center_account(&self, center_account_id: &str) -> Result<i64>;
    fn insert_bridge_delivery_log(&self, record: &BridgeDeliveryLogRecord) -> Result<()>;
    fn list_bridge_delivery_logs(
        &self,
        query: ListBridgeDeliveryLogsQuery<'_>,
    ) -> Result<Vec<BridgeDeliveryLogRecord>>;
    fn delete_bridge_delivery_logs_by_center(&self, center_id: &str) -> Result<i64>;
    fn delete_bridge_delivery_logs_by_center_account(&self, center_account_id: &str)
        -> Result<i64>;
    fn insert_bridge_route_audit_log(&self, record: &BridgeRouteAuditLogRecord) -> Result<()>;
    fn list_bridge_route_audit_logs(
        &self,
        query: ListBridgeRouteAuditLogsQuery<'_>,
    ) -> Result<Vec<BridgeRouteAuditLogRecord>>;
    fn delete_bridge_route_audit_logs_by_center(&self, center_id: &str) -> Result<i64>;
    fn delete_bridge_route_audit_logs_by_center_account(
        &self,
        center_account_id: &str,
    ) -> Result<i64>;
}

/// Gateway client, node, and node-token storage.
pub trait GatewayStore {
    fn upsert_gateway_client(&self, record: &GatewayClientRecord) -> Result<()>;
    fn list_gateway_clients(&self, status: Option<&str>) -> Result<Vec<GatewayClientRecord>>;
    fn upsert_gateway_node(&self, record: &GatewayNodeRecord) -> Result<()>;
    fn get_gateway_node(&self, node_id: &str) -> Result<Option<GatewayNodeRecord>>;
    fn list_gateway_nodes(&self, status: Option<&str>) -> Result<Vec<GatewayNodeRecord>>;
    fn upsert_gateway_node_token(&self, record: &GatewayNodeTokenRecord) -> Result<()>;
    fn get_gateway_node_token(&self, token: &str) -> Result<Option<GatewayNodeTokenRecord>>;
    fn list_gateway_node_tokens(
        &self,
        node_id: Option<&str>,
        status: Option<&str>,
    ) -> Result<Vec<GatewayNodeTokenRecord>>;
    fn delete_gateway_node_token(&self, token: &str) -> Result<i64>;
}

/// Media asset and speech job storage.
pub trait MediaStore {
    fn upsert_media_asset(&self, record: &MediaAssetRecord) -> Result<()>;
    fn get_media_asset(&self, asset_id: &str) -> Result<Option<MediaAssetRecord>>;
    fn get_media_asset_by_hash(&self, hash: &str) -> Result<Option<MediaAssetRecord>>;
    fn upsert_speech_job(&self, record: &SpeechJobRecord) -> Result<()>;
    fn list_pending_speech_jobs(&self, job_type: &str, limit: i64) -> Result<Vec<SpeechJobRecord>>;
}

/// Session run storage.
pub trait SessionRunStore {
    /// Renew an active execution lease without overwriting its metadata or terminal state.
    fn touch_session_run(&self, user_id: &str, run_id: &str, now: f64) -> Result<()>;
    /// Atomically settle expired temporary workers. Never re-execute their tools.
    fn interrupt_stale_session_runs(
        &self,
        user_id: &str,
        session_id: &str,
        cutoff: f64,
        now: f64,
    ) -> Result<i64>;
    fn upsert_session_run(&self, record: &SessionRunRecord) -> Result<()>;
    fn get_session_run(&self, run_id: &str) -> Result<Option<SessionRunRecord>>;
    fn list_session_runs_by_session(
        &self,
        user_id: &str,
        session_id: &str,
        limit: i64,
    ) -> Result<Vec<SessionRunRecord>>;
    fn list_session_runs_by_parent(
        &self,
        user_id: &str,
        parent_session_id: &str,
        limit: i64,
    ) -> Result<Vec<SessionRunRecord>>;
    fn list_session_runs_by_dispatch(
        &self,
        user_id: &str,
        dispatch_id: &str,
        limit: i64,
    ) -> Result<Vec<SessionRunRecord>>;
}

/// Cron job leasing and run history storage.
pub trait CronStore {
    fn cron_workspace_bindings(
        &self,
        user_id: &str,
        session_ids: &[String],
    ) -> Result<HashMap<String, Option<String>>>;
    fn compare_and_swap_cron_job(
        &self,
        expected: &CronJobRecord,
        replacement: Option<&CronJobRecord>,
        run: Option<&CronRunRecord>,
    ) -> Result<bool>;
    fn upsert_cron_job(&self, record: &CronJobRecord) -> Result<()>;
    fn get_cron_job(&self, user_id: &str, job_id: &str) -> Result<Option<CronJobRecord>>;
    fn get_cron_job_by_dedupe_key(
        &self,
        user_id: &str,
        dedupe_key: &str,
    ) -> Result<Option<CronJobRecord>>;
    fn list_cron_jobs_page(
        &self,
        user_id: &str,
        include_disabled: bool,
        agent_id: Option<&str>,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<CronJobRecord>>;
    fn summarize_cron_jobs(
        &self,
        user_id: &str,
        agent_id: Option<&str>,
        now: f64,
    ) -> Result<CronJobStats>;
    fn delete_cron_job(&self, user_id: &str, job_id: &str) -> Result<i64>;
    fn delete_cron_jobs_by_session(&self, user_id: &str, session_id: &str) -> Result<i64>;
    fn reset_cron_jobs_running(&self) -> Result<()>;
    fn count_running_cron_jobs(&self, now: f64) -> Result<i64>;
    fn claim_due_cron_jobs(
        &self,
        now: f64,
        limit: i64,
        runner_id: &str,
        lease_expires_at: f64,
    ) -> Result<Vec<CronJobRecord>>;
    fn renew_cron_job_lease(
        &self,
        user_id: &str,
        job_id: &str,
        runner_id: &str,
        run_token: &str,
        heartbeat_at: f64,
        lease_expires_at: f64,
    ) -> Result<bool>;
    fn insert_cron_run(&self, record: &CronRunRecord) -> Result<()>;
    fn list_cron_runs(&self, user_id: &str, job_id: &str, limit: i64)
        -> Result<Vec<CronRunRecord>>;
    fn get_next_cron_run_at(&self, now: f64) -> Result<Option<f64>>;
}

/// Agent directory storage.
pub trait AgentDirectoryStore {
    fn get_user_tool_access(&self, user_id: &str) -> Result<Option<UserToolAccessRecord>>;
    fn list_user_tool_access_for_users(
        &self,
        user_ids: &[String],
    ) -> Result<Vec<UserToolAccessRecord>>;
    fn set_user_tool_access(
        &self,
        user_id: &str,
        allowed_tools: Option<&Vec<String>>,
    ) -> Result<()>;
    fn get_user_agent_access(&self, user_id: &str) -> Result<Option<UserAgentAccessRecord>>;
    fn set_user_agent_access(
        &self,
        user_id: &str,
        allowed_agent_ids: Option<&Vec<String>>,
        blocked_agent_ids: Option<&Vec<String>>,
    ) -> Result<()>;
    fn upsert_user_agent(&self, record: &UserAgentRecord) -> Result<()>;
    fn get_user_agent(&self, user_id: &str, agent_id: &str) -> Result<Option<UserAgentRecord>>;
    fn get_user_agent_by_id(&self, agent_id: &str) -> Result<Option<UserAgentRecord>>;
    fn list_user_agents(&self, user_id: &str) -> Result<Vec<UserAgentRecord>>;
    /// Agents of many users in one query (admin user lists: preset/agent/customized
    /// columns must not degrade into N+1 lookups).
    fn list_user_agents_for_users(&self, user_ids: &[String]) -> Result<Vec<UserAgentRecord>>;
    /// Users whose single agent is bound to `preset_id`, paginated in SQL with the
    /// owner's username joined in (admin preset-binding list).
    fn list_preset_bound_agents(
        &self,
        preset_id: &str,
        keyword: Option<&str>,
        unit_ids: Option<&[String]>,
        offset: i64,
        limit: i64,
    ) -> Result<(Vec<PresetBoundAgentRecord>, i64)>;
    /// Bound-user count per preset id, grouped in SQL.
    fn count_preset_bound_users(&self, preset_ids: &[String]) -> Result<Vec<(String, i64)>>;
    fn list_shared_user_agents(&self, user_id: &str) -> Result<Vec<UserAgentRecord>>;
    fn delete_user_agent(&self, user_id: &str, agent_id: &str) -> Result<i64>;
}

/// User quota balance accounting storage.
pub trait QuotaBalanceStore {
    /// Set the available balance and settle today's grant atomically.
    fn set_user_quota_balance(
        &self,
        user_id: &str,
        today: &str,
        daily_grant: i64,
        balance: i64,
    ) -> Result<Option<UserQuotaStatus>>;
    fn prepare_user_quota(
        &self,
        user_id: &str,
        today: &str,
        daily_grant: i64,
    ) -> Result<Option<UserQuotaStatus>>;
    fn consume_user_quota(
        &self,
        user_id: &str,
        today: &str,
        daily_grant: i64,
        amount: i64,
    ) -> Result<Option<UserQuotaStatus>>;
    fn grant_user_quota(
        &self,
        user_id: &str,
        today: &str,
        daily_grant: i64,
        amount: i64,
        updated_at: f64,
    ) -> Result<Option<UserQuotaStatus>>;
}

/// Cloud access storage for locally logged-in desktop/cli devices: the device
/// registry, per-call accounting and the append-only device log stream.
///
/// The device log stream is an independent namespace: it never touches
/// thread_logs/monitor tables and is safe to prune by retention.
pub trait CloudStore {
    fn cloud_device_activity(
        &self,
        device_ids: &[String],
        now: f64,
    ) -> Result<HashMap<String, (i64, i64)>>;
    /// Login device reuse: the row registered for (user, client, name).
    fn find_cloud_device_by_identity(
        &self,
        user_id: &str,
        client: &str,
        name: &str,
    ) -> Result<Option<CloudDeviceRecord>>;
    /// Create a device or refresh its diagnostics and `last_seen_at` on reuse.
    /// The stored `revoked` flag is never reset here; only
    /// `set_cloud_device_revoked` may change it.
    fn upsert_cloud_device(&self, record: &CloudDeviceRecord) -> Result<()>;
    /// Atomically register an unrevoked device and bind one immutable token
    /// family. Returns false for identity conflicts; neither row is changed.
    fn register_cloud_device_session(
        &self,
        record: &CloudDeviceRecord,
        family_id: &str,
    ) -> Result<bool>;
    fn get_cloud_device(&self, device_id: &str) -> Result<Option<CloudDeviceRecord>>;
    /// Heartbeat: advance `last_seen_at` without touching any other field.
    fn touch_cloud_device(&self, device_id: &str, last_seen_at: f64) -> Result<()>;
    fn set_cloud_device_revoked(&self, device_id: &str, revoked: bool) -> Result<()>;
    /// Admin device list, newest activity first. Returns `(rows, total)`.
    fn list_cloud_devices(
        &self,
        user_id: Option<&str>,
        offset: i64,
        limit: i64,
    ) -> Result<(Vec<CloudDeviceRecord>, i64)>;
    /// Write one call accounting row at admission time.
    fn insert_cloud_call_record(&self, record: &CloudCallRecord) -> Result<()>;
    /// Settle a finished or failed call. `duration_ms` is derived from the
    /// stored `started_at` and the supplied `finished_at` (never negative).
    fn finalize_cloud_call_record(
        &self,
        call_id: &str,
        status: &str,
        prompt_tokens: Option<i64>,
        completion_tokens: Option<i64>,
        finished_at: f64,
        error_summary: Option<&str>,
    ) -> Result<()>;
    /// Admin call list, newest first, with optional user/device/model/status
    /// filters. Returns `(rows, total)`.
    fn list_cloud_call_records(
        &self,
        query: ListCloudRecordsQuery<'_>,
    ) -> Result<(Vec<CloudCallRecord>, i64)>;
    /// Idempotent batch upload keyed by `(device_id, seq)`. Duplicates are
    /// skipped silently. Returns how many rows were newly accepted and the
    /// highest `seq` present in this request (`None` for an empty batch).
    fn insert_cloud_device_logs(
        &self,
        records: &[CloudDeviceLogRecord],
    ) -> Result<CloudLogInsertResult>;
    /// Resume cursor for log reporting: the highest stored `seq` for the
    /// device (`0` when nothing is stored yet).
    fn latest_cloud_device_log_seq(&self, device_id: &str) -> Result<i64>;
    /// Admin device-log page, `(device_id, seq)` descending. Returns
    /// `(rows, total)`.
    fn list_cloud_device_logs(
        &self,
        query: ListCloudDeviceLogsQuery<'_>,
    ) -> Result<(Vec<CloudDeviceLogRecord>, i64)>;
    /// Delete device logs whose `created_at` is older than the retention
    /// window. `retention_days == 0` disables cleanup. Returns the number of
    /// deleted rows.
    fn cleanup_cloud_device_logs(&self, retention_days: u32) -> Result<u64>;
}

/// Interlink (cloud <-> local) persistence: node-secret, tunnel channels,
/// workspace shadows, command ledger, approvals and audit trail.
pub trait InterlinkStore {
    // --- device interlink extension ---
    fn update_cloud_device_interlink(
        &self,
        device_id: &str,
        patch: &CloudDeviceInterlinkPatch,
    ) -> Result<()>;

    // --- channels ---
    fn upsert_interlink_channel(&self, record: &InterlinkChannelRecord) -> Result<()>;
    fn get_interlink_channel(&self, channel_id: &str) -> Result<Option<InterlinkChannelRecord>>;
    fn close_interlink_channel(&self, channel_id: &str, closed_reason: &str) -> Result<()>;
    fn list_interlink_channels(
        &self,
        user_id: Option<&str>,
        offset: i64,
        limit: i64,
    ) -> Result<(Vec<InterlinkChannelRecord>, i64)>;

    // --- workspace shadows ---
    fn upsert_interlink_shadow(&self, record: &InterlinkShadowRecord) -> Result<()>;
    /// Write one shadow only while its device remains owned by `user_id` and
    /// has not been revoked. The check and mutation share one database
    /// statement, so a delayed tunnel frame cannot recreate a projection after
    /// the revocation path purged it. Returns `false` when the device is stale,
    /// revoked or belongs to another account.
    fn upsert_interlink_shadow_if_device_active(
        &self,
        record: &InterlinkShadowRecord,
    ) -> Result<bool>;
    fn get_interlink_shadow(&self, device_id: &str) -> Result<Option<InterlinkShadowRecord>>;
    fn get_interlink_shadow_revision(&self, device_id: &str) -> Result<i64>;
    /// One batched read for the node listing: per device, the shadow revision
    /// plus the slim workspace list, never the tree payload.
    fn list_interlink_shadow_overviews(
        &self,
        device_ids: &[String],
    ) -> Result<Vec<InterlinkShadowOverview>>;
    fn delete_interlink_shadow(&self, device_id: &str) -> Result<()>;
    /// Drop shadows whose node has not re-synced for `retention_days`, deleting
    /// at most `max_rows` per call so one maintenance tick stays bounded.
    /// Returns the number of removed rows; `0` retention disables it.
    fn cleanup_interlink_shadows(&self, retention_days: u32, max_rows: i64) -> Result<u64>;

    // --- commands ---
    fn insert_interlink_command(&self, record: &InterlinkCommandRecord) -> Result<bool>;
    fn update_interlink_command_status(
        &self,
        command_id: &str,
        status: &str,
        acked_at: Option<f64>,
        finished_at: Option<f64>,
        error_code: Option<&str>,
        error_summary: Option<&str>,
    ) -> Result<()>;
    fn set_interlink_command_approval(&self, command_id: &str, approval_state: &str) -> Result<()>;
    fn get_interlink_command(&self, command_id: &str) -> Result<Option<InterlinkCommandRecord>>;
    fn list_interlink_commands(
        &self,
        query: ListInterlinkCommandsQuery<'_>,
    ) -> Result<(Vec<InterlinkCommandRecord>, i64)>;
    fn cleanup_interlink_commands(&self, retention_days: u32) -> Result<u64>;
    /// Indexed, bounded recovery page. Terminal history is never scanned and
    /// commands admitted after this process started are excluded.
    fn list_interlink_unfinished_before(
        &self,
        before: f64,
        limit: i64,
    ) -> Result<Vec<InterlinkCommandRecord>>;

    // --- approvals ---
    fn insert_interlink_approval(&self, record: &InterlinkApprovalRecord) -> Result<()>;
    fn decide_interlink_approval(
        &self,
        approval_id: &str,
        state: &str,
        decided_by: &str,
        decided_at: f64,
    ) -> Result<()>;
    fn get_interlink_approval(&self, approval_id: &str) -> Result<Option<InterlinkApprovalRecord>>;

    // --- audit ---
    fn insert_interlink_audit(&self, record: &InterlinkAuditRecord) -> Result<()>;
    fn list_interlink_audit(
        &self,
        query: ListInterlinkAuditQuery<'_>,
    ) -> Result<(Vec<InterlinkAuditRecord>, i64)>;
    fn cleanup_interlink_audit(&self, retention_days: u32) -> Result<u64>;
}

/// Complete storage surface kept for existing runtime call paths.
pub trait StorageBackend:
    StorageLifecycle
    + InterlinkStore
    + MetaStore
    + ConversationLogStore
    + ThreadLogStore
    + LogStatsStore
    + MonitorStore
    + SessionLockStore
    + ThreadOpenLeaseStore
    + AgentRuntimeStore
    + VectorDocumentStore
    + MemoryRecordStore
    + BenchmarkStore
    + RetentionStore
    + UserAccountStore
    + UserRefreshTokenStore
    + ChatSessionStore
    + SessionGoalStore
    + WorkspaceStore
    + UserWorldStore
    + ChannelDirectoryStore
    + ChannelRuntimeStore
    + BridgeStore
    + GatewayStore
    + MediaStore
    + SessionRunStore
    + CronStore
    + AgentDirectoryStore
    + QuotaBalanceStore
    + CloudStore
    + InterlinkStore
    + Send
    + Sync
{
}

impl<T> StorageBackend for T where
    T: ?Sized
        + StorageLifecycle
        + MetaStore
        + ConversationLogStore
        + ThreadLogStore
        + LogStatsStore
        + MonitorStore
        + SessionLockStore
        + ThreadOpenLeaseStore
        + AgentRuntimeStore
        + VectorDocumentStore
        + MemoryRecordStore
        + BenchmarkStore
        + RetentionStore
        + UserAccountStore
        + UserRefreshTokenStore
        + ChatSessionStore
        + SessionGoalStore
        + WorkspaceStore
        + UserWorldStore
        + ChannelDirectoryStore
        + ChannelRuntimeStore
        + BridgeStore
        + GatewayStore
        + MediaStore
        + SessionRunStore
        + CronStore
        + AgentDirectoryStore
        + QuotaBalanceStore
        + CloudStore
        + InterlinkStore
        + Send
        + Sync
{
}

// Helper for sorting monitor session records by updated_time.
fn monitor_record_updated_time(record: &Value) -> f64 {
    record
        .get("updated_time")
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite())
        .unwrap_or(0.0)
}

#[cfg(test)]
mod snapshot_window_tests {
    use super::ThreadSnapshotWindow;

    #[test]
    fn snapshot_window_limits_are_identical_for_all_readers() {
        for (requested, turns, items) in [(0, 1, 1), (501, 200, 501), (usize::MAX, 200, 20_000)] {
            let window = ThreadSnapshotWindow {
                max_turns: requested,
                max_items: requested,
                before_turn_index: Some(19),
            }
            .clamped();
            assert_eq!((window.max_turns, window.max_items), (turns, items));
            assert_eq!(window.before_turn_index, Some(19));
        }
    }
}
