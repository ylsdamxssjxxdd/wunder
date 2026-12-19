use super::*;
use crate::tools::build_freeform_tool;
use crate::tools::responses_actions::{self, ActionBinding};
use serde::{Deserialize, Serialize};

const MAX_FUNCTION_NAME_LEN: usize = 64;
const THREAD_AGENTS_MD_FILE_NAME: &str = "AGENTS.md";
const THREAD_AGENTS_MD_OVERRIDE_FILE_NAME: &str = "AGENTS.override.md";
const THREAD_AGENTS_MD_BLOCK_BEGIN: &str = "<!-- WUNDER_THREAD_AGENTS_MD_BEGIN -->";
const THREAD_AGENTS_MD_BLOCK_END: &str = "<!-- WUNDER_THREAD_AGENTS_MD_END -->";
const MAX_THREAD_AGENTS_MD_TOKENS: i64 = 3_000;
const THREAD_AGENTS_MD_TRUNCATED: &str = "\n\n...(AGENTS.md truncated)";
const PROJECT_ROOT_MARKER: &str = ".git";

/// Where thread instruction documents come from. Global user instructions live
/// in the Wunder home; project documents are discovered from the workspace
/// folder upward, never above the project root.
#[derive(Debug, Clone, Default)]
pub(crate) struct AgentsMdPolicy {
    pub include_project: bool,
    pub max_bytes: usize,
    pub global_dir: Option<PathBuf>,
}

impl AgentsMdPolicy {
    pub(crate) fn from_config(config: &Config) -> Self {
        Self {
            include_project: config.project_doc.enabled,
            max_bytes: config.project_doc.max_bytes.max(1),
            global_dir: std::env::var("WUNDER_HOME")
                .ok()
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
                .filter(|path| path.is_dir()),
        }
    }
}

pub(crate) fn build_prompt_tool_name_map(
    config: &Config,
    allowed_tool_names: &HashSet<String>,
) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for runtime_name in allowed_tool_names {
        map.entry(runtime_name.clone())
            .or_insert_with(|| runtime_name.clone());
    }
    for entry in crate::tools::build_mcp_tool_alias_entries(config) {
        if !allowed_tool_names.contains(&entry.runtime_name) {
            continue;
        }
        map.insert(entry.display_name.clone(), entry.runtime_name.clone());
        map.entry(entry.runtime_name.clone())
            .or_insert(entry.runtime_name);
    }
    map
}

/// Sorted function names of a rendered tools array. Used as the identity of a
/// tool set when deciding whether a frozen schema snapshot still applies; the
/// order is ignored so a catalog reshuffle alone cannot force a rebuild, while
/// any added or removed tool still opens a new (necessarily uncached) series.
pub(super) fn tool_function_names(tools: &[Value]) -> Vec<String> {
    let mut names: Vec<String> = tools
        .iter()
        .filter_map(|tool| {
            tool.get("function")
                .and_then(|function| function.get("name"))
                .and_then(Value::as_str)
                .or_else(|| tool.get("name").and_then(Value::as_str))
        })
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect();
    names.sort();
    names
}

#[derive(Clone)]
pub(crate) struct FunctionTooling {
    pub(crate) tools: Vec<Value>,
    pub(crate) name_map: HashMap<String, String>,
    pub(crate) display_map: HashMap<String, String>,
    pub(super) action_bindings: HashMap<String, ActionBinding>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct FrozenFunctionTooling {
    epoch: u64,
    tools: Vec<Value>,
    name_map: HashMap<String, String>,
    display_map: HashMap<String, String>,
    #[serde(default)]
    action_bindings: HashMap<String, ActionBinding>,
}

impl FrozenFunctionTooling {
    fn new(tooling: &FunctionTooling, epoch: u64) -> Self {
        Self {
            epoch,
            tools: tooling.tools.clone(),
            name_map: tooling.name_map.clone(),
            display_map: tooling.display_map.clone(),
            action_bindings: tooling.action_bindings.clone(),
        }
    }
}

fn same_tool_definitions(left: &[Value], right: &[Value]) -> bool {
    if tool_function_names(left) != tool_function_names(right) {
        return false;
    }
    let mut left = left.iter().collect::<Vec<_>>();
    let mut right = right.iter().collect::<Vec<_>>();
    let name = |tool: &&Value| {
        tool.get("function")
            .and_then(|function| function.get("name"))
            .and_then(Value::as_str)
            .or_else(|| tool.get("name").and_then(Value::as_str))
            .unwrap_or("")
            .to_string()
    };
    left.sort_by_key(&name);
    right.sort_by_key(&name);
    left.into_iter().zip(right).all(|(a, b)| a == b)
}

fn restore_tooling_snapshot(
    mut current: FunctionTooling,
    stored: Option<Value>,
) -> (FunctionTooling, Value, bool, bool) {
    let frozen = stored
        .as_ref()
        .and_then(|value| serde_json::from_value::<FrozenFunctionTooling>(value.clone()).ok());
    let legacy_tools = stored.as_ref().and_then(Value::as_array).cloned();
    let frozen_tools = frozen
        .as_ref()
        .map(|snapshot| snapshot.tools.clone())
        .or(legacy_tools);
    let previous_epoch = frozen.as_ref().map_or(0, |snapshot| snapshot.epoch);
    if let Some(tools) = frozen_tools.filter(|tools| {
        same_tool_definitions(tools, &current.tools)
            && frozen.as_ref().is_none_or(|snapshot| {
                snapshot.name_map == current.name_map
                    && snapshot.display_map == current.display_map
                    && snapshot.action_bindings == current.action_bindings
            })
    }) {
        current.tools = tools;
        if let Some(snapshot) = frozen.as_ref() {
            current.name_map = snapshot.name_map.clone();
            current.display_map = snapshot.display_map.clone();
        }
        let save = frozen.is_none();
        let snapshot = FrozenFunctionTooling::new(&current, previous_epoch.max(1));
        let value = serde_json::to_value(snapshot).unwrap_or(Value::Null);
        return (current, value, save, false);
    }
    let snapshot = FrozenFunctionTooling::new(&current, previous_epoch.saturating_add(1).max(1));
    let value = serde_json::to_value(snapshot).unwrap_or(Value::Null);
    (current, value, true, true)
}

impl Orchestrator {
    pub(super) fn resolve_allowed_tool_names(
        &self,
        config: &Config,
        requested: &[String],
        skills: &SkillRegistry,
        user_tool_bindings: Option<&UserToolBindings>,
    ) -> HashSet<String> {
        let is_default = requested.is_empty();
        let allowed = if is_default {
            collect_available_tool_names(config, skills, user_tool_bindings)
        } else {
            self.prompt_composer.resolve_allowed_tool_names(
                config,
                skills,
                requested,
                user_tool_bindings,
            )
        };
        // Goal tools are runtime-level capabilities, not per-agent tools:
        // keep it available even when a session or agent card
        // restricts its tool list, otherwise an armed goal could never
        // report completion.
        let mut allowed = allowed;
        if is_default {
            crate::tools::read_audio_tool::remove_from(&mut allowed);
        }
        for name in crate::services::goal::goal_tool_specs() {
            allowed.insert(name.name);
        }
        allowed
    }

