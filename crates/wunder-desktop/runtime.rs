use crate::args::DesktopArgs;
use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use tracing::{info, warn};
use wunder_server::admin_skills;
use wunder_server::config::{merge_config_value, Config};
use wunder_server::config_store::ConfigStore;
use wunder_server::desktop_lan::{self, DesktopLanMeshSettings};
use wunder_server::repo_assets;
use wunder_server::state::{AppState, AppStateInitOptions};
use wunder_server::storage::{
    normalize_workspace_container_id, UserTokenRecord, MAX_SANDBOX_CONTAINER_ID,
    USER_PRIVATE_CONTAINER_ID,
};
use wunder_server::user_store::UserStore;

pub const DESKTOP_DEFAULT_USER_ID: &str = "local_user";
const BUILTIN_SKILLS_ROOT_ENV: &str = "WUNDER_BUILTIN_SKILLS_ROOT";
const ADMIN_CUSTOM_SKILLS_ROOT_ENV: &str = "WUNDER_ADMIN_CUSTOM_SKILLS_ROOT";
const DESKTOP_APPROVAL_MODE_MIGRATION_VERSION: &str = "full_auto_v2";
const DESKTOP_WORKSPACE_IDENTITY_MIGRATION_VERSION: &str = "path_identity_v1";
/// Orphan threads (rows with no workspace) were re-bound by walking the whole
/// session table on every launch. The walk is a one-time repair, so it now
/// carries a marker: repeated full-table scans turned startup time into a
/// function of how much history the user had accumulated.
const DESKTOP_ORPHAN_WORKSPACE_MIGRATION_VERSION: &str = "orphan_binding_v1";
/// Name of the workspace created on first run; migrated legacy threads land
/// here. Mirrored by the workspace façade's docs, never user-configurable.
const DEFAULT_WORKSPACE_NAME: &str = "默认工作区";

#[derive(Clone)]
pub struct DesktopRuntime {
    pub state: Arc<AppState>,
    pub app_dir: PathBuf,
    pub wunder_home: PathBuf,
    pub temp_root: PathBuf,
    pub settings_path: PathBuf,
    pub workspace_root: PathBuf,
    pub frontend_root: Option<PathBuf>,
    pub repo_root: PathBuf,
    pub user_id: String,
    pub desktop_token: String,
    pub lan_mesh: DesktopLanMeshSettings,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DesktopSettings {
    pub workspace_root: String,
    pub desktop_token: String,
    /// Update source chosen on the settings page: `github` (default, no login
    /// needed) or `cloud` (signed-in server). Empty values from older settings
    /// files read as the default `github`.
    #[serde(default)]
    pub update_source: String,
    #[serde(default)]
    pub python_path: String,
    #[serde(default)]
    pub pip_path: String,
    #[serde(default)]
    pub git_path: String,
    #[serde(default)]
    pub rg_path: String,
    /// User-picked ffmpeg executable. Empty resolves the embedded supplement
    /// first and PATH second; a configured path wins over both.
    #[serde(default)]
    pub ffmpeg_path: String,
    /// User-picked browser executable for the browser tool bridge. Empty keeps
    /// the bundled `opt/browser` discovery, then falls back to system Edge/Chrome.
    #[serde(default)]
    pub browser_path: String,
    /// User-picked Node used by the write-receipt syntax check for `.js`/`.ts`.
    /// Empty lets the engine probe PATH (which already carries the supplement's
    /// Playwright driver node) and the supplement itself.
    #[serde(default)]
    pub node_path: String,
    /// User-picked POSIX shell used by the write-receipt syntax check for
    /// `.sh`. On Windows this is the user's Git for Windows / MSYS2 bash, since
    /// the supplement's MinGit ships no Git Bash and the command shell there is
    /// PowerShell. Empty lets the engine probe its own candidate list.
    #[serde(default)]
    pub bash_path: String,
    /// User-picked shell executable (`pwsh.exe` / `powershell.exe`). Empty
    /// keeps the supplement host probe. A `cmd.exe` pick is deliberately not
    /// honoured here: the command tool passes PowerShell-only switches, so
    /// cmd selection goes through `shell_mode` instead.
    #[serde(default)]
    pub shell_path: String,
    /// Preferred command shell. "auto" (or empty) uses the platform default
    /// shell (PowerShell/cmd on Windows, bash on Unix); on Windows "cmd" or
    /// "powershell" force that shell. The supplement no longer ships Git Bash,
    /// so a "bash" preference falls back to the platform default.
    #[serde(default)]
    pub shell_mode: String,
    #[serde(default = "default_python_runtime_mode")]
    pub python_runtime_mode: String,
    #[serde(default)]
    pub container_roots: HashMap<i32, String>,
    #[serde(default)]
    pub container_cloud_workspaces: HashMap<i32, String>,
    #[serde(default)]
    pub language: String,
    /// UI accent palette: "terracotta" (the 云端版 default; stored legacy names
    /// like "light" render as it), "forest" (mint green), "mountain" (light
    /// grey), "deep-sea", "minimal" or "tech-blue". deep-sea is the only dark
    /// palette and mountain the only light-grey neutral base. The settings
    /// card offers terracotta, forest, mountain and deep-sea.
    #[serde(default = "default_theme")]
    pub theme: String,
    /// Composer send key: "enter" (default), "ctrl_enter" or "none" (button only).
    #[serde(default = "default_send_key")]
    pub send_key: String,
    /// Chat content font size in px (12..=20, default 14); the UI renders
    /// font tokens scaled by font_size / 14.
    #[serde(default = "default_font_size")]
    pub font_size: i32,
    #[serde(default)]
    pub lan_mesh: DesktopLanMeshSettings,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub last_open_session: String,
    pub updated_at: f64,
}

/// 运行时工具路径的表单值。设置页一次保存全部路径，字段与
/// [`DesktopSettings`] 同名，空串表示「自动探测」。
#[derive(Clone, Debug, Default)]
pub struct RuntimeToolPaths {
    pub python: String,
    pub git: String,
    pub rg: String,
    pub ffmpeg: String,
    pub browser: String,
    /// `.js`/`.ts` 语法校验用的 node。
    pub node: String,
    /// `.sh` 语法校验用的 bash。
    pub bash: String,
    /// 命令工具的 shell（Windows 为 PowerShell，Unix 为 bash）。
    pub shell: String,
}

impl Default for DesktopSettings {
    fn default() -> Self {
        Self {
            workspace_root: String::new(),
            desktop_token: uuid::Uuid::new_v4().simple().to_string(),
            update_source: String::new(),
            python_path: String::new(),
            pip_path: String::new(),
            git_path: String::new(),
            rg_path: String::new(),
            ffmpeg_path: String::new(),
            browser_path: String::new(),
            node_path: String::new(),
            bash_path: String::new(),
            shell_path: String::new(),
            shell_mode: String::new(),
            python_runtime_mode: default_python_runtime_mode(),
            container_roots: HashMap::new(),
            container_cloud_workspaces: HashMap::new(),
            language: String::new(),
            theme: default_theme(),
            send_key: default_send_key(),
            font_size: default_font_size(),
            lan_mesh: DesktopLanMeshSettings::default(),
            last_open_session: String::new(),
            updated_at: now_ts(),
        }
    }
}

impl DesktopRuntime {
    pub async fn init(args: &DesktopArgs) -> Result<Self> {
        wunder_server::local_bootstrap::install_local_home_env();
        let startup_enabled = startup_timing_enabled();
        let startup_boot = Instant::now();
        log_startup_point(
            startup_enabled,
            "bridge-runtime",
            "runtime_init_begin",
            startup_boot,
        );

        let mut step_start = Instant::now();
        let app_dir = resolve_app_dir()?;
        let wunder_home = resolve_wunder_home_dir();
        let repo_root = resolve_repo_root(&app_dir, &wunder_home);
        fs::create_dir_all(&wunder_home)?;
        // Shared configuration, settings and the database always live below
        // WUNDER_HOME. `--temp-root` only selects ephemeral process files.
        let temp_root = resolve_temp_root(args.temp_root.as_deref(), &wunder_home)?;
        let state_root = wunder_home.clone();
        let user_id = normalize_user_id(args.user.as_deref());
        log_startup_segment(
            startup_enabled,
            "bridge-runtime",
            "resolve_paths_and_user",
            step_start,
            startup_boot,
        );

        step_start = Instant::now();
        let release_report =
            wunder_server::local_assets::release_embedded_local_assets_with_report(&state_root)
                .context("release embedded local assets failed")?;
        // Untouched system assets follow this binary; user edits stay untouched
        // and the new bytes land in temp/asset-conflicts/ for comparison.
        let config_merge = wunder_server::local_bootstrap::merge_missing_config_keys(&state_root)
            .context("merge default config keys failed")?;
        if config_merge.changed || release_report.conflict_count() > 0 {
            eprintln!(
                "local assets: updated={} conflicts={} config_keys_added={}",
                release_report.count(wunder_server::local_bootstrap::ReleaseAction::Updated),
                release_report.conflict_count(),
                config_merge.inserted_keys.len()
            );
        }
        ensure_runtime_dirs(&state_root, &temp_root)?;
        log_startup_segment(
            startup_enabled,
            "bridge-runtime",
            "ensure_runtime_dirs",
            step_start,
            startup_boot,
        );

        let settings_path = state_root.join("config/desktop.settings.json");
        step_start = Instant::now();
        let mut settings = load_desktop_settings(&settings_path)?;
        // 归一化之前留一份：多数启动什么都没变，只要内容一致就不写盘。
        let settings_before_normalize = settings.clone();
        log_startup_segment(
            startup_enabled,
            "bridge-runtime",
            "load_desktop_settings",
            step_start,
            startup_boot,
        );

        step_start = Instant::now();
        let workspace_root = resolve_workspace_root(
            args.workspace.as_deref(),
            &settings.workspace_root,
            &wunder_home,
        )?;
        fs::create_dir_all(&workspace_root).with_context(|| {
            format!(
                "create workspace root failed: {}",
                workspace_root.to_string_lossy()
            )
        })?;
        log_startup_segment(
            startup_enabled,
            "bridge-runtime",
            "prepare_workspace",
            step_start,
            startup_boot,
        );

        step_start = Instant::now();
        // 语言未选定（首次启动或从未在设置页选过）时跟随系统：中文环境用
        // zh-CN，其余一律 en-US。显式选择过的值原样保留，后续启动不再改写。
        if settings.language.trim().is_empty() {
            settings.language = default_language_for_system().to_string();
        }
        if settings.desktop_token.trim().is_empty() {
            settings.desktop_token = uuid::Uuid::new_v4().simple().to_string();
        }
        settings.workspace_root = workspace_root.to_string_lossy().to_string();
        settings.container_roots = normalize_desktop_container_roots(
            &settings.container_roots,
            &workspace_root,
            &app_dir,
            &user_id,
        );
        settings.container_cloud_workspaces =
            normalize_desktop_container_cloud_workspaces(&settings.container_cloud_workspaces);
        settings
            .container_cloud_workspaces
            .retain(|container_id, _| settings.container_roots.contains_key(container_id));
        fs::create_dir_all(&workspace_root).with_context(|| {
            format!(
                "create desktop workspace root failed: {}",
                workspace_root.display()
            )
        })?;
        ensure_container_root_dirs(&settings.container_roots)?;
        settings.lan_mesh = settings.lan_mesh.clone().normalized();
        if settings.lan_mesh.peer_id.trim().is_empty() {
            settings.lan_mesh.peer_id = build_default_lan_peer_id(&user_id);
        }
        if settings.lan_mesh.display_name.trim().is_empty() {
            settings.lan_mesh.display_name = user_id.clone();
        }
        let mut active_lan = settings.lan_mesh.clone();
        if args.native_runtime {
            // Native desktop has no network control listener or bridge.
            active_lan.enabled = false;
        }
        desktop_lan::manager().apply_settings(active_lan).await;
        settings.updated_at = now_ts();
        if !args.background_runtime
            && desktop_settings_need_save(&settings_path, &settings_before_normalize, &settings)
        {
            // The UI process owns desktop.settings.json. A headless tick must
            // not rewrite it while the user is editing settings.
            save_desktop_settings(&settings_path, &settings)?;
        }
        log_startup_segment(
            startup_enabled,
            "bridge-runtime",
            "normalize_settings_and_save",
            step_start,
            startup_boot,
        );

        step_start = Instant::now();
        let config_path = prepare_runtime_config_path(&repo_root, &state_root, &app_dir)?;
        let i18n_path = state_root.join("config/i18n.messages.json");
        let skill_runner = state_root.join("scripts/skill_runner.py");
        let user_tools_root = state_root.join("user_tools");
        let admin_custom_skills_root = state_root.join("admin_skills");
        let vector_root = state_root.join("vector_knowledge");
        let companions_root = state_root.join("config/data/companions/global");
        log_startup_segment(
            startup_enabled,
            "bridge-runtime",
            "prepare_config_paths",
            step_start,
            startup_boot,
        );

        step_start = Instant::now();
        set_env_path("WUNDER_CONFIG_PATH", &config_path);
        set_env_path_if_exists("WUNDER_I18N_MESSAGES_PATH", &i18n_path);
        set_env_prompts_root_if_unset(&state_root);
        set_env_path_if_exists("WUNDER_SKILL_RUNNER_PATH", &skill_runner);
        set_env_path("WUNDER_USER_TOOLS_ROOT", &user_tools_root);
        set_env_path(ADMIN_CUSTOM_SKILLS_ROOT_ENV, &admin_custom_skills_root);
        set_env_path("WUNDER_VECTOR_KNOWLEDGE_ROOT", &vector_root);
        set_env_path("WUNDER_COMPANIONS_ROOT", &companions_root);
        set_env_path("WUNDER_DESKTOP_SETTINGS_PATH", &settings_path);
        set_env_path("WUNDER_DESKTOP_APP_DIR", &app_dir);
        set_env_path("WUNDER_HOME", &wunder_home);
        // All ephemeral artifacts (desktop/browser screenshots, temp-dir
        // downloads and channel exports) share the desktop runtime root.
        // Without this export the runtime helpers fall back to the process
        // directory, which puts screenshots beside the executable under
        // `config/data/temp_dir` instead of the user's `.wunder` directory.
        set_env_path("WUNDER_TEMP_DIR_ROOT", &temp_root);
        refresh_runtime_tool_env(&settings, &app_dir);
        set_env_path("WUNDER_DESKTOP_DEFAULT_WORKSPACE_ROOT", &workspace_root);
        set_env_path(BUILTIN_SKILLS_ROOT_ENV, &state_root.join("skills"));
        std::env::set_var("WUNDER_DESKTOP_USER_ID", user_id.clone());
        std::env::set_var("WUNDER_WORKSPACE_SINGLE_ROOT", "1");
        log_startup_segment(
            startup_enabled,
            "bridge-runtime",
            "apply_environment",
            step_start,
            startup_boot,
        );

        let desktop_token = settings.desktop_token.clone();

        step_start = Instant::now();
        let config_store = ConfigStore::new(config_path);
        if !args.background_runtime {
            let workspace_for_update = workspace_root.clone();
            let state_root_for_update = state_root.clone();
            let repo_root_for_update = repo_root.clone();
            let token_for_update = desktop_token.clone();
            let container_roots_for_update = settings.container_roots.clone();
            let language_for_update = settings.language.clone();
            let _config = config_store
                .update(move |config| {
                    apply_desktop_defaults(
                        config,
                        &workspace_for_update,
                        &state_root_for_update,
                        &repo_root_for_update,
                        DesktopDefaultsInput {
                            desktop_token: &token_for_update,
                            container_roots: &container_roots_for_update,
                            language: &language_for_update,
                        },
                    );
                    // Queue and channel switches are shared by 桌面版 and 命令行. The
                    // native facade starts its dispatcher below; it must not
                    // rewrite the shared YAML according to this process only.
                })
                .await
                .context("apply desktop runtime config failed")?;
        }
        let config = if args.background_runtime {
            // Read-only: the UI process owns config normalization and writes.
            config_store.get().await
        } else {
            admin_skills::normalize_server_admin_skill_layout(&config_store).await
        };
        log_startup_segment(
            startup_enabled,
            "bridge-runtime",
            "config_store_update",
            step_start,
            startup_boot,
        );

        step_start = Instant::now();
        let mut init_options =
            AppStateInitOptions::desktop_default().with_start_thread_runtime(false);
        if args.background_runtime {
            // The Android :background tick owns the due-job drain; a second
            // scheduler loop in that process would race it for the same lease.
            init_options = init_options.with_start_cron(false);
        }
        let mut state =
            AppState::new_with_options(config_store.clone(), config.clone(), init_options)
                .context("initialize desktop state failed")?;
        // Recover stale SQLite tasks before the native queue dispatcher starts.
        state.runtime_capabilities.thread_runtime_active =
            args.native_runtime && !args.background_runtime;
        let state = Arc::new(state);
        log_startup_segment(
            startup_enabled,
            "bridge-runtime",
            "app_state_init",
            step_start,
            startup_boot,
        );

        if config.lsp.enabled {
            step_start = Instant::now();
            state.lsp_manager.sync_with_config(&config).await;
            log_startup_segment(
                startup_enabled,
                "bridge-runtime",
                "lsp_sync_with_config",
                step_start,
                startup_boot,
            );
        }
        step_start = Instant::now();
        {
            let _identity_lock = wunder_server::process_file_lock::ProcessFileLock::acquire(
                &wunder_home.join("config/local-identity.lock"),
                std::time::Duration::from_secs(8),
            )
            .await?;
            ensure_desktop_identity(state.as_ref(), &user_id, &desktop_token)?;
        }
        log_startup_segment(
            startup_enabled,
            "bridge-runtime",
            "ensure_desktop_identity",
            step_start,
            startup_boot,
        );

        step_start = Instant::now();
        if state.runtime_capabilities.thread_runtime_active {
            // Runtime state is shared with other local instances. Never clear
            // another process' locks or tasks during startup; durable leases
            // expire and are reclaimed by the owning runtime path.
            state.kernel.thread_runtime.clone().start();
        }
        log_startup_segment(
            startup_enabled,
            "bridge-runtime",
            "desktop_runtime_recovery",
            step_start,
            startup_boot,
        );

        step_start = Instant::now();
        // 桌面控制是桌面版的默认能力；旧版默认画像没有它，已有默认智能体
        // 需要一次性补回（marker 保证只补一次）。
        #[cfg(all(feature = "desktop-control", any(windows, target_os = "linux")))]
        wunder_server::default_tool_profile::migrate_local_default_agent_desktop_control(
            &state.user_store,
            &user_id,
        )?;
        migrate_desktop_local_agent_approval_modes(state.as_ref(), &user_id)?;
        log_startup_segment(
            startup_enabled,
            "bridge-runtime",
            "migrate_desktop_agent_approval_modes",
            step_start,
            startup_boot,
        );

        step_start = Instant::now();
        let legacy_user_root = state
            .workspace
            .ensure_user_root(&user_id)
            .unwrap_or_else(|_| workspace_root.join(sanitize_workspace_scope(&user_id)));
        migrate_local_workspaces(state.as_ref(), &user_id, &legacy_user_root)?;
        migrate_workspace_path_identity(state.as_ref(), &user_id)?;
        log_startup_segment(
            startup_enabled,
            "bridge-runtime",
            "migrate_local_workspaces",
            step_start,
            startup_boot,
        );

        step_start = Instant::now();
        let lan_mesh = settings.lan_mesh.clone();
        let frontend_root =
            resolve_frontend_root(args.frontend_root.as_deref(), &repo_root, &app_dir);
        log_startup_segment(
            startup_enabled,
            "bridge-runtime",
            "resolve_remote_and_frontend",
            step_start,
            startup_boot,
        );

        log_startup_point(
            startup_enabled,
            "bridge-runtime",
            "runtime_init_done",
            startup_boot,
        );

        Ok(Self {
            state,
            app_dir,
            wunder_home,
            temp_root,
            settings_path,
            workspace_root,
            frontend_root,
            repo_root,
            user_id,
            desktop_token,
            lan_mesh,
        })
    }
}

fn resolve_app_dir() -> Result<PathBuf> {
    let exe = std::env::current_exe().context("resolve current exe path failed")?;
    exe.parent()
        .map(PathBuf::from)
        .ok_or_else(|| anyhow!("resolve app dir failed from exe path"))
}

/// Asset root for the local form. A source checkout or a portable resources
/// folder wins so development and hand-assembled layouts keep live files; an
/// installed desktop falls back to WUNDER_HOME, where the embedded assets are
/// projected.
fn resolve_repo_root(app_dir: &Path, wunder_home: &Path) -> PathBuf {
    if let Some(repo_root) = repo_assets::resolve_local_form_repo_root(app_dir, None) {
        return repo_root;
    }
    if let Some(repo_root) =
        repo_assets::resolve_local_form_repo_root(Path::new(env!("CARGO_MANIFEST_DIR")), None)
    {
        return repo_root;
    }
    wunder_home.to_path_buf()
}

fn resolve_temp_root(temp_root: Option<&Path>, wunder_home: &Path) -> Result<PathBuf> {
    match temp_root {
        Some(path) if path.is_absolute() => Ok(path.to_path_buf()),
        Some(path) => Ok(wunder_home.join(path)),
        None => std::env::var_os("WUNDER_DESKTOP_TEMP_ROOT")
            .map(PathBuf::from)
            .map(|path| {
                if path.is_absolute() {
                    path
                } else {
                    wunder_home.join(path)
                }
            })
            .map(Ok)
            // Ephemeral artifacts (browser frames, desktop screenshots,
            // temp-dir downloads) belong under `<WUNDER_HOME>/temp`, the same
            // layout the CLI uses. Falling back to WUNDER_HOME itself grew
            // `desktop_control/` and `temp_dir/` next to durable state.
            .unwrap_or_else(|| Ok(wunder_home.join("temp"))),
    }
}

fn resolve_workspace_root(
    arg_workspace: Option<&Path>,
    settings_workspace: &str,
    wunder_home: &Path,
) -> Result<PathBuf> {
    if let Some(path) = arg_workspace {
        return Ok(if path.is_absolute() {
            path.to_path_buf()
        } else {
            wunder_home.join(path)
        });
    }

    let raw = settings_workspace.trim();
    if raw.is_empty() {
        if let Some(path) = std::env::var_os("WUNDER_DESKTOP_WORKSPACE_ROOT").map(PathBuf::from) {
            let path = if path.is_absolute() {
                path
            } else {
                wunder_home.join(path)
            };
            if !is_transient_build_workspace_root(&path) {
                return Ok(path);
            }
        }
        return Ok(wunder_home.join("workspace"));
    }

    let path = PathBuf::from(raw);
    // Older packaged desktop builds persisted the server seed as a relative
    // `./config/data/workspaces` path. Treat that value as stale state instead
    // of resolving it against the executable directory. Explicit absolute
    // paths and other user-selected relative paths remain supported.
    if is_legacy_desktop_workspace_seed(raw) {
        return Ok(wunder_home.join("workspace"));
    }
    if path.is_absolute() {
        if is_transient_build_workspace_root(&path) {
            return Ok(wunder_home.join("workspace"));
        }
        Ok(path)
    } else if raw.eq_ignore_ascii_case("WUNDER_WORK")
        || raw.eq_ignore_ascii_case("WUNDER_TEMPD")
        || raw.eq_ignore_ascii_case("workspace")
    {
        Ok(wunder_home.join("workspace"))
    } else {
        Ok(wunder_home.join(path))
    }
}

/// Build and smoke-test workspaces are created below a repository's `target`
/// directory. They must never become the persisted desktop workspace after a
/// test process exits; doing so makes the next桌面版 launch point tools at a stale
/// checkout path instead of the user's `.wunder` home.
fn is_transient_build_workspace_root(path: &Path) -> bool {
    let mut saw_target = false;
    for ancestor in path.ancestors() {
        let Some(name) = ancestor.file_name().and_then(|value| value.to_str()) else {
            continue;
        };
        if name.eq_ignore_ascii_case("target") {
            saw_target = true;
            continue;
        }
        if saw_target && ancestor.join(".git").exists() {
            return true;
        }
    }
    false
}

fn is_legacy_desktop_workspace_seed(raw: &str) -> bool {
    let normalized = raw.trim().replace('\\', "/").to_ascii_lowercase();
    // Desktop settings are JSON rather than YAML, so a historical setting
    // can contain the template literally instead of the expanded fallback.
    // That value means the same server seed when no override was supplied.
    if normalized == "${wunder_workspace_root:-./config/data/workspaces}" {
        return true;
    }
    let normalized = normalized.strip_prefix("./").unwrap_or(&normalized);
    matches!(
        normalized,
        "config/data/workspaces"
            | "config/data/workspaces/"
            | "config/data/workspaces/local_user"
            | "config/data/workspaces/local_user/"
            | "config/data/workspaces/local_user/workspace"
            | "config/data/workspaces/local_user/workspace/"
    )
}

fn resolve_wunder_home_dir() -> PathBuf {
    wunder_server::local_bootstrap::resolve_home_from_env_or_user()
}

/// 界面/运行时语言的系统默认值。
///
/// 只有中文环境（`zh*`）落到 `zh-CN`，其余一律 `en-US`：产品默认文案是中文，
/// 但面向非中文系统时英文才是可用界面。读取顺序与常规本地化一致：
/// `LC_ALL` → `LC_MESSAGES` → `LANG` → 系统 locale 探测（安卓/Windows）。
fn default_language_for_system() -> &'static str {
    for key in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(value) = std::env::var(key) {
            if let Some(language) = language_from_locale(&value) {
                return language;
            }
        }
    }
    sys_locale::get_locale()
        .as_deref()
        .and_then(language_from_locale)
        .unwrap_or("en-US")
}

