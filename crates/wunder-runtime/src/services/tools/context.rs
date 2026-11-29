use crate::config::Config;
use crate::cron::CronWakeSignal;
use crate::gateway::GatewayHub;
use crate::lsp::LspManager;
use crate::monitor::MonitorState;
use crate::orchestrator::Orchestrator;
use crate::path_utils::{
    is_within_root, normalize_existing_path, normalize_path_for_compare, normalize_target_path,
};
use crate::services::tools::command_sessions::CommandSessionBroker;
use crate::skills::SkillRegistry;
use crate::storage::StorageBackend;
use crate::user_tools::{UserToolBindings, UserToolManager, UserToolStore};
use crate::user_world::UserWorldService;
use crate::workspace::WorkspaceManager;
use anyhow::{anyhow, Result};
use serde_json::{Map, Value};
use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

type ToolEventCallback = dyn Fn(&str, Value) + Send + Sync;

#[derive(Clone)]
pub struct ToolEventEmitter {
    callback: Arc<ToolEventCallback>,
    stream: bool,
    default_fields: Arc<Map<String, Value>>,
}

impl ToolEventEmitter {
    pub fn new<F>(callback: F, stream: bool) -> Self
    where
        F: Fn(&str, Value) + Send + Sync + 'static,
    {
        Self {
            callback: Arc::new(callback),
            stream,
            default_fields: Arc::new(Map::new()),
        }
    }

    pub fn with_field(&self, key: impl Into<String>, value: Value) -> Self {
        let key = key.into();
        if key.trim().is_empty() {
            return self.clone();
        }
        let mut default_fields = self.default_fields.as_ref().clone();
        default_fields.insert(key, value);
        Self {
            callback: Arc::clone(&self.callback),
            stream: self.stream,
            default_fields: Arc::new(default_fields),
        }
    }

    pub fn emit(&self, event_type: &str, mut data: Value) {
        if !self.default_fields.is_empty() {
            if let Value::Object(ref mut map) = data {
                for (key, value) in self.default_fields.iter() {
                    map.entry(key.clone()).or_insert_with(|| value.clone());
                }
            }
        }
        (self.callback)(event_type, data);
    }

    pub fn stream_enabled(&self) -> bool {
        self.stream
    }

    pub fn default_string_field(&self, key: &str) -> Option<String> {
        self.default_fields
            .get(key)
            .and_then(Value::as_str)
            .map(ToString::to_string)
    }
}

pub struct ToolContext<'a> {
    pub user_id: &'a str,
    pub session_id: &'a str,
    pub workspace_id: &'a str,
    pub agent_id: Option<&'a str>,
    /// 本轮真正在跑的模型键（配置中的 `llm.models` 键）。子智能体派发读取它
    /// 的能力块：并发上限、是否作为默认子智能体模型。`None` 表示调用方没有
    /// 提供（如离线批处理），派发端回落到配置里的默认模型。
    pub model_name: Option<&'a str>,
    pub user_round: Option<i64>,
    pub model_round: Option<i64>,
    pub is_admin: bool,
    pub storage: Arc<dyn StorageBackend>,
    pub orchestrator: Option<Arc<Orchestrator>>,
    pub monitor: Option<Arc<MonitorState>>,
    pub workspace: Arc<WorkspaceManager>,
    pub lsp_manager: Arc<LspManager>,
    pub config: &'a Config,
    pub skills: &'a SkillRegistry,
    pub gateway: Option<Arc<GatewayHub>>,
    pub user_world: Option<Arc<UserWorldService>>,
    pub cron_wake_signal: Option<CronWakeSignal>,
    pub user_tool_manager: Option<Arc<UserToolManager>>,
    pub user_tool_bindings: Option<&'a UserToolBindings>,
    pub user_tool_store: Option<&'a UserToolStore>,
    pub request_config_overrides: Option<&'a Value>,
    pub allow_roots: Option<Arc<Vec<PathBuf>>>,
    pub read_roots: Option<Arc<Vec<PathBuf>>>,
    pub command_sessions: Option<Arc<CommandSessionBroker>>,
    pub event_emitter: Option<ToolEventEmitter>,
    pub http: &'a reqwest::Client,
}

