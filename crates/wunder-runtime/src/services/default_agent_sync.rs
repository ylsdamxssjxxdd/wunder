use crate::services::agent_abilities::resolve_selected_declared_names;
use crate::services::default_agent_protocol::{
    default_agent_config_from_record, default_agent_meta_key, is_builtin_default_agent_name,
    normalize_default_agent_preset_questions, normalize_default_agent_welcome,
    record_from_default_agent_config, DefaultAgentConfig, DEFAULT_AGENT_META_PREFIX,
    DEFAULT_AGENT_NAME,
};
use crate::services::default_tool_profile::{
    default_tool_names, initialize_default_builtin_tools,
    initialize_default_builtin_tools_in_memory,
};
use crate::services::user_agent_presets::{
    build_requested_tool_names_for_sync, merge_user_owned_tool_selections, PresetSyncMode,
    PresetSyncSummary,
};
use crate::services::worker_card_settings::{
    canonicalize_default_agent_config, collect_context_skill_names,
    default_agent_update_from_config, preset_snapshot_from_record, preset_snapshot_from_update,
};
use crate::state::AppState;
use crate::storage::{
    normalize_sandbox_container_id, UserAccountRecord, UserAgentPresetBinding,
    UserAgentPresetSnapshot, UserAgentRecord, UserToolAccessRecord, DEFAULT_SANDBOX_CONTAINER_ID,
};
use crate::user_access::{
    build_user_tool_context, compute_allowed_tool_names, UserToolContext, UserToolContextBase,
};
use anyhow::Result;
use chrono::Utc;
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

pub use crate::services::default_agent_protocol::DEFAULT_AGENT_ID_ALIAS;

const DEFAULT_AGENT_ACCESS_LEVEL: &str = "A";
const DEFAULT_AGENT_APPROVAL_MODE: &str = "full_auto";
const DEFAULT_AGENT_STATUS: &str = "active";
const DEFAULT_AGENT_SYNC_BINDING_PREFIX: &str = "default_agent_sync_binding_v1:";
const DEFAULT_AGENT_BUILTIN_BASELINE_PREFIX: &str = "default_agent_builtin_baseline_v1:";
pub const PRESET_TEMPLATE_USER_ID: &str = "preset_template";

fn now_ts() -> f64 {
    Utc::now().timestamp_millis() as f64 / 1000.0
}

fn default_sync_context_revision(
    template: &DefaultAgentConfig,
    context: &UserToolContextBase,
) -> u64 {
    let payload = serde_json::to_string(&(template, &context.config)).unwrap_or_default();
    let mut hasher = DefaultHasher::new();
    payload.hash(&mut hasher);
    for unit in &context.org_units {
        unit.unit_id.hash(&mut hasher);
        unit.parent_id.hash(&mut hasher);
        unit.level.hash(&mut hasher);
        unit.path.hash(&mut hasher);
        unit.leader_ids.hash(&mut hasher);
        unit.updated_at.to_bits().hash(&mut hasher);
    }
    hasher.finish()
}

fn default_sync_user_revision(
    context_revision: u64,
    user: &UserAccountRecord,
    tool_access: Option<&UserToolAccessRecord>,
    user_tools_version: f64,
    builtin_baseline: Option<&String>,
) -> u64 {
    let mut hasher = DefaultHasher::new();
    context_revision.hash(&mut hasher);
    user.unit_id.hash(&mut hasher);
    user.access_level.hash(&mut hasher);
    user.roles.hash(&mut hasher);
    user.status.hash(&mut hasher);
    user_tools_version.to_bits().hash(&mut hasher);
    builtin_baseline.hash(&mut hasher);
    if let Some(access) = tool_access {
        access.allowed_tools.hash(&mut hasher);
        access.updated_at.to_bits().hash(&mut hasher);
    }
    hasher.finish()
}

fn default_state_matches_binding(
    raw_config: Option<&String>,
    legacy_record: Option<&UserAgentRecord>,
    binding: &UserAgentPresetBinding,
) -> bool {
    let empty = HashSet::new();
    let config = config_from_preloaded_state(raw_config, legacy_record, &empty, &empty);
    let record = record_from_config("default_sync_probe", &config);
    snapshot_from_default_record(&record, &empty) == binding.last_applied
}

