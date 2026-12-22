//! Serialized, secret-free projections of desktop configuration.
use super::NativeDesktop;
use crate::runtime::{
    load_desktop_settings, normalize_desktop_container_roots, runtime_tool_statuses,
    save_desktop_settings, RuntimeToolStatus,
};
use anyhow::{anyhow, bail, Result};
use wunder_server::config::{Config, LlmConfig};

#[derive(Clone, Debug)]
pub struct ModelRecord {
    pub key: String,
    pub provider: String,
    /// 图标用的供应商标识：通用接入（`openai_compatible`）会按 base_url /
    /// 模型名补成真实厂商，虚拟模型是 `virtual`，云端条目是 `cloud`。
    pub vendor: String,
    pub model: String,
    pub base_url: String,
    pub model_type: String,
    pub has_api_key: bool,
    pub is_default: bool,
    pub enabled: bool,
    /// Generation and multimodal parameters, projected as editor-ready
    /// strings (empty = unset) so the Slint list model stays plain data.
    pub temperature: String,
    pub timeout_s: String,
    pub max_output: String,
    pub thinking_token_budget: String,
    pub max_rounds: String,
    pub max_context: String,
    pub history_compaction_ratio: String,
    pub reasoning_effort: String,
    pub simulation_speed: String,
    pub support_vision: bool,
    pub support_hearing: bool,
    pub stream_include_usage: bool,
    pub api_mode: String,
    pub tool_call_mode: String,
    pub tts_voice: String,
    pub tts_response_format: String,
    pub tts_speed: String,
    pub tts_instructions: String,
    pub asr_language: String,
    pub asr_response_format: String,
    pub asr_temperature: String,
    pub asr_prompt: String,
    pub image_default_size: String,
    pub image_max_size: String,
    pub image_output_format: String,
    pub image_steps: String,
    pub image_guidance_scale: String,
    pub image_negative_prompt: String,
    pub video_size: String,
    pub video_seconds: String,
    pub video_fps: String,
    pub video_num_frames: String,
    pub video_negative_prompt: String,
    pub video_steps: String,
    pub video_guidance_scale: String,
    pub video_guidance_scale_2: String,
    pub video_boundary_ratio: String,
    pub video_flow_shift: String,
    pub video_frame_interpolation: bool,
    pub video_sync_mode: bool,
    /// 本模型是否为默认子智能体（全局单一席位）。
    pub subagent_enabled: bool,
    /// 该线程同时可运行的子智能体上限，已收敛到 `1..=64`（旧模型按缺省 4
    /// 投影，编辑器里不会出现空值）。
    pub subagent_max_concurrent: String,
}

#[derive(Clone, Debug)]
pub struct DesktopSettings {
    pub workspace_root: String,
    pub language: String,
    pub theme: String,
    pub send_key: String,
    pub font_size: i32,
    /// `cloud` (default) or `github`; empty persisted values read as `cloud`.
    pub update_source: String,
    /// Main-window close behavior: `tray` (default) or `exit`.
    pub close_action: String,
    /// Whether the post-minimize tray notice is shown.
    pub tray_notice_enabled: bool,
    /// Whether the app is registered to start at user login.
    pub autostart_enabled: bool,
    pub python_path: String,
    pub git_path: String,
    pub rg_path: String,
    pub ffmpeg_path: String,
    pub browser_path: String,
    /// `.js`/`.ts` 语法校验用的 node。
    pub node_path: String,
    /// `.sh` 语法校验用的 bash。
    pub bash_path: String,
    pub shell_path: String,
    pub tool_status: Vec<RuntimeToolStatus>,
    pub models: Vec<ModelRecord>,
    /// Stable replay-log ids selectable by the virtual model editor. The log
    /// content stays on disk and never enters the UI projection.
    pub virtual_replay_logs: Vec<String>,
    pub lan: LanSettings,
    pub automation: AutomationSettings,
}

/// Dive 桌面快操（实验功能）的设置投影；密钥只暴露「是否已设置」。
#[derive(Clone, Debug)]
pub struct AutomationSettings {
    pub enabled: bool,
    pub hotkey: String,
    pub brain_model: String,
    pub brain_reasoning_effort: String,
    pub speech_model: String,
    pub voice_check_model: String,
    pub execution_mode: String,
    pub voice_auto_submit: bool,
    pub full_duplex: bool,
    pub manual_voice: bool,
    pub voice_reply: bool,
    pub extra_prompt: String,
    pub wake_word: String,
    pub voice_address_check: bool,
    pub pause_on_user_input: bool,
    pub max_model_calls: usize,
    pub max_plan_steps: usize,
    pub step_settle_ms: u64,
    pub locator_base_url: String,
    pub locator_model: String,
    pub locator_api_key_set: bool,
    pub locator_timeout_ms: u64,
    pub ocr_base_url: String,
    pub ocr_model: String,
    pub ocr_api_key_set: bool,
    pub watch_max_ms: u64,
    pub watch_max_clicks: usize,
}

/// 「自动化」页一次保存的全部字段；空密钥表示保留已存值。
#[derive(Clone, Debug, Default)]
pub struct AutomationEdit<'a> {
    pub enabled: bool,
    pub hotkey: &'a str,
    pub brain_model: &'a str,
    pub brain_reasoning_effort: &'a str,
    pub speech_model: &'a str,
    pub voice_check_model: &'a str,
    pub execution_mode: &'a str,
    pub voice_auto_submit: bool,
    pub full_duplex: bool,
    pub manual_voice: bool,
    pub voice_reply: bool,
    pub extra_prompt: &'a str,
    pub wake_word: &'a str,
    pub voice_address_check: bool,
    pub pause_on_user_input: bool,
    pub max_model_calls: &'a str,
    pub max_plan_steps: &'a str,
    pub step_settle_ms: &'a str,
    pub locator_base_url: &'a str,
    pub locator_model: &'a str,
    pub locator_api_key: &'a str,
    pub locator_api_key_clear: bool,
    pub locator_timeout_ms: &'a str,
    pub ocr_base_url: &'a str,
    pub ocr_model: &'a str,
    pub ocr_api_key: &'a str,
    pub ocr_api_key_clear: bool,
    pub watch_max_ms: &'a str,
    pub watch_max_clicks: &'a str,
}

#[derive(Clone, Debug)]
pub struct LanSettings {
    pub enabled: bool,
    pub peer_id: String,
    pub display_name: String,
    pub listen_host: String,
    pub listen_port: u16,
    pub discovery_port: u16,
    pub peer_count: usize,
    pub peers: Vec<LanPeerRecord>,
}

#[derive(Clone, Debug)]
pub struct LanPeerRecord {
    pub peer_id: String,
    pub display_name: String,
    pub lan_ip: String,
    pub listen_port: u16,
}

/// Editor payload for one model configuration. Every parameter field is an
/// editor string; blank means "keep unset" (or "keep stored secret" for the
/// access key).
#[derive(Default)]
pub struct ModelEdit<'a> {
    /// The key this row is stored under. When `original_key` names an existing
    /// entry and the two differ, the save is a rename.
    pub key: &'a str,
    /// Stored key the editor row belongs to; empty when creating a new model.
    pub original_key: &'a str,
    pub provider: &'a str,
    pub model: &'a str,
    pub base_url: &'a str,
    pub api_key: &'a str,
    pub model_type: &'a str,
    pub temperature: &'a str,
    pub timeout_s: &'a str,
    pub max_output: &'a str,
    pub thinking_token_budget: &'a str,
    pub max_rounds: &'a str,
    pub max_context: &'a str,
    pub history_compaction_ratio: &'a str,
    pub reasoning_effort: &'a str,
    pub simulation_speed: &'a str,
    pub support_vision: bool,
    pub support_hearing: bool,
    pub stream_include_usage: bool,
    pub api_mode: &'a str,
    pub tool_call_mode: &'a str,
    pub tts_voice: &'a str,
    pub tts_response_format: &'a str,
    pub tts_speed: &'a str,
    pub tts_instructions: &'a str,
    pub asr_language: &'a str,
    pub asr_response_format: &'a str,
    pub asr_temperature: &'a str,
    pub asr_prompt: &'a str,
    pub image_default_size: &'a str,
    pub image_max_size: &'a str,
    pub image_output_format: &'a str,
    pub image_steps: &'a str,
    pub image_guidance_scale: &'a str,
    pub image_negative_prompt: &'a str,
    pub video_size: &'a str,
    pub video_seconds: &'a str,
    pub video_fps: &'a str,
    pub video_num_frames: &'a str,
    pub video_negative_prompt: &'a str,
    pub video_steps: &'a str,
    pub video_guidance_scale: &'a str,
    pub video_guidance_scale_2: &'a str,
    pub video_boundary_ratio: &'a str,
    pub video_flow_shift: &'a str,
    pub video_frame_interpolation: bool,
    pub video_sync_mode: bool,
    /// 子智能体能力组：是否把本模型设为默认子智能体（单一席位），以及该线程
    /// 同时可运行的子智能体上限。空串按缺省 4 处理，越界值直接报错。
    pub subagent_enabled: bool,
    pub subagent_max_concurrent: &'a str,
}

impl NativeDesktop {
    /// Switches the selected agent to one of the ten local workspace roots.
    /// A path is accepted directly so desktop users do not need a platform
    /// specific folder picker.
    pub fn save_workspace_binding(
        &self,
        agent_id: &str,
        container_id: i32,
        path: &str,
    ) -> Result<()> {
        let container_id = wunder_server::storage::normalize_sandbox_container_id(container_id);
        let path = std::path::Path::new(path.trim());
        if !path.is_absolute() || path.to_string_lossy().chars().any(char::is_control) {
            bail!("工作目录必须是绝对路径");
        }
        std::fs::create_dir_all(path)?;
        let canonical = path.canonicalize()?;
        let _guard = self
            .settings_lock
            .lock()
            .map_err(|_| anyhow!("配置锁不可用"))?;
        let mut settings = load_desktop_settings(&self.desktop.settings_path)?;
        settings
            .container_roots
            .insert(container_id, canonical.to_string_lossy().into_owned());
        save_desktop_settings(&self.desktop.settings_path, &settings)?;
        let mut record = self
            .runtime
            .block_on(wunder_server::agent_management::owned(
                self.state(),
                self.user_id(),
                agent_id,
            ))?;
        record.sandbox_container_id = container_id;
        if record.agent_id == "__default__" {
            let config =
                wunder_server::default_agent_protocol::default_agent_config_from_record(&record);
            self.state().user_store.set_meta(
                &wunder_server::default_agent_protocol::default_agent_meta_key(self.user_id()),
                &serde_json::to_string(&config)?,
            )?;
        } else {
            self.state().user_store.upsert_user_agent(&record)?;
        }
        self.state()
            .workspace
            .set_container_roots(settings.container_roots.clone());
        let roots = settings.container_roots.clone();
        self.runtime
            .block_on(self.state().config_store.update(|config| {
                config.workspace.container_roots = roots.clone();
            }))?;
        Ok(())
    }

