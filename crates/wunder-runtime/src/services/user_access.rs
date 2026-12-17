use crate::config::Config;
use crate::services::visibility::filter_tool_visibility;
use crate::skills::SkillRegistry;
use crate::state::AppState;
use crate::storage::OrgUnitRecord;
use crate::storage::{
    UserAccountRecord, UserAgentAccessRecord, UserAgentRecord, UserToolAccessRecord,
};
use crate::tools::{
    collect_available_tool_names, collect_enabled_tool_names_for_catalog, resolve_tool_name,
    with_browser_group_members,
};
use crate::user_tools::UserToolBindings;
use std::collections::HashSet;

pub struct UserToolContext {
    pub config: Config,
    pub skills: SkillRegistry,
    pub bindings: UserToolBindings,
    pub tool_access: Option<UserToolAccessRecord>,
    pub org_units: Vec<OrgUnitRecord>,
}

pub async fn build_user_tool_context(state: &AppState, user_id: &str) -> UserToolContext {
    let config = state.config_store.get().await;
    let skills = state.skills.read().await.clone();
    let bindings = state
        .user_tool_manager
        .build_bindings(&config, &skills, user_id);
    let tool_access = state
        .user_store
        .get_user_tool_access(user_id)
        .unwrap_or(None);
    let org_units = state.user_store.list_org_units().unwrap_or_default();
    UserToolContext {
        config,
        skills,
        bindings,
        tool_access,
        org_units,
    }
}

/// 跨用户批量操作（预设/默认智能体同步、批量推送）复用的上下文基座。
///
/// 配置、技能注册表与组织架构在一次批量操作内视为只读快照：逐用户重复读取
/// 会让开销随用户数线性放大（上千用户即上千次深拷贝与查询）。
/// 每个用户仍要各自计算工具绑定与工具白名单，这部分与用户强相关，不能共享。
pub struct UserToolContextBase {
    pub config: Config,
    pub skills: SkillRegistry,
    pub org_units: Vec<OrgUnitRecord>,
}

impl UserToolContextBase {
    pub async fn load(state: &AppState) -> Self {
        let config = state.config_store.get().await;
        let skills = state.skills.read().await.clone();
        let org_units = state.user_store.list_org_units().unwrap_or_default();
        Self {
            config,
            skills,
            org_units,
        }
    }

    pub fn context_for(&self, state: &AppState, user_id: &str) -> UserToolContext {
        let tool_access = state
            .user_store
            .get_user_tool_access(user_id)
            .unwrap_or(None);
        self.context_for_with_access(state, user_id, tool_access)
    }

    pub fn context_for_with_access(
        &self,
        state: &AppState,
        user_id: &str,
        tool_access: Option<UserToolAccessRecord>,
    ) -> UserToolContext {
        let bindings = state
            .user_tool_manager
            .build_bindings(&self.config, &self.skills, user_id);
        UserToolContext {
            config: self.config.clone(),
            skills: self.skills.clone(),
            bindings,
            tool_access,
            org_units: self.org_units.clone(),
        }
    }
}

pub async fn build_user_tool_context_for_catalog(
    state: &AppState,
    user_id: &str,
) -> UserToolContext {
    let config = state.config_store.get().await;
    let skills = state.skills.read().await.clone();
    let bindings = state
        .user_tool_manager
        .build_bindings_for_catalog(&config, &skills, user_id);
    let tool_access = state
        .user_store
        .get_user_tool_access(user_id)
        .unwrap_or(None);
    let org_units = state.user_store.list_org_units().unwrap_or_default();
    UserToolContext {
        config,
        skills,
        bindings,
        tool_access,
        org_units,
    }
}

pub fn compute_allowed_tool_names(
    user: &UserAccountRecord,
    context: &UserToolContext,
) -> HashSet<String> {
    let mut allowed =
        collect_available_tool_names(&context.config, &context.skills, Some(&context.bindings));

    if let Some(access) = context.tool_access.as_ref() {
        if let Some(allowed_tools) = access
            .allowed_tools
            .as_ref()
            .filter(|items| !items.is_empty())
        {
            let mut allowed_set: HashSet<String> = allowed_tools
                .iter()
                .map(|name| name.trim().to_string())
                .filter(|name| !name.is_empty())
                .collect();
            with_browser_group_members(&mut allowed_set);
            allowed = allowed
                .intersection(&allowed_set)
                .cloned()
                .collect::<HashSet<_>>();
        }
    }

    allowed = filter_tool_visibility(
        allowed,
        &context.config.tools.visibility.rules,
        &context.org_units,
        user,
    );

    if context
        .config
        .server
        .mode
        .trim()
        .eq_ignore_ascii_case("desktop")
    {
        let plan_tool_name = resolve_tool_name("update_plan");
        let has_plan_tool = allowed
            .iter()
            .any(|name| resolve_tool_name(name) == plan_tool_name);
        if !has_plan_tool {
            allowed.insert(plan_tool_name);
        }
    }

    allowed
}

