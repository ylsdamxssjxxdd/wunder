// Config loading and YAML utilities.
use crate::drawio_config::DrawioConfig;
use crate::onlyoffice_config::OnlyOfficeConfig;
use serde::de::{self, Deserializer, Visitor};
use serde::{Deserialize, Serialize};
use serde_yaml::Value;
use std::collections::HashMap;
use std::env;
use std::fmt;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Config {
    #[serde(default)]
    pub security: SecurityConfig,
    #[serde(default)]
    pub cors: CorsConfig,
    #[serde(default)]
    pub server: ServerConfig,
    #[serde(default)]
    pub i18n: I18nConfig,
    #[serde(default)]
    pub llm: LlmConfig,
    #[serde(default)]
    pub tools: ToolsConfig,
    #[serde(default)]
    pub hooks: HooksConfig,
    #[serde(default)]
    pub browser: BrowserConfig,
    #[serde(default)]
    pub cron: CronConfig,
    #[serde(default)]
    pub workspace: WorkspaceConfig,
    #[serde(default)]
    pub onlyoffice: OnlyOfficeConfig,
    #[serde(default)]
    pub drawio: DrawioConfig,
    #[serde(default)]
    pub mcp: McpConfig,
    /// 同步接口：管理员手动开启的系统 MCP，供外部智能体维护 wunder。
    #[serde(default)]
    pub sync: SyncConfig,
    #[serde(default)]
    pub lsp: LspConfig,
    #[serde(default)]
    pub skills: SkillsConfig,
    #[serde(default)]
    pub knowledge: KnowledgeConfig,
    #[serde(default)]
    pub ragflow: RagflowConfig,
    #[serde(default)]
    pub vector_store: VectorStoreConfig,
    #[serde(default)]
    pub observability: ObservabilityConfig,
    #[serde(default)]
    pub storage: StorageConfig,
    #[serde(default)]
    pub channels: ChannelsConfig,
    #[serde(default)]
    pub gateway: GatewayConfig,
    #[serde(default)]
    pub agent_queue: AgentQueueConfig,
    #[serde(default)]
    pub user_agents: UserAgentsConfig,
    #[serde(default)]
    pub prompt_templates: PromptTemplatesConfig,
    #[serde(default)]
    pub project_doc: ProjectDocConfig,
    #[serde(default)]
    pub cloud: CloudConfig,
    #[serde(default)]
    pub interlink: InterlinkConfig,
}

/// Cloud access for local clients (desktop/cli logging into this server):
/// per-user model-call concurrency, queue bounds, device-log retention and
/// the set of models exposed to local clients.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloudConfig {
    #[serde(default = "default_cloud_enabled")]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub enabled: bool,
    #[serde(default = "default_cloud_max_concurrent_calls_per_user")]
    pub max_concurrent_calls_per_user: usize,
    #[serde(default)]
    pub queue: CloudQueueConfig,
    #[serde(default = "default_cloud_log_retention_days")]
    pub log_retention_days: u32,
    /// Empty = all `expose=true` llm models; non-empty = explicit allow list.
    #[serde(default)]
    pub expose_models: Vec<String>,
}

impl Default for CloudConfig {
    fn default() -> Self {
        Self {
            enabled: default_cloud_enabled(),
            max_concurrent_calls_per_user: default_cloud_max_concurrent_calls_per_user(),
            queue: CloudQueueConfig::default(),
            log_retention_days: default_cloud_log_retention_days(),
            expose_models: Vec::new(),
        }
    }
}

fn default_cloud_enabled() -> bool {
    true
}

fn default_cloud_max_concurrent_calls_per_user() -> usize {
    2
}

fn default_cloud_log_retention_days() -> u32 {
    30
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloudQueueConfig {
    #[serde(default = "default_cloud_queue_retry_after_ms")]
    pub retry_after_ms: u64,
    #[serde(default = "default_cloud_queue_max_wait_s")]
    pub max_wait_s: u64,
    #[serde(default = "default_cloud_queue_max_queue_per_user")]
    pub max_queue_per_user: usize,
}

impl Default for CloudQueueConfig {
    fn default() -> Self {
        Self {
            retry_after_ms: default_cloud_queue_retry_after_ms(),
            max_wait_s: default_cloud_queue_max_wait_s(),
            max_queue_per_user: default_cloud_queue_max_queue_per_user(),
        }
    }
}

fn default_cloud_queue_retry_after_ms() -> u64 {
    3000
}

fn default_cloud_queue_max_wait_s() -> u64 {
    300
}

fn default_cloud_queue_max_queue_per_user() -> usize {
    32
}

/// Cloud<->local interlink (unified presence, tunnel, workspace shadows,
/// remote commands). See docs/云端本地互通方案.md.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InterlinkConfig {
    #[serde(default = "default_interlink_enabled")]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub enabled: bool,
    #[serde(default = "default_interlink_max_channels_per_device")]
    pub max_channels_per_device: usize,
    #[serde(default = "default_interlink_heartbeat_s")]
    pub heartbeat_s: u64,
    #[serde(default = "default_interlink_presence_ttl_s")]
    pub presence_ttl_s: u64,
    #[serde(default = "default_interlink_command_timeout_s")]
    pub command_timeout_s: u64,
    #[serde(default = "default_interlink_inflight_per_node")]
    pub inflight_per_node: usize,
    #[serde(default = "default_interlink_offline_queue_per_user")]
    pub offline_queue_per_user: usize,
    /// Command kinds that always require on-device approval.
    #[serde(default = "default_interlink_require_approval_defaults")]
    pub require_approval_defaults: Vec<String>,
    #[serde(default = "default_interlink_file_chunk_kb")]
    pub file_chunk_kb: usize,
    #[serde(default)]
    pub shadow: InterlinkShadowConfig,
    /// Retention for the command ledger and the audit trail.
    #[serde(default = "default_interlink_command_retention_days")]
    pub command_retention_days: u32,
    #[serde(default = "default_interlink_audit_retention_days")]
    pub audit_retention_days: u32,
    /// Retention of a workspace shadow after its node was last seen. Covers the
    /// long-silent and revoked devices whose projection nobody refreshes any
    /// more; a revoked device is purged immediately, this is the back stop.
    #[serde(default = "default_interlink_shadow_retention_days")]
    pub shadow_retention_days: u32,
    /// Alert hook endpoint (docs §9.4). Empty means alerts are only written to
    /// the audit trail, nothing leaves the process.
    #[serde(default)]
    pub alert_webhook: String,
}

impl Default for InterlinkConfig {
    fn default() -> Self {
        Self {
            enabled: default_interlink_enabled(),
            max_channels_per_device: default_interlink_max_channels_per_device(),
            heartbeat_s: default_interlink_heartbeat_s(),
            presence_ttl_s: default_interlink_presence_ttl_s(),
            command_timeout_s: default_interlink_command_timeout_s(),
            inflight_per_node: default_interlink_inflight_per_node(),
            offline_queue_per_user: default_interlink_offline_queue_per_user(),
            require_approval_defaults: default_interlink_require_approval_defaults(),
            file_chunk_kb: default_interlink_file_chunk_kb(),
            shadow: InterlinkShadowConfig::default(),
            command_retention_days: default_interlink_command_retention_days(),
            audit_retention_days: default_interlink_audit_retention_days(),
            shadow_retention_days: default_interlink_shadow_retention_days(),
            alert_webhook: String::new(),
        }
    }
}

fn default_interlink_enabled() -> bool {
    true
}

fn default_interlink_max_channels_per_device() -> usize {
    1
}

fn default_interlink_heartbeat_s() -> u64 {
    25
}

fn default_interlink_presence_ttl_s() -> u64 {
    90
}

fn default_interlink_command_timeout_s() -> u64 {
    120
}

fn default_interlink_inflight_per_node() -> usize {
    8
}

fn default_interlink_offline_queue_per_user() -> usize {
    32
}

fn default_interlink_require_approval_defaults() -> Vec<String> {
    vec![
        "thread.create".to_string(),
        "thread.message".to_string(),
        "workspace.write".to_string(),
        "workspace.mkdir".to_string(),
        "workspace.move".to_string(),
        "workspace.copy".to_string(),
        "workspace.delete".to_string(),
        "tool.exec".to_string(),
        "agent.spawn".to_string(),
    ]
}

fn default_interlink_file_chunk_kb() -> usize {
    256
}

fn default_interlink_command_retention_days() -> u32 {
    180
}

fn default_interlink_audit_retention_days() -> u32 {
    365
}

/// Shadows are a privacy-sensitive projection, so their fallback retention is
/// far shorter than the ledger's: a node that has not re-synced for a month is
/// treated as gone.
fn default_interlink_shadow_retention_days() -> u32 {
    30
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InterlinkShadowConfig {
    #[serde(default = "default_interlink_shadow_threads_max")]
    pub threads_max: usize,
    #[serde(default = "default_interlink_shadow_tree_max_entries")]
    pub tree_max_entries: usize,
    #[serde(default = "default_interlink_shadow_tree_depth")]
    pub tree_depth: usize,
    #[serde(default = "default_interlink_shadow_interval_s")]
    pub interval_s: u64,
}

impl Default for InterlinkShadowConfig {
    fn default() -> Self {
        Self {
            threads_max: default_interlink_shadow_threads_max(),
            tree_max_entries: default_interlink_shadow_tree_max_entries(),
            tree_depth: default_interlink_shadow_tree_depth(),
            interval_s: default_interlink_shadow_interval_s(),
        }
    }
}

fn default_interlink_shadow_threads_max() -> usize {
    200
}

fn default_interlink_shadow_tree_max_entries() -> usize {
    500
}

fn default_interlink_shadow_tree_depth() -> usize {
    3
}

fn default_interlink_shadow_interval_s() -> u64 {
    300
}

/// Project instruction documents (`AGENTS.md`) folded into a thread prompt.
/// The snapshot is taken when a thread receives its first user message and is
/// frozen with the rest of that thread's system prompt.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectDocConfig {
    /// Include documents discovered from the workspace folder upward to the
    /// project root (the nearest ancestor holding `.git`).
    #[serde(default = "default_project_doc_enabled")]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub enabled: bool,
    /// Byte budget for the concatenated documents; the last one is truncated.
    #[serde(default = "default_project_doc_max_bytes")]
    pub max_bytes: usize,
}

impl Default for ProjectDocConfig {
    fn default() -> Self {
        Self {
            enabled: default_project_doc_enabled(),
            max_bytes: default_project_doc_max_bytes(),
        }
    }
}

fn default_project_doc_enabled() -> bool {
    true
}

fn default_project_doc_max_bytes() -> usize {
    32 * 1024
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PromptTemplatesConfig {
    /// Active prompt template pack id. `"default"` uses the built-in `./config/prompts` directory.
    #[serde(default = "default_prompt_templates_active")]
    pub active: String,
    /// Root directory that stores admin-managed prompt template packs.
    #[serde(default = "default_prompt_templates_root")]
    pub root: String,
}

impl Default for PromptTemplatesConfig {
    fn default() -> Self {
        Self {
            active: default_prompt_templates_active(),
            root: default_prompt_templates_root(),
        }
    }
}

fn default_prompt_templates_active() -> String {
    "default".to_string()
}

fn default_prompt_templates_root() -> String {
    "./config/data/prompt_templates".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SecurityConfig {
    pub api_key: Option<String>,
    pub external_auth_key: Option<String>,
    pub external_embed_preset_agent_name: Option<String>,
    pub external_embed_jwt_secret: Option<String>,
    pub external_embed_jwt_user_id_claim: Option<String>,
    #[serde(default)]
    pub allow_commands: Vec<String>,
    #[serde(default)]
    pub allow_paths: Vec<String>,
    #[serde(default)]
    pub deny_globs: Vec<String>,
    #[serde(default)]
    pub exec_policy_mode: Option<String>,
    /// CLI-only: approval mode for write/exec tools (suggest/auto_edit/full_auto).
    /// Server deployments typically leave this unset and rely on allow_paths/deny_globs + auth.
    #[serde(default)]
    pub approval_mode: Option<String>,
    #[serde(default = "default_allow_user_registration")]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub allow_user_registration: bool,
}

impl Default for SecurityConfig {
    fn default() -> Self {
        Self {
            api_key: None,
            external_auth_key: None,
            external_embed_preset_agent_name: None,
            external_embed_jwt_secret: None,
            external_embed_jwt_user_id_claim: None,
            allow_commands: Vec::new(),
            allow_paths: Vec::new(),
            deny_globs: Vec::new(),
            exec_policy_mode: None,
            approval_mode: None,
            allow_user_registration: default_allow_user_registration(),
        }
    }
}

fn default_allow_user_registration() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CorsConfig {
    pub allow_origins: Option<Vec<String>>,
    pub allow_methods: Option<Vec<String>>,
    pub allow_headers: Option<Vec<String>>,
    #[serde(
        default,
        deserialize_with = "crate::config::deserialize_optional_bool_from_any"
    )]
    pub allow_credentials: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerConfig {
    pub host: String,
    #[serde(deserialize_with = "deserialize_u16_from_any")]
    pub port: u16,
    pub stream_chunk_size: usize,
    pub max_active_sessions: usize,
    #[serde(
        default = "default_tool_failure_guard_threshold",
        deserialize_with = "deserialize_usize_from_any"
    )]
    pub tool_failure_guard_threshold: usize,
    #[serde(default = "default_server_mode")]
    pub mode: String,
    /// 云端版对外端口：管理端「用户管理 → 登入」据此对齐云端版地址。
    /// 通常由部署环境通过 `WUNDER_PUBLIC_FRONTEND_PORT` 注入。
    #[serde(default)]
    pub public_frontend_port: Option<u16>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            host: "0.0.0.0".to_string(),
            port: 8000,
            stream_chunk_size: 1024,
            max_active_sessions: 300,
            tool_failure_guard_threshold: default_tool_failure_guard_threshold(),
            mode: "api".to_string(),
            public_frontend_port: None,
        }
    }
}

fn default_tool_failure_guard_threshold() -> usize {
    5
}

fn default_server_mode() -> String {
    "api".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct I18nConfig {
    pub default_language: String,
    pub supported_languages: Vec<String>,
    #[serde(default)]
    pub aliases: HashMap<String, String>,
}

impl Default for I18nConfig {
    fn default() -> Self {
        Self {
            default_language: "zh-CN".to_string(),
            supported_languages: vec!["zh-CN".to_string(), "en-US".to_string()],
            aliases: HashMap::new(),
        }
    }
}

/// 子智能体并发上限的缺省值：模型能力块未声明时，一条线程同时最多派生 4 个子智能体。
pub const DEFAULT_SUBAGENT_MAX_CONCURRENT: usize = 4;
/// 子智能体并发上限的硬上限，避免配置把运行环境拖进无界并发。
pub const MAX_SUBAGENT_MAX_CONCURRENT: usize = 64;

/// 单个模型配置的子智能体能力块，持久化在 `llm.models.<key>.subagent`。
///
/// 旧配置没有这一块（`LlmModelConfig::subagent == None`），读取时按
/// `enabled = false`、`max_concurrent = 4`、无子模型处理，行为保持不变。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentCapabilityConfig {
    /// 把该模型设为默认子智能体模型。子智能体派发在模型未显式指定时使用它。
    #[serde(default, deserialize_with = "deserialize_bool_from_any")]
    pub enabled: bool,
    /// 该模型所在线程同时可运行的子智能体数量上限。
    #[serde(
        default = "default_subagent_max_concurrent",
        deserialize_with = "deserialize_usize_from_any"
    )]
    pub max_concurrent: usize,
    /// 子智能体实际使用的模型；空值表示沿用本模型。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_model: Option<String>,
}

impl Default for SubagentCapabilityConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            max_concurrent: DEFAULT_SUBAGENT_MAX_CONCURRENT,
            child_model: None,
        }
    }
}

