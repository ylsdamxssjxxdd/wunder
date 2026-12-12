use crate::schemas::AbilityDescriptor;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Small navigation projection; diagnostic events never belong in thread open.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct MonitorSessionStats {
    pub status: String,
    pub consumed_tokens: i64,
    pub tool_calls: i64,
    pub model_request_count: i64,
    /// Unix seconds at which the turn last settled (`ended_time`), or `None`
    /// while it is still live. A reader compares it with its own clock to tell
    /// a completion it just watched from one that ended hours ago: the
    /// catalogue answers the same terminal for the rest of a thread's life, so
    /// the status alone cannot say whether it is news.
    #[serde(default)]
    pub ended_at: Option<f64>,
}

impl MonitorSessionStats {
    pub fn from_payload(payload: &Value) -> Self {
        Self {
            status: payload
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("finished")
                .into(),
            consumed_tokens: payload
                .get("consumed_tokens")
                .and_then(Value::as_i64)
                .unwrap_or(0)
                .max(0),
            tool_calls: payload
                .get("tool_calls")
                .and_then(Value::as_i64)
                .unwrap_or(0)
                .max(0),
            model_request_count: payload
                .get("model_request_count")
                .or_else(|| payload.get("quota_used"))
                .and_then(Value::as_i64)
                .unwrap_or(0)
                .max(0),
            ended_at: payload
                .get("ended_time")
                .and_then(Value::as_f64)
                .filter(|value| *value > 0.0),
        }
    }
}

