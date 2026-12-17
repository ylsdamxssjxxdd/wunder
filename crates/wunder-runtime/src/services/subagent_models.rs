//! 子智能体派发时的模型能力解析：默认子智能体模型、并发上限与容量校验。
//!
//! 能力块持久化在 `llm.models.<key>.subagent`（见
//! [`crate::config::SubagentCapabilityConfig`]）。派发端只读配置、不写配置：
//!
//! 1. 工具参数显式给了 `model`：必须是一个已配置的对话模型，否则直接报错，
//!    由该模型的能力块决定并发上限；
//! 2. 否则找“默认子智能体模型”：本轮线程自己的模型若被标记则用它，再按字典序
//!    取第一个被标记的对话模型；其 `child_model` 优先，空则用该模型本身；
//! 3. 都没有标记时使用全局默认对话模型（无效时才回落当前模型），并发上限取该模型能力块，旧配置即默认 4。
use crate::config::{Config, DEFAULT_SUBAGENT_MAX_CONCURRENT};
use crate::services::llm::is_llm_model;
use crate::storage::{SessionRunRecord, StorageBackend};
use anyhow::{anyhow, Result};
use std::collections::HashSet;

/// 统计活跃子智能体时一次最多读取的运行记录数；上限受 `MAX_SUBAGENT_MAX_CONCURRENT`
/// 约束，一次派发不会超过该值，因此这里只需覆盖“当前活跃 + 近期结算”的记录。
const ACTIVE_RUN_SCAN_LIMIT: i64 = 512;

/// 子模型从哪条规则得来，写入运行元数据便于排查。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SubagentModelSource {
    /// 工具参数显式指定。
    Requested,
    /// 命中了“默认子智能体”标记。
    SubagentDefault,
    /// 没有标记，交给调用方回落到智能体/全局默认模型。
    Fallback,
}

