// 工作区管理：路径校验、文件读写、目录操作与压缩打包。
use crate::core::atomic_write::atomic_write_text;
use crate::core::blocking;
use crate::i18n;
use crate::path_utils::{
    normalize_path_for_compare, normalize_target_path, strip_windows_verbatim_prefix,
};
use crate::storage::{
    normalize_workspace_container_id, StorageBackend, DEFAULT_SANDBOX_CONTAINER_ID,
    USER_PRIVATE_CONTAINER_ID,
};
use anyhow::{anyhow, Result};
use chrono::{DateTime, Local};
use dashmap::DashMap;
use parking_lot::{Mutex, RwLock};
use regex::Regex;
use serde::Serialize;
use serde_json::{json, Value};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64};
use std::sync::Arc;
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::runtime::Handle;
use tracing::{debug, info, warn};
use walkdir::WalkDir;

const TREE_CACHE_TTL_S: f64 = 5.0;
const TREE_CACHE_IDLE_TTL_S: f64 = 300.0;
const TREE_CACHE_MAX_USERS: usize = 512;
const SEARCH_INDEX_TTL_S: f64 = 10.0;
const SEARCH_INDEX_MAX_ITEMS: usize = 200_000;
const SEARCH_CACHE_IDLE_TTL_S: f64 = 300.0;
const SEARCH_CACHE_MAX_USERS: usize = 256;
const TEMP_FILES_IDLE_TTL_S: f64 = 0.0;
const TEMP_FILES_CLEANUP_INTERVAL_S: f64 = 3600.0;
const SESSION_ACTIVITY_META_PREFIX: &str = "session_activity:";
const PUBLIC_WORKSPACE_ROOT: &str = "/workspaces";
const WORKSPACE_SINGLE_ROOT_ENV: &str = "WUNDER_WORKSPACE_SINGLE_ROOT";
const USER_PRIVATE_PERSISTENT_ROOTS: &[&str] = &["global", "knowledge", "skills"];
pub const DEFAULT_DELETED_SESSION_LOG_GRACE_HOURS: i64 = 24;
// Bound each janitor pass. A failed or contended session keeps its durable
// marker and resumes on a later pass.
const DELETED_SESSION_LOG_CLEANUP_BATCH: i64 = 4;
/// A usage reconciliation pass owns an exclusive advisory lock. When orphan
/// cleanup yields to it, wait before trying again instead of colliding every
/// minute with the same long-running maintenance transaction.
const ORPHAN_SWEEP_BUSY_RETRY_S: f64 = 300.0;
/// Usage summary cache: short TTL, invalidated whenever the tree is marked dirty.
const USAGE_STATS_TTL_S: f64 = 15.0;
const USAGE_STATS_MAX_USERS: usize = 128;
const USAGE_STATS_MAX_ENTRIES: usize = 60_000;
const USAGE_STATS_MAX_DEPTH: usize = 24;
const USAGE_STATS_RECENT_LIMIT: usize = 8;
pub const USAGE_STATS_RECENT_MAX: usize = 32;
const USAGE_STATS_KEY_SEPARATOR: char = '\u{1}';
/// 扁平化作用域的一次性目录迁移标记（per user）。
const FLATTEN_MIGRATION_META_PREFIX: &str = "workspace_flatten_migrated_v2:";
const FLATTEN_MIGRATION_CACHE_MAX: usize = 4096;
/// 云端形态：智能体云端目录固定为用户目录下的 `workspace` 子目录。
/// 作用域 id 以 `__aw__` 标记结尾，与桌面工作区 `__w__`、容器 `__c__`、
/// 历史 agent `__a__`/`__agent__` 后缀互不冲突。
const AGENT_WORKSPACE_SCOPE_MARKER: &str = "__aw__";
/// Ephemeral, server-managed workspace for one externally submitted run. This
/// is distinct from desktop workspaces (`__w__`) and is rooted below an
/// existing sandbox scope, so any server process can resolve it safely.
const EXTERNAL_RUN_WORKSPACE_SCOPE_MARKER: &str = "__external_run__";
pub const AGENT_WORKSPACE_DIR: &str = "workspace";
/// 云端形态拆分后保留在用户目录根的内容；其余工作文件并入智能体云端目录。
const USER_ROOT_KEEPERS: &[&str] = &[
    "global",
    "agents",
    "skills",
    "knowledge",
    ".wunder",
    "tooling.json",
    AGENT_WORKSPACE_DIR,
];

fn effective_temp_cleanup_idle_ttl_s(single_root: bool) -> f64 {
    // Single-root mode points to a user-managed local workspace (CLI/Desktop),
    // so it must never be treated as disposable temp space.
    if single_root {
        0.0
    } else {
        TEMP_FILES_IDLE_TTL_S
    }
}

type WorkspaceEntriesPage = (Vec<WorkspaceEntry>, u64, String, Option<String>, u64);

#[derive(Debug, Clone, Serialize)]
pub struct WorkspaceDirectoryBranch {
    pub path: String,
    pub directories: Vec<WorkspaceEntry>,
    pub total_directories: u64,
}

/// Workspace entry path relative to the user root, always slash-separated;
/// falls back to the absolute form when the entry escapes the root so callers
/// keep an unambiguous value instead of a silently wrong relative one.
fn relative_entry_path(root: &std::path::Path, entry_path: &std::path::Path) -> String {
    entry_path
        .strip_prefix(root)
        .map(|path| path.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| {
            if normalize_path_for_compare(entry_path) == normalize_path_for_compare(root) {
                String::new()
            } else {
                entry_path.to_string_lossy().replace('\\', "/")
            }
        })
}