#[derive(Debug, Clone)]
pub struct UserAccountRecord {
    pub user_id: String,
    pub username: String,
    pub email: Option<String>,
    pub password_hash: String,
    pub roles: Vec<String>,
    pub status: String,
    pub access_level: String,
    pub unit_id: Option<String>,
    pub quota_balance: i64,
    pub quota_granted_total: i64,
    pub quota_used_total: i64,
    pub last_quota_grant_date: Option<String>,
    pub experience_total: i64,
    pub is_demo: bool,
    pub created_at: f64,
    pub updated_at: f64,
    pub last_login_at: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct OrgUnitRecord {
    pub unit_id: String,
    pub parent_id: Option<String>,
    pub name: String,
    pub level: i32,
    pub path: String,
    pub path_name: String,
    pub sort_order: i64,
    pub leader_ids: Vec<String>,
    pub created_at: f64,
    pub updated_at: f64,
}

#[derive(Debug, Clone)]
pub struct UserQuotaStatus {
    pub balance: i64,
    pub granted_total: i64,
    pub used_total: i64,
    pub daily_grant: i64,
    pub last_grant_date: Option<String>,
    pub allowed: bool,
}

#[derive(Debug, Clone)]
pub struct UserExperienceUpdateResult {
    pub previous_total: i64,
    pub current_total: i64,
}

#[derive(Debug, Clone)]
pub struct UserTokenRecord {
    pub token: String,
    pub user_id: String,
    pub session_scope: String,
    /// Rotation family binding; only tokens issued through the refresh-token
    /// chain (local desktop/cli sessions) carry a family id.
    pub family_id: Option<String>,
    pub expires_at: f64,
    pub created_at: f64,
    pub last_used_at: f64,
}

/// OAuth-style refresh token for local (desktop/cli) sessions. Tokens rotate
/// on every use; rotated tokens stay flagged `revoked` so replaying them
/// triggers reuse detection that revokes the whole `family_id` chain.
#[derive(Debug, Clone)]
pub struct UserRefreshTokenRecord {
    pub refresh_token: String,
    pub user_id: String,
    /// Only `local_desktop` / `local_cli` sessions are issued refresh tokens.
    pub session_scope: String,
    /// Rotation chain id: generated at login, inherited across rotations.
    pub family_id: String,
    pub expires_at: f64,
    pub created_at: f64,
    pub last_used_at: f64,
    pub revoked: bool,
}

#[derive(Debug, Clone)]
pub struct UserSessionScopeRecord {
    pub user_id: String,
    pub session_scope: String,
    pub last_login_at: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct UserAgentPresetSnapshot {
    pub name: String,
    pub description: String,
    pub system_prompt: String,
    #[serde(default)]
    pub preview_skill: bool,
    #[serde(default)]
    pub model_name: Option<String>,
    #[serde(default)]
    pub ability_items: Vec<AbilityDescriptor>,
    pub tool_names: Vec<String>,
    pub declared_tool_names: Vec<String>,
    pub declared_skill_names: Vec<String>,
    #[serde(default)]
    pub visible_unit_ids: Vec<String>,
    pub preset_questions: Vec<String>,
    pub approval_mode: String,
    pub status: String,
    pub icon: Option<String>,
    pub sandbox_container_id: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserAgentPresetBinding {
    pub preset_id: String,
    #[serde(default)]
    pub preset_revision: u64,
    pub last_applied: UserAgentPresetSnapshot,
}

#[derive(Debug, Clone)]
pub struct UserToolAccessRecord {
    pub user_id: String,
    pub allowed_tools: Option<Vec<String>>,
    pub updated_at: f64,
}

#[derive(Debug, Clone)]
pub struct UserAgentRecord {
    pub agent_id: String,
    pub user_id: String,
    pub name: String,
    pub description: String,
    pub system_prompt: String,
    pub preview_skill: bool,
    pub model_name: Option<String>,
    pub ability_items: Vec<AbilityDescriptor>,
    pub tool_names: Vec<String>,
    pub declared_tool_names: Vec<String>,
    pub declared_skill_names: Vec<String>,
    pub visible_unit_ids: Vec<String>,
    pub preset_questions: Vec<String>,
    pub access_level: String,
    pub approval_mode: String,
    pub is_shared: bool,
    pub status: String,
    pub icon: Option<String>,
    pub sandbox_container_id: i32,
    pub created_at: f64,
    pub updated_at: f64,
    pub preset_binding: Option<UserAgentPresetBinding>,
    pub silent: bool,
    pub prefer_mother: bool,
}

/// One user's preset-bound agent joined with its owner's account name, used by
/// the admin preset-binding list so a page stays a single query.
#[derive(Debug, Clone)]
pub struct PresetBoundAgentRecord {
    pub user_id: String,
    pub username: String,
    pub record: UserAgentRecord,
}

#[derive(Debug, Clone)]
pub struct UserAgentAccessRecord {
    pub user_id: String,
    pub allowed_agent_ids: Option<Vec<String>>,
    pub blocked_agent_ids: Vec<String>,
    pub updated_at: f64,
}

#[derive(Debug, Clone)]
pub struct ExternalLinkRecord {
    pub link_id: String,
    pub title: String,
    pub description: String,
    pub url: String,
    pub icon: String,
    pub allowed_levels: Vec<i32>,
    pub sort_order: i64,
    pub enabled: bool,
    pub created_at: f64,
    pub updated_at: f64,
}

#[derive(Debug, Clone)]
pub struct VectorDocumentRecord {
    pub doc_id: String,
    pub owner_id: String,
    pub base_name: String,
    pub doc_name: String,
    pub embedding_model: String,
    pub chunk_size: i64,
    pub chunk_overlap: i64,
    pub chunk_count: i64,
    pub status: String,
    pub created_at: f64,
    pub updated_at: f64,
    pub content: String,
    pub chunks_json: String,
}

#[derive(Debug, Clone)]
pub struct VectorDocumentSummaryRecord {
    pub doc_id: String,
    pub doc_name: String,
    pub status: String,
    pub chunk_count: i64,
    pub embedding_model: String,
    pub updated_at: f64,
}

#[derive(Debug, Clone)]
pub struct VectorChunkEmbeddingRecord {
    pub chunk_id: String,
    pub owner_id: String,
    pub base_name: String,
    pub doc_id: String,
    pub doc_name: String,
    pub chunk_index: i64,
    pub start: i64,
    pub end: i64,
    pub content: String,
    pub embedding_model: String,
    pub vector_json: String,
    pub dimensions: i64,
    pub updated_at: f64,
}

#[derive(Debug, Clone)]
pub struct ChatSessionRecord {
    pub session_id: String,
    pub user_id: String,
    pub title: String,
    pub status: String,
    pub created_at: f64,
    pub updated_at: f64,
    pub last_message_at: f64,
    pub agent_id: Option<String>,
    /// Workspace this thread belongs to; desktop threads always carry one.
    pub workspace_id: Option<String>,
    pub tool_overrides: Vec<String>,
    pub parent_session_id: Option<String>,
    pub parent_message_id: Option<String>,
    pub spawn_label: Option<String>,
    pub spawned_by: Option<String>,
}

/// Rolled-up activity of one user's active threads: how many exist, how many
/// moved inside a window, and when the newest one was touched. Derived in one
/// aggregate instead of materializing every session row.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ChatThreadActivity {
    pub total: i64,
    pub recent: i64,
    pub last_active_at: f64,
}

impl ChatThreadActivity {
    /// Fallback rollup for backends without a native aggregate.
    pub fn from_records(records: &[ChatSessionRecord], total: i64, since: f64) -> Self {
        let mut recent = 0i64;
        let mut last_active_at = 0.0f64;
        for item in records {
            let touched = item.last_message_at.max(item.updated_at);
            last_active_at = last_active_at.max(touched);
            if touched.max(item.created_at) >= since {
                recent += 1;
            }
        }
        Self {
            total: total.max(0),
            recent,
            last_active_at,
        }
    }
}

/// One desktop workspace: a user-chosen real host folder plus presentation
/// metadata. The folder is read/written in place - no copy, no sandbox mapping.
#[derive(Debug, Clone)]
pub struct WorkspaceRecord {
    pub workspace_id: String,
    pub user_id: String,
    pub name: String,
    /// Normalized absolute host path; unique per user alongside user_id.
    pub root_path: String,
    pub icon: String,
    pub color: String,
    pub sort_index: i64,
    pub created_at: f64,
    pub updated_at: f64,
}

/// Snapshot of a workspace binding that was removed while archived threads
/// still referenced it. Only the fields needed to put those threads back are
/// kept: the display name and the folder they were working in.
#[derive(Debug, Clone, Default)]
pub struct RemovedWorkspaceRecord {
    pub workspace_id: String,
    pub name: String,
    /// Folder the threads were bound to; empty for snapshots written before
    /// the path was recorded.
    pub root_path: String,
    pub icon: String,
    pub color: String,
}

/// Latest durable tail of one thread: the newest user turn plus the ThreadLog
/// change cursor. Read in batch by the thread catalog so a page of threads
/// costs one round trip instead of four queries per row.
#[derive(Debug, Clone, Default)]
pub struct ThreadTurnTail {
    pub session_id: String,
    /// Highest persisted `user_turn_index` (0 when the thread never ran a turn).
    pub user_round: i64,
    /// Status of that turn ("" when the thread has no durable turn).
    pub turn_status: String,
    /// Authoritative execution head, independent of the newest input round.
    pub runtime_head: Option<crate::thread_view::ThreadExecutionHead>,
    /// Summary text of that turn, used as the catalog's last-activity line.
    pub last_activity: String,
    /// `thread_log_changes` watermark: the durable cursor clients replay from.
    pub change_seq: i64,
}

/// Aggregate token/time measurements of a thread's latest assistant reply.
/// Diagnostic monitor persistence only started storing speed totals after
/// older history was written; administration reads this from canonical thread
/// history to backfill missing display metrics without rewriting logs.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ThreadSpeedTotals {
    pub prefill_tokens: i64,
    pub prefill_duration_s: f64,
    pub decode_tokens: i64,
    pub decode_duration_s: f64,
}

/// Durable state of one session goal, mirroring the deepseek goal domain:
/// full snapshot per mutation, CAS on `revision`, phase lifecycle
/// `active|paused|blocked|complete`. Activation is process-local and never
/// persisted.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionGoalRecord {
    pub goal_id: String,
    pub session_id: String,
    pub user_id: String,
    /// Positive; every durable mutation increments it.
    pub revision: i64,
    pub objective: String,
    /// active | paused | blocked | complete
    pub phase: String,
    /// Present exactly while phase is blocked.
    pub blocked_code: Option<String>,
    pub blocked_message: Option<String>,
    /// Total admitted goal-round cap.
    pub max_goal_rounds: i64,
    /// Highest admitted goal round for this goal.
    pub rounds_started: i64,
    pub created_at: f64,
    pub updated_at: f64,
}