fn default_subagent_max_concurrent() -> usize {
    DEFAULT_SUBAGENT_MAX_CONCURRENT
}

impl SubagentCapabilityConfig {
    /// 空白子模型视为“沿用本模型”，并发数收敛到 `1..=MAX`。
    pub fn normalized(&self) -> Self {
        Self {
            enabled: self.enabled,
            max_concurrent: self.effective_max_concurrent(),
            child_model: self
                .child_model
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string),
        }
    }

    /// 真正生效的并发上限：0 与超限值都被收敛，绝不返回 0。
    pub fn effective_max_concurrent(&self) -> usize {
        self.max_concurrent.clamp(1, MAX_SUBAGENT_MAX_CONCURRENT)
    }

    /// 子模型键（已去空白）。
    pub fn child_model_key(&self) -> Option<&str> {
        self.child_model
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LlmConfig {
    #[serde(default)]
    pub default: String,
    #[serde(default)]
    pub default_embedding: Option<String>,
    #[serde(default)]
    pub default_asr: Option<String>,
    #[serde(default)]
    pub default_tts: Option<String>,
    #[serde(default)]
    pub default_image: Option<String>,
    #[serde(default)]
    pub default_video: Option<String>,
    /// 决策模型默认键（Laya `/v1/systemone` 接口）。
    #[serde(default)]
    pub default_decision: Option<String>,
    #[serde(default)]
    pub models: HashMap<String, LlmModelConfig>,
    #[serde(default)]
    pub virtual_replay: VirtualLlmConfig,
}

impl LlmConfig {
    /// 该模型的子智能体能力块；未声明时返回带默认值的块（旧配置兼容）。
    pub fn subagent_capability(&self, model_key: Option<&str>) -> SubagentCapabilityConfig {
        model_key
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .and_then(|key| self.models.get(key))
            .and_then(|model| model.subagent.as_ref())
            .map(SubagentCapabilityConfig::normalized)
            .unwrap_or_default()
    }

    /// 被显式标记为“默认子智能体”的模型键，按字典序稳定排序。
    ///
    /// 允许配置里出现多个标记（例如手工编辑 YAML），派发端始终取第一个，
    /// 保证同一份配置给出同一个结果；写入口会保证只有一个是标记态。
    pub fn subagent_default_models(&self) -> Vec<String> {
        let mut keys = self
            .models
            .iter()
            .filter(|(_, model)| {
                model
                    .subagent
                    .as_ref()
                    .is_some_and(|capability| capability.enabled)
            })
            .map(|(key, _)| key.trim().to_string())
            .filter(|key| !key.is_empty())
            .collect::<Vec<_>>();
        keys.sort();
        keys.dedup();
        keys
    }

    /// 默认子智能体模型的键；没有标记时返回 `None`（派发端回落到默认模型）。
    pub fn subagent_default_model(&self) -> Option<String> {
        self.subagent_default_models().into_iter().next()
    }

    /// 设置或清除“默认子智能体”标记，返回该模型是否存在。
    ///
    /// 默认子智能体是单一席位：开启一个会清掉其它模型的同名标记。
    pub fn set_subagent_default_model(&mut self, model_key: &str, enabled: bool) -> bool {
        let key = model_key.trim();
        if !self.models.contains_key(key) {
            return false;
        }
        for (name, model) in self.models.iter_mut() {
            let keep = enabled && name == key;
            match model.subagent.as_mut() {
                Some(capability) => capability.enabled = keep,
                None if keep => {
                    model.subagent = Some(SubagentCapabilityConfig {
                        enabled: true,
                        ..SubagentCapabilityConfig::default()
                    })
                }
                None => {}
            }
        }
        true
    }

    /// 改名或删除模型后修正子智能体引用：`new_key == None` 表示模型被移除。
    ///
    /// 删除时清掉标记与指向它的子模型，避免派发端命中一个不存在的模型。
    pub fn retarget_subagent_references(&mut self, old_key: &str, new_key: Option<&str>) {
        let old_key = old_key.trim();
        if old_key.is_empty() {
            return;
        }
        let new_key = new_key.map(str::trim).filter(|value| !value.is_empty());
        if new_key.is_none() {
            // 模型被移除时连同默认子智能体席位一起释放。
            if let Some(capability) = self
                .models
                .get_mut(old_key)
                .and_then(|model| model.subagent.as_mut())
            {
                capability.enabled = false;
            }
        }
        for (name, model) in self.models.iter_mut() {
            let Some(capability) = model.subagent.as_mut() else {
                continue;
            };
            if !capability
                .child_model_key()
                .is_some_and(|value| value == old_key)
            {
                continue;
            }
            // 改名后跟随新键；删除或改名后指向自身则不再需要覆盖。
            capability.child_model = match new_key {
                Some(key) if key != name.as_str() => Some(key.to_string()),
                _ => None,
            };
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VirtualLlmConfig {
    #[serde(default = "default_virtual_llm_logs_root")]
    pub logs_root: String,
    #[serde(default)]
    pub enabled_logs: Vec<VirtualLlmLogConfig>,
}

impl Default for VirtualLlmConfig {
    fn default() -> Self {
        Self {
            logs_root: default_virtual_llm_logs_root(),
            enabled_logs: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct VirtualLlmLogConfig {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub file: String,
    #[serde(default)]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub enabled: bool,
    #[serde(default)]
    pub format: String,
    #[serde(default)]
    pub user_rounds: usize,
    #[serde(default)]
    pub size_bytes: u64,
    #[serde(default)]
    pub uploaded_at: String,
}

fn default_virtual_llm_logs_root() -> String {
    "./config/data/virtual_llm_logs".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentQueueConfig {
    #[serde(default = "default_agent_queue_enabled")]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub enabled: bool,
    #[serde(default = "default_agent_queue_poll_interval_ms")]
    pub poll_interval_ms: u64,
    #[serde(default = "default_agent_queue_max_retries")]
    pub max_retries: u32,
    #[serde(default = "default_agent_queue_task_ttl_s")]
    pub task_ttl_s: u64,
}

impl Default for AgentQueueConfig {
    fn default() -> Self {
        Self {
            enabled: default_agent_queue_enabled(),
            poll_interval_ms: default_agent_queue_poll_interval_ms(),
            max_retries: default_agent_queue_max_retries(),
            task_ttl_s: default_agent_queue_task_ttl_s(),
        }
    }
}

fn default_agent_queue_enabled() -> bool {
    true
}

fn default_agent_queue_poll_interval_ms() -> u64 {
    1500
}

fn default_agent_queue_max_retries() -> u32 {
    2
}

fn default_agent_queue_task_ttl_s() -> u64 {
    24 * 60 * 60
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserAgentsConfig {
    #[serde(default = "default_user_agent_worker_cards_root")]
    pub worker_cards_root: String,
    #[serde(default = "default_user_agent_presets")]
    pub presets: Vec<UserAgentPresetConfig>,
}

impl Default for UserAgentsConfig {
    fn default() -> Self {
        Self {
            worker_cards_root: default_user_agent_worker_cards_root(),
            presets: default_user_agent_presets(),
        }
    }
}

fn default_user_agent_worker_cards_root() -> String {
    String::new()
}

/// Fields a bound user is allowed to customize on their single agent instance.
///
/// Admin presets declare the surface; everything else stays preset-controlled.
/// Missing keys default to `false` (preset owns the field), matching the frozen
/// contract in `docs/云端易用重构方案.md` §12.2.1.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresetCustomizable {
    #[serde(default)]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub system_prompt: bool,
    #[serde(default)]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub welcome: bool,
    #[serde(default)]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub model_name: bool,
    #[serde(default)]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub reasoning_effort: bool,
    #[serde(default)]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub tool_names: bool,
    #[serde(default)]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub approval_mode: bool,
}

impl PresetCustomizable {
    /// Contract field order for `customizable` payloads and logs.
    pub const FIELDS: [&'static str; 6] = [
        "system_prompt",
        "welcome",
        "model_name",
        "reasoning_effort",
        "tool_names",
        "approval_mode",
    ];

    /// Whether the bound user may edit `field` (unknown fields are preset-owned).
    pub fn allows(&self, field: &str) -> bool {
        match field {
            "system_prompt" => self.system_prompt,
            "welcome" => self.welcome,
            "model_name" => self.model_name,
            "reasoning_effort" => self.reasoning_effort,
            "tool_names" => self.tool_names,
            "approval_mode" => self.approval_mode,
            _ => false,
        }
    }

    /// Every field customizable; used when no preset governs the agent.
    pub const ALL: Self = Self {
        system_prompt: true,
        welcome: true,
        model_name: true,
        reasoning_effort: true,
        tool_names: true,
        approval_mode: true,
    };

    pub fn any(&self) -> bool {
        Self::FIELDS.iter().any(|field| self.allows(field))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserAgentPresetConfig {
    #[serde(default)]
    pub preset_id: String,
    #[serde(default = "default_user_agent_preset_revision")]
    pub revision: u64,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub system_prompt: String,
    #[serde(default)]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub preview_skill: bool,
    #[serde(default)]
    pub model_name: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default = "default_user_agent_preset_icon_name")]
    pub icon_name: String,
    #[serde(default = "default_user_agent_preset_icon_color")]
    pub icon_color: String,
    #[serde(default = "default_user_agent_preset_sandbox_container_id")]
    pub sandbox_container_id: i32,
    #[serde(default)]
    pub tool_names: Vec<String>,
    #[serde(default)]
    pub declared_tool_names: Vec<String>,
    #[serde(default)]
    pub declared_skill_names: Vec<String>,
    #[serde(default)]
    pub visible_unit_ids: Vec<String>,
    #[serde(default)]
    pub preset_questions: Vec<String>,
    #[serde(default = "default_user_agent_preset_approval_mode")]
    pub approval_mode: String,
    #[serde(default = "default_user_agent_preset_status")]
    pub status: String,
    /// Admin-declared customizable surface for users bound to this preset.
    #[serde(default)]
    pub customizable: PresetCustomizable,
}

fn default_user_agent_preset_revision() -> u64 {
    1
}

fn default_user_agent_preset_icon_name() -> String {
    "spark".to_string()
}

fn default_user_agent_preset_icon_color() -> String {
    "#94a3b8".to_string()
}

fn default_user_agent_preset_sandbox_container_id() -> i32 {
    1
}

fn default_user_agent_preset_approval_mode() -> String {
    "full_auto".to_string()
}

fn default_user_agent_preset_status() -> String {
    "active".to_string()
}

fn default_user_agent_presets() -> Vec<UserAgentPresetConfig> {
    Vec::new()
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LlmModelConfig {
    /// 子智能体能力：是否作为默认子智能体模型、并发上限与可选子模型。
    /// 旧配置没有这一块，读取端按 `SubagentCapabilityConfig::default()` 处理。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent: Option<SubagentCapabilityConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub simulation_speed: Option<crate::virtual_model::VirtualModelSpeed>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub simulation: Option<crate::virtual_model::VirtualModelOptions>,
    #[serde(default, alias = "enabled")]
    #[serde(deserialize_with = "crate::config::deserialize_optional_bool_from_any")]
    pub enable: Option<bool>,
    /// `true` exposes this llm model to logged-in local clients via
    /// `/wunder/cloud/v1/models`; absent/false keeps it server-only.
    #[serde(default)]
    #[serde(deserialize_with = "crate::config::deserialize_optional_bool_from_any")]
    pub expose: Option<bool>,
    pub provider: Option<String>,
    #[serde(default)]
    pub api_mode: Option<String>,
    pub base_url: Option<String>,
    pub api_key: Option<String>,
    pub model: Option<String>,
    #[serde(default)]
    pub temperature: Option<f32>,
    #[serde(default)]
    pub timeout_s: Option<u64>,
    #[serde(default)]
    pub max_rounds: Option<u32>,
    #[serde(default)]
    pub max_context: Option<u32>,
    #[serde(default)]
    pub max_output: Option<u32>,
    /// Provider request-body ceiling in bytes. Inline images are the usual
    /// reason a request crosses it; the runtime evicts older images first and
    /// fails fast with a readable error if the body still cannot fit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_request_bytes: Option<usize>,
    #[serde(default)]
    pub thinking_token_budget: Option<u32>,
    #[serde(default)]
    #[serde(deserialize_with = "crate::config::deserialize_optional_bool_from_any")]
    pub support_vision: Option<bool>,
    #[serde(default)]
    #[serde(deserialize_with = "crate::config::deserialize_optional_bool_from_any")]
    pub support_hearing: Option<bool>,
    #[serde(default)]
    #[serde(deserialize_with = "crate::config::deserialize_optional_bool_from_any")]
    pub stream: Option<bool>,
    #[serde(default)]
    #[serde(deserialize_with = "crate::config::deserialize_optional_bool_from_any")]
    pub stream_include_usage: Option<bool>,
    #[serde(default)]
    pub history_compaction_ratio: Option<f32>,
    #[serde(default)]
    pub tool_call_mode: Option<String>,
    #[serde(default)]
    pub reasoning_effort: Option<String>,
    #[serde(default)]
    pub model_type: Option<String>,
    #[serde(default)]
    pub stop: Option<Vec<String>>,
    #[serde(default)]
    #[serde(deserialize_with = "crate::config::deserialize_optional_bool_from_any")]
    pub mock_if_unconfigured: Option<bool>,
    #[serde(default)]
    pub tts_voice: Option<String>,
    #[serde(default)]
    pub tts_instructions: Option<String>,
    #[serde(default)]
    pub tts_response_format: Option<String>,
    #[serde(default)]
    pub tts_speed: Option<f32>,
    /// TTS 任务类型（Qwen3-TTS：CustomVoice / Base / VoiceDesign）。
    /// 显式填写可避免上游按 ref_audio 自动推断成 Base 而拒绝当前权重。
    #[serde(default)]
    pub tts_task_type: Option<String>,
    /// 固定随机种子：多段合成共用同一音色时压住采样漂移。
    #[serde(default)]
    pub tts_seed: Option<i64>,
    /// 默认参考音频：http(s)/data/file:// URI，或本地路径（自动转 file://）。
    /// 仅 Base（音色克隆）任务可用；CustomVoice 预设音色不需要。
    #[serde(default)]
    pub tts_ref_audio: Option<String>,
    /// 默认参考音频的准确原文；Base 任务的 ICL 克隆必填，留空则走 x-vector。
    #[serde(default)]
    pub tts_ref_text: Option<String>,
    #[serde(default)]
    pub asr_language: Option<String>,
    #[serde(default)]
    pub asr_prompt: Option<String>,
    #[serde(default)]
    pub asr_response_format: Option<String>,
    #[serde(default)]
    pub asr_temperature: Option<f32>,
    /// 文生图的默认输出尺寸；未指定尺寸时使用。
    /// 旧配置的单尺寸字段迁移为默认尺寸。
    #[serde(default, alias = "image_size")]
    pub image_default_size: Option<String>,
    /// 允许的尺寸上限：宽或高超出时按最大边等比缩小到上限内（修图同理，
    /// 输入图也会先缩到上限内），比例保持不变。
    #[serde(default)]
    pub image_max_size: Option<String>,
    #[serde(default)]
    pub image_response_format: Option<String>,
    #[serde(default)]
    pub image_output_format: Option<String>,
    #[serde(default)]
    pub image_negative_prompt: Option<String>,
    #[serde(default)]
    pub image_num_inference_steps: Option<u32>,
    #[serde(default)]
    pub image_guidance_scale: Option<f32>,
    /// 图生图的默认改动幅度（0~1）。放在模型配置里而不是交给模型现填：
    /// 调参项由部署方定，模型只描述“要改成什么”。
    #[serde(default)]
    pub image_strength: Option<f32>,
    #[serde(default)]
    pub video_size: Option<String>,
    #[serde(default)]
    pub video_seconds: Option<f32>,
    #[serde(default)]
    pub video_fps: Option<u32>,
    #[serde(default)]
    pub video_num_frames: Option<u32>,
    #[serde(default)]
    pub video_negative_prompt: Option<String>,
    #[serde(default)]
    pub video_num_inference_steps: Option<u32>,
    #[serde(default)]
    pub video_guidance_scale: Option<f32>,
    #[serde(default)]
    pub video_guidance_scale_2: Option<f32>,
    #[serde(default)]
    pub video_boundary_ratio: Option<f32>,
    #[serde(default)]
    pub video_flow_shift: Option<f32>,
    #[serde(default)]
    #[serde(deserialize_with = "crate::config::deserialize_optional_bool_from_any")]
    pub video_enable_frame_interpolation: Option<bool>,
    #[serde(default)]
    #[serde(deserialize_with = "crate::config::deserialize_optional_bool_from_any")]
    pub video_sync_mode: Option<bool>,
}

/// Context window assumed for a model that declares none. Compaction and the
/// remaining-context display both need a number, and "no limit" lets a thread
/// grow until the provider rejects the request instead of until it is compacted.
pub const DEFAULT_MODEL_CONTEXT_TOKENS: u32 = 131_072;

impl LlmModelConfig {
    /// The context window actually in force for this model: the configured
    /// value when it is usable, otherwise the built-in default.
    pub fn effective_max_context(&self) -> u32 {
        self.max_context
            .filter(|value| *value > 0)
            .unwrap_or(DEFAULT_MODEL_CONTEXT_TOKENS)
    }

    /// 该模型声明的子智能体能力块；未声明时返回默认块（旧配置兼容）。
    pub fn subagent_capability(&self) -> SubagentCapabilityConfig {
        self.subagent
            .as_ref()
            .map(SubagentCapabilityConfig::normalized)
            .unwrap_or_default()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ToolsConfig {
    /// Named baseline used when a new thread first selects its tool surface.
    /// The runtime freezes that selection per thread; changing this value only
    /// affects threads that have not established a profile yet.
    #[serde(default = "default_named_tool_profile")]
    pub profile: String,
    #[serde(default)]
    pub builtin: BuiltinToolsConfig,
    #[serde(default)]
    pub visibility: ToolVisibilityConfig,
    #[serde(default)]
    pub search: SearchToolConfig,
    #[serde(default)]
    pub web: WebToolsConfig,
    #[serde(default)]
    pub browser: BrowserToolConfig,
    #[serde(default)]
    pub desktop_control: DesktopControlConfig,
    /// Dive 桌面快操实验功能（输入条、全局热键、批量计划与可选快速定位）。
    /// 单点真源：桌面版设置页「自动化」分类读写这里，运行时工具直接读取。
    #[serde(default)]
    pub automation: AutomationConfig,
}

fn default_named_tool_profile() -> String {
    "authorized".to_string()
}

/// 工具生命周期钩子配置（对齐 dsh `hooks/hook-protocol` 风格）。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct HooksConfig {
    /// 是否启用钩子（默认关闭，避免影响既有行为）。
    #[serde(default)]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub enabled: bool,
    /// 声明的命令钩子列表。
    #[serde(default)]
    pub hooks: Vec<HookDefinition>,
}

/// 单条命令钩子定义。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct HookDefinition {
    /// 触发事件：`PreToolUse` / `PostToolUse`（大小写与分隔符不敏感）。
    #[serde(default)]
    pub event: String,
    /// 工具名匹配模式（支持 `*` 通配）；缺省或空数组表示匹配所有工具。
    #[serde(default)]
    pub matcher: Vec<String>,
    /// 要执行的 shell 命令；工具上下文 JSON 经 stdin 传入。
    #[serde(default)]
    pub command: String,
    /// 超时（毫秒），默认 60000。
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct ToolVisibilityConfig {
    #[serde(default)]
    pub rules: Vec<ToolVisibilityRule>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ToolVisibilityRule {
    pub name: String,
    #[serde(default)]
    pub visible_unit_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrowserConfig {
    #[serde(default)]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub enabled: bool,
    /// Active browser provider id; see `services::browser::provider`.
    #[serde(default = "default_browser_provider")]
    pub provider: String,
    #[serde(default = "default_browser_deployment")]
    pub deployment: String,
    #[serde(default = "default_browser_profile")]
    pub default_profile: String,
    #[serde(default)]
    pub control: BrowserControlConfig,
    #[serde(default)]
    pub limits: BrowserLimitsConfig,
    #[serde(default)]
    pub playwright: BrowserRuntimePlaywrightConfig,
    #[serde(default)]
    pub security: BrowserSecurityConfig,
    #[serde(default)]
    pub docker: BrowserDockerConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrowserControlConfig {
    #[serde(default = "default_browser_control_host")]
    pub host: String,
    #[serde(
        default = "default_browser_control_port",
        deserialize_with = "deserialize_u16_from_any"
    )]
    pub port: u16,
    #[serde(default)]
    pub auth_token: Option<String>,
    #[serde(default)]
    pub public_base_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrowserLimitsConfig {
    #[serde(
        default = "default_browser_max_sessions",
        deserialize_with = "deserialize_usize_from_any"
    )]
    pub max_sessions: usize,
    #[serde(
        default = "default_browser_idle_timeout_secs",
        deserialize_with = "deserialize_u64_from_any"
    )]
    pub idle_timeout_secs: u64,
    #[serde(
        default = "default_browser_max_tabs_per_session",
        deserialize_with = "deserialize_usize_from_any"
    )]
    pub max_tabs_per_session: usize,
    #[serde(
        default = "default_browser_prewarm_sessions",
        deserialize_with = "deserialize_usize_from_any"
    )]
    pub prewarm_sessions: usize,
    #[serde(
        default = "default_browser_max_snapshot_chars",
        deserialize_with = "deserialize_usize_from_any"
    )]
    pub max_snapshot_chars: usize,
    #[serde(
        default = "default_browser_max_download_bytes",
        deserialize_with = "deserialize_usize_from_any"
    )]
    pub max_download_bytes: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrowserRuntimePlaywrightConfig {
    #[serde(default = "default_browser_headless")]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub headless: bool,
    #[serde(default = "default_browser_viewport_width")]
    pub viewport_width: u32,
    #[serde(default = "default_browser_viewport_height")]
    pub viewport_height: u32,
    #[serde(default = "default_browser_timeout_secs")]
    pub timeout_secs: u64,
    #[serde(default)]
    pub python_path: Option<String>,
    #[serde(default)]
    pub browsers_path: Option<String>,
    #[serde(default)]
    pub launch_args: Vec<String>,
    /// Launch strategy aligned with deepseek-harness: "launch" starts a managed
    /// browser, "attach" connects to a user-provided CDP endpoint, "cdp" spawns
    /// `executable_path` with a remote-debugging port and drives it over CDP
    /// (normally entered through the automatic launch failure fallback).
    #[serde(default = "default_browser_launch_mode")]
    pub mode: String,
    /// Playwright channel name (e.g. "chrome", "msedge") to drive a system
    /// browser instead of the bundled Chromium.
    #[serde(default)]
    pub channel: Option<String>,
    /// Explicit browser executable path (use the user's own Chromium build).
    #[serde(default)]
    pub executable_path: Option<String>,
    /// CDP endpoint (http(s):// or ws://) used when `mode = "attach"`.
    #[serde(default)]
    pub attach_endpoint: Option<String>,
    /// After a failed direct launch, retry once by spawning the probed browser
    /// with a remote-debugging port and driving it over CDP. Offline-safe: the
    /// fallback never downloads anything.
    #[serde(default = "default_browser_cdp_fallback")]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub cdp_fallback: bool,
    /// Preferred remote-debugging port for the CDP fallback; 0 picks a free
    /// port at spawn time.
    #[serde(default)]
    pub cdp_port: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrowserSecurityConfig {
    #[serde(default)]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub allow_private_network: bool,
    #[serde(default)]
    pub hostname_allowlist: Vec<String>,
    #[serde(default = "default_browser_deny_file_scheme")]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub deny_file_scheme: bool,
    /// Advanced JavaScript execution is independent of ordinary browser use.
    #[serde(default)]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub allow_evaluate: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrowserDockerConfig {
    #[serde(default)]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub enabled: bool,
    #[serde(default = "default_browser_headless")]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub force_headless: bool,
    #[serde(default = "default_browser_docker_use_no_sandbox")]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub use_no_sandbox: bool,
    #[serde(default = "default_browser_docker_disable_dev_shm_usage")]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub disable_dev_shm_usage: bool,
    #[serde(default = "default_browser_docker_browser_data_root")]
    pub browser_data_root: String,
    #[serde(default = "default_browser_docker_downloads_root")]
    pub downloads_root: String,
    #[serde(default)]
    pub extra_launch_args: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CronConfig {
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub enabled: bool,
    #[serde(default, deserialize_with = "deserialize_usize_from_any")]
    pub max_concurrent_runs: usize,
    #[serde(default, deserialize_with = "deserialize_u64_from_any")]
    pub poll_interval_ms: u64,
    #[serde(default, deserialize_with = "deserialize_u64_from_any")]
    pub max_idle_sleep_ms: u64,
    #[serde(default, deserialize_with = "deserialize_u64_from_any")]
    pub idle_retry_ms: u64,
    #[serde(default, deserialize_with = "deserialize_u64_from_any")]
    pub max_busy_wait_ms: u64,
    #[serde(default, deserialize_with = "deserialize_u64_from_any")]
    pub lease_ttl_ms: u64,
    #[serde(default, deserialize_with = "deserialize_u64_from_any")]
    pub lease_heartbeat_ms: u64,
    #[serde(default, deserialize_with = "deserialize_usize_from_any")]
    pub max_consecutive_failures: usize,
}

impl Default for CronConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_concurrent_runs: 1,
            poll_interval_ms: 1000,
            max_idle_sleep_ms: 5000,
            idle_retry_ms: 2000,
            max_busy_wait_ms: 120_000,
            lease_ttl_ms: 300_000,
            lease_heartbeat_ms: 60_000,
            max_consecutive_failures: 5,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct BuiltinToolsConfig {
    #[serde(default)]
    pub enabled: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SearchToolConfig {
    #[serde(default)]
    pub rg_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct WebToolsConfig {
    #[serde(default)]
    pub search: WebSearchToolConfig,
    #[serde(default)]
    pub fetch: WebFetchToolConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebSearchToolConfig {
    #[serde(default = "default_web_search_enabled")]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub enabled: bool,
    #[serde(default = "default_web_search_provider")]
    pub provider: String,
    #[serde(
        default = "default_web_search_count",
        deserialize_with = "deserialize_usize_from_any"
    )]
    pub count: usize,
    #[serde(
        default = "default_web_search_max_result_chars",
        deserialize_with = "deserialize_usize_from_any"
    )]
    pub max_result_chars: usize,
    #[serde(
        default = "default_web_search_cache_ttl_secs",
        deserialize_with = "deserialize_u64_from_any"
    )]
    pub cache_ttl_secs: u64,
    #[serde(default)]
    pub firecrawl: WebSearchFirecrawlConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebSearchFirecrawlConfig {
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default = "default_web_fetch_firecrawl_base_url")]
    pub base_url: String,
    #[serde(
        default = "default_web_search_firecrawl_timeout_secs",
        deserialize_with = "deserialize_u64_from_any"
    )]
    pub timeout_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebFetchToolConfig {
    #[serde(default = "default_web_fetch_enabled")]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub enabled: bool,
    #[serde(default = "default_web_fetch_provider")]
    pub provider: String,
    #[serde(
        default = "default_web_fetch_timeout_secs",
        deserialize_with = "deserialize_u64_from_any"
    )]
    pub timeout_secs: u64,
    #[serde(
        default = "default_web_fetch_max_redirects",
        deserialize_with = "deserialize_usize_from_any"
    )]
    pub max_redirects: usize,
    #[serde(
        default = "default_web_fetch_max_response_bytes",
        deserialize_with = "deserialize_usize_from_any"
    )]
    pub max_response_bytes: usize,
    #[serde(
        default = "default_web_fetch_max_chars",
        deserialize_with = "deserialize_usize_from_any"
    )]
    pub max_chars: usize,
    #[serde(
        default = "default_web_fetch_max_chars_cap",
        deserialize_with = "deserialize_usize_from_any"
    )]
    pub max_chars_cap: usize,
    #[serde(
        default = "default_web_fetch_cache_ttl_secs",
        deserialize_with = "deserialize_u64_from_any"
    )]
    pub cache_ttl_secs: u64,
    #[serde(default)]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub allow_private_network: bool,
    #[serde(default)]
    pub hostname_allowlist: Vec<String>,
    #[serde(default = "default_web_fetch_user_agent")]
    pub user_agent: String,
    #[serde(default)]
    pub firecrawl: WebFetchFirecrawlConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebFetchFirecrawlConfig {
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default = "default_web_fetch_firecrawl_base_url")]
    pub base_url: String,
    #[serde(
        default = "default_web_fetch_firecrawl_timeout_secs",
        deserialize_with = "deserialize_u64_from_any"
    )]
    pub timeout_secs: u64,
    #[serde(default = "default_web_fetch_firecrawl_only_main_content")]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub only_main_content: bool,
    #[serde(
        default = "default_web_fetch_firecrawl_max_age_ms",
        deserialize_with = "deserialize_u64_from_any"
    )]
    pub max_age_ms: u64,
    #[serde(default = "default_web_fetch_firecrawl_proxy")]
    pub proxy: String,
    #[serde(default = "default_web_fetch_firecrawl_store_in_cache")]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub store_in_cache: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrowserToolConfig {
    #[serde(default)]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub enabled: bool,
    #[serde(default = "default_browser_headless")]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub headless: bool,
    #[serde(default = "default_browser_viewport_width")]
    pub viewport_width: u32,
    #[serde(default = "default_browser_viewport_height")]
    pub viewport_height: u32,
    #[serde(default = "default_browser_timeout_secs")]
    pub timeout_secs: u64,
    #[serde(default = "default_browser_idle_timeout_secs")]
    pub idle_timeout_secs: u64,
    #[serde(default = "default_browser_max_sessions")]
    pub max_sessions: usize,
    #[serde(default)]
    pub python_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DesktopControlConfig {
    #[serde(default)]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub enabled: bool,
    #[serde(default = "default_desktop_control_norm_width")]
    pub norm_width: i32,
    #[serde(default = "default_desktop_control_norm_height")]
    pub norm_height: i32,
    #[serde(default = "default_desktop_control_max_frames")]
    pub max_frames: usize,
    #[serde(default = "default_desktop_control_capture_timeout_ms")]
    pub capture_timeout_ms: u64,
}