/// `zh_CN.UTF-8` / `zh-Hans-CN` / `en_US` 这类 locale 串 → 受支持语言。
/// 空串、`C`、`POSIX` 返回 `None`（继续看下一个来源）。
fn language_from_locale(raw: &str) -> Option<&'static str> {
    let value = raw.trim();
    // `LANGUAGE=zh_CN:en_US` 是冒号分隔的优先级列表；`en_US.UTF-8@euro` 带修饰。
    let first = value.split(':').next().unwrap_or("").trim();
    let code = first.split(['.', '@']).next().unwrap_or("").trim();
    let primary = code.split(['_', '-']).next().unwrap_or("").trim();
    if primary.is_empty()
        || primary.eq_ignore_ascii_case("c")
        || primary.eq_ignore_ascii_case("posix")
    {
        return None;
    }
    if primary.eq_ignore_ascii_case("zh") {
        return Some("zh-CN");
    }
    Some("en-US")
}

fn resolve_frontend_root(
    arg_frontend_root: Option<&Path>,
    repo_root: &Path,
    app_dir: &Path,
) -> Option<PathBuf> {
    if let Some(path) = arg_frontend_root {
        let resolved = if path.is_absolute() {
            path.to_path_buf()
        } else {
            app_dir.join(path)
        };
        if resolved.exists() {
            return Some(resolved);
        }
        return None;
    }

    let mut candidates = vec![
        repo_root.join("frontend/dist"),
        repo_root.join("frontend-dist"),
        app_dir.join("frontend/dist"),
        app_dir.join("frontend-dist"),
        app_dir.join("resources/frontend/dist"),
        app_dir.join("resources/frontend-dist"),
    ];
    if let Some(parent) = app_dir.parent() {
        candidates.push(parent.join("Resources/frontend/dist"));
        candidates.push(parent.join("Resources/frontend-dist"));
    }
    candidates.into_iter().find(|candidate| candidate.exists())
}

fn ensure_runtime_dirs(state_root: &Path, temp_root: &Path) -> Result<()> {
    for dir in [
        state_root.to_path_buf(),
        state_root.join("config"),
        state_root.join("logs"),
        state_root.join("user_tools"),
        state_root.join("admin_skills"),
        state_root.join("vector_knowledge"),
        temp_root.to_path_buf(),
        temp_root.join("sessions"),
    ] {
        fs::create_dir_all(dir)?;
    }
    migrate_legacy_temp_dirs(state_root, temp_root);
    Ok(())
}

/// Older desktop builds used `WUNDER_HOME` itself as the ephemeral root, so
/// `sessions/`, `desktop_control/` and `temp_dir/` grew next to durable state.
/// Merge those leftovers into `<WUNDER_HOME>/temp` instead of leaving two
/// scratch layouts on disk. Only runs for the default temp root; when both
/// copies exist, the newer one wins.
fn migrate_legacy_temp_dirs(state_root: &Path, temp_root: &Path) {
    if temp_root != state_root.join("temp") {
        return;
    }
    for name in ["sessions", "desktop_control", "temp_dir"] {
        let legacy = state_root.join(name);
        if !legacy.is_dir() {
            continue;
        }
        let target = temp_root.join(name);
        if fs::create_dir_all(&target).is_err() {
            continue;
        }
        merge_legacy_tree(&legacy, &target);
        if fs::read_dir(&legacy)
            .map(|mut entries| entries.next().is_none())
            .unwrap_or(false)
        {
            let _ = fs::remove_dir(&legacy);
        }
    }
}