impl<'a> ToolContext<'a> {
    pub fn with_event_emitter(&self, event_emitter: Option<ToolEventEmitter>) -> ToolContext<'a> {
        ToolContext {
            user_id: self.user_id,
            session_id: self.session_id,
            workspace_id: self.workspace_id,
            agent_id: self.agent_id,
            model_name: self.model_name,
            user_round: self.user_round,
            model_round: self.model_round,
            is_admin: self.is_admin,
            storage: Arc::clone(&self.storage),
            orchestrator: self.orchestrator.as_ref().map(Arc::clone),
            monitor: self.monitor.as_ref().map(Arc::clone),
            workspace: Arc::clone(&self.workspace),
            lsp_manager: Arc::clone(&self.lsp_manager),
            config: self.config,
            skills: self.skills,
            gateway: self.gateway.as_ref().map(Arc::clone),
            user_world: self.user_world.as_ref().map(Arc::clone),
            cron_wake_signal: self.cron_wake_signal.clone(),
            user_tool_manager: self.user_tool_manager.as_ref().map(Arc::clone),
            user_tool_bindings: self.user_tool_bindings,
            user_tool_store: self.user_tool_store,
            request_config_overrides: self.request_config_overrides,
            allow_roots: self.allow_roots.as_ref().map(Arc::clone),
            read_roots: self.read_roots.as_ref().map(Arc::clone),
            command_sessions: self.command_sessions.as_ref().map(Arc::clone),
            event_emitter,
            http: self.http,
        }
    }
}

#[derive(Clone)]
pub struct ToolRoots {
    pub allow_roots: Arc<Vec<PathBuf>>,
    pub read_roots: Arc<Vec<PathBuf>>,
}

pub(crate) fn is_allow_all_path_token(value: &str) -> bool {
    value.trim() == "*"
}

pub fn build_tool_roots(
    config: &Config,
    skills: &SkillRegistry,
    user_tool_bindings: Option<&UserToolBindings>,
    extra_roots: &[PathBuf],
) -> ToolRoots {
    let allow_roots = build_allow_roots(config);
    let mut allow_roots = allow_roots;
    allow_roots.extend(extra_roots.iter().cloned());
    let allow_roots = dedupe_roots(allow_roots);
    let mut read_roots = allow_roots.clone();
    read_roots.extend(build_skill_roots(skills, user_tool_bindings));
    read_roots.extend(extra_roots.iter().cloned());
    let read_roots = dedupe_roots(read_roots);
    ToolRoots {
        allow_roots: Arc::new(allow_roots),
        read_roots: Arc::new(read_roots),
    }
}

pub(crate) fn dedupe_roots(roots: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    let mut output = Vec::new();
    for root in roots {
        let normalized = normalize_existing_path(&root);
        let key = normalize_path_for_compare(&normalized);
        if seen.insert(key) {
            output.push(normalized);
        }
    }
    output
}

pub(crate) fn build_allow_roots(config: &Config) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let cwd = std::env::current_dir().ok();
    for raw in &config.security.allow_paths {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if is_allow_all_path_token(trimmed) {
            roots.extend(desktop_local_allow_roots());
            continue;
        }
        let path = PathBuf::from(trimmed);
        let resolved = if path.is_absolute() {
            path
        } else if let Some(base) = &cwd {
            base.join(path)
        } else {
            path
        };
        roots.push(resolved);
    }
    // Desktop local mode should be able to inspect and operate on the local filesystem
    // without being artificially constrained to the per-user workspace root.
    if is_desktop_local_mode(config) {
        roots.extend(desktop_local_allow_roots());
    }
    dedupe_roots(roots)
}

fn is_desktop_local_mode(config: &Config) -> bool {
    config.server.mode.trim().eq_ignore_ascii_case("desktop")
}

#[cfg(windows)]
fn desktop_local_allow_roots() -> Vec<PathBuf> {
    ('A'..='Z')
        .map(|drive| PathBuf::from(format!("{drive}:\\")))
        .filter(|path| path.exists())
        .collect()
}

#[cfg(not(windows))]
fn desktop_local_allow_roots() -> Vec<PathBuf> {
    vec![PathBuf::from(std::path::MAIN_SEPARATOR.to_string())]
}

fn path_is_filesystem_root(path: &Path) -> bool {
    path.parent().is_none()
}

