use super::execute::ToolEventForwarder;
use super::execute_support::{build_planned_tool_calls, ToolExecutionOutcome};
use super::prompt::FunctionTooling;
use super::tool_calls::ToolCall;
use super::{Orchestrator, RoundInfo, ToolContext, ToolEventEmitter};
use crate::config::Config;
use crate::core::approval::ApprovalRequestTx;
use crate::skills::SkillRegistry;
use crate::tools::ToolRoots;
use crate::user_tools::UserToolBindings;
use anyhow::{anyhow, Result};
use futures::future::BoxFuture;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

pub(super) struct DiveStreamExecutor {
    orchestrator: Orchestrator,
    config: Config,
    user_id: String,
    session_id: String,
    workspace_id: String,
    agent_id: Option<String>,
    model_name: Option<String>,
    is_admin: bool,
    round_info: RoundInfo,
    skills: SkillRegistry,
    user_tool_bindings: UserToolBindings,
    tool_roots: ToolRoots,
    request_config_overrides: Option<Value>,
    allowed_tool_names: HashSet<String>,
    function_tooling: Option<FunctionTooling>,
    emitter: super::EventEmitter,
    event_forwarder: ToolEventForwarder,
    event_emitter: ToolEventEmitter,
    approval_tx: Option<ApprovalRequestTx>,
    turn_id: String,
    raw_arguments: std::sync::Arc<std::sync::Mutex<HashMap<String, Value>>>,
    outcomes: std::sync::Arc<std::sync::Mutex<Vec<ToolExecutionOutcome>>>,
}