async fn run_workspace_db<T, F>(label: &'static str, task: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T> + Send + 'static,
{
    blocking::run_db(label, task).await
}

// Maintenance SQL uses transaction-local lock/statement deadlines.  Do not
// put an outer timeout around its blocking worker: a timeout cannot cancel a
// database thread and would clear retention_state while that worker still
// owns its DB permit and may still hold locks.
async fn run_workspace_maintenance_db<T, F>(label: &'static str, task: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T> + Send + 'static,
{
    blocking::run_to_completion(blocking::BlockingKind::Db, label, task).await
}

async fn run_workspace_fs<T, F>(label: &'static str, task: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T> + Send + 'static,
{
    blocking::run_fs(label, task).await
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkspaceEntry {
    pub name: String,
    pub path: String,
    #[serde(rename = "type")]
    pub entry_type: String,
    pub size: u64,
    pub updated_time: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub children: Option<Vec<WorkspaceEntry>>,
}

#[derive(Debug, Clone)]
pub struct WorkspaceTreeSnapshot {
    pub tree: String,
    pub version: u64,
}

/// Bounded usage summary for one workspace subtree.
/// `path` fields of `recent` are always relative to the user workspace root.
#[derive(Debug, Clone, Serialize)]
pub struct WorkspaceUsageSummary {
    pub files: u64,
    pub dirs: u64,
    pub used_bytes: u64,
    /// True when the walk hit `USAGE_STATS_MAX_ENTRIES` and stopped early.
    pub truncated: bool,
    #[serde(default)]
    pub recent: Vec<WorkspaceEntry>,
}

#[derive(Debug, Clone)]
struct UsageStatsCacheEntry {
    summary: WorkspaceUsageSummary,
    built_ts: f64,
    last_access_ts: f64,
}

#[derive(Default)]
struct UsageStatsCache {
    entries: HashMap<String, UsageStatsCacheEntry>,
}

#[derive(Debug, Clone)]
struct TreeCacheEntry {
    tree: String,
    built_ts: f64,
    last_access_ts: f64,
    version: u64,
}

#[derive(Default)]
struct TreeCache {
    cache: HashMap<String, TreeCacheEntry>,
    dirty: HashSet<String>,
}

#[derive(Default)]
struct RetentionState {
    last_cleanup: f64,
    running: bool,
}

#[derive(Default, Clone)]
struct UserUsageCache {
    data: HashMap<String, HashMap<String, i64>>,
    updated_ts: f64,
    refreshing: bool,
}

#[derive(Debug, Clone)]
struct SearchIndexEntry {
    entry: WorkspaceEntry,
    name_lower: String,
    is_dir: bool,
}

#[derive(Debug, Clone)]
struct SearchIndex {
    entries: Arc<Vec<SearchIndexEntry>>,
    built_ts: f64,
    last_access_ts: f64,
    version: u64,
}

#[derive(Debug, Clone)]
pub struct PurgeResult {
    pub chat_sessions: i64,
    pub chat_records: i64,
    pub tool_records: i64,
    pub workspace_deleted: bool,
    pub legacy_history_deleted: bool,
}

pub struct WorkspaceManager {
    root: PathBuf,
    single_root: bool,
    /// Cloud form: one agent per user, so agent/container scoping is flattened
    /// and every user keeps exactly one directory (`root/<user>`).
    /// This is deliberately NOT the CLI/desktop `single_root` switch, which maps
    /// a bare user id onto the shared root path.
    flatten_agent_scope: AtomicBool,
    /// 已完成扁平化目录迁移的用户（进程内记忆，避免每次 ensure 都读 meta）。
    flatten_migration_done: Mutex<HashSet<String>>,
    container_roots: RwLock<HashMap<i32, PathBuf>>,
    /// Desktop workspaces: workspace_id -> real host folder. Scoped ids in the
    /// `{user}__w__{workspace_id}` form resolve to these roots verbatim.
    workspace_roots: RwLock<HashMap<String, PathBuf>>,
    storage: Arc<dyn StorageBackend>,
    stream_event_retention_hours: i64,
    deleted_session_log_grace_hours: AtomicI64,
    retention_interval_s: f64,
    retention_state: Arc<Mutex<RetentionState>>,
    orphan_sweep_last_ts: Arc<AtomicI64>,
    orphan_sweep_retry_not_before: Arc<AtomicI64>,
    orphan_sweep_interval_s: f64,
    temp_cleanup_interval_s: f64,
    temp_cleanup_idle_ttl_s: f64,
    temp_cleanup_state: Arc<Mutex<RetentionState>>,
    versions: DashMap<String, u64>,
    path_guard: Option<Regex>,
    tree_cache: Mutex<TreeCache>,
    tree_cache_ttl_s: f64,
    tree_cache_idle_ttl_s: f64,
    tree_cache_max_users: usize,
    search_cache: Mutex<HashMap<String, SearchIndex>>,
    search_cache_ttl_s: f64,
    search_cache_max_items: usize,
    search_cache_idle_ttl_s: f64,
    search_cache_max_users: usize,
    user_usage_cache: Arc<Mutex<UserUsageCache>>,
    user_usage_cache_ttl_s: f64,
    usage_reconcile_last_ts: Arc<AtomicI64>,
    usage_reconcile_interval_s: f64,
    partitions_ensure_last_ts: Arc<AtomicI64>,
    slow_query_last_ts: Arc<AtomicI64>,
    usage_stats_cache: Mutex<UsageStatsCache>,
    usage_stats_ttl_s: f64,
    usage_stats_max_users: usize,
    /// The last request's item text, memory only: never written to storage,
    /// released with the process.
    context_texts: crate::context_window::ContextTextCache,
}

impl WorkspaceManager {
    pub fn new(
        root: &str,
        storage: Arc<dyn StorageBackend>,
        stream_event_retention_hours: i64,
        container_roots: &HashMap<i32, String>,
    ) -> Self {
        let stream_event_retention_hours =
            normalize_stream_event_retention_hours(stream_event_retention_hours);
        let single_root = workspace_single_root_enabled();
        let temp_cleanup_idle_ttl_s = effective_temp_cleanup_idle_ttl_s(single_root);
        if let Err(err) = storage.ensure_initialized() {
            warn!("storage initialization failed: {err}");
        }
        let normalized_container_roots = normalize_container_roots(container_roots);
        Self {
            root: PathBuf::from(root),
            single_root,
            flatten_agent_scope: AtomicBool::new(false),
            flatten_migration_done: Mutex::new(HashSet::new()),
            container_roots: RwLock::new(normalized_container_roots),
            workspace_roots: RwLock::new(HashMap::new()),
            storage,
            stream_event_retention_hours,
            deleted_session_log_grace_hours: AtomicI64::new(
                DEFAULT_DELETED_SESSION_LOG_GRACE_HOURS,
            ),
            retention_interval_s: 60.0,
            retention_state: Arc::new(Mutex::new(RetentionState::default())),
            orphan_sweep_last_ts: Arc::new(AtomicI64::new(0)),
            orphan_sweep_retry_not_before: Arc::new(AtomicI64::new(0)),
            orphan_sweep_interval_s: 6.0 * 3600.0,
            temp_cleanup_interval_s: TEMP_FILES_CLEANUP_INTERVAL_S,
            temp_cleanup_idle_ttl_s,
            temp_cleanup_state: Arc::new(Mutex::new(RetentionState::default())),
            versions: DashMap::new(),
            path_guard: match Regex::new(r#"[\\:*?\"<>|]"#) {
                Ok(regex) => Some(regex),
                Err(err) => {
                    warn!("invalid workspace path guard regex: {err}");
                    None
                }
            },
            tree_cache: Mutex::new(TreeCache::default()),
            tree_cache_ttl_s: TREE_CACHE_TTL_S,
            tree_cache_idle_ttl_s: TREE_CACHE_IDLE_TTL_S,
            tree_cache_max_users: TREE_CACHE_MAX_USERS,
            search_cache: Mutex::new(HashMap::new()),
            search_cache_ttl_s: SEARCH_INDEX_TTL_S,
            search_cache_max_items: SEARCH_INDEX_MAX_ITEMS,
            search_cache_idle_ttl_s: SEARCH_CACHE_IDLE_TTL_S,
            search_cache_max_users: SEARCH_CACHE_MAX_USERS,
            user_usage_cache: Arc::new(Mutex::new(UserUsageCache::default())),
            user_usage_cache_ttl_s: 300.0,
            usage_reconcile_last_ts: Arc::new(AtomicI64::new(0)),
            usage_reconcile_interval_s: 600.0,
            partitions_ensure_last_ts: Arc::new(AtomicI64::new(0)),
            slow_query_last_ts: Arc::new(AtomicI64::new(0)),
            usage_stats_cache: Mutex::new(UsageStatsCache::default()),
            usage_stats_ttl_s: USAGE_STATS_TTL_S,
            usage_stats_max_users: USAGE_STATS_MAX_USERS,
            context_texts: crate::context_window::ContextTextCache::default(),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn set_deleted_session_log_grace_hours(&self, hours: i64) {
        self.deleted_session_log_grace_hours
            .store(hours.max(0), std::sync::atomic::Ordering::SeqCst);
    }

    pub fn deleted_session_log_grace_hours(&self) -> i64 {
        self.deleted_session_log_grace_hours
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn container_roots(&self) -> HashMap<i32, String> {
        self.container_roots
            .read()
            .iter()
            .map(|(container_id, path)| (*container_id, path.to_string_lossy().to_string()))
            .collect()
    }

    pub fn set_container_roots(&self, container_roots: HashMap<i32, String>) {
        let normalized = normalize_container_roots(&container_roots);
        let mut guard = self.container_roots.write();
        *guard = normalized;
    }

    /// Bind a desktop workspace id to its real host folder. The folder is used
    /// verbatim as the tool root; no sandbox mapping or copy is involved.
    pub fn register_workspace_root(&self, workspace_id: &str, root: &str) {
        let cleaned = workspace_id.trim();
        let root_path = PathBuf::from(root.trim());
        if cleaned.is_empty() || root_path.as_os_str().is_empty() {
            return;
        }
        self.workspace_roots
            .write()
            .insert(cleaned.to_string(), root_path);
    }

    pub fn unregister_workspace_root(&self, workspace_id: &str) {
        self.workspace_roots.write().remove(workspace_id.trim());
    }

    /// Scoped storage key for one desktop workspace.
    pub fn scoped_user_id_for_workspace(&self, user_id: &str, workspace_id: &str) -> String {
        let safe_user = self.safe_user_id(user_id);
        let workspace_id = workspace_id.trim();
        if workspace_id.is_empty() {
            return safe_user;
        }
        format!("{safe_user}{}{}", WORKSPACE_SCOPE_SEPARATOR, workspace_id)
    }

    pub fn workspace_root(&self, user_id: &str) -> PathBuf {
        let safe_id = self.safe_user_id(user_id);
        if let Some((base_scope, run_id)) = extract_external_run_workspace(&safe_id) {
            return self.workspace_root(base_scope).join("runs").join(run_id);
        }
        if let Some(workspace_key) = extract_workspace_key_from_scoped_user(&safe_id) {
            if let Some(path) = self.workspace_roots.read().get(&workspace_key).cloned() {
                return path;
            }
            return self.root.join(safe_id);
        }
        if let Some(plain_user) = extract_agent_workspace_user(&safe_id) {
            // 云端形态：智能体云端目录 = 用户目录下的 workspace 子目录。
            return self.root.join(plain_user).join(AGENT_WORKSPACE_DIR);
        }
        let container_id = extract_container_id_from_scoped_user(&safe_id);
        if let Some(path) = self.container_roots.read().get(&container_id).cloned() {
            return path;
        }
        if self.single_root {
            if container_id == USER_PRIVATE_CONTAINER_ID {
                return self.root.clone();
            }
            return self.root.join(safe_id);
        }
        self.root.join(safe_id)
    }

    /// Enable the cloud form: one agent per user, no agent/container scoping.
    /// 用户目录保持 `root/<user>`（global/agents/skills/knowledge/tooling），
    /// 智能体云端目录收敛为用户目录下的 `workspace` 子目录。CLI/desktop 的
    /// `single_root` 模式是独立开关，不受影响。
    pub fn set_flatten_agent_scope(&self, enabled: bool) {
        self.flatten_agent_scope
            .store(enabled, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn flatten_agent_scope_enabled(&self) -> bool {
        self.flatten_agent_scope
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Opt a single manager into the local single-root layout. Test builds never
    /// inherit `WUNDER_WORKSPACE_SINGLE_ROOT`, so local-mode assertions switch
    /// layout here instead of through process-wide environment.
    #[cfg(test)]
    pub(crate) fn set_single_root(&mut self, enabled: bool) {
        self.single_root = enabled;
        self.temp_cleanup_idle_ttl_s = effective_temp_cleanup_idle_ttl_s(enabled);
    }

    /// 本地单根形态（桌面版、命令行、安卓版）：整台机器只有一个用户，工作区
    /// 之外没有需要隔离的租户。读本机资源的能力据此放行；云端形态必须继续
    /// 守住工作区边界。
    pub fn is_single_root(&self) -> bool {
        self.single_root
    }

    pub fn scoped_user_id(&self, user_id: &str, agent_id: Option<&str>) -> String {
        let safe_user = self.safe_user_id(user_id);
        if self.single_root {
            return safe_user;
        }
        if self.flatten_agent_scope_enabled() {
            // 云端形态：智能体云端目录统一指向用户目录下的 workspace 子目录。
            return format!("{safe_user}{AGENT_WORKSPACE_SCOPE_MARKER}");
        }
        let agent_id = agent_id
            .map(|value| value.trim())
            .filter(|value| !value.is_empty());
        let Some(agent_id) = agent_id else {
            return safe_user;
        };
        let safe_agent = self.safe_scope_component(agent_id);
        if safe_agent.is_empty() {
            safe_user
        } else {
            let scoped = format!(
                "{safe_user}__a__{}",
                self.short_scope_component(&safe_agent)
            );
            let legacy = format!("{safe_user}__agent__{safe_agent}");
            let previous = format!(
                "{safe_user}__a__{}",
                self.short_scope_component_with_len(&safe_agent, 3, 6)
            );
            if scoped == legacy {
                return scoped;
            }
            let scoped_root = self.workspace_root(&scoped);
            let mut migrated = false;
            if !scoped_root.exists() {
                for candidate in [previous.as_str(), legacy.as_str()] {
                    if candidate == scoped.as_str() {
                        continue;
                    }
                    let candidate_root = self.workspace_root(candidate);
                    if candidate_root.exists() {
                        if let Err(err) = fs::rename(&candidate_root, &scoped_root) {
                            warn!("failed to migrate workspace {candidate} -> {scoped}: {err}");
                            return candidate.to_string();
                        }
                        self.clear_workspace_cache(candidate);
                        migrated = true;
                        break;
                    }
                }
            }
            if !migrated && scoped_root.exists() {
                return scoped;
            }
            if self.workspace_root(&previous).exists() {
                return previous;
            }
            scoped
        }
    }

    pub fn scoped_user_id_by_container(&self, user_id: &str, sandbox_container_id: i32) -> String {
        let safe_user = self.safe_user_id(user_id);
        if self.flatten_agent_scope_enabled() {
            if normalize_workspace_container_id(sandbox_container_id) == USER_PRIVATE_CONTAINER_ID {
                return safe_user;
            }
            // 云端形态：智能体（沙箱容器）云端目录统一为用户目录下的 workspace。
            return format!("{safe_user}{AGENT_WORKSPACE_SCOPE_MARKER}");
        }
        let container_id = normalize_workspace_container_id(sandbox_container_id);
        if container_id == USER_PRIVATE_CONTAINER_ID {
            return safe_user;
        }
        format!("{safe_user}__c__{container_id}")
    }

    /// Scope an isolated external run below a container workspace. Callers
    /// pass the already-derived container scope, never a raw user identifier.
    pub fn scoped_external_run_workspace(&self, base_scope: &str, run_id: &str) -> String {
        let base = self.safe_user_id(base_scope);
        let run = self.safe_scope_component(run_id);
        if run.is_empty() {
            base
        } else {
            format!("{base}{EXTERNAL_RUN_WORKSPACE_SCOPE_MARKER}{run}")
        }
    }

    pub fn is_external_run_workspace_scope(&self, workspace_id: &str) -> bool {
        extract_external_run_workspace(workspace_id.trim()).is_some()
    }

    pub fn scoped_user_id_variants(&self, user_id: &str, agent_id: Option<&str>) -> Vec<String> {
        let safe_user = self.safe_user_id(user_id);
        if self.single_root || self.flatten_agent_scope_enabled() {
            return vec![safe_user];
        }
        let agent_id = agent_id
            .map(|value| value.trim())
            .filter(|value| !value.is_empty());
        let Some(agent_id) = agent_id else {
            return vec![safe_user];
        };
        let safe_agent = self.safe_scope_component(agent_id);
        if safe_agent.is_empty() {
            return vec![safe_user];
        }
        let scoped = format!(
            "{safe_user}__a__{}",
            self.short_scope_component(&safe_agent)
        );
        let legacy = format!("{safe_user}__agent__{safe_agent}");
        let previous = format!(
            "{safe_user}__a__{}",
            self.short_scope_component_with_len(&safe_agent, 3, 6)
        );
        let mut variants = vec![scoped, legacy, previous];
        variants.sort();
        variants.dedup();
        variants
    }

    fn safe_user_id(&self, user_id: &str) -> String {
        let cleaned = user_id.trim();
        if cleaned.is_empty() {
            return "anonymous".to_string();
        }
        let output = self.safe_scope_component(cleaned);
        if output.trim().is_empty() {
            "anonymous".to_string()
        } else {
            output
        }
    }

    fn safe_scope_component(&self, value: &str) -> String {
        let cleaned = value.trim();
        if cleaned.is_empty() {
            return String::new();
        }
        let mut output = String::with_capacity(cleaned.len());
        for ch in cleaned.chars() {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                output.push(ch);
            } else {
                output.push('_');
            }
        }
        output
    }

    fn short_scope_component(&self, value: &str) -> String {
        self.short_scope_component_with_len(value, 3, 5)
    }

    fn short_scope_component_with_len(
        &self,
        value: &str,
        prefix_len: usize,
        hash_len: usize,
    ) -> String {
        let cleaned = self.safe_scope_component(value);
        let target_len = prefix_len + hash_len;
        if cleaned.len() <= target_len || hash_len == 0 {
            return cleaned;
        }
        let prefix = cleaned.chars().take(prefix_len).collect::<String>();
        let mask = if hash_len >= 16 {
            u64::MAX
        } else {
            (1u64 << (hash_len * 4)) - 1
        };
        let hash = fnv1a_hash64(cleaned.as_bytes()) & mask;
        format!("{prefix}{hash:0width$x}", width = hash_len)
    }

    fn clear_workspace_cache(&self, user_id: &str) {
        let safe_id = self.safe_user_id(user_id);
        {
            let mut cache = self.tree_cache.lock();
            cache.cache.remove(&safe_id);
            cache.dirty.remove(&safe_id);
        }
        {
            let mut cache = self.search_cache.lock();
            cache.remove(&safe_id);
        }
        let _ = self.versions.remove(&safe_id);
        {
            let mut cache = self.user_usage_cache.lock();
            cache.data.remove(user_id);
            cache.updated_ts = 0.0;
        }
    }

    /// 相对路径与文件树的基准目录：云端形态是智能体云端目录（用户目录下的
    /// `workspace`），其余形态就是该作用域的根目录。
    pub(crate) fn user_root(&self, user_id: &str) -> PathBuf {
        let safe_id = self.safe_user_id(user_id);
        if extract_external_run_workspace(&safe_id).is_some()
            || extract_workspace_key_from_scoped_user(&safe_id).is_some()
        {
            return self.workspace_root(&safe_id);
        }
        if !self.single_root && self.flatten_agent_scope_enabled() {
            return self
                .root
                .join(self.plain_cloud_user_id(&safe_id))
                .join(AGENT_WORKSPACE_DIR);
        }
        self.workspace_root(&safe_id)
    }

    /// `/workspaces/<user>` 这段公共前缀对应的物理目录。云端形态是**用户目录**
    /// （其下的 `workspace` 才是智能体云端目录），因此公共路径、真实路径与沙箱
    /// 容器内可见路径三者同名同义，映射互为逆函数。
    pub(crate) fn public_physical_root(&self, user_id: &str) -> PathBuf {
        let safe_id = self.safe_user_id(user_id);
        // Explicit host workspace/run bindings take precedence over the cloud
        // agent layout, including when both forms share the same AppState.
        if extract_workspace_key_from_scoped_user(&safe_id).is_some()
            || extract_external_run_workspace(&safe_id).is_some()
        {
            return self.workspace_root(&safe_id);
        }
        if !self.single_root && self.flatten_agent_scope_enabled() {
            return self.root.join(self.plain_cloud_user_id(user_id));
        }
        self.user_root(user_id)
    }

    /// 云端形态纯用户名：剥掉智能体云端作用域标记，得到用户目录 id。
    fn plain_cloud_user_id(&self, user_id: &str) -> String {
        let safe_id = self.safe_user_id(user_id);
        match extract_agent_workspace_user(&safe_id) {
            Some(plain) => plain.to_string(),
            None => safe_id,
        }
    }

    pub fn public_root(&self, user_id: &str) -> PathBuf {
        if self.single_root {
            return PathBuf::from(PUBLIC_WORKSPACE_ROOT);
        }
        if self.flatten_agent_scope_enabled() {
            return PathBuf::from(PUBLIC_WORKSPACE_ROOT).join(self.plain_cloud_user_id(user_id));
        }
        let safe_id = self.safe_user_id(user_id);
        PathBuf::from(PUBLIC_WORKSPACE_ROOT).join(safe_id)
    }

    pub fn display_path(&self, user_id: &str, target: &Path) -> String {
        let normalized_target = normalize_target_path(target);
        if self.single_root {
            // 本地形态（CLI/桌面版）没有 /workspaces 公共路由，模型引用与前端渲染
            // 都直接使用本地绝对路径，避免云端公共路径形态泄漏到本地会话。
            // canonicalize 会带出 Windows verbatim 前缀，展示路径必须剥掉，
            // 否则 `//?/` 开头的来源会被前端分类器当作网络路径拒绝。
            return strip_windows_verbatim_prefix(&normalized_target.to_string_lossy())
                .replace('\\', "/");
        }
        let public_physical_root = self.public_physical_root(user_id);
        let normalized_user_root = normalize_target_path(&public_physical_root);
        if let Ok(rel) = normalized_target.strip_prefix(&normalized_user_root) {
            let public_root = self.public_root(user_id);
            let display = if rel.as_os_str().is_empty() {
                public_root
            } else {
                public_root.join(rel)
            };
            let mut text = display.to_string_lossy().replace('\\', "/");
            if rel.as_os_str().is_empty() && !text.ends_with('/') {
                text.push('/');
            }
            return text;
        }
        strip_windows_verbatim_prefix(&normalized_target.to_string_lossy()).to_string()
    }

    pub fn map_public_path(&self, user_id: &str, target: &Path) -> Option<PathBuf> {
        let public_root = self.public_root(user_id);
        if !target.starts_with(&public_root) {
            return None;
        }
        let rel = target.strip_prefix(&public_root).ok()?;
        let physical_root = self.public_physical_root(user_id);
        if rel.as_os_str().is_empty() {
            Some(physical_root)
        } else {
            Some(physical_root.join(rel))
        }
    }

    pub fn replace_public_root_in_text(&self, user_id: &str, text: &str) -> String {
        let public_root = self
            .public_root(user_id)
            .to_string_lossy()
            .replace('\\', "/");
        if public_root.is_empty() {
            return text.to_string();
        }
        let user_root = self
            .public_physical_root(user_id)
            .to_string_lossy()
            .replace('\\', "/");
        if public_root == user_root || !text.contains(&public_root) {
            return text.to_string();
        }
        text.replace(&public_root, &user_root)
    }

    /// Per-thread meta keys share one shape: the user and the session are made
    /// filesystem/key safe, and the prefix says what fact the value holds.
    fn session_meta_key(&self, prefix: &str, user_id: &str, session_id: &str) -> String {
        let safe_user = self.safe_user_id(user_id);
        let safe_session = session_id
            .trim()
            .chars()
            .map(|ch| {
                if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                    ch
                } else {
                    '_'
                }
            })
            .collect::<String>();
        let safe_session = if safe_session.trim().is_empty() {
            "default".to_string()
        } else {
            safe_session
        };
        format!("{prefix}:{safe_user}:{safe_session}")
    }

    pub fn load_provider_file_uploads(&self, scope: &str) -> Value {
        let key = format!("provider_file_uploads:v1:{scope}");
        self.storage
            .get_meta(&key)
            .ok()
            .flatten()
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({}))
    }

    pub fn save_provider_file_uploads(&self, scope: &str, uploads: &Value) {
        if !uploads.is_object() {
            return;
        }
        let key = format!("provider_file_uploads:v1:{scope}");
        if let Ok(serialized) = serde_json::to_string(uploads) {
            let _ = self.storage.set_meta(&key, &serialized);
        }
    }

    fn session_context_tokens_key(&self, user_id: &str, session_id: &str) -> String {
        self.session_meta_key("session_context_tokens", user_id, session_id)
    }

    fn session_context_window_key(&self, user_id: &str, session_id: &str) -> String {
        self.session_meta_key("session_context_window", user_id, session_id)
    }

    fn session_compacted_key(&self, user_id: &str, session_id: &str) -> String {
        self.session_meta_key("session_compacted", user_id, session_id)
    }

    /// Whether this thread has ever been through a context compaction. The
    /// composer's brain gauge paints red from then on so the user can see at a
    /// glance that the visible history is a summary, not the original turns.
    pub fn load_session_compacted(&self, user_id: &str, session_id: &str) -> bool {
        let key = self.session_compacted_key(user_id, session_id);
        self.storage
            .get_meta(&key)
            .ok()
            .flatten()
            .is_some_and(|raw| raw.trim() == "1")
    }

    pub fn save_session_compacted(&self, user_id: &str, session_id: &str, compacted: bool) {
        let key = self.session_compacted_key(user_id, session_id);
        let _ = self
            .storage
            .set_meta(&key, if compacted { "1" } else { "0" });
    }

    fn session_compaction_display_key(&self, user_id: &str, session_id: &str) -> String {
        self.session_meta_key("session_compaction_display", user_id, session_id)
    }

    /// What this thread's current compaction really did, for a shell's
    /// compaction block.
    ///
    /// The thread's newest committed checkpoint is the only thing consulted, so
    /// the answer can never describe a checkpoint the thread no longer has: a
    /// record that does not match it is stale (the thread was rewound, purged
    /// or compacted again) and is not shown. A thread compacted before this
    /// projection existed still reports its summary — with its input/output
    /// figures and source counts unknown, because those lived in the compaction
    /// pass and cannot be derived from the thread afterwards.
    ///
    /// The record is keyed by user *and* thread, so one thread's figures can
    /// never be read under another.
    pub fn load_compaction_display(
        &self,
        user_id: &str,
        session_id: &str,
    ) -> Option<crate::context_window::CompactionDisplay> {
        // Fast path: a thread that has never committed a compaction has no
        // checkpoint to look for, so nothing is read or scanned for it.
        let compacted = self.load_session_compacted(user_id, session_id);
        let record = self.load_compaction_record(user_id, session_id);
        if !compacted && record.is_none() {
            return None;
        }
        let checkpoint = self.latest_compaction_checkpoint(user_id, session_id)?;
        let summary = checkpoint.summary;
        let has_summary = checkpoint.has_summary;
        let mut display = match record {
            Some(record)
                if record.matches_checkpoint(&checkpoint.turn_id, &summary, has_summary) =>
            {
                record.display()
            }
            // The record describes a checkpoint the thread no longer has (a
            // rewind, a purged log, or a second compaction that changed the
            // summary). Its figures would describe the wrong request, so the
            // committed summary is still shown but the figures are unknown.
            Some(_) => crate::context_window::display_from_checkpoint(&summary, has_summary),
            // A thread compacted before this projection existed: same rule.
            None => crate::context_window::display_from_checkpoint(&summary, has_summary),
        };
        // The summary itself always comes from the checkpoint: the block shows
        // what the model received, never the pre-guard candidate text.
        display.has_summary = has_summary;
        display.summary_text = if has_summary { summary } else { String::new() };
        display.summary_preview = if has_summary {
            crate::context_window::compaction_preview(&display.summary_text)
        } else {
            String::new()
        };
        Some(display)
    }

    /// The committed summary text the model actually received for this thread's
    /// current compaction.
    ///
    /// This is the one place the full summary is returned; the block carries a
    /// bounded preview and a fingerprint instead, so an overview or snapshot
    /// payload can never leak the whole text. `None` when the thread never
    /// committed a checkpoint or when the context guard removed the summary
    /// (the model never saw one, so none may be shown). The text is always the
    /// checkpoint's own, whatever state a stale record is in.
    pub fn load_compaction_summary_text(&self, user_id: &str, session_id: &str) -> Option<String> {
        if !self.load_session_compacted(user_id, session_id) {
            return None;
        }
        let checkpoint = self.latest_compaction_checkpoint(user_id, session_id)?;
        if !checkpoint.has_summary {
            return None;
        }
        Some(checkpoint.summary)
    }

    pub async fn load_compaction_display_async(
        self: &Arc<Self>,
        user_id: &str,
        session_id: &str,
    ) -> Option<crate::context_window::CompactionDisplay> {
        let user_id = user_id.to_string();
        let session_id = session_id.to_string();
        let workspace = Arc::clone(self);
        run_workspace_db("workspace.load_compaction_display", move || {
            Ok(workspace.load_compaction_display(&user_id, &session_id))
        })
        .await
        .unwrap_or(None)
    }

    pub async fn load_compaction_summary_text_async(
        self: &Arc<Self>,
        user_id: &str,
        session_id: &str,
    ) -> Option<String> {
        let user_id = user_id.to_string();
        let session_id = session_id.to_string();
        let workspace = Arc::clone(self);
        run_workspace_db("workspace.load_compaction_summary_text", move || {
            Ok(workspace.load_compaction_summary_text(&user_id, &session_id))
        })
        .await
        .unwrap_or(None)
    }

    /// Drop the compaction projection together with its thread. Called by the
    /// purge paths; a stale record would otherwise describe a checkpoint that
    /// no longer exists.
    pub fn delete_compaction_display(&self, user_id: &str, session_id: &str) -> bool {
        let key = self.session_compaction_display_key(user_id, session_id);
        // Remove exactly this key: a prefix delete would also match a thread
        // whose id merely starts with this one.
        for _ in 0..2 {
            let Ok(Some(current)) = self.storage.get_meta(&key) else {
                return false;
            };
            match self
                .storage
                .compare_and_swap_meta(&key, Some(&current), None)
            {
                Ok(true) => return true,
                Ok(false) => continue,
                Err(_) => return false,
            }
        }
        false
    }

    fn load_compaction_record(
        &self,
        user_id: &str,
        session_id: &str,
    ) -> Option<crate::context_window::CompactionRecord> {
        let key = self.session_compaction_display_key(user_id, session_id);
        self.storage.get_meta(&key).ok().flatten().and_then(|raw| {
            serde_json::from_str::<crate::context_window::CompactionRecord>(raw.trim()).ok()
        })
    }

    /// Publish what a compaction that has just committed did.
    ///
    /// Only the post-commit path may call this: a block must never describe a
    /// compaction the thread does not have. The record stores numbers and
    /// bounded excerpts, never the summary text.
    pub(crate) fn save_compaction_display(
        &self,
        user_id: &str,
        session_id: &str,
        record: &crate::context_window::CompactionRecord,
    ) {
        let Ok(serialized) = serde_json::to_string(record) else {
            return;
        };
        let key = self.session_compaction_display_key(user_id, session_id);
        let _ = self.storage.set_meta(&key, &serialized);
    }

    pub(crate) async fn save_compaction_display_async(
        self: &Arc<Self>,
        user_id: &str,
        session_id: &str,
        record: crate::context_window::CompactionRecord,
    ) {
        let user_id = user_id.to_string();
        let session_id = session_id.to_string();
        let workspace = Arc::clone(self);
        let _ = run_workspace_db("workspace.save_compaction_display", move || {
            workspace.save_compaction_display(&user_id, &session_id, &record);
            Ok(())
        })
        .await;
    }

    /// The thread's newest committed compaction checkpoint, reduced to the
    /// summary the model received plus its identity.
    ///
    /// One bounded storage read: no model context is loaded, so a thread whose
    /// live input is huge or over its read budget still reports its summary.
    fn latest_compaction_checkpoint(
        &self,
        user_id: &str,
        session_id: &str,
    ) -> Option<wunder_core::thread_store::LatestCompactionCheckpoint> {
        self.storage
            .latest_compaction_checkpoint(user_id, session_id)
            .ok()
            .flatten()
    }

    fn session_reasoning_effort_key(&self, user_id: &str, session_id: &str) -> String {
        let safe_user = self.safe_user_id(user_id);
        let safe_session = session_id
            .trim()
            .chars()
            .map(|ch| {
                if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                    ch
                } else {
                    '_'
                }
            })
            .collect::<String>();
        let safe_session = if safe_session.trim().is_empty() {
            "default".to_string()
        } else {
            safe_session
        };
        format!("session_reasoning_effort:{safe_user}:{safe_session}")
    }

    fn session_model_key(&self, user_id: &str, session_id: &str) -> String {
        let safe_user = self.safe_user_id(user_id);
        let safe_session = session_id
            .trim()
            .chars()
            .map(|ch| {
                if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                    ch
                } else {
                    '_'
                }
            })
            .collect::<String>();
        let safe_session = if safe_session.trim().is_empty() {
            "default".to_string()
        } else {
            safe_session
        };
        format!("session_model:{safe_user}:{safe_session}")
    }

    fn session_dive_mode_key(&self, user_id: &str, session_id: &str) -> String {
        let safe_user = self.safe_user_id(user_id);
        let safe_session = session_id
            .trim()
            .chars()
            .map(|ch| {
                if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                    ch
                } else {
                    '_'
                }
            })
            .collect::<String>();
        let safe_session = if safe_session.trim().is_empty() {
            "default".to_string()
        } else {
            safe_session
        };
        format!("session_dive_mode:{safe_user}:{safe_session}")
    }

    fn session_context_overflow_key(&self, user_id: &str, session_id: &str) -> String {
        let safe_user = self.safe_user_id(user_id);
        let safe_session = session_id
            .trim()
            .chars()
            .map(|ch| {
                if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                    ch
                } else {
                    '_'
                }
            })
            .collect::<String>();
        let safe_session = if safe_session.trim().is_empty() {
            "default".to_string()
        } else {
            safe_session
        };
        format!("session_context_overflow:{safe_user}:{safe_session}")
    }

    fn session_context_limit_hint_key(&self, user_id: &str, session_id: &str) -> String {
        let safe_user = self.safe_user_id(user_id);
        let safe_session = session_id
            .trim()
            .chars()
            .map(|ch| {
                if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                    ch
                } else {
                    '_'
                }
            })
            .collect::<String>();
        let safe_session = if safe_session.trim().is_empty() {
            "default".to_string()
        } else {
            safe_session
        };
        format!("session_context_limit_hint:{safe_user}:{safe_session}")
    }

    fn session_sent_prefix_key(&self, user_id: &str, session_id: &str) -> String {
        let safe_user = self.safe_user_id(user_id);
        let safe_session = session_id
            .trim()
            .chars()
            .map(|ch| {
                if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                    ch
                } else {
                    '_'
                }
            })
            .collect::<String>();
        let safe_session = if safe_session.trim().is_empty() {
            "default".to_string()
        } else {
            safe_session
        };
        ["session_sent_prefix", &safe_user, &safe_session].join(":")
    }

    fn session_frozen_tool_overrides_key(&self, user_id: &str, session_id: &str) -> String {
        let safe_user = self.safe_user_id(user_id);
        let safe_session = session_id
            .trim()
            .chars()
            .map(|ch| {
                if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                    ch
                } else {
                    '_'
                }
            })
            .collect::<String>();
        let safe_session = if safe_session.trim().is_empty() {
            "default".to_string()
        } else {
            safe_session
        };
        format!("session_frozen_tool_overrides:{safe_user}:{safe_session}")
    }

    fn session_frozen_tool_call_mode_key(&self, user_id: &str, session_id: &str) -> String {
        let safe_user = self.safe_user_id(user_id);
        let safe_session = session_id
            .trim()
            .chars()
            .map(|ch| {
                if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                    ch
                } else {
                    '_'
                }
            })
            .collect::<String>();
        let safe_session = if safe_session.trim().is_empty() {
            "default".to_string()
        } else {
            safe_session
        };
        format!("session_frozen_tool_call_mode:{safe_user}:{safe_session}")
    }

    fn session_frozen_tool_profile_key(&self, user_id: &str, session_id: &str) -> String {
        let safe_user = self.safe_user_id(user_id);
        let safe_session = session_id
            .trim()
            .chars()
            .map(|ch| {
                if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                    ch
                } else {
                    '_'
                }
            })
            .collect::<String>();
        let safe_session = if safe_session.trim().is_empty() {
            "default".to_string()
        } else {
            safe_session
        };
        format!("session_frozen_tool_profile:{safe_user}:{safe_session}")
    }

    fn maybe_schedule_retention_cleanup(&self) {
        let grace_hours = self.deleted_session_log_grace_hours();
        let now = now_ts();
        let orphan_due = {
            let last = self
                .orphan_sweep_last_ts
                .load(std::sync::atomic::Ordering::SeqCst) as f64;
            let retry_not_before =
                self.orphan_sweep_retry_not_before
                    .load(std::sync::atomic::Ordering::SeqCst) as f64;
            (last <= 0.0 || now - last >= self.orphan_sweep_interval_s) && now >= retry_not_before
        };
        // Usage summary reconcile keeps per-user counters exact without any
        // write-path cost; partitions roll forward so new months always have
        // a landing place before the first row arrives.
        let usage_due = {
            let last = self
                .usage_reconcile_last_ts
                .load(std::sync::atomic::Ordering::SeqCst) as f64;
            last <= 0.0 || now - last >= self.usage_reconcile_interval_s
        };
        let partitions_due = {
            let last = self
                .partitions_ensure_last_ts
                .load(std::sync::atomic::Ordering::SeqCst) as f64;
            last <= 0.0 || now - last >= 86400.0
        };
        // Slow-query guardrail: periodic peek at the backend's statement
        // statistics keeps O(full-scan) additions a log-line discovery.
        let slow_query_due = {
            let last = self
                .slow_query_last_ts
                .load(std::sync::atomic::Ordering::SeqCst) as f64;
            last <= 0.0 || now - last >= 3600.0
        };
        // Always poll deletion markers, including zero-grace deletions whose
        // first attempt failed. Maintenance failures must not bypass the
        // scheduling interval and flood the database on every workspace read.
        {
            let mut state = self.retention_state.lock();
            if state.running || now - state.last_cleanup < self.retention_interval_s {
                return;
            }
            state.running = true;
            state.last_cleanup = now;
        }
        let storage = self.storage.clone();
        // Stream events are replay buffers; only rows older than the retention
        // window are removed, chat history stays durable.
        let retention_enabled = self.stream_event_retention_hours > 0;
        let cutoff = now - (self.stream_event_retention_hours as f64) * 3600.0;
        // Orphan sweep only considers log rows older than an hour so a session
        // being created can never race the sweep.
        let orphan_cutoff = now - 3600.0;
        let run_orphan_sweep = orphan_due;
        let run_usage_reconcile = usage_due;
        let run_partitions_ensure = partitions_due;
        let run_slow_query_report = slow_query_due;
        let state = self.retention_state.clone();
        let orphan_flag = self.orphan_sweep_last_ts.clone();
        let orphan_retry_not_before = self.orphan_sweep_retry_not_before.clone();
        let usage_flag = self.usage_reconcile_last_ts.clone();
        let partitions_flag = self.partitions_ensure_last_ts.clone();
        let slow_query_flag = self.slow_query_last_ts.clone();
        if let Ok(handle) = Handle::try_current() {
            handle.spawn(async move {
                let result =
                    run_workspace_maintenance_db("workspace.retention.cleanup", move || {
                        if retention_enabled {
                            match storage.cleanup_retention(cutoff) {
                                Ok(deleted) => {
                                    let removed =
                                        deleted.get("stream_events").copied().unwrap_or(0);
                                    if removed > 0 {
                                        info!(removed, cutoff, "expired stream events removed");
                                    }
                                }
                                Err(error) => {
                                    warn!(error = %format_args!("{error:#}"), "stream event retention slice incomplete")
                                }
                            }
                        }
                        cleanup_expired_deleted_session_logs(storage.as_ref(), grace_hours, now);
                        if run_orphan_sweep {
                            run_orphan_sweep_once(
                                storage.as_ref(),
                                &orphan_flag,
                                &orphan_retry_not_before,
                                orphan_cutoff,
                                now,
                            );
                        }
                        if run_usage_reconcile {
                            match storage.reconcile_user_usage(false) {
                                Ok(()) => {
                                    usage_flag.store(
                                        now_ts() as i64,
                                        std::sync::atomic::Ordering::SeqCst,
                                    );
                                }
                                Err(error) => {
                                    warn!(error = %format_args!("{error:#}"), "usage summary reconcile failed");
                                }
                            }
                        }
                        if run_partitions_ensure {
                            match storage.ensure_time_partitions_current() {
                                Ok(()) => {
                                    partitions_flag.store(
                                        now_ts() as i64,
                                        std::sync::atomic::Ordering::SeqCst,
                                    );
                                }
                                Err(error) => {
                                    warn!(error = %format_args!("{error:#}"), "time partition roll-forward failed");
                                }
                            }
                        }
                        if run_slow_query_report && storage.report_slow_queries().is_ok() {
                            slow_query_flag
                                .store(now_ts() as i64, std::sync::atomic::Ordering::SeqCst);
                        }
                        Ok(())
                    })
                    .await;
                if let Err(error) = result {
                    warn!(error = %format_args!("{error:#}"), "workspace retention cleanup failed");
                }
                let mut guard = state.lock();
                guard.running = false;
            });
        } else {
            if retention_enabled {
                if let Ok(deleted) = storage.cleanup_retention(cutoff) {
                    let removed = deleted.get("stream_events").copied().unwrap_or(0);
                    if removed > 0 {
                        info!(removed, cutoff, "expired stream events removed");
                    }
                }
            }
            cleanup_expired_deleted_session_logs(storage.as_ref(), grace_hours, now);
            if run_orphan_sweep {
                run_orphan_sweep_once(
                    storage.as_ref(),
                    &orphan_flag,
                    &orphan_retry_not_before,
                    orphan_cutoff,
                    now,
                );
            }
            if run_usage_reconcile {
                match storage.reconcile_user_usage(false) {
                    Ok(()) => {
                        usage_flag.store(now_ts() as i64, std::sync::atomic::Ordering::SeqCst)
                    }
                    Err(error) => {
                        warn!(error = %format_args!("{error:#}"), "usage summary reconcile failed");
                    }
                }
            }
            if run_partitions_ensure {
                match storage.ensure_time_partitions_current() {
                    Ok(()) => {
                        partitions_flag.store(now_ts() as i64, std::sync::atomic::Ordering::SeqCst)
                    }
                    Err(error) => {
                        warn!(error = %format_args!("{error:#}"), "time partition roll-forward failed");
                    }
                }
            }
            if run_slow_query_report && storage.report_slow_queries().is_ok() {
                slow_query_flag.store(now_ts() as i64, std::sync::atomic::Ordering::SeqCst);
            }
            let mut guard = state.lock();
            guard.running = false;
        }
    }

    fn maybe_schedule_temp_cleanup(&self) {
        if self.temp_cleanup_idle_ttl_s <= 0.0 {
            return;
        }
        let now = now_ts();
        {
            let mut state = self.temp_cleanup_state.lock();
            if state.running || now - state.last_cleanup < self.temp_cleanup_interval_s {
                return;
            }
            state.running = true;
            state.last_cleanup = now;
        }
        let root = self.root.clone();
        let storage = self.storage.clone();
        let idle_ttl_s = self.temp_cleanup_idle_ttl_s;
        let state = self.temp_cleanup_state.clone();
        if let Ok(handle) = Handle::try_current() {
            handle.spawn(async move {
                let _ = run_workspace_fs("workspace.temp.cleanup", move || {
                    cleanup_idle_temp_files(&root, &storage, idle_ttl_s);
                    Ok(())
                })
                .await;
                let mut guard = state.lock();
                guard.running = false;
            });
        } else {
            cleanup_idle_temp_files(&root, &storage, idle_ttl_s);
            let mut guard = state.lock();
            guard.running = false;
        }
    }

    pub fn resolve_path(&self, user_id: &str, path: &str) -> Result<PathBuf> {
        let trimmed = path.trim();
        if trimmed.is_empty() || trimmed == "." {
            return Ok(self.user_root(user_id));
        }
        let user_root = self.user_root(user_id);
        let public_like = trimmed.replace('\\', "/");
        let public_target = public_like
            .strip_prefix("workspaces/")
            .or_else(|| public_like.strip_prefix("/workspaces/"))
            .map(|public_relative| PathBuf::from(PUBLIC_WORKSPACE_ROOT).join(public_relative));
        if let Some(public_target) = public_target {
            if let Some(mapped) = self.map_public_path(user_id, &public_target) {
                return Ok(mapped);
            }
            // 认不出本用户前缀的 `/workspaces/...` 不再判越界：云端文件工具都在沙盒
            // 内执行（`allow_roots = ["/"]`，且沙盒只挂载本用户目录），这段前缀在容器
            // 里就是真实路径，按字面使用即可。授权放开的是路径边界，不是租户边界。
            return Ok(public_target);
        }
        let target_path = Path::new(trimmed);
        if target_path.is_absolute() {
            if let Some(mapped) = self.map_public_path(user_id, target_path) {
                return Ok(mapped);
            }
            return Ok(target_path.to_path_buf());
        }
        if let Some(ref guard) = self.path_guard {
            if guard.is_match(trimmed) && !trimmed.is_empty() {
                return Err(anyhow!("路径包含非法字符"));
            }
        }
        let target = normalize_target_path(&user_root.join(target_path));
        Ok(target)
    }

    pub fn ensure_user_root(&self, user_id: &str) -> Result<PathBuf> {
        let user_root = self.user_root(user_id);
        let safe_id = self.safe_user_id(user_id);
        if extract_external_run_workspace(&safe_id).is_some() {
            fs::create_dir_all(&user_root)?;
            return Ok(user_root);
        }
        // A desktop workspace points at a real host folder; silently recreating
        // it after the user moved or unplugged it would hide the problem.
        if extract_workspace_key_from_scoped_user(&safe_id).is_some() {
            if !user_root.exists() {
                return Err(anyhow::anyhow!(i18n::t("workspace.root_missing")
                    .replace("{path}", &user_root.to_string_lossy())));
            }
            return Ok(user_root);
        }
        if self.flatten_agent_scope_enabled() {
            // 云端形态：用户目录保留，智能体云端目录 = 用户目录下的 workspace。
            fs::create_dir_all(self.root.join(self.plain_cloud_user_id(user_id)))?;
        }
        fs::create_dir_all(&user_root)?;
        self.migrate_legacy_scoped_dirs(&self.plain_cloud_user_id(user_id));
        Ok(user_root)
    }

    /// 云端形态一次性迁移：把历史按智能体/容器隔离的目录
    /// （`{user}__a__*` / `{user}__agent__*` / `{user}__c__*`）以及用户目录根内
    /// 的工作文件并入智能体云端目录（`root/<user>/workspace`）；用户目录只保留
    /// 全局配置（global/agents/skills/knowledge/tooling/worker-card）。
    /// 每个用户只做一次（进程内记忆 + 持久 meta 标记），重名追加 `(2)`、`(3)`… 后缀。
    fn migrate_legacy_scoped_dirs(&self, safe_user: &str) {
        if !self.flatten_agent_scope_enabled() || safe_user.is_empty() {
            return;
        }
        {
            let mut guard = self.flatten_migration_done.lock();
            if guard.contains(safe_user) {
                return;
            }
            if guard.len() >= FLATTEN_MIGRATION_CACHE_MAX {
                guard.clear();
            }
        }
        let meta_key = format!("{FLATTEN_MIGRATION_META_PREFIX}{safe_user}");
        if matches!(self.storage.get_meta(&meta_key), Ok(Some(_))) {
            self.flatten_migration_done
                .lock()
                .insert(safe_user.to_string());
            return;
        }
        let user_dir = self.root.join(safe_user);
        let agent_dir = user_dir.join(AGENT_WORKSPACE_DIR);
        let mut moved = 0_usize;
        let mut merged_dirs = 0_usize;
        // 1) 历史 agent/容器隔离目录内容并入智能体云端目录。
        if let Ok(entries) = fs::read_dir(&self.root) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if !is_legacy_scope_dir_for(&name, safe_user) {
                    continue;
                }
                let source = entry.path();
                if !source.is_dir() {
                    continue;
                }
                if let Err(err) = fs::create_dir_all(&agent_dir) {
                    warn!("flatten migration: create agent workspace dir failed: {err}");
                    return;
                }
                moved += move_dir_contents_merging(&source, &agent_dir, &|_| false);
                if fs::read_dir(&source)
                    .map(|mut iter| iter.next().is_none())
                    .unwrap_or(false)
                {
                    let _ = fs::remove_dir(&source);
                }
                merged_dirs += 1;
            }
        }
        // 2) 用户目录根内的工作文件并入智能体云端目录，全局配置保留在用户目录。
        if user_dir.is_dir() {
            if let Err(err) = fs::create_dir_all(&agent_dir) {
                warn!("flatten migration: create agent workspace dir failed: {err}");
                return;
            }
            moved += move_dir_contents_merging(&user_dir, &agent_dir, &is_user_root_keeper);
        }
        if let Err(err) = self.storage.set_meta(&meta_key, "1") {
            warn!("flatten migration: persist marker failed: {err}");
        }
        self.flatten_migration_done
            .lock()
            .insert(safe_user.to_string());
        if moved > 0 || merged_dirs > 0 {
            info!(
                user = safe_user,
                merged_dirs, moved, "merged legacy agent workspace files into the agent cloud dir"
            );
            self.clear_workspace_cache(safe_user);
        }
    }

    /// Bounded, briefly cached usage summary for one workspace subtree.
    ///
    /// The walk stops at `USAGE_STATS_MAX_ENTRIES` entries and reports
    /// `truncated = true` instead of stalling on a huge tree.
    pub fn workspace_usage_summary(
        &self,
        user_id: &str,
        relative_path: &str,
        recent_limit: usize,
    ) -> Result<WorkspaceUsageSummary> {
        let safe_id = self.safe_user_id(user_id);
        let normalized = normalize_relative_path(relative_path);
        let key = format!("{safe_id}{USAGE_STATS_KEY_SEPARATOR}{normalized}");
        let now = now_ts();
        if let Some(summary) = self.cached_usage_summary(&key, now) {
            return Ok(summary);
        }
        let target = if normalized.is_empty() {
            self.ensure_user_root(&safe_id)?
        } else {
            self.resolve_path(&safe_id, &normalized)?
        };
        if !target.exists() {
            return Err(anyhow!(i18n::t("workspace.error.path_not_found")));
        }
        let user_root = self.user_root(&safe_id);
        let limit = recent_limit.min(USAGE_STATS_RECENT_MAX);
        let summary = compute_workspace_usage(&user_root, &target, limit);
        self.store_usage_summary(key, &summary, now);
        Ok(summary)
    }

    pub async fn workspace_usage_summary_async(
        self: &Arc<Self>,
        user_id: &str,
        relative_path: &str,
        recent_limit: usize,
    ) -> Result<WorkspaceUsageSummary> {
        let user_id = user_id.to_string();
        let relative_path = relative_path.to_string();
        let workspace = Arc::clone(self);
        run_workspace_fs("workspace.usage_summary", move || {
            workspace.workspace_usage_summary(&user_id, &relative_path, recent_limit)
        })
        .await
    }

    fn cached_usage_summary(&self, key: &str, now: f64) -> Option<WorkspaceUsageSummary> {
        let mut cache = self.usage_stats_cache.lock();
        let stale = match cache.entries.get(key) {
            Some(entry) => now - entry.built_ts > self.usage_stats_ttl_s,
            None => return None,
        };
        if stale {
            cache.entries.remove(key);
            return None;
        }
        let entry = cache.entries.get_mut(key)?;
        entry.last_access_ts = now;
        Some(entry.summary.clone())
    }

    fn store_usage_summary(&self, key: String, summary: &WorkspaceUsageSummary, now: f64) {
        let mut cache = self.usage_stats_cache.lock();
        cache.entries.insert(
            key,
            UsageStatsCacheEntry {
                summary: summary.clone(),
                built_ts: now,
                last_access_ts: now,
            },
        );
        if cache.entries.len() > self.usage_stats_max_users {
            evict_usage_stats_locked(&mut cache, self.usage_stats_max_users, now);
        }
    }

    /// Drop cached usage summaries for one workspace id (all subtree keys).
    pub fn invalidate_usage_stats(&self, user_id: &str) {
        let prefix = format!("{}{USAGE_STATS_KEY_SEPARATOR}", self.safe_user_id(user_id));
        let mut cache = self.usage_stats_cache.lock();
        cache.entries.retain(|key, _| !key.starts_with(&prefix));
    }

    pub fn touch_user_session(&self, user_id: &str) {
        let safe_id = self.safe_user_id(user_id);
        let key = session_activity_key(&safe_id);
        let now = now_ts();
        if let Err(err) = self.storage.set_meta(&key, &now.to_string()) {
            warn!("failed to record session activity for {safe_id}: {err}");
        }
        self.maybe_schedule_temp_cleanup();
    }

    #[allow(clippy::too_many_arguments)]
    pub fn list_workspace_entries(
        &self,
        user_id: &str,
        relative_path: &str,
        keyword: Option<&str>,
        offset: u64,
        limit: u64,
        sort_by: &str,
        order: &str,
    ) -> Result<WorkspaceEntriesPage> {
        let normalized = normalize_relative_path(relative_path);
        let target = self.resolve_path(
            user_id,
            if normalized.is_empty() {
                "."
            } else {
                &normalized
            },
        )?;
        if !target.exists() {
            return Err(anyhow!(i18n::t("workspace.error.path_not_found")));
        }
        if !target.is_dir() {
            return Err(anyhow!(i18n::t("workspace.error.path_not_dir")));
        }

        let root = normalize_target_path(&self.user_root(user_id));
        let keyword = keyword.unwrap_or("").trim().to_lowercase();
        let mut entries: Vec<(WorkspaceEntry, f64)> = Vec::new();
        for entry in fs::read_dir(&target)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().to_string();
            if !keyword.is_empty() && !name.to_lowercase().contains(&keyword) {
                continue;
            }
            let meta = entry.metadata()?;
            let updated_ts = meta
                .modified()
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map(|duration| duration.as_secs_f64())
                .unwrap_or(0.0);
            let updated = meta.modified().ok().map(|time| {
                let dt: DateTime<Local> = time.into();
                dt.to_rfc3339()
            });
            let entry_type = if meta.is_dir() { "dir" } else { "file" };
            let entry_path = normalize_target_path(entry.path().as_path());
            let rel_path = relative_entry_path(&root, &entry_path);
            let entry = WorkspaceEntry {
                name,
                path: rel_path,
                entry_type: entry_type.to_string(),
                size: if meta.is_dir() { 0 } else { meta.len() },
                updated_time: updated.unwrap_or_default(),
                children: None,
            };
            entries.push((entry, updated_ts));
        }

        let total = entries.len() as u64;
        let sort_field = match sort_by {
            "size" | "updated_time" | "name" => sort_by,
            _ => "name",
        };
        let reverse = order.eq_ignore_ascii_case("desc");
        let sort_key = |payload: &(WorkspaceEntry, f64)| match sort_field {
            "size" => payload.0.size as f64,
            "updated_time" => payload.1,
            _ => 0.0,
        };
        let sort_name = |payload: &(WorkspaceEntry, f64)| payload.0.name.to_lowercase();

        let mut dirs = Vec::new();
        let mut files = Vec::new();
        for payload in entries {
            if payload.0.entry_type == "dir" {
                dirs.push(payload);
            } else {
                files.push(payload);
            }
        }

        match sort_field {
            "name" => {
                dirs.sort_by_key(sort_name);
                files.sort_by_key(sort_name);
            }
            _ => {
                dirs.sort_by(|a, b| {
                    sort_key(a)
                        .partial_cmp(&sort_key(b))
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
                files.sort_by(|a, b| {
                    sort_key(a)
                        .partial_cmp(&sort_key(b))
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
            }
        }
        if reverse {
            dirs.reverse();
            files.reverse();
        }
        let mut combined = Vec::with_capacity(dirs.len() + files.len());
        for (entry, _) in dirs.into_iter().chain(files.into_iter()) {
            combined.push(entry);
        }

        let safe_offset = offset as usize;
        let safe_limit = limit as usize;
        let sliced = if safe_offset == 0 && safe_limit == 0 {
            combined
        } else if safe_limit == 0 {
            combined.into_iter().skip(safe_offset).collect()
        } else {
            combined
                .into_iter()
                .skip(safe_offset)
                .take(safe_limit)
                .collect()
        };
        let parent = if normalized.is_empty() {
            None
        } else {
            let parent_path = Path::new(&normalized)
                .parent()
                .map(|path| path.to_string_lossy().to_string());
            match parent_path.as_deref() {
                Some("") | Some(".") | None => Some(String::new()),
                Some(value) => Some(value.to_string()),
            }
        };
        let tree_version = self.get_tree_version(user_id);
        Ok((sliced, tree_version, normalized, parent, total))
    }

    /// Bounded directory-only branch listing for tree views: immediate child
    /// directories of `relative_path`, name-sorted, capped at `limit` with the
    /// pre-cap total returned so callers can flag truncation. Files are never
    /// enumerated here so a deep tree scan stays cheap.
    pub fn list_workspace_directories(
        &self,
        user_id: &str,
        relative_path: &str,
        limit: u64,
    ) -> Result<WorkspaceDirectoryBranch> {
        let normalized = normalize_relative_path(relative_path);
        let target = self.resolve_path(
            user_id,
            if normalized.is_empty() {
                "."
            } else {
                &normalized
            },
        )?;
        if !target.exists() {
            return Err(anyhow!(i18n::t("workspace.error.path_not_found")));
        }
        if !target.is_dir() {
            return Err(anyhow!(i18n::t("workspace.error.path_not_dir")));
        }
        let root = normalize_target_path(&self.user_root(user_id));
        let mut directories: Vec<WorkspaceEntry> = Vec::new();
        for entry in fs::read_dir(&target)? {
            let entry = entry?;
            let meta = entry.metadata()?;
            if !meta.is_dir() {
                continue;
            }
            let entry_path = normalize_target_path(entry.path().as_path());
            directories.push(WorkspaceEntry {
                name: entry.file_name().to_string_lossy().to_string(),
                path: relative_entry_path(&root, &entry_path),
                entry_type: "dir".to_string(),
                size: 0,
                updated_time: String::new(),
                children: None,
            });
        }
        let total = directories.len() as u64;
        directories.sort_by_key(|entry: &WorkspaceEntry| entry.name.to_lowercase());
        let limit = limit.max(1) as usize;
        directories.truncate(limit);
        Ok(WorkspaceDirectoryBranch {
            path: normalized,
            directories,
            total_directories: total,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn list_workspace_entries_async(
        self: &Arc<Self>,
        user_id: &str,
        relative_path: &str,
        keyword: Option<&str>,
        offset: u64,
        limit: u64,
        sort_by: &str,
        order: &str,
    ) -> Result<WorkspaceEntriesPage> {
        let user_id = user_id.to_string();
        let relative_path = relative_path.to_string();
        let keyword = keyword.map(|value| value.to_string());
        let sort_by = sort_by.to_string();
        let order = order.to_string();
        let workspace = Arc::clone(self);
        run_workspace_fs("workspace.list_entries", move || {
            workspace.list_workspace_entries(
                &user_id,
                &relative_path,
                keyword.as_deref(),
                offset,
                limit,
                &sort_by,
                &order,
            )
        })
        .await
    }

    pub async fn load_history_async(
        self: &Arc<Self>,
        user_id: &str,
        session_id: &str,
        limit: i64,
    ) -> Result<Vec<Value>> {
        let user_id = user_id.to_string();
        let session_id = session_id.to_string();
        let workspace = Arc::clone(self);
        run_workspace_db("workspace.load_history", move || {
            workspace.load_history(&user_id, &session_id, limit)
        })
        .await
    }

    pub async fn load_session_frozen_tool_overrides_async(
        self: &Arc<Self>,
        user_id: &str,
        session_id: &str,
    ) -> Option<Vec<String>> {
        let user_id = user_id.to_string();
        let session_id = session_id.to_string();
        let workspace = Arc::clone(self);
        run_workspace_db("workspace.load_session_frozen_tool_overrides", move || {
            Ok(workspace.load_session_frozen_tool_overrides(&user_id, &session_id))
        })
        .await
        .unwrap_or(None)
    }

    pub async fn load_session_frozen_tool_call_mode_async(
        self: &Arc<Self>,
        user_id: &str,
        session_id: &str,
    ) -> Option<String> {
        let user_id = user_id.to_string();
        let session_id = session_id.to_string();
        let workspace = Arc::clone(self);
        run_workspace_db("workspace.load_session_frozen_tool_call_mode", move || {
            Ok(workspace.load_session_frozen_tool_call_mode(&user_id, &session_id))
        })
        .await
        .unwrap_or(None)
    }

    pub async fn load_session_frozen_tool_profile_async(
        self: &Arc<Self>,
        user_id: &str,
        session_id: &str,
    ) -> Option<crate::tools::ToolProfileBinding> {
        let user_id = user_id.to_string();
        let session_id = session_id.to_string();
        let workspace = Arc::clone(self);
        run_workspace_db("workspace.load_session_frozen_tool_profile", move || {
            Ok(workspace.load_session_frozen_tool_profile(&user_id, &session_id))
        })
        .await
        .unwrap_or(None)
    }

    pub async fn load_session_context_tokens_async(
        self: &Arc<Self>,
        user_id: &str,
        session_id: &str,
    ) -> i64 {
        let user_id = user_id.to_string();
        let session_id = session_id.to_string();
        let workspace = Arc::clone(self);
        run_workspace_db("workspace.load_session_context_tokens", move || {
            Ok(workspace.load_session_context_tokens(&user_id, &session_id))
        })
        .await
        .unwrap_or(0)
    }

    pub async fn save_session_context_tokens_async(
        self: &Arc<Self>,
        user_id: &str,
        session_id: &str,
        total_tokens: i64,
    ) {
        let user_id = user_id.to_string();
        let session_id = session_id.to_string();
        let workspace = Arc::clone(self);
        let _ = run_workspace_db("workspace.save_session_context_tokens", move || {
            workspace.save_session_context_tokens(&user_id, &session_id, total_tokens);
            Ok(())
        })
        .await;
    }

    pub async fn load_session_context_window_async(
        self: &Arc<Self>,
        user_id: &str,
        session_id: &str,
    ) -> Option<crate::context_window::ContextWindowSnapshot> {
        let user_id = user_id.to_string();
        let session_id = session_id.to_string();
        let workspace = Arc::clone(self);
        run_workspace_db("workspace.load_session_context_window", move || {
            Ok(workspace.load_session_context_window(&user_id, &session_id))
        })
        .await
        .unwrap_or(None)
    }

    /// The last confirmed composition remains readable (including its item keys)
    /// while the next request is in flight. An epoch with no confirmed count
    /// (first use or post-compaction) can publish the estimate immediately.
    pub(crate) async fn begin_context_window(
        self: &Arc<Self>,
        user: &str,
        session: &str,
        snapshot: crate::context_window::ContextWindowSnapshot,
    ) -> Option<crate::context_window::ContextWindowSnapshot> {
        let (ws, u, s) = (self.clone(), user.to_owned(), session.to_owned());
        run_workspace_db("workspace.begin_context_window", move || {
            if !ws.has_confirmed_window(&u, &s, &snapshot) {
                ws.save_session_context_window(&u, &s, &snapshot);
                ws.remember_context_texts(&u, &s, &snapshot);
            }
            Ok(snapshot)
        })
        .await
        .ok()
    }

    fn has_confirmed_window(
        &self,
        u: &str,
        s: &str,
        next: &crate::context_window::ContextWindowSnapshot,
    ) -> bool {
        self.load_session_context_tokens(u, s) > 0
            && self.load_session_context_window(u, s).is_some_and(|old| {
                old.measured
                    && old.model == next.model
                    && old.provider == next.provider
                    && old.window == next.window
            })
    }

    pub(crate) async fn confirm_context_window(
        self: &Arc<Self>,
        user: &str,
        session: &str,
        pending: Option<crate::context_window::ContextWindowSnapshot>,
        total: Option<i64>,
    ) {
        let (Some(mut snapshot), Some(total)) = (pending, total.filter(|n| *n > 0)) else {
            return;
        };
        let (ws, u, s) = (self.clone(), user.to_owned(), session.to_owned());
        let _ = run_workspace_db("workspace.confirm_context_window", move || {
            snapshot.rescale(total);
            ws.save_session_context_window(&u, &s, &snapshot);
            ws.context_texts.put(&u, &s, snapshot);
            Ok(())
        })
        .await;
    }

    pub async fn load_session_compacted_async(
        self: &Arc<Self>,
        user_id: &str,
        session_id: &str,
    ) -> bool {
        let user_id = user_id.to_string();
        let session_id = session_id.to_string();
        let workspace = Arc::clone(self);
        run_workspace_db("workspace.load_session_compacted", move || {
            Ok(workspace.load_session_compacted(&user_id, &session_id))
        })
        .await
        .unwrap_or(false)
    }

    /// Record that a compaction actually replaced this thread's model context.
    /// Idempotent: once set, later compactions keep it set.
    pub async fn save_session_compacted_async(self: &Arc<Self>, user_id: &str, session_id: &str) {
        let user_id = user_id.to_string();
        let session_id = session_id.to_string();
        let workspace = Arc::clone(self);
        let _ = run_workspace_db("workspace.save_session_compacted", move || {
            if workspace.load_session_compacted(&user_id, &session_id) {
                return Ok(());
            }
            workspace.save_session_compacted(&user_id, &session_id, true);
            Ok(())
        })
        .await;
    }

    pub async fn load_session_context_overflow_async(
        self: &Arc<Self>,
        user_id: &str,
        session_id: &str,
    ) -> bool {
        let user_id = user_id.to_string();
        let session_id = session_id.to_string();
        let workspace = Arc::clone(self);
        run_workspace_db("workspace.load_session_context_overflow", move || {
            Ok(workspace.load_session_context_overflow(&user_id, &session_id))
        })
        .await
        .unwrap_or(false)
    }

    pub async fn save_session_context_overflow_async(
        self: &Arc<Self>,
        user_id: &str,
        session_id: &str,
        overflowed: bool,
    ) {
        let user_id = user_id.to_string();
        let session_id = session_id.to_string();
        let workspace = Arc::clone(self);
        let _ = run_workspace_db("workspace.save_session_context_overflow", move || {
            workspace.save_session_context_overflow(&user_id, &session_id, overflowed);
            Ok(())
        })
        .await;
    }

    pub async fn delete_session_context_overflow_async(
        self: &Arc<Self>,
        user_id: &str,
        session_id: &str,
    ) -> i64 {
        let user_id = user_id.to_string();
        let session_id = session_id.to_string();
        let workspace = Arc::clone(self);
        run_workspace_db("workspace.delete_session_context_overflow", move || {
            Ok(workspace.delete_session_context_overflow(&user_id, &session_id))
        })
        .await
        .unwrap_or(0)
    }

    pub async fn load_session_context_limit_hint_async(
        self: &Arc<Self>,
        user_id: &str,
        session_id: &str,
    ) -> Option<i64> {
        let user_id = user_id.to_string();
        let session_id = session_id.to_string();
        let workspace = Arc::clone(self);
        run_workspace_db("workspace.load_session_context_limit_hint", move || {
            Ok(workspace.load_session_context_limit_hint(&user_id, &session_id))
        })
        .await
        .unwrap_or(None)
    }

    pub async fn save_session_context_limit_hint_async(
        self: &Arc<Self>,
        user_id: &str,
        session_id: &str,
        limit_hint: Option<i64>,
    ) {
        let user_id = user_id.to_string();
        let session_id = session_id.to_string();
        let workspace = Arc::clone(self);
        let _ = run_workspace_db("workspace.save_session_context_limit_hint", move || {
            workspace.save_session_context_limit_hint(&user_id, &session_id, limit_hint);
            Ok(())
        })
        .await;
    }

    pub async fn delete_session_context_limit_hint_async(
        self: &Arc<Self>,
        user_id: &str,
        session_id: &str,
    ) -> i64 {
        let user_id = user_id.to_string();
        let session_id = session_id.to_string();
        let workspace = Arc::clone(self);
        run_workspace_db("workspace.delete_session_context_limit_hint", move || {
            Ok(workspace.delete_session_context_limit_hint(&user_id, &session_id))
        })
        .await
        .unwrap_or(0)
    }

    pub fn load_history(&self, user_id: &str, session_id: &str, limit: i64) -> Result<Vec<Value>> {
        let limit = normalize_history_limit(limit);
        self.storage
            .load_thread_context_items(user_id, session_id, limit.unwrap_or(0), true)
    }

    pub fn load_execution_history(
        &self,
        user_id: &str,
        session_id: &str,
        turn_id: &str,
        limit: i64,
    ) -> Result<Vec<Value>> {
        self.storage.load_thread_execution_context(
            user_id,
            session_id,
            turn_id,
            normalize_history_limit(limit).unwrap_or(0),
        )
    }

    pub fn load_artifact_logs(
        &self,
        user_id: &str,
        session_id: &str,
        limit: i64,
    ) -> Result<Vec<Value>> {
        self.storage.load_artifact_logs(user_id, session_id, limit)
    }

    /// Read the durable ThreadLog change cursor used by chat reconnects.
    /// This is deliberately separate from the diagnostic stream event store.
    pub fn load_thread_changes(&self, session_id: &str, after_seq: i64, limit: i64) -> Vec<Value> {
        self.storage
            .list_thread_changes_by_session(session_id, after_seq.max(0), limit.clamp(1, 500))
            .unwrap_or_default()
            .into_iter()
            .map(|change| {
                let cursor = change["change_seq"].as_i64().unwrap_or(0);
                json!({"event":"thread_change", "event_id":cursor, "data":{
                    "change_type":change["change_type"], "turn_id":change["turn_id"],
                    "item_id":change["item_id"], "revision":change["revision"], "cursor":cursor
                }})
            })
            .collect()
    }

    pub fn try_load_thread_changes(
        &self,
        session_id: &str,
        after_seq: i64,
        limit: i64,
    ) -> Result<Vec<Value>> {
        if after_seq
            > self
                .storage
                .latest_thread_change_seq_by_session(session_id)?
        {
            return Ok(vec![json!({"event":"thread_snapshot_required","data":{}})]);
        }
        let changes = self.storage.list_thread_changes_by_session(
            session_id,
            after_seq.max(0),
            limit.clamp(1, 500),
        )?;
        let mut frames = Vec::with_capacity(changes.len());
        for change in changes {
            if change["change_type"] == "snapshot_required" {
                frames.push(json!({"event":"thread_snapshot_required","data":change}));
                break;
            }
            let cursor = change["change_seq"].as_i64().unwrap_or(0);
            let payload = change["payload"].clone();
            let frame = json!({"event":"thread_change","data":{
                "change_type":change["change_type"], "turn_id":change["turn_id"],
                "item_id":change["item_id"], "revision":change["revision"], "cursor":cursor,
                "payload":payload
            }});
            frames.push(frame);
        }
        Ok(frames)
    }

    pub fn latest_thread_change_seq(&self, session_id: &str) -> Result<i64> {
        self.storage
            .latest_thread_change_seq_by_session(session_id)
            .map(|seq| seq.max(0))
    }

    /// Atomic canonical history snapshot: `{cursor,turns,items,item_total}`
    /// read in one transaction. Used for full reload when the durable change
    /// window was trimmed and no cursor can safely replay.
    pub fn try_load_thread_snapshot(&self, user_id: &str, session_id: &str) -> Result<Value> {
        self.storage.thread_snapshot(user_id, session_id)
    }

    /// Compatibility projection for non-chat diagnostics only.
    pub fn load_stream_events(
        &self,
        session_id: &str,
        after_event_id: i64,
        limit: i64,
    ) -> Vec<Value> {
        crate::services::thread_log::replay(
            self.storage.as_ref(),
            session_id,
            after_event_id,
            limit,
        )
        .unwrap_or_default()
    }

    pub fn load_recent_stream_events(&self, session_id: &str, limit: i64) -> Vec<Value> {
        self.storage
            .load_recent_stream_events(session_id, limit)
            .unwrap_or_default()
    }

    pub fn load_session_frozen_tool_overrides(
        &self,
        user_id: &str,
        session_id: &str,
    ) -> Option<Vec<String>> {
        let key = self.session_frozen_tool_overrides_key(user_id, session_id);
        self.storage
            .get_meta(&key)
            .ok()
            .flatten()
            .and_then(|raw| serde_json::from_str::<Vec<String>>(raw.trim()).ok())
    }

    pub fn save_session_frozen_tool_overrides(
        &self,
        user_id: &str,
        session_id: &str,
        tool_overrides: &[String],
    ) {
        let key = self.session_frozen_tool_overrides_key(user_id, session_id);
        let serialized = serde_json::to_string(tool_overrides).unwrap_or_else(|_| "[]".to_string());
        let _ = self.storage.set_meta(&key, &serialized);
    }

    pub fn load_session_frozen_tool_call_mode(
        &self,
        user_id: &str,
        session_id: &str,
    ) -> Option<String> {
        let key = self.session_frozen_tool_call_mode_key(user_id, session_id);
        self.storage.get_meta(&key).ok().flatten().and_then(|raw| {
            let cleaned = raw.trim();
            if matches!(cleaned, "tool_call" | "function_call" | "freeform_call") {
                Some(cleaned.to_string())
            } else {
                None
            }
        })
    }

    pub fn save_session_frozen_tool_call_mode(
        &self,
        user_id: &str,
        session_id: &str,
        tool_call_mode: &str,
    ) {
        let cleaned = tool_call_mode.trim();
        if !matches!(cleaned, "tool_call" | "function_call" | "freeform_call") {
            return;
        }
        let key = self.session_frozen_tool_call_mode_key(user_id, session_id);
        let _ = self.storage.set_meta(&key, cleaned);
    }

    pub fn load_session_frozen_tool_profile(
        &self,
        user_id: &str,
        session_id: &str,
    ) -> Option<crate::tools::ToolProfileBinding> {
        let key = self.session_frozen_tool_profile_key(user_id, session_id);
        self.storage
            .get_meta(&key)
            .ok()
            .flatten()
            .and_then(|raw| serde_json::from_str(raw.trim()).ok())
    }

    pub fn save_session_frozen_tool_profile(
        &self,
        user_id: &str,
        session_id: &str,
        binding: &crate::tools::ToolProfileBinding,
    ) {
        let key = self.session_frozen_tool_profile_key(user_id, session_id);
        if let Ok(serialized) = serde_json::to_string(binding) {
            let _ = self.storage.set_meta(&key, &serialized);
        }
    }

    pub fn load_session_context_tokens(&self, user_id: &str, session_id: &str) -> i64 {
        let key = self.session_context_tokens_key(user_id, session_id);
        let Ok(value) = self.storage.get_meta(&key) else {
            return 0;
        };
        value
            .and_then(|raw| raw.trim().parse::<i64>().ok())
            .unwrap_or(0)
    }

    pub fn save_session_context_tokens(&self, user_id: &str, session_id: &str, total_tokens: i64) {
        let key = self.session_context_tokens_key(user_id, session_id);
        let value = total_tokens.max(0).to_string();
        let _ = self.storage.set_meta(&key, &value);
    }

    /// Keep the request's item text for the card's detail view. Memory only:
    /// no part of this snapshot is serialized into the meta record.
    pub fn remember_context_texts(
        &self,
        user_id: &str,
        session_id: &str,
        snapshot: &crate::context_window::ContextWindowSnapshot,
    ) {
        self.context_texts
            .put(user_id, session_id, snapshot.clone());
    }

    /// The text behind one row, if this process still holds the request that
    /// produced it. `None` after a restart or once the bounded cache evicted it.
    pub fn context_text(
        &self,
        user_id: &str,
        session_id: &str,
        slot: i32,
        tag: &str,
        name: &str,
        count: i64,
    ) -> Option<String> {
        self.context_texts
            .text(user_id, session_id, slot, tag, name, count)
    }

    pub fn forget_context_texts(&self, user_id: &str, session_id: &str) {
        self.context_texts.forget_session(user_id, session_id);
    }

    /// One row's detail view: its own text plus the tool calls it made.
    ///
    /// The text never inlines tool arguments; each call carries a `key` that
    /// [`Self::context_call_text`] resolves. `None` after a restart, once the
    /// bounded cache dropped the request, or when the row belongs to a request
    /// this process no longer holds.
    pub fn context_item_detail(
        &self,
        user_id: &str,
        session_id: &str,
        slot: i32,
        tag: &str,
        name: &str,
        count: i64,
    ) -> Option<crate::context_window::ContextItemDetail> {
        self.context_texts
            .detail(user_id, session_id, slot, tag, name, count)
    }

    /// The full arguments of one tool call, byte for byte, or `{}` when the
    /// call had none. `None` when this thread's cached request has no such
    /// call: an old key, another thread, a restart or an evicted entry all read
    /// as "not known here" instead of returning someone else's arguments.
    pub fn context_call_text(&self, user_id: &str, session_id: &str, key: &str) -> Option<String> {
        self.context_texts.call_text(user_id, session_id, key)
    }

    /// The composition of this thread's last outgoing request, recorded at the
    /// request gate. `None` until the thread sends its first request.
    pub fn load_session_context_window(
        &self,
        user_id: &str,
        session_id: &str,
    ) -> Option<crate::context_window::ContextWindowSnapshot> {
        let key = self.session_context_window_key(user_id, session_id);
        self.storage
            .get_meta(&key)
            .ok()
            .flatten()
            .and_then(|raw| serde_json::from_str(raw.trim()).ok())
    }

    pub fn save_session_context_window(
        &self,
        user_id: &str,
        session_id: &str,
        snapshot: &crate::context_window::ContextWindowSnapshot,
    ) {
        let Ok(serialized) = serde_json::to_string(snapshot) else {
            return;
        };
        let key = self.session_context_window_key(user_id, session_id);
        let _ = self.storage.set_meta(&key, &serialized);
    }

    /// Thread-local reasoning selection. `default` deliberately remains a
    /// durable value: it clears a previous override while preserving the user's
    /// choice to follow the model configuration for this thread.
    pub fn load_session_reasoning_effort(&self, user_id: &str, session_id: &str) -> String {
        let key = self.session_reasoning_effort_key(user_id, session_id);
        self.storage
            .get_meta(&key)
            .ok()
            .flatten()
            .and_then(|value| {
                crate::services::llm::normalize_reasoning_effort(Some(value.trim())).or_else(|| {
                    (value.trim().eq_ignore_ascii_case("default")).then(|| "default".to_string())
                })
            })
            .unwrap_or_else(|| "default".to_string())
    }

    pub fn save_session_reasoning_effort(
        &self,
        user_id: &str,
        session_id: &str,
        value: &str,
    ) -> Result<String> {
        let normalized = crate::services::llm::normalize_reasoning_effort(Some(value.trim()))
            .unwrap_or_else(|| "default".to_string());
        let key = self.session_reasoning_effort_key(user_id, session_id);
        self.storage.set_meta(&key, &normalized)?;
        Ok(normalized)
    }

    pub fn delete_session_reasoning_effort(&self, user_id: &str, session_id: &str) -> i64 {
        self.storage
            .delete_meta_prefix(&self.session_reasoning_effort_key(user_id, session_id))
            .unwrap_or(0) as i64
    }

    /// 线程是否是 Dive 桌面快操线程。标记持久化在线程元数据里：Dive 线程的
    /// 系统提示词与工具面从首轮起就与主聊天隔离，后续轮次和重开都保持一致。
    pub fn load_session_dive_mode(&self, user_id: &str, session_id: &str) -> bool {
        let key = self.session_dive_mode_key(user_id, session_id);
        self.storage
            .get_meta(&key)
            .ok()
            .flatten()
            .map(|value| matches!(value.trim(), "1" | "true" | "TRUE" | "True"))
            .unwrap_or(false)
    }

    pub fn save_session_dive_mode(&self, user_id: &str, session_id: &str) -> Result<()> {
        let key = self.session_dive_mode_key(user_id, session_id);
        self.storage.set_meta(&key, "1")?;
        Ok(())
    }

    pub fn delete_session_dive_mode(&self, user_id: &str, session_id: &str) -> i64 {
        self.storage
            .delete_meta_prefix(&self.session_dive_mode_key(user_id, session_id))
            .unwrap_or(0) as i64
    }

    /// Thread-local model override. `None`/empty clears the override so the
    /// thread follows the agent configuration again; validity against the model
    /// catalogue is checked at resolution time, so a later-deleted model degrades
    /// to the fallback chain instead of breaking the thread.
    pub fn load_session_model_override(&self, user_id: &str, session_id: &str) -> Option<String> {
        let key = self.session_model_key(user_id, session_id);
        self.storage
            .get_meta(&key)
            .ok()
            .flatten()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    }

    pub fn save_session_model_override(
        &self,
        user_id: &str,
        session_id: &str,
        model: Option<&str>,
    ) -> Result<()> {
        let key = self.session_model_key(user_id, session_id);
        let value = model.map(str::trim).filter(|value| !value.is_empty());
        match value {
            Some(model) => self.storage.set_meta(&key, model)?,
            None => {
                let _ = self.storage.delete_meta_prefix(&key);
            }
        }
        Ok(())
    }

    pub fn delete_session_model_override(&self, user_id: &str, session_id: &str) -> i64 {
        self.storage
            .delete_meta_prefix(&self.session_model_key(user_id, session_id))
            .unwrap_or(0) as i64
    }

    /// Follow a model key rename through every per-thread pin of this user, so
    /// threads that explicitly picked the model keep it instead of silently
    /// falling back to the agent/default model.
    pub fn migrate_session_model_overrides(
        &self,
        user_id: &str,
        old: &str,
        new: &str,
    ) -> Result<usize> {
        let prefix = format!("session_model:{}:", self.safe_user_id(user_id));
        let mut renamed = 0usize;
        for (key, value) in self.storage.list_meta_prefix(&prefix)? {
            if value.trim() != old {
                continue;
            }
            self.storage.set_meta(&key, new)?;
            renamed = renamed.saturating_add(1);
        }
        Ok(renamed)
    }

    /// Drop every per-thread pin that named a model removed from the config.
    /// The pins degrade to the default chain at turn time anyway; clearing
    /// them here also lets every host stop labelling the thread with a model
    /// the catalogue no longer has.
    pub fn clear_session_model_overrides(&self, user_id: &str, model: &str) -> Result<usize> {
        let model = model.trim();
        if model.is_empty() {
            return Ok(0);
        }
        let prefix = format!("session_model:{}:", self.safe_user_id(user_id));
        let mut removed = 0usize;
        for (key, value) in self.storage.list_meta_prefix(&prefix)? {
            if value.trim() != model {
                continue;
            }
            removed = removed.saturating_add(self.storage.delete_meta_prefix(&key)?);
        }
        Ok(removed)
    }

    pub fn load_session_context_overflow(&self, user_id: &str, session_id: &str) -> bool {
        let key = self.session_context_overflow_key(user_id, session_id);
        let Ok(value) = self.storage.get_meta(&key) else {
            return false;
        };
        matches!(
            value.as_deref().map(str::trim),
            Some("1") | Some("true") | Some("yes")
        )
    }

    pub fn save_session_context_overflow(&self, user_id: &str, session_id: &str, overflowed: bool) {
        let key = self.session_context_overflow_key(user_id, session_id);
        if overflowed {
            let _ = self.storage.set_meta(&key, "1");
        } else {
            let _ = self.storage.delete_meta_prefix(&key);
        }
    }

    pub fn delete_session_context_tokens(&self, user_id: &str, session_id: &str) -> i64 {
        let key = self.session_context_tokens_key(user_id, session_id);
        self.storage.delete_meta_prefix(&key).unwrap_or(0) as i64
    }

    pub fn delete_session_context_overflow(&self, user_id: &str, session_id: &str) -> i64 {
        let key = self.session_context_overflow_key(user_id, session_id);
        self.storage.delete_meta_prefix(&key).unwrap_or(0) as i64
    }

    /// Drop the "this history is a summary" flag. Used when a thread is purged:
    /// a later thread reusing the same id must not inherit a red gauge.
    pub fn delete_session_compacted(&self, user_id: &str, session_id: &str) -> i64 {
        let key = self.session_compacted_key(user_id, session_id);
        self.storage.delete_meta_prefix(&key).unwrap_or(0) as i64
    }

    pub fn load_session_context_limit_hint(&self, user_id: &str, session_id: &str) -> Option<i64> {
        let key = self.session_context_limit_hint_key(user_id, session_id);
        let Ok(value) = self.storage.get_meta(&key) else {
            return None;
        };
        value.and_then(|raw| raw.trim().parse::<i64>().ok().filter(|limit| *limit > 0))
    }

    pub fn save_session_context_limit_hint(
        &self,
        user_id: &str,
        session_id: &str,
        limit_hint: Option<i64>,
    ) {
        let key = self.session_context_limit_hint_key(user_id, session_id);
        if let Some(limit_hint) = limit_hint.filter(|value| *value > 0) {
            let _ = self.storage.set_meta(&key, &limit_hint.to_string());
        } else {
            let _ = self.storage.delete_meta_prefix(&key);
        }
    }

    pub fn delete_session_context_limit_hint(&self, user_id: &str, session_id: &str) -> i64 {
        let key = self.session_context_limit_hint_key(user_id, session_id);
        self.storage.delete_meta_prefix(&key).unwrap_or(0) as i64
    }

    /// 上一次请求实际发送的消息前缀哈希（逗号分隔），用于跨用户轮次验证
    /// 「新请求逐字节重复旧前缀」。只在内存 meta 里存一行，不参与模型输入。
    pub fn load_session_sent_prefix(&self, user_id: &str, session_id: &str) -> Option<Vec<String>> {
        let key = self.session_sent_prefix_key(user_id, session_id);
        let raw = self.storage.get_meta(&key).ok().flatten()?;
        let hashes: Vec<String> = raw
            .split(',')
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
            .collect();
        (!hashes.is_empty()).then_some(hashes)
    }

    pub fn save_session_sent_prefix(&self, user_id: &str, session_id: &str, hashes: &[String]) {
        let key = self.session_sent_prefix_key(user_id, session_id);
        if hashes.is_empty() {
            let _ = self.storage.delete_meta_prefix(&key);
        } else {
            let _ = self.storage.set_meta(&key, &hashes.join(","));
        }
    }

    /// 上一轮实际发送的内联图片位置与内容摘要。空清单表示上一轮确实没有
    /// 内联图片；None 仅用于兼容升级前尚未记录投影的会话。
    pub(crate) fn save_session_inline_image_projection(
        &self,
        user_id: &str,
        session_id: &str,
        images: &[crate::services::image_context::SentInlineImage],
    ) {
        let key = format!(
            "{}:inline_image_projection",
            self.session_sent_prefix_key(user_id, session_id)
        );
        match serde_json::to_string(images) {
            Ok(raw) => {
                let _ = self.storage.set_meta(&key, &raw);
            }
            Err(_) => {
                let _ = self.storage.delete_meta_prefix(&key);
            }
        }
    }

    pub(crate) fn load_session_inline_image_projection(
        &self,
        user_id: &str,
        session_id: &str,
    ) -> Option<Vec<crate::services::image_context::SentInlineImage>> {
        let key = format!(
            "{}:inline_image_projection",
            self.session_sent_prefix_key(user_id, session_id)
        );
        self.storage
            .get_meta(&key)
            .ok()
            .flatten()
            .and_then(|raw| serde_json::from_str(&raw).ok())
    }

    /// 该会话当前记录“模型拒绝图片输入”的模型名。值不匹配当前模型时自动
    /// 失效，因此换到支持读图的模型不需要额外清理。
    pub fn load_session_image_input_unsupported(
        &self,
        user_id: &str,
        session_id: &str,
    ) -> Option<String> {
        let key = format!(
            "{}:image_input_unsupported",
            self.session_sent_prefix_key(user_id, session_id)
        );
        self.storage
            .get_meta(&key)
            .ok()
            .flatten()
            .map(|raw| raw.trim().to_string())
            .filter(|value| !value.is_empty())
    }

    /// 记录 provider 明确拒绝图片输入的事实（值为模型名），避免同一会话
    /// 每轮都先发一次注定失败的带图请求。`None` 表示清除记录。
    pub fn save_session_image_input_unsupported(
        &self,
        user_id: &str,
        session_id: &str,
        model: Option<&str>,
    ) {
        let key = format!(
            "{}:image_input_unsupported",
            self.session_sent_prefix_key(user_id, session_id)
        );
        match model.map(str::trim).filter(|value| !value.is_empty()) {
            Some(model) => {
                let _ = self.storage.set_meta(&key, model);
            }
            None => {
                let _ = self.storage.delete_meta_prefix(&key);
            }
        }
    }

    /// 记录该前缀属于哪个用户轮次，供跨轮分歧事件标注 `previous_turn`。
    pub fn save_session_sent_prefix_turn(&self, user_id: &str, session_id: &str, turn: u64) {
        let key = format!("{}:turn", self.session_sent_prefix_key(user_id, session_id));
        let _ = self.storage.set_meta(&key, &turn.to_string());
    }

    /// 线程工具面快照及 schema epoch。仅定义等价时复用，实际 schema、
    /// 权限或执行映射变化会开启新的提供方缓存纪元。
    pub fn save_session_tool_schema(
        &self,
        user_id: &str,
        session_id: &str,
        tools: &serde_json::Value,
    ) {
        let key = format!(
            "{}:tools",
            self.session_sent_prefix_key(user_id, session_id)
        );
        match serde_json::to_string(tools) {
            Ok(text) => {
                let _ = self.storage.set_meta(&key, &text);
            }
            Err(_) => {
                let _ = self.storage.delete_meta_prefix(&key);
            }
        }
    }

    pub fn load_session_tool_schema(
        &self,
        user_id: &str,
        session_id: &str,
    ) -> Option<serde_json::Value> {
        let key = format!(
            "{}:tools",
            self.session_sent_prefix_key(user_id, session_id)
        );
        let raw = self.storage.get_meta(&key).ok().flatten()?;
        serde_json::from_str(&raw).ok()
    }

    pub fn load_session_anthropic_cache_state(
        &self,
        user_id: &str,
        session_id: &str,
    ) -> Option<serde_json::Value> {
        let key = format!(
            "{}:anthropic_cache",
            self.session_sent_prefix_key(user_id, session_id)
        );
        let raw = self.storage.get_meta(&key).ok().flatten()?;
        serde_json::from_str(&raw).ok()
    }

    pub fn save_session_anthropic_cache_state(
        &self,
        user_id: &str,
        session_id: &str,
        tail: &serde_json::Value,
        request_ts: f64,
    ) {
        let key = format!(
            "{}:anthropic_cache",
            self.session_sent_prefix_key(user_id, session_id)
        );
        let state = serde_json::json!({ "tail": tail, "request_ts": request_ts });
        match serde_json::to_string(&state) {
            Ok(text) => {
                let _ = self.storage.set_meta(&key, &text);
            }
            Err(_) => {
                let _ = self.storage.delete_meta_prefix(&key);
            }
        }
    }

    pub fn load_session_sent_prefix_turn(&self, user_id: &str, session_id: &str) -> Option<u64> {
        let key = format!("{}:turn", self.session_sent_prefix_key(user_id, session_id));
        self.storage
            .get_meta(&key)
            .ok()
            .flatten()
            .and_then(|raw| raw.trim().parse::<u64>().ok())
    }

    pub fn delete_session_sent_prefix(&self, user_id: &str, session_id: &str) -> i64 {
        let key = self.session_sent_prefix_key(user_id, session_id);
        self.storage.delete_meta_prefix(&key).unwrap_or(0) as i64
    }

    pub fn get_user_usage_stats(&self) -> HashMap<String, HashMap<String, i64>> {
        let now = now_ts();
        let (snapshot, stale) = {
            let cache = self.user_usage_cache.lock();
            let stale =
                cache.updated_ts <= 0.0 || now - cache.updated_ts >= self.user_usage_cache_ttl_s;
            (cache.data.clone(), stale)
        };
        if stale {
            self.request_user_usage_refresh();
        }
        snapshot
    }

    /// Refresh the usage aggregate off-thread. The aggregate is the O(1)
    /// per-user summary maintained by the maintenance loop's reconcile, so
    /// callers only ever read the cached snapshot and at most one background
    /// refresh runs at a time.
    fn request_user_usage_refresh(&self) {
        {
            let mut cache = self.user_usage_cache.lock();
            if cache.refreshing {
                return;
            }
            cache.refreshing = true;
        }
        let storage = self.storage.clone();
        let cache_slot = self.user_usage_cache.clone();
        let _ = thread::Builder::new()
            .name("wunder-user-usage-refresh".to_string())
            .spawn(move || {
                let summary = storage.get_user_usage_summary().unwrap_or_default();
                let mut combined: HashMap<String, HashMap<String, i64>> = HashMap::new();
                for (user_id, (chat_records, tool_records)) in summary {
                    let mut entry = HashMap::new();
                    entry.insert("chat_records".to_string(), chat_records);
                    entry.insert("tool_records".to_string(), tool_records);
                    combined.insert(user_id, entry);
                }
                let mut cache = cache_slot.lock();
                cache.data = combined;
                cache.updated_ts = now_ts();
                cache.refreshing = false;
            });
    }

    pub fn get_tool_usage_stats(
        &self,
        since_time: Option<f64>,
        until_time: Option<f64>,
    ) -> Vec<HashMap<String, Value>> {
        let stats = self
            .storage
            .get_tool_usage_stats(since_time, until_time)
            .unwrap_or_default();
        stats
            .into_iter()
            .map(|(tool, calls)| {
                let mut entry = HashMap::new();
                entry.insert("tool".to_string(), json!(tool));
                entry.insert("calls".to_string(), json!(calls));
                entry
            })
            .collect()
    }

    pub fn get_tool_session_usage(
        &self,
        tool: &str,
        since_time: Option<f64>,
        until_time: Option<f64>,
    ) -> Vec<HashMap<String, Value>> {
        self.storage
            .get_tool_session_usage(tool, since_time, until_time)
            .unwrap_or_default()
    }

    pub fn purge_session_data(&self, user_id: &str, session_id: &str) {
        let cleaned_user = user_id.trim();
        let cleaned_session = session_id.trim();
        if cleaned_user.is_empty() || cleaned_session.is_empty() {
            return;
        }
        // Removing a thread from the user projection must not destroy its
        // durable audit history. Administrators remove logs explicitly through
        // the monitor cleanup endpoint. 数据销毁面显式强删锁行，与执行结束的
        // 代次释放（release_session_lock）分开。
        let _ = self.storage.force_release_session_lock(cleaned_session);
        let _ = self.delete_session_context_tokens(cleaned_user, cleaned_session);
        let _ = self.delete_session_reasoning_effort(cleaned_user, cleaned_session);
        let _ = self.delete_session_model_override(cleaned_user, cleaned_session);
        let _ = self.delete_session_dive_mode(cleaned_user, cleaned_session);
        let _ = self.delete_session_context_overflow(cleaned_user, cleaned_session);
        let _ = self.delete_session_context_limit_hint(cleaned_user, cleaned_session);
        let _ = self.delete_session_compacted(cleaned_user, cleaned_session);
        // The compaction projection describes a checkpoint inside this thread's
        // log; without the log it would describe a compaction that no longer
        // exists.
        let _ = self.delete_compaction_display(cleaned_user, cleaned_session);
    }

    pub fn purge_session_logs(&self, user_id: &str, session_id: &str) -> Result<()> {
        let user_id = user_id.trim();
        let session_id = session_id.trim();
        if user_id.is_empty() || session_id.is_empty() {
            return Ok(());
        }
        // Explicit purge retries immediately instead of restarting the grace
        // window. Persist the marker before any partial deletion can commit.
        let eligible_at = now_ts() - self.deleted_session_log_grace_hours().max(0) as f64 * 3600.0;
        self.storage
            .mark_deleted_session_log_grace(user_id, session_id, eligible_at)?;
        // The checkpoint the projection describes is being purged with the log.
        let _ = self.delete_compaction_display(user_id, session_id);
        purge_session_logs_with_storage(self.storage.as_ref(), user_id, session_id)?;
        self.storage
            .delete_deleted_session_log_grace(user_id, session_id)?;
        Ok(())
    }

    /// User-facing session deletion: durable logs are kept for a grace window
    /// (`observability.deleted_session_log_grace_hours`) and purged later by the
    /// retention cleanup. A non-positive grace purges immediately.
    pub fn schedule_deleted_session_log_cleanup(self: &Arc<Self>, user_id: &str, session_id: &str) {
        let cleaned_user = user_id.trim();
        let cleaned_session = session_id.trim();
        if cleaned_user.is_empty() || cleaned_session.is_empty() {
            return;
        }
        let grace_hours = self.deleted_session_log_grace_hours();
        // Write the marker before launching work: queue rejection or a crash
        // before the worker starts must still leave a durable retry record.
        if let Err(error) =
            self.storage
                .mark_deleted_session_log_grace(cleaned_user, cleaned_session, now_ts())
        {
            warn!(%error, "mark deleted session log grace failed");
            return;
        }
        if grace_hours <= 0 {
            let workspace = Arc::clone(self);
            let user_id = cleaned_user.to_string();
            let session_id = cleaned_session.to_string();
            if let Ok(handle) = Handle::try_current() {
                handle.spawn(async move {
                    let result = run_workspace_maintenance_db(
                        "workspace.deleted_session_logs.purge",
                        move || {
                            purge_session_logs_with_storage(
                                workspace.storage.as_ref(),
                                &user_id,
                                &session_id,
                            )?;
                            workspace
                                .storage
                                .delete_deleted_session_log_grace(&user_id, &session_id)
                        },
                    )
                    .await;
                    if let Err(error) = result {
                        warn!(error = %format_args!("{error:#}"), "session log purge incomplete; retaining retry marker");
                    }
                });
            } else if let Err(error) = self.purge_session_logs(cleaned_user, cleaned_session) {
                warn!(error = %format_args!("{error:#}"), "session log purge incomplete; retaining retry marker");
            }
        }
    }

    /// Remove a user's durable projection and workspace while preserving audit
    /// logs. Log retention is an administrator concern; ordinary lifecycle
    /// operations must not silently erase chat/tool/stream history.
    pub fn purge_user_data(&self, user_id: &str) -> Result<PurgeResult> {
        self.purge_user_data_inner(user_id, false)
    }

    /// Explicit destructive variant used by administrator cleanup flows.
    /// This is the only user-wide workspace entry point that removes logs.
    pub fn purge_user_data_with_logs(&self, user_id: &str) -> Result<PurgeResult> {
        self.purge_user_data_inner(user_id, true)
    }

    fn purge_user_data_inner(&self, user_id: &str, delete_logs: bool) -> Result<PurgeResult> {
        let cleaned = user_id.trim();
        if cleaned.is_empty() {
            return Ok(PurgeResult {
                chat_sessions: 0,
                chat_records: 0,
                tool_records: 0,
                workspace_deleted: false,
                legacy_history_deleted: false,
            });
        }
        // Directory deletion must succeed before reporting a successful user purge.
        let chat_sessions = self.storage.delete_chat_sessions_by_user(cleaned)?;
        let chat_deleted = if delete_logs {
            self.storage
                .delete_thread_logs_by_user(cleaned)
                .unwrap_or(0)
        } else {
            0
        };
        let tool_deleted = if delete_logs {
            self.storage.delete_tool_logs(cleaned).unwrap_or(0)
        } else {
            0
        };
        let _ = self.storage.delete_memory_records_by_user(cleaned);
        let _ = self.storage.delete_memory_settings_by_user(cleaned);
        if delete_logs {
            let _ = self.storage.delete_artifact_logs(cleaned);
        }
        let workspace_root = self.workspace_root(cleaned);
        let workspace_deleted = if self.single_root && workspace_root == self.root {
            false
        } else {
            fs::remove_dir_all(&workspace_root).is_ok()
        };
        let legacy_history_deleted = false;
        let safe_id = self.safe_user_id(cleaned);
        {
            let mut cache = self.tree_cache.lock();
            cache.cache.remove(&safe_id);
            cache.dirty.remove(&safe_id);
        }
        {
            let mut cache = self.search_cache.lock();
            cache.remove(&safe_id);
        }
        let _ = self.versions.remove(&safe_id);
        {
            let mut cache = self.user_usage_cache.lock();
            cache.data.remove(cleaned);
            cache.updated_ts = 0.0;
        }
        let _ = self
            .storage
            .delete_meta_prefix(&format!("session_context_tokens:{safe_id}:"));
        let _ = self
            .storage
            .delete_meta_prefix(&format!("session_context_overflow:{safe_id}:"));
        let _ = self
            .storage
            .delete_meta_prefix(&format!("session_context_limit_hint:{safe_id}:"));
        let _ = self
            .storage
            .delete_meta_prefix(&format!("session_reasoning_effort:{safe_id}:"));
        let _ = self.storage.delete_session_locks_by_user(cleaned);
        if delete_logs {
            let _ = self.storage.delete_stream_events_by_user(cleaned);
        }
        Ok(PurgeResult {
            chat_sessions,
            chat_records: chat_deleted,
            tool_records: tool_deleted,
            workspace_deleted,
            legacy_history_deleted,
        })
    }

    pub fn write_file(
        &self,
        user_id: &str,
        path: &str,
        content: &str,
        create_if_missing: bool,
    ) -> Result<()> {
        let target = self.resolve_path(user_id, path)?;
        if !create_if_missing && !target.exists() {
            return Err(anyhow!("文件不存在"));
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        atomic_write_text(&target, content)?;
        self.bump_version(user_id);
        Ok(())
    }

    pub fn search_workspace_entries(
        &self,
        user_id: &str,
        keyword: &str,
        offset: u64,
        limit: u64,
        include_files: bool,
        include_dirs: bool,
    ) -> Result<(Vec<WorkspaceEntry>, u64)> {
        let keyword = keyword.trim().to_lowercase();
        if keyword.is_empty() {
            return Ok((Vec::new(), 0));
        }
        let root = self.ensure_user_root(user_id)?;
        let safe_id = self.safe_user_id(user_id);
        let safe_offset = offset;
        let safe_limit = limit;
        let version = self.get_tree_version(user_id);
        let now = now_ts();
        if let Some(index) = self.get_search_index(&safe_id, version, now) {
            return Ok(search_from_index(
                &index,
                &keyword,
                safe_offset,
                safe_limit,
                include_files,
                include_dirs,
            ));
        }
        if let Some(index) = self.build_search_index(&root, version) {
            let result = search_from_index(
                &index,
                &keyword,
                safe_offset,
                safe_limit,
                include_files,
                include_dirs,
            );
            self.store_search_index(safe_id, index);
            return Ok(result);
        }
        Ok(search_by_walkdir(
            &root,
            &keyword,
            safe_offset,
            safe_limit,
            include_files,
            include_dirs,
        ))
    }

    pub async fn search_workspace_entries_async(
        self: &Arc<Self>,
        user_id: &str,
        keyword: &str,
        offset: u64,
        limit: u64,
        include_files: bool,
        include_dirs: bool,
    ) -> Result<(Vec<WorkspaceEntry>, u64)> {
        let user_id = user_id.to_string();
        let keyword = keyword.to_string();
        let workspace = Arc::clone(self);
        run_workspace_fs("workspace.search_entries", move || {
            workspace.search_workspace_entries(
                &user_id,
                &keyword,
                offset,
                limit,
                include_files,
                include_dirs,
            )
        })
        .await
    }

    pub fn get_workspace_tree_snapshot(&self, user_id: &str) -> WorkspaceTreeSnapshot {
        let safe_id = self.safe_user_id(user_id);
        let now = now_ts();
        {
            let mut cache = self.tree_cache.lock();
            let dirty = cache.dirty.contains(&safe_id);
            if let Some(entry) = cache.cache.get_mut(&safe_id) {
                entry.last_access_ts = now;
                let stale = now - entry.built_ts >= self.tree_cache_ttl_s;
                if !dirty || !stale {
                    let snapshot = WorkspaceTreeSnapshot {
                        tree: entry.tree.clone(),
                        version: entry.version,
                    };
                    self.evict_tree_cache_locked(&mut cache, now);
                    return snapshot;
                }
            }
            self.evict_tree_cache_locked(&mut cache, now);
        }
        let tree = self.refresh_workspace_tree(user_id);
        WorkspaceTreeSnapshot {
            tree,
            version: self.get_tree_cache_version(user_id),
        }
    }

    pub fn refresh_workspace_tree(&self, user_id: &str) -> String {
        let root = match self.ensure_user_root(user_id) {
            Ok(path) => path,
            Err(_) => return i18n::t("workspace.tree.empty"),
        };
        let tree = match Handle::try_current() {
            Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
                tokio::task::block_in_place(|| build_workspace_tree(&root, 2))
            }
            _ => build_workspace_tree(&root, 2),
        };
        let now = now_ts();
        let safe_id = self.safe_user_id(user_id);
        let mut cache = self.tree_cache.lock();
        let was_dirty = cache.dirty.remove(&safe_id);
        let entry = cache
            .cache
            .entry(safe_id.clone())
            .or_insert(TreeCacheEntry {
                tree: String::new(),
                built_ts: 0.0,
                last_access_ts: now,
                version: 0,
            });
        let changed = entry.tree != tree;
        if changed {
            entry.version = entry.version.saturating_add(1).max(1);
            if !was_dirty {
                self.increment_version(&safe_id);
            }
        }
        entry.tree = tree.clone();
        entry.built_ts = now;
        entry.last_access_ts = now;
        self.evict_tree_cache_locked(&mut cache, now);
        drop(cache);
        self.invalidate_usage_stats(&safe_id);
        tree
    }

    pub fn mark_tree_dirty(&self, user_id: &str) {
        let safe_id = self.safe_user_id(user_id);
        self.increment_version(&safe_id);
        self.invalidate_usage_stats(&safe_id);
        let mut cache = self.tree_cache.lock();
        cache.dirty.insert(safe_id);
    }

    pub fn clear_workspace_contents(&self, user_id: &str) -> Result<u64> {
        let safe_id = self.safe_user_id(user_id);
        let workspace_root = self.workspace_root(&safe_id);
        if !workspace_root.exists() {
            self.clear_workspace_cache(&safe_id);
            self.mark_tree_dirty(&safe_id);
            return Ok(0);
        }
        if !workspace_root.is_dir() {
            return Err(anyhow!(
                "workspace root is not a directory: {}",
                workspace_root.display()
            ));
        }
        let removed = clear_dir_contents(&workspace_root);
        self.clear_workspace_cache(&safe_id);
        self.mark_tree_dirty(&safe_id);
        Ok(removed)
    }

    pub fn clear_container_workspace(&self, user_id: &str, container_id: i32) -> Result<u64> {
        let workspace_id = self.scoped_user_id_by_container(user_id, container_id);
        self.ensure_user_root(&workspace_id)?;
        self.clear_workspace_contents(&workspace_id)
    }

    pub fn clear_work_state_contents(&self, user_id: &str) -> Result<u64> {
        let safe_id = self.safe_user_id(user_id);
        let workspace_root = self.workspace_root(&safe_id);
        if !workspace_root.exists() {
            self.clear_workspace_cache(&safe_id);
            self.mark_tree_dirty(&safe_id);
            return Ok(0);
        }
        if !workspace_root.is_dir() {
            return Err(anyhow!(
                "workspace root is not a directory: {}",
                workspace_root.display()
            ));
        }
        let removed = if extract_agent_workspace_user(&safe_id).is_some() {
            // 云端形态智能体云端目录：整体清空。
            clear_dir_contents(&workspace_root)
        } else if extract_container_id_from_scoped_user(&safe_id) == USER_PRIVATE_CONTAINER_ID {
            clear_dir_contents_except(&workspace_root, USER_PRIVATE_PERSISTENT_ROOTS)
        } else {
            clear_dir_contents(&workspace_root)
        };
        self.clear_workspace_cache(&safe_id);
        self.mark_tree_dirty(&safe_id);
        Ok(removed)
    }

    pub fn get_tree_version(&self, user_id: &str) -> u64 {
        let safe_id = self.safe_user_id(user_id);
        self.versions.get(&safe_id).map(|value| *value).unwrap_or(0)
    }

    pub fn get_tree_cache_version(&self, user_id: &str) -> u64 {
        let safe_id = self.safe_user_id(user_id);
        let cache = self.tree_cache.lock();
        cache
            .cache
            .get(&safe_id)
            .map(|entry| entry.version)
            .unwrap_or(0)
    }

    /// Diagnostics only: live cache occupancy, never file contents.
    pub fn memory_stats(&self) -> Value {
        let tree_entries;
        let tree_bytes;
        let tree_dirty;
        {
            let cache = self.tree_cache.lock();
            tree_entries = cache.cache.len();
            tree_bytes = cache
                .cache
                .values()
                .map(|entry| entry.tree.len())
                .sum::<usize>();
            tree_dirty = cache.dirty.len();
        }
        let search_users;
        let search_items;
        let search_bytes;
        {
            let cache = self.search_cache.lock();
            search_users = cache.len();
            search_items = cache
                .values()
                .map(|index| index.entries.len())
                .sum::<usize>();
            search_bytes = cache
                .values()
                .flat_map(|index| index.entries.iter())
                .map(|entry| {
                    entry.entry.name.len()
                        + entry.entry.path.len()
                        + entry.entry.entry_type.len()
                        + entry.entry.updated_time.len()
                        + entry.name_lower.len()
                        + 64
                })
                .sum::<usize>();
        }
        let usage_entries;
        {
            let cache = self.usage_stats_cache.lock();
            usage_entries = cache.entries.len();
        }
        let user_usage_users;
        {
            let cache = self.user_usage_cache.lock();
            user_usage_users = cache.data.len();
        }
        let (context_entries, context_bytes, context_budget) = self.context_texts.memory_stats();
        json!({
            "tree_cache": {
                "entries": tree_entries,
                "bytes": tree_bytes,
                "dirty_entries": tree_dirty,
                "max_users": self.tree_cache_max_users,
            },
            "search_cache": {
                "users": search_users,
                "items": search_items,
                "bytes_estimate": search_bytes,
                "max_users": SEARCH_CACHE_MAX_USERS,
                "max_items_per_index": SEARCH_INDEX_MAX_ITEMS,
            },
            "usage_stats_cache_entries": usage_entries,
            "user_usage_cache_users": user_usage_users,
            "versions_entries": self.versions.len(),
            "context_text_cache": {
                "entries": context_entries,
                "bytes": context_bytes,
                "budget_bytes": context_budget,
            },
        })
    }

    pub fn bump_version(&self, user_id: &str) {
        self.mark_tree_dirty(user_id);
    }

    /// Admin-only memory release: drop regenerable workspace caches. File
    /// contents and versions are untouched; the next request rebuilds on demand.
    pub fn release_memory_caches(&self) -> Value {
        let (tree_entries, search_users, usage_entries, user_usage_users, context_entries);
        {
            let mut cache = self.tree_cache.lock();
            tree_entries = cache.cache.len();
            cache.cache.clear();
            cache.dirty.clear();
        }
        {
            let mut cache = self.search_cache.lock();
            search_users = cache.len();
            cache.clear();
        }
        {
            let mut cache = self.usage_stats_cache.lock();
            usage_entries = cache.entries.len();
            cache.entries.clear();
        }
        {
            let mut cache = self.user_usage_cache.lock();
            user_usage_users = cache.data.len();
            cache.data.clear();
            cache.updated_ts = 0.0;
        }
        context_entries = self.context_texts.clear();
        json!({
            "tree_entries": tree_entries,
            "search_users": search_users,
            "usage_stats_entries": usage_entries,
            "user_usage_users": user_usage_users,
            "context_text_entries": context_entries,
        })
    }

    fn increment_version(&self, safe_id: &str) {
        let mut entry = self.versions.entry(safe_id.to_string()).or_insert(0);
        *entry += 1;
    }

    fn evict_tree_cache_locked(&self, cache: &mut TreeCache, now: f64) {
        let idle_ttl = self.tree_cache_idle_ttl_s;
        if idle_ttl > 0.0 {
            let cutoff = now - idle_ttl;
            let mut stale_keys = Vec::new();
            for (key, entry) in cache.cache.iter() {
                let last_access = if entry.last_access_ts > 0.0 {
                    entry.last_access_ts
                } else {
                    entry.built_ts
                };
                if last_access > 0.0 && last_access < cutoff {
                    stale_keys.push(key.clone());
                }
            }
            for key in stale_keys {
                cache.cache.remove(&key);
                cache.dirty.remove(&key);
            }
        }

        let max_entries = self.tree_cache_max_users;
        if max_entries > 0 && cache.cache.len() > max_entries {
            let mut items = cache
                .cache
                .iter()
                .map(|(key, entry)| {
                    let last_access = if entry.last_access_ts > 0.0 {
                        entry.last_access_ts
                    } else {
                        entry.built_ts
                    };
                    (key.clone(), last_access)
                })
                .collect::<Vec<_>>();
            items.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(Ordering::Equal));
            let overflow = cache.cache.len().saturating_sub(max_entries);
            for (key, _) in items.into_iter().take(overflow) {
                cache.cache.remove(&key);
                cache.dirty.remove(&key);
            }
        }
    }

    fn evict_search_cache_locked(&self, cache: &mut HashMap<String, SearchIndex>, now: f64) {
        let idle_ttl = self.search_cache_idle_ttl_s;
        if idle_ttl > 0.0 {
            let cutoff = now - idle_ttl;
            let mut stale_keys = Vec::new();
            for (key, entry) in cache.iter() {
                let last_access = if entry.last_access_ts > 0.0 {
                    entry.last_access_ts
                } else {
                    entry.built_ts
                };
                if last_access > 0.0 && last_access < cutoff {
                    stale_keys.push(key.clone());
                }
            }
            for key in stale_keys {
                cache.remove(&key);
            }
        }

        let max_entries = self.search_cache_max_users;
        if max_entries > 0 && cache.len() > max_entries {
            let mut items = cache
                .iter()
                .map(|(key, entry)| {
                    let last_access = if entry.last_access_ts > 0.0 {
                        entry.last_access_ts
                    } else {
                        entry.built_ts
                    };
                    (key.clone(), last_access)
                })
                .collect::<Vec<_>>();
            items.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(Ordering::Equal));
            let overflow = cache.len().saturating_sub(max_entries);
            for (key, _) in items.into_iter().take(overflow) {
                cache.remove(&key);
            }
        }
    }

    fn get_search_index(&self, safe_id: &str, version: u64, now: f64) -> Option<SearchIndex> {
        let mut cache = self.search_cache.lock();
        let entry = cache.get_mut(safe_id)?;
        if entry.version != version {
            cache.remove(safe_id);
            self.evict_search_cache_locked(&mut cache, now);
            return None;
        }
        if now - entry.built_ts >= self.search_cache_ttl_s {
            cache.remove(safe_id);
            self.evict_search_cache_locked(&mut cache, now);
            return None;
        }
        entry.last_access_ts = now;
        let cloned = entry.clone();
        self.evict_search_cache_locked(&mut cache, now);
        Some(cloned)
    }

    fn store_search_index(&self, safe_id: String, index: SearchIndex) {
        let mut cache = self.search_cache.lock();
        cache.insert(safe_id, index);
        self.evict_search_cache_locked(&mut cache, now_ts());
    }

    fn build_search_index(&self, root: &Path, version: u64) -> Option<SearchIndex> {
        let mut entries = Vec::new();
        for entry in WalkDir::new(root)
            .min_depth(1)
            .into_iter()
            .filter_map(|entry| entry.ok())
        {
            if entries.len() >= self.search_cache_max_items {
                return None;
            }
            let file_type = entry.file_type();
            let name = entry.file_name().to_string_lossy().to_string();
            if name.is_empty() {
                continue;
            }
            let meta = entry.metadata().ok();
            let updated = meta
                .as_ref()
                .and_then(|meta| meta.modified().ok())
                .map(|time| {
                    let dt: DateTime<Local> = time.into();
                    dt.to_rfc3339()
                });
            let entry_path = normalize_target_path(entry.path());
            let rel = entry_path
                .strip_prefix(root)
                .map(|path| path.to_string_lossy().to_string())
                .unwrap_or_else(|_| entry_path.to_string_lossy().to_string());
            let is_dir = file_type.is_dir();
            let entry = WorkspaceEntry {
                name: name.clone(),
                path: rel.replace('\\', "/"),
                entry_type: if is_dir { "dir" } else { "file" }.to_string(),
                size: meta.map(|meta| meta.len()).unwrap_or(0),
                updated_time: updated.unwrap_or_default(),
                children: None,
            };
            entries.push(SearchIndexEntry {
                entry,
                name_lower: name.to_lowercase(),
                is_dir,
            });
        }
        let now = now_ts();
        Some(SearchIndex {
            entries: Arc::new(entries),
            built_ts: now,
            last_access_ts: now,
            version,
        })
    }
}

fn normalize_relative_path(value: &str) -> String {
    let trimmed = strip_windows_verbatim_prefix(value).replace('\\', "/");
    let trimmed = trimmed.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == "/" {
        return String::new();
    }
    if let Some(stripped) = trimmed.strip_prefix('/') {
        if stripped.len() >= 3
            && stripped.as_bytes()[1] == b':'
            && stripped.as_bytes()[2] == b'/'
            && stripped.as_bytes()[0].is_ascii_alphabetic()
        {
            return stripped.to_string();
        }
    }
    trimmed.trim_start_matches('/').to_string()
}

fn session_activity_key(safe_id: &str) -> String {
    format!("{SESSION_ACTIVITY_META_PREFIX}{safe_id}")
}

fn parse_session_activity_ts(value: Option<String>) -> Option<f64> {
    value.and_then(|value| value.parse::<f64>().ok())
}

fn dir_modified_ts(path: &Path) -> Option<f64> {
    fs::metadata(path)
        .ok()
        .and_then(|meta| meta.modified().ok())
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs_f64())
}

fn cleanup_idle_temp_files(root: &Path, storage: &Arc<dyn StorageBackend>, idle_ttl_s: f64) {
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(_) => return,
    };
    let now = now_ts();
    for entry in entries.flatten() {
        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(_) => continue,
        };
        if !file_type.is_dir() {
            continue;
        }
        let safe_id = entry.file_name().to_string_lossy().to_string();
        if safe_id.is_empty() {
            continue;
        }
        let workspace_root = entry.path();
        if !workspace_root.exists() {
            continue;
        }
        let last_seen = parse_session_activity_ts(
            storage
                .get_meta(&session_activity_key(&safe_id))
                .ok()
                .flatten(),
        )
        .or_else(|| dir_modified_ts(&workspace_root));
        let Some(last_seen) = last_seen else {
            continue;
        };
        if now - last_seen < idle_ttl_s {
            continue;
        }
        let _ = clear_dir_contents(&workspace_root);
    }
}