/// Dive 桌面快操（实验功能）配置。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutomationConfig {
    /// 实验功能总开关。关闭时输入条、全局热键与批量/定位工具都不可用。
    #[serde(default)]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub enabled: bool,
    /// 全局热键，例如 `Ctrl+Shift+Space`。
    #[serde(default = "default_automation_hotkey")]
    pub hotkey: String,
    /// `brain` 角色：Dive 线程使用的 LLM 模型键；空 = 继承线程/默认模型。
    #[serde(default)]
    pub brain_model: String,
    /// `brain` 思考等级：空/auto = 跟随模型默认（与主聊天一致），
    /// 其余为 none/minimal/low/medium/high/xhigh。
    #[serde(default)]
    pub brain_reasoning_effort: String,
    /// `speech` 角色：语音识别模型键；空 = 自动选默认 ASR，`disabled` = 关闭语音。
    #[serde(default)]
    pub speech_model: String,
    /// `decide` 角色的执行模式：`standard` / `confirm_all` / `dry_run`。
    /// 空值沿用旧配置的 `confirm_every_step` 兼容语义。
    #[serde(default)]
    pub execution_mode: String,
    /// 语音转写完成后自动提交任务（关闭时只放回输入框）。
    #[serde(default = "default_automation_true")]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub voice_auto_submit: bool,
    /// 全双工语音：Dive 模式期间持续监听，任务执行与播报期间也可开口打断。
    #[serde(default = "default_automation_true")]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub full_duplex: bool,
    /// 允许手动语音识别：关闭全双工时，可用输入条语音按钮或 F3 单次识别。
    #[serde(default)]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub manual_voice: bool,
    /// 任务完成后用默认 TTS 模型朗读回复（需要已配置 TTS 模型）。
    #[serde(default)]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub voice_reply: bool,
    /// 额外提示词：追加到堕落模式系统提示词末尾；空 = 不追加。
    #[serde(default)]
    pub extra_prompt: String,
    /// 唤醒词：空 = 不启用；非空时只处理以该词开头的语音，多个用逗号分隔。
    #[serde(default)]
    pub wake_word: String,
    /// 任务执行中对本地无法确定的语音，额外调用模型做一次可寻址性复核。
    /// 关闭时任务执行中只接受明确指令与停止/取消，其余语音直接忽略。
    #[serde(default)]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub voice_address_check: bool,
    /// 语义复核模型键：空 = 沿用 brain / 默认语言模型；指向决策模型时走决策模型接口。
    #[serde(default)]
    pub voice_check_model: String,
    /// 旧版「每个动作都确认」开关；新配置以 `execution_mode = "confirm_all"` 为准，
    /// 保留字段只为兼容既有 `wunder.yaml`。
    #[serde(default)]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub confirm_every_step: bool,
    /// 检测到用户自己移动鼠标/键盘时暂停正在执行的计划。
    #[serde(default = "default_automation_true")]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub pause_on_user_input: bool,
    /// 每条指令允许的模型调用次数上限。
    #[serde(default = "default_automation_max_model_calls")]
    pub max_model_calls: usize,
    /// `桌面计划` 单次最多执行的步骤数。
    #[serde(default = "default_automation_max_plan_steps")]
    pub max_plan_steps: usize,
    /// 批内需要观测的步骤执行后的短暂稳定等待（毫秒）。
    #[serde(default = "default_automation_step_settle_ms")]
    pub step_settle_ms: u64,
    /// 可选界面定位模型端点（OpenAI 兼容 `/chat/completions`，视觉）。
    #[serde(default)]
    pub locator_base_url: String,
    #[serde(default)]
    pub locator_api_key: String,
    #[serde(default)]
    pub locator_model: String,
    #[serde(default = "default_automation_locator_timeout_ms")]
    pub locator_timeout_ms: u64,
    /// 可选 OCR 校验端点（OpenAI 兼容视觉端点）；为空时跳过文字校验。
    #[serde(default)]
    pub ocr_base_url: String,
    #[serde(default)]
    pub ocr_api_key: String,
    #[serde(default)]
    pub ocr_model: String,
    /// `桌面循环点击` 的最长持续时间与总次数硬上限。
    #[serde(default = "default_automation_watch_max_ms")]
    pub watch_max_ms: u64,
    #[serde(default = "default_automation_watch_max_clicks")]
    pub watch_max_clicks: usize,
}