pub(crate) fn roots_allow_any_path(roots: &[PathBuf]) -> bool {
    roots
        .iter()
        .any(|root| path_is_filesystem_root(root.as_path()))
}

pub(crate) fn unrestricted_filesystem_roots() -> Vec<PathBuf> {
    desktop_local_allow_roots()
}

pub(crate) fn collect_allow_roots(context: &ToolContext<'_>) -> Vec<PathBuf> {
    let mut roots = if let Some(roots) = context.allow_roots.as_ref() {
        roots.as_ref().clone()
    } else {
        build_allow_roots(context.config)
    };
    // Whole-machine access is the desktop's explicit full-access mode. A
    // workspace-bounded local form (命令行) must keep the boundary, otherwise the
    // configured workspace means nothing.
    if is_desktop_local_mode(context.config) {
        roots.extend(unrestricted_filesystem_roots());
    }
    // 云端形态：智能体在自己的用户目录内不受限——`workspace` 之外的
    // global/agents/skills/knowledge 同样可读写。只放开本用户目录，不放开别人的。
    // 放在末尾，相对路径仍以智能体云端目录为首选基准。
    roots.push(context.workspace.public_physical_root(context.workspace_id));
    dedupe_roots(roots)
}

pub(crate) fn collect_read_roots(context: &ToolContext<'_>) -> Vec<PathBuf> {
    let mut roots = if let Some(roots) = context.read_roots.as_ref() {
        roots.as_ref().clone()
    } else {
        collect_allow_roots(context)
    };
    if is_desktop_local_mode(context.config) {
        roots.extend(unrestricted_filesystem_roots());
    }
    roots.extend(collect_skill_roots(context));
    dedupe_roots(roots)
}

pub(crate) fn collect_skill_roots(context: &ToolContext<'_>) -> Vec<PathBuf> {
    build_skill_roots(context.skills, context.user_tool_bindings)
}

pub(crate) fn build_skill_roots(
    skills: &SkillRegistry,
    user_tool_bindings: Option<&UserToolBindings>,
) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = skills
        .list_specs()
        .into_iter()
        .map(|spec| spec.root)
        .collect();
    if let Some(bindings) = user_tool_bindings {
        for source in bindings.skill_sources.values() {
            roots.push(source.root.clone());
        }
    }
    roots
}

pub(crate) fn resolve_path_in_roots(raw_path: &str, roots: &[PathBuf]) -> Option<PathBuf> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return None;
    }
    let allow_any_path = roots_allow_any_path(roots);
    let path = PathBuf::from(trimmed);
    if path.is_absolute() {
        for root in roots {
            if is_within_root(root, &path) {
                return Some(path.clone());
            }
        }
        return None;
    }
    let relative = sanitize_relative_path(trimmed)?;
    for root in roots {
        let candidate = normalize_target_path(&root.join(&relative));
        if is_within_root(root, &candidate) {
            return Some(candidate);
        }
    }
    if allow_any_path {
        // In unrestricted mode, keep a final cwd fallback for user-provided relative paths
        // that are intentionally outside the logical workspace roots.
        let cwd = std::env::current_dir().ok()?;
        let candidate = normalize_target_path(&cwd.join(path));
        for root in roots {
            if is_within_root(root, &candidate) {
                return Some(candidate.clone());
            }
        }
    }
    None
}

pub(crate) fn resolve_tool_path(
    workspace: &WorkspaceManager,
    user_id: &str,
    raw_path: &str,
    extra_roots: &[PathBuf],
) -> Result<PathBuf> {
    if should_resolve_workspace_first(raw_path) {
        return workspace.resolve_path(user_id, raw_path);
    }
    let is_absolute = PathBuf::from(raw_path.trim()).is_absolute();
    if is_absolute {
        if let Some(resolved) = resolve_path_in_roots(raw_path, extra_roots) {
            return Ok(resolved);
        }
        // An absolute path outside every allowed root is refused. The fallback
        // below exists for logical public paths (`/workspaces/...`) and for
        // unrestricted modes; in a bounded local workspace it would silently
        // hand out the whole filesystem.
        if !roots_allow_any_path(extra_roots)
            && !extra_roots.is_empty()
            && !is_public_workspace_path(raw_path)
        {
            return Err(anyhow!(crate::i18n::prompt_t("error.path_out_of_bounds")));
        }
    }
    match workspace.resolve_path(user_id, raw_path) {
        Ok(path) => {
            if !path.exists() && should_resolve_missing_path_from_extra_roots(extra_roots, raw_path)
            {
                if let Some(resolved) = resolve_path_in_roots(raw_path, extra_roots) {
                    return Ok(resolved);
                }
            }
            Ok(path)
        }
        Err(err) => {
            if let Some(resolved) = resolve_path_in_roots(raw_path, extra_roots) {
                Ok(resolved)
            } else {
                Err(err)
            }
        }
    }
}