impl DiveStreamExecutor {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        orchestrator: Orchestrator,
        config: Config,
        user_id: String,
        session_id: String,
        workspace_id: String,
        agent_id: Option<String>,
        model_name: Option<String>,
        is_admin: bool,
        round_info: RoundInfo,
        skills: SkillRegistry,
        user_tool_bindings: UserToolBindings,
        tool_roots: ToolRoots,
        request_config_overrides: Option<Value>,
        allowed_tool_names: HashSet<String>,
        function_tooling: Option<FunctionTooling>,
        emitter: super::EventEmitter,
        event_forwarder: ToolEventForwarder,
        event_emitter: ToolEventEmitter,
        approval_tx: Option<ApprovalRequestTx>,
        turn_id: String,
    ) -> Self {
        Self {
            orchestrator,
            config,
            user_id,
            session_id,
            workspace_id,
            agent_id,
            model_name,
            is_admin,
            round_info,
            skills,
            user_tool_bindings,
            tool_roots,
            request_config_overrides,
            allowed_tool_names,
            function_tooling,
            emitter,
            event_forwarder,
            event_emitter,
            approval_tx,
            turn_id,
            raw_arguments: std::sync::Arc::new(std::sync::Mutex::new(HashMap::new())),
            outcomes: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
        }
    }

    fn tool_context(&self) -> ToolContext<'_> {
        ToolContext {
            user_id: &self.user_id,
            session_id: &self.session_id,
            workspace_id: &self.workspace_id,
            agent_id: self.agent_id.as_deref(),
            model_name: self.model_name.as_deref(),
            user_round: self.round_info.user_round,
            model_round: self.round_info.model_round,
            is_admin: self.is_admin,
            storage: self.orchestrator.storage.clone(),
            orchestrator: Some(std::sync::Arc::new(self.orchestrator.clone())),
            monitor: Some(self.orchestrator.monitor.clone()),
            workspace: self.orchestrator.workspace.clone(),
            lsp_manager: self.orchestrator.lsp_manager.clone(),
            config: &self.config,
            skills: &self.skills,
            gateway: Some(self.orchestrator.gateway.clone()),
            user_world: Some(self.orchestrator.user_world.clone()),
            cron_wake_signal: self.orchestrator.cron_wake_signal.clone(),
            user_tool_manager: Some(self.orchestrator.user_tool_manager.clone()),
            user_tool_bindings: Some(&self.user_tool_bindings),
            user_tool_store: Some(self.orchestrator.user_tool_manager.store()),
            request_config_overrides: self.request_config_overrides.as_ref(),
            allow_roots: Some(self.tool_roots.allow_roots.clone()),
            read_roots: Some(self.tool_roots.read_roots.clone()),
            command_sessions: Some(self.orchestrator.command_sessions.clone()),
            event_emitter: Some(self.event_emitter.clone()),
            http: &self.orchestrator.http,
        }
    }

    pub(super) fn execute(
        self: std::sync::Arc<Self>,
        payload: Value,
    ) -> BoxFuture<'static, Result<()>> {
        let task = tokio::spawn(self.execute_inner(payload));
        Box::pin(async move {
            task.await
                .map_err(|error| anyhow!("streamed tool task failed: {error}"))?
        })
    }

    async fn execute_inner(self: std::sync::Arc<Self>, payload: Value) -> Result<()> {
        let name = payload
            .pointer("/function/name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let arguments = payload
            .pointer("/function/arguments")
            .and_then(Value::as_str)
            .map(|raw| {
                serde_json::from_str::<Value>(raw)
                    .map_err(|error| anyhow!("invalid streamed tool arguments: {error}"))
            })
            .transpose()?
            .unwrap_or_else(|| json!({}));
        let call = ToolCall {
            id: payload
                .get("id")
                .and_then(Value::as_str)
                .map(ToString::to_string),
            name,
            function_name: None,
            arguments,
        };
        let planning = build_planned_tool_calls(
            vec![call],
            &self.allowed_tool_names,
            self.function_tooling.as_ref(),
        );
        if let Some(rejected) = planning.rejected.first() {
            return Err(anyhow!(
                "streamed tool call was rejected: {} ({})",
                rejected.resolved_name,
                rejected.reason
            ));
        }
        let mut planned = planning
            .planned
            .into_iter()
            .next()
            .ok_or_else(|| anyhow!("streamed tool call is empty"))?;
        let call_id = planned
            .call
            .id
            .get_or_insert_with(|| format!("dive_stream_{}", uuid::Uuid::new_v4().simple()))
            .clone();
        if self.raw_arguments.lock().unwrap().contains_key(&call_id) {
            return Err(anyhow!("duplicate streamed tool call id: {call_id}"));
        }
        self.raw_arguments
            .lock()
            .unwrap()
            .insert(call_id.clone(), planned.call.arguments.clone());
        let tool_context = self.tool_context();
        let mut event_payload = json!({
            "tool": planned.name,
            "args": planned.call.arguments,
            "tool_runtime_name": planned.name,
            "tool_function_name": planned.function_name,
            "tool_call_id": call_id.clone(),
        });
        self.round_info
            .insert_into(event_payload.as_object_mut().expect("tool event object"));
        self.emitter.record_tool_call_started();
        self.emitter.emit("tool_call", event_payload).await;
        let outcomes = self
            .orchestrator
            .execute_tool_calls_parallel(
                vec![planned],
                &tool_context,
                &self.allowed_tool_names,
                &self.session_id,
                &self.turn_id,
                &self.emitter,
                self.approval_tx.clone(),
                self.round_info,
            )
            .await
            .map_err(|error| anyhow!(error.to_string()))?;
        self.event_forwarder.flush().await;
        self.outcomes.lock().unwrap().extend(outcomes);
        self.emitter
            .emit(
                "progress",
                json!({
                    "stage": "dive_stream_action_completed",
                    "summary": "Streamed desktop action completed",
                    "tool_call_id": call_id,
                }),
            )
            .await;
        Ok(())
    }

    pub(super) fn has_outcomes(&self) -> bool {
        !self.outcomes.lock().unwrap().is_empty()
    }

    pub(super) fn completed_ids(&self) -> HashSet<String> {
        self.raw_arguments.lock().unwrap().keys().cloned().collect()
    }

    pub(super) fn raw_arguments(&self, call_id: &str) -> Option<Value> {
        self.raw_arguments.lock().unwrap().get(call_id).cloned()
    }

    pub(super) fn take_outcomes(&self) -> Vec<ToolExecutionOutcome> {
        std::mem::take(&mut *self.outcomes.lock().unwrap())
    }
}