    /// Local roots for every workspace container, ascending by container id.
    /// Container 0 is the user private container; 1-10 are working directories.
    pub fn container_roots(&self) -> Result<Vec<(i32, String)>> {
        let _guard = self
            .settings_lock
            .lock()
            .map_err(|_| anyhow!("配置锁不可用"))?;
        let settings = load_desktop_settings(&self.desktop.settings_path)?;
        let mut roots: Vec<(i32, String)> = settings
            .container_roots
            .iter()
            .map(|(container_id, root)| (*container_id, root.clone()))
            .collect();
        roots.sort_by_key(|(container_id, _)| *container_id);
        Ok(roots)
    }

    pub fn get_desktop_settings(&self) -> Result<DesktopSettings> {
        let _guard = self
            .settings_lock
            .lock()
            .map_err(|_| anyhow!("配置锁不可用"))?;
        let config = self.runtime.block_on(self.state().config_store.get());
        let lan = self.read_lan_settings();
        let persisted = load_desktop_settings(&self.desktop.settings_path).unwrap_or_default();
        Ok(self.ordered_project(
            &config,
            lan,
            (persisted.theme.as_str(), persisted.send_key.as_str()),
            &persisted,
        )?)
    }

    pub fn model_api_key(&self, key: &str) -> Result<Option<String>> {
        let key = key.trim();
        if key.is_empty() || key.starts_with("cloud/") {
            return Ok(None);
        }
        let _guard = self
            .settings_lock
            .lock()
            .map_err(|_| anyhow!("配置锁不可用"))?;
        let config = self.runtime.block_on(self.state().config_store.get());
        Ok(config
            .llm
            .models
            .get(key)
            .and_then(|model| model.api_key.clone())
            .filter(|secret| !secret.is_empty()))
    }

    pub fn last_open_session(&self) -> Option<String> {
        let _guard = self.settings_lock.lock().ok()?;
        load_desktop_settings(&self.desktop.settings_path)
            .ok()
            .map(|settings| settings.last_open_session)
            .filter(|session| !session.trim().is_empty())
    }

    pub fn remember_open_session(&self, session_id: &str) -> Result<()> {
        let session_id = session_id.trim();
        if session_id.is_empty() {
            return Ok(());
        }
        let _guard = self
            .settings_lock
            .lock()
            .map_err(|_| anyhow!("配置锁不可用"))?;
        let mut settings = load_desktop_settings(&self.desktop.settings_path)?;
        if settings.last_open_session == session_id {
            return Ok(());
        }
        settings.last_open_session = session_id.to_string();
        settings.updated_at = super::now_ts();
        save_desktop_settings(&self.desktop.settings_path, &settings)
    }

    /// Persisted UI preferences: accent palette, composer send key, chat font
    /// size, update source and window-close behavior. The Slint shell renders
    /// every accepted value live.
    pub fn save_preferences(
        &self,
        theme: &str,
        send_key: &str,
        font_size: i32,
        update_source: &str,
        close_action: &str,
    ) -> Result<DesktopSettings> {
        let theme = theme.trim();
        // A profile saved before the neutral base stopped following the theme
        // carries a legacy name; it is the same base, so store the current one
        // instead of rejecting a save the user did not trigger on this field.
        let theme = match theme {
            "light" | "eva-orange" => "terracotta",
            other => other,
        };
        let send_key = send_key.trim();
        if !matches!(
            theme,
            "terracotta" | "forest" | "mountain" | "deep-sea" | "minimal" | "tech-blue"
        ) {
            bail!("暂不支持该主题");
        }
        if !matches!(send_key, "enter" | "ctrl_enter" | "none") {
            bail!("发送键设置无效");
        }
        if !(12..=20).contains(&font_size) {
            bail!("字体大小必须在 12 到 20 之间");
        }
        // 未指定（空串）按默认的 GitHub 源保存；只有明确选择云端账号才存
        // `cloud`，这样新装用户的更新开箱可用，不需要先登录。
        let update_source = match update_source.trim() {
            "cloud" => "cloud",
            _ => "github",
        };
        // 未知值按默认的最小化到托盘处理，避免配置被异常值卡死。
        let close_action = match close_action.trim() {
            "exit" => "exit",
            _ => "tray",
        };
        let _guard = self
            .settings_lock
            .lock()
            .map_err(|_| anyhow!("配置锁不可用"))?;
        let mut settings = load_desktop_settings(&self.desktop.settings_path)?;
        settings.theme = theme.to_string();
        settings.send_key = send_key.to_string();
        settings.font_size = font_size;
        settings.update_source = update_source.to_string();
        settings.close_action = close_action.to_string();
        settings.updated_at = super::now_ts();
        save_desktop_settings(&self.desktop.settings_path, &settings)?;
        // Release the settings lock before re-reading through the façade:
        // get_desktop_settings takes the same non-reentrant mutex.
        drop(_guard);
        self.get_desktop_settings()
    }

    /// Persist whether the post-minimize tray notice is shown. The notice
    /// itself toggles this flag, so it stays separate from the settings-page
    /// preferences and never overwrites unrelated fields.
    pub fn set_tray_notice_enabled(&self, enabled: bool) -> Result<()> {
        let _guard = self
            .settings_lock
            .lock()
            .map_err(|_| anyhow!("配置锁不可用"))?;
        let mut settings = load_desktop_settings(&self.desktop.settings_path)?;
        if settings.tray_notice_enabled == enabled {
            return Ok(());
        }
        settings.tray_notice_enabled = enabled;
        settings.updated_at = super::now_ts();
        save_desktop_settings(&self.desktop.settings_path, &settings)
    }

    /// Toggle the per-user login autostart entry and persist the preference.
    /// The OS entry is applied first; if writing it fails the settings file is
    /// left unchanged, and a later settings-save failure rolls the OS entry
    /// back to its previous state.
    pub fn set_autostart_enabled(&self, enabled: bool) -> Result<DesktopSettings> {
        let _guard = self
            .settings_lock
            .lock()
            .map_err(|_| anyhow!("配置锁不可用"))?;
        let mut settings = load_desktop_settings(&self.desktop.settings_path)?;
        let previous = settings.autostart_enabled;
        // Always apply, so enabling also refreshes the executable path after a
        // move and disabling cleans up a stale entry.
        crate::autostart::set_enabled(enabled)?;
        if previous != enabled {
            settings.autostart_enabled = enabled;
            settings.updated_at = super::now_ts();
            if let Err(error) = save_desktop_settings(&self.desktop.settings_path, &settings) {
                let _ = crate::autostart::set_enabled(previous);
                return Err(error);
            }
        }
        drop(_guard);
        self.get_desktop_settings()
    }

    /// Persist the model list display order. Keys missing from the config are
    /// ignored at read time, so a stale order never hides or breaks entries.
    pub fn save_model_order(&self, keys: &[String]) -> Result<()> {
        let mut order = self.navigation_order()?;
        order.models = keys.to_vec();
        self.save_navigation_order(&order)
    }

    /// Reset volatile work state (queues, running turns, temporary projections)
    /// through the shared runtime service. Assets, configuration, files and
    /// history are preserved by definition of the service.
    pub fn reset_work_state(&self) -> Result<wunder_server::ResetWorkStateSummary> {
        let user = self.user_id().to_string();
        self.runtime.block_on(async {
            wunder_server::reset_user_work_state(self.state(), &user, "desktop_reset_work_state")
                .await
        })
    }

    /// Export a secret-free diagnostics bundle (settings, counts, versions) into
    /// `directory` and return the file path. Mirrors the secret-free projection:
    /// no API keys, tokens or absolute remote endpoints are included.
    pub fn export_diagnostics(&self, directory: &std::path::Path) -> Result<std::path::PathBuf> {
        let settings = self.get_desktop_settings()?;
        let agents = self.list_agents().map(|items| items.len()).unwrap_or(0);
        let sessions = self
            .list_sessions(None)
            .map(|items| items.len())
            .unwrap_or(0);
        let cron_jobs = self.list_cron_jobs().map(|items| items.len()).unwrap_or(0);
        let models = settings
            .models
            .iter()
            .map(|model| {
                serde_json::json!({
                    "key": model.key,
                    "provider": model.provider,
                    "model": model.model,
                    "model_type": model.model_type,
                    "is_default": model.is_default,
                })
            })
            .collect::<Vec<_>>();
        let bundle = serde_json::json!({
            "kind": "wunder-desktop-diagnostics",
            "generated_at": chrono::Utc::now().to_rfc3339(),
            "language": settings.language,
            "theme": settings.theme,
            "send_key": settings.send_key,
            "font_size": settings.font_size,
            "counts": {
                "agents": agents,
                "active_sessions": sessions,
                "cron_jobs": cron_jobs,
                "models": models.len(),
            },
            "models": models,
            "lan": {
                "enabled": settings.lan.enabled,
                "peer_id": settings.lan.peer_id,
                "peer_count": settings.lan.peer_count,
            },
        });
        std::fs::create_dir_all(directory)?;
        let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
        let path = directory.join(format!("diagnostics-{stamp}.json"));
        std::fs::write(&path, serde_json::to_vec_pretty(&bundle)?)?;
        Ok(path)
    }

    /// Generate a synthetic stress-test thread through the same bulk writer the
    /// HTTP API and the CLI use. Runs synchronously on the caller's thread (the
    /// shell offloads it); `progress` receives `(done user turns, written items)`
    /// so the UI can project a live status line. One dedicated write connection
    /// keeps the bulk inserts from contending with the runtime's pooled storage.
    pub fn generate_stress_threads(
        &self,
        user_rounds: i64,
        model_rounds: i64,
        count: i64,
        workspace_id: Option<&str>,
        mut progress: impl FnMut(i64, i64, i64) + Send,
    ) -> Result<Vec<wunder_server::storage::StressThreadStats>> {
        wunder_server::validate_stress_params(user_rounds, model_rounds)
            .map_err(|message| anyhow!("{message}"))?;
        const MAX_BATCH_THREADS: i64 = 20;
        if !(1..=MAX_BATCH_THREADS).contains(&count) {
            return Err(anyhow!("压测线程个数必须在 1..={MAX_BATCH_THREADS}"));
        }
        // Settings can be opened before the workspace selector has projected
        // its first frame. Generated local threads must still belong to a
        // work area, otherwise the workspace tree quite correctly hides them.
        let workspace_id = wunder_server::resolve_stress_workspace(
            self.state().storage.as_ref(),
            self.user_id(),
            workspace_id,
        )
        .map_err(|message| anyhow!("{message}"))?;
        let user_id = self.user_id().to_string();
        let db_path = self.runtime.block_on(async {
            let config = self.state().config_store.get().await;
            wunder_server::storage::sqlite_state_database_path(&config.storage)
                .to_string_lossy()
                .into_owned()
        });
        let storage = wunder_server::storage::SqliteStorage::new(db_path);
        let mut stats = Vec::with_capacity(count as usize);
        for index in 1..=count {
            let spec = wunder_server::storage::StressThreadSpec {
                session_id: uuid::Uuid::new_v4().to_string(),
                title: if count == 1 {
                    format!("渲染压测 {user_rounds}×{model_rounds}")
                } else {
                    format!("渲染压测 {user_rounds}×{model_rounds} #{index}")
                },
                workspace_id: Some(workspace_id.clone()),
                user_rounds,
                model_rounds_per_turn: model_rounds,
                seed: None,
                scenario: wunder_server::storage::StressThreadScenario::Complex,
            };
            let current = index;
            stats.push(
                storage.generate_stress_thread(&user_id, &spec, |done, items| {
                    progress(current, done, items);
                })?,
            );
        }
        Ok(stats)
    }