/// Recursively merge `legacy` into `target`. Existing destination files win
/// only when they are at least as new; an older duplicate is replaced so the
/// migration never loses the latest scratch copy.
fn merge_legacy_tree(legacy: &Path, target: &Path) {
    let Ok(entries) = fs::read_dir(legacy) else {
        return;
    };
    for entry in entries.flatten() {
        let source = entry.path();
        let destination = target.join(entry.file_name());
        let is_dir = entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false);
        if is_dir {
            if fs::create_dir_all(&destination).is_ok() {
                merge_legacy_tree(&source, &destination);
                let _ = fs::remove_dir(&source);
            }
            continue;
        }
        if !destination.exists() {
            let _ = fs::rename(&source, &destination);
            continue;
        }
        if file_is_newer(&source, &destination) {
            let _ = fs::remove_file(&destination);
            let _ = fs::rename(&source, &destination);
        } else {
            let _ = fs::remove_file(&source);
        }
    }
}

fn file_is_newer(source: &Path, destination: &Path) -> bool {
    let modified = |path: &Path| fs::metadata(path).and_then(|meta| meta.modified());
    match (modified(source), modified(destination)) {
        (Ok(source), Ok(destination)) => source > destination,
        _ => false,
    }
}

pub(crate) fn load_desktop_settings(path: &Path) -> Result<DesktopSettings> {
    if !path.exists() {
        return Ok(DesktopSettings::default());
    }
    let text = fs::read_to_string(path)
        .with_context(|| format!("read desktop settings failed: {}", path.display()))?;
    if text.trim().is_empty() {
        return Ok(DesktopSettings::default());
    }
    match serde_json::from_str::<DesktopSettings>(&text) {
        Ok(settings) => Ok(settings),
        Err(primary_err) => {
            let backup_path = desktop_settings_backup_path(path);
            if backup_path.exists() {
                if let Ok(backup_text) = fs::read_to_string(&backup_path) {
                    if !backup_text.trim().is_empty() {
                        if let Ok(settings) = serde_json::from_str::<DesktopSettings>(&backup_text)
                        {
                            warn!(
                                "desktop settings parse failed, recovered from backup: {} -> {}: {primary_err}",
                                path.display(),
                                backup_path.display()
                            );
                            archive_invalid_desktop_settings(path);
                            return Ok(settings);
                        }
                    }
                }
            }
            warn!(
                "desktop settings parse failed and no backup was usable, starting with defaults: {}: {primary_err}",
                path.display()
            );
            archive_invalid_desktop_settings(path);
            Ok(DesktopSettings::default())
        }
    }
}

/// 启动归一化是否真的需要落盘。`updated_at` 每次启动都会刷新，不参与比较；
/// 内容一致时不写文件，机械盘和杀软就不会为一次空变更付出七次文件操作。
fn desktop_settings_need_save(
    path: &Path,
    before: &DesktopSettings,
    after: &DesktopSettings,
) -> bool {
    fn payload(settings: &DesktopSettings) -> serde_json::Value {
        let mut value = serde_json::to_value(settings).unwrap_or_default();
        if let Some(map) = value.as_object_mut() {
            map.remove("updated_at");
        }
        value
    }
    !path.is_file() || payload(before) != payload(after)
}

pub(crate) fn save_desktop_settings(path: &Path, settings: &DesktopSettings) -> Result<()> {
    let text =
        serde_json::to_string_pretty(settings).context("serialize desktop settings failed")?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("create desktop settings dir failed: {}", parent.display()))?;
    }
    let backup_path = desktop_settings_backup_path(path);
    let temp_path = desktop_settings_temp_path(path);
    fs::write(&temp_path, text).with_context(|| {
        format!(
            "write desktop settings temp failed: {}",
            temp_path.display()
        )
    })?;
    if path.exists() {
        fs::copy(path, &backup_path).with_context(|| {
            format!(
                "backup desktop settings failed: {} -> {}",
                path.display(),
                backup_path.display()
            )
        })?;
    }
    if let Err(initial_err) = fs::rename(&temp_path, path) {
        if let Err(remove_err) = fs::remove_file(path) {
            if remove_err.kind() != std::io::ErrorKind::NotFound {
                return Err(remove_err).with_context(|| {
                    format!("remove old desktop settings failed: {}", path.display())
                });
            }
        }
        fs::rename(&temp_path, path).with_context(|| {
            format!(
                "replace desktop settings failed: {} (initial rename error: {initial_err})",
                path.display()
            )
        })?;
    }
    Ok(())
}

fn desktop_settings_backup_path(path: &Path) -> PathBuf {
    path.with_extension("json.bak")
}

fn desktop_settings_temp_path(path: &Path) -> PathBuf {
    // Concurrent writers (desktop, CLI, tests) share one settings file; a
    // fixed temp name lets one writer's rename steal another's temp file.
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    path.with_extension(format!("json.{}.{}.tmp", std::process::id(), sequence))
}

fn desktop_settings_invalid_path(path: &Path) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    let file_name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("desktop.settings.json");
    path.with_file_name(format!("{file_name}.invalid-{stamp}"))
}

fn archive_invalid_desktop_settings(path: &Path) {
    let archive_path = desktop_settings_invalid_path(path);
    if let Err(err) = fs::rename(path, &archive_path) {
        warn!(
            "archive invalid desktop settings failed: {} -> {}: {err}",
            path.display(),
            archive_path.display()
        );
    }
}

pub(crate) fn normalize_desktop_container_roots(
    source: &HashMap<i32, String>,
    default_workspace_root: &Path,
    app_dir: &Path,
    user_id: &str,
) -> HashMap<i32, String> {
    let normalized_user_id = normalize_user_id(Some(user_id));
    let workspace_root_cmp = normalize_path_for_compare(default_workspace_root);

    let mut explicit = HashMap::new();
    let mut seen_paths = HashSet::new();
    seen_paths.insert(workspace_root_cmp);
    for container_id in USER_PRIVATE_CONTAINER_ID..=MAX_SANDBOX_CONTAINER_ID {
        let default_root =
            build_default_container_root(default_workspace_root, &normalized_user_id, container_id);
        seen_paths.insert(normalize_path_for_compare(&default_root));
    }

    for (container_id, root) in source {
        let normalized_id = normalize_workspace_container_id(*container_id);
        let trimmed = root.trim();
        if trimmed.is_empty() {
            continue;
        }
        let resolved = resolve_workspace_path_input(trimmed, app_dir);
        let resolved_cmp = normalize_path_for_compare(&resolved);
        if resolved_cmp.is_empty() || seen_paths.contains(&resolved_cmp) {
            continue;
        }
        if normalized_id == USER_PRIVATE_CONTAINER_ID {
            seen_paths.insert(resolved_cmp.clone());
            explicit.insert(normalized_id, resolved);
            continue;
        }
        if !(1..=MAX_SANDBOX_CONTAINER_ID).contains(&normalized_id) {
            continue;
        }
        seen_paths.insert(resolved_cmp);
        explicit.insert(normalized_id, resolved);
    }

    let mut output = HashMap::new();
    for container_id in USER_PRIVATE_CONTAINER_ID..=MAX_SANDBOX_CONTAINER_ID {
        let root = explicit.remove(&container_id).unwrap_or_else(|| {
            build_default_container_root(default_workspace_root, &normalized_user_id, container_id)
        });
        output.insert(container_id, root.to_string_lossy().to_string());
    }
    output
}

pub(crate) fn normalize_desktop_container_cloud_workspaces(
    source: &HashMap<i32, String>,
) -> HashMap<i32, String> {
    let mut output = HashMap::new();
    for (container_id, workspace_id) in source {
        let normalized_id = wunder_server::storage::normalize_sandbox_container_id(*container_id);
        let cleaned = workspace_id.trim();
        if cleaned.is_empty() {
            continue;
        }
        output.insert(normalized_id, cleaned.to_string());
    }
    output
}

pub(crate) fn ensure_container_root_dirs(container_roots: &HashMap<i32, String>) -> Result<()> {
    for root in container_roots.values() {
        let trimmed = root.trim();
        if trimmed.is_empty() {
            continue;
        }
        fs::create_dir_all(trimmed)
            .with_context(|| format!("create desktop container workspace failed: {trimmed}"))?;
    }
    Ok(())
}

fn resolve_workspace_path_input(raw: &str, app_dir: &Path) -> PathBuf {
    let path = PathBuf::from(raw.trim());
    if path.is_absolute() {
        path
    } else {
        app_dir.join(path)
    }
}

/// Secret-free tool path status for the runtime settings panel. `source`
/// values: "custom" (configured and valid), "invalid" (configured but the
/// file is missing, runtime falls back), "embedded" (bundled supplement),
/// "system" (system PATH or explicit system preference), "missing".
#[derive(Clone, Debug)]
pub struct RuntimeToolStatus {
    pub tool: String,
    pub configured: String,
    pub effective: String,
    pub source: String,
}

fn tool_status(
    tool: &str,
    configured: &str,
    resolved: Option<PathBuf>,
    auto_label: &str,
) -> RuntimeToolStatus {
    let configured = configured.trim().to_string();
    let (source, effective) = match (configured.is_empty(), resolved) {
        (false, Some(path)) => ("custom", path.to_string_lossy().into_owned()),
        (false, None) => ("invalid", String::new()),
        (true, maybe) => (
            auto_label,
            maybe
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default(),
        ),
    };
    RuntimeToolStatus {
        tool: tool.into(),
        configured,
        effective,
        source: source.into(),
    }
}

pub fn runtime_tool_statuses(settings: &DesktopSettings, app_dir: &Path) -> Vec<RuntimeToolStatus> {
    // The python resolver silently falls back to the system interpreter when
    // a configured path is invalid; the status panel must expose that instead.
    let configured_python = settings.python_path.trim();
    let (python_resolved, python_auto_label) = if configured_python.is_empty() {
        match resolve_desktop_python_bin(settings, app_dir) {
            DesktopPythonBin::Auto(path) => (Some(path), "embedded"),
            DesktopPythonBin::System => (None, "system"),
            DesktopPythonBin::None => (None, "missing"),
            DesktopPythonBin::Custom(_) => (None, "missing"),
        }
    } else {
        let candidate = resolve_workspace_path_input(configured_python, app_dir);
        (candidate.is_file().then_some(candidate), "missing")
    };
    // Git and rg resolve like python: configured path wins, then the embedded
    // supplement, then the system PATH. The status panel must label a binary
    // unpacked from the bundled supplement "embedded", not "system PATH".
    let (git_resolved, git_auto_label) = resolve_tool_auto(
        &settings.git_path,
        app_dir,
        resolve_embedded_git_bin,
        || search_path_for("git"),
    );
    let (rg_resolved, rg_auto_label) =
        resolve_tool_auto(&settings.rg_path, app_dir, resolve_embedded_rg_bin, || {
            search_path_for("rg")
        });
    // ffmpeg / browser / shell follow the same precedence: configured path wins,
    // then the bundled supplement, then the host. Chromium is normally only
    // shipped in the supplement, but a system Chrome/Chromium installation is
    // usable too, and on Linux the shell is always the system bash.
    let (ffmpeg_resolved, ffmpeg_auto_label) = resolve_tool_auto(
        &settings.ffmpeg_path,
        app_dir,
        resolve_embedded_ffmpeg_bin,
        || search_path_for("ffmpeg"),
    );
    let (browser_resolved, browser_auto_label) = resolve_tool_auto(
        &settings.browser_path,
        app_dir,
        resolve_embedded_browser_bin,
        system_browser_bin,
    );
    let (shell_resolved, shell_auto_label) = resolve_tool_auto(
        &settings.shell_path,
        app_dir,
        resolve_embedded_powershell_bin,
        system_shell_bin,
    );
    // `.js`/`.ts` 与 `.sh` 的写后语法校验走引擎自己的宿主探测（PATH → 补充包 →
    // Windows 上已安装的 Git Bash）。设置页显示的就是探测结论，和写入回执里写的
    // 校验器同源；用户填了路径就以路径为准。
    let hosts = wunder_server::syntax_hosts();
    let node_status = checker_status("node", &settings.node_path, hosts.node.clone(), app_dir);
    let bash_status = checker_status("bash", &settings.bash_path, hosts.shell.clone(), app_dir);
    vec![
        tool_status(
            "python",
            configured_python,
            python_resolved,
            python_auto_label,
        ),
        tool_status("git", &settings.git_path, git_resolved, git_auto_label),
        tool_status("rg", &settings.rg_path, rg_resolved, rg_auto_label),
        tool_status(
            "ffmpeg",
            &settings.ffmpeg_path,
            ffmpeg_resolved,
            ffmpeg_auto_label,
        ),
        tool_status(
            "browser",
            &settings.browser_path,
            browser_resolved,
            browser_auto_label,
        ),
        tool_status(
            "powershell",
            &settings.shell_path,
            shell_resolved,
            shell_auto_label,
        ),
        node_status,
        bash_status,
    ]
}

/// 语法校验宿主的路径状态：显式填写的路径优先（无效就报 `invalid`），留空时
/// 直接用引擎探测结论，并按是否落在补充包目录里区分 `embedded` / `system`。
fn checker_status(
    tool: &str,
    configured: &str,
    detected: Option<String>,
    app_dir: &Path,
) -> RuntimeToolStatus {
    let configured = configured.trim();
    if !configured.is_empty() {
        let candidate = resolve_workspace_path_input(configured, app_dir);
        let (source, effective) = if candidate.is_file() {
            ("custom", candidate.to_string_lossy().into_owned())
        } else {
            ("invalid", String::new())
        };
        return RuntimeToolStatus {
            tool: tool.into(),
            configured: configured.into(),
            effective,
            source: source.into(),
        };
    }
    let effective = detected.unwrap_or_default();
    let source = if effective.is_empty() {
        "missing"
    } else if is_supplement_path(&effective, app_dir) {
        "embedded"
    } else {
        "system"
    };
    RuntimeToolStatus {
        tool: tool.into(),
        configured: String::new(),
        effective,
        source: source.into(),
    }
}

/// 探测结论落在补充包根目录下就是「随包发布」，其余都算宿主自带。
fn is_supplement_path(path: &str, app_dir: &Path) -> bool {
    let target = normalize_path_for_compare(Path::new(path));
    embedded_supplement_roots_for_env(app_dir)
        .iter()
        .any(|root| target.starts_with(&normalize_path_for_compare(root)))
}

/// Auto-resolution for a runtime tool with no explicit configured path: the
/// embedded supplement first, then the system PATH. Returns the resolved
/// binary plus the source label ("embedded" / "system" / "missing") used by
/// the settings status panel.
fn resolve_tool_auto(
    configured: &str,
    app_dir: &Path,
    embedded: fn(&Path) -> Option<PathBuf>,
    system: fn() -> Option<PathBuf>,
) -> (Option<PathBuf>, &'static str) {
    let trimmed = configured.trim();
    if !trimmed.is_empty() {
        let candidate = resolve_workspace_path_input(trimmed, app_dir);
        return (candidate.is_file().then_some(candidate), "missing");
    }
    if let Some(path) = embedded(app_dir) {
        return (Some(path), "embedded");
    }
    if let Some(path) = system() {
        return (Some(path), "system");
    }
    (None, "missing")
}