#[derive(Debug, Clone)]
pub struct UserWorldConversationRecord {
    pub conversation_id: String,
    pub conversation_type: String,
    pub participant_a: String,
    pub participant_b: String,
    pub group_id: Option<String>,
    pub group_name: Option<String>,
    pub member_count: Option<i64>,
    pub created_at: f64,
    pub updated_at: f64,
    pub last_message_at: f64,
    pub last_message_id: Option<i64>,
    pub last_message_preview: Option<String>,
}

#[derive(Debug, Clone)]
pub struct UserWorldConversationSummaryRecord {
    pub conversation_id: String,
    pub conversation_type: String,
    pub peer_user_id: String,
    pub group_id: Option<String>,
    pub group_name: Option<String>,
    pub member_count: Option<i64>,
    pub last_read_message_id: Option<i64>,
    pub unread_count_cache: i64,
    pub pinned: bool,
    pub muted: bool,
    pub updated_at: f64,
    pub last_message_at: f64,
    pub last_message_id: Option<i64>,
    pub last_message_preview: Option<String>,
}

#[derive(Debug, Clone)]
pub struct UserWorldMemberRecord {
    pub conversation_id: String,
    pub user_id: String,
    pub peer_user_id: String,
    pub last_read_message_id: Option<i64>,
    pub unread_count_cache: i64,
    pub pinned: bool,
    pub muted: bool,
    pub updated_at: f64,
}