fn clear_dir_contents(path: &Path) -> u64 {
    clear_dir_contents_except(path, &[])
}

fn clear_dir_contents_except(path: &Path, preserved_names: &[&str]) -> u64 {
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        Err(err) => {
            warn!("failed to read temp dir {}: {err}", path.display());
            return 0;
        }
    };
    let mut removed = 0u64;
    let preserved = preserved_names
        .iter()
        .map(|name| name.trim())
        .filter(|name| !name.is_empty())
        .collect::<HashSet<_>>();
    for entry in entries.flatten() {
        let entry_name = entry.file_name().to_string_lossy().to_string();
        if preserved.contains(entry_name.as_str()) {
            continue;
        }
        let target = entry.path();
        let result = match entry.file_type() {
            Ok(file_type) if file_type.is_dir() => fs::remove_dir_all(&target),
            Ok(_) => fs::remove_file(&target),
            Err(err) => Err(err),
        };
        if let Err(err) = result {
            warn!("failed to remove temp entry {}: {err}", target.display());
            continue;
        }
        removed = removed.saturating_add(1);
    }
    removed
}

const WORKSPACE_TREE_MAX_LINES: usize = 320;
const WORKSPACE_TREE_MAX_ENTRIES_PER_DIR: usize = 120;

fn build_workspace_tree(root: &Path, max_depth: usize) -> String {
    if !root.exists() {
        return i18n::t("workspace.tree.empty");
    }
    let mut lines = Vec::new();
    let mut truncated = false;
    build_workspace_tree_inner(root, 0, max_depth, &mut lines, &mut truncated);
    if truncated {
        lines.push("... (workspace tree truncated)".to_string());
    }
    if lines.is_empty() {
        i18n::t("workspace.tree.empty")
    } else {
        lines.join("\n")
    }
}