/// `/workspaces/<relative>` is a logical workspace id, not a host path; it is
/// mapped into the user root by `WorkspaceManager::resolve_path`.
fn is_public_workspace_path(raw_path: &str) -> bool {
    let normalized = raw_path.trim().replace('\\', "/");
    normalized.starts_with("/workspaces/") || normalized.starts_with("workspaces/")
}

fn should_resolve_workspace_first(raw_path: &str) -> bool {
    let normalized = raw_path.trim().replace('\\', "/");
    normalized.is_empty() || normalized == "." || normalized == "./"
}

/// A path the workspace cannot resolve is served from an extra root only when
/// that root already holds the file. Creating a file stays in the workspace, so
/// a new relative path never lands in an auxiliary root by accident.
fn should_resolve_missing_path_from_extra_roots(extra_roots: &[PathBuf], raw_path: &str) -> bool {
    if extra_roots.is_empty() {
        return false;
    }
    let Some(relative) = sanitize_relative_path(raw_path) else {
        return false;
    };
    extra_roots
        .iter()
        .any(|root| normalize_target_path(&root.join(&relative)).exists())
}

pub(crate) fn sanitize_relative_path(raw_path: &str) -> Option<PathBuf> {
    let normalized = raw_path.trim().replace('\\', "/");
    let stripped = normalized.strip_prefix("./").unwrap_or(&normalized);
    if stripped.is_empty() {
        return None;
    }
    let path = PathBuf::from(stripped);
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir | Component::ParentDir => {
                return None;
            }
            Component::CurDir | Component::Normal(_) => {}
        }
    }
    Some(path)
}

/// Snapshot of the state a tool call needs when it starts outside a model turn
/// (a remote L3 command is the only such caller today). It owns the borrowed
/// halves of [`ToolContext`] so the call still runs through the tool's own
/// execution and policy path instead of a second, weaker one.
pub struct DetachedToolContext {
    state: Arc<crate::state::AppState>,
    config: Config,
    skills: SkillRegistry,
    roots: ToolRoots,
    http: reqwest::Client,
}

impl DetachedToolContext {
    /// Read the config and skill snapshot once per command; nothing here blocks
    /// on the filesystem or the network.
    pub async fn load(state: &Arc<crate::state::AppState>) -> Self {
        let config = state.config_store.get().await;
        let skills = state.skills.read().await.clone();
        let roots = build_tool_roots(&config, &skills, None, &[]);
        Self {
            state: state.clone(),
            config,
            skills,
            roots,
            http: state.kernel.orchestrator.http_client(),
        }
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Bind one call to a local user, the session it belongs to (a subagent's
    /// parent thread, or the command's own id) and the workspace scope key.
    /// `is_admin` is the node owner's flag: on a local form the single user owns
    /// the engine, and a remote command only runs with their approval.
    pub fn bind<'a>(
        &'a self,
        user_id: &'a str,
        session_id: &'a str,
        scope: &'a str,
    ) -> ToolContext<'a> {
        let state = self.state.as_ref();
        ToolContext {
            user_id,
            session_id,
            workspace_id: scope,
            agent_id: None,
            model_name: None,
            user_round: None,
            model_round: None,
            is_admin: true,
            storage: state.storage.clone(),
            orchestrator: Some(state.kernel.orchestrator.clone()),
            monitor: Some(state.monitor.clone()),
            workspace: state.workspace.clone(),
            lsp_manager: state.lsp_manager.clone(),
            config: &self.config,
            skills: &self.skills,
            gateway: Some(state.control.gateway.clone()),
            user_world: Some(state.projection.user_world.clone()),
            cron_wake_signal: None,
            user_tool_manager: Some(state.user_tool_manager.clone()),
            user_tool_bindings: None,
            user_tool_store: Some(state.user_tool_manager.store()),
            request_config_overrides: None,
            allow_roots: Some(self.roots.allow_roots.clone()),
            read_roots: Some(self.roots.read_roots.clone()),
            command_sessions: Some(state.control.command_sessions.clone()),
            event_emitter: None,
            http: &self.http,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        build_allow_roots, is_allow_all_path_token, resolve_path_in_roots, roots_allow_any_path,
        ToolEventEmitter,
    };
    use crate::config::Config;
    use crate::path_utils::{normalize_existing_path, normalize_path_for_compare};
    use serde_json::json;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};
    use tempfile::tempdir;