fn default_theme() -> String {
    "terracotta".to_string()
}

fn default_send_key() -> String {
    "enter".to_string()
}

fn default_font_size() -> i32 {
    // 手机屏幕更小、握持距离更远，安卓版首次启动的聊天字号从 16 起步；
    // 桌面版沿用 14，两边都由设置页的同一枚 +/- 调整。
    if cfg!(target_os = "android") {
        16
    } else {
        14
    }
}

fn default_python_runtime_mode() -> String {
    "auto".to_string()
}

enum DesktopPythonBin {
    Auto(PathBuf),
    Custom(PathBuf),
    System,
    None,
}

fn resolve_desktop_python_bin(settings: &DesktopSettings, app_dir: &Path) -> DesktopPythonBin {
    let trimmed = settings.python_path.trim();
    if !trimmed.is_empty() {
        let candidate = resolve_workspace_path_input(trimmed, app_dir);
        if candidate.is_file() {
            return DesktopPythonBin::Custom(candidate);
        }
        return DesktopPythonBin::System;
    }
    if settings
        .python_runtime_mode
        .trim()
        .eq_ignore_ascii_case("system")
    {
        return DesktopPythonBin::System;
    }
    resolve_embedded_python_bin(app_dir)
        .map(DesktopPythonBin::Auto)
        .unwrap_or(DesktopPythonBin::None)
}

fn resolve_desktop_tool_bin(raw: &str, app_dir: &Path) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let candidate = resolve_workspace_path_input(trimmed, app_dir);
    candidate.is_file().then_some(candidate)
}

/// Re-apply the process environment that routes tool commands to the embedded
/// supplement: PATH prefixes plus explicit runtime binary locations. Runs
/// at boot and again after a supplement import so newly spawned tool
/// processes pick up the unpacked runtimes without an app restart.
pub(crate) fn refresh_runtime_tool_env(settings: &DesktopSettings, app_dir: &Path) {
    let supplement_roots = embedded_supplement_roots_for_env(app_dir);
    wunder_server::local_bootstrap::supplement::configure_runtime_env(&supplement_roots);
    // The supplement may just have published a portable `pwsh.exe`; the shell
    // host is probed lazily and cached, so the cache has to be dropped or the
    // command tool keeps using the system's PowerShell until the next restart.
    wunder_server::command_utils::reset_powershell_host();
    match resolve_desktop_python_bin(settings, app_dir) {
        DesktopPythonBin::Custom(python_bin) | DesktopPythonBin::Auto(python_bin) => {
            set_env_path_if_exists("WUNDER_PYTHON_BIN", &python_bin);
        }
        DesktopPythonBin::System => {
            std::env::remove_var("WUNDER_PYTHON_BIN");
        }
        DesktopPythonBin::None => {}
    }
    if let Some(rg_bin) = resolve_desktop_tool_bin(&settings.rg_path, app_dir)
        .or_else(|| resolve_embedded_rg_bin(app_dir))
    {
        set_env_path_if_exists("WUNDER_RG_BIN", &rg_bin);
    }
    // ffmpeg, browser and shell have no `configure_runtime_env` equivalent for
    // a user pick: the supplement bootstrap publishes ffmpeg only, and the
    // browser bridge reads `WUNDER_BROWSER_BIN` straight from the environment.
    // An empty setting leaves the supplement values untouched on purpose.
    if let Some(ffmpeg_bin) = resolve_desktop_tool_bin(&settings.ffmpeg_path, app_dir) {
        set_env_path_if_exists("WUNDER_FFMPEG_BIN", &ffmpeg_bin);
        let probe_name = if cfg!(windows) {
            "ffprobe.exe"
        } else {
            "ffprobe"
        };
        let probe = ffmpeg_bin.with_file_name(probe_name);
        if probe.is_file() {
            set_env_path_if_exists("WUNDER_FFPROBE_BIN", &probe);
        }
    }
    // Publish the same browser the settings tab reports: custom pick, then the
    // supplement copy, then the system Chrome/Chromium. Otherwise the UI could
    // say "system" while the bridge silently launched Playwright's copy.
    let browser_override = resolve_desktop_tool_bin(&settings.browser_path, app_dir)
        .or_else(|| resolve_embedded_browser_bin(app_dir))
        .or_else(system_browser_bin);
    if let Some(browser_bin) = browser_override {
        set_env_path_if_exists("WUNDER_BROWSER_BIN", &browser_bin);
    }
    // 写后语法校验的宿主：node（`.js`/`.ts`）与 bash（`.sh`）。只有用户显式选了
    // 路径才发布；留空时清掉变量，让引擎按自己的顺序探测（PATH → 补充包里的
    // Playwright 驱动 node / `opt/bash` → Windows 上已安装的 Git Bash）。
    match resolve_desktop_tool_bin(&settings.node_path, app_dir) {
        Some(node_bin) => set_env_path_if_exists("WUNDER_NODE", &node_bin),
        None => std::env::remove_var("WUNDER_NODE"),
    }
    match resolve_desktop_tool_bin(&settings.bash_path, app_dir) {
        Some(bash_bin) => set_env_path_if_exists("WUNDER_BASH", &bash_bin),
        None => std::env::remove_var("WUNDER_BASH"),
    }
    // 宿主探测结论按进程缓存，路径一变就得丢掉，否则要重启才生效。
    wunder_server::reset_syntax_hosts();
    #[cfg(windows)]
    {
        // cmd.exe cannot take the PowerShell switches the command tool passes,
        // so a cmd pick stays a `shell_mode` decision instead of a host
        // override.
        let picks_cmd = |path: &std::path::Path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .map(|name| name.eq_ignore_ascii_case("cmd.exe"))
                .unwrap_or(false)
        };
        match resolve_desktop_tool_bin(&settings.shell_path, app_dir) {
            Some(shell_bin) if !picks_cmd(&shell_bin) => {
                set_env_path_if_exists(
                    wunder_server::command_utils::POWERSHELL_EXE_ENV,
                    &shell_bin,
                );
                wunder_server::command_utils::reset_powershell_host();
            }
            // 清空设置或改选 cmd.exe 都要撤掉上一次发布的覆盖：留着它进程会继续
            // 用旧的 pwsh，界面上写的是「自动」，实际跑的还是旧路径。
            _ => {
                std::env::remove_var(wunder_server::command_utils::POWERSHELL_EXE_ENV);
                wunder_server::command_utils::reset_powershell_host();
            }
        }
    }
    #[cfg(not(windows))]
    {
        // Unix always runs bash, so publish the same binary the settings tab
        // shows (custom pick first, then the system bash). Clearing the setting
        // removes the override instead of keeping the previously picked path.
        let configured = resolve_desktop_tool_bin(&settings.shell_path, app_dir);
        #[cfg(target_os = "android")]
        {
            // 安卓版 routes commands into the bundled Ubuntu by setting the shell
            // to its wrapper. The sandbox forbids execve on app-private files,
            // so the wrapper is read by the system shell instead of executed.
            let ubuntu_wrapper = configured
                .as_ref()
                .and_then(|path| path.file_name())
                .map(|name| name == "wunder-shell")
                .unwrap_or(false);
            if ubuntu_wrapper {
                if let Some(script) = configured.as_ref() {
                    set_env_path_if_exists(wunder_server::command_utils::SHELL_SCRIPT_ENV, script);
                }
                set_env_path_if_exists(
                    wunder_server::command_utils::SHELL_BIN_ENV,
                    Path::new("/system/bin/sh"),
                );
            } else {
                std::env::remove_var(wunder_server::command_utils::SHELL_SCRIPT_ENV);
                match configured.or_else(system_shell_bin) {
                    Some(shell_bin) => set_env_path_if_exists(
                        wunder_server::command_utils::SHELL_BIN_ENV,
                        &shell_bin,
                    ),
                    None => {
                        std::env::remove_var(wunder_server::command_utils::SHELL_BIN_ENV);
                    }
                }
            }
        }
        #[cfg(not(target_os = "android"))]
        {
            match configured.or_else(system_shell_bin) {
                Some(shell_bin) => {
                    set_env_path_if_exists(wunder_server::command_utils::SHELL_BIN_ENV, &shell_bin)
                }
                None => {
                    std::env::remove_var(wunder_server::command_utils::SHELL_BIN_ENV);
                }
            }
        }
    }
}

/// Resolve the tool binaries tool commands will actually use right now, for
/// user-facing status reports.
pub(crate) fn resolve_effective_tool_bins(
    settings: &DesktopSettings,
    app_dir: &Path,
) -> (Option<PathBuf>, Option<PathBuf>, Option<PathBuf>) {
    let python = match resolve_desktop_python_bin(settings, app_dir) {
        DesktopPythonBin::Custom(path) | DesktopPythonBin::Auto(path) => Some(path),
        DesktopPythonBin::System | DesktopPythonBin::None => None,
    };
    let git = resolve_desktop_tool_bin(&settings.git_path, app_dir)
        .or_else(|| resolve_embedded_git_bin(app_dir))
        .or_else(|| search_path_for("git"));
    let rg = resolve_desktop_tool_bin(&settings.rg_path, app_dir)
        .or_else(|| resolve_embedded_rg_bin(app_dir))
        .or_else(|| search_path_for("rg"));
    (python, git, rg)
}

fn search_path_for(program: &str) -> Option<PathBuf> {
    let exe_names: &[String] = if cfg!(windows) {
        &[
            format!("{program}.exe"),
            format!("{program}.bat"),
            format!("{program}.cmd"),
        ]
    } else {
        &[program.to_string()]
    };
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).find_map(|dir| {
        let candidate = exe_names
            .iter()
            .map(|name| dir.join(name))
            .find(|candidate| candidate.is_file());
        candidate
    })
}

fn resolve_embedded_git_bin(app_dir: &Path) -> Option<PathBuf> {
    wunder_server::local_bootstrap::supplement::find_tool(
        &embedded_supplement_roots_for_env(app_dir),
        wunder_server::local_bootstrap::supplement::Tool::Git,
    )
}

fn sanitize_workspace_scope(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            output.push(ch);
        } else {
            output.push('_');
        }
    }
    if output.trim().is_empty() {
        DESKTOP_DEFAULT_USER_ID.to_string()
    } else {
        output
    }
}

fn build_default_container_root(
    workspace_root: &Path,
    user_id: &str,
    container_id: i32,
) -> PathBuf {
    if container_id == USER_PRIVATE_CONTAINER_ID {
        return workspace_root.join(sanitize_workspace_scope(user_id));
    }
    workspace_root.join(format!(
        "{}__c__{container_id}",
        sanitize_workspace_scope(user_id)
    ))
}

fn normalize_path_for_compare(path: &Path) -> String {
    let mut normalized = path.to_string_lossy().replace('\\', "/");
    while normalized.len() > 1 && normalized.ends_with('/') {
        normalized.pop();
    }
    #[cfg(target_os = "windows")]
    {
        normalized.make_ascii_lowercase();
    }
    normalized
}

fn set_env_path(key: &str, value: &Path) {
    std::env::set_var(key, value.to_string_lossy().to_string());
}

fn set_env_path_if_exists(key: &str, value: &Path) {
    if value.exists() {
        set_env_path(key, value);
    }
}

/// The shared home is authoritative; install/AppImage trees are read-only
/// fallbacks for older manually unpacked supplements.
pub(crate) fn embedded_supplement_roots_for_env(app_dir: &Path) -> Vec<PathBuf> {
    wunder_server::local_bootstrap::supplement::roots(
        &resolve_wunder_home_dir(),
        app_dir,
        resolve_appimage_dir(),
    )
}

fn resolve_embedded_python_bin(app_dir: &Path) -> Option<PathBuf> {
    wunder_server::local_bootstrap::supplement::find_tool(
        &embedded_supplement_roots_for_env(app_dir),
        wunder_server::local_bootstrap::supplement::Tool::Python,
    )
}

fn resolve_embedded_rg_bin(app_dir: &Path) -> Option<PathBuf> {
    wunder_server::local_bootstrap::supplement::find_tool(
        &embedded_supplement_roots_for_env(app_dir),
        wunder_server::local_bootstrap::supplement::Tool::Rg,
    )
}

/// ffmpeg lives at `opt/ffmpeg/bin/ffmpeg.exe` in the supplement matrix. The
/// supplement tool enum has no FFmpeg arm because nothing else probes it, so the
/// same roots are searched directly.
fn resolve_embedded_ffmpeg_bin(app_dir: &Path) -> Option<PathBuf> {
    let names: &[&str] = if cfg!(windows) {
        &["opt/ffmpeg/bin/ffmpeg.exe", "opt/ffmpeg/ffmpeg.exe"]
    } else {
        &["opt/ffmpeg/bin/ffmpeg", "opt/ffmpeg/ffmpeg"]
    };
    embedded_supplement_roots_for_env(app_dir)
        .iter()
        .find_map(|root| {
            names
                .iter()
                .map(|name| root.join(name))
                .find(|path| path.is_file())
        })
}

/// Chromium may ship in the supplement under `opt/browser`, either in the bare
/// `chrome-win/` layout or in Playwright's `chromium-<revision>/` registry
/// layout; when it does not, the caller falls back to the system Edge/Chrome.
/// The browser tool enum has no Browser arm, so roots are searched through the
/// shared supplement helper.
fn resolve_embedded_browser_bin(app_dir: &Path) -> Option<PathBuf> {
    wunder_server::local_bootstrap::supplement::bundled_browser_bin(
        &embedded_supplement_roots_for_env(app_dir),
    )
}

fn resolve_embedded_powershell_bin(app_dir: &Path) -> Option<PathBuf> {
    wunder_server::local_bootstrap::supplement::find_tool(
        &embedded_supplement_roots_for_env(app_dir),
        wunder_server::local_bootstrap::supplement::Tool::PowerShell,
    )
}

/// Shell the command tool actually runs on this platform. Windows keeps the
/// PowerShell lookup; Unix always goes through bash, so the UI must report the
/// system bash instead of leaving the field blank.
fn system_shell_bin() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        search_path_for("powershell")
    }
    #[cfg(target_os = "android")]
    {
        // 安卓版 has no bash; the platform shell plus toybox is the command
        // tool's only portable POSIX surface.
        let shell = PathBuf::from("/system/bin/sh");
        shell.is_file().then_some(shell)
    }
    #[cfg(all(not(windows), not(target_os = "android")))]
    {
        search_path_for("bash").or_else(|| {
            ["/bin/bash", "/usr/bin/bash"].iter().find_map(|path| {
                let path = PathBuf::from(path);
                path.is_file().then_some(path)
            })
        })
    }
}