fn build_workspace_tree_inner(
    path: &Path,
    depth: usize,
    max_depth: usize,
    lines: &mut Vec<String>,
    truncated: &mut bool,
) {
    if depth > max_depth || lines.len() >= WORKSPACE_TREE_MAX_LINES {
        *truncated = true;
        return;
    }
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        Err(_) => return,
    };
    let mut dirs: Vec<(String, PathBuf)> = Vec::new();
    let mut files: Vec<String> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if should_skip_workspace_tree_entry(&name) {
            continue;
        }
        let meta = match entry.metadata() {
            Ok(meta) => meta,
            Err(_) => continue,
        };
        if meta.is_dir() {
            dirs.push((name, entry.path()));
        } else {
            files.push(name);
        }
    }
    dirs.sort_by_key(|item| item.0.to_lowercase());
    files.sort_by_key(|item| item.to_lowercase());
    let prefix = "  ".repeat(depth);
    for (dir_count, (name, dir_path)) in dirs.into_iter().enumerate() {
        if lines.len() >= WORKSPACE_TREE_MAX_LINES {
            *truncated = true;
            break;
        }
        if dir_count >= WORKSPACE_TREE_MAX_ENTRIES_PER_DIR {
            *truncated = true;
            break;
        }
        lines.push(format!("{prefix}{name}/"));
        if depth < max_depth {
            build_workspace_tree_inner(&dir_path, depth + 1, max_depth, lines, truncated);
            if *truncated {
                break;
            }
        }
    }
    if *truncated {
        return;
    }
    for (file_count, name) in files.into_iter().enumerate() {
        if lines.len() >= WORKSPACE_TREE_MAX_LINES {
            *truncated = true;
            break;
        }
        if file_count >= WORKSPACE_TREE_MAX_ENTRIES_PER_DIR {
            *truncated = true;
            break;
        }
        lines.push(format!("{prefix}{name}"));
    }
}