impl Default for AutomationConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            hotkey: default_automation_hotkey(),
            brain_model: String::new(),
            brain_reasoning_effort: String::new(),
            speech_model: String::new(),
            execution_mode: String::new(),
            voice_auto_submit: true,
            full_duplex: true,
            manual_voice: false,
            voice_reply: false,
            extra_prompt: String::new(),
            wake_word: String::new(),
            voice_address_check: false,
            voice_check_model: String::new(),
            confirm_every_step: false,
            pause_on_user_input: true,
            max_model_calls: default_automation_max_model_calls(),
            max_plan_steps: default_automation_max_plan_steps(),
            step_settle_ms: default_automation_step_settle_ms(),
            locator_base_url: String::new(),
            locator_api_key: String::new(),
            locator_model: String::new(),
            locator_timeout_ms: default_automation_locator_timeout_ms(),
            ocr_base_url: String::new(),
            ocr_api_key: String::new(),
            ocr_model: String::new(),
            watch_max_ms: default_automation_watch_max_ms(),
            watch_max_clicks: default_automation_watch_max_clicks(),
        }
    }
}

impl AutomationConfig {
    /// 生效的执行模式（decide 本地规则）。新字段优先；旧配置只有
    /// `confirm_every_step = true` 时等价于 `confirm_all`。
    pub fn effective_execution_mode(&self) -> &'static str {
        match self.execution_mode.trim().to_ascii_lowercase().as_str() {
            "confirm_all" | "confirm-all" => "confirm_all",
            "dry_run" | "dry-run" => "dry_run",
            "" if self.confirm_every_step => "confirm_all",
            _ => "standard",
        }
    }

    /// Dive confirm_all 是否要求每次桌面动作先审批。
    pub fn requires_step_approval(&self) -> bool {
        self.effective_execution_mode() == "confirm_all"
    }

    /// Dive dry_run 是否只规划、不触碰真实桌面。
    pub fn is_dry_run(&self) -> bool {
        self.effective_execution_mode() == "dry_run"
    }
}

impl AutomationConfig {
    /// 是否配置了界面定位模型端点。
    pub fn locator_configured(&self) -> bool {
        !self.locator_base_url.trim().is_empty() && !self.locator_model.trim().is_empty()
    }

    /// 是否配置了 OCR 校验端点。
    pub fn ocr_configured(&self) -> bool {
        !self.ocr_base_url.trim().is_empty() && !self.ocr_model.trim().is_empty()
    }
}

fn default_automation_hotkey() -> String {
    "Ctrl+Shift+Space".to_string()
}

fn default_automation_true() -> bool {
    true
}

fn default_automation_max_model_calls() -> usize {
    40
}

fn default_automation_max_plan_steps() -> usize {
    12
}

fn default_automation_step_settle_ms() -> u64 {
    120
}

fn default_automation_locator_timeout_ms() -> u64 {
    4_000
}

fn default_automation_watch_max_ms() -> u64 {
    30_000
}

fn default_automation_watch_max_clicks() -> usize {
    300
}

impl Default for BrowserToolConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            headless: default_browser_headless(),
            viewport_width: default_browser_viewport_width(),
            viewport_height: default_browser_viewport_height(),
            timeout_secs: default_browser_timeout_secs(),
            idle_timeout_secs: default_browser_idle_timeout_secs(),
            max_sessions: default_browser_max_sessions(),
            python_path: None,
        }
    }
}

impl Default for BrowserConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            provider: default_browser_provider(),
            deployment: default_browser_deployment(),
            default_profile: default_browser_profile(),
            control: BrowserControlConfig::default(),
            limits: BrowserLimitsConfig::default(),
            playwright: BrowserRuntimePlaywrightConfig::default(),
            security: BrowserSecurityConfig::default(),
            docker: BrowserDockerConfig::default(),
        }
    }
}

impl Default for BrowserControlConfig {
    fn default() -> Self {
        Self {
            host: default_browser_control_host(),
            port: default_browser_control_port(),
            auth_token: None,
            public_base_url: None,
        }
    }
}

impl Default for BrowserLimitsConfig {
    fn default() -> Self {
        Self {
            max_sessions: default_browser_max_sessions(),
            idle_timeout_secs: default_browser_idle_timeout_secs(),
            max_tabs_per_session: default_browser_max_tabs_per_session(),
            prewarm_sessions: default_browser_prewarm_sessions(),
            max_snapshot_chars: default_browser_max_snapshot_chars(),
            max_download_bytes: default_browser_max_download_bytes(),
        }
    }
}

impl Default for BrowserRuntimePlaywrightConfig {
    fn default() -> Self {
        Self {
            headless: default_browser_headless(),
            viewport_width: default_browser_viewport_width(),
            viewport_height: default_browser_viewport_height(),
            timeout_secs: default_browser_timeout_secs(),
            python_path: None,
            browsers_path: None,
            launch_args: Vec::new(),
            mode: default_browser_launch_mode(),
            channel: None,
            executable_path: None,
            attach_endpoint: None,
            cdp_fallback: default_browser_cdp_fallback(),
            cdp_port: 0,
        }
    }
}

impl Default for BrowserSecurityConfig {
    fn default() -> Self {
        Self {
            allow_private_network: false,
            hostname_allowlist: Vec::new(),
            deny_file_scheme: default_browser_deny_file_scheme(),
            allow_evaluate: false,
        }
    }
}

impl Default for BrowserDockerConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            force_headless: default_browser_headless(),
            use_no_sandbox: default_browser_docker_use_no_sandbox(),
            disable_dev_shm_usage: default_browser_docker_disable_dev_shm_usage(),
            browser_data_root: default_browser_docker_browser_data_root(),
            downloads_root: default_browser_docker_downloads_root(),
            extra_launch_args: Vec::new(),
        }
    }
}

impl Default for WebFetchToolConfig {
    fn default() -> Self {
        Self {
            enabled: default_web_fetch_enabled(),
            provider: default_web_fetch_provider(),
            timeout_secs: default_web_fetch_timeout_secs(),
            max_redirects: default_web_fetch_max_redirects(),
            max_response_bytes: default_web_fetch_max_response_bytes(),
            max_chars: default_web_fetch_max_chars(),
            max_chars_cap: default_web_fetch_max_chars_cap(),
            cache_ttl_secs: default_web_fetch_cache_ttl_secs(),
            allow_private_network: false,
            hostname_allowlist: Vec::new(),
            user_agent: default_web_fetch_user_agent(),
            firecrawl: WebFetchFirecrawlConfig::default(),
        }
    }
}

impl Default for WebSearchToolConfig {
    fn default() -> Self {
        Self {
            enabled: default_web_search_enabled(),
            provider: default_web_search_provider(),
            count: default_web_search_count(),
            max_result_chars: default_web_search_max_result_chars(),
            cache_ttl_secs: default_web_search_cache_ttl_secs(),
            firecrawl: WebSearchFirecrawlConfig::default(),
        }
    }
}

impl Default for WebSearchFirecrawlConfig {
    fn default() -> Self {
        Self {
            api_key: None,
            base_url: default_web_fetch_firecrawl_base_url(),
            timeout_secs: default_web_search_firecrawl_timeout_secs(),
        }
    }
}

impl Default for WebFetchFirecrawlConfig {
    fn default() -> Self {
        Self {
            api_key: None,
            base_url: default_web_fetch_firecrawl_base_url(),
            timeout_secs: default_web_fetch_firecrawl_timeout_secs(),
            only_main_content: default_web_fetch_firecrawl_only_main_content(),
            max_age_ms: default_web_fetch_firecrawl_max_age_ms(),
            proxy: default_web_fetch_firecrawl_proxy(),
            store_in_cache: default_web_fetch_firecrawl_store_in_cache(),
        }
    }
}

impl WebFetchToolConfig {
    pub fn provider(&self) -> String {
        clean_inline_or_env(Some(&self.provider), "WUNDER_WEB_FETCH_PROVIDER")
            .map(|value| value.to_ascii_lowercase())
            .filter(|value| matches!(value.as_str(), "direct" | "auto" | "firecrawl"))
            .unwrap_or_else(default_web_fetch_provider)
    }
}

impl WebSearchToolConfig {
    pub fn provider(&self) -> String {
        clean_inline_or_env(Some(&self.provider), "WUNDER_WEB_SEARCH_PROVIDER")
            .map(|value| value.to_ascii_lowercase())
            .filter(|value| matches!(value.as_str(), "firecrawl"))
            .unwrap_or_else(default_web_search_provider)
    }
}

impl WebSearchFirecrawlConfig {
    pub fn api_key(&self) -> Option<String> {
        clean_inline_or_env(self.api_key.as_deref(), "FIRECRAWL_API_KEY")
    }

    pub fn base_url(&self) -> String {
        clean_inline_or_env(Some(&self.base_url), "FIRECRAWL_BASE_URL")
            .unwrap_or_else(default_web_fetch_firecrawl_base_url)
            .trim_end_matches('/')
            .to_string()
    }
}

impl WebFetchFirecrawlConfig {
    pub fn api_key(&self) -> Option<String> {
        clean_inline_or_env(self.api_key.as_deref(), "FIRECRAWL_API_KEY")
    }

    pub fn base_url(&self) -> String {
        clean_inline_or_env(Some(&self.base_url), "FIRECRAWL_BASE_URL")
            .unwrap_or_else(default_web_fetch_firecrawl_base_url)
            .trim_end_matches('/')
            .to_string()
    }
}

fn clean_inline_or_env(inline: Option<&str>, env_name: &str) -> Option<String> {
    inline
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .filter(|value| !(value.starts_with("${") && value.ends_with('}')))
        .map(str::to_string)
        .or_else(|| {
            env::var(env_name)
                .ok()
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
        })
}

impl Default for DesktopControlConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            norm_width: default_desktop_control_norm_width(),
            norm_height: default_desktop_control_norm_height(),
            max_frames: default_desktop_control_max_frames(),
            capture_timeout_ms: default_desktop_control_capture_timeout_ms(),
        }
    }
}

fn default_browser_launch_mode() -> String {
    "launch".to_string()
}

fn default_browser_cdp_fallback() -> bool {
    true
}

fn default_browser_headless() -> bool {
    true
}

fn default_browser_provider() -> String {
    "playwright".to_string()
}

fn default_browser_deployment() -> String {
    "auto".to_string()
}

fn default_browser_profile() -> String {
    "managed".to_string()
}

fn default_browser_control_host() -> String {
    "127.0.0.1".to_string()
}

fn default_browser_control_port() -> u16 {
    18791
}

fn default_web_fetch_enabled() -> bool {
    true
}

fn default_web_search_enabled() -> bool {
    false
}

fn default_web_search_provider() -> String {
    String::new()
}

fn default_web_search_count() -> usize {
    5
}

fn default_web_search_max_result_chars() -> usize {
    1200
}

fn default_web_search_cache_ttl_secs() -> u64 {
    600
}

fn default_web_search_firecrawl_timeout_secs() -> u64 {
    45
}

fn default_web_fetch_provider() -> String {
    "direct".to_string()
}

fn default_web_fetch_timeout_secs() -> u64 {
    20
}

fn default_web_fetch_max_redirects() -> usize {
    3
}

fn default_web_fetch_max_response_bytes() -> usize {
    2 * 1024 * 1024
}

fn default_web_fetch_max_chars() -> usize {
    12_000
}

fn default_web_fetch_max_chars_cap() -> usize {
    30_000
}

fn default_web_fetch_cache_ttl_secs() -> u64 {
    600
}

fn default_web_fetch_user_agent() -> String {
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/135.0.0.0 Safari/537.36".to_string()
}

fn default_web_fetch_firecrawl_base_url() -> String {
    "https://api.firecrawl.dev".to_string()
}

fn default_web_fetch_firecrawl_timeout_secs() -> u64 {
    45
}

fn default_web_fetch_firecrawl_only_main_content() -> bool {
    true
}

fn default_web_fetch_firecrawl_max_age_ms() -> u64 {
    600_000
}

fn default_web_fetch_firecrawl_proxy() -> String {
    "auto".to_string()
}

fn default_web_fetch_firecrawl_store_in_cache() -> bool {
    true
}

fn default_browser_viewport_width() -> u32 {
    1280
}

fn default_browser_viewport_height() -> u32 {
    720
}

fn default_browser_timeout_secs() -> u64 {
    60
}

/// A browser session stays alive this long after its last command.
///
/// Chromium costs 45-60s to launch on a cold start, while a human pause
/// between two turns is routinely 5-15 minutes. A short window therefore
/// re-pays the launch cost inside one conversation; 30 minutes keeps the
/// browser across a natural reading pause and is still bounded by
/// `max_sessions` plus the least-recently-used eviction.
fn default_browser_idle_timeout_secs() -> u64 {
    1800
}

fn default_browser_max_sessions() -> usize {
    5
}