    pub fn save_lan(&self, enabled: bool, display_name: &str) -> Result<DesktopSettings> {
        if display_name.chars().any(char::is_control) || display_name.chars().count() > 80 {
            bail!("内网名称无效");
        }
        let _guard = self
            .settings_lock
            .lock()
            .map_err(|_| anyhow!("配置锁不可用"))?;
        let mut settings = load_desktop_settings(&self.desktop.settings_path)?;
        settings.lan_mesh.enabled = enabled;
        settings.lan_mesh.display_name = display_name.trim().to_string();
        settings.lan_mesh = settings.lan_mesh.normalized();
        save_desktop_settings(&self.desktop.settings_path, &settings)?;
        self.runtime.block_on(
            wunder_server::desktop_lan::manager().apply_settings(settings.lan_mesh.clone()),
        );
        let config = self.runtime.block_on(self.state().config_store.get());
        let persisted = load_desktop_settings(&self.desktop.settings_path).unwrap_or_default();
        Ok(self.ordered_project(
            &config,
            self.read_lan_settings(),
            (persisted.theme.as_str(), persisted.send_key.as_str()),
            &persisted,
        )?)
    }

    fn read_lan_settings(&self) -> LanSettings {
        self.runtime.block_on(async {
            let manager = wunder_server::desktop_lan::manager();
            let settings = manager.settings().await;
            let peers = manager
                .list_peers()
                .await
                .into_iter()
                .map(|peer| LanPeerRecord {
                    peer_id: peer.peer_id,
                    display_name: peer.display_name,
                    lan_ip: peer.lan_ip,
                    listen_port: peer.listen_port,
                })
                .collect::<Vec<_>>();
            LanSettings {
                enabled: settings.enabled,
                peer_id: settings.peer_id,
                display_name: settings.display_name,
                listen_host: settings.listen_host,
                listen_port: settings.listen_port,
                discovery_port: settings.discovery_port,
                peer_count: peers.len(),
                peers,
            }
        })
    }

    /// Provider presets for the model editor dropdown: normalized key plus
    /// its default base URL (empty for the generic compatible provider).
    pub fn provider_presets(&self) -> Vec<(String, String)> {
        wunder_server::llm::PROVIDER_PRESETS
            .iter()
            .map(|(name, url)| ((*name).to_string(), (*url).to_string()))
            .collect()
    }

    pub fn save_model(&self, edit: ModelEdit<'_>) -> Result<DesktopSettings> {
        validate_text(edit.key, 96)?;
        if edit.key.trim().starts_with("cloud/") {
            // `cloud/` 是云端投影条目的保留前缀：本地配置占用后会被当成云端
            // 模型锁定，既不能编辑也不能删除。
            bail!("配置名称不能以 cloud/ 开头");
        }
        validate_text(edit.provider, 128)?;
        validate_text(edit.model, 512)?;
        if edit.base_url.len() > 4096
            || edit.base_url.chars().any(char::is_control)
            || edit.api_key.len() > 8192
            || edit.api_key.chars().any(char::is_control)
        {
            bail!("服务地址或访问密钥无效");
        }
        let kind = edit.model_type.trim();
        if !matches!(
            kind,
            "llm" | "embedding" | "asr" | "tts" | "image" | "video" | "decision"
        ) {
            bail!("模型类型无效");
        }
        let temperature = parse_f32(edit.temperature, "temperature", 0.0, 2.0)?;
        let timeout_s = parse_u64(edit.timeout_s, "超时秒数", 1, u64::MAX)?;
        let max_output = parse_u32(edit.max_output, "最大输出", 1)?;
        let thinking_token_budget = parse_u32(edit.thinking_token_budget, "思考预算", 0)?;
        let max_rounds = parse_u32(edit.max_rounds, "最大轮次", 1)?;
        let max_context = parse_u32(edit.max_context, "上下文长度", 1)?;
        let history_compaction_ratio =
            parse_f32(edit.history_compaction_ratio, "历史压缩阈值比例", 0.1, 1.0)?;
        let reasoning_effort = optional_choice(
            edit.reasoning_effort,
            "思考等级",
            &["none", "minimal", "low", "medium", "high", "xhigh"],
        )?;
        let simulation_speed = optional_choice(
            edit.simulation_speed,
            "模拟速度",
            &["fast", "medium", "slow"],
        )?;
        let tool_call_mode = optional_choice(
            edit.tool_call_mode,
            "工具调用方式",
            &["tool_call", "function_call", "freeform_call"],
        )?;
        let api_mode = optional_choice(
            edit.api_mode,
            "API 模式",
            &["chat_completions", "responses"],
        )?;
        let tts_voice = optional_text(edit.tts_voice, 256)?;
        let tts_response_format =
            optional_choice(edit.tts_response_format, "音频格式", &TTS_FORMATS)?;
        let tts_speed = parse_f32(edit.tts_speed, "语速", 0.25, 4.0)?;
        let tts_instructions = optional_text(edit.tts_instructions, 4096)?;
        let asr_language = optional_text(edit.asr_language, 64)?;
        let asr_response_format =
            optional_choice(edit.asr_response_format, "返回格式", &ASR_FORMATS)?;
        let asr_temperature = parse_f32(edit.asr_temperature, "识别 temperature", 0.0, 2.0)?;
        let asr_prompt = optional_text(edit.asr_prompt, 4096)?;
        let image_default_size = optional_image_size(edit.image_default_size, "默认尺寸")?;
        let image_max_size = optional_image_size(edit.image_max_size, "最大尺寸")?;
        let image_output_format =
            optional_choice(edit.image_output_format, "输出格式", &IMAGE_FORMATS)?;
        let image_steps = parse_u32_range(edit.image_steps, "采样步数", 1, 200)?;
        let image_guidance_scale = parse_f32(edit.image_guidance_scale, "引导系数", 0.0, 20.0)?;
        let image_negative_prompt = optional_text(edit.image_negative_prompt, 4096)?;
        let video_size = optional_text(edit.video_size, 64)?;
        let video_seconds = parse_f32(edit.video_seconds, "时长", 0.5, f32::MAX)?;
        let video_fps = parse_u32(edit.video_fps, "帧率", 1)?;
        let video_num_frames = parse_u32(edit.video_num_frames, "总帧数", 1)?;
        let video_negative_prompt = optional_text(edit.video_negative_prompt, 4096)?;
        let video_steps = parse_u32_range(edit.video_steps, "视频采样步数", 1, 200)?;
        let video_guidance_scale = parse_f32(edit.video_guidance_scale, "视频引导系数", 0.0, 20.0)?;
        let video_guidance_scale_2 =
            parse_f32(edit.video_guidance_scale_2, "视频引导系数 2", 0.0, 20.0)?;
        let video_boundary_ratio = parse_f32(edit.video_boundary_ratio, "视频边界比例", 0.0, 1.0)?;
        let video_flow_shift = parse_f32(edit.video_flow_shift, "视频 flow shift", 0.0, f32::MAX)?;
        // 子智能体上限：空串按缺省 4，越界或非整数直接报错；上界与引擎的
        // `MAX_SUBAGENT_MAX_CONCURRENT` 共用同一个常量。
        let subagent_max = parse_u32_range(
            edit.subagent_max_concurrent,
            "子智能体最大数目",
            1,
            wunder_server::config::MAX_SUBAGENT_MAX_CONCURRENT as u32,
        )?
        .unwrap_or(wunder_server::config::DEFAULT_SUBAGENT_MAX_CONCURRENT as u32)
            as usize;
        let original_key = edit.original_key.trim().to_string();
        let new_key = edit.key.trim().to_string();
        let renaming = !original_key.is_empty() && original_key != new_key;
        // The default seat this save vacated, when it moved to the saved model.
        let mut promoted_default: Option<String> = None;
        // 这条配置从 LLM 改成了别的类型：旧默认位、线程钉选与子智能体引用
        // 都要一起收尾。
        let mut left_llm = false;
        let settings = self.update_settings(|config, _| {
            let key = new_key.clone();
            if renaming {
                if config.llm.models.contains_key(&key) {
                    bail!("模型配置名称已存在，请使用其他名称");
                }
                let Some(entry) = config.llm.models.remove(&original_key) else {
                    bail!("模型不存在，无法重命名");
                };
                config.llm.models.insert(key.clone(), entry);
                retarget_model_default(&mut config.llm, &original_key, &key);
                config
                    .llm
                    .retarget_subagent_references(&original_key, Some(&key));
            }
            if !config.llm.models.contains_key(&key) && config.llm.models.len() >= 200 {
                bail!("模型配置已达到 200 项上限");
            }
            if let Some(previous) = config.llm.models.get(&key) {
                let old_kind = previous.model_type.clone().unwrap_or_else(|| "llm".into());
                if old_kind != kind {
                    // 类型变更后旧类型的默认位不能悬空：有同类型模型就转交，
                    // 没有就清空。直接拒绝会让「唯一一条该类型模型」永远改
                    // 不了类型（先换默认又会被未保存改动拦下）。
                    if default_for(&config.llm, old_kind.as_str()) == key {
                        match fallback_default_excluding(&config.llm, old_kind.as_str(), &key) {
                            Some(fallback) => {
                                set_default(&mut config.llm, old_kind.as_str(), fallback)
                            }
                            None => clear_default(&mut config.llm, old_kind.as_str()),
                        }
                    }
                    if old_kind.eq_ignore_ascii_case("llm") {
                        left_llm = true;
                        config.llm.retarget_subagent_references(&key, None);
                    }
                }
            }
            let entry = config.llm.models.entry(key.clone()).or_default();
            entry.provider = Some(edit.provider.trim().into());
            entry.model = Some(edit.model.trim().into());
            entry.base_url = Some(edit.base_url.trim().into());
            entry.model_type = Some(kind.into());
            entry.temperature = temperature;
            entry.timeout_s = timeout_s;
            entry.max_output = max_output;
            entry.thinking_token_budget = thinking_token_budget;
            entry.max_rounds = max_rounds;
            entry.max_context = max_context;
            entry.history_compaction_ratio = history_compaction_ratio;
            entry.reasoning_effort = reasoning_effort.clone();
            entry.simulation_speed = simulation_speed.as_deref().map(|value| match value {
                "medium" => wunder_server::stable_core::virtual_model::VirtualModelSpeed::Medium,
                "slow" => wunder_server::stable_core::virtual_model::VirtualModelSpeed::Slow,
                _ => wunder_server::stable_core::virtual_model::VirtualModelSpeed::Fast,
            });
            entry.support_vision = Some(edit.support_vision);
            entry.support_hearing = Some(edit.support_hearing);
            entry.stream_include_usage = Some(edit.stream_include_usage);
            entry.api_mode = api_mode.clone();
            entry.tool_call_mode = tool_call_mode.clone();
            entry.tts_voice = tts_voice.clone();
            entry.tts_response_format = tts_response_format.clone();
            entry.tts_speed = tts_speed;
            entry.tts_instructions = tts_instructions.clone();
            entry.asr_language = asr_language.clone();
            entry.asr_response_format = asr_response_format.clone();
            entry.asr_temperature = asr_temperature;
            entry.asr_prompt = asr_prompt.clone();
            entry.image_default_size = image_default_size.clone();
            entry.image_max_size = image_max_size.clone();
            entry.image_output_format = image_output_format.clone();
            entry.image_num_inference_steps = image_steps;
            entry.image_guidance_scale = image_guidance_scale;
            entry.image_negative_prompt = image_negative_prompt.clone();
            entry.video_size = video_size.clone();
            entry.video_seconds = video_seconds;
            entry.video_fps = video_fps;
            entry.video_num_frames = video_num_frames;
            entry.video_negative_prompt = video_negative_prompt.clone();
            entry.video_num_inference_steps = video_steps;
            entry.video_guidance_scale = video_guidance_scale;
            entry.video_guidance_scale_2 = video_guidance_scale_2;
            entry.video_boundary_ratio = video_boundary_ratio;
            entry.video_flow_shift = video_flow_shift;
            entry.video_enable_frame_interpolation = Some(edit.video_frame_interpolation);
            entry.video_sync_mode = Some(edit.video_sync_mode);
            // An empty editor field preserves a stored secret; secrets never
            // return in DesktopSettings or enter a Slint list model.
            if !edit.api_key.trim().is_empty() {
                entry.api_key = Some(edit.api_key.trim().into());
            }
            let enabled = entry.enable != Some(false);
            // 子智能体能力组：默认子智能体是单一席位，开启时由
            // `set_subagent_default_model` 顺手清掉其它模型的标记；子模型
            // 本页暂不编辑，沿用已存值。能力块挂在模型配置上，重命名与删除
            // 都随条目一起迁移/移除。
            // Only conversational LLM configurations can run child agents.
            // Saving an embedding/TTS/image entry must not create an irrelevant
            // capability block or accidentally become a future default.
            if kind.eq_ignore_ascii_case("llm") {
                let child_model = entry
                    .subagent
                    .as_ref()
                    .and_then(|capability| capability.child_model.clone());
                entry.subagent = Some(wunder_server::config::SubagentCapabilityConfig {
                    enabled: edit.subagent_enabled,
                    max_concurrent: subagent_max,
                    child_model,
                });
                if edit.subagent_enabled {
                    config.llm.set_subagent_default_model(&key, true);
                } else if let Some(capability) = entry.subagent.as_mut() {
                    capability.enabled = false;
                }
            } else {
                entry.subagent = None;
            }
            // 首次配置模型时接管默认位。全新安装只有预置的「虚拟模型」，
            // 而它占着会话默认位，用户配好真实模型后每一条新线程仍然回放
            // 到虚拟模型，只能手动再点一次「设为默认」。这里让第一个真实
            // 模型直接坐上默认位；已经有真实模型占位时不再抢。
            if enabled && should_take_default_seat(&config.llm, kind, &key) {
                promoted_default = Some(default_for(&config.llm, kind).to_string());
                set_default(&mut config.llm, kind, key.clone());
            }
            Ok(())
        })?;
        if let Some(previous) = promoted_default.as_deref() {
            if kind.eq_ignore_ascii_case("llm") {
                // The built-in agent carries its own model pointer; leaving it
                // on the vacated seat would keep the composer labelled with the
                // replay stub and hide the model the user just configured.
                self.point_default_agent_at(&new_key, (!previous.is_empty()).then_some(previous));
            }
        }
        if renaming {
            self.migrate_model_references(&original_key, &new_key);
            // The built-in agent keeps its record in the shared meta slot, not
            // in the `user_agents` table, so the table migration above cannot
            // reach it. Without this the composer keeps projecting the old key
            // and shows a model the config no longer has.
            self.point_default_agent_at(&new_key, Some(&original_key));
        }
        if left_llm {
            // 这条配置已经不再是 LLM：内置智能体与线程钉选都不能继续指向它，
            // 跟随改类型后的默认 LLM（没有默认就清空）。
            let promoted = default_for(
                &self.runtime.block_on(self.state().config_store.get()).llm,
                "llm",
            )
            .to_string();
            self.point_default_agent_at(&promoted, Some(&new_key));
            if let Err(error) = self
                .state()
                .workspace
                .clear_session_model_overrides(self.user_id(), &new_key)
            {
                tracing::warn!(%error, "model type change could not clear session pins");
            }
        }
        if renaming {
            // Re-project so the returned list already reflects the migrated
            // display order and the new key.
            return self.get_desktop_settings();
        }
        Ok(settings)
    }