pub fn compute_allowed_tool_names_for_catalog(
    _user: &UserAccountRecord,
    context: &UserToolContext,
) -> HashSet<String> {
    let mut allowed = collect_enabled_tool_names_for_catalog(
        &context.config,
        &context.skills,
        Some(&context.bindings),
    );

    if let Some(access) = context.tool_access.as_ref() {
        if let Some(allowed_tools) = access
            .allowed_tools
            .as_ref()
            .filter(|items| !items.is_empty())
        {
            let mut allowed_set: HashSet<String> = allowed_tools
                .iter()
                .map(|name| name.trim().to_string())
                .filter(|name| !name.is_empty())
                .collect();
            with_browser_group_members(&mut allowed_set);
            allowed = allowed
                .intersection(&allowed_set)
                .cloned()
                .collect::<HashSet<_>>();
        }
    }

    if context
        .config
        .server
        .mode
        .trim()
        .eq_ignore_ascii_case("desktop")
    {
        let plan_tool_name = resolve_tool_name("update_plan");
        let has_plan_tool = allowed
            .iter()
            .any(|name| resolve_tool_name(name) == plan_tool_name);
        if !has_plan_tool {
            allowed.insert(plan_tool_name);
        }
    }

    allowed
}

pub fn filter_user_agents_by_access(
    user: &UserAccountRecord,
    access: Option<&UserAgentAccessRecord>,
    agents: Vec<UserAgentRecord>,
) -> Vec<UserAgentRecord> {
    agents
        .into_iter()
        .filter(|agent| is_agent_allowed(user, access, agent))
        .collect()
}

pub fn is_agent_allowed(
    user: &UserAccountRecord,
    access: Option<&UserAgentAccessRecord>,
    agent: &UserAgentRecord,
) -> bool {
    if agent.user_id != user.user_id && !agent.is_shared {
        return false;
    }
    if let Some(access) = access {
        if !access.blocked_agent_ids.is_empty()
            && access
                .blocked_agent_ids
                .iter()
                .any(|id| id == &agent.agent_id)
        {
            return false;
        }
        if let Some(allowed) = access.allowed_agent_ids.as_ref() {
            return allowed.iter().any(|id| id == &agent.agent_id);
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::{compute_allowed_tool_names, UserToolContext};
    use crate::config::Config;
    use crate::skills::SkillRegistry;
    use crate::storage::{UserAccountRecord, UserToolAccessRecord};
    use crate::user_tools::UserToolBindings;

    fn sample_user() -> UserAccountRecord {
        UserAccountRecord {
            user_id: "admin".to_string(),
            username: "admin".to_string(),
            email: None,
            password_hash: String::new(),
            roles: vec!["admin".to_string()],
            status: "active".to_string(),
            access_level: "A".to_string(),
            unit_id: None,
            quota_balance: 0,
            quota_granted_total: 0,
            quota_used_total: 0,
            last_quota_grant_date: None,
            experience_total: 0,
            is_demo: false,
            created_at: 0.0,
            updated_at: 0.0,
            last_login_at: None,
        }
    }

    #[test]
    fn empty_tool_access_whitelist_does_not_block_everything() {
        let mut config = Config::default();
        config.server.mode = "server".to_string();
        config.tools.builtin.enabled = vec!["read_file".to_string()];
        let context = UserToolContext {
            config,
            skills: SkillRegistry::default(),
            bindings: UserToolBindings::default(),
            tool_access: Some(UserToolAccessRecord {
                user_id: "admin".to_string(),
                allowed_tools: Some(Vec::new()),
                updated_at: 0.0,
            }),
            org_units: Vec::new(),
        };

        let allowed = compute_allowed_tool_names(&sample_user(), &context);
        assert!(allowed.contains("读取文件") || allowed.contains("read_file"));
    }
}