#[derive(Debug, Default)]
struct SyncDecision {
    visible_diff: bool,
    safe_updates: usize,
    override_count: usize,
}

fn default_agent_sync_binding_key(user_id: &str) -> String {
    format!("{DEFAULT_AGENT_SYNC_BINDING_PREFIX}{}", user_id.trim())
}

fn synthetic_user(user_id: &str) -> UserAccountRecord {
    let now = now_ts();
    UserAccountRecord {
        user_id: user_id.trim().to_string(),
        username: user_id.trim().to_string(),
        email: None,
        password_hash: String::new(),
        roles: vec!["user".to_string()],
        status: "active".to_string(),
        access_level: DEFAULT_AGENT_ACCESS_LEVEL.to_string(),
        unit_id: None,
        quota_balance: 0,
        quota_granted_total: 0,
        quota_used_total: 0,
        last_quota_grant_date: None,
        experience_total: 0,
        is_demo: false,
        created_at: now,
        updated_at: now,
        last_login_at: None,
    }
}

async fn collect_user_skill_name_keys(state: &AppState, user_id: &str) -> HashSet<String> {
    let context = build_user_tool_context(state, user_id).await;
    collect_context_skill_names(&context)
}

fn normalize_default_agent_config(
    config: &mut DefaultAgentConfig,
    skill_name_keys: &HashSet<String>,
) {
    if is_builtin_default_agent_name(&config.name) {
        config.name = DEFAULT_AGENT_NAME.to_string();
    } else {
        config.name = config.name.trim().to_string();
    }
    normalize_default_agent_welcome(config);
    let normalized = canonicalize_default_agent_config(config, skill_name_keys);
    config.description = normalized.description;
    config.system_prompt = normalized.system_prompt;
    config.ability_items = normalized.ability_items;
    config.tool_names = normalized.tool_names;
    config.declared_tool_names = normalized.declared_tool_names;
    config.declared_skill_names = normalized.declared_skill_names;
    config.preset_questions = normalized.preset_questions;
    normalize_default_agent_preset_questions(&mut config.preset_questions);
    config.approval_mode = normalized.approval_mode;
    config.status = normalized.status;
    config.icon = normalized.icon;
    config.sandbox_container_id = normalize_sandbox_container_id(normalized.sandbox_container_id);
    let now = now_ts();
    if config.created_at <= 0.0 {
        config.created_at = now;
    }
    if config.updated_at <= 0.0 {
        config.updated_at = config.created_at;
    }
}

fn config_from_record(
    record: &UserAgentRecord,
    skill_name_keys: &HashSet<String>,
) -> DefaultAgentConfig {
    let mut config = default_agent_config_from_record(record);
    normalize_default_agent_config(&mut config, skill_name_keys);
    config
}

fn config_from_preloaded_state(
    raw: Option<&String>,
    legacy_record: Option<&UserAgentRecord>,
    allowed: &HashSet<String>,
    skill_name_keys: &HashSet<String>,
) -> DefaultAgentConfig {
    if let Some(mut config) = raw
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
        .and_then(|value| serde_json::from_str::<DefaultAgentConfig>(value).ok())
    {
        normalize_default_agent_config(&mut config, skill_name_keys);
        return config;
    }
    if let Some(record) = legacy_record {
        return config_from_record(record, skill_name_keys);
    }
    build_default_agent_config(allowed, skill_name_keys)
}

fn record_from_config(user_id: &str, config: &DefaultAgentConfig) -> UserAgentRecord {
    record_from_default_agent_config(
        DEFAULT_AGENT_ID_ALIAS,
        user_id,
        DEFAULT_AGENT_ACCESS_LEVEL,
        config,
    )
}

async fn load_default_agent_config(
    state: &AppState,
    user_id: &str,
    skill_name_keys: &HashSet<String>,
) -> Result<Option<DefaultAgentConfig>> {
    let raw = state
        .user_store
        .get_meta(&default_agent_meta_key(user_id))?;
    let Some(raw) = raw else {
        return Ok(None);
    };
    let cleaned = raw.trim();
    if cleaned.is_empty() {
        return Ok(None);
    }
    let mut parsed = match serde_json::from_str::<DefaultAgentConfig>(cleaned) {
        Ok(value) => value,
        Err(_) => return Ok(None),
    };
    normalize_default_agent_config(&mut parsed, skill_name_keys);
    Ok(Some(parsed))
}