    /// Remove a model and promote an enabled local model of the same type
    /// when its default is removed. Clear the default only if none remains.
    pub fn delete_model(&self, key: &str) -> Result<DesktopSettings> {
        let key = key.trim();
        if key.is_empty() {
            bail!("模型标识为空");
        }
        let mut removed_kind = String::new();
        let settings = self.update_settings(|config, _| {
            let entry = config
                .llm
                .models
                .remove(key)
                .ok_or_else(|| anyhow!("模型不存在"))?;
            let kind = entry.model_type.as_deref().unwrap_or("llm");
            removed_kind = kind.to_string();
            // 子智能体能力里的子模型/默认席位不能停留在已删除的模型上。
            config.llm.retarget_subagent_references(key, None);
            if default_for(&config.llm, kind) == key {
                if let Some(fallback) = fallback_default(&config.llm, kind) {
                    set_default(&mut config.llm, kind, fallback);
                } else {
                    clear_default(&mut config.llm, kind);
                }
            }
            Ok(())
        })?;
        // The built-in agent must not keep pointing at the removed entry. Only
        // the conversational slot feeds it; other kinds never do.
        if removed_kind.eq_ignore_ascii_case("llm") {
            let promoted = default_for(
                &self.runtime.block_on(self.state().config_store.get()).llm,
                &removed_kind,
            )
            .to_string();
            self.point_default_agent_at(&promoted, Some(key));
            // Threads that pinned the removed model would otherwise keep its
            // key forever: the pin degrades at turn time but the composer and
            // every other host keep projecting a model the config lost.
            if let Err(error) = self
                .state()
                .workspace
                .clear_session_model_overrides(self.user_id(), key)
            {
                tracing::warn!(%error, "model delete could not clear session pins");
            }
        }
        Ok(settings)
    }

    /// Point the built-in agent at `model`. `expected` guards the rewrite: pass
    /// the key the pointer must currently name (`None` forces it), so a model
    /// change only moves a reference it actually owned.
    ///
    /// The built-in agent is persisted in the shared `default_agent` meta slot
    /// and mirrored to its worker-card file; the `user_agents` table does not
    /// hold it. Both halves are refreshed here because the file is the import
    /// side of the bidirectional sync — leaving it stale lets the old key come
    /// back on the next sync.
    fn point_default_agent_at(&self, model: &str, expected: Option<&str>) {
        let model = model.trim();
        let user_id = self.user_id();
        let meta_key = wunder_server::default_agent_protocol::default_agent_meta_key(user_id);
        let state = self.state();
        let Ok(Some(raw)) = state.user_store.get_meta(&meta_key) else {
            // No persisted default agent yet: it projects the config default
            // on its own, nothing to rewrite.
            return;
        };
        let Ok(mut config) =
            serde_json::from_str::<wunder_server::default_agent_protocol::DefaultAgentConfig>(&raw)
        else {
            return;
        };
        let current = config
            .model_name
            .as_deref()
            .map(str::trim)
            .unwrap_or_default();
        // A pointer that no longer names a configured model is repaired even
        // when it is not the entry this change touched: leaving it behind is
        // what produced a model label the config never had.
        let still_configured = !current.is_empty()
            && self
                .runtime
                .block_on(self.state().config_store.get())
                .llm
                .models
                .contains_key(current);
        if still_configured && expected.is_some_and(|key| key != current) {
            return;
        }
        let next = (!model.is_empty()).then(|| model.to_string());
        if config.model_name == next {
            return;
        }
        config.model_name = next;
        config.updated_at = super::now_ts();
        if let Err(error) = state.user_store.set_meta(
            &meta_key,
            &serde_json::to_string(&config).unwrap_or_default(),
        ) {
            tracing::warn!(%error, "model change could not update the default agent");
            return;
        }
        if let Err(error) = self
            .runtime
            .block_on(state.inner_visible.materialize_user_state(user_id))
        {
            tracing::warn!(%error, "model change could not refresh the default agent card");
        }
    }

    /// After a model key changes, keep the pointers that named it: agents that
    /// pinned the model and per-thread model overrides. Best effort — the
    /// config rename is already committed and a stale pointer degrades through
    /// the normal fallback chain, so a storage hiccup must not fail the save.
    fn migrate_model_references(&self, old: &str, new: &str) {
        let user_id = self.user_id();
        let state = self.state();
        match state.storage.list_user_agents(user_id) {
            Ok(agents) => {
                for mut agent in agents {
                    if agent.model_name.as_deref().map(str::trim) != Some(old) {
                        continue;
                    }
                    agent.model_name = Some(new.to_string());
                    let _ = state.storage.upsert_user_agent(&agent);
                }
            }
            Err(error) => {
                tracing::warn!(%error, "model rename could not list agents");
            }
        }
        if let Err(error) = state
            .workspace
            .migrate_session_model_overrides(user_id, old, new)
        {
            tracing::warn!(%error, "model rename could not migrate session overrides");
        }
        if let Ok(mut order) = self.navigation_order() {
            if order.models.iter().any(|key| key == old) {
                for key in order.models.iter_mut() {
                    if key == old {
                        *key = new.to_string();
                    }
                }
                if let Err(error) = self.save_navigation_order(&order) {
                    tracing::warn!(%error, "model rename could not migrate display order");
                }
            }
        }
    }

    pub fn set_default_model(&self, key: &str) -> Result<DesktopSettings> {
        let mut kind = String::new();
        let settings = self.update_settings(|config, _| {
            let model = config
                .llm
                .models
                .get(key)
                .ok_or_else(|| anyhow!("模型不存在"))?;
            if model.enable == Some(false) {
                bail!("请先启用模型");
            }
            let model_kind = model.model_type.clone().unwrap_or_else(|| "llm".into());
            set_default(&mut config.llm, &model_kind, key.into());
            kind = model_kind;
            Ok(())
        })?;
        if kind.eq_ignore_ascii_case("llm") {
            // The built-in agent follows the conversational default; keeping
            // its stored pointer on the old key made the composer label flip
            // back to that model on the next agent refresh.
            self.point_default_agent_at(key, None);
        }
        Ok(settings)
    }