    pub(super) fn filter_tools_for_model_capability(
        &self,
        allowed_tool_names: HashSet<String>,
        model: Option<&LlmModelConfig>,
    ) -> HashSet<String> {
        filter_tool_names_by_model_capability(allowed_tool_names, model)
    }

    pub(super) fn apply_preview_skill_tool_policy(
        &self,
        mut allowed_tool_names: HashSet<String>,
        preview_skill: bool,
    ) -> HashSet<String> {
        if preview_skill {
            for name in ["skill_call", "skill_get", "技能调用"] {
                allowed_tool_names.remove(name);
                allowed_tool_names.remove(&resolve_tool_name(name));
            }
        }
        allowed_tool_names
    }

    pub(crate) fn build_function_tooling(
        &self,
        config: &Config,
        skills: &SkillRegistry,
        allowed_tool_names: &HashSet<String>,
        user_tool_bindings: Option<&UserToolBindings>,
        tool_call_mode: ToolCallMode,
        workspace_id: &str,
        model: Option<&LlmModelConfig>,
    ) -> Option<FunctionTooling> {
        if allowed_tool_names.is_empty() {
            return None;
        }
        let responses_api = model.is_some_and(|model| {
            matches!(
                crate::llm::resolve_openai_api_mode(model),
                crate::llm::OpenAiApiMode::Responses
            )
        });
        let split_actions = super::execute_support::uses_native_tool_api(tool_call_mode)
            && model.is_some_and(crate::llm::uses_openai_action_tools);
        // Function-call and text protocols share the compact catalog surface.
        // Execution continues to validate against the full backend schemas.
        let specs = collect_prompt_tool_specs_with_language(
            config,
            skills,
            allowed_tool_names,
            user_tool_bindings,
            "en-US",
        );
        // 本地形态（CLI/桌面版）下把云端 /workspaces 公共路径语义重写为本地绝对路径，
        // 与系统提示词里的工具规格保持一致，避免模型在 function_call 模式下
        // 只看到服务端路径约定。
        let specs = if crate::services::prompting::is_local_runtime_mode(&config.server.mode) {
            crate::services::prompting::localize_tool_specs_for_local_runtime(
                specs,
                &self.workspace,
                workspace_id,
            )
        } else {
            specs
        };
        if specs.is_empty() {
            return None;
        }
        let mut canonical_aliases: HashMap<String, Vec<String>> = HashMap::new();
        for (alias, canonical) in builtin_aliases() {
            canonical_aliases.entry(canonical).or_default().push(alias);
        }
        for aliases in canonical_aliases.values_mut() {
            aliases.sort();
        }

        let mut used_names = HashSet::new();
        let mut tools = Vec::new();
        let mut name_map = build_prompt_tool_name_map(config, allowed_tool_names);
        let mut display_map = HashMap::new();
        let mut action_bindings = HashMap::new();
        let mut has_text_edit_spec = false;
        let text_edit_canonical = resolve_tool_name("文本编辑");
        // Replace the generic {user_id} placeholder in builtin tool descriptions
        // with the actual scoped workspace id so the model produces correct paths.
        let ws_placeholder = "/workspaces/{user_id}/";
        let ws_actual = format!("/workspaces/{workspace_id}/");
        for full_spec in specs {
            // Function-call tools are billed as input tokens on every turn,
            // just like the XML tool block. Use the reduced model-facing
            // surface; execution keeps validating the authoritative schema.
            let spec = crate::tools::prompt_tool_spec(&full_spec);
            let runtime_name = name_map
                .get(&spec.name)
                .cloned()
                .unwrap_or_else(|| spec.name.clone());
            let function_name = build_model_function_name(
                &spec.name,
                &runtime_name,
                &canonical_aliases,
                &mut used_names,
            );
            if resolve_tool_name(&spec.name) == text_edit_canonical {
                has_text_edit_spec = true;
            }
            if split_actions {
                if let Some(functions) =
                    responses_actions::project(&spec, &full_spec, &resolve_tool_name(&runtime_name))
                {
                    used_names.remove(&function_name);
                    for function in functions {
                        let name = ensure_unique_function_name(
                            &function.name,
                            &runtime_name,
                            &mut used_names,
                        );
                        name_map.insert(name.clone(), runtime_name.clone());
                        display_map.insert(name.clone(), spec.name.clone());
                        action_bindings.insert(name.clone(), function.binding);
                        tools.push(json!({"type":"function", "function":{
                            "name":name, "description":function.description,
                            "parameters":function.parameters,
                        }}));
                    }
                    continue;
                }
            }
            name_map.insert(function_name.clone(), runtime_name.clone());
            let display_name = if function_name == spec.name {
                spec.title
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .unwrap_or(spec.name.as_str())
                    .to_string()
            } else {
                spec.name.clone()
            };
            display_map.insert(function_name.clone(), display_name);
            // Resolve workspace placeholders in description.
            let description = if spec.description.contains(ws_placeholder) {
                spec.description.replace(ws_placeholder, &ws_actual)
            } else {
                spec.description
            };
            // 语法工具（custom + grammar）只有 Responses API 认识；ChatCompletions
            // 里把它降级成带 `input` 字段的普通函数，缺了这一步 chat 端点上的
            // freeform 会把一个没有参数的工具发出去，模型根本调不动。
            if tool_call_mode == ToolCallMode::FreeformCall {
                if let Some(tool) =
                    build_freeform_tool(&spec.name, &description, &function_name, responses_api)
                {
                    tools.push(tool);
                    continue;
                }
            }
            let parameters =
                crate::core::json_schema::normalize_tool_input_schema(Some(&spec.input_schema));
            tools.push(json!({
                "type": "function",
                "function": {
                    "name": function_name,
                    "description": description,
                    "parameters": parameters,
                }
            }));
        }
        // freeform 模式下，合并编辑器通常以 `edit` 暴露并保留完整 JSON schema。
        // 再额外挂一个专用的 `apply_patch` 语法工具（复用同一个运行时 handler），
        // 这样模型既能做结构化编辑，也能按 codex 的方式用补丁正文。
        if tool_call_mode == ToolCallMode::FreeformCall
            && has_text_edit_spec
            && !used_names.contains("apply_patch")
        {
            let text_edit_enabled = allowed_tool_names.contains(&text_edit_canonical)
                || allowed_tool_names.contains("文本编辑")
                || allowed_tool_names
                    .iter()
                    .any(|name| resolve_tool_name(name) == text_edit_canonical);
            if text_edit_enabled {
                if let Some(tool) = build_freeform_tool(
                    "apply_patch",
                    "Edit workspace files with a patch from `*** Begin Patch` to `*** End Patch`. Use `*** Add File`, `*** Update File`, or `*** Delete File` headers. Use `edit` for a single explicit replacement.",
                    "apply_patch",
                    responses_api,
                ) {
                    tools.push(tool);
                    used_names.insert("apply_patch".to_string());
                    name_map.insert("apply_patch".to_string(), text_edit_canonical.clone());
                    display_map.insert("apply_patch".to_string(), "文本编辑".to_string());
                }
            }
        }
        // `collect_prompt_tool_specs_with_language` sorts canonical runtime IDs;
        // preserve that order so equivalent permission sets keep a stable API
        // prefix and provider prompt-cache key.
        Some(FunctionTooling {
            tools,
            name_map,
            display_map,
            action_bindings,
        })
    }