fn should_skip_workspace_tree_entry(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        ".git"
            | ".svn"
            | ".hg"
            | "node_modules"
            | "target"
            | "dist"
            | "build"
            | ".next"
            | "wunder_temp"
            | "__pycache__"
            | ".idea"
            | ".vscode"
    )
}

fn search_from_index(
    index: &SearchIndex,
    keyword: &str,
    offset: u64,
    limit: u64,
    include_files: bool,
    include_dirs: bool,
) -> (Vec<WorkspaceEntry>, u64) {
    let mut matched = 0u64;
    let mut results = Vec::new();
    for item in index.entries.iter() {
        if item.is_dir && !include_dirs {
            continue;
        }
        if !item.is_dir && !include_files {
            continue;
        }
        if !item.name_lower.contains(keyword) {
            continue;
        }
        matched += 1;
        if matched <= offset {
            continue;
        }
        if limit == 0 || results.len() < limit as usize {
            results.push(item.entry.clone());
        }
    }
    (results, matched)
}

fn search_by_walkdir(
    root: &Path,
    keyword: &str,
    offset: u64,
    limit: u64,
    include_files: bool,
    include_dirs: bool,
) -> (Vec<WorkspaceEntry>, u64) {
    let mut matched = 0u64;
    let mut results = Vec::new();
    for entry in WalkDir::new(root)
        .min_depth(1)
        .into_iter()
        .filter_map(|entry| entry.ok())
    {
        let file_type = entry.file_type();
        if file_type.is_dir() && !include_dirs {
            continue;
        }
        if file_type.is_file() && !include_files {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.to_lowercase().contains(keyword) {
            continue;
        }
        matched += 1;
        if matched <= offset {
            continue;
        }
        let meta = entry.metadata().ok();
        let updated = meta
            .as_ref()
            .and_then(|meta| meta.modified().ok())
            .map(|time| {
                let dt: DateTime<Local> = time.into();
                dt.to_rfc3339()
            });
        let rel = entry
            .path()
            .strip_prefix(root)
            .unwrap_or(entry.path())
            .to_string_lossy()
            .to_string();
        if limit == 0 || results.len() < limit as usize {
            results.push(WorkspaceEntry {
                name,
                path: rel.replace('\\', "/"),
                entry_type: if file_type.is_dir() { "dir" } else { "file" }.to_string(),
                size: meta.map(|meta| meta.len()).unwrap_or(0),
                updated_time: updated.unwrap_or_default(),
                children: None,
            });
        }
    }
    (results, matched)
}

fn normalize_history_limit(limit: i64) -> Option<i64> {
    if limit <= 0 {
        // A zero limit historically meant "all rows".  That makes a long
        // thread an unbounded memory and model-context read.  Keep the call
        // contract while bounding the database query at a safe upper page.
        Some(2_000)
    } else {
        Some(limit.min(2_000))
    }
}

fn normalize_stream_event_retention_hours(value: i64) -> i64 {
    if value <= 0 {
        0
    } else {
        value
    }
}

fn purge_session_logs_with_storage(
    storage: &dyn StorageBackend,
    user_id: &str,
    session_id: &str,
) -> Result<i64> {
    let cleaned_user = user_id.trim();
    let cleaned_session = session_id.trim();
    if cleaned_user.is_empty() || cleaned_session.is_empty() {
        return Ok(0);
    }
    // Run every table cleanup so a retry can make progress even when one
    // projection is temporarily locked.  Return the first error so callers
    // do not clear the grace marker until all parts have succeeded.
    let mut first_error = None;
    let mut removed = 0i64;
    for result in [
        storage.delete_tool_logs_by_session(cleaned_user, cleaned_session),
        storage.delete_artifact_logs_by_session(cleaned_user, cleaned_session),
        storage.delete_stream_events_by_session(cleaned_session),
        storage.delete_thread_log_by_session(cleaned_user, cleaned_session),
    ] {
        match result {
            Ok(count) => removed = removed.saturating_add(count),
            Err(error) if first_error.is_none() => first_error = Some(error),
            Err(_) => {}
        }
    }
    if let Some(error) = first_error {
        Err(error)
    } else {
        Ok(removed)
    }
}

/// Last time an unfinished sweep was reported, so a backlog that needs many
/// passes does not produce one line per minute.
static ORPHAN_SWEEP_PROGRESS_LOG_TS: AtomicI64 = AtomicI64::new(0);
/// Report catch-up progress at most once per half hour.
const ORPHAN_SWEEP_PROGRESS_LOG_INTERVAL_S: i64 = 1800;

/// Sweep thread/tool log rows whose session no longer exists in the durable
/// catalog. Only runs when due; the storage layer ignores rows younger than
/// the cutoff so in-flight sessions are never touched.
fn run_orphan_sweep_once(
    storage: &dyn StorageBackend,
    flag: &AtomicI64,
    retry_not_before: &AtomicI64,
    cutoff: f64,
    now: f64,
) {
    match storage.cleanup_orphan_session_logs(cutoff) {
        Ok(result) => {
            let total = result.removed();
            if result.completed {
                if total > 0 {
                    info!(total, tables = ?result.deleted, "orphan session logs removed");
                }
                // Full sweep: wait the whole interval before running again.
                flag.store(now as i64, std::sync::atomic::Ordering::SeqCst);
                retry_not_before.store(0, std::sync::atomic::Ordering::SeqCst);
                ORPHAN_SWEEP_PROGRESS_LOG_TS.store(0, std::sync::atomic::Ordering::SeqCst);
                return;
            }
            if result.deferred {
                let retry_at = (now + ORPHAN_SWEEP_BUSY_RETRY_S) as i64;
                retry_not_before.store(retry_at, std::sync::atomic::Ordering::SeqCst);
                debug!(
                    total,
                    cutoff,
                    swept_until = result.swept_until,
                    retry_at,
                    "orphan session log sweep deferred while usage maintenance is busy"
                );
                return;
            }
            // The pass spent its time budget inside one interval. Deleted rows
            // stay deleted and the persisted watermark holds the resume point,
            // so retry at the maintenance interval instead of the sweep
            // interval — without an error line for each pass.
            let last = ORPHAN_SWEEP_PROGRESS_LOG_TS.load(std::sync::atomic::Ordering::SeqCst);
            if now as i64 - last >= ORPHAN_SWEEP_PROGRESS_LOG_INTERVAL_S
                && ORPHAN_SWEEP_PROGRESS_LOG_TS
                    .compare_exchange(
                        last,
                        now as i64,
                        std::sync::atomic::Ordering::SeqCst,
                        std::sync::atomic::Ordering::SeqCst,
                    )
                    .is_ok()
            {
                info!(
                    total,
                    cutoff,
                    swept_until = result.swept_until,
                    "orphan session log sweep catching up"
                );
            } else {
                debug!(
                    total,
                    cutoff,
                    swept_until = result.swept_until,
                    "orphan session log sweep in progress"
                );
            }
        }
        Err(err) => {
            warn!(error = %format_args!("{err:#}"), "orphan session log sweep failed");
        }
    }
}

/// Purge durable logs for sessions whose deletion grace window has expired and
/// clear their tombstones. Returns the number of sessions fully purged.
fn cleanup_expired_deleted_session_logs(
    storage: &dyn StorageBackend,
    grace_hours: i64,
    now: f64,
) -> i64 {
    let cutoff = if grace_hours <= 0 {
        now
    } else {
        now - (grace_hours as f64) * 3600.0
    };
    let expired = match storage
        .list_expired_deleted_session_log_grace(cutoff, DELETED_SESSION_LOG_CLEANUP_BATCH)
    {
        Ok(rows) => rows,
        Err(err) => {
            warn!("list expired deleted session log grace failed: {err}");
            return 0;
        }
    };
    let mut purged = 0i64;
    for (user_id, session_id) in expired {
        match purge_session_logs_with_storage(storage, &user_id, &session_id) {
            Ok(_) => {
                if let Err(err) = storage.delete_deleted_session_log_grace(&user_id, &session_id) {
                    warn!("clear deleted session log grace failed: {err}");
                    continue;
                }
                purged += 1;
            }
            Err(err) => {
                // Keep the tombstone.  Removing it after a partial/failed
                // purge would make the remaining durable rows permanent.
                warn!(error = %format_args!("{err:#}"), user_id, session_id, "expired session purge failed; will retry");
            }
        }
    }
    if purged > 0 {
        info!(purged, "deleted session logs purged after grace window");
    }
    purged
}

fn workspace_single_root_enabled() -> bool {
    #[cfg(test)]
    {
        // The desktop and CLI forms set this env var for the whole process, so a
        // test run started from inside them inherits a local-mode layout and
        // every multi-root assertion silently flips. Test builds therefore start
        // from multi-root; a test that wants local mode calls
        // `WorkspaceManager::set_single_root` on its own manager.
        false
    }
    #[cfg(not(test))]
    {
        let Some(raw) = std::env::var(WORKSPACE_SINGLE_ROOT_ENV).ok() else {
            return false;
        };
        matches!(
            raw.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    }
}

/// Insert one recently modified file into a bounded "newest N" keeper.
fn push_recent_usage_entry(
    recent: &mut Vec<(SystemTime, WorkspaceEntry)>,
    limit: usize,
    modified: SystemTime,
    entry: WorkspaceEntry,
) {
    if limit == 0 {
        return;
    }
    if recent.len() < limit {
        recent.push((modified, entry));
        return;
    }
    let mut oldest_index = 0_usize;
    let mut oldest_ts = recent[0].0;
    for (index, (ts, _)) in recent.iter().enumerate() {
        if *ts < oldest_ts {
            oldest_ts = *ts;
            oldest_index = index;
        }
    }
    if modified > oldest_ts {
        recent[oldest_index] = (modified, entry);
    }
}

/// Bounded walk of one workspace subtree: counts, byte total and the newest
/// `recent_limit` files. Stops early (with `truncated = true`) on huge trees.
fn compute_workspace_usage(
    user_root: &Path,
    target: &Path,
    recent_limit: usize,
) -> WorkspaceUsageSummary {
    let mut files = 0_u64;
    let mut dirs = 0_u64;
    let mut used_bytes = 0_u64;
    let mut visited = 0_usize;
    let mut truncated = false;
    let mut recent: Vec<(SystemTime, WorkspaceEntry)> =
        Vec::with_capacity(recent_limit.min(32) + 1);

    let walker = WalkDir::new(target)
        .max_depth(USAGE_STATS_MAX_DEPTH)
        .follow_links(false);
    for entry in walker.into_iter().filter_map(|item| item.ok()) {
        if entry.depth() == 0 {
            continue;
        }
        visited += 1;
        if visited > USAGE_STATS_MAX_ENTRIES {
            truncated = true;
            break;
        }
        let file_type = entry.file_type();
        if file_type.is_dir() {
            dirs += 1;
            continue;
        }
        if !file_type.is_file() {
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        let size = metadata.len();
        files += 1;
        used_bytes = used_bytes.saturating_add(size);
        let modified = metadata.modified().unwrap_or(UNIX_EPOCH);
        let entry_path = entry.path();
        let relative = relative_entry_path(user_root, entry_path);
        push_recent_usage_entry(
            &mut recent,
            recent_limit,
            modified,
            WorkspaceEntry {
                name: entry.file_name().to_string_lossy().to_string(),
                path: relative,
                entry_type: "file".to_string(),
                size,
                updated_time: DateTime::<Local>::from(modified).to_rfc3339(),
                children: None,
            },
        );
    }

    recent.sort_by(|left, right| right.0.cmp(&left.0));
    WorkspaceUsageSummary {
        files,
        dirs,
        used_bytes,
        truncated,
        recent: recent.into_iter().map(|(_, entry)| entry).collect(),
    }
}

fn evict_usage_stats_locked(cache: &mut UsageStatsCache, max_users: usize, now: f64) {
    if cache.entries.len() <= max_users {
        return;
    }
    cache
        .entries
        .retain(|_, entry| now - entry.last_access_ts <= USAGE_STATS_TTL_S * 8.0);
    while cache.entries.len() > max_users {
        let oldest = cache
            .entries
            .iter()
            .min_by(|left, right| left.1.last_access_ts.total_cmp(&right.1.last_access_ts))
            .map(|(key, _)| key.clone());
        match oldest {
            Some(key) => {
                cache.entries.remove(&key);
            }
            None => break,
        }
    }
}

/// `{user}__a__*` / `{user}__agent__*` / `{user}__c__*` 是扁平化之前的按智能体/容器隔离目录。
fn is_legacy_scope_dir_for(name: &str, safe_user: &str) -> bool {
    let Some(rest) = name.strip_prefix(safe_user) else {
        return false;
    };
    rest.starts_with("__a__") || rest.starts_with("__agent__") || rest.starts_with("__c__")
}

/// 云端形态智能体云端作用域 id（`{user}__aw__`）中的纯用户部分；非标记 id 返回 None。
pub(crate) fn extract_agent_workspace_user(user_id: &str) -> Option<&str> {
    match user_id.strip_suffix(AGENT_WORKSPACE_SCOPE_MARKER) {
        Some(plain) if !plain.is_empty() => Some(plain),
        _ => None,
    }
}

/// 云端形态拆分后是否保留在用户目录根（其余为智能体工作文件，迁入 workspace 子目录）。
fn is_user_root_keeper(name: &str) -> bool {
    USER_ROOT_KEEPERS
        .iter()
        .any(|keep| name.eq_ignore_ascii_case(keep))
        || name.to_ascii_lowercase().ends_with(".worker-card.json")
}

/// 把 `source` 下的内容并入 `target`（`keep` 返回 true 的条目跳过），
/// 重名追加 `(2)`、`(3)`… 后缀；返回移动条目数。
fn move_dir_contents_merging(source: &Path, target: &Path, keep: &dyn Fn(&str) -> bool) -> usize {
    let mut moved = 0_usize;
    let Ok(entries) = fs::read_dir(source) else {
        return 0;
    };
    for entry in entries.flatten() {
        let from = entry.path();
        let Some(file_name) = from.file_name() else {
            continue;
        };
        let display_name = file_name.to_string_lossy().to_string();
        if keep(&display_name) {
            continue;
        }
        let mut to = target.join(file_name);
        if to.exists() {
            to = unique_merged_path(target, &display_name);
        }
        match fs::rename(&from, &to) {
            Ok(()) => moved += 1,
            Err(err) => warn!(
                "flatten migration: move {} -> {} failed: {err}",
                from.display(),
                to.display()
            ),
        }
    }
    moved
}

fn unique_merged_path(target_dir: &Path, name: &str) -> PathBuf {
    let path = Path::new(name);
    let stem = path
        .file_stem()
        .map(|value| value.to_string_lossy().to_string())
        .unwrap_or_else(|| name.to_string());
    let extension = path
        .extension()
        .map(|value| value.to_string_lossy().to_string());
    for index in 2..1000 {
        let candidate = match extension.as_deref() {
            Some(ext) if !ext.is_empty() => format!("{stem} ({index}).{ext}"),
            _ => format!("{stem} ({index})"),
        };
        let candidate_path = target_dir.join(candidate);
        if !candidate_path.exists() {
            return candidate_path;
        }
    }
    target_dir.join(format!("{stem} (migrated)"))
}

fn normalize_container_roots(container_roots: &HashMap<i32, String>) -> HashMap<i32, PathBuf> {
    let mut output = HashMap::new();
    for (container_id, root) in container_roots {
        let normalized_id = normalize_workspace_container_id(*container_id);
        let trimmed = root.trim();
        if trimmed.is_empty() {
            continue;
        }
        output.insert(normalized_id, PathBuf::from(trimmed));
    }
    output
}

/// Scope marker between the safe user id and the workspace id.
pub const WORKSPACE_SCOPE_SEPARATOR: &str = "__w__";

fn extract_workspace_key_from_scoped_user(user_id: &str) -> Option<String> {
    let (_, key) = user_id.rsplit_once(WORKSPACE_SCOPE_SEPARATOR)?;
    let key = key.trim();
    (!key.is_empty()).then(|| key.to_string())
}

fn extract_external_run_workspace(user_id: &str) -> Option<(&str, &str)> {
    let (base_scope, run_id) = user_id.rsplit_once(EXTERNAL_RUN_WORKSPACE_SCOPE_MARKER)?;
    if base_scope.is_empty() || run_id.is_empty() {
        return None;
    }
    Some((base_scope, run_id))
}

fn extract_container_id_from_scoped_user(user_id: &str) -> i32 {
    if let Some((_, suffix)) = user_id.rsplit_once("__c__") {
        if let Ok(parsed) = suffix.parse::<i32>() {
            return normalize_workspace_container_id(parsed);
        }
    }
    if user_id.contains("__a__") || user_id.contains("__agent__") {
        return DEFAULT_SANDBOX_CONTAINER_ID;
    }
    USER_PRIVATE_CONTAINER_ID
}

fn fnv1a_hash64(data: &[u8]) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in data {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn now_ts() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs_f64())
        .unwrap_or(0.0)
}

#[cfg(test)]
#[path = "workspace_concurrency_tests.rs"]
mod concurrency_tests;

#[cfg(test)]
mod tests {
    use super::{effective_temp_cleanup_idle_ttl_s, TEMP_FILES_IDLE_TTL_S};
    use crate::storage::{SqliteStorage, StorageBackend, USER_PRIVATE_CONTAINER_ID};
    use crate::tools::{ToolProfile, ToolProfileBinding};
    use serde_json::json;
    use std::collections::HashMap;
    use std::fs;
    use std::sync::Arc;
    use tempfile::tempdir;

    fn build_workspace_manager() -> (super::WorkspaceManager, tempfile::TempDir) {
        let dir = tempdir().expect("tempdir");
        let storage: Arc<dyn StorageBackend> = Arc::new(SqliteStorage::new(
            dir.path()
                .join("workspace-tests.db")
                .to_string_lossy()
                .to_string(),
        ));
        storage
            .ensure_initialized()
            .expect("initialize sqlite storage");
        let manager = super::WorkspaceManager::new(
            &dir.path().join("workspaces").to_string_lossy(),
            storage,
            0,
            &HashMap::new(),
        );
        (manager, dir)
    }

    #[tokio::test]
    async fn confirmed_window_is_not_replaced_by_the_next_estimate() {
        use crate::context_window::{ContextItem, ContextPart, ContextWindowSnapshot};
        let (ws, _dir) = build_workspace_manager();
        let ws = Arc::new(ws);
        let make = |n, text: &str| ContextWindowSnapshot {
            model: "sample".into(),
            window: 200_000,
            tokens: n,
            parts: vec![ContextPart {
                kind: "chat".into(),
                tokens: n,
                items: vec![ContextItem {
                    tag: "turn".into(),
                    count: 1,
                    tokens: n,
                    text: text.into(),
                    ..Default::default()
                }],
            }],
            ..Default::default()
        };
        let (u, s) = ("owner", "sample");
        let first = ws.begin_context_window(u, s, make(130_000, "first")).await;
        assert!(!ws.load_session_context_window(u, s).unwrap().measured);
        ws.confirm_context_window(u, s, first, Some(120_000)).await;
        ws.save_session_context_tokens(u, s, 120_000);
        let next = ws.begin_context_window(u, s, make(131_000, "second")).await;
        assert_eq!(
            ws.load_session_context_window(u, s).unwrap().tokens,
            120_000
        );
        assert_eq!(
            ws.context_text(u, s, 5, "turn", "", 1).as_deref(),
            Some("first")
        );
        ws.confirm_context_window(u, s, next, Some(119_000)).await;
        assert_eq!(
            ws.load_session_context_window(u, s).unwrap().tokens,
            119_000
        );
        assert_eq!(
            ws.context_text(u, s, 5, "turn", "", 1).as_deref(),
            Some("second")
        );
        let pending = ws
            .begin_context_window(u, s, make(140_000, "no usage"))
            .await;
        ws.confirm_context_window(u, s, pending, None).await;
        assert_eq!(
            ws.load_session_context_window(u, s).unwrap().tokens,
            119_000
        );
        ws.save_session_context_tokens(u, s, 0); // compaction starts a new occupancy epoch
        let _pending = ws.begin_context_window(u, s, make(12_000, "summary")).await;
        let fresh = ws.load_session_context_window(u, s).unwrap();
        assert_eq!((fresh.measured, fresh.tokens), (false, 12_000));
    }

    fn seed_thread_context(
        root: &std::path::Path,
        storage: &dyn StorageBackend,
        user: &str,
        session: &str,
    ) {
        use wunder_core::thread_store::*;
        let store = crate::storage::thread_store::LocalThreadStore::open(root).unwrap();
        let thread = ThreadId::new(session).unwrap();
        let rollout = RolloutId::new(format!("sample-rollout-{session}")).unwrap();
        let admitted = storage
            .accept_thread_turn(user, session, &json!({"content":"sample input"}))
            .unwrap();
        let turn = TurnId::new(admitted["turn_id"].as_str().unwrap()).unwrap();
        crate::storage::canonical_thread_log::wait(async {
            store
                .create_thread(CreateThreadRequest {
                    metadata: ThreadMetadata {
                        thread_id: thread.clone(),
                        current_rollout_id: rollout.clone(),
                        status: ThreadStatus::Active,
                        created_at_ms: 1,
                        updated_at_ms: 1,
                        title: None,
                        workspace_id: None,
                        pinned: false,
                    },
                    session_meta: SessionMeta {
                        thread_id: thread.clone(),
                        rollout_id: rollout,
                        created_at_ms: 1,
                        source: "sample".into(),
                        initial_system_prompt: "frozen sample instructions".into(),
                        initial_memory: None,
                        parent_thread_id: None,
                        history_base: None,
                        capabilities: serde_json::Value::Null,
                    },
                })
                .await
                .unwrap();
            store
                .begin_turn(user, &thread, &turn, "sample-model")
                .await
                .unwrap();
            store
                .append_model_message(
                    &thread,
                    &turn,
                    json!({"role":"user","content":"sample input"}),
                )
                .await
                .unwrap();
        })
        .unwrap();
    }

    fn seeded_rollout_path(root: &std::path::Path, session: &str) -> std::path::PathBuf {
        let relative: String = rusqlite::Connection::open_with_flags(
            root.join("state_1.sqlite"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap()
        .query_row(
            "SELECT rollout_path FROM canonical_threads WHERE thread_id=?1",
            [session],
            |row| row.get(0),
        )
        .unwrap();
        let rollout = root.join(relative);
        assert!(rollout.is_file());
        rollout
    }

    fn assert_thread_history_removed(
        root: &std::path::Path,
        session: &str,
        rollout: &std::path::Path,
    ) {
        use wunder_core::thread_store::{ThreadId, ThreadMetadataStore, ThreadStoreError};

        let store = crate::storage::thread_store::LocalThreadStore::open(root).unwrap();
        let thread = ThreadId::new(session).unwrap();
        assert!(matches!(
            crate::storage::canonical_thread_log::wait(store.session_meta(&thread)).unwrap(),
            Err(ThreadStoreError::NotFound { .. })
        ));
        assert!(matches!(
            crate::storage::canonical_thread_log::wait(store.get_thread(&thread)).unwrap(),
            Err(ThreadStoreError::NotFound { .. })
        ));
        assert!(!rollout.exists());
        assert!(!crate::storage::rollout_compression::compressed_path(rollout).exists());

        let conn = rusqlite::Connection::open_with_flags(
            root.join("state_1.sqlite"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        for (table, key) in [
            ("canonical_threads", "thread_id"),
            ("canonical_rollouts", "owner_thread_id"),
            ("canonical_thread_deletions", "thread_id"),
            (
                "canonical_pending_rollout_reclaims",
                "requested_by_thread_id",
            ),
        ] {
            let remaining: i64 = conn
                .query_row(
                    &format!("SELECT COUNT(*) FROM {table} WHERE {key}=?1"),
                    [session],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(remaining, 0, "{table} retained deleted thread state");
        }
        let conn = rusqlite::Connection::open_with_flags(
            root.join("queue_1.sqlite"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        for table in ["canonical_thread_owners", "canonical_turn_admissions"] {
            let remaining: i64 = conn
                .query_row(
                    &format!("SELECT COUNT(*) FROM {table} WHERE thread_id=?1"),
                    [session],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(remaining, 0, "{table} retained deleted thread state");
        }
        let conn = rusqlite::Connection::open_with_flags(
            root.join("thread_history_1.sqlite"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        let rollout_id = format!("sample-rollout-{session}");
        for table in [
            "thread_items",
            "thread_turns",
            "thread_root_counts",
            "thread_history_projection_state",
        ] {
            let remaining: i64 = conn
                .query_row(
                    &format!("SELECT COUNT(*) FROM {table} WHERE rollout_id=?1"),
                    [&rollout_id],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(remaining, 0, "{table} retained deleted history");
        }
    }

    #[test]
    fn frozen_tool_profile_binding_round_trips_in_workspace_metadata() {
        let (workspace, _dir) = build_workspace_manager();
        let binding = ToolProfileBinding {
            profile: ToolProfile::Research,
            catalog_version: "tools-test".to_string(),
            revision: "revision-test".to_string(),
            tool_ids: vec!["网页抓取".to_string()],
        };

        workspace.save_session_frozen_tool_profile("owner", "thread", &binding);

        assert_eq!(
            workspace.load_session_frozen_tool_profile("owner", "thread"),
            Some(binding)
        );
    }

    #[test]
    fn single_root_workspace_never_uses_temp_cleanup_ttl() {
        assert_eq!(effective_temp_cleanup_idle_ttl_s(true), 0.0);
    }

    #[test]
    fn real_workspace_bindings_override_cloud_flattening_for_every_path_mapping() {
        let (workspace, dir) = build_workspace_manager();
        workspace.set_flatten_agent_scope(true);
        for id in ["fixture-default", "fixture-named"] {
            let root = dir.path().join(id);
            fs::create_dir_all(&root).unwrap();
            workspace.register_workspace_root(id, &root.to_string_lossy());
            let scope = workspace.scoped_user_id_for_workspace("fixture_user", id);
            assert_eq!(workspace.workspace_root(&scope), root);
            assert_eq!(workspace.user_root(&scope), root);
            assert_eq!(workspace.ensure_user_root(&scope).unwrap(), root);
            assert_eq!(workspace.public_physical_root(&scope), root);
            let file = root.join("fixture.txt");
            let display = workspace.display_path(&scope, &file);
            assert_eq!(
                workspace.map_public_path(&scope, std::path::Path::new(&display)),
                Some(file)
            );
            let run = workspace.scoped_external_run_workspace(&scope, "fixture-run");
            assert_eq!(workspace.user_root(&run), root.join("runs/fixture-run"));
            assert_eq!(
                workspace.public_physical_root(&run),
                root.join("runs/fixture-run")
            );
            fs::remove_dir(&root).unwrap();
            assert!(workspace.ensure_user_root(&scope).is_err());
            assert!(!root.exists());
        }
    }

    #[test]
    fn flatten_agent_scope_splits_user_dir_and_agent_cloud_dir() {
        let (workspace, dir) = build_workspace_manager();
        workspace.set_flatten_agent_scope(true);
        assert!(workspace.flatten_agent_scope_enabled());

        let root = dir.path().join("workspaces");
        // 智能体云端作用域：标记 id / 容器 id 都收敛到用户目录下的 workspace。
        let agent_scope = workspace.scoped_user_id("alice", Some("writer"));
        assert_eq!(agent_scope, "alice__aw__");
        assert_eq!(
            workspace.scoped_user_id_by_container("alice", 3),
            "alice__aw__"
        );
        assert_eq!(
            workspace.workspace_root(&agent_scope),
            root.join("alice").join("workspace")
        );
        // 用户目录（私有容器作用域）保持在用户根。
        let private_scope =
            workspace.scoped_user_id_by_container("alice", USER_PRIVATE_CONTAINER_ID);
        assert_eq!(private_scope, "alice");
        assert_eq!(workspace.workspace_root("alice"), root.join("alice"));
        // 智能体删除清理不波及共享云端目录（variants 与未隔离一致时跳过）。
        assert_eq!(
            workspace.scoped_user_id_variants("alice", Some("writer")),
            vec!["alice".to_string()]
        );
        // 公共前缀 `/workspaces/<user>` 对应**用户目录**；智能体云端目录是其下的
        // `workspace` 子目录，与沙箱容器内可见路径同名同义。
        let agent_root = workspace.ensure_user_root("alice").expect("ensure root");
        fs::write(agent_root.join("a.txt"), b"a").expect("write a");
        assert_eq!(
            workspace.display_path("alice", &agent_root.join("a.txt")),
            "/workspaces/alice/workspace/a.txt"
        );
        // display_path 与 map_public_path 互逆：展示名回读得到同一个文件。
        assert_eq!(
            workspace
                .map_public_path(
                    "alice",
                    &workspace.public_root("alice").join("workspace/a.txt")
                )
                .expect("map agent-dir public path"),
            agent_root.join("a.txt")
        );
        // 智能体目录之外的用户目录内容同样可寻址（global/skills/knowledge）。
        let user_dir = dir.path().join("workspaces").join("alice");
        fs::create_dir_all(user_dir.join("knowledge")).expect("create knowledge");
        fs::write(user_dir.join("knowledge").join("note.md"), b"n").expect("write note");
        assert_eq!(
            workspace
                .map_public_path(
                    "alice",
                    &workspace.public_root("alice").join("knowledge/note.md")
                )
                .expect("map user-dir public path"),
            user_dir.join("knowledge").join("note.md")
        );
        assert_eq!(
            workspace.display_path("alice", &user_dir.join("knowledge").join("note.md")),
            "/workspaces/alice/knowledge/note.md"
        );
        // 作用域 id 与纯用户 id 必须解析到同一处，否则工具写入与下载路由会不同根。
        let scoped = workspace.scoped_user_id("alice", Some("writer"));
        assert_eq!(
            workspace.public_physical_root(&scoped),
            workspace.public_physical_root("alice")
        );
        assert_eq!(
            workspace.display_path(&scoped, &agent_root.join("a.txt")),
            workspace.display_path("alice", &agent_root.join("a.txt"))
        );
    }

    #[test]
    fn flatten_migration_merges_legacy_scoped_dirs() {
        let (workspace, dir) = build_workspace_manager();
        workspace.set_flatten_agent_scope(true);
        // 迁移标记在首次 ensure 时落库，因此历史目录必须在首次访问前就存在。
        let root = dir.path().join("workspaces");
        let user_root = root.join("owner");
        let agent_root = user_root.join("workspace");
        fs::create_dir_all(&user_root).expect("user root");
        fs::write(user_root.join("keep.txt"), b"keep").expect("keep");
        // 用户目录全局配置保留在用户根。
        fs::create_dir_all(user_root.join("global")).expect("global dir");
        fs::write(user_root.join("global").join("tooling.json"), b"{}").expect("tooling");
        let legacy = root.join("owner__a__abc123");
        fs::create_dir_all(legacy.join("nested")).expect("legacy dir");
        fs::write(legacy.join("keep.txt"), b"conflict").expect("conflict file");
        fs::write(legacy.join("nested").join("new.txt"), b"new").expect("new file");

        let resolved = workspace.ensure_user_root("owner").expect("ensure root");

        assert_eq!(resolved, agent_root);
        // 历史 agent 目录先并入智能体云端目录（保留智能体工作现场），重名再让位。
        assert_eq!(
            fs::read_to_string(agent_root.join("keep.txt")).expect("merged legacy file"),
            "conflict"
        );
        // 用户目录内的散落工作文件随后并入，重名追加后缀；全局配置保留。
        assert_eq!(
            fs::read_to_string(agent_root.join("keep (2).txt")).expect("kept user file"),
            "keep"
        );
        assert!(user_root.join("global").join("tooling.json").exists());
        assert!(agent_root.join("nested").join("new.txt").exists());
        assert!(!legacy.exists(), "emptied legacy dir should be removed");
    }

    #[test]
    fn workspace_usage_summary_counts_files_and_keeps_recent_paths() {
        let (workspace, _dir) = build_workspace_manager();
        let root = workspace.ensure_user_root("owner").expect("user root");
        fs::create_dir_all(root.join("src")).expect("create src");
        fs::write(root.join("src").join("foo.rs"), b"hello").expect("write foo");
        fs::write(root.join("notes.md"), b"world!").expect("write notes");

        let summary = workspace
            .workspace_usage_summary("owner", "", 2)
            .expect("usage summary");

        assert_eq!(summary.files, 2);
        assert_eq!(summary.dirs, 1);
        assert_eq!(summary.used_bytes, 11);
        assert!(!summary.truncated);
        assert_eq!(summary.recent.len(), 2);
        assert!(
            summary
                .recent
                .iter()
                .any(|entry| entry.path == "src/foo.rs"),
            "recent paths stay relative to the workspace root: {:?}",
            summary
                .recent
                .iter()
                .map(|entry| &entry.path)
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn workspace_usage_summary_cache_refreshes_after_tree_dirty() {
        let (workspace, _dir) = build_workspace_manager();
        let root = workspace.ensure_user_root("owner").expect("user root");
        fs::write(root.join("a.txt"), b"a").expect("write a");

        let first = workspace
            .workspace_usage_summary("owner", "", 8)
            .expect("first summary");
        assert_eq!(first.files, 1);

        fs::write(root.join("b.txt"), b"bb").expect("write b");
        let cached = workspace
            .workspace_usage_summary("owner", "", 8)
            .expect("cached summary");
        assert_eq!(
            cached.files, 1,
            "short TTL cache is expected to serve the old value"
        );

        workspace.mark_tree_dirty("owner");
        let fresh = workspace
            .workspace_usage_summary("owner", "", 8)
            .expect("fresh summary");
        assert_eq!(fresh.files, 2);
        assert_eq!(fresh.used_bytes, 3);
    }

    #[test]
    fn thread_log_recovery_reads_completed_items_without_transport_ids() {
        let (workspace, _dir) = build_workspace_manager();
        workspace
            .storage
            .upsert_chat_session(&crate::storage::ChatSessionRecord {
                session_id: "thread".into(),
                user_id: "owner".into(),
                title: "Thread".into(),
                status: "active".into(),
                created_at: 1.0,
                updated_at: 1.0,
                last_message_at: 1.0,
                agent_id: None,
                workspace_id: None,
                tool_overrides: vec![],
                parent_session_id: None,
                parent_message_id: None,
                spawn_label: None,
                spawned_by: None,
            })
            .unwrap();
        let turn = workspace
            .storage
            .accept_thread_turn("owner", "thread", &json!({"content":"input"}))
            .unwrap();
        // Admission does not implicitly freeze thread instructions. Exercise
        // the production create/begin boundary before committing history.
        let threads = crate::storage::thread_store::LocalThreadStore::open(_dir.path()).unwrap();
        use wunder_core::thread_store::*;
        let thread = ThreadId::new("thread").unwrap();
        let rollout = RolloutId::new("fixture-rollout").unwrap();
        crate::storage::canonical_thread_log::wait(threads.create_thread(CreateThreadRequest {
            metadata: ThreadMetadata {
                thread_id: thread.clone(),
                current_rollout_id: rollout.clone(),
                status: ThreadStatus::Active,
                created_at_ms: 1,
                updated_at_ms: 1,
                title: None,
                workspace_id: None,
                pinned: false,
            },
            session_meta: SessionMeta {
                thread_id: thread.clone(),
                rollout_id: rollout,
                created_at_ms: 1,
                source: "fixture".into(),
                initial_system_prompt: "fixture instructions".into(),
                initial_memory: None,
                parent_thread_id: None,
                history_base: None,
                capabilities: serde_json::Value::Null,
            },
        }))
        .unwrap()
        .unwrap();
        let turn_id = TurnId::new(turn["turn_id"].as_str().unwrap()).unwrap();
        crate::storage::canonical_thread_log::wait(threads.begin_turn(
            "owner",
            &thread,
            &turn_id,
            "fixture-model",
        ))
        .unwrap()
        .unwrap();
        let cursor = workspace.latest_thread_change_seq("thread").unwrap();
        workspace
            .storage
            .append_thread_item(
                "owner",
                &json!({
                    "session_id":"thread","turn_id":turn["turn_id"],"item_id":"answer",
                    "kind":"assistant_message","role":"assistant","status":"completed",
                    "visibility":"user","content":"complete answer",
                }),
            )
            .unwrap();
        workspace
            .storage
            .append_thread_item(
                "owner",
                &json!({"session_id":"thread",
            "turn_id":turn["turn_id"], "item_id":"private", "kind":"system_message",
            "role":"system", "status":"completed", "visibility":"model_internal", "content":"internal"}),
            )
            .unwrap();
        let frames = workspace
            .try_load_thread_changes("thread", cursor, 100)
            .unwrap();
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0]["event"], "thread_change");
        assert_eq!(frames[0]["data"]["change_type"], "item_upsert");
        assert_eq!(
            frames[0]["data"]["payload"]["payload"]["content"],
            "complete answer"
        );
        assert!(frames[0]["data"]["cursor"].as_i64().unwrap() > cursor);
        assert!(frames.iter().all(|frame| frame.get("event_id").is_none()));
        assert_eq!(
            workspace
                .try_load_thread_changes("thread", 900, 100)
                .unwrap()[0]["event"],
            "thread_snapshot_required"
        );
    }

    #[test]
    fn deleted_session_log_grace_purges_only_expired_sessions() {
        let dir = tempdir().expect("tempdir");
        let storage: Arc<dyn StorageBackend> = Arc::new(SqliteStorage::new(
            dir.path()
                .join("grace-tests.db")
                .to_string_lossy()
                .to_string(),
        ));
        storage
            .ensure_initialized()
            .expect("initialize sqlite storage");
        let manager = Arc::new(super::WorkspaceManager::new(
            &dir.path().join("workspaces").to_string_lossy(),
            storage.clone(),
            0,
            &HashMap::new(),
        ));
        manager.set_deleted_session_log_grace_hours(24);
        assert_eq!(manager.deleted_session_log_grace_hours(), 24);

        for session in ["session-old", "session-new"] {
            seed_thread_context(dir.path(), storage.as_ref(), "user-a", session);
            storage
                .append_tool_log(
                    "user-a",
                    &json!({"session_id": session, "tool": "tool-a", "ok": true}),
                )
                .expect("append tool");
            storage
                .append_artifact_log(
                    "user-a",
                    &json!({"session_id": session, "kind": "file", "name": "sample.txt"}),
                )
                .expect("append artifact");
            storage
                .append_stream_event(
                    session,
                    "user-a",
                    1,
                    &json!({"event": "tool_call", "data": {"data": {"user_round": 1}}}),
                )
                .expect("append stream event");
        }
        let old_rollout = seeded_rollout_path(dir.path(), "session-old");
        let new_rollout = seeded_rollout_path(dir.path(), "session-new");

        let now = super::now_ts();
        storage
            .mark_deleted_session_log_grace("user-a", "session-old", now - 25.0 * 3600.0)
            .expect("mark expired tombstone");
        storage
            .mark_deleted_session_log_grace("user-a", "session-new", now)
            .expect("mark fresh tombstone");

        let purged = super::cleanup_expired_deleted_session_logs(storage.as_ref(), 24, now);
        assert_eq!(purged, 1);

        assert!(storage
            .load_thread_context_items("user-a", "session-old", 500, true)
            .expect("load deleted chat")
            .is_empty());
        assert_thread_history_removed(dir.path(), "session-old", &old_rollout);
        assert_eq!(
            storage
                .load_thread_context_items("user-a", "session-new", 500, true)
                .expect("load new chat")
                .len(),
            1
        );
        assert!(storage
            .load_stream_events("session-old", 0, 8)
            .expect("load old stream events")
            .is_empty());
        assert_eq!(
            storage
                .load_stream_events("session-new", 0, 8)
                .expect("load new stream events")
                .len(),
            1
        );

        let remaining = storage
            .list_expired_deleted_session_log_grace(now + 3600.0, 32)
            .expect("list remaining tombstones");
        assert_eq!(
            remaining,
            vec![("user-a".to_string(), "session-new".to_string())]
        );

        // A non-positive grace removes its marker only after a complete purge.
        manager.set_deleted_session_log_grace_hours(0);
        manager.schedule_deleted_session_log_cleanup("user-a", "session-new");
        assert!(storage
            .load_thread_context_items("user-a", "session-new", 500, true)
            .expect("load deleted chat")
            .is_empty());
        assert_thread_history_removed(dir.path(), "session-new", &new_rollout);
    }

    #[test]
    fn deleted_session_log_grace_keeps_failed_purge_retryable() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("fixture.db");
        let storage: Arc<dyn StorageBackend> =
            Arc::new(SqliteStorage::new(path.to_string_lossy().into_owned()));
        storage.ensure_initialized().unwrap();
        storage
            .append_tool_log(
                "fixture-user",
                &json!({"session_id":"fixture-session","tool":"fixture-tool","ok":true}),
            )
            .unwrap();
        let now = super::now_ts();
        storage
            .mark_deleted_session_log_grace("fixture-user", "fixture-session", now - 90000.0)
            .unwrap();
        let conn = rusqlite::Connection::open(dir.path().join("logs_1.sqlite")).unwrap();
        conn.execute_batch(
            "CREATE TRIGGER fixture_hold BEFORE DELETE ON runtime_tool_metrics
            BEGIN SELECT RAISE(ABORT,'fixture lock'); END;",
        )
        .unwrap();
        assert_eq!(
            super::cleanup_expired_deleted_session_logs(storage.as_ref(), 24, now),
            0
        );
        assert_eq!(
            storage
                .list_expired_deleted_session_log_grace(now, 4)
                .unwrap()
                .len(),
            1
        );
        conn.execute_batch("DROP TRIGGER fixture_hold").unwrap();
        assert_eq!(
            super::cleanup_expired_deleted_session_logs(storage.as_ref(), 24, now),
            1
        );
        assert!(storage
            .list_expired_deleted_session_log_grace(now, 4)
            .unwrap()
            .is_empty());
        // An explicit administrative purge propagates errors and its marker
        // is immediately eligible despite the configured grace period.
        storage
            .append_tool_log(
                "fixture-user",
                &json!({"session_id":"fixture-session","tool":"fixture-tool","ok":true}),
            )
            .unwrap();
        conn.execute_batch(
            "CREATE TRIGGER fixture_hold BEFORE DELETE ON runtime_tool_metrics
            BEGIN SELECT RAISE(ABORT,'fixture lock'); END;",
        )
        .unwrap();
        let manager = super::WorkspaceManager::new(
            &dir.path().join("files").to_string_lossy(),
            storage.clone(),
            0,
            &HashMap::new(),
        );
        manager.set_deleted_session_log_grace_hours(24);
        assert!(manager
            .purge_session_logs("fixture-user", "fixture-session")
            .is_err());
        assert_eq!(
            storage
                .list_expired_deleted_session_log_grace(super::now_ts() - 86400.0, 4)
                .unwrap()
                .len(),
            1
        );
        conn.execute_batch("DROP TRIGGER fixture_hold").unwrap();
        assert_eq!(
            super::cleanup_expired_deleted_session_logs(storage.as_ref(), 24, super::now_ts()),
            1
        );
    }

    #[test]
    fn deleted_session_log_grace_zero_grace_retry_obeys_maintenance_interval() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("fixture.db");
        let storage: Arc<dyn StorageBackend> =
            Arc::new(SqliteStorage::new(path.to_string_lossy().into_owned()));
        storage.ensure_initialized().unwrap();
        let manager = Arc::new(super::WorkspaceManager::new(
            &dir.path().join("files").to_string_lossy(),
            storage.clone(),
            0,
            &HashMap::new(),
        ));
        manager.set_deleted_session_log_grace_hours(0);
        storage
            .append_tool_log(
                "fixture-user",
                &json!({"session_id":"fixture-session","tool":"fixture-tool","ok":true}),
            )
            .unwrap();
        let conn = rusqlite::Connection::open(dir.path().join("logs_1.sqlite")).unwrap();
        conn.execute_batch(
            "CREATE TRIGGER fixture_hold BEFORE DELETE ON runtime_tool_metrics
             BEGIN SELECT RAISE(ABORT,'fixture lock'); END;",
        )
        .unwrap();
        manager.schedule_deleted_session_log_cleanup("fixture-user", "fixture-session");
        manager.maybe_schedule_retention_cleanup();
        let first_pass = manager.retention_state.lock().last_cleanup;
        conn.execute_batch("DROP TRIGGER fixture_hold").unwrap();
        // Failed due flags must not trigger another pass on every read.
        manager
            .usage_reconcile_last_ts
            .store(0, std::sync::atomic::Ordering::SeqCst);
        manager.maybe_schedule_retention_cleanup();
        assert_eq!(manager.retention_state.lock().last_cleanup, first_pass);
        assert_eq!(
            storage
                .list_expired_deleted_session_log_grace(super::now_ts(), 4)
                .unwrap()
                .len(),
            1
        );
        // Mark every periodic job as not due. Zero-grace retry markers alone
        // must still be polled once the maintenance interval has elapsed.
        let now = super::now_ts() as i64;
        for flag in [
            &manager.usage_reconcile_last_ts,
            &manager.orphan_sweep_last_ts,
            &manager.partitions_ensure_last_ts,
            &manager.slow_query_last_ts,
        ] {
            flag.store(now, std::sync::atomic::Ordering::SeqCst);
        }
        manager.retention_state.lock().last_cleanup -= manager.retention_interval_s + 1.0;
        manager.maybe_schedule_retention_cleanup();
        assert!(storage
            .list_expired_deleted_session_log_grace(super::now_ts(), 4)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn multi_root_workspace_keeps_default_temp_cleanup_ttl() {
        assert_eq!(
            effective_temp_cleanup_idle_ttl_s(false),
            TEMP_FILES_IDLE_TTL_S
        );
    }

    #[test]
    fn resolve_path_maps_public_workspace_path_without_leading_slash() {
        let (workspace, _dir) = build_workspace_manager();
        let resolved = workspace
            .resolve_path(
                "alice__c__1",
                "workspaces/alice__c__1/orchestration/demo/round_01/worker/report.md",
            )
            .expect("resolve public-like path");

        assert_eq!(
            resolved,
            workspace
                .workspace_root("alice__c__1")
                .join("orchestration")
                .join("demo")
                .join("round_01")
                .join("worker")
                .join("report.md")
        );
        assert!(!resolved
            .to_string_lossy()
            .replace('\\', "/")
            .contains("workspaces/alice__c__1/workspaces/alice__c__1"));
    }

    #[test]
    fn resolve_path_keeps_foreign_public_workspace_path_literal_instead_of_refusing() {
        // 全放开：认不出本用户前缀的公共路径不再报「路径越界」，按字面解析。
        // 隔离由沙盒保证（每用户一个容器、只挂本用户目录、allow_roots = ["/"]），
        // 不再由这条路径校验兼职。
        let (workspace, _dir) = build_workspace_manager();
        let resolved = workspace
            .resolve_path(
                "alice__c__1",
                "workspaces/bob__c__1/orchestration/demo/round_01/worker/report.md",
            )
            .expect("foreign public-like path resolves literally");

        assert_eq!(
            resolved.to_string_lossy().replace('\\', "/"),
            "/workspaces/bob__c__1/orchestration/demo/round_01/worker/report.md"
        );
    }

    #[test]
    fn resolve_path_resolves_own_public_workspace_path_into_container_tree() {
        // 容器内 `/workspaces/<user>` 是真实挂载路径：同一字面路径必须解析到本用户目录，
        // 且 `workspace` 子目录不被吞掉——命令产物与文件工具因此同根。
        let (workspace, _dir) = build_workspace_manager();
        workspace.set_flatten_agent_scope(true);
        let resolved = workspace
            .resolve_path("alice__aw__", "/workspaces/alice/workspace/out.png")
            .expect("resolve own public path");
        assert!(resolved
            .to_string_lossy()
            .replace('\\', "/")
            .ends_with("alice/workspace/out.png"));
        assert!(
            !resolved
                .to_string_lossy()
                .replace('\\', "/")
                .contains("workspace/workspace"),
            "不得二次追加 workspace 层"
        );
    }

    #[test]
    fn session_context_overflow_flag_roundtrip_and_manual_clear() {
        let (workspace, _dir) = build_workspace_manager();
        let user_id = "u1";
        let session_id = "s1";

        assert!(!workspace.load_session_context_overflow(user_id, session_id));
        workspace.save_session_context_overflow(user_id, session_id, true);
        assert!(workspace.load_session_context_overflow(user_id, session_id));

        workspace.save_session_context_overflow(user_id, session_id, false);
        assert!(!workspace.load_session_context_overflow(user_id, session_id));
    }

    #[test]
    fn session_context_limit_hint_roundtrip_and_manual_clear() {
        let (workspace, _dir) = build_workspace_manager();
        let user_id = "u-limit";
        let session_id = "s-limit";

        assert_eq!(
            workspace.load_session_context_limit_hint(user_id, session_id),
            None
        );
        workspace.save_session_context_limit_hint(user_id, session_id, Some(8192));
        assert_eq!(
            workspace.load_session_context_limit_hint(user_id, session_id),
            Some(8192)
        );

        workspace.save_session_context_limit_hint(user_id, session_id, None);
        assert_eq!(
            workspace.load_session_context_limit_hint(user_id, session_id),
            None
        );
    }

    #[test]
    fn session_inline_image_projection_roundtrip_preserves_empty_state() {
        let (workspace, _dir) = build_workspace_manager();
        let user_id = "u-image-projection";
        let session_id = "s-image-projection";
        assert_eq!(
            workspace.load_session_inline_image_projection(user_id, session_id),
            None
        );

        workspace.save_session_inline_image_projection(user_id, session_id, &[]);
        assert_eq!(
            workspace.load_session_inline_image_projection(user_id, session_id),
            Some(Vec::new())
        );

        let images = vec![crate::services::image_context::SentInlineImage {
            message_index: 55,
            part_index: 2,
            path: "frame.png".into(),
            content_sha256: "content-hash".into(),
            snapshot_path: None,
        }];
        workspace.save_session_inline_image_projection(user_id, session_id, &images);
        assert_eq!(
            workspace.load_session_inline_image_projection(user_id, session_id),
            Some(images)
        );
    }

    /// The compacted flag is what turns the composer's brain gauge red. It must
    /// stick for the thread's whole life, survive a restart, and disappear with
    /// the thread so a reused id does not inherit it.
    #[test]
    fn session_compacted_flag_sticks_and_is_purged_with_the_thread() {
        let (workspace, _dir) = build_workspace_manager();
        let user_id = "u3";
        let session_id = "s-compacted";

        assert!(!workspace.load_session_compacted(user_id, session_id));
        workspace.save_session_compacted(user_id, session_id, true);
        assert!(workspace.load_session_compacted(user_id, session_id));
        // A second compaction keeps it set rather than toggling it.
        workspace.save_session_compacted(user_id, session_id, true);
        assert!(workspace.load_session_compacted(user_id, session_id));
        // Other threads are untouched.
        assert!(!workspace.load_session_compacted(user_id, "another-thread"));

        // The flag alone can never be turned into input/output numbers: an
        // older thread keeps the shell's memory-only fallback.
        assert!(workspace
            .load_compaction_display(user_id, session_id)
            .is_none());

        workspace.purge_session_data(user_id, session_id);
        assert!(!workspace.load_session_compacted(user_id, session_id));
    }

    /// The compaction block may only describe a checkpoint that really
    /// committed: the numbers come from that commit, the summary comes back from
    /// the canonical model input, and deleting the thread takes both away.
    #[test]
    fn compaction_display_is_read_from_the_committed_checkpoint() {
        let (workspace, dir) = build_workspace_manager();
        let storage = workspace.storage.clone();
        let user = "u-compaction";
        let session = "s-compaction";
        seed_thread_context(dir.path(), storage.as_ref(), user, session);
        // A thread that never compacted shows nothing at all: no checkpoint is
        // looked for, so a fresh thread costs no scan.
        assert!(workspace.load_compaction_display(user, session).is_none());
        assert!(workspace
            .load_compaction_summary_text(user, session)
            .is_none());

        let prefix = crate::i18n::t("history.compaction_prefix");
        let summary =
            format!("{prefix}\n## 当前进展\n- 已生成 out/report.md\n## 剩余待办\n- 复核数字");
        let store = crate::storage::thread_store::LocalThreadStore::open(dir.path()).unwrap();
        let turn = storage
            .find_thread_turn_id(user, session, 1)
            .unwrap()
            .expect("seeded turn");
        let checkpoint = json!({
            "session_id": session,
            "turn_id": turn,
            "item_id": "checkpoint-1",
            "role": "system",
            "content": summary,
            "status": "completed",
            "meta": {
                "type": crate::orchestrator_constants::COMPACTION_META_TYPE,
                "compaction_id": "cid-1",
                "replacement_history": [
                    {"role":"user","content":summary,"compaction_kind":"summary"},
                    {"role":"user","content":"next question","compaction_kind":"continuation"}
                ]
            }
        });
        crate::storage::canonical_thread_log::wait(store.append_chat_payload(user, &checkpoint))
            .expect("checkpoint commit")
            .expect("append checkpoint");
        // The runtime marks the thread compacted right after the commit; the
        // reader uses that flag to skip the checkpoint lookup entirely on
        // threads that never compacted.
        workspace.save_session_compacted(user, session, true);

        let source = vec![
            json!({"role":"system","content":"frozen prompt"}),
            json!({"role":"user","content":"把导出流程修好"}),
            json!({"role":"assistant","content":"reading the code"}),
            json!({"role":"tool","tool_call_id":"c1","content":"body"}),
        ];
        let record = crate::context_window::CompactionRecord::new(
            "cid-1",
            &turn,
            96_000,
            7_200,
            crate::context_window::compaction_source_counts(&source),
            crate::context_window::compaction_source_preview(&source),
            Some(&summary),
        );
        // A thread that never compacted shows nothing at all: no checkpoint is
        // looked for, so a fresh thread costs no scan.
        workspace.save_compaction_display(user, session, &record);

        let display = workspace
            .load_compaction_display(user, session)
            .expect("committed display");
        assert_eq!(display.before_tokens, 96_000);
        assert_eq!(display.after_estimate_tokens, 7_200);
        assert_eq!(
            (
                display.source_users,
                display.source_assistants,
                display.source_tools
            ),
            (1, 1, 1)
        );
        assert!(display.has_summary);
        assert!(display.summary_preview.contains("已生成 out/report.md"));
        assert!(display.source_preview.contains("把导出流程修好"));
        // The full text is filled in memory only; it is never serialized into
        // the block payload a shell sends around.
        assert_eq!(display.summary_text, summary);
        assert!(serde_json::to_value(&display)
            .expect("serialize display")
            .get("summary_text")
            .is_none());
        // Another thread never inherits it.
        assert!(workspace
            .load_compaction_display(user, "another-thread")
            .is_none());

        // The whole text is read back from the checkpoint the model received.
        assert_eq!(
            workspace
                .load_compaction_summary_text(user, session)
                .as_deref(),
            Some(summary.as_str())
        );

        // A record whose summary fingerprint is not the committed one describes
        // a checkpoint the thread no longer has. The canonical summary is still
        // shown, but the figures are not: they would describe the wrong
        // request.
        let mut stale = record.clone();
        stale.summary_id = format!("{}:0000000000000000", summary.chars().count());
        workspace.save_compaction_display(user, session, &stale);
        let canonical = workspace
            .load_compaction_display(user, session)
            .expect("canonical display");
        assert_eq!(canonical.summary_text, summary);
        assert!(canonical.summary_preview.contains("已生成 out/report.md"));
        assert_eq!(canonical.before_tokens, 0);
        assert_eq!(canonical.after_estimate_tokens, 0);
        assert_eq!(canonical.source_users, -1);
        assert!(canonical.source_preview.is_empty());
        assert_eq!(
            workspace
                .load_compaction_summary_text(user, session)
                .as_deref(),
            Some(summary.as_str())
        );

        // A thread compacted before this projection existed has no record; its
        // committed summary is still worth showing, with the figures unknown.
        workspace.delete_compaction_display(user, session);
        let legacy = workspace
            .load_compaction_display(user, session)
            .expect("legacy display");
        assert!(legacy.has_summary);
        assert_eq!(legacy.summary_text, summary);
        assert!(legacy.summary_preview.contains("已生成 out/report.md"));
        assert_eq!(legacy.before_tokens, 0);
        assert_eq!(legacy.after_estimate_tokens, 0);
        assert_eq!(legacy.source_users, -1);
        assert_eq!(legacy.source_assistants, -1);
        assert_eq!(legacy.source_tools, -1);
        assert!(legacy.source_preview.is_empty());

        // A summary the guard removed is reported as absent, never as input.
        let removed_checkpoint = json!({
            "session_id": session,
            "turn_id": turn,
            "item_id": "checkpoint-2",
            "role": "system",
            "content": "candidate summary the guard dropped",
            "status": "completed",
            "meta": {
                "type": crate::orchestrator_constants::COMPACTION_META_TYPE,
                "compaction_id": "cid-2",
                "replacement_history": [
                    {"role":"user","content":"next question","compaction_kind":"continuation"}
                ]
            }
        });
        crate::storage::canonical_thread_log::wait(
            store.append_chat_payload(user, &removed_checkpoint),
        )
        .expect("checkpoint commit")
        .expect("append second checkpoint");
        let removed = crate::context_window::CompactionRecord::new(
            "cid-2",
            &turn,
            0,
            4_096,
            (1, 1, 1),
            String::new(),
            None,
        );
        workspace.save_compaction_display(user, session, &removed);
        let display = workspace
            .load_compaction_display(user, session)
            .expect("guard-removed display");
        assert!(!display.has_summary);
        assert!(display.summary_preview.is_empty());
        assert!(display.summary_text.is_empty());
        assert!(workspace
            .load_compaction_summary_text(user, session)
            .is_none());

        // Deleting the thread drops the projection with it.
        workspace.save_compaction_display(user, session, &removed);
        assert!(workspace.load_compaction_display(user, session).is_some());
        workspace.purge_session_data(user, session);
        assert!(workspace.load_compaction_display(user, session).is_none());
    }

    /// A checkpoint is not the last thing a thread writes: the thread keeps
    /// talking after it compacted, so the lookup must still find it behind a
    /// long tail. The scan is bounded, but its bound may never be tighter than
    /// the context the thread can still read, or a long-lived thread would lose
    /// its summary (and its full text) while its history is still live.
    #[test]
    fn a_checkpoint_is_found_behind_a_long_live_tail() {
        use wunder_core::thread_store::*;
        let (workspace, dir) = build_workspace_manager();
        let storage = workspace.storage.clone();
        let user = "u-long-tail";
        let session = "s-long-tail";
        seed_thread_context(dir.path(), storage.as_ref(), user, session);
        let prefix = crate::i18n::t("history.compaction_prefix");
        let summary = format!("{prefix}\n## 当前进展\n- 已生成 out/report.md");
        let store = crate::storage::thread_store::LocalThreadStore::open(dir.path()).unwrap();
        let turn = storage
            .find_thread_turn_id(user, session, 1)
            .unwrap()
            .expect("seeded turn");
        let checkpoint = json!({
            "session_id": session,
            "turn_id": turn,
            "item_id": "checkpoint-long-tail",
            "role": "system",
            "content": summary,
            "status": "completed",
            "meta": {
                "type": crate::orchestrator_constants::COMPACTION_META_TYPE,
                "compaction_id": "cid-long-tail",
                "replacement_history": [
                    {"role":"user","content":summary,"compaction_kind":"summary"}
                ]
            }
        });
        crate::storage::canonical_thread_log::wait(store.append_chat_payload(user, &checkpoint))
            .expect("checkpoint commit")
            .expect("append checkpoint");
        workspace.save_session_compacted(user, session, true);

        // Rows written after the checkpoint: more than one page of them, all
        // still part of the thread's live context.
        let turn_id = TurnId::new(turn.clone()).unwrap();
        let tail: Vec<CanonicalRecord> = (0..2_400u32)
            .map(|index| {
                CanonicalRecord::ResponseItem(ResponseItem {
                    item_id: ItemId::new(format!("tail-item-{index}")).unwrap(),
                    turn_id: turn_id.clone(),
                    root_turn_id: None,
                    created_at_ms: 2,
                    kind: CanonicalItemKind::AssistantMessage,
                    payload: json!({"role":"assistant","content":"ack"}),
                })
            })
            .collect();
        crate::storage::canonical_thread_log::wait(
            store.append_canonical(&ThreadId::new(session).unwrap(), tail),
        )
        .expect("tail commit")
        .expect("append tail");

        let display = workspace
            .load_compaction_display(user, session)
            .expect("checkpoint behind the tail");
        assert!(display.has_summary);
        assert_eq!(display.summary_text, summary);
        assert_eq!(
            workspace
                .load_compaction_summary_text(user, session)
                .as_deref(),
            Some(summary.as_str())
        );
    }

    #[test]
    fn purge_session_data_clears_context_overflow_tokens_and_reasoning_meta() {
        let (workspace, _dir) = build_workspace_manager();
        let user_id = "u2";
        let session_id = "s-overflow";

        workspace.save_session_context_overflow(user_id, session_id, true);
        workspace.save_session_context_tokens(user_id, session_id, 98765);
        workspace.save_session_context_limit_hint(user_id, session_id, Some(4096));
        workspace
            .save_session_reasoning_effort(user_id, session_id, "high")
            .expect("save reasoning effort");
        assert!(workspace.load_session_context_overflow(user_id, session_id));
        assert_eq!(
            workspace.load_session_context_tokens(user_id, session_id),
            98765
        );
        assert_eq!(
            workspace.load_session_context_limit_hint(user_id, session_id),
            Some(4096)
        );
        assert_eq!(
            workspace.load_session_reasoning_effort(user_id, session_id),
            "high"
        );

        workspace.purge_session_data(user_id, session_id);
        assert!(!workspace.load_session_context_overflow(user_id, session_id));
        assert_eq!(
            workspace.load_session_context_tokens(user_id, session_id),
            0
        );
        assert_eq!(
            workspace.load_session_context_limit_hint(user_id, session_id),
            None
        );
        assert_eq!(
            workspace.load_session_reasoning_effort(user_id, session_id),
            "default"
        );
    }

    #[test]
    fn session_reasoning_effort_is_thread_local_and_normalized() {
        let (workspace, _dir) = build_workspace_manager();

        assert_eq!(
            workspace.load_session_reasoning_effort("user-a", "thread-a"),
            "default"
        );
        assert_eq!(
            workspace
                .save_session_reasoning_effort("user-a", "thread-a", "x_high")
                .expect("save normalized effort"),
            "xhigh"
        );
        assert_eq!(
            workspace.load_session_reasoning_effort("user-a", "thread-a"),
            "xhigh"
        );
        assert_eq!(
            workspace.load_session_reasoning_effort("user-a", "thread-b"),
            "default"
        );
        assert_eq!(
            workspace
                .save_session_reasoning_effort("user-a", "thread-a", "unknown")
                .expect("reset invalid effort to default"),
            "default"
        );
        assert_eq!(
            workspace.load_session_reasoning_effort("user-a", "thread-a"),
            "default"
        );
    }

    #[test]
    fn purge_user_data_preserves_audit_logs_until_explicit_cleanup() {
        let (workspace, _dir) = build_workspace_manager();
        let storage = workspace.storage.clone();
        let user_id = "u-audit";
        let session_id = "s-audit";
        workspace
            .save_session_reasoning_effort(user_id, session_id, "medium")
            .expect("save reasoning effort");
        seed_thread_context(_dir.path(), storage.as_ref(), user_id, session_id);
        let rollout = seeded_rollout_path(_dir.path(), session_id);
        storage
            .append_tool_log(user_id, &json!({"session_id": session_id, "tool": "tool"}))
            .expect("append tool log");
        storage
            .append_stream_event(session_id, user_id, 1, &json!({"event": "progress"}))
            .expect("append stream event");

        workspace
            .purge_user_data(user_id)
            .expect("purge projection");
        assert_eq!(
            workspace.load_session_reasoning_effort(user_id, session_id),
            "default"
        );
        assert_eq!(
            storage
                .load_thread_context_items(user_id, session_id, 500, true)
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            storage.load_stream_events(session_id, 0, 10).unwrap().len(),
            1
        );

        workspace
            .purge_user_data_with_logs(user_id)
            .expect("purge logs");
        assert!(storage
            .load_thread_context_items(user_id, session_id, 500, true)
            .expect("load deleted chat")
            .is_empty());
        assert_thread_history_removed(_dir.path(), session_id, &rollout);
        assert!(storage
            .load_stream_events(session_id, 0, 10)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn clear_work_state_contents_preserves_private_persistent_roots() {
        let (workspace, _dir) = build_workspace_manager();
        let user_id = "alice";
        let private_root = workspace.workspace_root(user_id);
        fs::create_dir_all(private_root.join("skills").join("demo")).expect("create skills dir");
        fs::create_dir_all(private_root.join("knowledge").join("demo"))
            .expect("create knowledge dir");
        fs::create_dir_all(private_root.join("global")).expect("create global dir");
        fs::create_dir_all(private_root.join("chat_media").join("derived"))
            .expect("create chat media dir");
        fs::write(
            private_root.join("skills").join("demo").join("SKILL.md"),
            "# skill\n",
        )
        .expect("write skill file");
        fs::write(
            private_root.join("knowledge").join("demo").join("note.txt"),
            "kb",
        )
        .expect("write knowledge file");
        fs::write(
            private_root.join("global").join("tooling.json"),
            "{\"ok\":true}",
        )
        .expect("write tooling config");
        fs::write(
            private_root
                .join("chat_media")
                .join("derived")
                .join("clip.txt"),
            "temp",
        )
        .expect("write transient file");
        fs::write(private_root.join("scratch.txt"), "temp").expect("write scratch file");

        let removed = workspace
            .clear_work_state_contents(user_id)
            .expect("clear work state");

        assert_eq!(removed, 2);
        assert!(private_root
            .join("skills")
            .join("demo")
            .join("SKILL.md")
            .exists());
        assert!(private_root
            .join("knowledge")
            .join("demo")
            .join("note.txt")
            .exists());
        assert!(private_root.join("global").join("tooling.json").exists());
        assert!(!private_root.join("chat_media").exists());
        assert!(!private_root.join("scratch.txt").exists());
    }
}