    pub fn save_runtime(
        &self,
        workspace: &str,
        language: &str,
        tools: &crate::runtime::RuntimeToolPaths,
    ) -> Result<DesktopSettings> {
        if workspace.trim().is_empty() || !matches!(language, "zh-CN" | "en-US") {
            bail!("请填写工作目录和有效的语言");
        }
        self.update_settings(|config, settings| {
            let path = std::path::Path::new(workspace.trim());
            if !path.is_absolute() {
                bail!("工作目录必须是绝对路径");
            }
            std::fs::create_dir_all(path)?;
            let path = path.canonicalize()?;
            let old_defaults = normalize_desktop_container_roots(
                &std::collections::HashMap::new(),
                std::path::Path::new(&settings.workspace_root),
                &self.desktop.app_dir,
                self.user_id(),
            );
            let mut custom = settings.container_roots.clone();
            custom.retain(|id, root| old_defaults.get(id) != Some(root));
            let roots = normalize_desktop_container_roots(
                &custom,
                &path,
                &self.desktop.app_dir,
                self.user_id(),
            );
            for root in roots.values() {
                std::fs::create_dir_all(root)?;
            }
            config.workspace.root = path.to_string_lossy().into_owned();
            config.workspace.container_roots = roots;
            config.i18n.default_language = language.into();
            // Tool paths stay lenient like the runtime resolvers: an invalid
            // value falls back at spawn time and the status panel reports it.
            settings.python_path = tools.python.trim().to_string();
            settings.git_path = tools.git.trim().to_string();
            settings.rg_path = tools.rg.trim().to_string();
            settings.ffmpeg_path = tools.ffmpeg.trim().to_string();
            settings.browser_path = tools.browser.trim().to_string();
            settings.node_path = tools.node.trim().to_string();
            settings.bash_path = tools.bash.trim().to_string();
            settings.shell_path = tools.shell.trim().to_string();
            Ok(())
        })
    }

    /// 保存「自动化」分类：写入 `tools.automation`（`wunder.yaml` 的唯一真源），
    /// 运行中的工具与桌面输入条都从这一份读取。
    pub fn save_automation(&self, edit: &AutomationEdit<'_>) -> Result<DesktopSettings> {
        let hotkey = normalize_hotkey(edit.hotkey)?;
        let max_model_calls = parse_usize_in(edit.max_model_calls, "每条指令模型调用上限", 1, 200)?;
        let max_plan_steps = parse_usize_in(edit.max_plan_steps, "单次计划步数上限", 1, 24)?;
        let step_settle_ms = parse_u64(edit.step_settle_ms, "每步稳定等待", 20, 2_000)?
            .unwrap_or(120);
        let locator_timeout_ms =
            parse_u64(edit.locator_timeout_ms, "定位模型超时", 500, 60_000)?.unwrap_or(4_000);
        let watch_max_ms = parse_u64(edit.watch_max_ms, "循环点击时长上限", 1_000, 300_000)?
            .unwrap_or(30_000);
        let watch_max_clicks =
            parse_usize_in(edit.watch_max_clicks, "循环点击次数上限", 1, 2_000)?;
        let locator_base_url = edit.locator_base_url.trim().trim_end_matches('/').to_string();
        let locator_model = edit.locator_model.trim().to_string();
        let ocr_base_url = edit.ocr_base_url.trim().trim_end_matches('/').to_string();
        let ocr_model = edit.ocr_model.trim().to_string();
        let brain_model = edit.brain_model.trim().to_string();
        let brain_reasoning_effort = normalize_brain_reasoning_effort(edit.brain_reasoning_effort)?;
        let speech_model = edit.speech_model.trim().to_string();
        let voice_check_model = edit.voice_check_model.trim().to_string();
        let extra_prompt = edit.extra_prompt.trim().to_string();
        let wake_word = edit.wake_word.trim().to_string();
        let execution_mode = match edit.execution_mode.trim().to_ascii_lowercase().as_str() {
            "standard" => "standard",
            "confirm_all" | "confirm-all" => "confirm_all",
            "dry_run" | "dry-run" => "dry_run",
            other => bail!("无效的执行模式：{other}（支持 standard / confirm_all / dry_run）"),
        };
        if !locator_base_url.is_empty() && !(locator_base_url.starts_with("http://") || locator_base_url.starts_with("https://")) {
            bail!("定位端点必须以 http:// 或 https:// 开头");
        }
        if !ocr_base_url.is_empty() && !(ocr_base_url.starts_with("http://") || ocr_base_url.starts_with("https://")) {
            bail!("OCR 端点必须以 http:// 或 https:// 开头");
        }
        self.update_settings(|config, _settings| {
            if !brain_model.is_empty() {
                let valid = config
                    .llm
                    .models
                    .get(&brain_model)
                    .is_some_and(|model| wunder_server::llm::is_llm_model(model));
                if !valid {
                    bail!("brain 模型不存在或不是对话模型：{brain_model}");
                }
            }
            if !speech_model.is_empty() && !speech_model.eq_ignore_ascii_case("disabled") {
                let valid = config
                    .llm
                    .models
                    .get(&speech_model)
                    .is_some_and(|model| wunder_server::llm::is_asr_model(model));
                if !valid {
                    bail!("speech 模型不存在或不是语音识别模型：{speech_model}");
                }
            }
            if !voice_check_model.is_empty() {
                let valid = config
                    .llm
                    .models
                    .get(&voice_check_model)
                    .is_some_and(|model| wunder_server::llm::is_decision_model(model));
                if !valid {
                    bail!("语义复核模型不存在或不是决策模型：{voice_check_model}");
                }
            }
            let automation = &mut config.tools.automation;
            automation.enabled = edit.enabled;
            automation.hotkey = hotkey;
            automation.brain_model = brain_model;
            automation.brain_reasoning_effort = brain_reasoning_effort;
            automation.speech_model = speech_model;
            automation.voice_check_model = voice_check_model;
            automation.execution_mode = execution_mode.to_string();
            automation.confirm_every_step = execution_mode == "confirm_all";
            automation.voice_auto_submit = edit.voice_auto_submit;
            automation.full_duplex = edit.full_duplex;
            automation.manual_voice = edit.manual_voice;
            automation.voice_reply = edit.voice_reply;
            automation.extra_prompt = extra_prompt;
            automation.wake_word = wake_word;
            automation.voice_address_check = edit.voice_address_check;
            automation.pause_on_user_input = edit.pause_on_user_input;
            automation.max_model_calls = max_model_calls;
            automation.max_plan_steps = max_plan_steps;
            automation.step_settle_ms = step_settle_ms;
            automation.locator_base_url = locator_base_url;
            automation.locator_model = locator_model;
            if edit.locator_api_key_clear {
                automation.locator_api_key.clear();
            } else if !edit.locator_api_key.trim().is_empty() {
                automation.locator_api_key = edit.locator_api_key.trim().to_string();
            }
            automation.locator_timeout_ms = locator_timeout_ms;
            automation.ocr_base_url = ocr_base_url;
            automation.ocr_model = ocr_model;
            if edit.ocr_api_key_clear {
                automation.ocr_api_key.clear();
            } else if !edit.ocr_api_key.trim().is_empty() {
                automation.ocr_api_key = edit.ocr_api_key.trim().to_string();
            }
            automation.watch_max_ms = watch_max_ms;
            automation.watch_max_clicks = watch_max_clicks;
            Ok(())
        })
    }

    /// 只切换堕落模式总开关，保留其余自动化配置。退出输入条时用它把
    /// `automation.enabled` 持久化关掉，不拿设置页草稿覆盖已存内容。
    pub fn set_automation_enabled(&self, enabled: bool) -> Result<DesktopSettings> {
        self.update_settings(|config, _settings| {
            config.tools.automation.enabled = enabled;
            Ok(())
        })
    }

    fn update_settings(
        &self,
        edit: impl FnOnce(&mut Config, &mut crate::runtime::DesktopSettings) -> Result<()>,
    ) -> Result<DesktopSettings> {
        // Serialize read/modify/write, including model secret preservation.
        let _guard = self
            .settings_lock
            .lock()
            .map_err(|_| anyhow!("配置锁不可用"))?;
        let mut old_settings = load_desktop_settings(&self.desktop.settings_path)?;
        let tool_paths = |settings: &crate::runtime::DesktopSettings| {
            (
                settings.python_path.clone(),
                settings.git_path.clone(),
                settings.rg_path.clone(),
                settings.ffmpeg_path.clone(),
                settings.browser_path.clone(),
                settings.node_path.clone(),
                settings.bash_path.clone(),
                settings.shell_path.clone(),
            )
        };
        let previous_tools = tool_paths(&old_settings);
        let old_config = self.runtime.block_on(self.state().config_store.get());
        let mut config = old_config.clone();
        edit(&mut config, &mut old_settings)?;
        let mut settings = old_settings;
        settings.workspace_root = config.workspace.root.clone();
        settings.container_roots = config.workspace.container_roots.clone();
        settings.language = config.i18n.default_language.clone();
        settings.updated_at = super::now_ts();
        let restore_settings = settings.clone();
        save_desktop_settings(&self.desktop.settings_path, &settings)?;
        let result = self
            .runtime
            .block_on(self.state().config_store.update(|current| {
                current.llm = config.llm.clone();
                current.workspace.root = config.workspace.root.clone();
                current.workspace.container_roots = config.workspace.container_roots.clone();
                current.i18n.default_language = config.i18n.default_language.clone();
                current.tools.automation = config.tools.automation.clone();
            }));
        if let Err(error) = result {
            // ConfigStore currently mutates memory before persistence. Restore
            // both stores on failure so the UI can safely retry.
            let _ = save_desktop_settings(&self.desktop.settings_path, &restore_settings);
            let _ = self.runtime.block_on(
                self.state()
                    .config_store
                    .update(|current| *current = old_config),
            );
            return Err(error);
        }
        self.state()
            .workspace
            .set_container_roots(config.workspace.container_roots.clone());
        let lan = self.read_lan_settings();
        let persisted = load_desktop_settings(&self.desktop.settings_path).unwrap_or_default();
        // Apply new tool paths to running processes now, not only after the
        // next launch (e.g. browser/shell picks in the local runtime tab).
        // Only a path change needs the republish: the call also drops the
        // cached node/bash probes, and projecting the settings then spawns
        // those interpreters again — model or language saves used to pay
        // that bill for nothing.
        if previous_tools != tool_paths(&persisted) {
            crate::runtime::refresh_runtime_tool_env(&persisted, &self.desktop.app_dir);
        }
        Ok(self.ordered_project(
            &config,
            lan,
            (persisted.theme.as_str(), persisted.send_key.as_str()),
            &persisted,
        )?)
    }