/// Chromium-compatible browser installed on the host. The browser bridge can
/// launch a system Chrome/Chromium through CDP, so a PATH hit is just as usable
/// as the supplement copy.
fn system_browser_bin() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let roots: Vec<PathBuf> = [
            std::env::var_os("ProgramFiles"),
            std::env::var_os("ProgramFiles(x86)"),
            std::env::var_os("LocalAppData"),
        ]
        .into_iter()
        .flatten()
        .map(PathBuf::from)
        .collect();
        // Edge first across every root: on x64 Windows Edge usually lives in
        // Program Files (x86), and checking each root's Chrome first would let
        // a Program Files Chrome shadow it.
        let mut candidates = Vec::new();
        for root in &roots {
            candidates.push(root.join("Microsoft/Edge/Application/msedge.exe"));
        }
        for root in &roots {
            candidates.push(root.join("Google/Chrome/Application/chrome.exe"));
        }
        candidates
            .into_iter()
            .find(|path| path.is_file())
            .or_else(|| search_path_for("msedge").or_else(|| search_path_for("chrome")))
    }
    #[cfg(not(windows))]
    {
        const NAMES: &[&str] = &[
            "google-chrome-stable",
            "google-chrome",
            "chromium",
            "chromium-browser",
            "microsoft-edge-stable",
            "microsoft-edge",
        ];
        NAMES
            .iter()
            .find_map(|name| search_path_for(name))
            .or_else(|| {
                [
                    "/usr/bin/google-chrome",
                    "/usr/bin/google-chrome-stable",
                    "/usr/bin/chromium",
                    "/usr/bin/chromium-browser",
                    "/opt/google/chrome/chrome",
                    "/snap/bin/chromium",
                ]
                .iter()
                .find_map(|path| {
                    let path = PathBuf::from(path);
                    path.is_file().then_some(path)
                })
            })
    }
}

fn set_env_prompts_root_if_unset(repo_root: &Path) {
    if std::env::var("WUNDER_PROMPTS_ROOT")
        .ok()
        .map(|value| !value.trim().is_empty())
        .unwrap_or(false)
    {
        return;
    }
    if repo_assets::builtin_prompts_root(repo_root).is_dir() {
        set_env_path("WUNDER_PROMPTS_ROOT", repo_root);
    }
}

fn prepare_runtime_config_path(
    repo_root: &Path,
    state_root: &Path,
    app_dir: &Path,
) -> Result<PathBuf> {
    let runtime_config = state_root.join("config/wunder.yaml");
    if runtime_config.exists() {
        return Ok(runtime_config);
    }
    let parent = runtime_config
        .parent()
        .ok_or_else(|| anyhow!("invalid desktop config path: {}", runtime_config.display()))?;
    fs::create_dir_all(parent)
        .with_context(|| format!("create desktop config dir failed: {}", parent.display()))?;

    let repo_config = repo_root.join("config/wunder-example.yaml");
    if repo_config.exists() {
        fs::copy(&repo_config, &runtime_config).with_context(|| {
            format!(
                "copy desktop config failed: {} -> {}",
                repo_config.display(),
                runtime_config.display()
            )
        })?;
    } else {
        ensure_generated_base_config(&runtime_config)?;
    }

    if let Some(source_path) = resolve_desktop_preconfig_path(app_dir, repo_root) {
        merge_desktop_preconfig(&runtime_config, &source_path)?;
    }

    Ok(runtime_config)
}

fn merge_desktop_preconfig(config_path: &Path, source_path: &Path) -> Result<()> {
    let content = fs::read_to_string(source_path)
        .with_context(|| format!("read desktop preconfig failed: {}", source_path.display()))?;
    if content.trim().is_empty() {
        warn!(
            "desktop preconfig is empty, skip seeding: {}",
            source_path.display()
        );
        return Ok(());
    }

    let mut config_value = read_yaml_value_raw(config_path)?;
    let preconfig_value = serde_yaml::from_str(&content)
        .with_context(|| format!("parse desktop preconfig failed: {}", source_path.display()))?;
    merge_config_value(&mut config_value, preconfig_value);
    let merged_text =
        serde_yaml::to_string(&config_value).context("serialize merged desktop config failed")?;
    fs::write(config_path, merged_text).with_context(|| {
        format!(
            "seed desktop config failed: {} -> {}",
            source_path.display(),
            config_path.display()
        )
    })?;
    info!(
        "seed desktop config from {} to {}",
        source_path.display(),
        config_path.display()
    );
    Ok(())
}

fn read_yaml_value_raw(path: &Path) -> Result<serde_yaml::Value> {
    let content = fs::read_to_string(path)
        .with_context(|| format!("read yaml failed: {}", path.display()))?;
    serde_yaml::from_str(&content).with_context(|| format!("parse yaml failed: {}", path.display()))
}

fn resolve_desktop_preconfig_path(app_dir: &Path, repo_root: &Path) -> Option<PathBuf> {
    if let Ok(raw) = std::env::var("WUNDER_DESKTOP_PRECONFIG_PATH") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            let path = PathBuf::from(trimmed);
            if path.is_file() {
                return Some(path);
            }
        }
    }

    if let Some(appimage_dir) = resolve_appimage_dir() {
        if let Some(path) = desktop_preconfig_candidates(&appimage_dir)
            .into_iter()
            .find(|path| path.is_file())
        {
            return Some(path);
        }
    }

    if let Some(path) = desktop_preconfig_candidates(app_dir)
        .into_iter()
        .find(|path| path.is_file())
    {
        return Some(path);
    }

    [
        repo_root.join("config/wunder.desktop.preconfig.yaml"),
        repo_root.join("预配置文件.yml"),
        repo_root.join("docs/分发/预配置文件.yml"),
    ]
    .into_iter()
    .find(|path| path.is_file())
}

fn resolve_appimage_dir() -> Option<PathBuf> {
    std::env::var("APPIMAGE")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .and_then(|path| path.parent().map(Path::to_path_buf))
        .filter(|path| path.is_dir())
}

fn desktop_preconfig_candidates(root: &Path) -> Vec<PathBuf> {
    [
        "wunder.yaml",
        "wunder.yml",
        "预配置文件.yml",
        "预配置文件.yaml",
    ]
    .into_iter()
    .map(|name| root.join(name))
    .collect()
}

fn ensure_generated_base_config(path: &Path) -> Result<()> {
    if path.exists() {
        return Ok(());
    }
    let parent = path
        .parent()
        .ok_or_else(|| anyhow!("invalid generated base config path: {}", path.display()))?;
    fs::create_dir_all(parent)?;
    let mut config = Config::default();
    config.server.mode = "desktop".to_string();
    let content =
        serde_yaml::to_string(&config).context("serialize generated desktop base config failed")?;
    fs::write(path, content).with_context(|| {
        format!(
            "write generated desktop base config failed: {}",
            path.to_string_lossy()
        )
    })?;
    Ok(())
}

struct DesktopDefaultsInput<'a> {
    desktop_token: &'a str,
    container_roots: &'a HashMap<i32, String>,
    language: &'a str,
}

fn apply_desktop_defaults(
    config: &mut Config,
    workspace_root: &Path,
    state_root: &Path,
    repo_root: &Path,
    defaults: DesktopDefaultsInput<'_>,
) {
    config.server.mode = "desktop".to_string();
    config.storage.backend = "sqlite".to_string();
    config.storage.data_root = std::env::var("WUNDER_STORAGE_DATA_ROOT")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| state_root.join("data").to_string_lossy().into_owned());
    // `config/wunder-example.yaml` still carries the server-oriented relative
    // seed (`./config/data/workspaces`). If it survives into a desktop home,
    // the relative path is resolved against the executable/launch directory
    // and recreates the old `config/data/workspaces/local_user/workspace`
    // tree. The desktop resolver has already selected the authoritative root
    // (normally `<user>/.wunder/workspace`, or an explicit override), so keep
    // the shared YAML synchronized with that value on every startup.
    config.workspace.root = workspace_root.to_string_lossy().to_string();
    config.workspace.container_roots = defaults.container_roots.clone();
    config.lsp.enabled = false;

    if !defaults.language.trim().is_empty() {
        config.i18n.default_language = defaults.language.trim().to_string();
    }

    // The model list is not restored from `desktop.settings.json`: this config
    // file is shared with 命令行, which writes new entries into it, so the file
    // itself is the source of truth for `llm`.
    // A fresh desktop must expose the virtual replay model immediately, just
    // like the web model catalogue. Existing user models are preserved.
    ensure_default_virtual_replay_model(config);

    // Keep the shared local engine switches identical to 命令行. They are
    // persisted once and are not client-specific startup flags.
    config.channels.enabled = true;
    config.channels.outbox.worker_enabled = true;
    config.gateway.enabled = false;
    config.agent_queue.enabled = true;
    config.cron.enabled = true;
    // New and edited cron jobs wake the local scheduler directly. With no
    // jobs, leave only a long cross-process recovery backstop so an idle
    // desktop does not query its SQLite file every few seconds.
    config.cron.max_idle_sleep_ms = config.cron.max_idle_sleep_ms.max(60_000);
    if let Some(preset_worker_cards_root) = resolve_desktop_preset_worker_cards_root(
        &config.user_agents.worker_cards_root,
        repo_root,
        workspace_root,
    ) {
        config.user_agents.worker_cards_root =
            preset_worker_cards_root.to_string_lossy().to_string();
    }

    if !defaults.desktop_token.trim().is_empty() {
        config.security.api_key = Some(defaults.desktop_token.to_string());
    }

    let repo_skills = state_root.join("skills");
    let admin_custom_skills = state_root.join("admin_skills");
    let mut skill_paths = vec![repo_skills, admin_custom_skills];
    for existing in &config.skills.paths {
        if is_legacy_eva_skills_path(existing) {
            continue;
        }
        let resolved = resolve_maybe_relative_path(existing, repo_root, workspace_root);
        skill_paths.push(resolved);
    }
    config.skills.paths = dedupe_paths(skill_paths)
        .into_iter()
        .map(|path| path.to_string_lossy().to_string())
        .collect();
    for required in resolve_desktop_builtin_skill_names(&config, repo_root) {
        if !config
            .skills
            .enabled
            .iter()
            .any(|name| name.trim() == required)
        {
            config.skills.enabled.push(required.to_string());
        }
    }
    // 本地形态的工具开关由引擎统一下发，命令行与桌面版调用同一个函数，
    // 避免两端默认值漂移。
    wunder_server::local_tool_defaults::apply_local_tool_defaults(config);
    // 安卓版 runs the phone's system WebView instead of a packaged Chromium; the
    // Android shell swaps the provider before the first thread is created.
    #[cfg(target_os = "android")]
    {
        config.browser.provider = "android-webview".to_string();
    }
    // Browser tools now come from the active provider's native surface and are
    // auto-registered, so the legacy Chinese sub-tool whitelist entries are gone.

    let mut allow_paths = config
        .security
        .allow_paths
        .iter()
        .filter(|path| !is_legacy_eva_skills_path(path))
        .cloned()
        .collect::<Vec<_>>();
    allow_paths.push(state_root.join("skills").to_string_lossy().to_string());
    allow_paths.push(
        state_root
            .join("admin_skills")
            .to_string_lossy()
            .to_string(),
    );
    allow_paths.push(workspace_root.to_string_lossy().to_string());
    config.security.allow_paths = dedupe_strings(allow_paths);
    config.security.allow_commands = vec!["*".to_string()];
    config.security.deny_globs.clear();
    config.security.exec_policy_mode = None;
    config.security.approval_mode = Some("full_auto".to_string());
}

fn ensure_default_virtual_replay_model(config: &mut Config) {
    const KEY: &str = "虚拟模型";
    if config.llm.models.contains_key(KEY) {
        let model = config.llm.models.get_mut(KEY).expect("checked above");
        let provider = model.provider.as_deref().unwrap_or_default().trim();
        if provider.is_empty() || provider.eq_ignore_ascii_case("virtual_replay") {
            enrich_virtual_replay_model(model);
            if config.llm.default.trim().is_empty() {
                config.llm.default = KEY.to_string();
            }
        }
        return;
    }
    // Migrate the temporary English key used by an earlier desktop build so
    // upgrades do not leave two identical virtual models in the picker.
    if let Some(legacy) = config.llm.models.remove("virtual-replay") {
        config.llm.models.insert(KEY.to_string(), legacy);
        enrich_virtual_replay_model(config.llm.models.get_mut(KEY).expect("inserted above"));
        if config.llm.default == "virtual-replay" {
            config.llm.default = KEY.to_string();
        } else if config.llm.default.trim().is_empty() {
            config.llm.default = KEY.to_string();
        }
        return;
    }
    let mut model = wunder_server::config::LlmModelConfig {
        provider: Some("virtual_replay".to_string()),
        model_type: Some("llm".to_string()),
        enable: Some(true),
        ..Default::default()
    };
    enrich_virtual_replay_model(&mut model);
    config.llm.models.insert(KEY.to_string(), model);
    if config.llm.default.trim().is_empty() {
        config.llm.default = KEY.to_string();
    }
}

fn enrich_virtual_replay_model(model: &mut wunder_server::config::LlmModelConfig) {
    use wunder_server::stable_core::virtual_model::{VirtualModelOptions, VirtualModelSpeed};
    model.provider = Some("virtual_replay".to_string());
    model.model_type.get_or_insert_with(|| "llm".to_string());
    model.enable = Some(true);
    model
        .simulation_speed
        .get_or_insert(VirtualModelSpeed::Fast);
    model
        .simulation
        .get_or_insert_with(VirtualModelOptions::default);
    model.timeout_s.get_or_insert(120);
    model.max_rounds.get_or_insert(1000);
    model.max_context.get_or_insert(131_072);
    model.max_output.get_or_insert(4096);
    model.support_vision.get_or_insert(true);
    model.stream.get_or_insert(false);
    model.stream_include_usage.get_or_insert(true);
}

fn resolve_desktop_preset_worker_cards_root(
    configured_root: &str,
    repo_root: &Path,
    workspace_root: &Path,
) -> Option<PathBuf> {
    let cleaned = configured_root.trim();
    if cleaned.is_empty() {
        return None;
    }
    let configured_path = resolve_maybe_relative_path(cleaned, repo_root, workspace_root);
    if configured_path.is_dir() {
        Some(configured_path)
    } else {
        None
    }
}

fn resolve_desktop_builtin_skill_names(config: &Config, repo_root: &Path) -> Vec<String> {
    let mut skill_roots = vec![std::env::var_os("WUNDER_HOME")
        .map(PathBuf::from)
        .map(|home| home.join("skills"))
        .unwrap_or_else(|| repo_assets::builtin_skills_root(repo_root))];
    for raw_path in &config.skills.paths {
        let cleaned = raw_path.trim();
        if cleaned.is_empty() {
            continue;
        }
        skill_roots.push(resolve_maybe_relative_path(cleaned, repo_root, repo_root));
    }

    let mut seen = HashSet::new();
    let mut names = Vec::new();
    for root in dedupe_paths(skill_roots) {
        if !root.is_dir() {
            continue;
        }
        for name in read_skill_names_from_root(&root) {
            if seen.insert(name.clone()) {
                names.push(name);
            }
        }
    }
    names
}