/// Browsers launched ahead of any request so the first session of a turn does
/// not pay the 45-60s Chromium cold start. Pooled browsers hold no session
/// state, so any caller can adopt one; the pool is refilled in the background
/// and is exempt from the idle sweep until a session adopts it. `0` disables
/// the pool and every session launches on demand, as before.
fn default_browser_prewarm_sessions() -> usize {
    1
}

fn default_browser_max_tabs_per_session() -> usize {
    8
}

fn default_browser_max_snapshot_chars() -> usize {
    40_000
}

fn default_browser_max_download_bytes() -> usize {
    100 * 1024 * 1024
}

fn default_browser_deny_file_scheme() -> bool {
    false
}

fn default_browser_docker_use_no_sandbox() -> bool {
    true
}

fn default_browser_docker_disable_dev_shm_usage() -> bool {
    true
}

fn default_browser_docker_browser_data_root() -> String {
    "./config/data/browser".to_string()
}

fn default_browser_docker_downloads_root() -> String {
    "./config/data/browser/downloads".to_string()
}

fn default_desktop_control_norm_width() -> i32 {
    // Normalization keeps the screen aspect and fits inside this box, never
    // enlarging a smaller screen. 1920x1080 is the largest 16:9 space that
    // still fits the model vision budget (2500 32px patches: 60x34=2040), so
    // a 1080p desktop reaches the model at native 1:1 pixels and 24px icons
    // stay 24px. Larger screens scale down proportionally; smaller screens
    // keep their native resolution.
    1920
}

fn default_desktop_control_norm_height() -> i32 {
    1080
}

fn default_desktop_control_max_frames() -> usize {
    3
}

fn default_desktop_control_capture_timeout_ms() -> u64 {
    5000
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceConfig {
    pub root: String,
    #[serde(default)]
    pub container_roots: HashMap<i32, String>,
    #[serde(default)]
    pub max_history_items: i64,
}

impl Default for WorkspaceConfig {
    fn default() -> Self {
        Self {
            root: "./config/data/workspaces".to_string(),
            container_roots: HashMap::new(),
            max_history_items: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct McpConfig {
    #[serde(default)]
    pub timeout_s: u64,
    #[serde(default)]
    pub servers: Vec<McpServerConfig>,
}

/// 同步接口：系统 MCP 端点默认关闭，由管理员在管理端手动开启。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SyncConfig {
    #[serde(default)]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub enabled: bool,
    /// 专用同步令牌；与系统 API Key 解耦，启用时生成，可轮换。
    #[serde(default)]
    pub token: Option<String>,
    /// 对外访问根地址（如 https://wunder.example.com）；留空时按请求头推断。
    #[serde(default)]
    pub public_base_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LspConfig {
    #[serde(default)]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub enabled: bool,
    #[serde(default)]
    pub timeout_s: u64,
    #[serde(default)]
    pub diagnostics_debounce_ms: u64,
    #[serde(default)]
    pub idle_ttl_s: u64,
    #[serde(default)]
    pub servers: Vec<LspServerConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LspServerConfig {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub command: Vec<String>,
    #[serde(default)]
    pub env: HashMap<String, String>,
    #[serde(default)]
    pub extensions: Vec<String>,
    #[serde(default)]
    pub root_markers: Vec<String>,
    #[serde(default)]
    pub initialization_options: Option<Value>,
    #[serde(default)]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct McpServerConfig {
    pub name: String,
    pub endpoint: String,
    #[serde(default)]
    pub allow_tools: Vec<String>,
    #[serde(default)]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub packaged: bool,
    #[serde(default)]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub enabled: bool,
    #[serde(default)]
    pub transport: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub headers: HashMap<String, String>,
    #[serde(default)]
    pub auth: Option<Value>,
    #[serde(default)]
    pub tool_specs: Vec<McpToolSpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct McpToolSpec {
    pub name: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub input_schema: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SkillsConfig {
    #[serde(default)]
    pub paths: Vec<String>,
    #[serde(default)]
    pub enabled: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct KnowledgeConfig {
    #[serde(default)]
    pub bases: Vec<KnowledgeBaseConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct KnowledgeBaseConfig {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub root: String,
    #[serde(default)]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub enabled: bool,
    #[serde(default)]
    #[serde(deserialize_with = "crate::config::deserialize_optional_bool_from_any")]
    pub shared: Option<bool>,
    #[serde(default)]
    pub base_type: Option<String>,
    #[serde(default)]
    pub embedding_model: Option<String>,
    #[serde(default)]
    pub ragflow_dataset_id: Option<String>,
    #[serde(default)]
    #[serde(deserialize_with = "crate::config::deserialize_optional_bool_from_any")]
    pub ragflow_dataset_managed: Option<bool>,
    #[serde(default)]
    pub chunk_method: Option<String>,
    #[serde(default)]
    pub chunk_delimiter: Option<String>,
    #[serde(default)]
    pub layout_recognize: Option<String>,
    #[serde(default, deserialize_with = "deserialize_optional_usize_from_any")]
    pub auto_keywords: Option<usize>,
    #[serde(default, deserialize_with = "deserialize_optional_usize_from_any")]
    pub auto_questions: Option<usize>,
    #[serde(default, deserialize_with = "deserialize_optional_bool_from_any")]
    pub html4excel: Option<bool>,
    #[serde(default, deserialize_with = "deserialize_optional_usize_from_any")]
    pub chunk_size: Option<usize>,
    #[serde(default, deserialize_with = "deserialize_optional_usize_from_any")]
    pub chunk_overlap: Option<usize>,
    #[serde(default, deserialize_with = "deserialize_optional_usize_from_any")]
    pub top_k: Option<usize>,
    #[serde(default)]
    pub score_threshold: Option<f32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KnowledgeBaseType {
    Literal,
    Vector,
    Ragflow,
}

pub fn normalize_knowledge_base_type(value: Option<&str>) -> KnowledgeBaseType {
    let raw = value.unwrap_or("").trim();
    if raw.is_empty() {
        return KnowledgeBaseType::Literal;
    }
    match raw.to_ascii_lowercase().replace(['-', ' '], "_").as_str() {
        "vector" | "embedding" => KnowledgeBaseType::Vector,
        "ragflow" | "rag_flow" => KnowledgeBaseType::Ragflow,
        _ => KnowledgeBaseType::Literal,
    }
}

impl KnowledgeBaseConfig {
    pub fn base_type(&self) -> KnowledgeBaseType {
        normalize_knowledge_base_type(self.base_type.as_deref())
    }

    pub fn is_vector(&self) -> bool {
        self.base_type() == KnowledgeBaseType::Vector
    }

    pub fn is_ragflow(&self) -> bool {
        self.base_type() == KnowledgeBaseType::Ragflow
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RagflowConfig {
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(
        default = "default_ragflow_timeout_s",
        deserialize_with = "deserialize_u64_from_any"
    )]
    pub timeout_s: u64,
}

impl Default for RagflowConfig {
    fn default() -> Self {
        Self {
            base_url: String::new(),
            api_key: None,
            timeout_s: default_ragflow_timeout_s(),
        }
    }
}

fn default_ragflow_timeout_s() -> u64 {
    120
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ObservabilityConfig {
    #[serde(default)]
    pub log_level: String,
    #[serde(default = "default_server_log_dir")]
    pub server_log_dir: String,
    #[serde(
        default = "default_server_log_retention_days",
        deserialize_with = "deserialize_u64_from_any"
    )]
    pub server_log_retention_days: u64,
    #[serde(default)]
    pub monitor_event_limit: i64,
    #[serde(default)]
    pub monitor_payload_max_chars: i64,
    #[serde(default)]
    pub monitor_drop_event_types: Vec<String>,
    #[serde(
        default = "default_stream_event_retention_hours",
        deserialize_with = "deserialize_u64_from_any"
    )]
    pub stream_event_retention_hours: u64,
    #[serde(default = "default_deleted_session_log_grace_hours")]
    pub deleted_session_log_grace_hours: i64,
}

impl Default for ObservabilityConfig {
    fn default() -> Self {
        Self {
            log_level: String::new(),
            server_log_dir: default_server_log_dir(),
            server_log_retention_days: default_server_log_retention_days(),
            monitor_event_limit: 0,
            monitor_payload_max_chars: 0,
            monitor_drop_event_types: Vec::new(),
            stream_event_retention_hours: default_stream_event_retention_hours(),
            deleted_session_log_grace_hours: default_deleted_session_log_grace_hours(),
        }
    }
}

fn default_stream_event_retention_hours() -> u64 {
    168
}

fn default_deleted_session_log_grace_hours() -> i64 {
    24
}

fn default_server_log_dir() -> String {
    "./config/data/logs/server".to_string()
}

fn default_server_log_retention_days() -> u64 {
    0
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct VectorStoreConfig {}

/// Storage roots and backend selection. Thread execution history is kept in
/// its own rollout/history stores below `data_root`; this control-state config
/// deliberately has no single catch-all database path.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StorageConfig {
    #[serde(default = "default_storage_backend")]
    pub backend: String,
    #[serde(default = "default_storage_data_root")]
    pub data_root: String,
    #[serde(default)]
    pub thread_store: ThreadStoreConfig,
    #[serde(default)]
    pub postgres: PostgresConfig,
}

impl Default for StorageConfig {
    fn default() -> Self {
        Self {
            backend: default_storage_backend(),
            data_root: default_storage_data_root(),
            thread_store: ThreadStoreConfig::default(),
            postgres: PostgresConfig::default(),
        }
    }
}

fn default_storage_backend() -> String {
    "sqlite".to_string()
}

fn default_storage_data_root() -> String {
    "./config/data".to_string()
}

/// Controls local canonical thread history below [`StorageConfig::data_root`].
/// Compression remains opt-in, matching the Codex rollout policy.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThreadStoreConfig {
    #[serde(default)]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub compression_enabled: bool,
}

impl Default for ThreadStoreConfig {
    fn default() -> Self {
        Self {
            compression_enabled: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ChannelsConfig {
    #[serde(default)]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub enabled: bool,
    #[serde(default)]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub allow_unknown_accounts: bool,
    #[serde(default = "default_channel_session_strategy")]
    pub session_strategy: String,
    #[serde(default)]
    pub default_agent_id: Option<String>,
    #[serde(default)]
    pub default_tool_overrides: Vec<String>,
    #[serde(default)]
    pub rate_limit: ChannelRateLimitConfig,
    #[serde(default)]
    pub outbox: ChannelOutboxConfig,
    #[serde(default)]
    pub media: ChannelMediaConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GatewayConfig {
    #[serde(default)]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub enabled: bool,
    #[serde(default)]
    pub auth_token: Option<String>,
    #[serde(default = "default_gateway_protocol_version")]
    pub protocol_version: i32,
    #[serde(default)]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub allow_unpaired_nodes: bool,
    #[serde(default)]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub node_token_required: bool,
    #[serde(default)]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub allow_gateway_token_for_nodes: bool,
    #[serde(default)]
    pub allowed_origins: Vec<String>,
    #[serde(default)]
    pub trusted_proxies: Vec<String>,
}

impl Default for GatewayConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            auth_token: None,
            protocol_version: default_gateway_protocol_version(),
            allow_unpaired_nodes: false,
            node_token_required: false,
            allow_gateway_token_for_nodes: false,
            allowed_origins: Vec::new(),
            trusted_proxies: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ChannelRateLimitConfig {
    #[serde(default)]
    pub default_qps: u32,
    #[serde(default)]
    pub default_concurrency: u32,
    #[serde(default)]
    pub by_channel: HashMap<String, ChannelRateLimitOverride>,
}

fn default_channel_session_strategy() -> String {
    "task_thread".to_string()
}

fn default_gateway_protocol_version() -> i32 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ChannelRateLimitOverride {
    #[serde(default)]
    pub qps: Option<u32>,
    #[serde(default)]
    pub concurrency: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ChannelOutboxConfig {
    #[serde(default)]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub worker_enabled: bool,
    #[serde(default)]
    pub poll_interval_ms: u64,
    #[serde(default)]
    pub max_batch: usize,
    #[serde(default)]
    pub max_retries: u32,
    #[serde(default)]
    pub retry_base_s: f64,
    #[serde(default)]
    pub retry_max_s: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ChannelMediaConfig {
    #[serde(default)]
    pub asr: ChannelAsrConfig,
    #[serde(default)]
    pub tts: ChannelTtsConfig,
    #[serde(default)]
    pub ocr: ChannelOcrConfig,
    #[serde(default)]
    pub geocode: ChannelGeocodeConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ChannelAsrConfig {
    #[serde(default)]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub enabled: bool,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub timeout_s: u64,
    #[serde(default)]
    pub max_bytes: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ChannelTtsConfig {
    #[serde(default)]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub enabled: bool,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub voice: Option<String>,
    #[serde(default)]
    pub format: Option<String>,
    #[serde(default)]
    pub timeout_s: u64,
    #[serde(default)]
    pub max_chars: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ChannelOcrConfig {
    #[serde(default)]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub enabled: bool,
    #[serde(default)]
    pub endpoint: Option<String>,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub timeout_s: u64,
    #[serde(default)]
    pub prompt: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ChannelGeocodeConfig {
    #[serde(default)]
    #[serde(deserialize_with = "crate::config::deserialize_bool_from_any")]
    pub enabled: bool,
    #[serde(default)]
    pub endpoint: Option<String>,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub timeout_s: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PostgresConfig {
    pub dsn: String,
    #[serde(default)]
    pub connect_timeout_s: u64,
    #[serde(default, deserialize_with = "deserialize_usize_from_any")]
    pub pool_size: usize,
}

impl Config {
    // Normalize API key values and ignore blank placeholders.
    pub fn api_key(&self) -> Option<String> {
        let inline = self
            .security
            .api_key
            .as_ref()
            .map(|value| value.trim())
            .filter(|value| !value.is_empty());
        if let Some(value) = inline {
            if value.starts_with("${") && value.ends_with('}') {
                return env::var("WUNDER_API_KEY")
                    .ok()
                    .map(|value| value.trim().to_string())
                    .filter(|value| !value.is_empty());
            }
            return Some(value.to_string());
        }
        env::var("WUNDER_API_KEY")
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    }

    // Resolve external auth key with environment fallback.
    pub fn external_auth_key(&self) -> Option<String> {
        let inline = self
            .security
            .external_auth_key
            .as_ref()
            .map(|value| value.trim())
            .filter(|value| !value.is_empty());
        if let Some(value) = inline {
            if value.starts_with("${") && value.ends_with('}') {
                return env::var("WUNDER_EXTERNAL_AUTH_KEY")
                    .ok()
                    .map(|value| value.trim().to_string())
                    .filter(|value| !value.is_empty())
                    .or_else(|| self.api_key());
            }
            return Some(value.to_string());
        }
        env::var("WUNDER_EXTERNAL_AUTH_KEY")
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .or_else(|| self.api_key())
    }

    // Resolve the default preset agent name for external embed flows.
    pub fn external_embed_preset_agent_name(&self) -> Option<String> {
        let inline = self
            .security
            .external_embed_preset_agent_name
            .as_ref()
            .map(|value| value.trim())
            .filter(|value| !value.is_empty());
        if let Some(value) = inline {
            if value.starts_with("${") && value.ends_with('}') {
                return env::var("WUNDER_EXTERNAL_EMBED_PRESET_AGENT_NAME")
                    .ok()
                    .map(|value| value.trim().to_string())
                    .filter(|value| !value.is_empty());
            }
            return Some(value.to_string());
        }
        env::var("WUNDER_EXTERNAL_EMBED_PRESET_AGENT_NAME")
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    }

    pub fn external_embed_jwt_secret(&self) -> Option<String> {
        let inline = self
            .security
            .external_embed_jwt_secret
            .as_ref()
            .map(|value| value.trim())
            .filter(|value| !value.is_empty());
        if let Some(value) = inline {
            if value.starts_with("${") && value.ends_with('}') {
                return env::var("WUNDER_EXTERNAL_EMBED_JWT_SECRET")
                    .ok()
                    .map(|value| value.trim().to_string())
                    .filter(|value| !value.is_empty())
                    .or_else(|| self.external_auth_key());
            }
            return Some(value.to_string());
        }
        env::var("WUNDER_EXTERNAL_EMBED_JWT_SECRET")
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .or_else(|| self.external_auth_key())
    }

    pub fn external_embed_jwt_user_id_claim(&self) -> String {
        let inline = self
            .security
            .external_embed_jwt_user_id_claim
            .as_ref()
            .map(|value| value.trim())
            .filter(|value| !value.is_empty());
        if let Some(value) = inline {
            if value.starts_with("${") && value.ends_with('}') {
                return env::var("WUNDER_EXTERNAL_EMBED_JWT_USER_ID_CLAIM")
                    .ok()
                    .map(|value| value.trim().to_string())
                    .filter(|value| !value.is_empty())
                    .unwrap_or_else(|| "sub".to_string());
            }
            return value.to_string();
        }
        env::var("WUNDER_EXTERNAL_EMBED_JWT_USER_ID_CLAIM")
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "sub".to_string())
    }
}

pub fn is_debug_log_level(raw: &str) -> bool {
    let level = raw.trim().to_ascii_lowercase();
    matches!(level.as_str(), "debug" | "trace")
}

fn deserialize_u16_from_any<'de, D>(deserializer: D) -> Result<u16, D::Error>
where
    D: Deserializer<'de>,
{
    struct U16Visitor;

    impl<'de> Visitor<'de> for U16Visitor {
        type Value = u16;

        fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
            formatter.write_str("u16 or numeric string")
        }

        fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            u16::try_from(value).map_err(|_| E::custom("u16 out of range"))
        }

        fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            if value < 0 {
                return Err(E::custom("u16 must be non-negative"));
            }
            self.visit_u64(value as u64)
        }

        fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                return Err(E::custom("u16 string is empty"));
            }
            trimmed
                .parse::<u16>()
                .map_err(|_| E::custom("invalid u16 string"))
        }

        fn visit_string<E>(self, value: String) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            self.visit_str(&value)
        }
    }

    deserializer.deserialize_any(U16Visitor)
}

fn deserialize_u64_from_any<'de, D>(deserializer: D) -> Result<u64, D::Error>
where
    D: Deserializer<'de>,
{
    struct U64Visitor;

    impl<'de> Visitor<'de> for U64Visitor {
        type Value = u64;

        fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
            formatter.write_str("u64 or numeric string")
        }

        fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            Ok(value)
        }

        fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            if value < 0 {
                return Err(E::custom("u64 must be non-negative"));
            }
            Ok(value as u64)
        }

        fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                return Err(E::custom("u64 string is empty"));
            }
            trimmed
                .parse::<u64>()
                .map_err(|_| E::custom("invalid u64 string"))
        }

        fn visit_string<E>(self, value: String) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            self.visit_str(&value)
        }
    }

    deserializer.deserialize_any(U64Visitor)
}

fn deserialize_usize_from_any<'de, D>(deserializer: D) -> Result<usize, D::Error>
where
    D: Deserializer<'de>,
{
    struct UsizeVisitor;

    impl Visitor<'_> for UsizeVisitor {
        type Value = usize;

        fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
            formatter.write_str("usize or string")
        }

        fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            Ok(value as usize)
        }

        fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            if value < 0 {
                return Err(E::custom("invalid usize value"));
            }
            Ok(value as usize)
        }

        fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            value
                .trim()
                .parse::<usize>()
                .map_err(|_| E::custom("invalid usize string"))
        }

        fn visit_string<E>(self, value: String) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            self.visit_str(&value)
        }
    }

    deserializer.deserialize_any(UsizeVisitor)
}