    /// Project the config into editor settings with the user's saved model
    /// display order applied. Keys without a saved slot keep their key-sorted
    /// position at the end, so new entries always appear instead of vanishing.
    fn ordered_project(
        &self,
        config: &Config,
        lan: LanSettings,
        preferences: (&str, &str),
        persisted: &crate::runtime::DesktopSettings,
    ) -> Result<DesktopSettings> {
        let mut settings = project(config, lan, preferences, persisted, &self.desktop.app_dir);
        let order = self
            .navigation_order()
            .map(|order| order.models)
            .unwrap_or_default();
        if !order.is_empty() {
            let mut ordered: Vec<ModelRecord> = Vec::with_capacity(settings.models.len());
            for key in &order {
                if let Some(position) = settings.models.iter().position(|model| &model.key == key) {
                    ordered.push(settings.models.remove(position));
                }
            }
            ordered.extend(settings.models);
            settings.models = ordered;
        }
        Ok(settings)
    }
}

fn validate_text(text: &str, limit: usize) -> Result<()> {
    if text.trim().is_empty() || text.chars().count() > limit || text.chars().any(char::is_control)
    {
        bail!("配置字段为空、过长或含控制字符");
    }
    Ok(())
}

const TTS_FORMATS: &[&str] = &["wav", "mp3", "flac", "aac", "opus", "pcm"];
const ASR_FORMATS: &[&str] = &["json", "text", "verbose_json", "srt", "vtt"];
const IMAGE_FORMATS: &[&str] = &["png", "jpeg", "webp"];

/// Parse one optional numeric editor field: blank means unset, otherwise the
/// value must lie inside the admin-side range.
fn parse_f32(raw: &str, name: &str, min: f32, max: f32) -> Result<Option<f32>> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    let value: f32 = raw.parse().map_err(|_| anyhow!("{name} 必须是数字"))?;
    if !value.is_finite() || value < min || value > max {
        bail!("{name} 必须在 {min} 到 {max} 之间");
    }
    Ok(Some(value))
}

fn parse_u32(raw: &str, name: &str, min: u32) -> Result<Option<u32>> {
    parse_u32_range(raw, name, min, u32::MAX)
}

fn parse_u32_range(raw: &str, name: &str, min: u32, max: u32) -> Result<Option<u32>> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    let value: u32 = raw.parse().map_err(|_| anyhow!("{name} 必须是整数"))?;
    if value < min || value > max {
        bail!("{name} 必须在 {min} 到 {max} 之间");
    }
    Ok(Some(value))
}

fn parse_u64(raw: &str, name: &str, min: u64, max: u64) -> Result<Option<u64>> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    let value: u64 = raw.parse().map_err(|_| anyhow!("{name} 必须是整数"))?;
    if value < min || value > max {
        bail!("{name} 必须在 {min} 到 {max} 之间");
    }
    Ok(Some(value))
}

fn parse_usize_in(raw: &str, name: &str, min: usize, max: usize) -> Result<usize> {
    let raw = raw.trim();
    if raw.is_empty() {
        bail!("{name} 不能为空");
    }
    let value: usize = raw.parse().map_err(|_| anyhow!("{name} 必须是整数"))?;
    if value < min || value > max {
        bail!("{name} 必须在 {min} 到 {max} 之间");
    }
    Ok(value)
}

/// 全局热键统一成 `Mod+Mod+Key`：至少一个修饰键，避免抢占普通按键。
pub fn normalize_hotkey(raw: &str) -> Result<String> {
    let parts: Vec<&str> = raw
        .split('+')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect();
    if parts.len() < 2 {
        bail!("热键需包含至少一个修饰键，例如 Ctrl+Shift+Space");
    }
    let mut modifiers: Vec<&'static str> = Vec::new();
    let mut key: Option<String> = None;
    for (index, part) in parts.iter().enumerate() {
        let lower = part.to_ascii_lowercase();
        let modifier = match lower.as_str() {
            "ctrl" | "control" => Some("Ctrl"),
            "shift" => Some("Shift"),
            "alt" | "option" => Some("Alt"),
            "meta" | "super" | "win" | "cmd" | "command" => Some("Meta"),
            _ => None,
        };
        if let Some(modifier) = modifier {
            if key.is_some() {
                bail!("热键格式无效：修饰键必须写在主键之前");
            }
            if !modifiers.contains(&modifier) {
                modifiers.push(modifier);
            }
        } else {
            if index + 1 != parts.len() {
                bail!("热键只能有一个主键，且写在最后");
            }
            let canonical = match lower.as_str() {
                "space" => "Space".to_string(),
                "enter" | "return" => "Enter".to_string(),
                "tab" => "Tab".to_string(),
                "esc" | "escape" => "Esc".to_string(),
                "backspace" => "Backspace".to_string(),
                "delete" | "del" => "Delete".to_string(),
                "up" | "down" | "left" | "right" => {
                    let mut chars = lower.chars();
                    let first = chars.next().unwrap_or('u').to_ascii_uppercase();
                    format!("{first}{}", chars.as_str())
                }
                other if other.len() == 1 && other.chars().all(|ch| ch.is_ascii_alphanumeric()) => {
                    other.to_ascii_uppercase()
                }
                other if other.starts_with('f') => {
                    let number: u32 = other[1..].parse().map_err(|_| anyhow!("热键主键无效"))?;
                    if !(1..=24).contains(&number) {
                        bail!("功能键只支持 F1 到 F24");
                    }
                    format!("F{number}")
                }
                _ => bail!("热键主键无效（可用字母、数字、空格、回车、Tab、Esc、方向键或 F1–F24）"),
            };
            key = Some(canonical);
        }
    }
    let key = key.ok_or_else(|| anyhow!("热键缺少主键"))?;
    Ok(format!("{}+{}", modifiers.join("+"), key))
}

/// Optional free-text field: blank clears the stored value.
fn optional_text(raw: &str, limit: usize) -> Result<Option<String>> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    if raw.chars().count() > limit || raw.chars().any(char::is_control) {
        bail!("配置字段过长或含控制字符");
    }
    Ok(Some(raw.to_string()))
}

/// 图像尺寸字段只接受 `宽x高`（如 1024x1024）；留空表示用默认值。
/// 尺寸格式写错时引擎会静默回退默认上限，所以在保存入口就明确拒绝。
fn optional_image_size(raw: &str, label: &str) -> Result<Option<String>> {
    let Some(text) = optional_text(raw, 64)? else {
        return Ok(None);
    };
    let normalized = text.to_ascii_lowercase().replace(' ', "");
    let parsed = normalized.split_once('x').is_some_and(|(width, height)| {
        width.parse::<u32>().map_or(false, |value| value > 0)
            && height.parse::<u32>().map_or(false, |value| value > 0)
    });
    if !parsed {
        bail!("{label}格式应为 宽x高，例如 1024x1024");
    }
    Ok(Some(text))
}

/// brain 思考等级：空/auto/default/inherit 归一为“自动”（空串），
/// 其余必须是 llm 层认识的等级。
fn normalize_brain_reasoning_effort(raw: &str) -> Result<String> {
    let raw = raw.trim();
    if raw.is_empty()
        || raw.eq_ignore_ascii_case("auto")
        || raw.eq_ignore_ascii_case("default")
        || raw.eq_ignore_ascii_case("inherit")
    {
        return Ok(String::new());
    }
    wunder_server::llm::normalize_reasoning_effort(Some(raw))
        .ok_or_else(|| anyhow!("brain 思考等级无效：{raw}"))
}

fn optional_choice(raw: &str, name: &str, allowed: &[&str]) -> Result<Option<String>> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    if !allowed.contains(&raw) {
        bail!("{name} 无效");
    }
    Ok(Some(raw.to_string()))
}

/// Render a stored number as an editor-friendly string without trailing zeros.
fn format_number(value: f32) -> String {
    if value.fract() == 0.0 && value.abs() < 1e9 {
        format!("{}", value as i64)
    } else {
        format!("{value}")
    }
}

fn optional_string(value: Option<&str>) -> String {
    value.unwrap_or_default().to_string()
}

fn clear_default(llm: &mut LlmConfig, kind: &str) {
    match kind {
        "embedding" => llm.default_embedding = None,
        "asr" => llm.default_asr = None,
        "tts" => llm.default_tts = None,
        "image" => llm.default_image = None,
        "video" => llm.default_video = None,
        "decision" => llm.default_decision = None,
        _ => llm.default = String::new(),
    }
}

fn default_for<'a>(llm: &'a LlmConfig, kind: &str) -> &'a str {
    match kind {
        "embedding" => llm.default_embedding.as_deref(),
        "asr" => llm.default_asr.as_deref(),
        "tts" => llm.default_tts.as_deref(),
        "image" => llm.default_image.as_deref(),
        "video" => llm.default_video.as_deref(),
        "decision" => llm.default_decision.as_deref(),
        _ => Some(llm.default.as_str()),
    }
    .unwrap_or_default()
}

fn set_default(llm: &mut LlmConfig, kind: &str, key: String) {
    match kind {
        "embedding" => llm.default_embedding = Some(key),
        "asr" => llm.default_asr = Some(key),
        "tts" => llm.default_tts = Some(key),
        "image" => llm.default_image = Some(key),
        "video" => llm.default_video = Some(key),
        "decision" => llm.default_decision = Some(key),
        _ => llm.default = key,
    }
}

/// Follow a model key rename through the per-type default pointers so the
/// renamed model stays the default it used to be.
fn retarget_model_default(llm: &mut LlmConfig, old: &str, new: &str) {
    if llm.default == old {
        llm.default = new.to_string();
    }
    for slot in [
        &mut llm.default_embedding,
        &mut llm.default_asr,
        &mut llm.default_tts,
        &mut llm.default_image,
        &mut llm.default_video,
        &mut llm.default_decision,
    ] {
        if slot.as_deref() == Some(old) {
            *slot = Some(new.to_string());
        }
    }
}

/// The synthetic model a fresh install seeds (`provider = virtual_replay`). It
/// replays a canned trajectory instead of calling a provider, so it must never
/// keep the default seat once the user has a real model configured.
fn is_seeded_virtual_model(llm: &LlmConfig, key: &str) -> bool {
    llm.models.get(key).is_some_and(|model| {
        model
            .provider
            .as_deref()
            .unwrap_or_default()
            .trim()
            .eq_ignore_ascii_case("virtual_replay")
    })
}

/// Whether saving `key` should also hand it the default seat of its type. True
/// while that seat is empty or still held by the seeded virtual model; a seat a
/// real model already holds, and the saved entry itself, stay untouched.
fn should_take_default_seat(llm: &LlmConfig, kind: &str, key: &str) -> bool {
    if key.starts_with("cloud/") {
        return false;
    }
    let current = default_for(llm, kind);
    if current == key {
        return false;
    }
    current.is_empty() || is_seeded_virtual_model(llm, current)
}

fn fallback_default(llm: &LlmConfig, kind: &str) -> Option<String> {
    fallback_default_excluding(llm, kind, "")
}

/// 同 [`fallback_default`]，但跳过 `exclude`：类型变更时它还在配置里，
/// 不能把自己再选成默认。
fn fallback_default_excluding(llm: &LlmConfig, kind: &str, exclude: &str) -> Option<String> {
    llm.models
        .iter()
        .filter(|(key, model)| {
            key.as_str() != exclude
                && model.model_type.as_deref().unwrap_or("llm") == kind
                && model.enable != Some(false)
                && !key.starts_with("cloud/")
                && model
                    .model
                    .as_deref()
                    .is_some_and(|name| !name.trim().is_empty())
        })
        .map(|(key, _)| key)
        .min()
        .cloned()
}