fn read_skill_names_from_root(root: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut names = Vec::new();
    for entry in entries.flatten() {
        let skill_file = entry.path().join("SKILL.md");
        if !skill_file.is_file() {
            continue;
        }
        if let Some(name) = read_skill_name_from_file(&skill_file) {
            names.push(name);
        }
    }
    names
}

fn read_skill_name_from_file(path: &Path) -> Option<String> {
    let content = fs::read_to_string(path).ok()?;
    let normalized = content
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .trim_start_matches('\u{feff}')
        .to_string();
    let mut lines = normalized.lines();
    if lines.next()?.trim() != "---" {
        return None;
    }
    let mut body_lines = Vec::new();
    for line in lines {
        if line.trim() == "---" {
            break;
        }
        body_lines.push(line);
    }
    let meta: HashMap<String, serde_yaml::Value> =
        serde_yaml::from_str(&body_lines.join("\n")).ok()?;
    for key in ["name", "名称", "技能名称"] {
        if let Some(name) = meta.get(key).and_then(serde_yaml::Value::as_str) {
            let cleaned = name.trim();
            if !cleaned.is_empty() {
                return Some(cleaned.to_string());
            }
        }
    }
    None
}

fn normalize_user_id(raw: Option<&str>) -> String {
    let Some(raw) = raw.map(str::trim).filter(|value| !value.is_empty()) else {
        return DESKTOP_DEFAULT_USER_ID.to_string();
    };
    UserStore::normalize_user_id(raw).unwrap_or_else(|| DESKTOP_DEFAULT_USER_ID.to_string())
}

fn build_default_lan_peer_id(user_id: &str) -> String {
    let machine = std::env::var("COMPUTERNAME")
        .ok()
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "desktop".to_string());
    format!("{machine}-{user_id}")
}

fn ensure_desktop_identity(state: &AppState, user_id: &str, desktop_token: &str) -> Result<()> {
    if let Some(mut existing) = state.user_store.get_user_by_id(user_id)? {
        let mut changed = false;
        if existing.status.trim().to_lowercase() != "active" {
            existing.status = "active".to_string();
            changed = true;
        }
        if !UserStore::is_admin(&existing) {
            existing.roles.push("admin".to_string());
            changed = true;
        }
        if changed {
            existing.updated_at = now_ts();
            state.user_store.update_user(&existing)?;
        }
    } else {
        let password = format!("wunder_desktop_{}", uuid::Uuid::new_v4().simple());
        state.user_store.create_user(
            user_id,
            None,
            &password,
            Some("A"),
            None,
            vec!["admin".to_string()],
            "active",
            false,
        )?;
    }

    if desktop_token.trim().is_empty() {
        return Ok(());
    }

    let now = now_ts();
    let expected_scope = UserStore::default_session_scope();
    if desktop_token_matches_identity(
        state.storage.get_user_token(desktop_token)?.as_ref(),
        user_id,
        expected_scope,
        now,
    ) {
        return Ok(());
    }

    let _ = state.storage.delete_user_token(desktop_token);
    let record = UserTokenRecord {
        token: desktop_token.to_string(),
        user_id: user_id.to_string(),
        session_scope: expected_scope.to_string(),
        family_id: None,
        expires_at: now + 10.0 * 365.0 * 24.0 * 3600.0,
        created_at: now,
        last_used_at: now,
    };
    state.storage.create_user_token(&record)?;
    Ok(())
}

fn desktop_token_matches_identity(
    record: Option<&UserTokenRecord>,
    user_id: &str,
    session_scope: &str,
    now: f64,
) -> bool {
    record.is_some_and(|record| {
        record.user_id == user_id
            && record.session_scope == session_scope
            && record.expires_at > now
    })
}

/// One-time local migration: bind the default workspace to the user
/// directory's own `workspace` subfolder — the working directory — and
/// reattach threads that have no workspace yet. The user directory itself
/// keeps the engine's config folders (agents/global/skills/…), so pointing a
/// workspace there leaked those into the working-directory tree. Safe to call
/// on every startup; existing bindings are repaired once.
fn migrate_local_workspaces(state: &AppState, user_id: &str, legacy_root: &Path) -> Result<()> {
    let storage = state.storage.as_ref();
    // Every launch used to page through the user's entire thread table looking
    // for rows without a workspace, and paid a COUNT(*) plus one write per
    // matched row. With thousands of threads that alone was a visible part of
    // the wait before the shell answered. The repair is complete once it has
    // run, so the marker keeps later launches at one metadata read.
    let migrated_key = format!(
        "desktop_orphan_workspace_migration:{DESKTOP_ORPHAN_WORKSPACE_MIGRATION_VERSION}:{user_id}"
    );
    let already_migrated = state
        .user_store
        .get_meta(&migrated_key)?
        .as_deref()
        .is_some_and(|value| value.trim() == "1");
    let records = storage.list_workspaces(user_id)?;
    // The working directory lives inside the user directory, mirroring the
    // cloud form's `用户目录/workspace` split.
    let workspace_dir = legacy_root.join("workspace");
    let workspace_dir_cmp = normalize_path_for_compare(&workspace_dir);
    let legacy_root_cmp = normalize_path_for_compare(legacy_root);
    let workspace_id = match records.first() {
        Some(first) => {
            // Repair: early builds bound the default workspace to the user
            // directory itself, which made its config folders show up as the
            // working directory. Rebind once, unless another workspace
            // already occupies the subfolder.
            let stale = normalize_path_for_compare(Path::new(&first.root_path)) == legacy_root_cmp;
            let occupied = records.iter().any(|record| {
                normalize_path_for_compare(Path::new(&record.root_path)) == workspace_dir_cmp
            });
            if stale && !occupied {
                fs::create_dir_all(&workspace_dir)?;
                // Store the same plain, canonical spelling every workspace
                // entry point compares against. A raw `canonicalize()` keeps
                // the Windows `\\?\` verbatim prefix and the identity check
                // then rejects every nested file in the workspace.
                let root =
                    wunder_server::local_bootstrap::normalize_local_workspace_path(&workspace_dir);
                let mut record = first.clone();
                record.root_path = root.to_string_lossy().into_owned();
                record.updated_at = now_ts();
                storage.upsert_workspace(&record)?;
                state
                    .workspace
                    .register_workspace_root(&record.workspace_id, &record.root_path);
            }
            first.workspace_id.clone()
        }
        None => {
            fs::create_dir_all(&workspace_dir)?;
            // Plain canonical spelling (no Windows `\\?\` prefix), matching
            // what `normalize_local_workspace_path` produces for every stored
            // root and every containment check.
            let root =
                wunder_server::local_bootstrap::normalize_local_workspace_path(&workspace_dir);
            let now = now_ts();
            let record = wunder_server::storage::WorkspaceRecord {
                workspace_id: format!("ws_{}", uuid::Uuid::new_v4().simple()),
                user_id: user_id.to_string(),
                name: DEFAULT_WORKSPACE_NAME.to_string(),
                root_path: root.to_string_lossy().into_owned(),
                icon: "folder".to_string(),
                color: "blue".to_string(),
                sort_index: 0,
                created_at: now,
                updated_at: now,
            };
            storage.upsert_workspace(&record)?;
            state
                .workspace
                .register_workspace_root(&record.workspace_id, &record.root_path);
            record.workspace_id
        }
    };
    // Reattach orphan threads page by page, then rescan from the top: bound
    // rows no longer count as orphans, so the scan strictly shrinks. Skip the
    // walk entirely once a previous launch completed it.
    const PAGE: i64 = 200;
    while !already_migrated {
        let mut orphans = Vec::new();
        let mut offset = 0i64;
        loop {
            let (records, total) = storage.list_chat_sessions(user_id, None, None, offset, PAGE)?;
            let page = records.len();
            for record in records {
                if record.workspace_id.is_none() {
                    orphans.push(record);
                    if orphans.len() >= PAGE as usize {
                        break;
                    }
                }
            }
            offset += page as i64;
            if page == 0 || offset >= total || orphans.len() >= PAGE as usize {
                break;
            }
        }
        if orphans.is_empty() {
            break;
        }
        let now = now_ts();
        for mut record in orphans {
            record.workspace_id = Some(workspace_id.clone());
            record.updated_at = now;
            state.storage.upsert_chat_session(&record)?;
        }
    }
    if !already_migrated {
        state.user_store.set_meta(&migrated_key, "1")?;
    }
    Ok(())
}

/// Merge historic workspace rows which name the same real folder using
/// different serialized paths (most commonly Windows `\\?\\` versus the plain
/// canonical path).  桌面版 and 命令行 share this database, so leaving both rows
/// splits the same project in the desktop sidebar and causes new CLI threads
/// to land under a second id. Keep the first row in sidebar order as the stable
/// id and move all threads before deleting its duplicate. Runtime root bindings
/// are process-local and must be restored on every startup.
fn migrate_workspace_path_identity(state: &AppState, user_id: &str) -> Result<()> {
    let migration_key = format!(
        "desktop_workspace_path_identity_migration:{DESKTOP_WORKSPACE_IDENTITY_MIGRATION_VERSION}:{user_id}"
    );
    let storage = state.storage.as_ref();
    if state.user_store.get_meta(&migration_key)?.as_deref() == Some("1") {
        for record in storage.list_workspaces(user_id)? {
            state
                .workspace
                .register_workspace_root(&record.workspace_id, &record.root_path);
        }
        return Ok(());
    }
    let records = storage.list_workspaces(user_id)?;
    let mut canonical_by_key: HashMap<String, String> = HashMap::new();
    // Remove duplicate identities before rewriting roots: otherwise changing a
    // legacy row to the plain spelling can collide with the already canonical
    // row's unique `(user_id, root_path)` index.
    for record in &records {
        let identity = wunder_server::local_bootstrap::local_workspace_identity_key(Path::new(
            &record.root_path,
        ));
        if let Some(keeper) = canonical_by_key.get(&identity).cloned() {
            storage.reassign_chat_sessions_workspace(
                user_id,
                &record.workspace_id,
                &keeper,
                now_ts(),
            )?;
            storage.delete_workspace(user_id, &record.workspace_id)?;
            state
                .workspace
                .unregister_workspace_root(&record.workspace_id);
        }
        canonical_by_key
            .entry(identity)
            .or_insert_with(|| record.workspace_id.clone());
    }
    for mut record in storage.list_workspaces(user_id)? {
        let normalized_root = wunder_server::local_bootstrap::normalize_local_workspace_path(
            Path::new(&record.root_path),
        );
        let normalized_path = normalized_root.to_string_lossy().into_owned();
        if record.root_path != normalized_path {
            record.root_path = normalized_path;
            record.updated_at = now_ts();
            storage.upsert_workspace(&record)?;
        }
        state
            .workspace
            .register_workspace_root(&record.workspace_id, &record.root_path);
    }
    state.user_store.set_meta(&migration_key, "1")?;
    Ok(())
}

fn migrate_desktop_local_agent_approval_modes(state: &AppState, user_id: &str) -> Result<()> {
    let migration_key = format!(
        "desktop_approval_mode_migration:{DESKTOP_APPROVAL_MODE_MIGRATION_VERSION}:{user_id}"
    );
    if state.user_store.get_meta(&migration_key)?.as_deref() == Some("1") {
        return Ok(());
    }

    // v1 treated only empty/auto_edit as legacy defaults. Desktop had no
    // permission selector, so any `suggest` on disk was likewise a fallback
    // the shell wrote, never a deliberate choice: v2 folds it into full_auto
    // as well. A mode picked in the (now visible) selector survives, because
    // this marker has already been set.
    for mut record in state.user_store.list_user_agents(user_id)? {
        let normalized = record.approval_mode.trim().to_ascii_lowercase();
        if !(normalized.is_empty()
            || matches!(normalized.as_str(), "auto_edit" | "auto-edit" | "suggest"))
        {
            continue;
        }
        record.approval_mode = "full_auto".to_string();
        record.updated_at = now_ts();
        state.user_store.upsert_user_agent(&record)?;
    }

    let default_agent_key = format!("default_agent:{user_id}");
    if let Some(raw) = state.user_store.get_meta(&default_agent_key)? {
        let cleaned = raw.trim();
        if let Ok(mut payload) = serde_json::from_str::<serde_json::Value>(cleaned) {
            let approval_mode = payload
                .get("approval_mode")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase();
            let legacy_mode = approval_mode.is_empty()
                || approval_mode == "auto_edit"
                || approval_mode == "auto-edit"
                || approval_mode == "suggest";
            if let (true, Some(object)) = (legacy_mode, payload.as_object_mut()) {
                object.insert(
                    "approval_mode".to_string(),
                    serde_json::Value::String("full_auto".to_string()),
                );
                state
                    .user_store
                    .set_meta(&default_agent_key, &serde_json::to_string(object)?)?;
            }
        }
    }
    state.user_store.set_meta(&migration_key, "1")?;
    Ok(())
}

fn resolve_maybe_relative_path(raw: &str, repo_root: &Path, workspace_root: &Path) -> PathBuf {
    let cleaned = raw.trim();
    if cleaned.is_empty() {
        return repo_root.to_path_buf();
    }
    let path = PathBuf::from(cleaned);
    if path.is_absolute() {
        return path;
    }
    let workspace_candidate = workspace_root.join(&path);
    if workspace_candidate.exists() {
        return workspace_candidate;
    }
    repo_root.join(path)
}

fn is_legacy_eva_skills_path(raw: &str) -> bool {
    let normalized = raw.replace('\\', "/").to_ascii_lowercase();
    let trimmed = normalized.trim();
    trimmed == "eva_skills" || trimmed == "./eva_skills" || trimmed.ends_with("/eva_skills")
}

fn dedupe_paths(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    let mut output = Vec::new();
    for path in paths {
        let key = path.to_string_lossy().to_string().to_lowercase();
        if key.trim().is_empty() || !seen.insert(key) {
            continue;
        }
        output.push(path);
    }
    output
}

fn dedupe_strings(values: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut output = Vec::new();
    for value in values {
        let cleaned = value.trim();
        if cleaned.is_empty() {
            continue;
        }
        let key = cleaned.to_ascii_lowercase();
        if !seen.insert(key) {
            continue;
        }
        output.push(cleaned.to_string());
    }
    output
}

fn startup_timing_enabled() -> bool {
    match std::env::var("WUNDER_STARTUP_TIMING")
        .ok()
        .map(|value| value.trim().to_ascii_lowercase())
    {
        Some(value) if matches!(value.as_str(), "1" | "true" | "on" | "yes") => true,
        Some(value) if matches!(value.as_str(), "0" | "false" | "off" | "no") => false,
        Some(_) => true,
        None => true,
    }
}