fn build_default_agent_config(
    allowed: &HashSet<String>,
    skill_name_keys: &HashSet<String>,
) -> DefaultAgentConfig {
    let tool_names = default_tool_names(allowed);
    let mut config = DefaultAgentConfig {
        name: DEFAULT_AGENT_NAME.to_string(),
        description: String::new(),
        system_prompt: String::new(),
        preview_skill: false,
        model_name: None,
        ability_items: Vec::new(),
        tool_names,
        declared_tool_names: Vec::new(),
        declared_skill_names: Vec::new(),
        visible_unit_ids: Vec::new(),
        preset_questions: Vec::new(),
        approval_mode: DEFAULT_AGENT_APPROVAL_MODE.to_string(),
        status: DEFAULT_AGENT_STATUS.to_string(),
        icon: None,
        sandbox_container_id: DEFAULT_SANDBOX_CONTAINER_ID,
        silent: false,
        prefer_mother: false,
        created_at: now_ts(),
        updated_at: now_ts(),
    };
    normalize_default_agent_config(&mut config, skill_name_keys);
    config
}

async fn resolve_default_agent_config(
    state: &AppState,
    user: &UserAccountRecord,
    allowed: &HashSet<String>,
    skill_name_keys: &HashSet<String>,
) -> Result<DefaultAgentConfig> {
    if let Some(config) = load_default_agent_config(state, &user.user_id, skill_name_keys).await? {
        return Ok(config);
    }
    if let Some(record) = state
        .user_store
        .storage_backend()
        .get_user_agent(&user.user_id, DEFAULT_AGENT_ID_ALIAS)?
    {
        return Ok(config_from_record(&record, skill_name_keys));
    }
    Ok(build_default_agent_config(allowed, skill_name_keys))
}

pub async fn load_effective_default_agent_config(
    state: &AppState,
    user_id: &str,
) -> Result<DefaultAgentConfig> {
    let owner = state
        .user_store
        .get_user_by_id(user_id)?
        .unwrap_or_else(|| synthetic_user(user_id));
    let context = build_user_tool_context(state, user_id).await;
    let allowed = compute_allowed_tool_names(&owner, &context);
    let skill_name_keys = collect_context_skill_names(&context);
    resolve_effective_default_agent_config(state, &owner, &allowed, &skill_name_keys).await
}

/// 已持有用户、权限与技能键时复用它们求默认智能体配置，避免重复建上下文。
pub(crate) async fn resolve_effective_default_agent_config(
    state: &AppState,
    owner: &UserAccountRecord,
    allowed: &HashSet<String>,
    skill_name_keys: &HashSet<String>,
) -> Result<DefaultAgentConfig> {
    let mut config = resolve_default_agent_config(state, owner, allowed, skill_name_keys).await?;
    initialize_default_builtin_tools(
        &state.user_store,
        owner.user_id.trim(),
        &mut config,
        allowed,
        skill_name_keys,
    )?;
    Ok(config)
}

pub async fn load_effective_default_agent_record(
    state: &AppState,
    user_id: &str,
) -> Result<UserAgentRecord> {
    let config = load_effective_default_agent_config(state, user_id).await?;
    Ok(record_from_config(user_id, &config))
}

fn record_from_target_snapshot(
    user: &UserAccountRecord,
    template: &DefaultAgentConfig,
    target: &UserAgentPresetSnapshot,
    now: f64,
) -> UserAgentRecord {
    UserAgentRecord {
        agent_id: DEFAULT_AGENT_ID_ALIAS.to_string(),
        user_id: user.user_id.trim().to_string(),
        name: target.name.clone(),
        description: target.description.clone(),
        system_prompt: target.system_prompt.clone(),
        preview_skill: target.preview_skill,
        model_name: None,
        ability_items: target.ability_items.clone(),
        tool_names: target.tool_names.clone(),
        declared_tool_names: target.declared_tool_names.clone(),
        declared_skill_names: target.declared_skill_names.clone(),
        visible_unit_ids: target.visible_unit_ids.clone(),
        preset_questions: target.preset_questions.clone(),
        access_level: DEFAULT_AGENT_ACCESS_LEVEL.to_string(),
        approval_mode: target.approval_mode.clone(),
        is_shared: false,
        status: target.status.clone(),
        icon: target.icon.clone(),
        sandbox_container_id: target.sandbox_container_id,
        created_at: now,
        updated_at: now,
        preset_binding: None,
        silent: template.silent,
        prefer_mother: template.prefer_mother,
    }
}