fn deserialize_optional_usize_from_any<'de, D>(deserializer: D) -> Result<Option<usize>, D::Error>
where
    D: Deserializer<'de>,
{
    struct OptionalUsizeVisitor;

    impl<'de> Visitor<'de> for OptionalUsizeVisitor {
        type Value = Option<usize>;

        fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
            formatter.write_str("optional usize or string")
        }

        fn visit_none<E>(self) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            Ok(None)
        }

        fn visit_unit<E>(self) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            Ok(None)
        }

        fn visit_some<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
        where
            D: Deserializer<'de>,
        {
            deserialize_usize_from_any(deserializer).map(Some)
        }
    }

    deserializer.deserialize_option(OptionalUsizeVisitor)
}

pub fn config_path_default() -> PathBuf {
    let path = env::var("WUNDER_CONFIG_PATH").unwrap_or_else(|_| "config/wunder.yaml".to_string());
    resolve_yaml_variant_path(Path::new(&path))
}

pub fn resolve_config_path(path: &Path) -> PathBuf {
    resolve_yaml_variant_path(path)
}

pub fn load_config() -> Config {
    load_config_from_path(&config_path_default())
}

pub fn load_config_from_path(path: &Path) -> Config {
    try_load_config_from_path(path).unwrap_or_else(|err| {
        eprintln!("failed to parse config, falling back to defaults: {err}");
        let mut config = Config::default();
        apply_env_overrides(&mut config);
        config
    })
}

/// Parse configuration YAML without touching the file system. Environment
/// placeholders are expanded before typed deserialization, so in-memory
/// templates follow the same rules as files loaded from disk.
pub fn parse_config_yaml(content: &str) -> anyhow::Result<Config> {
    use anyhow::Context;
    let mut value: Value =
        serde_yaml::from_str(content).context("parse configuration YAML failed")?;
    expand_yaml_env(&mut value);
    serde_yaml::from_value::<Config>(value).context("invalid configuration")
}

/// Strict deployment loader: an invalid configured file must not start an API
/// service with unrelated defaults. Local bootstrap callers retain the legacy
/// optional-file loader above.
pub fn try_load_config_from_path(path: &Path) -> anyhow::Result<Config> {
    use anyhow::Context;
    let content = read_yaml_content_with_fallback(&path.display().to_string())
        .context("read configuration failed")?;
    let mut config = parse_config_yaml(&content)?;
    if let Some(example_path) = resolve_example_config_path(&resolve_config_path(path)) {
        if example_path.exists() {
            let example = try_load_config_from_path(&example_path)?;
            restore_generated_sparse_config_sections(&mut config, &example);
        }
    }
    apply_env_overrides(&mut config);
    Ok(config)
}

fn apply_env_overrides(config: &mut Config) {
    let env_lookup = |name: &str| env::var(name).ok();
    apply_env_overrides_from(config, &env_lookup);
}

fn apply_env_overrides_from(config: &mut Config, env_lookup: &dyn Fn(&str) -> Option<String>) {
    apply_server_env_overrides(&mut config.server, env_lookup);
    apply_storage_env_overrides(&mut config.storage, env_lookup);
    apply_workspace_env_overrides(&mut config.workspace, env_lookup);
    apply_vector_store_env_overrides(&mut config.vector_store, env_lookup);
    apply_browser_env_overrides(&mut config.browser, &mut config.tools.browser, env_lookup);
}

fn apply_server_env_overrides(
    server: &mut ServerConfig,
    env_lookup: &dyn Fn(&str) -> Option<String>,
) {
    if let Some(value) = non_empty_env(env_lookup, "WUNDER_HOST") {
        server.host = value;
    }
    if let Some(port) = env_u16(env_lookup, "WUNDER_PORT") {
        server.port = port;
    }
    if let Some(value) = non_empty_env(env_lookup, "WUNDER_SERVER_MODE") {
        server.mode = value;
    }
    if let Some(port) = env_u16(env_lookup, "WUNDER_PUBLIC_FRONTEND_PORT").filter(|port| *port > 0) {
        server.public_frontend_port = Some(port);
    }
}

fn apply_storage_env_overrides(
    storage: &mut StorageConfig,
    env_lookup: &dyn Fn(&str) -> Option<String>,
) {
    if let Some(value) = non_empty_env(env_lookup, "WUNDER_STORAGE_BACKEND") {
        storage.backend = value;
    }
    if let Some(value) = non_empty_env(env_lookup, "WUNDER_STORAGE_DATA_ROOT") {
        storage.data_root = value;
    }
    if let Some(value) = env_bool(env_lookup, "WUNDER_THREAD_STORE_COMPRESSION_ENABLED") {
        storage.thread_store.compression_enabled = value;
    }
    if let Some(value) = non_empty_env(env_lookup, "WUNDER_POSTGRES_DSN") {
        storage.postgres.dsn = value;
    }
    if let Some(value) = env_u64(env_lookup, "WUNDER_POSTGRES_CONNECT_TIMEOUT_S") {
        storage.postgres.connect_timeout_s = value;
    }
    if let Some(value) = env_usize(env_lookup, "WUNDER_POSTGRES_POOL_SIZE") {
        storage.postgres.pool_size = value;
    }
}

fn apply_workspace_env_overrides(
    workspace: &mut WorkspaceConfig,
    env_lookup: &dyn Fn(&str) -> Option<String>,
) {
    if let Some(value) = non_empty_env(env_lookup, "WUNDER_WORKSPACE_ROOT") {
        workspace.root = value;
    }
}

fn apply_vector_store_env_overrides(
    _vector_store: &mut VectorStoreConfig,
    _env_lookup: &dyn Fn(&str) -> Option<String>,
) {
}

fn apply_browser_env_overrides(
    browser: &mut BrowserConfig,
    browser_tool: &mut BrowserToolConfig,
    env_lookup: &dyn Fn(&str) -> Option<String>,
) {
    if let Some(value) = env_bool(env_lookup, "WUNDER_BROWSER_ENABLED") {
        browser.enabled = value;
    }
    if let Some(value) = env_bool(env_lookup, "WUNDER_BROWSER_TOOL_ENABLED") {
        browser_tool.enabled = value;
    }
    if let Some(value) = env_bool(env_lookup, "WUNDER_BROWSER_DOCKER_ENABLED") {
        browser.docker.enabled = value;
    }
    if let Some(value) = env_usize(env_lookup, "WUNDER_BROWSER_PREWARM_SESSIONS") {
        browser.limits.prewarm_sessions = value;
    }
    // 容器部署默认把浏览器放进沙盒：Chromium 的内存与崩溃都留在沙盒容器里。
    if let Some(value) = non_empty_env(env_lookup, "WUNDER_BROWSER_DEPLOYMENT") {
        browser.deployment = value;
    }
}

fn non_empty_env(env_lookup: &dyn Fn(&str) -> Option<String>, name: &str) -> Option<String> {
    env_lookup(name)
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn env_u16(env_lookup: &dyn Fn(&str) -> Option<String>, name: &str) -> Option<u16> {
    non_empty_env(env_lookup, name).and_then(|value| value.parse::<u16>().ok())
}

fn env_u64(env_lookup: &dyn Fn(&str) -> Option<String>, name: &str) -> Option<u64> {
    non_empty_env(env_lookup, name).and_then(|value| value.parse::<u64>().ok())
}

fn env_usize(env_lookup: &dyn Fn(&str) -> Option<String>, name: &str) -> Option<usize> {
    non_empty_env(env_lookup, name).and_then(|value| value.parse::<usize>().ok())
}

fn env_bool(env_lookup: &dyn Fn(&str) -> Option<String>, name: &str) -> Option<bool> {
    let value = non_empty_env(env_lookup, name)?;
    match value.to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

pub fn load_config_value_from_path(path: &Path) -> Value {
    read_yaml_path(path)
}

pub fn merge_config_value(base: &mut Value, override_value: Value) {
    merge_yaml(base, override_value);
}

fn read_yaml_path(path: &Path) -> Value {
    let path_display = path.display().to_string();
    let content = match read_yaml_content_with_fallback(&path_display) {
        Ok(text) => text,
        Err(err) => {
            eprintln!("failed to read config file: {path_display}, {err}");
            return Value::Null;
        }
    };
    serde_yaml::from_str(&content).unwrap_or_else(|err| {
        eprintln!("failed to parse YAML: {path_display}, {err}");
        Value::Null
    })
}

fn read_yaml_content_with_fallback(path: &str) -> Result<String, std::io::Error> {
    let resolved_path = resolve_yaml_variant_path(Path::new(path));
    match fs::read_to_string(&resolved_path) {
        Ok(text) => Ok(strip_utf8_bom(text)),
        Err(err) if err.kind() == ErrorKind::NotFound => {
            let Some(example_path) = resolve_example_config_path(&resolved_path) else {
                return Err(err);
            };
            let text = strip_utf8_bom(fs::read_to_string(&example_path)?);
            eprintln!(
                "config file missing, falling back to example config: {} -> {}",
                resolved_path.display(),
                example_path.display()
            );
            Ok(text)
        }
        Err(err) => Err(err),
    }
}

fn strip_utf8_bom(text: String) -> String {
    // Windows editors often save UTF-8 YAML with BOM; serde_yaml rejects it,
    // so normalize the content before parsing.
    text.strip_prefix('\u{feff}')
        .map(str::to_string)
        .unwrap_or(text)
}

fn resolve_example_config_path(path: &Path) -> Option<PathBuf> {
    let file_name = path.file_name()?.to_str()?;
    match file_name {
        "wunder.yaml" | "wunder.yml" => Some(path.with_file_name("wunder-example.yaml")),
        _ => None,
    }
}

fn resolve_yaml_variant_path(path: &Path) -> PathBuf {
    if path.exists() {
        return path.to_path_buf();
    }
    let Some(swapped) = swap_yaml_extension(path) else {
        return path.to_path_buf();
    };
    if swapped.exists() {
        return swapped;
    }
    path.to_path_buf()
}

fn swap_yaml_extension(path: &Path) -> Option<PathBuf> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "yaml" => Some(path.with_extension("yml")),
        "yml" => Some(path.with_extension("yaml")),
        _ => None,
    }
}

fn merge_yaml(base: &mut Value, override_value: Value) {
    match (base, override_value) {
        (Value::Mapping(base_map), Value::Mapping(override_map)) => {
            // Merge nested mappings recursively and keep the original structure.
            for (key, value) in override_map {
                match base_map.get_mut(&key) {
                    Some(existing) => merge_yaml(existing, value),
                    None => {
                        if !is_blank_yaml_string(&value) {
                            base_map.insert(key, value);
                        }
                    }
                }
            }
        }
        (base_slot, override_value) => {
            if !override_value.is_null() && !is_blank_yaml_string(&override_value) {
                *base_slot = override_value;
            }
        }
    }
}

fn is_blank_yaml_string(value: &Value) -> bool {
    matches!(value, Value::String(text) if text.trim().is_empty())
}

fn equals_default_section<T>(value: &T) -> bool
where
    T: Serialize + Default,
{
    let Ok(current) = serde_yaml::to_value(value) else {
        return false;
    };
    let Ok(default_value) = serde_yaml::to_value(T::default()) else {
        return false;
    };
    current == default_value
}

fn looks_generated_sparse_config(config: &Config) -> bool {
    equals_default_section(&config.mcp)
        && equals_default_section(&config.skills)
        && equals_default_section(&config.knowledge)
        && equals_default_section(&config.vector_store)
        && equals_default_section(&config.storage)
}