fn startup_elapsed_ms(started: Instant) -> f64 {
    started.elapsed().as_secs_f64() * 1000.0
}

fn log_startup_segment(
    enabled: bool,
    scope: &str,
    segment: &str,
    started: Instant,
    startup_boot: Instant,
) {
    // 同一段耗时也交给壳进程注册的 sink：桌面版据此更新启动横幅并写入启动日志。
    // 放在 enabled 判断之前，关掉本函数自己的日志也不影响横幅。
    wunder_server::startup_probe::point(segment, startup_elapsed_ms(started));
    if !enabled {
        return;
    }
    record_startup_line(&format!(
        "[startup][{scope}] segment={segment} elapsed_ms={:.1} total_ms={:.1}",
        startup_elapsed_ms(started),
        startup_elapsed_ms(startup_boot),
    ));
}

fn log_startup_point(enabled: bool, scope: &str, point: &str, startup_boot: Instant) {
    if !enabled {
        return;
    }
    record_startup_line(&format!(
        "[startup][{scope}] point={point} total_ms={:.1}",
        startup_elapsed_ms(startup_boot),
    ));
}

/// 桌面版 是 GUI 进程，`info!` 在桌面形态没有 subscriber、`eprintln!` 也没有控制台，
/// 启动耗时因此无从查看——用户只能体感"很久"。这里把桌面启动里程碑同时写进
/// `<home>/logs/startup.log`（按大小轮换，单次启动几十行），报障时直接取该文件。
fn record_startup_line(line: &str) {
    info!("{line}");
    eprintln!("{line}");
    use std::io::Write;
    static LOG_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let Ok(_guard) = LOG_LOCK.lock() else {
        return;
    };
    let home = wunder_server::local_bootstrap::resolve_home_from_env_or_user();
    let dir = home.join("logs");
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let path = dir.join("startup.log");
    // 单文件上限避免长期积累；只保留上一轮，足够定位一次启动。
    if std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0) > 512 * 1024 {
        let _ = std::fs::rename(&path, dir.join("startup.prev.log"));
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let stamp = chrono::Local::now().format("%Y-%m-%dT%H:%M:%S%.3f");
        let _ = writeln!(file, "{stamp} {line}");
    }
}