    /// 复用线程的工具面快照。仅目录顺序变化不改变实际请求；描述、参数、
    /// 权限或执行映射变化时递增 schema epoch 并启用新定义，避免模型继续按
    /// 过期 schema 调用当前工具。
    pub(crate) fn restore_frozen_tooling(
        &self,
        user_id: &str,
        session_id: &str,
        tooling: Option<FunctionTooling>,
    ) -> Option<FunctionTooling> {
        let tooling = tooling?;
        if tool_function_names(&tooling.tools).is_empty() {
            return Some(tooling);
        }
        let stored = self.workspace.load_session_tool_schema(user_id, session_id);
        let (tooling, snapshot, save, new_epoch) = restore_tooling_snapshot(tooling, stored);
        if save {
            self.workspace
                .save_session_tool_schema(user_id, session_id, &snapshot);
        }
        if new_epoch {
            tracing::info!(
                session_id,
                schema_epoch = snapshot["epoch"].as_u64().unwrap_or(0),
                "tool schema changed; started a new provider prompt-cache epoch"
            );
        }
        Some(tooling)
    }

    /// Tool definitions frozen for this thread, if it has ever sent any.
    ///
    /// Control turns such as `/compact` do not build a tooling surface of their
    /// own, but their auxiliary request has to replay the same definitions as
    /// the live request: dropping them diverges from the provider's cached
    /// prefix and bills the whole history, and it also hides the real request
    /// envelope from the compaction budget.
    pub(super) fn frozen_session_tool_payload(
        &self,
        user_id: &str,
        session_id: &str,
    ) -> Option<Vec<Value>> {
        let stored = self
            .workspace
            .load_session_tool_schema(user_id, session_id)?;
        let tools = match stored {
            // Older threads stored the bare definition array.
            Value::Array(tools) => tools,
            value => {
                serde_json::from_value::<FrozenFunctionTooling>(value)
                    .ok()?
                    .tools
            }
        };
        (!tools.is_empty()).then_some(tools)
    }

    /// Frozen system prompt for an existing thread, or `None` when the thread
    /// has no canonical metadata yet. Debug exports use this to make a
    /// downloaded log self-contained without widening `thread_store` access.
    pub async fn frozen_thread_system_prompt(&self, session_id: &str) -> Option<String> {
        crate::services::thread_log::frozen_system_prompt(&self.thread_store, session_id).await
    }