#[derive(Debug, Clone)]
pub struct UserWorldGroupRecord {
    pub group_id: String,
    pub conversation_id: String,
    pub group_name: String,
    pub owner_user_id: String,
    pub announcement: Option<String>,
    pub announcement_updated_at: Option<f64>,
    pub member_count: i64,
    pub unread_count_cache: i64,
    pub updated_at: f64,
    pub last_message_at: f64,
    pub last_message_id: Option<i64>,
    pub last_message_preview: Option<String>,
}

#[derive(Debug, Clone)]
pub struct UserWorldMessageRecord {
    pub message_id: i64,
    pub conversation_id: String,
    pub sender_user_id: String,
    pub content: String,
    pub content_type: String,
    pub client_msg_id: Option<String>,
    pub created_at: f64,
}

#[derive(Debug, Clone)]
pub struct UserWorldEventRecord {
    pub conversation_id: String,
    pub event_id: i64,
    pub event_type: String,
    pub payload: Value,
    pub created_time: f64,
}

#[derive(Debug, Clone)]
pub struct UserWorldSendMessageResult {
    pub message: UserWorldMessageRecord,
    pub inserted: bool,
    pub event: Option<UserWorldEventRecord>,
}

#[derive(Debug, Clone)]
pub struct UserWorldReadResult {
    pub member: UserWorldMemberRecord,
    pub event: Option<UserWorldEventRecord>,
}