impl SubagentModelSource {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Requested => "requested",
            Self::SubagentDefault => "subagent_default",
            Self::Fallback => "fallback",
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct SubagentDispatchPlan {
    /// 子智能体要跑的模型；`None` 表示沿用调用方的回落链。
    pub(crate) model_name: Option<String>,
    pub(crate) model_source: SubagentModelSource,
    /// 本轮线程同时可运行的子智能体数量上限。
    pub(crate) max_concurrent: usize,
    /// 本轮线程的模型本身是否被标记为默认子智能体模型。
    pub(crate) current_model_is_default: bool,
}

impl SubagentDispatchPlan {
    /// 运行元数据：模型来源与上限，供状态面板与排障读取。
    pub(crate) fn metadata(&self) -> serde_json::Value {
        serde_json::json!({
            "subagent_model_name": self.model_name,
            "subagent_model_source": self.model_source.as_str(),
            "subagent_max_concurrent": self.max_concurrent,
            "subagent_current_model_is_default": self.current_model_is_default,
        })
    }
}

/// 已配置的对话模型键；未知键或非对话模型返回 `None`。
fn configured_llm_key(config: &Config, key: &str) -> Option<String> {
    let key = key.trim();
    if key.is_empty() {
        return None;
    }
    config
        .llm
        .models
        .get(key)
        .filter(|model| is_llm_model(model))
        .map(|_| key.to_string())
}

/// 被标记为默认子智能体的对话模型，按字典序稳定排序；本轮线程的模型优先。
fn default_subagent_candidates(config: &Config, current_model: Option<&str>) -> Vec<String> {
    let mut ordered = Vec::new();
    if let Some(current) = current_model.and_then(|name| configured_llm_key(config, name)) {
        let marked = config
            .llm
            .models
            .get(&current)
            .and_then(|model| model.subagent.as_ref())
            .is_some_and(|capability| capability.enabled);
        if marked {
            ordered.push(current);
        }
    }
    for key in config.llm.subagent_default_models() {
        if let Some(key) = configured_llm_key(config, &key) {
            if !ordered.contains(&key) {
                ordered.push(key);
            }
        }
    }
    ordered
}

/// 解析一次子智能体派发的模型与并发上限。
///
/// `requested` 是工具参数里的 `model`；给了就必须可用（“校验”）。`current_model`
/// 是本轮线程真正在跑的模型键，`None` 时只看配置里的默认标记。
pub(crate) fn resolve_dispatch_plan(
    config: &Config,
    current_model: Option<&str>,
    requested: Option<&str>,
) -> Result<SubagentDispatchPlan> {
    let current = current_model.and_then(|name| configured_llm_key(config, name));
    let current_is_default = current.as_deref().is_some_and(|key| {
        config
            .llm
            .models
            .get(key)
            .and_then(|model| model.subagent.as_ref())
            .is_some_and(|capability| capability.enabled)
    });

    if let Some(requested) = requested.map(str::trim).filter(|value| !value.is_empty()) {
        let key = configured_llm_key(config, requested).ok_or_else(|| {
            anyhow!(
                "subagent model `{requested}` is not a configured llm model; \
                 omit model to use the default subagent model"
            )
        })?;
        let capability = config.llm.subagent_capability(Some(&key));
        return Ok(SubagentDispatchPlan {
            model_name: Some(key),
            model_source: SubagentModelSource::Requested,
            max_concurrent: capability.effective_max_concurrent(),
            current_model_is_default: current_is_default,
        });
    }

    let candidates = default_subagent_candidates(config, current.as_deref());
    if let Some(designated) = candidates.first() {
        let capability = config.llm.subagent_capability(Some(designated));
        // 子模型必须同样是已配置的对话模型；否则用被标记的模型本身。
        let model_name = capability
            .child_model_key()
            .and_then(|child| configured_llm_key(config, child))
            .unwrap_or_else(|| designated.clone());
        return Ok(SubagentDispatchPlan {
            model_name: Some(model_name),
            model_source: SubagentModelSource::SubagentDefault,
            max_concurrent: capability.effective_max_concurrent(),
            current_model_is_default: current_is_default,
        });
    }

    // 未指定默认子智能体时，稳定使用全局默认对话模型，而不是跟随当前
    // 智能体的临时模型；这样关闭该能力时也有明确语义。
    let fallback_model =
        configured_llm_key(config, config.llm.default.as_str()).or(current.clone());
    let max_concurrent = config
        .llm
        .subagent_capability(fallback_model.as_deref())
        .effective_max_concurrent();
    Ok(SubagentDispatchPlan {
        model_name: fallback_model,
        model_source: SubagentModelSource::Fallback,
        max_concurrent,
        current_model_is_default: current_is_default,
    })
}

/// 运行状态里仍占并发名额的状态。
pub(crate) fn run_occupies_slot(status: &str) -> bool {
    matches!(status, "queued" | "running" | "waiting")
}

/// 从运行记录里数出仍在执行的子线程；`exclude` 用于“对某个子线程再次发送”时
/// 不把它自己算进去。
pub(crate) fn count_active_child_sessions(
    runs: &[SessionRunRecord],
    exclude: Option<&str>,
) -> usize {
    let excluded = exclude.map(str::trim).filter(|value| !value.is_empty());
    let mut sessions = HashSet::new();
    for run in runs {
        if !run_occupies_slot(&run.status) {
            continue;
        }
        let session_id = run.session_id.trim();
        if session_id.is_empty() || Some(session_id) == excluded {
            continue;
        }
        sessions.insert(session_id);
    }
    sessions.len()
}

/// 读存储得到父线程下活跃的子线程数；读取失败按 0 处理不让派发因为统计失败而失败。
pub(crate) fn active_child_sessions(
    storage: &dyn StorageBackend,
    user_id: &str,
    parent_session_id: &str,
    exclude: Option<&str>,
) -> usize {
    match storage.list_session_runs_by_parent(user_id, parent_session_id, ACTIVE_RUN_SCAN_LIMIT) {
        Ok(runs) => count_active_child_sessions(&runs, exclude),
        Err(error) => {
            tracing::warn!(%error, "subagent capacity probe failed; treating as idle");
            0
        }
    }
}

/// 纯容量判断：`active + adding` 超过 `limit` 即拒绝。
pub(crate) fn check_capacity(limit: usize, active: usize, adding: usize) -> Result<()> {
    let limit = limit.max(1);
    if active + adding > limit {
        return Err(anyhow!(
            "subagents are limited to {limit} concurrent runs, {active} still active, \
             {adding} requested; wait for running children to settle first"
        ));
    }
    Ok(())
}

/// 全局活跃会话没有足够空位时拒绝子智能体派发。
///
/// 父会话执行期间本身占着一个槽位，子会话需要额外槽位；上限为 1 时必然
/// 死锁，满员时同步派发会一直等待其他会话让位。这里按当前活跃锁数量预先
/// 判断，不足就直接拒绝；子会话运行时的 `allow_queue = false` 兜底处理
/// 检查与真正启动之间的并发竞态。
pub(crate) fn ensure_global_slots_for_subagent(
    storage: &dyn StorageBackend,
    config: &Config,
    adding: usize,
) -> Result<()> {
    let max_active = config.server.max_active_sessions.max(1);
    if max_active <= 1 {
        return check_global_slot_capacity(max_active, 0, adding);
    }
    let active = storage
        .count_session_locks()
        .map_err(|err| {
            anyhow!("subagent dispatch rejected: failed to inspect active sessions: {err}")
        })?
        .max(0) as usize;
    check_global_slot_capacity(max_active, active, adding)
}

fn check_global_slot_capacity(max_active: usize, active: usize, adding: usize) -> Result<()> {
    let max_active = max_active.max(1);
    if max_active <= 1 {
        return Err(anyhow!(
            "subagent dispatch rejected: server.max_active_sessions is {max_active}, \
             but a child session needs its own active-session slot while the parent \
             is running; raise server.max_active_sessions to at least 2"
        ));
    }
    let adding = adding.max(1);
    if active.saturating_add(adding) > max_active {
        return Err(anyhow!(
            "subagent dispatch rejected: global active sessions are full \
             ({active}/{max_active}), {adding} slot(s) required; wait for a running \
             session to finish or raise server.max_active_sessions"
        ));
    }
    Ok(())
}

/// 派发前的容量校验。`adding` 是本批要新建的子智能体数量。
pub(crate) fn ensure_capacity(
    storage: &dyn StorageBackend,
    user_id: &str,
    parent_session_id: &str,
    limit: usize,
    adding: usize,
) -> Result<usize> {
    let active = active_child_sessions(storage, user_id, parent_session_id, None);
    check_capacity(limit, active, adding)?;
    Ok(active)
}

/// 默认并发上限，供不读模型配置的调用方（状态面板、测试）使用。
pub(crate) fn default_max_concurrent() -> usize {
    DEFAULT_SUBAGENT_MAX_CONCURRENT
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{LlmModelConfig, SubagentCapabilityConfig};
    use std::collections::HashMap;

    fn config_with(entries: &[(&str, Option<SubagentCapabilityConfig>)], default: &str) -> Config {
        let mut models = HashMap::new();
        for (key, capability) in entries {
            models.insert(
                (*key).to_string(),
                LlmModelConfig {
                    model: Some((*key).to_string()),
                    subagent: capability.clone(),
                    ..Default::default()
                },
            );
        }
        let mut config = Config::default();
        config.llm.default = default.to_string();
        config.llm.models = models;
        config
    }

    fn marked(
        enabled: bool,
        max_concurrent: usize,
        child: Option<&str>,
    ) -> SubagentCapabilityConfig {
        SubagentCapabilityConfig {
            enabled,
            max_concurrent,
            child_model: child.map(str::to_string),
        }
    }

    #[test]
    fn a_legacy_config_dispatches_to_the_fallback_chain_with_four_slots() {
        let config = config_with(&[("alpha", None)], "alpha");
        let plan = resolve_dispatch_plan(&config, Some("alpha"), None).expect("plan");
        assert_eq!(plan.model_name.as_deref(), Some("alpha"));
        assert_eq!(plan.model_source, SubagentModelSource::Fallback);
        assert_eq!(plan.max_concurrent, 4);
        assert!(!plan.current_model_is_default);
    }

    #[test]
    fn an_unmarked_child_uses_the_global_default_model_and_its_limit() {
        // 当前线程跑在 alpha 上，但 alpha 没有标记为默认子智能体：子智能体
        // 必须使用全局默认模型 beta，上限也取 beta 的能力块，而不是 alpha 的。
        let config = config_with(
            &[("alpha", None), ("beta", Some(marked(false, 9, None)))],
            "beta",
        );
        let plan = resolve_dispatch_plan(&config, Some("alpha"), None).expect("plan");
        assert_eq!(plan.model_name.as_deref(), Some("beta"));
        assert_eq!(plan.model_source, SubagentModelSource::Fallback);
        assert_eq!(plan.max_concurrent, 9);
        assert!(!plan.current_model_is_default);
    }

    #[test]
    fn an_unusable_global_default_falls_back_to_the_current_model() {
        let mut config = config_with(&[("alpha", None), ("embed", None)], "embed");
        config
            .llm
            .models
            .get_mut("embed")
            .expect("embed")
            .model_type = Some("embedding".to_string());
        let plan = resolve_dispatch_plan(&config, Some("alpha"), None).expect("plan");
        assert_eq!(plan.model_name.as_deref(), Some("alpha"));
        assert_eq!(plan.model_source, SubagentModelSource::Fallback);
    }

    #[test]
    fn the_marked_model_becomes_the_default_subagent_model() {
        let config = config_with(
            &[("alpha", None), ("beta", Some(marked(true, 6, None)))],
            "alpha",
        );
        // 线程跑在 alpha 上，标记在 beta：用 beta 自己的能力块（上限 6）。
        let plan = resolve_dispatch_plan(&config, Some("alpha"), None).expect("plan");
        assert_eq!(plan.model_name.as_deref(), Some("beta"));
        assert_eq!(plan.model_source, SubagentModelSource::SubagentDefault);
        assert_eq!(plan.max_concurrent, 6);
    }

    #[test]
    fn the_current_model_wins_over_another_marked_model() {
        let config = config_with(
            &[
                ("alpha", Some(marked(true, 2, None))),
                ("beta", Some(marked(true, 8, None))),
            ],
            "alpha",
        );
        let plan = resolve_dispatch_plan(&config, Some("beta"), None).expect("plan");
        assert_eq!(plan.model_name.as_deref(), Some("beta"));
        assert!(plan.current_model_is_default);
        assert_eq!(plan.max_concurrent, 8);
    }

    #[test]
    fn a_child_model_overrides_the_marked_model() {
        let config = config_with(
            &[
                ("alpha", Some(marked(true, 4, Some("beta")))),
                ("beta", None),
            ],
            "alpha",
        );
        let plan = resolve_dispatch_plan(&config, Some("alpha"), None).expect("plan");
        assert_eq!(plan.model_name.as_deref(), Some("beta"));
        // 上限仍由被标记的模型决定。
        assert_eq!(plan.max_concurrent, 4);
    }

    #[test]
    fn a_child_model_pointing_at_a_missing_model_falls_back_to_the_marked_model() {
        let config = config_with(&[("alpha", Some(marked(true, 4, Some("gone"))))], "alpha");
        let plan = resolve_dispatch_plan(&config, None, None).expect("plan");
        assert_eq!(plan.model_name.as_deref(), Some("alpha"));
    }

    #[test]
    fn a_requested_model_is_validated_and_owns_the_ceiling() {
        let config = config_with(
            &[
                ("alpha", Some(marked(true, 4, None))),
                ("beta", Some(marked(false, 7, None))),
            ],
            "alpha",
        );
        let plan = resolve_dispatch_plan(&config, Some("alpha"), Some("beta")).expect("plan");
        assert_eq!(plan.model_name.as_deref(), Some("beta"));
        assert_eq!(plan.model_source, SubagentModelSource::Requested);
        assert_eq!(plan.max_concurrent, 7);

        let error = resolve_dispatch_plan(&config, Some("alpha"), Some("missing"))
            .expect_err("unknown model must be rejected");
        assert!(error.to_string().contains("not a configured llm model"));
    }

    #[test]
    fn non_conversational_models_are_never_picked_as_subagents() {
        let mut config = config_with(
            &[("alpha", None), ("embed", Some(marked(true, 4, None)))],
            "alpha",
        );
        config
            .llm
            .models
            .get_mut("embed")
            .expect("embed")
            .model_type = Some("embedding".to_string());
        let plan = resolve_dispatch_plan(&config, Some("alpha"), None).expect("plan");
        // 被标记的是 embedding，不能跑子智能体：回落到全局默认对话模型。
        assert_eq!(plan.model_name.as_deref(), Some("alpha"));
        assert_eq!(plan.model_source, SubagentModelSource::Fallback);
    }

    fn run(session: &str, status: &str) -> SessionRunRecord {
        SessionRunRecord {
            run_id: format!("run_{session}_{status}"),
            session_id: session.to_string(),
            parent_session_id: Some("parent".to_string()),
            user_id: "user".to_string(),
            dispatch_id: None,
            run_kind: Some("subagent".to_string()),
            requested_by: None,
            agent_id: None,
            model_name: None,
            status: status.to_string(),
            queued_time: 0.0,
            started_time: 0.0,
            finished_time: 0.0,
            elapsed_s: 0.0,
            result: None,
            error: None,
            updated_time: 0.0,
            metadata: None,
        }
    }

    #[test]
    fn only_unsettled_runs_occupy_a_slot() {
        let runs = vec![
            run("child-a", "running"),
            run("child-a", "cancelled"),
            run("child-b", "queued"),
            run("child-c", "success"),
            run("child-d", "waiting"),
        ];
        assert_eq!(count_active_child_sessions(&runs, None), 3);
        // 对 child-a 再次发送时它自己不算占位。
        assert_eq!(count_active_child_sessions(&runs, Some("child-a")), 2);
    }

    #[test]
    fn global_session_slot_limits_reject_subagent_dispatch() {
        let single = check_global_slot_capacity(1, 0, 1)
            .expect_err("a single global slot would deadlock the parent");
        assert!(single.to_string().contains("server.max_active_sessions"));
        assert!(check_global_slot_capacity(2, 1, 1).is_ok());
        let full = check_global_slot_capacity(2, 2, 1)
            .expect_err("a full server must reject a child needing another slot");
        assert!(full.to_string().contains("active sessions are full"));
        let batch =
            check_global_slot_capacity(2, 1, 2).expect_err("a batch must reserve every child slot");
        assert!(batch.to_string().contains("2 slot(s) required"));
        assert!(check_global_slot_capacity(300, 0, 4).is_ok());
    }

    #[test]
    fn capacity_rejects_the_request_that_would_exceed_the_ceiling() {
        assert!(check_capacity(4, 3, 1).is_ok());
        let error = check_capacity(4, 3, 2).expect_err("batch must not exceed the ceiling");
        assert!(error.to_string().contains("limited to 4 concurrent runs"));
        // 上限被收敛为正数，0 也不等于“禁止”。
        assert!(check_capacity(0, 0, 1).is_ok());
    }

    #[test]
    fn the_plan_metadata_reports_the_decision() {
        let config = config_with(&[("alpha", Some(marked(true, 5, None)))], "alpha");
        let plan = resolve_dispatch_plan(&config, Some("alpha"), None).expect("plan");
        let metadata = plan.metadata();
        assert_eq!(metadata["subagent_model_name"], "alpha");
        assert_eq!(metadata["subagent_model_source"], "subagent_default");
        assert_eq!(metadata["subagent_max_concurrent"], 5);
        assert_eq!(metadata["subagent_current_model_is_default"], true);
    }
}