    /// Freeze the prompt for an admitted control turn that has no model
    /// execution. It shares the same prompt finalization path as an ordinary
    /// request, so the admitted body can be materialized in canonical history.
    pub(crate) async fn freeze_session_for_request(
        &self,
        request: &crate::schemas::WunderRequest,
        user_round: i64,
    ) -> Result<String> {
        let user_id = request.user_id.trim();
        let session_id = request
            .session_id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| anyhow!("control request has no session"))?;
        let workspace_id = self.resolve_workspace_id(
            user_id,
            request.agent_id.as_deref(),
            request.workspace_container_id,
            request.workspace_id.as_deref(),
        );
        let config = self.resolve_config(request.config_overrides.as_ref()).await;
        // Control-only commands must remain durable even when no provider is
        // configured yet. Model dispatch still validates its provider later.
        let llm_config = self
            .resolve_llm_config(&config, request.model_name.as_deref())
            .map(|(_, config)| config)
            .unwrap_or_default();
        let skills = if request.config_overrides.is_some() {
            Arc::new(RwLock::new(load_skills(&config, true, true, true)))
        } else {
            self.skills.clone()
        };
        let skills_snapshot = skills.read().await.clone();
        let bindings = self
            .user_tool_manager
            .build_bindings(&config, &skills_snapshot, user_id);
        let allowed = self.resolve_allowed_tool_names(
            &config,
            &request.tool_names,
            &skills_snapshot,
            Some(&bindings),
        );
        let (profile, binding) = self
            .resolve_frozen_session_tool_profile(
                user_id,
                session_id,
                &config,
                request.config_overrides.as_ref(),
            )
            .await;
        let allowed = crate::tools::filter_tool_names_by_profile(allowed, profile);
        let allowed = match binding.as_ref() {
            Some(binding) if !binding.tool_ids.is_empty() => {
                crate::tools::filter_tool_names_by_frozen_ids(allowed, &binding.tool_ids)
            }
            _ => allowed,
        };
        if binding
            .as_ref()
            .map(|binding| binding.tool_ids.is_empty())
            .unwrap_or(true)
        {
            let specs = collect_prompt_tool_specs_with_language(
                &config,
                &skills_snapshot,
                &allowed,
                Some(&bindings),
                "en-US",
            );
            let specs = crate::tools::tool_specs_with_runtime_names(&config, specs);
            let snapshot = crate::tools::tool_profile_snapshot_for_profile(&specs, profile);
            self.workspace.save_session_frozen_tool_profile(
                user_id,
                session_id,
                &crate::tools::tool_profile_binding(&snapshot),
            );
        }
        // Freeze before per-turn projections: `model_name` may be absent on
        // control turns, and capability/preview policy is not a durable
        // property of the thread. Freezing it here would let one control turn
        // permanently remove an authorized tool such as the image reader.
        let allowed = self.apply_preview_skill_tool_policy(allowed, request.preview_skill);
        let allowed = self.filter_tools_for_model_capability(allowed, Some(&llm_config));
        let mode = self
            .resolve_frozen_session_tool_call_mode(user_id, session_id, &llm_config)
            .await?;
        let round_id = user_round.max(1).to_string();
        self.resolve_session_prompt(
            &config,
            request.config_overrides.as_ref(),
            &allowed,
            mode,
            &skills_snapshot,
            Some(&bindings),
            user_id,
            &workspace_id,
            session_id,
            request.language.as_deref(),
            request.agent_id.as_deref(),
            request.is_admin,
            request.agent_prompt.as_deref(),
            request.preview_skill,
            Some(request.question.as_str()),
            Some(round_id.as_str()),
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn build_system_prompt_with_allowed(
        &self,
        config: &Config,
        config_overrides: Option<&Value>,
        allowed_tool_names: &HashSet<String>,
        tool_call_mode: ToolCallMode,
        dive_mode: bool,
        skills: &SkillRegistry,
        user_tool_bindings: Option<&UserToolBindings>,
        user_id: &str,
        workspace_id: &str,
        agent_id: Option<&str>,
        agent_prompt: Option<&str>,
        preview_skill: bool,
    ) -> String {
        let workdir = self
            .workspace
            .ensure_user_root(workspace_id)
            .unwrap_or_else(|_| self.workspace.root().to_path_buf());
        let config_version = self.config_store.version();
        self.prompt_composer
            .build_system_prompt_cached(
                config,
                config_version,
                &self.workspace,
                workspace_id,
                user_id,
                agent_id,
                &workdir,
                config_overrides,
                allowed_tool_names,
                tool_call_mode,
                dive_mode,
                skills,
                user_tool_bindings,
                agent_prompt,
                preview_skill,
            )
            .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn resolve_session_prompt(
        &self,
        config: &Config,
        config_overrides: Option<&Value>,
        allowed_tool_names: &HashSet<String>,
        tool_call_mode: ToolCallMode,
        skills: &SkillRegistry,
        user_tool_bindings: Option<&UserToolBindings>,
        user_id: &str,
        workspace_id: &str,
        session_id: &str,
        _language: Option<&str>,
        agent_id: Option<&str>,
        _is_admin: bool,
        agent_prompt: Option<&str>,
        preview_skill: bool,
        _query_text: Option<&str>,
        round_id: Option<&str>,
    ) -> Result<String> {
        use wunder_core::thread_store::{ThreadId, ThreadStoreError};
        let thread_id = ThreadId::new(session_id)?;
        let stored: Option<String> = match self.thread_store.session_meta(&thread_id).await {
            Ok(meta) => return Ok(meta.initial_system_prompt),
            Err(ThreadStoreError::NotFound { .. }) => None,
            Err(error) => return Err(error.into()),
        };
        let dive_mode = crate::services::dive::is_dive_request(config_overrides)
            || self.workspace.load_session_dive_mode(user_id, session_id);
        let resolved_agent_id = agent_id
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
            .or_else(|| {
                self.storage
                    .get_chat_session(user_id, session_id)
                    .ok()
                    .flatten()
                    .and_then(|record| record.agent_id)
                    .map(|value| value.trim().to_string())
                    .filter(|value| !value.is_empty())
            });
        let workdir = self
            .workspace
            .ensure_user_root(workspace_id)
            .unwrap_or_else(|_| self.workspace.root().to_path_buf());
        // Snapshot AGENTS.md only when the thread prompt is first finalized so
        // later file edits do not mutate the prompt already cached for this thread.
        // Dive runs on its standalone prompt and must not inherit project instructions.
        let agents_md_policy = AgentsMdPolicy::from_config(config);
        let effective_agent_prompt = if dive_mode {
            None
        } else {
            merge_agent_prompt_with_thread_agents_snapshot(
                agent_prompt,
                stored.as_deref(),
                &workdir,
                true,
                &agents_md_policy,
            )
        };
        let base_prompt = self
            .build_system_prompt_with_allowed(
                config,
                config_overrides,
                allowed_tool_names,
                tool_call_mode,
                dive_mode,
                skills,
                user_tool_bindings,
                user_id,
                workspace_id,
                resolved_agent_id.as_deref(),
                effective_agent_prompt.as_deref(),
                preview_skill,
            )
            .await;
        // Freeze the initial memory snapshot together with the session prompt so
        // later turns reuse the same system prompt verbatim within the thread.
        // The goal-tool policy is static text and freezes with it.
        let session_prompt = if dive_mode {
            // Dive 不需要长期记忆与 goal 指引，保持独立与短前缀。
            base_prompt
        } else {
            let mut prompt = self
                .append_memory_prompt(
                    user_id,
                    resolved_agent_id.as_deref(),
                    base_prompt,
                    Some(session_id),
                    round_id,
                    None,
                )
                .await;
            let guidance = crate::services::goal::prompt::render_goal_guidance();
            if !prompt.contains("<goal-policy>") {
                if !prompt.trim().is_empty() {
                    prompt.push_str("\n\n");
                }
                prompt.push_str("<goal-policy>\n");
                prompt.push_str(&guidance);
                prompt.push_str("\n</goal-policy>");
            }
            prompt
        };
        self.committer
            .freeze_session(user_id, session_id, &session_prompt, workspace_id)
            .await
    }
}

pub(crate) fn merge_agent_prompt_with_thread_agents_snapshot(
    base_agent_prompt: Option<&str>,
    stored_session_prompt: Option<&str>,
    workspace_root: &Path,
    allow_initial_read: bool,
    policy: &AgentsMdPolicy,
) -> Option<String> {
    let base_prompt = base_agent_prompt
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let agents_snapshot = stored_session_prompt
        .and_then(extract_thread_agents_md_snapshot)
        .or_else(|| {
            if allow_initial_read {
                load_thread_agents_md_snapshot(workspace_root, policy)
            } else {
                None
            }
        });
    match (base_prompt, agents_snapshot) {
        (None, None) => None,
        (Some(prompt), None) => Some(prompt),
        (None, Some(snapshot)) => Some(snapshot),
        (Some(prompt), Some(snapshot)) => Some(format!("{prompt}\n\n{snapshot}")),
    }
}

fn extract_thread_agents_md_snapshot(prompt: &str) -> Option<String> {
    let start = prompt.find(THREAD_AGENTS_MD_BLOCK_BEGIN)?;
    let end_marker_start = prompt[start..].find(THREAD_AGENTS_MD_BLOCK_END)? + start;
    let end = end_marker_start + THREAD_AGENTS_MD_BLOCK_END.len();
    let block = prompt[start..end].trim();
    if block.is_empty() {
        None
    } else {
        Some(block.to_string())
    }
}

fn load_thread_agents_md_snapshot(
    workspace_root: &Path,
    policy: &AgentsMdPolicy,
) -> Option<String> {
    let mut documents: Vec<(String, String)> = Vec::new();
    if let Some(global_dir) = policy.global_dir.as_deref() {
        if let Some((path, text)) = read_agents_document(global_dir) {
            documents.push((format!("user instructions ({})", path.display()), text));
        }
    }
    if policy.include_project {
        for dir in project_document_dirs(workspace_root) {
            if let Some((path, text)) = read_agents_document(&dir) {
                documents.push((path.display().to_string(), text));
            }
        }
    }
    format_thread_agents_md_snapshot(&documents, policy.max_bytes)
}

/// Read the instruction document of one directory. `AGENTS.override.md` wins
/// over `AGENTS.md`, matching the reference implementation's precedence.
fn read_agents_document(dir: &Path) -> Option<(PathBuf, String)> {
    for name in [
        THREAD_AGENTS_MD_OVERRIDE_FILE_NAME,
        THREAD_AGENTS_MD_FILE_NAME,
    ] {
        let path = dir.join(name);
        if !path.is_file() {
            continue;
        }
        match std::fs::read_to_string(&path) {
            Ok(content) if !content.trim().is_empty() => return Some((path, content)),
            Ok(_) => continue,
            Err(err) => {
                warn!(
                    "failed to read {} for thread prompt snapshot: {err}",
                    path.display()
                );
                continue;
            }
        }
    }
    None
}

/// Directories whose documents apply to a thread, ordered from the project
/// root down to the workspace folder. Files above the project root belong to
/// another project and are never adopted.
fn project_document_dirs(workspace_root: &Path) -> Vec<PathBuf> {
    let mut chain = vec![workspace_root.to_path_buf()];
    let mut root = None;
    if workspace_root.join(PROJECT_ROOT_MARKER).exists() {
        root = Some(workspace_root.to_path_buf());
    } else {
        for ancestor in workspace_root.ancestors().skip(1) {
            if ancestor.as_os_str().is_empty() {
                break;
            }
            if ancestor.join(PROJECT_ROOT_MARKER).exists() {
                chain.push(ancestor.to_path_buf());
                root = Some(ancestor.to_path_buf());
                break;
            }
            chain.push(ancestor.to_path_buf());
        }
    }
    let Some(root) = root else {
        // No project marker: the workspace folder is the whole scope.
        return vec![workspace_root.to_path_buf()];
    };
    chain.retain(|dir| dir.starts_with(&root));
    chain.reverse();
    chain
}

fn format_thread_agents_md_snapshot(
    documents: &[(String, String)],
    max_bytes: usize,
) -> Option<String> {
    let mut budget = max_bytes.max(1);
    let mut body = String::new();
    for (label, content) in documents {
        let trimmed = content.trim();
        if trimmed.is_empty() {
            continue;
        }
        let section = format!("## {label}\n\n{trimmed}\n");
        if section.len() > budget {
            let clipped = take_bytes_at_char_boundary(&section, budget);
            body.push_str(clipped.trim_end());
            body.push_str(THREAD_AGENTS_MD_TRUNCATED);
            break;
        }
        budget -= section.len();
        body.push_str(&section);
    }
    let body = body.trim();
    if body.is_empty() {
        return None;
    }
    // The byte budget bounds what is read from disk; the token cap bounds what
    // the model sees. Either one that clips appends the truncation marker.
    let snapshot = trim_text_to_tokens(
        body,
        MAX_THREAD_AGENTS_MD_TOKENS,
        THREAD_AGENTS_MD_TRUNCATED,
    );
    Some(format!(
        "{THREAD_AGENTS_MD_BLOCK_BEGIN}\nWorkspace instructions snapshot loaded from AGENTS.md (and the user's global instructions) when this thread received its first user message. Keep following this snapshot for the lifetime of the thread.\n\n{snapshot}\n{THREAD_AGENTS_MD_BLOCK_END}"
    ))
}

fn take_bytes_at_char_boundary(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

fn select_preferred_tool_name(
    name: &str,
    canonical_aliases: &HashMap<String, Vec<String>>,
) -> String {
    if is_valid_function_name(name) {
        return name.to_string();
    }
    let canonical = resolve_tool_name(name);
    if let Some(aliases) = canonical_aliases.get(&canonical) {
        if let Some(alias) = aliases.iter().find(|alias| is_valid_function_name(alias)) {
            return alias.to_string();
        }
    }
    name.to_string()
}

fn build_model_function_name(
    spec_name: &str,
    runtime_name: &str,
    canonical_aliases: &HashMap<String, Vec<String>>,
    used: &mut HashSet<String>,
) -> String {
    let runtime_name = runtime_name.trim();
    let preferred = if should_use_runtime_name_for_model(runtime_name) {
        runtime_name.to_string()
    } else {
        select_preferred_tool_name(spec_name, canonical_aliases)
    };
    let sanitized = sanitize_function_name(&preferred);
    let original = if runtime_name.is_empty() {
        spec_name
    } else {
        runtime_name
    };
    ensure_unique_function_name(&sanitized, original, used)
}

fn should_use_runtime_name_for_model(runtime_name: &str) -> bool {
    runtime_name.contains('@')
}

fn is_valid_function_name(name: &str) -> bool {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return false;
    }
    trimmed
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
}

fn sanitize_function_name(name: &str) -> String {
    sanitize_function_name_inner(name)
}

fn sanitize_function_name_inner(name: &str) -> String {
    let mut output = String::new();
    let mut last_underscore = false;
    for ch in name.chars() {
        let mapped = if ch.is_ascii_alphanumeric() {
            ch.to_ascii_lowercase()
        } else if ch == '_' || ch == '-' {
            ch
        } else {
            '_'
        };
        if mapped == '_' {
            if last_underscore {
                continue;
            }
            last_underscore = true;
        } else {
            last_underscore = false;
        }
        output.push(mapped);
    }
    let trimmed = output.trim_matches('_').to_string();
    if trimmed.is_empty() {
        String::new()
    } else if trimmed
        .chars()
        .next()
        .map(|ch| ch.is_ascii_digit())
        .unwrap_or(false)
    {
        format!("tool_{trimmed}")
    } else {
        trimmed
    }
}

fn ensure_unique_function_name(base: &str, original: &str, used: &mut HashSet<String>) -> String {
    let mut candidate = truncate_function_name(base, MAX_FUNCTION_NAME_LEN);
    if candidate.is_empty() {
        candidate = format!("tool_{}", short_hash(original));
    }
    if used.insert(candidate.clone()) {
        return candidate;
    }
    let suffix = short_hash(original);
    candidate = format_with_suffix(base, &suffix);
    if used.insert(candidate.clone()) {
        return candidate;
    }
    let mut index = 2;
    loop {
        let extra = format!("{suffix}_{index}");
        candidate = format_with_suffix(base, &extra);
        if used.insert(candidate.clone()) {
            return candidate;
        }
        index += 1;
    }
}

fn truncate_function_name(name: &str, max_len: usize) -> String {
    if max_len == 0 {
        return String::new();
    }
    if name.len() <= max_len {
        return name.to_string();
    }
    name[..max_len].trim_matches('_').to_string()
}

fn format_with_suffix(base: &str, suffix: &str) -> String {
    let max_base = MAX_FUNCTION_NAME_LEN.saturating_sub(suffix.len().saturating_add(1));
    let mut trimmed = truncate_function_name(base, max_base);
    if trimmed.is_empty() {
        trimmed = "tool".to_string();
    }
    format!("{trimmed}_{suffix}")
}

fn short_hash(value: &str) -> String {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    value.hash(&mut hasher);
    let hash = format!("{:x}", hasher.finish());
    hash.chars().take(6).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Config, McpServerConfig, McpToolSpec};

    fn create_temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("wunder-thread-agents-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Project documents on, no global home, default budget.
    fn project_policy() -> AgentsMdPolicy {
        AgentsMdPolicy {
            include_project: true,
            max_bytes: 32 * 1024,
            global_dir: None,
        }
    }

    #[test]
    fn thread_agents_snapshot_round_trips_from_prompt() {
        let snapshot = format_thread_agents_md_snapshot(
            &[("AGENTS.md".into(), "# AGENTS\n- keep tests green".into())],
            32 * 1024,
        )
        .unwrap();
        let prompt = format!("base prompt\n\n{snapshot}\n\nmore");
        assert_eq!(extract_thread_agents_md_snapshot(&prompt), Some(snapshot));
    }

    #[test]
    fn merge_agent_prompt_prefers_stored_thread_snapshot() {
        let dir = create_temp_dir();
        std::fs::write(dir.join("AGENTS.md"), "new rules").unwrap();
        let stored_snapshot = format_thread_agents_md_snapshot(
            &[("AGENTS.md".into(), "old rules".into())],
            32 * 1024,
        )
        .unwrap();
        let stored_prompt = format!("system\n\n{stored_snapshot}");

        let merged = merge_agent_prompt_with_thread_agents_snapshot(
            Some("agent prompt"),
            Some(&stored_prompt),
            &dir,
            true,
            &project_policy(),
        )
        .unwrap();

        assert!(merged.contains("agent prompt"));
        assert!(merged.contains("old rules"));
        assert!(!merged.contains("new rules"));

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn merge_agent_prompt_reads_workspace_agents_only_when_allowed() {
        let dir = create_temp_dir();
        std::fs::write(dir.join("AGENTS.md"), "workspace rules").unwrap();

        let initial = merge_agent_prompt_with_thread_agents_snapshot(
            None,
            None,
            &dir,
            true,
            &project_policy(),
        )
        .unwrap();
        assert!(initial.contains("workspace rules"));

        let skipped = merge_agent_prompt_with_thread_agents_snapshot(
            None,
            None,
            &dir,
            false,
            &project_policy(),
        );
        assert!(skipped.is_none());

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn project_documents_are_collected_from_the_project_root_down_to_the_workspace() {
        let project = create_temp_dir();
        std::fs::create_dir_all(project.join(".git")).unwrap();
        std::fs::write(project.join("AGENTS.md"), "root rules").unwrap();
        let nested = project.join("crates").join("app");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(nested.join("AGENTS.md"), "package rules").unwrap();

        let snapshot = load_thread_agents_md_snapshot(&nested, &project_policy()).unwrap();

        let root_at = snapshot.find("root rules").expect("root doc present");
        let nested_at = snapshot.find("package rules").expect("package doc present");
        assert!(
            root_at < nested_at,
            "documents must be ordered project root first: {snapshot}"
        );
        let _ = std::fs::remove_dir_all(project);
    }

    #[test]
    fn documents_above_the_project_root_are_never_adopted() {
        let outer = create_temp_dir();
        std::fs::write(outer.join("AGENTS.md"), "unrelated project rules").unwrap();
        let project = outer.join("real-project");
        std::fs::create_dir_all(project.join(".git")).unwrap();
        let nested = project.join("src");
        std::fs::create_dir_all(&nested).unwrap();

        let snapshot = load_thread_agents_md_snapshot(&nested, &project_policy());

        assert!(
            snapshot.is_none(),
            "a parent project's document must not leak in: {snapshot:?}"
        );
        let _ = std::fs::remove_dir_all(outer);
    }

    #[test]
    fn override_document_wins_over_the_plain_one() {
        let dir = create_temp_dir();
        std::fs::write(dir.join("AGENTS.md"), "plain rules").unwrap();
        std::fs::write(dir.join("AGENTS.override.md"), "override rules").unwrap();

        let snapshot = load_thread_agents_md_snapshot(&dir, &project_policy()).unwrap();

        assert!(snapshot.contains("override rules"));
        assert!(!snapshot.contains("plain rules"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn global_instructions_are_kept_when_project_documents_are_disabled() {
        let home = create_temp_dir();
        std::fs::write(home.join("AGENTS.md"), "global rules").unwrap();
        let workspace = create_temp_dir();
        std::fs::write(workspace.join("AGENTS.md"), "project rules").unwrap();

        let policy = AgentsMdPolicy {
            include_project: false,
            max_bytes: 32 * 1024,
            global_dir: Some(home.clone()),
        };
        let snapshot = load_thread_agents_md_snapshot(&workspace, &policy).unwrap();

        assert!(snapshot.contains("global rules"));
        assert!(
            !snapshot.contains("project rules"),
            "project documents stay out when disabled: {snapshot}"
        );
        let _ = std::fs::remove_dir_all(home);
        let _ = std::fs::remove_dir_all(workspace);
    }

    #[test]
    fn the_byte_budget_truncates_and_marks_the_document() {
        let dir = create_temp_dir();
        let long = "x".repeat(4096);
        std::fs::write(dir.join("AGENTS.md"), &long).unwrap();

        let policy = AgentsMdPolicy {
            include_project: true,
            max_bytes: 512,
            global_dir: None,
        };
        let snapshot = load_thread_agents_md_snapshot(&dir, &policy).unwrap();

        assert!(snapshot.contains(THREAD_AGENTS_MD_TRUNCATED.trim()));
        assert!(
            snapshot.len() < long.len(),
            "the budget must bound the snapshot length"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn model_function_name_uses_readable_runtime_name_for_mcp_tools() {
        let canonical_aliases = HashMap::new();
        let mut used = HashSet::new();
        let function_name = build_model_function_name(
            "MCP Query (Sample)",
            "extra_mcp@db_query_sample_table",
            &canonical_aliases,
            &mut used,
        );

        assert_eq!(function_name, "extra_mcp_db_query_sample_table");
        assert!(!function_name.starts_with("tool_"));
    }

    #[test]
    fn model_function_name_map_routes_mcp_runtime_name_to_runtime() {
        let mut config = Config::default();
        config.mcp.servers = vec![McpServerConfig {
            name: "extra_mcp".to_string(),
            endpoint: "http://127.0.0.1:9010/mcp".to_string(),
            enabled: true,
            tool_specs: vec![McpToolSpec {
                name: "db_query_sample_table".to_string(),
                title: Some("Sample Query".to_string()),
                description: String::new(),
                input_schema: serde_yaml::Value::Mapping(Default::default()),
            }],
            ..Default::default()
        }];
        let allowed = HashSet::from(["extra_mcp@db_query_sample_table".to_string()]);
        let mut name_map = build_prompt_tool_name_map(&config, &allowed);
        let runtime_name = name_map
            .get("Sample Query")
            .cloned()
            .expect("display alias maps to runtime name");
        let mut used = HashSet::new();
        let function_name =
            build_model_function_name("Sample Query", &runtime_name, &HashMap::new(), &mut used);
        name_map.insert(function_name.clone(), runtime_name);

        assert_eq!(function_name, "extra_mcp_db_query_sample_table");
        assert_eq!(
            name_map
                .get("extra_mcp_db_query_sample_table")
                .map(String::as_str),
            Some("extra_mcp@db_query_sample_table")
        );
        assert_eq!(
            name_map
                .get("extra_mcp@db_query_sample_table")
                .map(String::as_str),
            Some("extra_mcp@db_query_sample_table")
        );
    }

    #[test]
    fn model_function_name_preserves_mcp_runtime_separator() {
        let mut config = Config::default();
        config.mcp.servers = vec![McpServerConfig {
            name: "server-alpha".to_string(),
            endpoint: "http://127.0.0.1:9010/mcp".to_string(),
            enabled: true,
            tool_specs: vec![McpToolSpec {
                name: "tool_alpha".to_string(),
                title: None,
                description: String::new(),
                input_schema: serde_yaml::Value::Mapping(Default::default()),
            }],
            ..Default::default()
        }];
        let allowed = HashSet::from(["server-alpha@tool_alpha".to_string()]);
        let mut name_map = build_prompt_tool_name_map(&config, &allowed);
        let runtime_name = name_map
            .get("tool_alpha")
            .cloned()
            .expect("short MCP alias maps to runtime name");
        let mut used = HashSet::new();
        let function_name =
            build_model_function_name("tool_alpha", &runtime_name, &HashMap::new(), &mut used);
        name_map.insert(function_name.clone(), runtime_name);

        assert_eq!(function_name, "server-alpha_tool_alpha");
        assert_eq!(
            name_map.get("server-alpha_tool_alpha").map(String::as_str),
            Some("server-alpha@tool_alpha")
        );
    }

    #[test]
    fn model_function_name_keeps_builtin_alias_behavior() {
        let mut canonical_aliases = HashMap::new();
        canonical_aliases.insert("读取文件".to_string(), vec!["read_file".to_string()]);
        let mut used = HashSet::new();
        let function_name =
            build_model_function_name("读取文件", "读取文件", &canonical_aliases, &mut used);

        assert_eq!(function_name, "read_file");
    }

    #[test]
    fn build_prompt_tool_name_map_includes_mcp_display_alias() {
        let mut config = Config::default();
        config.mcp.servers = vec![McpServerConfig {
            name: "extra_mcp".to_string(),
            endpoint: "http://127.0.0.1:9010/mcp".to_string(),
            enabled: true,
            tool_specs: vec![McpToolSpec {
                name: "db_query_人员信息".to_string(),
                title: None,
                description: String::new(),
                input_schema: serde_yaml::Value::Mapping(Default::default()),
            }],
            ..Default::default()
        }];
        let allowed = HashSet::from(["extra_mcp@db_query_人员信息".to_string()]);
        let map = build_prompt_tool_name_map(&config, &allowed);
        assert_eq!(
            map.get("db_query_人员信息").map(String::as_str),
            Some("extra_mcp@db_query_人员信息")
        );
        assert_eq!(
            map.get("extra_mcp@db_query_人员信息").map(String::as_str),
            Some("extra_mcp@db_query_人员信息")
        );
    }

    #[test]
    fn build_prompt_tool_name_map_keeps_runtime_name_distinct_from_display_alias() {
        let mut config = Config::default();
        config.mcp.servers = vec![McpServerConfig {
            name: "extra_mcp".to_string(),
            endpoint: "http://127.0.0.1:9010/mcp".to_string(),
            enabled: true,
            tool_specs: vec![McpToolSpec {
                name: "db_query_company_all_personnel".to_string(),
                title: Some("数据库查询（人员信息）".to_string()),
                description: String::new(),
                input_schema: serde_yaml::Value::Mapping(Default::default()),
            }],
            ..Default::default()
        }];
        let allowed = HashSet::from(["extra_mcp@db_query_company_all_personnel".to_string()]);
        let map = build_prompt_tool_name_map(&config, &allowed);

        assert_eq!(
            map.get("数据库查询（人员信息）").map(String::as_str),
            Some("extra_mcp@db_query_company_all_personnel")
        );
        assert_eq!(
            map.get("extra_mcp@db_query_company_all_personnel")
                .map(String::as_str),
            Some("extra_mcp@db_query_company_all_personnel")
        );
    }

    #[test]
    fn build_prompt_tool_name_map_includes_packaged_mcp_runtime() {
        let mut config = Config::default();
        config.mcp.servers = vec![McpServerConfig {
            name: "extra_mcp".to_string(),
            endpoint: "http://127.0.0.1:9010/mcp".to_string(),
            enabled: true,
            packaged: true,
            display_name: Some("Extra MCP".to_string()),
            ..Default::default()
        }];
        let allowed = HashSet::from(["extra_mcp@__mcp_pack__".to_string()]);
        let map = build_prompt_tool_name_map(&config, &allowed);

        assert_eq!(
            map.get("Extra MCP MCP package").map(String::as_str),
            Some("extra_mcp@__mcp_pack__")
        );
        assert_eq!(
            map.get("extra_mcp@__mcp_pack__").map(String::as_str),
            Some("extra_mcp@__mcp_pack__")
        );
    }

    fn tooling(tools: Vec<Value>) -> FunctionTooling {
        let names = tool_function_names(&tools);
        FunctionTooling {
            tools,
            name_map: names
                .iter()
                .map(|name| (name.clone(), format!("runtime_{name}")))
                .collect(),
            display_map: names.into_iter().map(|name| (name.clone(), name)).collect(),
            action_bindings: HashMap::new(),
        }
    }

    fn tool(name: &str, description: &str) -> Value {
        json!({
            "type": "function",
            "function": {
                "name": name,
                "description": description,
                "parameters": {"type": "object", "properties": {}}
            }
        })
    }

    #[tokio::test]
    async fn responses_tooling_projects_only_enabled_runtime_tools() {
        let root = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.storage.backend = "sqlite".into();
        config.storage.data_root = root.path().join("data").to_string_lossy().into_owned();
        config.workspace.root = root.path().join("workspace").to_string_lossy().into_owned();
        let store = ConfigStore::new(root.path().join("config.yaml"));
        store
            .update(|current| *current = config.clone())
            .await
            .unwrap();
        let state = crate::state::AppState::new_with_options(
            store,
            config.clone(),
            crate::state::AppStateInitOptions::cli_default().with_start_thread_runtime(false),
        )
        .unwrap();
        let skills = SkillRegistry::default();
        let allowed = HashSet::from([
            resolve_tool_name("browser"),
            resolve_tool_name("memory_manager"),
            resolve_tool_name("edit"),
        ]);
        let model = LlmModelConfig {
            provider: Some("openai".into()),
            model: Some("gpt-5.2".into()),
            ..Default::default()
        };
        let build = |model: &LlmModelConfig| {
            state
                .kernel
                .orchestrator
                .build_function_tooling(
                    &config,
                    &skills,
                    &allowed,
                    None,
                    ToolCallMode::FreeformCall,
                    "fixture",
                    Some(model),
                )
                .unwrap()
        };
        let tooling = build(&model);
        let names = tool_function_names(&tooling.tools);
        assert_eq!(names.len(), tooling.tools.len());
        assert!(names.windows(2).all(|pair| pair[0] != pair[1]));
        for (name, runtime) in [
            ("browser_tabs_list", "browser"),
            ("memory_search", "memory_manager"),
            ("edit_batch", "edit"),
        ] {
            assert_eq!(tooling.name_map[name], resolve_tool_name(runtime));
            assert!(tooling.action_bindings.contains_key(name));
            assert!(names.iter().any(|entry| entry == name));
        }
        assert!(!names.iter().any(|name| name.starts_with("schedule_")));
        let patch = tooling
            .tools
            .iter()
            .find(|tool| tool["name"] == "apply_patch")
            .unwrap();
        assert_eq!(patch["type"], "custom");
        assert_eq!(patch["format"]["type"], "grammar");
        assert!(!tooling.action_bindings.contains_key("apply_patch"));

        let ordinary = build(&LlmModelConfig {
            provider: Some("openai_compatible".into()),
            model: Some("fixture-model".into()),
            ..Default::default()
        });
        assert!(ordinary.action_bindings.is_empty());
        let memory = ordinary.tools.iter().find(|tool| {
            tool["function"]["name"]
                .as_str()
                .and_then(|name| ordinary.name_map.get(name))
                .is_some_and(|name| resolve_tool_name(name) == resolve_tool_name("memory_manager"))
        });
        assert!(
            memory.unwrap()["function"]["parameters"]["properties"]["action"]["enum"].is_array()
        );
    }

    #[test]
    fn tooling_snapshot_reuses_equivalent_definitions_despite_catalog_reordering() {
        let original = tooling(vec![tool("a", "A"), tool("b", "B")]);
        let (_, stored, save, new_epoch) = restore_tooling_snapshot(original.clone(), None);
        assert!(save && new_epoch);

        let reordered = tooling(vec![tool("b", "B"), tool("a", "A")]);
        let (restored, _, save, new_epoch) = restore_tooling_snapshot(reordered, Some(stored));
        assert_eq!(restored.tools, original.tools);
        assert!(!save);
        assert!(!new_epoch);
    }

    #[test]
    fn tooling_snapshot_opens_new_epoch_for_schema_and_mapping_changes() {
        let original = tooling(vec![tool("a", "A")]);
        let (_, stored, _, _) = restore_tooling_snapshot(original.clone(), None);

        let changed_schema = tooling(vec![tool("a", "new schema")]);
        let (restored, snapshot, save, new_epoch) =
            restore_tooling_snapshot(changed_schema.clone(), Some(stored.clone()));
        assert_eq!(restored.tools, changed_schema.tools);
        assert_eq!(snapshot["epoch"], json!(2));
        assert!(save && new_epoch);

        let mut changed_mapping = original;
        changed_mapping
            .name_map
            .insert("a".into(), "different_runtime".into());
        let (restored, snapshot, _, new_epoch) =
            restore_tooling_snapshot(changed_mapping.clone(), Some(stored));
        assert_eq!(restored.name_map, changed_mapping.name_map);
        assert_eq!(snapshot["epoch"], json!(2));
        assert!(new_epoch);
    }

    #[test]
    fn tooling_snapshot_upgrades_legacy_arrays_without_changing_the_request() {
        let current = tooling(vec![tool("a", "A")]);
        let legacy = Value::Array(current.tools.clone());
        let (restored, snapshot, save, new_epoch) =
            restore_tooling_snapshot(current.clone(), Some(legacy));
        assert_eq!(restored.tools, current.tools);
        assert_eq!(snapshot["epoch"], json!(1));
        assert!(save);
        assert!(!new_epoch);
    }
}