fn now_ts() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs_f64())
        .unwrap_or(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};

    #[test]
    fn locale_maps_to_supported_language() {
        // 中文环境（含繁体、带修饰、带编码）统一落到 zh-CN。
        for raw in ["zh_CN.UTF-8", "zh", "zh-Hans-CN", "zh_TW", "zh_CN:en_US"] {
            assert_eq!(language_from_locale(raw), Some("zh-CN"), "{raw}");
        }
        // 其余语言一律 en-US：界面只有中英两套文案。
        for raw in ["en_US.UTF-8", "de_DE", "ja_JP.UTF-8", "fr"] {
            assert_eq!(language_from_locale(raw), Some("en-US"), "{raw}");
        }
        // locale 修饰符不影响主语言判定。
        assert_eq!(language_from_locale("en_US.UTF-8@euro"), Some("en-US"));
        // 未设置 / 无语言信息的 locale 返回 None，继续看下一个来源。
        for raw in ["", "   ", "C", "C.UTF-8", "POSIX"] {
            assert_eq!(language_from_locale(raw), None, "{raw}");
        }
    }

    #[test]
    fn default_temp_root_lives_under_wunder_home_temp() {
        let home = PathBuf::from("/tmp/wunder-home");
        assert_eq!(
            resolve_temp_root(None, &home).expect("default temp root"),
            home.join("temp")
        );
    }

    #[test]
    fn legacy_temp_dirs_merge_into_the_temp_root() {
        let root = std::env::temp_dir().join(format!(
            "wunder-desktop-temp-migrate-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let home = root.join("home");
        let temp = home.join("temp");
        fs::create_dir_all(home.join("desktop_control/session-a")).expect("legacy dir");
        fs::write(home.join("desktop_control/session-a/shot.png"), b"old").expect("legacy file");
        fs::write(home.join("desktop_control/only-legacy.png"), b"old").expect("legacy file");
        fs::create_dir_all(home.join("sessions")).expect("legacy sessions");
        fs::write(home.join("sessions/keep.json"), b"{}").expect("legacy session");
        fs::create_dir_all(temp.join("desktop_control/session-a")).expect("temp dir");
        fs::write(temp.join("desktop_control/session-a/shot.png"), b"new").expect("temp file");

        migrate_legacy_temp_dirs(&home, &temp);

        // The newer destination copy wins; only missing files move.
        assert_eq!(
            fs::read(temp.join("desktop_control/session-a/shot.png")).expect("read"),
            b"new"
        );
        assert!(temp.join("desktop_control/only-legacy.png").is_file());
        assert!(temp.join("sessions/keep.json").is_file());
        assert!(!home.join("desktop_control").exists());
        assert!(!home.join("sessions").exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn explicit_temp_root_is_not_migrated() {
        let root = std::env::temp_dir().join(format!(
            "wunder-desktop-temp-explicit-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let home = root.join("home");
        let temp = root.join("scratch");
        fs::create_dir_all(home.join("desktop_control")).expect("legacy dir");
        fs::write(home.join("desktop_control/shot.png"), b"old").expect("legacy file");
        fs::create_dir_all(&temp).expect("temp dir");

        migrate_legacy_temp_dirs(&home, &temp);

        assert!(home.join("desktop_control/shot.png").is_file());
        assert!(!temp.join("desktop_control").exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn apply_desktop_defaults_keeps_channels_available() {
        let mut config = Config::default();
        let workspace_root = PathBuf::from("/tmp/wunder-work");
        let temp_root = PathBuf::from("/tmp/wunder-temp");
        let repo_root = PathBuf::from("/tmp/wunder-repo");
        let container_roots = HashMap::new();
        let defaults = DesktopDefaultsInput {
            desktop_token: "desktop-token",
            container_roots: &container_roots,
            language: "",
        };

        apply_desktop_defaults(
            &mut config,
            &workspace_root,
            &temp_root,
            &repo_root,
            defaults,
        );

        assert!(config.channels.enabled);
        assert_eq!(PathBuf::from(&config.workspace.root), workspace_root);
        assert!(config.channels.outbox.worker_enabled);
        assert!(!config.gateway.enabled);
        assert!(config.cron.enabled);
        let virtual_model = config.llm.models.get("虚拟模型").expect("virtual model");
        assert_eq!(virtual_model.provider.as_deref(), Some("virtual_replay"));
        assert_eq!(virtual_model.max_context, Some(131_072));
    }

    #[test]
    fn desktop_token_identity_reuses_only_valid_matching_records() {
        let now = 100.0;
        let record = UserTokenRecord {
            token: "desktop-token".to_string(),
            user_id: "desktop-user".to_string(),
            session_scope: "desktop".to_string(),
            family_id: None,
            expires_at: now + 1.0,
            created_at: now - 1.0,
            last_used_at: now - 1.0,
        };

        assert!(desktop_token_matches_identity(
            Some(&record),
            "desktop-user",
            "desktop",
            now
        ));
        assert!(!desktop_token_matches_identity(
            Some(&record),
            "other-user",
            "desktop",
            now
        ));
        assert!(!desktop_token_matches_identity(
            Some(&record),
            "desktop-user",
            "desktop",
            now + 1.0
        ));
    }

    #[test]
    fn apply_desktop_defaults_restores_controller_capture_precision() {
        let mut config = Config::default();
        config.tools.desktop_control.norm_width = 768;
        config.tools.desktop_control.norm_height = 768;
        let workspace_root = PathBuf::from("/tmp/wunder-work");
        let temp_root = PathBuf::from("/tmp/wunder-temp");
        let repo_root = PathBuf::from("/tmp/wunder-repo");
        let container_roots = HashMap::new();
        let defaults = DesktopDefaultsInput {
            desktop_token: "desktop-token",
            container_roots: &container_roots,
            language: "",
        };

        apply_desktop_defaults(
            &mut config,
            &workspace_root,
            &temp_root,
            &repo_root,
            defaults,
        );

        assert_eq!(config.tools.desktop_control.norm_width, 1000);
        assert_eq!(config.tools.desktop_control.norm_height, 1000);
    }

    #[test]
    fn load_desktop_settings_recovers_from_backup_when_primary_is_invalid() {
        let root = std::env::temp_dir().join(format!(
            "wunder-desktop-settings-recover-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let settings_path = root.join("config/desktop.settings.json");
        fs::create_dir_all(settings_path.parent().expect("settings parent"))
            .expect("create settings dir");
        fs::write(&settings_path, "{").expect("write invalid settings");
        fs::write(
            desktop_settings_backup_path(&settings_path),
            r#"{"workspace_root":"workspace","desktop_token":"backup-token","updated_at":1.0}"#,
        )
        .expect("write backup settings");

        let settings = load_desktop_settings(&settings_path).expect("load recovered settings");

        assert_eq!(settings.desktop_token, "backup-token");
        assert_eq!(settings.workspace_root, "workspace");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn load_desktop_settings_uses_defaults_when_invalid_primary_has_no_backup() {
        let root = std::env::temp_dir().join(format!(
            "wunder-desktop-settings-default-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let settings_path = root.join("config/desktop.settings.json");
        fs::create_dir_all(settings_path.parent().expect("settings parent"))
            .expect("create settings dir");
        fs::write(&settings_path, "{").expect("write invalid settings");

        let settings = load_desktop_settings(&settings_path).expect("load default settings");

        assert_eq!(settings.workspace_root, "");
        assert!(!settings.desktop_token.trim().is_empty());
        assert!(!settings_path.exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn desktop_workspace_root_uses_home_workspace_for_default_and_legacy_seed() {
        let home = std::env::temp_dir()
            .join("desktop-workspace-fixture")
            .join("home/.wunder");

        assert_eq!(
            resolve_workspace_root(None, "", &home).expect("resolve default workspace"),
            home.join("workspace")
        );
        assert_eq!(
            resolve_workspace_root(None, "./config/data/workspaces", &home)
                .expect("migrate legacy workspace seed"),
            home.join("workspace")
        );
        assert_eq!(
            resolve_workspace_root(
                None,
                "${WUNDER_WORKSPACE_ROOT:-./config/data/workspaces}",
                &home,
            )
            .expect("migrate unexpanded legacy workspace seed"),
            home.join("workspace")
        );
        assert_eq!(
            resolve_workspace_root(None, "config\\data\\workspaces\\local_user", &home)
                .expect("migrate legacy scoped workspace seed"),
            home.join("workspace")
        );
    }

    #[test]
    fn desktop_workspace_root_preserves_explicit_user_selection() {
        let fixture = std::env::temp_dir().join("desktop-workspace-fixture");
        let home = fixture.join("home/.wunder");
        let custom = fixture.join("custom-workspace");

        assert_eq!(
            resolve_workspace_root(None, custom.to_string_lossy().as_ref(), &home)
                .expect("keep absolute setting"),
            custom
        );
        assert_eq!(
            resolve_workspace_root(None, "custom-workspace", &home).expect("keep relative setting"),
            home.join("custom-workspace")
        );
        assert_eq!(
            resolve_workspace_root(None, "config/data/workspaces/custom", &home)
                .expect("keep relative setting beneath legacy root"),
            home.join("config/data/workspaces/custom")
        );
        assert_eq!(
            resolve_workspace_root(Some(&custom), "./config/data/workspaces", &home)
                .expect("prefer explicit command-line workspace"),
            custom
        );
    }

    #[test]
    fn desktop_workspace_root_recovers_from_repository_target_workspace() {
        let fixture = std::env::temp_dir().join(format!(
            "desktop-workspace-build-root-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let repository = fixture.join("repository");
        let workspace = repository
            .join("target")
            .join("native-smoke-stack")
            .join("workspace");
        let home = fixture.join("home/.wunder");
        fs::create_dir_all(&workspace).expect("create build workspace");
        fs::create_dir_all(repository.join(".git")).expect("create repository marker");

        assert_eq!(
            resolve_workspace_root(None, workspace.to_string_lossy().as_ref(), &home)
                .expect("recover transient build workspace"),
            home.join("workspace")
        );

        let _ = fs::remove_dir_all(&fixture);
    }

    #[test]
    fn save_desktop_settings_replaces_primary_and_keeps_backup() {
        let root = std::env::temp_dir().join(format!(
            "wunder-desktop-settings-save-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let settings_path = root.join("config/desktop.settings.json");
        fs::create_dir_all(settings_path.parent().expect("settings parent"))
            .expect("create settings dir");
        fs::write(
            &settings_path,
            r#"{"workspace_root":"old","desktop_token":"old-token","updated_at":1.0}"#,
        )
        .expect("write old settings");
        let settings = DesktopSettings {
            workspace_root: "new".to_string(),
            desktop_token: "new-token".to_string(),
            ..DesktopSettings::default()
        };

        save_desktop_settings(&settings_path, &settings).expect("save settings");

        let primary = load_desktop_settings(&settings_path).expect("load primary settings");
        let backup = load_desktop_settings(&desktop_settings_backup_path(&settings_path))
            .expect("load backup");
        assert_eq!(primary.desktop_token, "new-token");
        assert_eq!(primary.workspace_root, "new");
        assert_eq!(backup.desktop_token, "old-token");
        assert_eq!(backup.workspace_root, "old");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn desktop_settings_need_save_ignores_updated_at_noop() {
        let root = std::env::temp_dir().join(format!(
            "wunder-desktop-settings-noop-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let settings_path = root.join("config/desktop.settings.json");
        fs::create_dir_all(settings_path.parent().expect("settings parent"))
            .expect("create settings dir");
        let before = DesktopSettings {
            desktop_token: "token".to_string(),
            updated_at: 1.0,
            ..DesktopSettings::default()
        };

        // 文件还不存在：首次启动必须落一份。
        assert!(desktop_settings_need_save(&settings_path, &before, &before));

        save_desktop_settings(&settings_path, &before).expect("save settings");
        let mut after = before.clone();
        after.updated_at = 2.0;
        // 时间戳每次启动都会变，内容一致时不能算变更。
        assert!(!desktop_settings_need_save(&settings_path, &before, &after));

        after.workspace_root = "moved".to_string();
        assert!(desktop_settings_need_save(&settings_path, &before, &after));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn apply_desktop_defaults_keeps_worker_cards_root_empty_without_explicit_config() {
        let root = std::env::temp_dir().join(format!(
            "wunder-desktop-preset-root-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let workspace_root = root.join("workspace");
        let temp_root = root.join("temp");
        let repo_root = root.join("repo");
        let bundled_root = repo_root.join("config/preset_worker_cards");
        fs::create_dir_all(&bundled_root).expect("create bundled preset root");

        let mut config = Config::default();
        let container_roots = HashMap::new();
        let defaults = DesktopDefaultsInput {
            desktop_token: "desktop-token",
            container_roots: &container_roots,
            language: "",
        };

        apply_desktop_defaults(
            &mut config,
            &workspace_root,
            &temp_root,
            &repo_root,
            defaults,
        );

        assert!(config.user_agents.worker_cards_root.trim().is_empty());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn apply_desktop_defaults_respects_explicit_worker_cards_root() {
        let root = std::env::temp_dir().join(format!(
            "wunder-desktop-preset-root-prefer-bundled-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let workspace_root = root.join("workspace");
        let temp_root = root.join("temp");
        let repo_root = root.join("repo");
        let bundled_root = repo_root.join("config/preset_worker_cards");
        let configured_sparse_root = workspace_root.join("custom-preset-cards");

        fs::create_dir_all(&bundled_root).expect("create bundled preset root");
        fs::create_dir_all(&configured_sparse_root).expect("create sparse preset root");
        fs::write(bundled_root.join("preset-a.worker-card.json"), "{}")
            .expect("write bundled preset a");
        fs::write(bundled_root.join("preset-b.worker-card.json"), "{}")
            .expect("write bundled preset b");
        fs::write(bundled_root.join("preset-c.worker-card.json"), "{}")
            .expect("write bundled preset c");
        fs::write(
            configured_sparse_root.join("preset-only.worker-card.json"),
            "{}",
        )
        .expect("write sparse preset");

        let mut config = Config::default();
        config.user_agents.worker_cards_root = configured_sparse_root.to_string_lossy().to_string();
        let container_roots = HashMap::new();
        let defaults = DesktopDefaultsInput {
            desktop_token: "desktop-token",
            container_roots: &container_roots,
            language: "",
        };

        apply_desktop_defaults(
            &mut config,
            &workspace_root,
            &temp_root,
            &repo_root,
            defaults,
        );

        assert_eq!(
            PathBuf::from(&config.user_agents.worker_cards_root),
            configured_sparse_root
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn normalize_desktop_container_roots_uses_isolated_defaults() {
        let workspace_root = PathBuf::from("/tmp/wunder-work");
        let app_dir = PathBuf::from("/tmp/wunder-app");
        let roots =
            normalize_desktop_container_roots(&HashMap::new(), &workspace_root, &app_dir, "alice");

        let user_root = roots
            .get(&USER_PRIVATE_CONTAINER_ID)
            .expect("user root should exist");
        let container_one_root = roots.get(&1).expect("container 1 root should exist");

        assert_eq!(
            user_root,
            &workspace_root.join("alice").to_string_lossy().to_string()
        );
        assert_eq!(
            container_one_root,
            &workspace_root
                .join("alice__c__1")
                .to_string_lossy()
                .to_string()
        );
        assert_ne!(user_root, container_one_root);
    }

    #[test]
    fn normalize_desktop_container_roots_ignores_shared_workspace_root_mapping() {
        let workspace_root = PathBuf::from("/tmp/wunder-work");
        let app_dir = PathBuf::from("/tmp/wunder-app");
        let mut source = HashMap::new();
        source.insert(1, workspace_root.to_string_lossy().to_string());
        source.insert(
            2,
            workspace_root
                .join("alice__c__1")
                .to_string_lossy()
                .to_string(),
        );

        let roots = normalize_desktop_container_roots(&source, &workspace_root, &app_dir, "alice");

        let container_one_root = roots.get(&1).expect("container 1 root should exist");
        let container_two_root = roots.get(&2).expect("container 2 root should exist");

        assert_eq!(
            container_one_root,
            &workspace_root
                .join("alice__c__1")
                .to_string_lossy()
                .to_string()
        );
        assert_eq!(
            container_two_root,
            &workspace_root
                .join("alice__c__2")
                .to_string_lossy()
                .to_string()
        );
        assert_ne!(Path::new(container_one_root), Path::new(container_two_root));
    }

    #[test]
    fn embedded_supplement_roots_prefers_shared_home() {
        let home = PathBuf::from("/tmp/shared-profile");
        let app_dir = PathBuf::from("/tmp/wunder-mount/usr/bin");
        let appimage_dir = PathBuf::from("/tmp/image-fixture");
        let sidecar = Some(appimage_dir.clone());

        let roots = wunder_server::local_bootstrap::supplement::roots(&home, &app_dir, sidecar);
        assert_eq!(
            roots,
            vec![home.clone(), app_dir.clone(), appimage_dir.clone()]
        );

        // A duplicate AppImage root (or no AppImage at all) must not be added twice.
        assert_eq!(
            wunder_server::local_bootstrap::supplement::roots(
                &home,
                &app_dir,
                Some(app_dir.clone())
            ),
            vec![home.clone(), app_dir.clone()]
        );
        assert_eq!(
            wunder_server::local_bootstrap::supplement::roots(&home, &app_dir, None),
            vec![home, app_dir]
        );
    }

    #[test]
    fn resolve_embedded_python_bin_finds_supplement_in_app_dir() {
        let root = std::env::temp_dir().join(format!(
            "wunder-desktop-python-supplement-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let python_bin = if cfg!(windows) {
            root.join("opt/python/python.exe")
        } else {
            root.join("opt/python/bin/python3")
        };
        fs::create_dir_all(python_bin.parent().expect("python parent")).expect("create python dir");
        fs::write(&python_bin, "").expect("create python stub");

        let resolved = resolve_embedded_python_bin(&root).expect("embedded python should resolve");
        assert_eq!(resolved, python_bin);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn resolve_embedded_rg_bin_finds_supplement_beside_appimage() {
        let root = std::env::temp_dir().join(format!(
            "wunder-desktop-rg-supplement-{}",
            uuid::Uuid::new_v4().simple()
        ));
        // Simulate the AppImage layout: the executable lives on a read-only
        // mount while the supplement archive was extracted beside the image.
        let app_dir = root.join("mount/usr/bin");
        let appimage_dir = root.join("apps");
        let image_file = appimage_dir.join("wunder-slint.AppImage");
        fs::create_dir_all(&app_dir).expect("create mount dir");
        fs::create_dir_all(&appimage_dir).expect("create apps dir");
        fs::write(&image_file, "").expect("create appimage stub");
        let rg_bin = if cfg!(windows) {
            appimage_dir.join("opt/rg/bin/rg.exe")
        } else {
            appimage_dir.join("opt/rg/bin/rg")
        };
        fs::create_dir_all(rg_bin.parent().expect("rg parent")).expect("create rg dir");
        fs::write(&rg_bin, "").expect("create rg stub");

        let roots = wunder_server::local_bootstrap::supplement::roots(
            &root.join("profile"),
            &app_dir,
            Some(appimage_dir.clone()),
        );
        assert!(roots.contains(&appimage_dir));
        assert_eq!(
            wunder_server::local_bootstrap::supplement::find_tool(
                &roots,
                wunder_server::local_bootstrap::supplement::Tool::Rg
            ),
            Some(rg_bin)
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn runtime_tool_statuses_labels_embedded_git_and_rg() {
        let root = std::env::temp_dir().join(format!(
            "wunder-desktop-tool-status-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let app_dir = root.join("app");
        let exe = if cfg!(windows) { ".exe" } else { "" };
        let python_bin = app_dir.join(if cfg!(windows) {
            "opt/python/python.exe"
        } else {
            "opt/python/bin/python3"
        });
        let git_bin = app_dir.join(format!("opt/git/cmd/git{exe}"));
        let rg_bin = app_dir.join(format!("opt/rg/rg{exe}"));
        fs::create_dir_all(python_bin.parent().expect("python parent")).expect("create python dir");
        fs::write(&python_bin, "").expect("create python stub");
        fs::create_dir_all(git_bin.parent().expect("git parent")).expect("create git dir");
        fs::write(&git_bin, "").expect("create git stub");
        fs::create_dir_all(rg_bin.parent().expect("rg parent")).expect("create rg dir");
        fs::write(&rg_bin, "").expect("create rg stub");

        let settings = DesktopSettings::default();
        let statuses = runtime_tool_statuses(&settings, &app_dir);
        let git = statuses
            .iter()
            .find(|entry| entry.tool == "git")
            .expect("git status");
        assert_eq!(git.source, "embedded");
        assert_eq!(git.effective, git_bin.to_string_lossy());
        let rg = statuses
            .iter()
            .find(|entry| entry.tool == "rg")
            .expect("rg status");
        assert_eq!(rg.source, "embedded");
        assert_eq!(rg.effective, rg_bin.to_string_lossy());
        let python = statuses
            .iter()
            .find(|entry| entry.tool == "python")
            .expect("python status");
        assert_eq!(python.source, "embedded");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn runtime_tool_statuses_prefers_configured_paths() {
        let root = std::env::temp_dir().join(format!(
            "wunder-desktop-custom-tool-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let app_dir = root.join("app");
        fs::create_dir_all(&app_dir).expect("create app dir");
        let python_bin = root.join(if cfg!(windows) {
            "my-python.exe"
        } else {
            "my-python"
        });
        let git_bin = root.join(if cfg!(windows) {
            "my-git.exe"
        } else {
            "my-git"
        });
        let rg_bin = root.join(if cfg!(windows) { "my-rg.exe" } else { "my-rg" });
        let ffmpeg_bin = root.join(if cfg!(windows) {
            "my-ffmpeg.exe"
        } else {
            "my-ffmpeg"
        });
        let browser_bin = root.join(if cfg!(windows) {
            "my-browser.exe"
        } else {
            "my-browser"
        });
        let shell_bin = root.join(if cfg!(windows) {
            "my-shell.exe"
        } else {
            "my-shell"
        });
        let node_bin = root.join(if cfg!(windows) {
            "my-node.exe"
        } else {
            "my-node"
        });
        let bash_bin = root.join(if cfg!(windows) {
            "my-bash.exe"
        } else {
            "my-bash"
        });
        fs::write(&python_bin, "").expect("create python stub");
        fs::write(&git_bin, "").expect("create git stub");
        fs::write(&rg_bin, "").expect("create rg stub");
        fs::write(&ffmpeg_bin, "").expect("create ffmpeg stub");
        fs::write(&browser_bin, "").expect("create browser stub");
        fs::write(&shell_bin, "").expect("create shell stub");
        fs::write(&node_bin, "").expect("create node stub");
        fs::write(&bash_bin, "").expect("create bash stub");

        let mut settings = DesktopSettings::default();
        settings.python_path = python_bin.to_string_lossy().into_owned();
        settings.git_path = git_bin.to_string_lossy().into_owned();
        settings.rg_path = rg_bin.to_string_lossy().into_owned();
        settings.ffmpeg_path = ffmpeg_bin.to_string_lossy().into_owned();
        settings.browser_path = browser_bin.to_string_lossy().into_owned();
        settings.shell_path = shell_bin.to_string_lossy().into_owned();
        settings.node_path = node_bin.to_string_lossy().into_owned();
        settings.bash_path = bash_bin.to_string_lossy().into_owned();
        let statuses = runtime_tool_statuses(&settings, &app_dir);
        for entry in &statuses {
            assert_eq!(
                entry.source, "custom",
                "{} should use the configured path",
                entry.tool
            );
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn syntax_host_statuses_fall_back_without_hiding_broken_paths() {
        let root = std::env::temp_dir().join(format!(
            "wunder-desktop-syntax-host-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let app_dir = root.join("app");
        fs::create_dir_all(&app_dir).expect("create app dir");
        let node_bin = root.join(if cfg!(windows) { "node.exe" } else { "node" });
        fs::write(&node_bin, "").expect("create node stub");

        let mut broken = DesktopSettings::default();
        broken.node_path = root.join("gone-node").to_string_lossy().into_owned();
        let statuses = runtime_tool_statuses(&broken, &app_dir);
        let node = statuses
            .iter()
            .find(|entry| entry.tool == "node")
            .expect("node status");
        // 填错的路径必须报 invalid 并留空 effective：悄悄换成自动探测出来的
        // 另一个 node，界面就会说「在用你选的这个」，而实际不是。
        assert_eq!(node.source, "invalid");
        assert!(node.effective.is_empty());

        let mut custom = DesktopSettings::default();
        custom.node_path = node_bin.to_string_lossy().into_owned();
        let statuses = runtime_tool_statuses(&custom, &app_dir);
        let node = statuses
            .iter()
            .find(|entry| entry.tool == "node")
            .expect("node status");
        assert_eq!(node.source, "custom");
        assert_eq!(node.effective, node_bin.to_string_lossy());

        // 留空则跟随引擎探测：宿主自带、随包发布、或这台机器上确实没有。
        let statuses = runtime_tool_statuses(&DesktopSettings::default(), &app_dir);
        for tool in ["node", "bash"] {
            let entry = statuses
                .iter()
                .find(|entry| entry.tool == tool)
                .expect("syntax host status");
            assert!(
                matches!(entry.source.as_str(), "system" | "embedded" | "missing"),
                "{tool} source should come from detection, got {}",
                entry.source
            );
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn seed_desktop_config_uses_repo_preconfig_when_missing() {
        let root = std::env::temp_dir().join(format!(
            "wunder-desktop-seed-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let app_dir = root.join("app");
        let repo_root = root.join("repo");
        let config_path = root.join("home/config/wunder.yaml");
        let docs_dir = repo_root.join("docs/分发");

        fs::create_dir_all(&app_dir).expect("create app dir");
        fs::create_dir_all(&docs_dir).expect("create docs dir");
        fs::write(
            docs_dir.join("预配置文件.yml"),
            "llm:\n  default: seeded_model\n",
        )
        .expect("write preconfig");

        prepare_runtime_config_path(&repo_root, &root.join("home"), &app_dir).expect("seed config");

        let content = fs::read_to_string(&config_path).expect("read config");
        assert!(content.contains("seeded_model"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn seed_desktop_config_keeps_existing_config() {
        let root = std::env::temp_dir().join(format!(
            "wunder-desktop-seed-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let app_dir = root.join("app");
        let repo_root = root.join("repo");
        let config_path = root.join("home/config/wunder.yaml");
        let docs_dir = repo_root.join("docs/分发");

        fs::create_dir_all(&app_dir).expect("create app dir");
        fs::create_dir_all(&docs_dir).expect("create docs dir");
        fs::create_dir_all(config_path.parent().expect("config parent"))
            .expect("create config dir");
        fs::write(&config_path, "llm:\n  default: existing_model\n")
            .expect("write existing config");
        fs::write(
            docs_dir.join("预配置文件.yml"),
            "llm:\n  default: seeded_model\n",
        )
        .expect("write preconfig");

        prepare_runtime_config_path(&repo_root, &root.join("home"), &app_dir).expect("seed config");

        let content = fs::read_to_string(&config_path).expect("read config");
        assert!(content.contains("existing_model"));
        assert!(!content.contains("seeded_model"));

        let _ = fs::remove_dir_all(&root);
    }
}