fn restore_generated_sparse_config_sections(config: &mut Config, example: &Config) {
    if !looks_generated_sparse_config(config) {
        return;
    }

    if equals_default_section(&config.security) {
        config.security = example.security.clone();
    }
    if equals_default_section(&config.cors) {
        config.cors = example.cors.clone();
    }
    if equals_default_section(&config.server) {
        config.server = example.server.clone();
    }
    if equals_default_section(&config.i18n) {
        config.i18n = example.i18n.clone();
    }
    if equals_default_section(&config.tools) {
        config.tools = example.tools.clone();
    }
    if equals_default_section(&config.browser) {
        config.browser = example.browser.clone();
    }
    if equals_default_section(&config.cron) {
        config.cron = example.cron.clone();
    }
    if equals_default_section(&config.workspace) {
        config.workspace = example.workspace.clone();
    }
    if equals_default_section(&config.mcp) {
        config.mcp = example.mcp.clone();
    }
    if equals_default_section(&config.lsp) {
        config.lsp = example.lsp.clone();
    }
    if equals_default_section(&config.skills) {
        config.skills = example.skills.clone();
    }
    if equals_default_section(&config.knowledge) {
        config.knowledge = example.knowledge.clone();
    }
    if equals_default_section(&config.vector_store) {
        config.vector_store = example.vector_store.clone();
    }
    if equals_default_section(&config.observability) {
        config.observability = example.observability.clone();
    }
    if equals_default_section(&config.storage) {
        config.storage = example.storage.clone();
    }
    if equals_default_section(&config.channels) {
        config.channels = example.channels.clone();
    }
    if equals_default_section(&config.gateway) {
        config.gateway = example.gateway.clone();
    }
    if equals_default_section(&config.user_agents) {
        config.user_agents = example.user_agents.clone();
    }
    if equals_default_section(&config.prompt_templates) {
        config.prompt_templates = example.prompt_templates.clone();
    }
}

fn expand_yaml_env(value: &mut Value) {
    match value {
        Value::String(text) => {
            *text = expand_env_placeholders(text);
        }
        Value::Sequence(items) => {
            for item in items {
                expand_yaml_env(item);
            }
        }
        Value::Mapping(map) => {
            for (_, value) in map.iter_mut() {
                expand_yaml_env(value);
            }
        }
        _ => {}
    }
}

pub(crate) fn deserialize_bool_from_any<'de, D: Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    deserialize_optional_bool_from_any(d)?.ok_or_else(|| de::Error::custom("expected a boolean"))
}

pub(crate) fn deserialize_optional_bool_from_any<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<Option<bool>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Boolean {
        Native(bool),
        Text(String),
    }
    Option::<Boolean>::deserialize(d)?
        .map(|value| match value {
            Boolean::Native(b) => Ok(b),
            Boolean::Text(s) if s.trim().eq_ignore_ascii_case("true") => Ok(true),
            Boolean::Text(s) if s.trim().eq_ignore_ascii_case("false") => Ok(false),
            _ => Err(de::Error::custom("expected true or false")),
        })
        .transpose()
}