fn snapshot_from_default_record(
    record: &UserAgentRecord,
    skill_name_keys: &HashSet<String>,
) -> UserAgentPresetSnapshot {
    let mut snapshot = preset_snapshot_from_record(record, skill_name_keys);
    snapshot.model_name = None;
    snapshot
}

async fn build_target_snapshot(
    state: &AppState,
    user: &UserAccountRecord,
    template: &DefaultAgentConfig,
    current: &UserAgentRecord,
) -> UserAgentPresetSnapshot {
    let context = build_user_tool_context(state, &user.user_id).await;
    build_target_snapshot_from_context(user, template, current, &context)
}

/// 目标快照只依赖当前用户上下文，批量同步时复用已建好的上下文即可。
fn build_target_snapshot_from_context(
    user: &UserAccountRecord,
    template: &DefaultAgentConfig,
    current: &UserAgentRecord,
    context: &UserToolContext,
) -> UserAgentPresetSnapshot {
    let allowed_tool_names = compute_allowed_tool_names(user, context);
    let skill_name_keys = collect_context_skill_names(context);
    let tool_names = build_requested_tool_names_for_sync(
        &template.tool_names,
        &template.declared_tool_names,
        &template.declared_skill_names,
        &allowed_tool_names,
    );
    let (declared_tool_names, declared_skill_names) = resolve_selected_declared_names(
        &tool_names,
        &template.declared_tool_names,
        &template.declared_skill_names,
        &skill_name_keys,
    );
    let mut snapshot = preset_snapshot_from_update(
        &default_agent_update_from_config(
            &DefaultAgentConfig {
                ability_items: Vec::new(),
                tool_names,
                declared_tool_names,
                declared_skill_names,
                visible_unit_ids: template.visible_unit_ids.clone(),
                ..template.clone()
            },
            &skill_name_keys,
        ),
        None,
        &template.status,
    );
    snapshot.model_name = None;
    let current = snapshot_from_default_record(current, &skill_name_keys);
    merge_user_owned_tool_selections(&mut snapshot, context, &user.user_id, &current);
    snapshot
}

fn plan_snapshot_sync(
    current: &UserAgentPresetSnapshot,
    baseline: &UserAgentPresetSnapshot,
    target: &UserAgentPresetSnapshot,
) -> SyncDecision {
    let mut decision = SyncDecision::default();
    macro_rules! compare_field {
        ($field:ident) => {
            if current.$field != target.$field {
                decision.visible_diff = true;
                if current.$field == baseline.$field {
                    decision.safe_updates += 1;
                } else {
                    decision.override_count += 1;
                }
            }
        };
    }
    compare_field!(name);
    compare_field!(description);
    compare_field!(system_prompt);
    compare_field!(preview_skill);
    compare_field!(ability_items);
    compare_field!(tool_names);
    compare_field!(declared_tool_names);
    compare_field!(declared_skill_names);
    compare_field!(preset_questions);
    compare_field!(approval_mode);
    compare_field!(status);
    compare_field!(icon);
    compare_field!(sandbox_container_id);
    decision
}

// Keep safe sync field-granular so user customizations on default-agent settings
// are preserved until the admin explicitly chooses force sync.
fn apply_sync_mode(
    record: &mut UserAgentRecord,
    baseline: &UserAgentPresetSnapshot,
    target: &UserAgentPresetSnapshot,
    mode: PresetSyncMode,
) -> bool {
    let mut changed = false;
    macro_rules! sync_field {
        ($field:ident) => {
            if record.$field != target.$field {
                let should_apply =
                    matches!(mode, PresetSyncMode::Force) || record.$field == baseline.$field;
                if should_apply {
                    record.$field = target.$field.clone();
                    changed = true;
                }
            }
        };
    }
    sync_field!(name);
    sync_field!(description);
    sync_field!(system_prompt);
    sync_field!(preview_skill);
    sync_field!(ability_items);
    sync_field!(tool_names);
    sync_field!(declared_tool_names);
    sync_field!(declared_skill_names);
    sync_field!(preset_questions);
    sync_field!(approval_mode);
    sync_field!(status);
    sync_field!(icon);
    if record.sandbox_container_id != target.sandbox_container_id {
        let should_apply = matches!(mode, PresetSyncMode::Force)
            || record.sandbox_container_id == baseline.sandbox_container_id;
        if should_apply {
            record.sandbox_container_id = target.sandbox_container_id;
            changed = true;
        }
    }
    changed
}