    fn filesystem_root_for(path: &Path) -> PathBuf {
        path.ancestors()
            .last()
            .expect("filesystem root")
            .to_path_buf()
    }

    #[test]
    fn desktop_local_mode_includes_filesystem_roots() {
        let mut config = Config::default();
        config.server.mode = "desktop".to_string();

        let roots = build_allow_roots(&config);

        assert!(roots.iter().any(|root| root.parent().is_none()));
    }

    #[test]
    fn wildcard_allow_path_expands_to_filesystem_roots() {
        let mut config = Config::default();
        config.security.allow_paths = vec!["*".to_string()];

        let roots = build_allow_roots(&config);

        assert!(is_allow_all_path_token("*"));
        assert!(roots_allow_any_path(&roots));
    }

    #[test]
    fn resolve_path_in_roots_allows_absolute_path_under_filesystem_root() {
        let temp = tempdir().expect("tempdir");
        let target = temp.path().join("outside.txt");
        fs::write(&target, "ok").expect("write target");
        let roots = vec![filesystem_root_for(&target)];

        let resolved = resolve_path_in_roots(&target.to_string_lossy(), &roots).expect("resolved");

        assert_eq!(resolved, target);
    }

    #[test]
    fn resolve_path_in_roots_resolves_relative_path_against_each_root() {
        let temp = tempdir().expect("tempdir");
        let root = temp.path().join("private");
        let target = root.join("global").join("tooling.json");
        fs::create_dir_all(target.parent().expect("parent")).expect("mkdir");
        fs::write(&target, "{}").expect("write target");
        let roots = vec![root.clone()];

        let resolved = resolve_path_in_roots("global/tooling.json", &roots).expect("resolved");

        assert_eq!(
            normalize_existing_path(&resolved),
            normalize_existing_path(&target)
        );
    }

    #[test]
    fn resolve_tool_path_prefers_existing_extra_root_for_missing_workspace_path() {
        let temp = tempdir().expect("tempdir");
        let workspace_root = temp.path().join("workspace");
        let run_root = workspace_root.join("orchestration").join("orch_demo");
        let target = run_root.join("round_02").join("worker").join("report.txt");
        fs::create_dir_all(target.parent().expect("parent")).expect("mkdir");
        fs::write(&target, "ok").expect("write target");
        let db_path = temp.path().join("state.sqlite3");
        let storage = Arc::new(crate::storage::SqliteStorage::new(
            db_path.to_string_lossy().to_string(),
        ));
        let workspace = crate::workspace::WorkspaceManager::new(
            workspace_root.to_string_lossy().as_ref(),
            storage,
            0,
            &std::collections::HashMap::new(),
        );

        let resolved = super::resolve_tool_path(
            &workspace,
            "alice",
            "round_02/worker/report.txt",
            &[run_root],
        )
        .expect("resolved");

        assert_eq!(
            normalize_existing_path(&resolved),
            normalize_existing_path(&target)
        );
    }