#[cfg(test)]
mod image_size_field_tests {
    use super::optional_image_size;

    #[test]
    fn accepts_width_by_height_and_allows_empty() {
        assert_eq!(
            optional_image_size(" 1024x1024 ", "最大尺寸").expect("valid size"),
            Some("1024x1024".to_string())
        );
        assert_eq!(
            optional_image_size("768X512", "默认尺寸").expect("valid size"),
            Some("768X512".to_string())
        );
        assert_eq!(
            optional_image_size("", "最大尺寸").expect("empty is allowed"),
            None
        );
    }

    #[test]
    fn rejects_sizes_the_engine_cannot_parse() {
        for raw in ["1024*1024", "1024", "0x1024", "auto", "1024x"] {
            assert!(
                optional_image_size(raw, "最大尺寸").is_err(),
                "{raw} should be rejected"
            );
        }
    }
}

#[cfg(test)]
mod model_default_tests {
    use super::{fallback_default, set_default, should_take_default_seat};
    use wunder_server::config::{LlmConfig, LlmModelConfig};

    #[test]
    fn fallback_is_stable_enabled_local_and_same_type() {
        let mut llm: LlmConfig = serde_json::from_value(serde_json::json!({
            "models": {
                "disabled-model": {"enable": false, "model": "sample-model"},
                "cloud/remote-model": {"model": "sample-model"},
                "embedding-model": {"model_type": "embedding", "model": "sample-model"},
                "incomplete-model": {},
                "z-model": {"model": "sample-model"},
                "a-model": {"model_type": "llm", "model": "sample-model"}
            }
        }))
        .expect("valid model fixture");
        assert_eq!(fallback_default(&llm, "llm").as_deref(), Some("a-model"));
        assert_eq!(
            fallback_default(&llm, "embedding").as_deref(),
            Some("embedding-model")
        );
        assert_eq!(fallback_default(&llm, "tts"), None);
        llm.models.retain(|key, _| key == "disabled-model");
        assert_eq!(fallback_default(&llm, "llm"), None);
        llm.models.insert(
            "remaining-model".into(),
            LlmModelConfig {
                model: Some("sample-model".into()),
                ..Default::default()
            },
        );
        assert_eq!(
            fallback_default(&llm, "llm").as_deref(),
            Some("remaining-model")
        );
    }

    /// 回归：全新安装只预置「虚拟模型」，且它占着会话默认位。第一个真实模型
    /// 保存时必须接管默认位，否则每条新线程都回放到虚拟模型；之后的模型不再
    /// 抢真实模型已经占住的默认位。
    #[test]
    fn the_first_real_model_takes_the_seeded_virtual_default_seat() {
        let mut llm: LlmConfig = serde_json::from_value(serde_json::json!({
            "default": "虚拟模型",
            "models": {
                "虚拟模型": {
                    "provider": "virtual_replay",
                    "model_type": "llm",
                    "model": "virtual-replay"
                }
            }
        }))
        .expect("valid model fixture");
        assert!(should_take_default_seat(&llm, "llm", "first-model"));
        set_default(&mut llm, "llm", "first-model".into());
        assert_eq!(llm.default, "first-model");
        assert!(!should_take_default_seat(&llm, "llm", "second-model"));
        assert!(!should_take_default_seat(&llm, "llm", "first-model"));
        // Engine-managed cloud rows never inherit a local default seat.
        assert!(!should_take_default_seat(&llm, "embedding", "cloud/remote"));
    }
}

fn project(
    config: &Config,
    lan: LanSettings,
    preferences: (&str, &str),
    persisted: &crate::runtime::DesktopSettings,
    app_dir: &std::path::Path,
) -> DesktopSettings {
    let mut models = config
        .llm
        .models
        .iter()
        .map(|(key, value)| {
            let kind = value.model_type.as_deref().unwrap_or("llm");
            ModelRecord {
                key: key.clone(),
                provider: value.provider.clone().unwrap_or_default(),
                vendor: wunder_server::stable_core::model_vendor::resolve_vendor(
                    value.provider.as_deref(),
                    value.base_url.as_deref(),
                    value.model.as_deref(),
                ),
                model: value.model.clone().unwrap_or_default(),
                base_url: value.base_url.clone().unwrap_or_default(),
                model_type: kind.into(),
                has_api_key: value
                    .api_key
                    .as_ref()
                    .is_some_and(|secret| !secret.is_empty()),
                is_default: default_for(&config.llm, kind) == key,
                enabled: value.enable != Some(false),
                temperature: value.temperature.map(format_number).unwrap_or_default(),
                timeout_s: value.timeout_s.map(|v| v.to_string()).unwrap_or_default(),
                max_output: value.max_output.map(|v| v.to_string()).unwrap_or_default(),
                thinking_token_budget: value
                    .thinking_token_budget
                    .map(|v| v.to_string())
                    .unwrap_or_default(),
                max_rounds: value.max_rounds.map(|v| v.to_string()).unwrap_or_default(),
                max_context: value.max_context.map(|v| v.to_string()).unwrap_or_default(),
                history_compaction_ratio: value
                    .history_compaction_ratio
                    .map(format_number)
                    .unwrap_or_default(),
                reasoning_effort: wunder_server::llm::normalize_reasoning_effort(
                    value.reasoning_effort.as_deref(),
                )
                .unwrap_or_default(),
                simulation_speed: value
                    .simulation_speed
                    .map(|v| match v {
                        wunder_server::stable_core::virtual_model::VirtualModelSpeed::Medium => {
                            "medium"
                        }
                        wunder_server::stable_core::virtual_model::VirtualModelSpeed::Slow => {
                            "slow"
                        }
                        wunder_server::stable_core::virtual_model::VirtualModelSpeed::Fast => {
                            "fast"
                        }
                    })
                    .unwrap_or_default()
                    .into(),
                support_vision: value.support_vision.unwrap_or(false),
                support_hearing: value.support_hearing.unwrap_or(false),
                stream_include_usage: value.stream_include_usage.unwrap_or(false),
                api_mode: value
                    .api_mode
                    .clone()
                    .unwrap_or_else(|| "chat_completions".into()),
                tool_call_mode: value.tool_call_mode.clone().unwrap_or_default(),
                tts_voice: optional_string(value.tts_voice.as_deref()),
                tts_response_format: optional_string(value.tts_response_format.as_deref()),
                tts_speed: value.tts_speed.map(format_number).unwrap_or_default(),
                tts_instructions: optional_string(value.tts_instructions.as_deref()),
                asr_language: optional_string(value.asr_language.as_deref()),
                asr_response_format: optional_string(value.asr_response_format.as_deref()),
                asr_temperature: value.asr_temperature.map(format_number).unwrap_or_default(),
                asr_prompt: optional_string(value.asr_prompt.as_deref()),
                image_default_size: optional_string(value.image_default_size.as_deref()),
                image_max_size: optional_string(value.image_max_size.as_deref()),
                image_output_format: optional_string(value.image_output_format.as_deref()),
                image_steps: value
                    .image_num_inference_steps
                    .map(|v| v.to_string())
                    .unwrap_or_default(),
                image_guidance_scale: value
                    .image_guidance_scale
                    .map(format_number)
                    .unwrap_or_default(),
                image_negative_prompt: optional_string(value.image_negative_prompt.as_deref()),
                video_size: optional_string(value.video_size.as_deref()),
                video_seconds: value.video_seconds.map(format_number).unwrap_or_default(),
                video_fps: value.video_fps.map(|v| v.to_string()).unwrap_or_default(),
                video_num_frames: value
                    .video_num_frames
                    .map(|v| v.to_string())
                    .unwrap_or_default(),
                video_negative_prompt: optional_string(value.video_negative_prompt.as_deref()),
                video_steps: value
                    .video_num_inference_steps
                    .map(|v| v.to_string())
                    .unwrap_or_default(),
                video_guidance_scale: value
                    .video_guidance_scale
                    .map(format_number)
                    .unwrap_or_default(),
                video_guidance_scale_2: value
                    .video_guidance_scale_2
                    .map(format_number)
                    .unwrap_or_default(),
                video_boundary_ratio: value
                    .video_boundary_ratio
                    .map(format_number)
                    .unwrap_or_default(),
                video_flow_shift: value
                    .video_flow_shift
                    .map(format_number)
                    .unwrap_or_default(),
                video_frame_interpolation: value.video_enable_frame_interpolation.unwrap_or(false),
                video_sync_mode: value.video_sync_mode.unwrap_or(false),
                // 子智能体能力块：旧配置没有这一块，`subagent_capability`
                // 已按「未启用 / 4」补齐，这里只负责投影。
                subagent_enabled: value
                    .subagent
                    .as_ref()
                    .is_some_and(|capability| capability.enabled),
                subagent_max_concurrent: value
                    .subagent
                    .as_ref()
                    .map(|capability| capability.effective_max_concurrent())
                    .unwrap_or(wunder_server::config::DEFAULT_SUBAGENT_MAX_CONCURRENT)
                    .to_string(),
            }
        })
        .collect::<Vec<_>>();
    models.sort_by(|a, b| a.key.cmp(&b.key));
    models.truncate(200);
    DesktopSettings {
        workspace_root: config.workspace.root.clone(),
        language: config.i18n.default_language.clone(),
        theme: preferences.0.to_string(),
        send_key: preferences.1.to_string(),
        font_size: persisted.font_size.clamp(12, 20),
        update_source: match persisted.update_source.trim() {
            "cloud" => "cloud".to_string(),
            // 空值（老设置文件、首次启动）走默认的 GitHub 源。
            _ => "github".to_string(),
        },
        close_action: match persisted.close_action.trim() {
            "exit" => "exit".to_string(),
            // 空值或未知值走默认的最小化到托盘。
            _ => "tray".to_string(),
        },
        tray_notice_enabled: persisted.tray_notice_enabled,
        autostart_enabled: persisted.autostart_enabled,
        python_path: persisted.python_path.clone(),
        git_path: persisted.git_path.clone(),
        rg_path: persisted.rg_path.clone(),
        ffmpeg_path: persisted.ffmpeg_path.clone(),
        browser_path: persisted.browser_path.clone(),
        node_path: persisted.node_path.clone(),
        bash_path: persisted.bash_path.clone(),
        shell_path: persisted.shell_path.clone(),
        tool_status: runtime_tool_statuses(persisted, app_dir),
        models,
        virtual_replay_logs: config
            .llm
            .virtual_replay
            .enabled_logs
            .iter()
            .map(|log| log.id.clone())
            .filter(|id| !id.trim().is_empty())
            .collect(),
        lan,
        automation: project_automation(&config.tools.automation),
    }
}