fn save_sync_binding(
    state: &AppState,
    user_id: &str,
    binding: &UserAgentPresetBinding,
) -> Result<()> {
    let payload = serde_json::to_string(binding)?;
    state
        .user_store
        .set_meta(&default_agent_sync_binding_key(user_id), &payload)?;
    Ok(())
}

fn has_explicit_default_agent_state(state: &AppState, user_id: &str) -> Result<bool> {
    if state
        .user_store
        .storage_backend()
        .get_user_agent(user_id, DEFAULT_AGENT_ID_ALIAS)?
        .is_some()
    {
        return Ok(true);
    }
    Ok(state
        .user_store
        .get_meta(&default_agent_meta_key(user_id))?
        .is_some_and(|raw| !raw.trim().is_empty()))
}

async fn persist_default_agent_state(
    state: &AppState,
    user_id: &str,
    record: &UserAgentRecord,
    sync_created: bool,
) -> Result<()> {
    let context = build_user_tool_context(state, user_id).await;
    let legacy_exists = state
        .user_store
        .storage_backend()
        .get_user_agent(user_id, DEFAULT_AGENT_ID_ALIAS)?
        .is_some();
    persist_default_agent_state_from_context(
        state,
        user_id,
        record,
        sync_created,
        &context,
        legacy_exists,
    )
}

fn persist_default_agent_state_from_context(
    state: &AppState,
    user_id: &str,
    record: &UserAgentRecord,
    sync_created: bool,
    context: &UserToolContext,
    legacy_exists: bool,
) -> Result<()> {
    let skill_name_keys = collect_context_skill_names(context);
    let mut config = config_from_record(record, &skill_name_keys);
    if sync_created {
        let now = now_ts();
        config.created_at = now;
        config.updated_at = now;
    } else {
        config.updated_at = now_ts();
    }
    let payload = serde_json::to_string(&config)?;
    state
        .user_store
        .set_meta(&default_agent_meta_key(user_id), &payload)?;

    if legacy_exists {
        let mut legacy = record.clone();
        legacy.user_id = user_id.trim().to_string();
        legacy.agent_id = DEFAULT_AGENT_ID_ALIAS.to_string();
        legacy.model_name = None;
        legacy.declared_tool_names = config.declared_tool_names.clone();
        legacy.declared_skill_names = config.declared_skill_names.clone();
        legacy.access_level = DEFAULT_AGENT_ACCESS_LEVEL.to_string();
        legacy.is_shared = false;
        legacy.preset_binding = None;
        legacy.created_at = config.created_at;
        legacy.updated_at = config.updated_at;
        state.user_store.upsert_user_agent(&legacy)?;
    }
    Ok(())
}

pub async fn ensure_user_default_agent_from_template(
    state: &AppState,
    user: &UserAccountRecord,
) -> Result<bool> {
    let user_id = user.user_id.trim();
    if user_id.is_empty() || user_id == PRESET_TEMPLATE_USER_ID {
        return Ok(false);
    }
    if !has_explicit_default_agent_state(state, PRESET_TEMPLATE_USER_ID)?
        || has_explicit_default_agent_state(state, user_id)?
    {
        return Ok(false);
    }

    let template_record =
        load_effective_default_agent_record(state, PRESET_TEMPLATE_USER_ID).await?;
    let template_skill_name_keys =
        collect_user_skill_name_keys(state, PRESET_TEMPLATE_USER_ID).await;
    let template_config = config_from_record(&template_record, &template_skill_name_keys);
    let current = load_effective_default_agent_record(state, user_id).await?;
    let target = build_target_snapshot(state, user, &template_config, &current).await;
    let record = record_from_target_snapshot(user, &template_config, &target, now_ts());

    persist_default_agent_state(state, user_id, &record, true).await?;
    save_sync_binding(
        state,
        user_id,
        &UserAgentPresetBinding {
            preset_id: DEFAULT_AGENT_ID_ALIAS.to_string(),
            preset_revision: 1,
            last_applied: target,
        },
    )?;
    if let Err(err) = state.inner_visible.sync_user_state(user_id).await {
        tracing::warn!("failed to sync inner-visible default-agent state for {user_id}: {err}");
    }
    Ok(true)
}