    #[test]
    fn resolve_tool_path_keeps_dot_in_current_workspace_with_unrestricted_root() {
        let temp = tempdir().expect("tempdir");
        let workspace_root = temp.path().join("workspace");
        let current_root = workspace_root.join("alice__c__1");
        let outside_root = temp.path().join("outside");
        fs::create_dir_all(&current_root).expect("mkdir workspace");
        fs::create_dir_all(&outside_root).expect("mkdir outside");
        let storage = Arc::new(crate::storage::SqliteStorage::new(
            temp.path()
                .join("state.sqlite3")
                .to_string_lossy()
                .to_string(),
        ));
        let mut container_roots = std::collections::HashMap::new();
        container_roots.insert(1, current_root.to_string_lossy().to_string());
        let workspace = crate::workspace::WorkspaceManager::new(
            workspace_root.to_string_lossy().as_ref(),
            storage,
            0,
            &container_roots,
        );

        let resolved = super::resolve_tool_path(
            &workspace,
            "alice__c__1",
            ".",
            &[outside_root, filesystem_root_for(&current_root)],
        )
        .expect("resolved");

        assert_eq!(
            normalize_existing_path(&resolved),
            normalize_existing_path(&current_root)
        );
    }

    #[test]
    fn resolve_tool_path_treats_empty_path_as_current_workspace_root() {
        let temp = tempdir().expect("tempdir");
        let workspace_root = temp.path().join("workspace");
        let current_root = workspace_root.join("alice__c__1");
        fs::create_dir_all(&current_root).expect("mkdir workspace");
        let storage = Arc::new(crate::storage::SqliteStorage::new(
            temp.path()
                .join("state.sqlite3")
                .to_string_lossy()
                .to_string(),
        ));
        let workspace = crate::workspace::WorkspaceManager::new(
            workspace_root.to_string_lossy().as_ref(),
            storage,
            0,
            &std::collections::HashMap::new(),
        );

        let resolved =
            super::resolve_tool_path(&workspace, "alice__c__1", "", &[]).expect("resolved");

        assert_eq!(
            normalize_existing_path(&resolved),
            normalize_existing_path(&current_root)
        );
    }

    #[test]
    fn resolve_tool_path_keeps_regular_missing_workspace_path_in_workspace() {
        let temp = tempdir().expect("tempdir");
        let workspace_root = temp.path().join("workspace");
        let extra_root = temp.path().join("extra");
        fs::create_dir_all(&extra_root).expect("mkdir extra");
        let storage = Arc::new(crate::storage::SqliteStorage::new(
            temp.path()
                .join("state.sqlite3")
                .to_string_lossy()
                .to_string(),
        ));
        let workspace = crate::workspace::WorkspaceManager::new(
            workspace_root.to_string_lossy().as_ref(),
            storage,
            0,
            &std::collections::HashMap::new(),
        );

        let resolved =
            super::resolve_tool_path(&workspace, "alice", "notes/new.txt", &[extra_root])
                .expect("resolved");

        assert_eq!(
            normalize_path_for_compare(&resolved),
            normalize_path_for_compare(&workspace_root.join("alice").join("notes").join("new.txt"))
        );
    }

    #[test]
    fn tool_event_emitter_merges_default_fields_into_object_payload() {
        let captured = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&captured);
        let emitter = ToolEventEmitter::new(
            move |event_type, data| {
                sink.lock()
                    .expect("capture lock")
                    .push((event_type.to_string(), data));
            },
            true,
        )
        .with_field("tool_call_id", json!("call_demo"));

        emitter.emit(
            "tool_output_delta",
            json!({ "tool": "execute_command", "delta": "ok" }),
        );

        let entries = captured.lock().expect("capture lock");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].0, "tool_output_delta");
        assert_eq!(entries[0].1["tool_call_id"], "call_demo");
    }

    #[test]
    fn tool_event_emitter_keeps_explicit_payload_fields() {
        let captured = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&captured);
        let emitter = ToolEventEmitter::new(
            move |event_type, data| {
                sink.lock()
                    .expect("capture lock")
                    .push((event_type.to_string(), data));
            },
            true,
        )
        .with_field("tool_call_id", json!("call_default"));

        emitter.emit(
            "tool_output_delta",
            json!({ "tool": "execute_command", "tool_call_id": "call_explicit" }),
        );

        let entries = captured.lock().expect("capture lock");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].1["tool_call_id"], "call_explicit");
    }

    #[test]
    fn tool_event_emitter_reads_default_string_field() {
        let emitter = ToolEventEmitter::new(|_, _| {}, true)
            .with_field("tool_call_id", json!("call_default"));
        assert_eq!(
            emitter.default_string_field("tool_call_id").as_deref(),
            Some("call_default")
        );
        assert!(emitter.default_string_field("missing").is_none());
    }
}