fn expand_env_placeholders(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find("${") {
        output.push_str(&rest[..start]);
        rest = &rest[start + 2..];
        let Some(end) = rest.find('}') else {
            output.push_str("${");
            output.push_str(rest);
            return output;
        };
        let inner = &rest[..end];
        rest = &rest[end + 1..];
        let (name, default_value) = match inner.split_once(":-") {
            Some((name, default_value)) => (name.trim(), Some(default_value)),
            None => (inner.trim(), None),
        };
        if name.is_empty() {
            output.push_str("${");
            output.push_str(inner);
            output.push('}');
            continue;
        }
        let resolved = env::var(name).ok().filter(|value| !value.is_empty());
        match (resolved, default_value) {
            (Some(value), _) => output.push_str(&value),
            (None, Some(default_value)) => output.push_str(default_value),
            (None, None) => {}
        }
    }
    output.push_str(rest);
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::fs;

    #[test]
    fn legacy_image_size_migrates_to_default_size() {
        let model: LlmModelConfig = serde_json::from_value(serde_json::json!({
            "image_size": "768x512"
        }))
        .expect("legacy image size");
        assert_eq!(model.image_default_size.as_deref(), Some("768x512"));
        assert!(model.image_max_size.is_none());
    }

    #[test]
    fn a_model_without_a_usable_window_uses_the_default() {
        assert_eq!(
            LlmModelConfig::default().effective_max_context(),
            DEFAULT_MODEL_CONTEXT_TOKENS
        );
        let configured = LlmModelConfig {
            max_context: Some(68_400),
            ..Default::default()
        };
        assert_eq!(configured.effective_max_context(), 68_400);
        // A zero window is not a window; it would disable compaction entirely.
        let unusable = LlmModelConfig {
            max_context: Some(0),
            ..Default::default()
        };
        assert_eq!(
            unusable.effective_max_context(),
            DEFAULT_MODEL_CONTEXT_TOKENS
        );
    }

    fn unique_test_suffix() -> String {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let thread = std::thread::current()
            .name()
            .unwrap_or("unnamed")
            .replace(|ch: char| !ch.is_ascii_alphanumeric(), "_");
        format!("{thread}-{nanos}")
    }

    #[test]
    fn test_expand_env_placeholders() {
        std::env::remove_var("WUNDER_TEST_PLACEHOLDER");
        assert_eq!(
            expand_env_placeholders("${WUNDER_TEST_PLACEHOLDER:-default}"),
            "default"
        );
        assert_eq!(
            expand_env_placeholders("prefix-${WUNDER_TEST_PLACEHOLDER:-d}-suffix"),
            "prefix-d-suffix"
        );

        std::env::set_var("WUNDER_TEST_PLACEHOLDER", "value");
        assert_eq!(
            expand_env_placeholders("${WUNDER_TEST_PLACEHOLDER:-default}"),
            "value"
        );
        assert_eq!(
            expand_env_placeholders("prefix-${WUNDER_TEST_PLACEHOLDER}-suffix"),
            "prefix-value-suffix"
        );

        std::env::remove_var("WUNDER_TEST_PLACEHOLDER");
        assert_eq!(expand_env_placeholders("${WUNDER_TEST_PLACEHOLDER}"), "");
    }

    #[test]
    fn test_user_agent_presets_have_expected_defaults() {
        let config = Config::default();
        assert!(config.user_agents.presets.is_empty());
        assert!(config.user_agents.worker_cards_root.is_empty());
    }

    #[test]
    fn test_cloud_config_defaults() {
        let config: Config = serde_yaml::from_str("{}").unwrap();
        assert!(config.cloud.enabled);
        assert_eq!(config.cloud.max_concurrent_calls_per_user, 2);
        assert_eq!(config.cloud.queue.retry_after_ms, 3000);
        assert_eq!(config.cloud.queue.max_wait_s, 300);
        assert_eq!(config.cloud.queue.max_queue_per_user, 32);
        assert_eq!(config.cloud.log_retention_days, 30);
        assert!(config.cloud.expose_models.is_empty());
    }

    #[test]
    fn test_cloud_config_parses_override_and_model_expose() {
        let config: Config = serde_yaml::from_str(
            "cloud:\n  \
             enabled: false\n  \
             max_concurrent_calls_per_user: 3\n  \
             queue:\n    \
             retry_after_ms: 1500\n    \
             max_wait_s: 60\n    \
             max_queue_per_user: 8\n  \
             log_retention_days: 7\n  \
             expose_models: [glm-5]\n\
             llm:\n  \
             models:\n    \
             glm-5:\n      \
             provider: openai_compatible\n      \
             base_url: http://example.test/v1\n      \
             model: glm-5\n      \
             expose: true\n",
        )
        .unwrap();
        assert!(!config.cloud.enabled);
        assert_eq!(config.cloud.max_concurrent_calls_per_user, 3);
        assert_eq!(config.cloud.queue.retry_after_ms, 1500);
        assert_eq!(config.cloud.queue.max_wait_s, 60);
        assert_eq!(config.cloud.queue.max_queue_per_user, 8);
        assert_eq!(config.cloud.log_retention_days, 7);
        assert_eq!(config.cloud.expose_models, vec!["glm-5".to_string()]);
        let model = config.llm.models.get("glm-5").unwrap();
        assert_eq!(model.expose, Some(true));
    }

    #[test]
    fn test_normalize_knowledge_base_type_supports_ragflow() {
        assert_eq!(
            normalize_knowledge_base_type(Some("ragflow")),
            KnowledgeBaseType::Ragflow
        );
        assert_eq!(
            normalize_knowledge_base_type(Some("rag flow")),
            KnowledgeBaseType::Ragflow
        );
        assert_eq!(
            normalize_knowledge_base_type(Some("embedding")),
            KnowledgeBaseType::Vector
        );
        assert_eq!(
            normalize_knowledge_base_type(None),
            KnowledgeBaseType::Literal
        );
    }

    #[test]
    fn test_user_agent_presets_support_yaml_override() {
        let parsed: Config = serde_yaml::from_str(
            r#"
user_agents:
  worker_cards_root: ./config/preset_worker_cards
  presets:
    - name: 自定义应用
      description: 自定义描述
      system_prompt: 你是自定义助手
      icon_name: spark
      icon_color: '#123456'
      sandbox_container_id: 8
"#,
        )
        .expect("parse user_agents override");

        assert_eq!(
            parsed.user_agents.worker_cards_root,
            "./config/preset_worker_cards"
        );
        assert_eq!(parsed.user_agents.presets.len(), 1);
        let preset = &parsed.user_agents.presets[0];
        assert_eq!(preset.name, "自定义应用");
        assert_eq!(preset.description, "自定义描述");
        assert_eq!(preset.system_prompt, "你是自定义助手");
        assert_eq!(preset.icon_name, "spark");
        assert_eq!(preset.icon_color, "#123456");
        assert_eq!(preset.sandbox_container_id, 8);
    }
    #[test]
    fn test_merge_yaml_keeps_base_when_override_has_blank_strings() {
        let mut base = serde_yaml::from_str::<Value>(
            r#"
storage:
  backend: auto
  data_root: ./config/data
  postgres:
    dsn: postgresql://wunder:wunder@postgres:5432/wunder
    connect_timeout_s: 5
    pool_size: 64
"#,
        )
        .expect("parse base yaml");

        let override_value = serde_yaml::from_str::<Value>(
            r#"
storage:
  backend: ''
  data_root: ''
  postgres:
    dsn: ''
"#,
        )
        .expect("parse override yaml");

        merge_yaml(&mut base, override_value);
        let merged: Config = serde_yaml::from_value(base).expect("parse merged config");

        assert_eq!(merged.storage.backend, "auto");
        assert_eq!(merged.storage.data_root, "./config/data");
        assert_eq!(
            merged.storage.postgres.dsn,
            "postgresql://wunder:wunder@postgres:5432/wunder"
        );
    }

    #[test]
    fn test_env_overrides_deployment_runtime_values() {
        let mut config = Config::default();
        config.server.host = "127.0.0.1".to_string();
        config.server.port = 8000;
        config.server.mode = "cli".to_string();
        config.storage.backend = "sqlite".to_string();
        config.storage.data_root = "local-data".to_string();
        config.storage.postgres.dsn = "postgresql://old".to_string();
        config.storage.postgres.connect_timeout_s = 5;
        config.storage.postgres.pool_size = 8;
        config.workspace.root = "C:/local/workspaces".to_string();
        config.browser.enabled = false;
        config.tools.browser.enabled = false;
        config.browser.docker.enabled = false;

        let env = HashMap::from([
            ("WUNDER_HOST", "0.0.0.0"),
            ("WUNDER_PORT", "18000"),
            ("WUNDER_SERVER_MODE", "api"),
            ("WUNDER_STORAGE_BACKEND", "postgres"),
            ("WUNDER_STORAGE_DATA_ROOT", "./runtime-data"),
            ("WUNDER_THREAD_STORE_COMPRESSION_ENABLED", "true"),
            (
                "WUNDER_POSTGRES_DSN",
                "postgresql://wunder:wunder@wunder-postgres:5432/wunder",
            ),
            ("WUNDER_POSTGRES_CONNECT_TIMEOUT_S", "9"),
            ("WUNDER_POSTGRES_POOL_SIZE", "64"),
            ("WUNDER_WORKSPACE_ROOT", "/workspaces"),
            ("WUNDER_BROWSER_ENABLED", "true"),
            ("WUNDER_BROWSER_TOOL_ENABLED", "true"),
            ("WUNDER_BROWSER_DOCKER_ENABLED", "true"),
            ("WUNDER_BROWSER_PREWARM_SESSIONS", "2"),
            ("WUNDER_BROWSER_DEPLOYMENT", "sandbox"),
        ]);

        apply_env_overrides_from(&mut config, &|name| {
            env.get(name).map(|value| value.to_string())
        });

        assert_eq!(config.server.host, "0.0.0.0");
        assert_eq!(config.server.port, 18000);
        assert_eq!(config.server.mode, "api");
        assert_eq!(config.storage.backend, "postgres");
        assert_eq!(config.storage.data_root, "./runtime-data");
        assert!(config.storage.thread_store.compression_enabled);
        assert_eq!(
            config.storage.postgres.dsn,
            "postgresql://wunder:wunder@wunder-postgres:5432/wunder"
        );
        assert_eq!(config.storage.postgres.connect_timeout_s, 9);
        assert_eq!(config.storage.postgres.pool_size, 64);
        assert_eq!(config.workspace.root, "/workspaces");
        assert!(config.browser.enabled);
        assert!(config.tools.browser.enabled);
        assert!(config.browser.docker.enabled);
        assert_eq!(config.browser.limits.prewarm_sessions, 2);
        assert_eq!(config.browser.deployment, "sandbox");
    }

    #[test]
    fn test_load_config_from_path_uses_single_file_only() {
        let root = std::env::temp_dir().join(format!(
            "wunder-config-single-file-{}",
            unique_test_suffix()
        ));
        fs::create_dir_all(&root).expect("create temp dir");
        let config_path = root.join("wunder.yaml");
        fs::write(
            &config_path,
            "mcp:\n  servers:\n    - name: extra_mcp\n      endpoint: http://127.0.0.1:9010/mcp\n      enabled: true\n",
        )
        .expect("write config");

        let config = try_load_config_from_path(&config_path).expect("load typed fixture config");

        assert_eq!(config.mcp.servers.len(), 1);
        assert_eq!(config.mcp.servers[0].name, "extra_mcp");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_load_config_accepts_boolean_strings_from_deployment_templates() {
        let root = std::env::temp_dir().join(format!(
            "wunder-config-boolean-string-{}",
            unique_test_suffix()
        ));
        fs::create_dir_all(&root).expect("create temp dir");
        let config_path = root.join("wunder.yaml");
        fs::write(
            &config_path,
            "cors:\n  allow_credentials: \"false\"\nsecurity:\n  allow_user_registration: \"true\"\n",
        )
        .expect("write config");

        let config = try_load_config_from_path(&config_path).expect("load quoted booleans");

        assert_eq!(config.cors.allow_credentials, Some(false));
        assert!(config.security.allow_user_registration);

        let config: Config = serde_yaml::from_str(
            "cloud:\n  enabled: \"false\"\nknowledge:\n  bases:\n    - name: fixture\n      root: ./fixture\n      html4excel: \"true\"\n",
        )
        .expect("all boolean config fields accept deployment strings");
        assert!(!config.cloud.enabled);
        assert_eq!(config.knowledge.bases[0].html4excel, Some(true));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn typed_boolean_parsing_preserves_strings_and_rejects_invalid_values() {
        let sparse: Config = serde_yaml::from_str("cors:\n  allow_origins: ['*']\n").unwrap();
        assert_eq!(sparse.cors.allow_credentials, None);
        let config: Config = serde_yaml::from_str(
            "security:\n  api_key: 'true'\nbrowser:\n  enabled: 'false'\nllm:\n  models:\n    fixture-model:\n      model: 'false'\n      support_vision: 'true'\n      stream: null\n",
        ).unwrap();
        assert_eq!(config.security.api_key.as_deref(), Some("true"));
        assert!(!config.browser.enabled);
        let model = &config.llm.models["fixture-model"];
        assert_eq!(model.model.as_deref(), Some("false"));
        assert_eq!(model.support_vision, Some(true));
        assert_eq!(model.stream, None);
        assert!(serde_yaml::from_str::<Config>("browser:\n  enabled: fixture-invalid\n").is_err());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fixture.yaml");
        fs::write(&path, "browser:\n  enabled: fixture-invalid\n").unwrap();
        assert!(try_load_config_from_path(&path).is_err());
    }

    #[test]
    fn shipped_deployment_template_deserializes_after_environment_expansion() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/wunder-example.yaml");
        let config = try_load_config_from_path(&path).expect("deployment template must parse");
        assert!(config.agent_queue.enabled);
        assert!(!config.mcp.servers.is_empty());
        // A whole placeholder is still parsed according to its destination
        // field; arbitrary text such as model names and keys remains text.
        let mut value: Value = serde_yaml::from_str("browser:\n  enabled: ${WUNDER_FIXTURE_MISSING_BOOLEAN:-true}\nsecurity:\n  api_key: ${WUNDER_FIXTURE_MISSING_BOOLEAN:-true}\n").unwrap();
        expand_yaml_env(&mut value);
        let config: Config = serde_yaml::from_value(value).unwrap();
        assert!(config.browser.enabled);
        assert_eq!(config.security.api_key.as_deref(), Some("true"));
    }

    /// The chat composer queue is a product behaviour in 云端版 and 桌面版: a
    /// follow-up message sent during a run parks above the input box. Off, the
    /// same send comes back USER_BUSY, so neither the code default nor the
    /// shipped template may turn it off.
    #[test]
    fn test_chat_runtime_queue_ships_enabled() {
        assert!(AgentQueueConfig::default().enabled);
        // Inspect the shipped value directly; optional-file loaders can fall
        // back to defaults, which would hide a broken product default.
        let template = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|crates| crates.parent())
            .map(|root| root.join("config").join("wunder-example.yaml"))
            .expect("repo config template");
        let text = fs::read_to_string(&template).expect("read config template");
        let block = text
            .split("agent_queue:")
            .nth(1)
            .expect("agent_queue section in the template");
        let enabled = block
            .lines()
            .map(str::trim)
            .find(|line| line.starts_with("enabled:"))
            .expect("agent_queue.enabled");
        let value = enabled
            .split(':')
            .nth(1)
            .unwrap_or_default()
            .split('#')
            .next()
            .unwrap_or_default()
            .trim();
        assert_eq!(
            value,
            "true",
            "{} must keep the chat queue on",
            template.display()
        );
    }

    #[test]
    fn test_load_config_from_path_repairs_generated_sparse_config_from_example() {
        let root =
            std::env::temp_dir().join(format!("wunder-config-repair-{}", unique_test_suffix()));
        fs::create_dir_all(&root).expect("create temp dir");
        let config_path = root.join("wunder.yaml");
        let example_path = root.join("wunder-example.yaml");
        fs::write(
            &example_path,
            r#"
server:
  host: 0.0.0.0
  port: 18000
  stream_chunk_size: 1024
  max_active_sessions: 300
  mode: api
i18n:
  default_language: zh-CN
  supported_languages:
    - zh-CN
    - en-US
  aliases:
    zh: zh-CN
mcp:
  timeout_s: 1200
  servers:
    - name: extra_mcp
      endpoint: http://127.0.0.1:9010/mcp
      enabled: true
skills:
  paths:
    - ./config/skills
  enabled:
    - 技能创建器
knowledge:
  bases:
    - name: 公司制度知识库
      root: ./config/knowledge/plan
      enabled: false
vector_store: {}
storage:
  backend: auto
  data_root: ./config/data
  postgres:
    dsn: postgresql://wunder:wunder@postgres:5432/wunder
    connect_timeout_s: 5
    pool_size: 64
tools:
  builtin:
    enabled:
      - goal
workspace:
  root: ./config/data/workspaces
  max_history_items: 0
security:
  allow_commands:
    - '*'
"#,
        )
        .expect("write example config");
        fs::write(
            &config_path,
            r#"
llm:
  default: glm-5
  models:
    glm-5:
      provider: openai_compatible
      base_url: https://example.test/v1
      api_key: secret
      model: glm-5
mcp:
  timeout_s: 0
  servers: []
skills:
  paths: []
  enabled: []
knowledge:
  bases: []
vector_store: {}
storage:
  backend: sqlite
  data_root: ./config/data
  thread_store:
    compression_enabled: false
  postgres:
    dsn: ''
    connect_timeout_s: 0
    pool_size: 0
"#,
        )
        .expect("write sparse config");

        let config = load_config_from_path(&config_path);

        assert_eq!(config.llm.default, "glm-5");
        assert_eq!(config.server.port, 18000);
        assert_eq!(config.i18n.aliases.get("zh"), Some(&"zh-CN".to_string()));
        assert_eq!(config.mcp.timeout_s, 1200);
        assert_eq!(config.mcp.servers.len(), 1);
        assert_eq!(config.skills.paths, vec!["./config/skills".to_string()]);
        assert_eq!(config.skills.enabled, vec!["技能创建器".to_string()]);
        assert_eq!(config.knowledge.bases.len(), 1);
        assert_eq!(config.storage.backend, "auto");
        assert_eq!(config.storage.data_root, "./config/data");
        assert_eq!(config.tools.builtin.enabled, vec!["goal".to_string()]);
        assert_eq!(config.workspace.root, "./config/data/workspaces");
        assert_eq!(config.security.allow_commands, vec!["*".to_string()]);

        let _ = fs::remove_dir_all(&root);
    }

    /// 桌面版/命令行随包附带的技能必须在新装环境默认启用；否则用户只能手写配置
    /// 才能在智能体里勾选它们，随包技能等于不可用。
    #[test]
    fn test_shipped_template_enables_bundled_default_skills() {
        let template = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|crates| crates.parent())
            .map(|root| root.join("config").join("wunder-example.yaml"))
            .expect("repo config template");
        let config = try_load_config_from_path(&template).expect("deployment template must parse");
        for name in [
            "技能创建器",
            "公文写作",
            "文稿校对",
            "3D网页",
            "知识短片",
            "图纸设计",
        ] {
            assert!(
                config.skills.enabled.iter().any(|skill| skill == name),
                "{} must enable bundled skill {name}",
                template.display()
            );
        }
    }

    #[test]
    fn test_external_auth_key_prefers_dedicated_key() {
        let mut config = Config::default();
        config.security.api_key = Some("api-key".to_string());
        assert_eq!(config.external_auth_key(), Some("api-key".to_string()));

        config.security.external_auth_key = Some("external-key".to_string());
        assert_eq!(config.external_auth_key(), Some("external-key".to_string()));
    }

    #[test]
    fn test_external_embed_jwt_secret_falls_back_to_external_keys() {
        let mut config = Config::default();
        config.security.api_key = Some("api-key".to_string());
        assert_eq!(
            config.external_embed_jwt_secret(),
            Some("api-key".to_string())
        );

        config.security.external_auth_key = Some("external-key".to_string());
        assert_eq!(
            config.external_embed_jwt_secret(),
            Some("external-key".to_string())
        );

        config.security.external_embed_jwt_secret = Some("jwt-secret".to_string());
        assert_eq!(
            config.external_embed_jwt_secret(),
            Some("jwt-secret".to_string())
        );
    }

    #[test]
    fn test_external_embed_jwt_user_id_claim_defaults_to_sub() {
        let config = Config::default();
        assert_eq!(config.external_embed_jwt_user_id_claim(), "sub");
    }

    #[test]
    fn test_read_yaml_content_falls_back_to_yml_variant() {
        let root = std::env::temp_dir().join(format!("wunder-config-yml-{}", unique_test_suffix()));
        fs::create_dir_all(&root).expect("create temp dir");
        let yaml_path = root.join("wunder.yaml");
        let yml_path = root.join("wunder.yml");
        fs::write(&yml_path, "observability:\n  log_level: DEBUG\n").expect("write yml config");

        let content = read_yaml_content_with_fallback(&yaml_path.display().to_string())
            .expect("read yaml variant content");
        assert!(content.contains("DEBUG"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_read_yaml_tolerates_utf8_bom() {
        let root = std::env::temp_dir().join(format!("wunder-config-bom-{}", unique_test_suffix()));
        fs::create_dir_all(&root).expect("create temp dir");
        let yaml_path = root.join("wunder.yaml");
        fs::write(&yaml_path, "\u{feff}observability:\n  log_level: DEBUG\n")
            .expect("write bom yaml");

        let value = read_yaml_path(&yaml_path);
        let log_level = value
            .get("observability")
            .and_then(|item| item.get("log_level"))
            .and_then(Value::as_str);
        assert_eq!(log_level, Some("DEBUG"));

        let _ = fs::remove_dir_all(&root);
    }
    #[test]
    fn a_legacy_model_reads_the_defaulted_subagent_capability() {
        // 旧配置没有 subagent 块：不占默认席位、默认并发 4、没有子模型。
        let model: LlmModelConfig =
            serde_json::from_value(serde_json::json!({"model": "m"})).expect("legacy model");
        assert!(model.subagent.is_none());
        let capability = model.subagent_capability();
        assert!(!capability.enabled);
        assert_eq!(capability.max_concurrent, DEFAULT_SUBAGENT_MAX_CONCURRENT);
        assert_eq!(capability.child_model, None);
        // 重新序列化不凭空写出空块。
        let value = serde_json::to_value(&model).expect("serialize legacy model");
        assert!(value.get("subagent").is_none());
    }

    #[test]
    fn a_declared_subagent_block_reads_string_booleans_and_numbers() {
        let model: LlmModelConfig = serde_json::from_value(serde_json::json!({
            "model": "m",
            "subagent": {"enabled": "true", "max_concurrent": "6", "child_model": " child "}
        }))
        .expect("subagent block");
        let capability = model.subagent_capability();
        assert!(capability.enabled);
        assert_eq!(capability.max_concurrent, 6);
        assert_eq!(capability.child_model_key(), Some("child"));
        // 空白子模型等价于“沿用本模型”。
        let blank: LlmModelConfig = serde_json::from_value(serde_json::json!({
            "subagent": {"child_model": "   "}
        }))
        .expect("blank child model");
        assert_eq!(blank.subagent_capability().child_model, None);
    }

    #[test]
    fn the_subagent_concurrency_ceiling_is_bounded() {
        let capability = SubagentCapabilityConfig {
            max_concurrent: 0,
            ..Default::default()
        };
        assert_eq!(capability.effective_max_concurrent(), 1);
        let capability = SubagentCapabilityConfig {
            max_concurrent: MAX_SUBAGENT_MAX_CONCURRENT + 10,
            ..Default::default()
        };
        assert_eq!(
            capability.effective_max_concurrent(),
            MAX_SUBAGENT_MAX_CONCURRENT
        );
    }

    fn llm_fixture(keys: &[&str]) -> LlmConfig {
        let mut models = HashMap::new();
        for key in keys {
            models.insert(
                (*key).to_string(),
                LlmModelConfig {
                    model: Some((*key).to_string()),
                    ..Default::default()
                },
            );
        }
        LlmConfig {
            default: keys
                .first()
                .map(|key| (*key).to_string())
                .unwrap_or_default(),
            models,
            ..Default::default()
        }
    }

    #[test]
    fn only_one_model_holds_the_default_subagent_seat() {
        let mut llm = llm_fixture(&["alpha", "beta"]);
        assert!(llm.subagent_default_models().is_empty());
        assert_eq!(llm.subagent_default_model(), None);

        assert!(llm.set_subagent_default_model("alpha", true));
        assert_eq!(llm.subagent_default_model().as_deref(), Some("alpha"));
        assert!(llm.set_subagent_default_model("beta", true));
        // 单一席位：开启 beta 会清掉 alpha 的标记。
        assert_eq!(llm.subagent_default_models(), vec!["beta".to_string()]);

        // 关闭标记不删除模型，其它能力字段保持不变。
        llm.models.get_mut("beta").expect("beta").subagent = Some(SubagentCapabilityConfig {
            enabled: true,
            max_concurrent: 9,
            child_model: Some("alpha".to_string()),
        });
        assert!(llm.set_subagent_default_model("beta", false));
        assert!(llm.subagent_default_models().is_empty());
        let kept = llm.subagent_capability(Some("beta"));
        assert_eq!(kept.max_concurrent, 9);
        assert_eq!(kept.child_model_key(), Some("alpha"));
        // 未知模型不会被凭空创建。
        assert!(!llm.set_subagent_default_model("gamma", true));
        assert!(!llm.models.contains_key("gamma"));
    }

    #[test]
    fn the_default_subagent_scan_is_deterministic() {
        let mut llm = llm_fixture(&["zeta", "alpha", "middle"]);
        for key in ["zeta", "alpha"] {
            llm.models.get_mut(key).expect(key).subagent = Some(SubagentCapabilityConfig {
                enabled: true,
                ..Default::default()
            });
        }
        // 手工编辑出多个标记时按字典序取第一个，同一份配置永远同一个结果。
        assert_eq!(
            llm.subagent_default_models(),
            vec!["alpha".to_string(), "zeta".to_string()]
        );
        assert_eq!(llm.subagent_default_model().as_deref(), Some("alpha"));
    }

    #[test]
    fn renaming_a_model_moves_the_subagent_references() {
        let mut llm = llm_fixture(&["alpha", "beta"]);
        llm.models.get_mut("beta").expect("beta").subagent = Some(SubagentCapabilityConfig {
            enabled: true,
            max_concurrent: 4,
            child_model: Some("alpha".to_string()),
        });
        llm.retarget_subagent_references("alpha", Some("gamma"));
        assert_eq!(
            llm.subagent_capability(Some("beta")).child_model_key(),
            Some("gamma")
        );
    }

    #[test]
    fn automation_voice_flags_default_and_override() {
        let defaults = AutomationConfig::default();
        assert!(defaults.full_duplex);
        assert!(!defaults.manual_voice);
        assert!(!defaults.voice_reply);
        // Older configs without the new keys keep full-duplex on.
        let parsed: AutomationConfig = serde_json::from_str("{}").expect("defaults");
        assert!(parsed.full_duplex);
        assert!(!parsed.manual_voice);
        assert!(!parsed.voice_reply);
        let parsed: AutomationConfig = serde_json::from_str(
            r#"{"full_duplex": false, "manual_voice": true, "voice_reply": true}"#,
        )
        .expect("override");
        assert!(!parsed.full_duplex);
        assert!(parsed.manual_voice);
        assert!(parsed.voice_reply);
        // 额外提示词与唤醒词默认均为空。
        assert!(defaults.extra_prompt.is_empty());
        assert!(defaults.wake_word.is_empty());
        assert!(parsed.extra_prompt.is_empty());
        assert!(parsed.wake_word.is_empty());
        assert!(!defaults.voice_address_check);
        assert!(!parsed.voice_address_check);
        assert!(defaults.voice_check_model.is_empty());
        assert!(parsed.voice_check_model.is_empty());
        let parsed: AutomationConfig = serde_json::from_str(
            r#"{"extra_prompt": "Always verify the window title.", "wake_word": "小舰", "voice_address_check": true, "voice_check_model": "laya-local"}"#,
        )
        .expect("prompt override");
        assert_eq!(parsed.extra_prompt, "Always verify the window title.");
        assert_eq!(parsed.wake_word, "小舰");
        assert!(parsed.voice_address_check);
        assert_eq!(parsed.voice_check_model, "laya-local");
    }

    #[test]
    fn removing_a_model_clears_the_subagent_references() {
        let mut llm = llm_fixture(&["alpha", "beta"]);
        llm.models.get_mut("beta").expect("beta").subagent = Some(SubagentCapabilityConfig {
            enabled: true,
            max_concurrent: 4,
            child_model: Some("alpha".to_string()),
        });
        llm.retarget_subagent_references("alpha", None);
        let beta = llm.subagent_capability(Some("beta"));
        assert_eq!(beta.child_model, None);
        // beta 自己仍是默认子智能体模型。
        assert!(beta.enabled);
    }
}