pub async fn sync_default_agent_across_users(
    state: &AppState,
    mode: PresetSyncMode,
    unit_scope: Option<&[String]>,
    dry_run: bool,
) -> Result<PresetSyncSummary> {
    let template_record =
        load_effective_default_agent_record(state, PRESET_TEMPLATE_USER_ID).await?;
    let template_skill_name_keys =
        collect_user_skill_name_keys(state, PRESET_TEMPLATE_USER_ID).await;
    let template_config = config_from_record(&template_record, &template_skill_name_keys);
    let default_preset = crate::services::user_agent_presets::default_preset_agent(state).await?;
    let mut summary = crate::services::user_agent_presets::sync_preset_across_users(
        state,
        &default_preset,
        mode,
        unit_scope,
        dry_run,
    )
    .await?;

    let default_meta = state
        .user_store
        .list_meta_prefix(DEFAULT_AGENT_META_PREFIX)?
        .into_iter()
        .collect::<HashMap<_, _>>();
    let sync_binding_meta = state
        .user_store
        .list_meta_prefix(DEFAULT_AGENT_SYNC_BINDING_PREFIX)?
        .into_iter()
        .collect::<HashMap<_, _>>();
    let builtin_baseline_meta = state
        .user_store
        .list_meta_prefix(DEFAULT_AGENT_BUILTIN_BASELINE_PREFIX)?
        .into_iter()
        .collect::<HashMap<_, _>>();
    let mut offset = 0;
    let context_base = UserToolContextBase::load(state).await;
    let context_revision = default_sync_context_revision(&template_config, &context_base);
    let mut materialize_user_ids = Vec::new();
    loop {
        let (users, total) = state.user_store.list_users(None, unit_scope, offset, 200)?;
        if users.is_empty() {
            break;
        }
        offset += users.len() as i64;
        let ids = users
            .iter()
            .map(|user| user.user_id.clone())
            .collect::<Vec<_>>();
        let mut bound_users = HashSet::new();
        let mut default_records = HashMap::new();
        for record in state.user_store.list_user_agents_for_users(&ids)? {
            if crate::services::user_agent_presets::is_default_agent_record(&record) {
                default_records.insert(record.user_id.clone(), record);
            } else if record.preset_binding.is_some() {
                bound_users.insert(record.user_id);
            }
        }
        let mut tool_access_by_user = state
            .user_store
            .list_user_tool_access_for_users(&ids)?
            .into_iter()
            .map(|access| (access.user_id.clone(), access))
            .collect::<HashMap<_, _>>();
        for user in users {
            if bound_users.contains(&user.user_id) {
                continue;
            }
            let tool_access = tool_access_by_user.remove(&user.user_id);
            let meta_key = default_agent_meta_key(&user.user_id);
            let raw_config = default_meta.get(&meta_key);
            let legacy_record = default_records.get(&user.user_id);
            let binding = sync_binding_meta
                .get(&default_agent_sync_binding_key(&user.user_id))
                .and_then(|raw| serde_json::from_str::<UserAgentPresetBinding>(raw.trim()).ok())
                .filter(|binding| binding.preset_id == DEFAULT_AGENT_ID_ALIAS);
            let binding_matches = binding.is_some();
            let mut has_explicit =
                raw_config.is_some_and(|raw| !raw.trim().is_empty()) || legacy_record.is_some();
            let builtin_baseline_key =
                format!("{DEFAULT_AGENT_BUILTIN_BASELINE_PREFIX}{}", user.user_id);
            let previous_builtin_baseline = builtin_baseline_meta.get(&builtin_baseline_key);
            let user_tools_version = state
                .user_tool_manager
                .store()
                .load_user_tools(&user.user_id)
                .version;
            let mut user_revision = default_sync_user_revision(
                context_revision,
                &user,
                tool_access.as_ref(),
                user_tools_version,
                previous_builtin_baseline,
            );
            let revision_matches = binding
                .as_ref()
                .is_some_and(|binding| binding.preset_revision == user_revision);
            if binding_matches
                && has_explicit
                && revision_matches
                && binding.as_ref().is_some_and(|binding| {
                    default_state_matches_binding(raw_config, legacy_record, binding)
                })
            {
                continue;
            }

            let context = context_base.context_for_with_access(state, &user.user_id, tool_access);
            let allowed = compute_allowed_tool_names(&user, &context);
            let current_skill_name_keys = collect_context_skill_names(&context);
            let mut current_config = config_from_preloaded_state(
                raw_config,
                legacy_record,
                &allowed,
                &current_skill_name_keys,
            );
            let previous_baseline = previous_builtin_baseline
                .and_then(|raw| serde_json::from_str::<Vec<String>>(raw).ok());
            let (initialized_config, next_builtin_baseline) =
                initialize_default_builtin_tools_in_memory(
                    &mut current_config,
                    &allowed,
                    &current_skill_name_keys,
                    previous_baseline.clone(),
                );
            has_explicit |= initialized_config;
            let current_record = record_from_config(&user.user_id, &current_config);
            let current = snapshot_from_default_record(&current_record, &current_skill_name_keys);
            let target = build_target_snapshot_from_context(
                &user,
                &template_config,
                &current_record,
                &context,
            );
            let baseline = binding
                .as_ref()
                .map(|item| item.last_applied.clone())
                .unwrap_or_else(|| {
                    if has_explicit {
                        target.clone()
                    } else {
                        current.clone()
                    }
                });
            let decision = plan_snapshot_sync(&current, &baseline, &target);

            if !decision.visible_diff && binding_matches && revision_matches && has_explicit {
                continue;
            }

            let would_write = has_explicit && (decision.visible_diff || !binding_matches);
            let mut touched = false;
            if would_write {
                summary.updated_agents += 1;
                touched = true;
            }
            if !has_explicit {
                summary.created_agents += 1;
                touched = true;
            }
            if matches!(mode, PresetSyncMode::Safe) && decision.override_count > 0 {
                summary.skipped_customized += 1;
                touched = true;
            }
            if touched {
                summary.affected_users += 1;
            }

            if dry_run {
                continue;
            }

            if previous_baseline.as_ref() != Some(&next_builtin_baseline) {
                let raw_baseline = serde_json::to_string(&next_builtin_baseline)?;
                state
                    .user_store
                    .set_meta(&builtin_baseline_key, &raw_baseline)?;
                user_revision = default_sync_user_revision(
                    context_revision,
                    &user,
                    context.tool_access.as_ref(),
                    user_tools_version,
                    Some(&raw_baseline),
                );
            }
            let mut next_record = current_record.clone();
            let applied = apply_sync_mode(&mut next_record, &baseline, &target, mode);
            let write_config = initialized_config || !has_explicit || applied || !binding_matches;
            if write_config {
                persist_default_agent_state_from_context(
                    state,
                    &user.user_id,
                    &next_record,
                    !has_explicit,
                    &context,
                    legacy_record.is_some(),
                )?;
            }
            save_sync_binding(
                state,
                &user.user_id,
                &UserAgentPresetBinding {
                    preset_id: DEFAULT_AGENT_ID_ALIAS.to_string(),
                    preset_revision: user_revision,
                    last_applied: target,
                },
            )?;
            if write_config {
                materialize_user_ids.push(user.user_id.clone());
            }
        }

        if offset >= total {
            break;
        }
    }
    state
        .inner_visible
        .materialize_user_states(materialize_user_ids)
        .await;
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use crate::services::default_tool_profile::default_tool_names;
    use std::collections::HashSet;

    #[test]
    fn default_agent_tools_include_available_panels() {
        let allowed = HashSet::from([
            "定时任务".to_string(),
            "读取文件".to_string(),
            "技能创建器".to_string(),
            "其他工具".to_string(),
            "计划面板".to_string(),
            "问询面板".to_string(),
            "文本编辑".to_string(),
        ]);
        assert_eq!(
            default_tool_names(&allowed)
                .into_iter()
                .collect::<HashSet<_>>(),
            HashSet::from([
                "定时任务".to_string(),
                "读取文件".to_string(),
                "技能创建器".to_string(),
                "计划面板".to_string(),
                "问询面板".to_string(),
                "文本编辑".to_string(),
            ])
        );
    }
}