#[derive(Debug, Clone)]
pub struct AgentTaskRecord {
    pub task_id: String,
    pub thread_id: String,
    pub user_id: String,
    pub agent_id: String,
    pub session_id: String,
    pub status: String,
    pub request_payload: Value,
    pub request_id: Option<String>,
    pub retry_count: i64,
    pub retry_at: f64,
    pub created_at: f64,
    pub updated_at: f64,
    pub started_at: Option<f64>,
    pub finished_at: Option<f64>,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ChannelAccountRecord {
    pub channel: String,
    pub account_id: String,
    pub config: Value,
    pub status: String,
    pub created_at: f64,
    pub updated_at: f64,
}

#[derive(Debug, Clone)]
pub struct ChannelBindingRecord {
    pub binding_id: String,
    pub channel: String,
    pub account_id: String,
    pub peer_kind: Option<String>,
    pub peer_id: Option<String>,
    pub agent_id: Option<String>,
    pub tool_overrides: Vec<String>,
    pub priority: i64,
    pub enabled: bool,
    pub created_at: f64,
    pub updated_at: f64,
}

#[derive(Debug, Clone)]
pub struct ChannelUserBindingRecord {
    pub channel: String,
    pub account_id: String,
    pub peer_kind: String,
    pub peer_id: String,
    pub user_id: String,
    pub created_at: f64,
    pub updated_at: f64,
}

#[derive(Debug, Clone)]
pub struct ChannelSessionRecord {
    pub channel: String,
    pub account_id: String,
    pub peer_kind: String,
    pub peer_id: String,
    pub thread_id: Option<String>,
    pub session_id: String,
    pub agent_id: Option<String>,
    pub user_id: String,
    pub tts_enabled: Option<bool>,
    pub tts_voice: Option<String>,
    pub metadata: Option<Value>,
    pub last_message_at: f64,
    pub created_at: f64,
    pub updated_at: f64,
}

#[derive(Debug, Clone)]
pub struct ChannelMessageRecord {
    pub channel: String,
    pub account_id: String,
    pub peer_kind: String,
    pub peer_id: String,
    pub thread_id: Option<String>,
    pub session_id: String,
    pub message_id: Option<String>,
    pub sender_id: Option<String>,
    pub message_type: String,
    pub payload: Value,
    pub raw_payload: Option<Value>,
    pub created_at: f64,
}

#[derive(Debug, Clone, Default)]
pub struct ChannelMessageStats {
    pub total: i64,
    pub last_message_at: Option<f64>,
}

#[derive(Debug, Clone, Default)]
pub struct ChannelOutboxStats {
    pub total: i64,
    pub sent: i64,
    pub retry: i64,
    pub pending: i64,
    pub failed: i64,
    pub retry_attempts: i64,
    pub last_sent_at: Option<f64>,
    pub last_failed_at: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct ChannelOutboxRecord {
    pub outbox_id: String,
    pub channel: String,
    pub account_id: String,
    pub peer_kind: String,
    pub peer_id: String,
    pub thread_id: Option<String>,
    pub payload: Value,
    pub status: String,
    pub retry_count: i64,
    pub retry_at: f64,
    pub last_error: Option<String>,
    pub created_at: f64,
    pub updated_at: f64,
    pub delivered_at: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct GatewayClientRecord {
    pub connection_id: String,
    pub role: String,
    pub user_id: Option<String>,
    pub node_id: Option<String>,
    pub scopes: Vec<String>,
    pub caps: Vec<String>,
    pub commands: Vec<String>,
    pub client_info: Option<Value>,
    pub status: String,
    pub connected_at: f64,
    pub last_seen_at: f64,
    pub disconnected_at: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct GatewayNodeRecord {
    pub node_id: String,
    pub name: Option<String>,
    pub device_fingerprint: Option<String>,
    pub status: String,
    pub caps: Vec<String>,
    pub commands: Vec<String>,
    pub permissions: Option<Value>,
    pub metadata: Option<Value>,
    pub created_at: f64,
    pub updated_at: f64,
    pub last_seen_at: f64,
}

#[derive(Debug, Clone)]
pub struct GatewayNodeTokenRecord {
    pub token: String,
    pub node_id: String,
    pub status: String,
    pub created_at: f64,
    pub updated_at: f64,
    pub last_used_at: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct MediaAssetRecord {
    pub asset_id: String,
    pub kind: String,
    pub url: String,
    pub mime: Option<String>,
    pub size: Option<i64>,
    pub hash: Option<String>,
    pub source: Option<String>,
    pub created_at: f64,
}

#[derive(Debug, Clone)]
pub struct SpeechJobRecord {
    pub job_id: String,
    pub job_type: String,
    pub status: String,
    pub input_text: Option<String>,
    pub input_url: Option<String>,
    pub output_text: Option<String>,
    pub output_url: Option<String>,
    pub model: Option<String>,
    pub error: Option<String>,
    pub retry_count: i64,
    pub next_retry_at: f64,
    pub created_at: f64,
    pub updated_at: f64,
    pub metadata: Option<Value>,
}

#[derive(Debug, Clone)]
pub struct SessionLockRecord {
    pub session_id: String,
    pub user_id: String,
    pub agent_id: String,
    pub updated_time: f64,
    pub expires_at: f64,
}

/// Server-owned binding shared by every access/refresh token in a local
/// session family. Device identity cannot be replaced by a request header.
#[derive(Debug, Clone)]
pub struct UserSessionDeviceRecord {
    pub family_id: String,
    pub user_id: String,
    pub device_id: String,
}

#[derive(Debug, Clone)]
pub struct ThreadOpenLeaseRecord {
    pub session_id: String,
    pub user_id: String,
    pub owner_instance_id: String,
    pub client_kind: String,
    /// Monotonically increasing ownership generation. Calls carrying an older
    /// value are fenced after a lease expires or is released and reacquired.
    pub fencing_token: u64,
    pub updated_time: f64,
    pub expires_at: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadOpenLeaseStatus {
    Acquired { fencing_token: u64 },
    Busy,
}

#[derive(Debug, Clone)]
pub struct SessionRunRecord {
    pub run_id: String,
    pub session_id: String,
    pub parent_session_id: Option<String>,
    pub user_id: String,
    pub dispatch_id: Option<String>,
    pub run_kind: Option<String>,
    pub requested_by: Option<String>,
    pub agent_id: Option<String>,
    pub model_name: Option<String>,
    pub status: String,
    pub queued_time: f64,
    pub started_time: f64,
    pub finished_time: f64,
    pub elapsed_s: f64,
    pub result: Option<String>,
    pub error: Option<String>,
    pub updated_time: f64,
    pub metadata: Option<Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CronJobRecord {
    pub job_id: String,
    pub user_id: String,
    pub session_id: String,
    pub agent_id: Option<String>,
    pub name: Option<String>,
    pub session_target: String,
    pub payload: Value,
    pub deliver: Option<Value>,
    pub enabled: bool,
    pub delete_after_run: bool,
    pub schedule_kind: String,
    pub schedule_at: Option<String>,
    pub schedule_every_ms: Option<i64>,
    pub schedule_cron: Option<String>,
    pub schedule_tz: Option<String>,
    pub dedupe_key: Option<String>,
    pub next_run_at: Option<f64>,
    pub running_at: Option<f64>,
    pub runner_id: Option<String>,
    pub run_token: Option<String>,
    pub heartbeat_at: Option<f64>,
    pub lease_expires_at: Option<f64>,
    pub last_run_at: Option<f64>,
    pub last_status: Option<String>,
    pub last_error: Option<String>,
    pub consecutive_failures: i64,
    pub auto_disabled_reason: Option<String>,
    pub created_at: f64,
    pub updated_at: f64,
}

#[derive(Debug, Clone, Default)]
pub struct CronJobStats {
    pub total: i64,
    pub enabled: i64,
    pub running: i64,
    pub next_run_at: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct CronRunRecord {
    pub run_id: String,
    pub job_id: String,
    pub user_id: String,
    pub session_id: Option<String>,
    pub agent_id: Option<String>,
    pub trigger: String,
    pub status: String,
    pub summary: Option<String>,
    pub error: Option<String>,
    pub duration_ms: i64,
    pub created_at: f64,
}

/// `lock_token` 是本次获得颁发的执行权代次：心跳与释放必须携带同一代次，
/// 过期被接管后旧持有者的迟到操作不再作用于新持有者的锁行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionLockStatus {
    Acquired { lock_token: String },
    UserBusy,
    SystemBusy,
}

// Parameter objects to keep storage APIs readable and avoid long argument lists.

#[derive(Debug, Clone, Copy)]
pub struct UpdateAgentTaskStatusParams<'a> {
    pub task_id: &'a str,
    pub status: &'a str,
    pub retry_count: i64,
    pub retry_at: f64,
    pub started_at: Option<f64>,
    pub finished_at: Option<f64>,
    pub last_error: Option<&'a str>,
    pub updated_at: f64,
}

#[derive(Debug, Clone, Copy)]
pub struct UpsertMemoryTaskLogParams<'a> {
    pub user_id: &'a str,
    pub session_id: &'a str,
    pub task_id: &'a str,
    pub status: &'a str,
    pub queued_time: f64,
    pub started_time: f64,
    pub finished_time: f64,
    pub elapsed_s: f64,
    pub request_payload: Option<&'a Value>,
    pub result: &'a str,
    pub error: &'a str,
    pub updated_time: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MemoryFragmentRecord {
    pub memory_id: String,
    pub user_id: String,
    pub agent_id: String,
    pub source_session_id: String,
    pub source_round_id: String,
    pub source_type: String,
    pub category: String,
    pub title_l0: String,
    pub summary_l1: String,
    pub content_l2: String,
    pub fact_key: String,
    pub tags: Vec<String>,
    pub entities: Vec<String>,
    pub importance: f64,
    pub confidence: f64,
    pub tier: String,
    pub status: String,
    pub pinned: bool,
    pub confirmed_by_user: bool,
    pub access_count: i64,
    pub hit_count: i64,
    pub last_accessed_at: f64,
    pub valid_from: f64,
    pub invalidated_at: Option<f64>,
    pub supersedes_memory_id: Option<String>,
    pub superseded_by_memory_id: Option<String>,
    pub embedding_model: Option<String>,
    pub vector_ref: Option<String>,
    pub created_at: f64,
    pub updated_at: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MemoryFragmentEmbeddingRecord {
    pub memory_id: String,
    pub user_id: String,
    pub agent_id: String,
    pub embedding_model: String,
    pub content_hash: String,
    pub vector: Vec<f32>,
    pub dimensions: i64,
    pub updated_at: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MemoryHitRecord {
    pub hit_id: String,
    pub memory_id: String,
    pub user_id: String,
    pub agent_id: String,
    pub session_id: String,
    pub round_id: String,
    pub query_text: String,
    pub reason_json: Value,
    pub lexical_score: f64,
    pub semantic_score: f64,
    pub freshness_score: f64,
    pub importance_score: f64,
    pub final_score: f64,
    pub created_at: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MemoryJobRecord {
    pub job_id: String,
    pub user_id: String,
    pub agent_id: String,
    pub session_id: String,
    pub job_type: String,
    pub status: String,
    pub request_payload: Value,
    pub result_summary: String,
    pub error_message: String,
    pub queued_at: f64,
    pub started_at: f64,
    pub finished_at: f64,
    pub updated_at: f64,
}

#[derive(Debug, Clone, Copy)]
pub struct ListChannelUserBindingsQuery<'a> {
    pub channel: Option<&'a str>,
    pub account_id: Option<&'a str>,
    pub peer_kind: Option<&'a str>,
    pub peer_id: Option<&'a str>,
    pub user_id: Option<&'a str>,
    pub offset: i64,
    pub limit: i64,
}

#[derive(Debug, Clone, Copy)]
pub struct UpdateChannelOutboxStatusParams<'a> {
    pub outbox_id: &'a str,
    pub status: &'a str,
    pub retry_count: i64,
    pub retry_at: f64,
    pub last_error: Option<&'a str>,
    pub delivered_at: Option<f64>,
    pub updated_at: f64,
}

// ---------------------------------------------------------------------------
// Cloud access (local desktop/cli clients logged into this server)
// ---------------------------------------------------------------------------

/// One registered local device. `device_id` is issued by the server; a login
/// reuses the same row per (user, client, name).
#[derive(Debug, Clone)]
pub struct CloudDeviceRecord {
    pub device_id: String,
    pub user_id: String,
    pub client: String,
    pub name: String,
    pub os: Option<String>,
    pub arch: Option<String>,
    pub app_version: Option<String>,
    pub last_seen_at: f64,
    pub created_at: f64,
    pub revoked: bool,
    /// Interlink extension (nullable; see CloudDeviceInterlinkPatch).
    pub interlink: Option<Box<CloudDeviceInterlinkPatch>>,
}

/// One cloud-proxied model call made by a local client. Created at admission
/// (quota is consumed then and never refunded) and finalized when the call
/// finishes or fails.
#[derive(Debug, Clone)]
pub struct CloudCallRecord {
    pub call_id: String,
    pub device_id: String,
    pub user_id: String,
    pub client: String,
    pub local_session_id: Option<String>,
    pub model: String,
    pub provider: Option<String>,
    /// admitted / upstream_error / quota_blocked / queue_timeout / ok
    pub status: String,
    pub quota_consumed: bool,
    pub queue_waited_ms: i64,
    pub prompt_tokens: Option<i64>,
    pub completion_tokens: Option<i64>,
    pub started_at: f64,
    pub finished_at: Option<f64>,
    pub duration_ms: Option<i64>,
    pub error_summary: Option<String>,
}

/// One reported local runtime log line (append-only, own namespace; never
/// touches thread_logs/monitor tables).
#[derive(Debug, Clone)]
pub struct CloudDeviceLogRecord {
    pub seq: i64,
    pub device_id: String,
    pub user_id: String,
    pub client: String,
    pub level: String,
    pub category: String,
    pub event: String,
    pub message: Option<String>,
    pub local_session_id: Option<String>,
    pub created_at: f64,
}

// ---------------------------------------------------------------------------
// Interlink (cloud <-> local): tunnel channels, workspace shadows, remote
// commands, approvals and audit trail. docs/云端本地互通方案.md
// ---------------------------------------------------------------------------

/// Extended interlink columns on `cloud_devices` (Pz: nullable to keep
/// existing rows valid after migration).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CloudDeviceInterlinkPatch {
    pub node_secret_hash: Option<String>,
    pub secret_version: i64,
    pub interlink_enabled: Option<bool>,
    pub user_interlink_enabled: Option<bool>,
    pub capabilities: Option<String>,
    pub policy_overrides: Option<String>,
    pub tunnel_connected: Option<bool>,
    pub last_tunnel_at: Option<f64>,
    /// Instant of the last secret rotation; the previous `secret_version` stays
    /// acceptable for a dual-key grace window (24h) from this moment.
    pub secret_rotated_at: Option<f64>,
}

impl CloudDeviceInterlinkPatch {
    pub fn allows_interlink(&self) -> bool {
        self.interlink_enabled != Some(false) && self.user_interlink_enabled != Some(false)
    }
}

/// One live (or recently closed) interlink tunnel channel.
#[derive(Debug, Clone)]
pub struct InterlinkChannelRecord {
    pub channel_id: String,
    pub device_id: String,
    pub user_id: String,
    pub client: String,
    pub instance_id: String,
    pub protocol_version: i64,
    pub caps: Option<String>,
    pub connected_at: f64,
    pub last_seen_at: f64,
    pub rtt_ms: Option<i64>,
    pub resumed_count: i64,
    pub closed_reason: Option<String>,
}

/// Workspace shadow: one row per persistent node, `revision` bumps on change.
#[derive(Debug, Clone)]
pub struct InterlinkShadowRecord {
    pub device_id: String,
    pub user_id: String,
    pub revision: i64,
    /// JSON: node summary (os/arch/versions/models/usage).
    pub summary: Option<String>,
    /// JSON array: thread directory entries (no message bodies).
    pub threads: Option<String>,
    /// JSON array: scheduled tasks.
    pub tasks: Option<String>,
    /// JSON: workspace projection (per-workspace trees + usage, relative paths only).
    pub workspace: Option<String>,
    /// JSON array: slim `[{workspace_id, name}]` derived from `workspace`, so
    /// node listings can show workspace rows without reading the trees.
    pub workspaces: Option<String>,
    pub synced_at: f64,
}

/// One shadow row reduced to what a node listing needs: revision plus the slim
/// workspace list. Read in one batch by the user-facing node endpoint.
#[derive(Debug, Clone)]
pub struct InterlinkShadowOverview {
    pub device_id: String,
    pub revision: i64,
    /// JSON array `[{workspace_id, name}]`; `None` when the node never synced.
    pub workspaces: Option<String>,
}

/// Remote command ledger entry (idempotency anchor; args stored digested).
#[derive(Debug, Clone)]
pub struct InterlinkCommandRecord {
    pub command_id: String,
    pub direction: String,
    pub actor_user_id: String,
    pub from_node: String,
    pub to_node: String,
    pub kind: String,
    pub args_digest: Option<String>,
    pub approval_state: String,
    pub status: String,
    pub created_at: f64,
    pub acked_at: Option<f64>,
    pub finished_at: Option<f64>,
    pub error_code: Option<String>,
    pub error_summary: Option<String>,
}

/// Approval ticket for human-in-the-loop decisions.
#[derive(Debug, Clone)]
pub struct InterlinkApprovalRecord {
    pub approval_id: String,
    pub command_id: String,
    pub device_id: String,
    pub user_id: String,
    pub prompt: String,
    pub risk_level: String,
    pub state: String,
    pub decided_by: Option<String>,
    pub decided_at: Option<f64>,
    pub expires_at: f64,
}

/// Append-only audit event.
#[derive(Debug, Clone)]
pub struct InterlinkAuditRecord {
    pub seq: i64,
    pub command_id: Option<String>,
    pub approval_id: Option<String>,
    pub actor: String,
    pub from_node: Option<String>,
    pub to_node: Option<String>,
    pub action: String,
    pub detail_digest: Option<String>,
    pub created_at: f64,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ListInterlinkCommandsQuery<'a> {
    pub user_id: Option<&'a str>,
    pub device_id: Option<&'a str>,
    pub kind: Option<&'a str>,
    pub status: Option<&'a str>,
    pub direction: Option<&'a str>,
    pub offset: i64,
    pub limit: i64,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ListInterlinkAuditQuery<'a> {
    pub user_id: Option<&'a str>,
    pub device_id: Option<&'a str>,
    pub action: Option<&'a str>,
    pub since: Option<f64>,
    pub until: Option<f64>,
    pub offset: i64,
    pub limit: i64,
}

#[derive(Debug, Clone, Copy)]
pub struct ListCloudRecordsQuery<'a> {
    pub user_id: Option<&'a str>,
    pub device_id: Option<&'a str>,
    pub model: Option<&'a str>,
    pub status: Option<&'a str>,
    pub offset: i64,
    pub limit: i64,
}

#[derive(Debug, Clone, Copy)]
pub struct ListCloudDeviceLogsQuery<'a> {
    pub user_id: Option<&'a str>,
    pub device_id: Option<&'a str>,
    pub level: Option<&'a str>,
    pub category: Option<&'a str>,
    pub offset: i64,
    pub limit: i64,
}

/// Idempotent batch insert result: how many rows were newly accepted and the
/// highest accepted sequence for the device (drives the local report cursor).
#[derive(Debug, Clone, Copy)]
pub struct CloudLogInsertResult {
    pub accepted: i64,
    pub last_seq: Option<i64>,
}