fn project_automation(config: &wunder_server::config::AutomationConfig) -> AutomationSettings {
    AutomationSettings {
        enabled: config.enabled,
        hotkey: config.hotkey.clone(),
        brain_model: config.brain_model.clone(),
        brain_reasoning_effort: wunder_server::llm::normalize_reasoning_effort(Some(
            &config.brain_reasoning_effort,
        ))
        .unwrap_or_default(),
        speech_model: config.speech_model.clone(),
        voice_check_model: config.voice_check_model.clone(),
        execution_mode: config.effective_execution_mode().to_string(),
        voice_auto_submit: config.voice_auto_submit,
        full_duplex: config.full_duplex,
        manual_voice: config.manual_voice,
        voice_reply: config.voice_reply,
        extra_prompt: config.extra_prompt.clone(),
        wake_word: config.wake_word.clone(),
        voice_address_check: config.voice_address_check,
        pause_on_user_input: config.pause_on_user_input,
        max_model_calls: config.max_model_calls,
        max_plan_steps: config.max_plan_steps,
        step_settle_ms: config.step_settle_ms,
        locator_base_url: config.locator_base_url.clone(),
        locator_model: config.locator_model.clone(),
        locator_api_key_set: !config.locator_api_key.trim().is_empty(),
        locator_timeout_ms: config.locator_timeout_ms,
        ocr_base_url: config.ocr_base_url.clone(),
        ocr_model: config.ocr_model.clone(),
        ocr_api_key_set: !config.ocr_api_key.trim().is_empty(),
        watch_max_ms: config.watch_max_ms,
        watch_max_clicks: config.watch_max_clicks,
    }
}

/// Secret-free probe result: the outcome message is user-facing and the
/// resolved API key never leaves the process boundary.
#[derive(Clone, Debug)]
pub struct ModelProbeOutcome {
    pub max_context: Option<u32>,
    pub message: String,
}

pub type ModelCandidate = wunder_server::llm::ModelCandidate;

impl NativeDesktop {
    fn resolve_probe_target(
        &self,
        model_key: &str,
        api_key: Option<&str>,
    ) -> Result<(String, String, String, String, String)> {
        let key = model_key.trim();
        if key.is_empty() {
            bail!("模型标识为空");
        }
        let config = self.runtime.block_on(self.state().config_store.get());
        let entry = config
            .llm
            .models
            .get(key)
            .ok_or_else(|| anyhow!("模型配置不存在：{key}"))?;
        let provider = wunder_server::llm::normalize_provider(entry.provider.as_deref());
        let base_url = entry
            .base_url
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToString::to_string)
            .or_else(|| {
                wunder_server::llm::provider_default_base_url(&provider).map(str::to_string)
            })
            .ok_or_else(|| anyhow!("该模型未配置服务地址"))?;
        // An explicit probe key overrides the stored secret (the editor may
        // probe before saving); stored secrets stay inside the process.
        let secret = api_key
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToString::to_string)
            .or_else(|| {
                entry
                    .api_key
                    .clone()
                    .filter(|value| !value.trim().is_empty())
            })
            .unwrap_or_default();
        let model = entry
            .model
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| anyhow!("该模型未配置模型名称"))?
            .to_string();
        Ok((
            provider,
            base_url,
            secret,
            model,
            entry.model_type.clone().unwrap_or_default(),
        ))
    }

    /// Probe the context window of one configured model through the shared
    /// OpenAI-compatible resolver used by the desktop API.
    pub fn probe_model_context_window(
        &self,
        model_key: &str,
        api_key: Option<&str>,
    ) -> Result<ModelProbeOutcome> {
        let (provider, base_url, secret, model, _) =
            self.resolve_probe_target(model_key, api_key)?;
        self.probe_model_window(Some(model_key), &provider, &model, &base_url, Some(&secret))
    }

    /// Probe with explicit editor fields so an unsaved draft can be probed
    /// too. `model_key` names the stored entry the draft was opened from; it
    /// is only used to fall back to the stored address and secret when the
    /// draft leaves them blank.
    pub fn probe_model_window(
        &self,
        model_key: Option<&str>,
        provider: &str,
        model: &str,
        base_url: &str,
        api_key: Option<&str>,
    ) -> Result<ModelProbeOutcome> {
        let provider = wunder_server::llm::normalize_provider(Some(provider));
        let base_url = self.effective_probe_base_url(&provider, base_url, model_key)?;
        let secret = Self::probe_secret(api_key)
            .or_else(|| self.stored_probe_secret(model_key))
            .unwrap_or_default();
        if !wunder_server::llm::is_openai_compatible_provider(&provider) {
            return Ok(ModelProbeOutcome {
                max_context: None,
                message: "该提供方不支持上下文探测".into(),
            });
        }
        let outcome = self
            .runtime
            .block_on(wunder_server::llm::probe_openai_context_window(
                &base_url,
                &secret,
                model.trim(),
                15,
            ));
        match outcome {
            Ok(Some(value)) => Ok(ModelProbeOutcome {
                max_context: Some(value),
                message: format!("探测成功：上下文 {value}"),
            }),
            Ok(None) => Ok(ModelProbeOutcome {
                max_context: None,
                message: "提供方未返回上下文信息".into(),
            }),
            Err(error) => Ok(ModelProbeOutcome {
                max_context: None,
                message: format!("探测失败：{error}"),
            }),
        }
    }

    /// Return provider presets merged with the remote OpenAI-compatible model
    /// list. The result contains no credentials and is safe to project into a
    /// settings picker.
    pub fn probe_model_candidates(
        &self,
        provider: &str,
        base_url: &str,
        api_key: Option<&str>,
    ) -> Result<Vec<ModelCandidate>> {
        self.probe_model_candidates_for_model(None, provider, base_url, api_key)
    }

    pub fn probe_model_candidates_for_model(
        &self,
        model_key: Option<&str>,
        provider: &str,
        base_url: &str,
        api_key: Option<&str>,
    ) -> Result<Vec<ModelCandidate>> {
        let provider = wunder_server::llm::normalize_provider(Some(provider));
        let base_url = self.effective_probe_base_url(&provider, base_url, model_key)?;
        let presets = wunder_server::llm::model_candidates_for_provider(&provider);
        if !wunder_server::llm::supports_model_discovery(&provider) {
            return Ok(presets);
        }
        let secret = Self::probe_secret(api_key)
            .or_else(|| self.stored_probe_secret(model_key))
            .unwrap_or_default();
        let remote = self
            .runtime
            .block_on(wunder_server::llm::discover_provider_models(
                &provider, &base_url, &secret, 15,
            ))?;
        Ok(wunder_server::llm::merge_model_candidates(
            &provider, presets, remote,
        ))
    }

    fn stored_probe_secret(&self, model_key: Option<&str>) -> Option<String> {
        let key = model_key?.trim();
        if key.is_empty() {
            return None;
        }
        self.runtime
            .block_on(self.state().config_store.get())
            .llm
            .models
            .get(key)
            .and_then(|model| model.api_key.clone())
            .filter(|value| !value.trim().is_empty())
    }

    /// Probe the voice list of one configured TTS model.
    pub fn probe_model_voices(
        &self,
        model_key: &str,
        api_key: Option<&str>,
    ) -> Result<Vec<String>> {
        let (provider, base_url, secret, model, model_type) =
            self.resolve_probe_target(model_key, api_key)?;
        if model_type != "tts" {
            bail!("只有语音合成模型支持语音列表探测");
        }
        self.probe_model_voice_list(Some(model_key), &provider, &model, &base_url, Some(&secret))
    }

    /// Voice-list probe with explicit editor fields (unsaved drafts allowed).
    /// `model_key` is only used for the stored address/secret fallback.
    pub fn probe_model_voice_list(
        &self,
        model_key: Option<&str>,
        provider: &str,
        model: &str,
        base_url: &str,
        api_key: Option<&str>,
    ) -> Result<Vec<String>> {
        let provider = wunder_server::llm::normalize_provider(Some(provider));
        if model.trim().is_empty() {
            bail!("模型名称为空");
        }
        let base_url = self.effective_probe_base_url(&provider, base_url, model_key)?;
        let secret = Self::probe_secret(api_key)
            .or_else(|| self.stored_probe_secret(model_key))
            .unwrap_or_default();
        if !wunder_server::llm::is_openai_compatible_provider(&provider) {
            bail!("该提供方不支持语音列表探测");
        }
        let voices = self
            .runtime
            .block_on(wunder_server::multimodal_models::probe_tts_voices(
                &base_url,
                &secret,
                model.trim(),
                15,
            ))?;
        Ok(voices)
    }

    fn effective_probe_base_url(
        &self,
        provider: &str,
        base_url: &str,
        model_key: Option<&str>,
    ) -> Result<String> {
        let trimmed = base_url.trim();
        if !trimmed.is_empty() {
            return Ok(trimmed.to_string());
        }
        // The editor may leave the field blank while the stored entry already
        // has an address; probe what is actually configured then.
        if let Some(stored) = self.stored_model_base_url(model_key) {
            return Ok(stored);
        }
        wunder_server::llm::provider_default_base_url(provider)
            .map(str::to_string)
            .ok_or_else(|| anyhow!("该模型未配置服务地址"))
    }

    fn stored_model_base_url(&self, model_key: Option<&str>) -> Option<String> {
        let key = model_key?.trim();
        if key.is_empty() {
            return None;
        }
        self.runtime
            .block_on(self.state().config_store.get())
            .llm
            .models
            .get(key)
            .and_then(|model| model.base_url.clone())
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    }

    /// Probe secrets: only an explicit editor override reaches the probe;
    /// stored secrets are resolved by the key-based variants. Secrets never
    /// leave the process.
    fn probe_secret(api_key: Option<&str>) -> Option<String> {
        api_key
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToString::to_string)
    }
}

#[cfg(test)]
mod automation_hotkey_tests {
    use super::{normalize_brain_reasoning_effort, normalize_hotkey};

    #[test]
    fn accepts_modifier_chords_and_normalizes_case() {
        assert_eq!(normalize_hotkey("ctrl+shift+space").unwrap(), "Ctrl+Shift+Space");
        assert_eq!(normalize_hotkey("Alt+F5").unwrap(), "Alt+F5");
        assert_eq!(normalize_hotkey("meta+enter").unwrap(), "Meta+Enter");
    }

    #[test]
    fn normalizes_brain_reasoning_effort() {
        assert_eq!(normalize_brain_reasoning_effort("").unwrap(), "");
        assert_eq!(normalize_brain_reasoning_effort(" auto ").unwrap(), "");
        assert_eq!(normalize_brain_reasoning_effort("DEFAULT").unwrap(), "");
        assert_eq!(normalize_brain_reasoning_effort("High").unwrap(), "high");
        assert_eq!(normalize_brain_reasoning_effort("x-high").unwrap(), "xhigh");
        assert_eq!(normalize_brain_reasoning_effort("none").unwrap(), "none");
        assert!(normalize_brain_reasoning_effort("bogus").is_err());
    }

    #[test]
    fn rejects_bare_keys_and_unknown_names() {
        assert!(normalize_hotkey("space").is_err());
        assert!(normalize_hotkey("Ctrl+Shift").is_err());
        assert!(normalize_hotkey("Ctrl+Banana").is_err());
        assert!(normalize_hotkey("Ctrl+A+B").is_err());
        assert!(normalize_hotkey("").is_err());
    }
}
