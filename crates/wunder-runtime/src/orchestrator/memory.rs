use super::execute_support::{
    build_persisted_message_stats, emit_turn_terminal_event, turn_terminal_status_for_error,
    TurnTerminalEvent,
};
use super::thread_runtime::ThreadRuntimeStatus;
use super::*;

use super::memory_support::*;
use crate::core::{blocking, long_task};

pub(super) use super::memory_support::{insert_compaction_id, CompactionRunMode};

fn ensure_frozen_system_message(
    messages: &mut Vec<Value>,
    frozen_system_message: Option<&Value>,
    message_budget: i64,
) -> Result<(), OrchestratorError> {
    let Some(frozen_system_message) = frozen_system_message else {
        return Ok(());
    };
    match messages.first_mut() {
        Some(message) if message.get("role").and_then(Value::as_str) == Some("system") => {
            *message = frozen_system_message.clone();
        }
        _ => messages.insert(0, frozen_system_message.clone()),
    }
    // A strict provider accepts one leading system message only; the frozen
    // prompt and a retained system block would otherwise start the request
    // with two (see `fold_leading_system_messages`).
    fold_leading_system_messages(messages);
    let frozen_system_tokens = estimate_message_tokens(&messages[0]);
    if frozen_system_tokens > message_budget {
        return Err(OrchestratorError::new(
            "CONTEXT_WINDOW_EXCEEDED",
            "The frozen system prompt and request envelope exceed the local input budget."
                .to_string(),
            Some(json!({
                "source": "compaction_message_budget",
                "message_budget": message_budget,
                "system_prompt_tokens": frozen_system_tokens,
            })),
        ));
    }
    if estimate_messages_tokens(messages) > message_budget {
        let remaining_budget = message_budget.saturating_sub(frozen_system_tokens);
        let mut remaining_messages = trim_messages_to_budget(&messages[1..], remaining_budget);
        if estimate_messages_tokens(&remaining_messages) > remaining_budget {
            if let Some(last_message) = remaining_messages.last_mut() {
                if let Some(trimmed) = trim_message_to_fit_tokens(last_message, remaining_budget) {
                    *last_message = trimmed;
                } else {
                    remaining_messages.clear();
                }
            }
        }
        let head = messages[0].clone();
        messages.clear();
        messages.push(head);
        messages.extend(remaining_messages);
    }
    if estimate_messages_tokens(messages) > message_budget {
        return Err(OrchestratorError::new(
            "CONTEXT_WINDOW_EXCEEDED",
            "The frozen system prompt cannot be combined with a request that fits the local input budget."
                .to_string(),
            Some(json!({
                "source": "compaction_message_budget",
                "message_budget": message_budget,
                "system_prompt_tokens": frozen_system_tokens,
            })),
        ));
    }
    Ok(())
}

impl Orchestrator {
    pub(super) fn shrink_messages_to_limit(&self, messages: Vec<Value>, limit: i64) -> Vec<Value> {
        let total_tokens = estimate_messages_tokens(&messages);
        if total_tokens <= limit {
            return messages;
        }
        let mut overflow = total_tokens - limit;
        let mut trimmed = messages;
        for index in 0..trimmed.len() {
            if overflow <= 0 {
                break;
            }
            let tokens_before = estimate_message_tokens(&trimmed[index]);
            let changed = if let Some(obj) = trimmed[index].as_object_mut() {
                let role = obj.get("role").and_then(Value::as_str).unwrap_or("");
                let content = obj.get("content").unwrap_or(&Value::Null);
                if role != "tool" && !Self::is_observation_message(role, content) {
                    false
                } else if let Value::String(text) = content {
                    let current_tokens = approx_token_count(text);
                    if current_tokens <= COMPACTION_MIN_OBSERVATION_TOKENS {
                        false
                    } else {
                        let target_tokens =
                            (current_tokens - overflow).max(COMPACTION_MIN_OBSERVATION_TOKENS);
                        let new_content = trim_text_to_tokens(
                            text,
                            target_tokens,
                            COMPACTION_TEXT_TRUNCATION_SUFFIX,
                        );
                        if new_content == *text {
                            false
                        } else {
                            obj.insert("content".to_string(), Value::String(new_content));
                            true
                        }
                    }
                } else {
                    false
                }
            } else {
                false
            };
            if changed {
                overflow -= (tokens_before - estimate_message_tokens(&trimmed[index])).max(0);
            }
        }
        trimmed
    }

    pub(super) fn prepare_summary_messages(
        &self,
        messages: Vec<Value>,
        max_tokens: i64,
    ) -> Vec<Value> {
        prepare_compaction_summary_messages(messages, max_tokens)
    }

    /// Flattened-transcript fallback for the compaction summary request.
    ///
    /// Replaying the live request (`replay_compaction_prefix`) is preferred
    /// because it reuses the provider prefix cache. This path is only used when
    /// the replayed request cannot fit the summary budget even after tool
    /// payloads were pruned: it drops `tool_calls` / `tool_call_id` /
    /// `reasoning_content` and clamps each message, which is correct but pays
    /// full price. Keeping it separate makes that trade-off explicit.
    fn prepare_flattened_compaction_input(
        &self,
        system_message: Option<&Value>,
        source_messages: &[Value],
        compaction_message: Value,
        summary_limit: i64,
    ) -> Vec<Value> {
        let per_message_limit = summary_limit.clamp(1, COMPACTION_SUMMARY_MESSAGE_MAX_TOKENS);
        let mut summary_input =
            build_compaction_summary_input(system_message, source_messages, compaction_message);
        // The frozen thread prompt is an immutable request prefix. Prepare
        // history independently so compaction cannot truncate or merge it.
        let frozen_summary_system = summary_input
            .first()
            .filter(|message| message.get("role").and_then(Value::as_str) == Some("system"))
            .cloned();
        let summary_history_start = usize::from(frozen_summary_system.is_some());
        let mut prepared_summary_input = frozen_summary_system
            .clone()
            .into_iter()
            .collect::<Vec<_>>();
        prepared_summary_input.extend(self.prepare_summary_messages(
            summary_input.split_off(summary_history_start),
            per_message_limit,
        ));
        summary_input = prepared_summary_input;
        if estimate_messages_tokens(&summary_input) > summary_limit {
            summary_input = self.shrink_messages_to_limit(summary_input, summary_limit);
        }
        if estimate_messages_tokens(&summary_input) > summary_limit {
            let mut trimmed = Vec::new();
            let head_len = if summary_input.first().is_some_and(|message| {
                message.get("role").and_then(Value::as_str) == Some("system")
            }) {
                trimmed.push(summary_input[0].clone());
                1
            } else {
                0
            };
            let remaining = (summary_limit - estimate_messages_tokens(&trimmed)).max(1);
            let tail =
                trim_messages_to_budget(summary_input.get(head_len..).unwrap_or(&[]), remaining);
            trimmed.extend(tail);
            summary_input = trimmed;
        }
        summary_input
    }

    pub(super) fn locate_current_user_index(messages: &[Value]) -> Option<usize> {
        // A generated continuation replaces the active user's request. Do not
        // walk back through it and mistake the previous retained user for the
        // active one. A later real message starts a new turn as usual.
        for (index, message) in messages.iter().enumerate().rev() {
            if message["role"] != "user" {
                continue;
            }
            match crate::context_window::ContextUserKind::of_request_message(message) {
                crate::context_window::ContextUserKind::Turn => return Some(index),
                crate::context_window::ContextUserKind::CompactionContinuation => return None,
                _ => continue,
            }
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    /// Remember that this thread's visible history is now a compaction summary.
    /// The composer paints its context gauge red from then on, in every shell,
    /// so the user can tell a compacted thread from a fresh one at a glance.
    async fn mark_session_compacted(&self, user_id: &str, session_id: &str) {
        self.workspace
            .save_session_compacted_async(user_id, session_id)
            .await;
    }

    pub(super) async fn maybe_compact_messages(
        &self,
        _config: &Config,
        llm_config: &LlmModelConfig,
        user_id: &str,
        _agent_id: Option<&str>,
        session_id: &str,
        is_admin: bool,
        round_info: RoundInfo,
        messages: Vec<Value>,
        emitter: &EventEmitter,
        current_question: &str,
        persisted_context_tokens: i64,
        request_overhead_tokens: i64,
        force: bool,
        exclude_current_user: bool,
        // Whether this turn's own user row is already in the thread log *before*
        // this compaction runs. The caller knows it (`user_message_appended`),
        // and it cannot be inferred from progress: a first request that failed
        // with a context overflow is still `Pending` but its row is already
        // written. When true the checkpoint replaces a prefix that already
        // holds the row, so the committed replacement must carry it; when false
        // (`execute` writes the row right after the checkpoint) it must not.
        current_user_already_logged: bool,
        run_mode: CompactionRunMode,
        // The exact tool definitions of the live request. The summary request
        // replays them so the provider cache sees the same token prefix; dropping
        // tools would diverge at the first token and bill the whole history.
        tools: Option<&[Value]>,
    ) -> Result<CompactionResult, OrchestratorError> {
        let compaction_profile = CompactionExecutionProfile::new(run_mode);
        let trigger_mode = Some(compaction_profile.trigger_mode());
        let request_overhead_tokens = request_overhead_tokens.max(0);
        let persisted_context_tokens = persisted_context_tokens.max(0);
        let context_tokens = persisted_context_tokens;
        let projected_request_tokens = resolve_projected_request_tokens(context_tokens);
        let estimated_message_tokens = estimate_messages_tokens(&messages);
        // A forced compaction may have no provider observation. Reserve room
        // for the immutable system prompt when sizing the rebuilt history.
        let frozen_system_tokens = messages
            .first()
            .filter(|message| message.get("role").and_then(Value::as_str) == Some("system"))
            .map(estimate_message_tokens)
            .unwrap_or(0);
        let shared_request_budget =
            super::request_budget::RequestBudget::measure(llm_config, &[], None);
        let shared_message_budget = shared_request_budget.message_budget(request_overhead_tokens);
        if shared_message_budget <= 0 {
            return Err(OrchestratorError::new(
                "CONTEXT_WINDOW_EXCEEDED",
                "The model has no input budget after output, safety, tool, and request-envelope reserves."
                    .to_string(),
                Some(json!({
                    "source": "compaction_message_budget",
                    "input_budget_tokens": shared_request_budget.limit_tokens,
                    "request_overhead_tokens": request_overhead_tokens,
                })),
            ));
        }
        let budget = resolve_compaction_budget(
            llm_config,
            projected_request_tokens,
            estimated_message_tokens,
            request_overhead_tokens,
            shared_message_budget,
            frozen_system_tokens,
            force,
        );
        let limit = budget.limit;
        let message_budget = budget.message_budget;
        let max_context = llm_config.effective_max_context() as i64;
        let mut ratio = llm_config
            .history_compaction_ratio
            .unwrap_or(COMPACTION_HISTORY_RATIO as f32) as f64;
        if ratio <= 0.0 {
            ratio = COMPACTION_HISTORY_RATIO;
        } else if ratio > 1.0 {
            ratio = if ratio <= 100.0 { ratio / 100.0 } else { 1.0 };
        }
        let history_threshold = Some((max_context as f64 * ratio) as i64);
        let compaction_decision = super::compaction_policy::should_compact_by_context(
            projected_request_tokens,
            limit,
            history_threshold,
        );
        let mut should_compact_by_history = compaction_decision.by_history;
        let mut should_compact = compaction_decision.should_compact();
        if force && !should_compact {
            should_compact = true;
            if !should_compact_by_history {
                should_compact_by_history = true;
            }
        }
        let compaction_trigger = if force && !compaction_decision.should_compact() {
            "force"
        } else {
            compaction_decision.trigger()
        };
        let total_tokens = projected_request_tokens;
        let history_usage = context_tokens;
        if !should_compact {
            return Ok(CompactionResult::unchanged(messages));
        }
        // The compaction entry reports how long the whole operation took
        // (summary generation plus context rebuild), so the clock starts when
        // the decision admits a compaction and every result payload below
        // carries the elapsed milliseconds.
        let compaction_started = std::time::Instant::now();
        let compaction_id = new_compaction_id(compaction_profile.run_mode);
        let compaction_id_ref = Some(compaction_id.as_str());

        let summary_text = if should_compact_by_history {
            i18n::t("compaction.reason.history_threshold")
        } else {
            i18n::t("compaction.reason.context_too_long")
        };
        let compaction_round = RoundInfo {
            user_round: round_info.user_round,
            model_round: None,
            thread_turn_id: round_info.thread_turn_id,
            is_goal_round: round_info.is_goal_round,
        };
        let mut compacting_payload = json!({
            "stage": "compacting",
            "summary": summary_text,
            "trigger": compaction_trigger,
            "presampling_limit": compaction_decision.presampling_limit,
        });
        if let Value::Object(ref mut map) = compacting_payload {
            if max_context > 0 {
                map.insert("max_context".to_string(), json!(max_context));
            }
            insert_compaction_id(map, compaction_id_ref);
            insert_compaction_trigger_mode(map, trigger_mode);
            compaction_round.insert_into(map);
        }
        emitter.emit("progress", compacting_payload).await;

        let system_message = messages
            .first()
            .filter(|message| message.get("role").and_then(Value::as_str) == Some("system"))
            .cloned();
        let current_user_index = if exclude_current_user {
            Self::locate_current_user_index(&messages)
        } else {
            None
        };
        let current_user_message = current_user_index
            .and_then(|index| messages.get(index))
            .cloned();
        // A second compaction in the same turn no longer sees the person's row:
        // the first checkpoint replaced it. Anchor the turn's progress at that
        // engine row so the replay stays a continuation instead of replaying
        // the question text as a brand-new user request (which restarts the
        // task the summary already advanced).
        let progress_anchor_index = current_user_index.or_else(|| {
            if exclude_current_user {
                locate_last_engine_compaction_row_index(&messages)
            } else {
                None
            }
        });
        let current_turn_progress = progress_anchor_index
            .map(|index| classify_current_turn_progress(&messages, index))
            .unwrap_or_default();
        let question_text = current_question.trim().to_string();
        let current_user_signature = current_user_message
            .as_ref()
            .map(|message| {
                self.extract_memory_summary_text(message.get("content").unwrap_or(&Value::Null))
            })
            .unwrap_or_default();
        let current_user_signature = current_user_signature.trim().to_string();
        let mut question_candidates: Vec<String> = Vec::new();
        if !question_text.is_empty() {
            question_candidates.push(question_text.clone());
        }
        if !current_user_signature.is_empty()
            && !question_candidates
                .iter()
                .any(|candidate| candidate == &current_user_signature)
        {
            question_candidates.push(current_user_signature.clone());
        }
        let mut source_messages: Vec<Value> = Vec::new();
        for (index, message) in messages.iter().enumerate() {
            if system_message.is_some() && index == 0 {
                continue;
            }
            if current_user_index.is_some() && Some(index) == current_user_index {
                continue;
            }
            source_messages.push(message.clone());
        }
        let mut artifact_prefixes = i18n::get_known_prefixes("history.artifact_prefix");
        if artifact_prefixes.is_empty() {
            artifact_prefixes.push(i18n::t("history.artifact_prefix"));
        }
        let has_artifact = source_messages.iter().any(|message| {
            let Some(obj) = message.as_object() else {
                return false;
            };
            if obj.get("role").and_then(Value::as_str) != Some("system") {
                return false;
            }
            let content = obj.get("content").and_then(Value::as_str).unwrap_or("");
            artifact_prefixes
                .iter()
                .any(|prefix| content.trim().starts_with(prefix))
        });
        let mut artifact_content = if has_artifact {
            source_messages
                .iter()
                .find_map(|message| {
                    let obj = message.as_object()?;
                    if obj.get("role").and_then(Value::as_str) != Some("system") {
                        return None;
                    }
                    let content = obj
                        .get("content")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim();
                    if artifact_prefixes
                        .iter()
                        .any(|prefix| content.starts_with(prefix))
                    {
                        Some(content.to_string())
                    } else {
                        None
                    }
                })
                .unwrap_or_default()
        } else {
            String::new()
        };

        if artifact_content.is_empty() {
            let history_manager = HistoryManager;
            artifact_content =
                history_manager.load_artifact_index_message(&self.workspace, user_id, session_id);
            if !artifact_content.is_empty() {
                source_messages
                    .push(json!({ "role": "system", "content": artifact_content.clone() }));
            }
        }

        let replay_system_message =
            merge_compaction_system_message(system_message.clone(), &artifact_content);
        let user_content = self.build_compaction_user_content(&source_messages);
        let has_candidates = !source_messages.is_empty();
        if user_content.trim().is_empty() && (!force || !has_candidates) {
            let mut guarded_messages = messages.clone();
            let guard_stats =
                apply_rebuilt_context_guard(&mut guarded_messages, message_budget, false);
            ensure_frozen_system_message(
                &mut guarded_messages,
                system_message.as_ref(),
                message_budget,
            )?;
            if guard_stats.applied {
                let mut guard_payload = json!({
                    "stage": "context_guard",
                    "summary": "Context guard trimmed oversized user input before model call.",
                    "tokens_before": guard_stats.tokens_before,
                    "tokens_after": guard_stats.tokens_after,
                    "estimated_message_tokens": guard_stats.tokens_after,
                    "request_overhead_tokens": request_overhead_tokens,
                    "message_budget": message_budget,
                    "current_user_trimmed": guard_stats.current_user_trimmed,
                    "summary_trimmed": guard_stats.summary_trimmed,
                    "summary_removed": guard_stats.summary_removed,
                    "fallback_trim_applied": guard_stats.fallback_trim_applied,
                });
                if let Value::Object(ref mut map) = guard_payload {
                    if max_context > 0 {
                        map.insert("max_context".to_string(), json!(max_context));
                    }
                    insert_compaction_id(map, compaction_id_ref);
                    insert_compaction_trigger_mode(map, trigger_mode);
                    compaction_round.insert_into(map);
                }
                emitter.emit("progress", guard_payload).await;
            }
            let mut compaction_payload = json!({
                "reason": if should_compact_by_history { "history" } else { "overflow" },
                "trigger": compaction_trigger,
                "status": if guard_stats.applied { "guard_only" } else { "skipped" },
                "skip_reason": if has_candidates { "no_candidates" } else { "no_history" },
                "duration_ms": compaction_started.elapsed().as_millis() as i64,
                "fresh_memory_injected": false,
                "fresh_memory_count": 0,
                "history_usage": history_usage,
                "context_tokens": history_usage,
                "observed_context_tokens": history_usage,
                "estimated_message_tokens": estimated_message_tokens,
                "context_usage_source": if history_usage > 0 { "provider_observed" } else { "unobserved" },
                "persisted_context_tokens": persisted_context_tokens,
                "projected_request_tokens": projected_request_tokens,
                "request_overhead_tokens": request_overhead_tokens,
                "history_threshold": history_threshold,
                "limit": limit,
                "presampling_limit": compaction_decision.presampling_limit,
                "message_budget": message_budget,
                "total_tokens": total_tokens,
                "context_guard_applied": guard_stats.applied,
                "context_guard_tokens_before": guard_stats.tokens_before,
                "context_guard_tokens_after": guard_stats.tokens_after,
                "context_guard_current_user_trimmed": guard_stats.current_user_trimmed,
                "context_guard_summary_trimmed": guard_stats.summary_trimmed,
                "context_guard_summary_removed": guard_stats.summary_removed,
                "context_guard_fallback_trim_applied": guard_stats.fallback_trim_applied,
            });
            if let Value::Object(ref mut map) = compaction_payload {
                if max_context > 0 {
                    map.insert("max_context".to_string(), json!(max_context));
                }
                insert_compaction_id(map, compaction_id_ref);
                insert_compaction_trigger_mode(map, trigger_mode);
                compaction_round.insert_into(map);
            }
            emitter.emit("compaction", compaction_payload).await;
            // Only a committed replacement is a genuine summary. This branch
            // kept the previous history (guard-only or skipped) and must not
            // paint the thread as compacted.
            return Ok(if guard_stats.applied {
                CompactionResult::compacted(guarded_messages)
            } else {
                CompactionResult::unchanged(messages)
            });
        }

        let compaction_prompt = HistoryManager::load_compaction_prompt();
        let compaction_instruction = build_compaction_instruction(
            &compaction_prompt,
            &artifact_content,
            &question_text,
            &current_user_signature,
        );
        let compaction_message = json!({ "role": "user", "content": compaction_instruction });

        let summary_config = build_compaction_summary_config(llm_config);

        let summary_request_budget =
            super::request_budget::RequestBudget::measure(&summary_config, &[], None);
        let summary_limit = HistoryManager::get_auto_compact_limit(&summary_config);
        let flattened_limit = summary_limit.min(summary_request_budget.message_budget(0));
        if flattened_limit <= 0 {
            return Err(OrchestratorError::new(
                "CONTEXT_WINDOW_EXCEEDED",
                "The compaction summary has no input budget after output, safety, and request-envelope reserves."
                    .to_string(),
                Some(json!({
                    "source": "compaction_summary_message_budget",
                    "input_budget_tokens": summary_request_budget.limit_tokens,
                })),
            ));
        }
        // Preserve the cached prefix when it fits with its native tools.
        let summary_tools_tokens = super::request_budget::tools_tokens(tools);
        let replay_limit = summary_limit
            .saturating_sub(summary_tools_tokens)
            .min(summary_request_budget.message_budget(summary_tools_tokens));
        let (mut summary_input, summary_tools, summary_message_budget, mut summary_input_stats) =
            match build_compaction_replay(&messages, &compaction_instruction, replay_limit) {
                Some((replay, stats)) => (replay, tools, replay_limit, stats),
                None => (
                    self.prepare_flattened_compaction_input(
                        system_message.as_ref(),
                        &source_messages,
                        compaction_message,
                        flattened_limit,
                    ),
                    None,
                    flattened_limit,
                    CompactionReplayStats::flattened(
                        messages.len(),
                        estimate_messages_tokens(&messages),
                        flattened_limit,
                    ),
                ),
            };
        ensure_frozen_system_message(
            &mut summary_input,
            system_message.as_ref(),
            summary_message_budget,
        )?;
        summary_input_stats.final_messages = summary_input.len();
        summary_input_stats.final_tokens = estimate_messages_tokens(&summary_input);

        // Compaction summary requests always log in the compact profile; the
        // full request body is never persisted into monitor events.
        let mut request_payload = json!({
            "provider": summary_config.provider,
            "model": summary_config.model,
            "base_url": summary_config.base_url,
            "payload_omitted": true,
            "purpose": "compaction_summary",
        });
        if let Value::Object(ref mut map) = request_payload {
            insert_compaction_id(map, compaction_id_ref);
            insert_compaction_trigger_mode(map, trigger_mode);
            summary_input_stats.insert_into(map);
            compaction_round.insert_into(map);
        }
        emitter.emit("llm_request", request_payload).await;

        let mut summary_fallback = false;
        let mut summary_fallback_reason: Option<&'static str> = None;
        let mut summary_failure_code: Option<String> = None;
        let mut summary_failure_message: Option<String> = None;
        let mut summary_failure_retryable: Option<bool> = None;
        let mut summary_speed = crate::core::llm_speed::LlmSpeedSummary::default();
        let summary_model_output = match Box::pin(self.call_llm(
            llm_config,
            &summary_input,
            user_id,
            is_admin,
            emitter,
            session_id,
            // Measure real summary decoding when the provider supports
            // streaming, without publishing summary deltas as chat text.
            run_mode == CompactionRunMode::Manual,
            compaction_round,
            false,
            true,
            summary_tools,
            Some(summary_config),
            None,
        ))
        .await
        {
            Ok((content, _, _, _, round_speed, _)) => {
                summary_speed = round_speed;
                self.resolve_final_answer(&content)
            }
            Err(err) => {
                if matches!(
                    err.code(),
                    "USER_QUOTA_EXCEEDED" | "USER_QUOTA_INSUFFICIENT"
                ) {
                    return Err(err);
                }
                summary_fallback = true;
                summary_fallback_reason = Some("llm_request_failed");
                summary_failure_code = Some(err.code().to_string());
                summary_failure_message =
                    Some(err.message().trim().chars().take(512).collect::<String>());
                summary_failure_retryable = Some(err.retryable());
                String::new()
            }
        };
        let fallback_content = build_compaction_fallback_summary(&source_messages, &user_content);
        let Some(mut summary_text) = build_committable_compaction_summary(&summary_model_output)
            .or_else(|| {
                summary_fallback = true;
                if summary_fallback_reason.is_none() {
                    summary_fallback_reason = Some(if summary_model_output.trim().is_empty() {
                        "empty_summary"
                    } else {
                        "invalid_summary"
                    });
                }
                build_committable_compaction_summary(&fallback_content)
            })
        else {
            warn!(
                session_id = %session_id,
                user_id = %user_id,
                "skip committing compaction summary because both model output and fallback were invalid"
            );

            let mut guarded_messages = messages.clone();
            let guard_stats =
                apply_rebuilt_context_guard(&mut guarded_messages, message_budget, false);
            ensure_frozen_system_message(
                &mut guarded_messages,
                system_message.as_ref(),
                message_budget,
            )?;
            let mut compaction_payload = json!({
                "reason": if should_compact_by_history { "history" } else { "overflow" },
                "trigger": compaction_trigger,
                "status": if guard_stats.applied { "guard_only" } else { "skipped" },
                "skip_reason": "invalid_summary_commit",
                "duration_ms": compaction_started.elapsed().as_millis() as i64,
                "summary_fallback": true,
                "summary_model_output": summary_model_output,
                "fresh_memory_injected": false,
                "fresh_memory_count": 0,
                "fresh_memory_total_count": 0,
                "history_usage": history_usage,
                "context_tokens": history_usage,
                "observed_context_tokens": history_usage,
                "estimated_message_tokens": estimated_message_tokens,
                "context_usage_source": if history_usage > 0 { "provider_observed" } else { "unobserved" },
                "persisted_context_tokens": persisted_context_tokens,
                "projected_request_tokens": projected_request_tokens,
                "request_overhead_tokens": request_overhead_tokens,
                "history_threshold": history_threshold,
                "limit": limit,
                "presampling_limit": compaction_decision.presampling_limit,
                "message_budget": message_budget,
                "total_tokens": total_tokens,
                "context_guard_applied": guard_stats.applied,
                "context_guard_tokens_before": guard_stats.tokens_before,
                "context_guard_tokens_after": guard_stats.tokens_after,
                "context_guard_current_user_trimmed": guard_stats.current_user_trimmed,
                "context_guard_summary_trimmed": guard_stats.summary_trimmed,
                "context_guard_summary_removed": guard_stats.summary_removed,
                "context_guard_fallback_trim_applied": guard_stats.fallback_trim_applied,
            });
            if let Value::Object(ref mut map) = compaction_payload {
                if max_context > 0 {
                    map.insert("max_context".to_string(), json!(max_context));
                }
                insert_compaction_id(map, compaction_id_ref);
                if let Some(reason) = summary_fallback_reason {
                    map.insert(
                        "summary_fallback_reason".to_string(),
                        Value::String(reason.to_string()),
                    );
                }
                if let Some(code) = summary_failure_code {
                    map.insert("summary_failure_code".to_string(), Value::String(code));
                }
                if let Some(message) = summary_failure_message {
                    map.insert(
                        "summary_failure_message".to_string(),
                        Value::String(message),
                    );
                }
                if let Some(retryable) = summary_failure_retryable {
                    map.insert(
                        "summary_failure_retryable".to_string(),
                        Value::Bool(retryable),
                    );
                }
                insert_compaction_trigger_mode(map, trigger_mode);
                summary_input_stats.insert_into(map);
                compaction_round.insert_into(map);
            }
            emitter.emit("compaction", compaction_payload).await;
            // No summary was committed, so the visible history is still the
            // previous one; the context gauge must not report a compaction.
            return Ok(if guard_stats.applied {
                CompactionResult::compacted(guarded_messages)
            } else {
                CompactionResult::unchanged(messages)
            }
            .with_summary_speed(summary_speed));
        };
        let resume_action = detect_compaction_resume_action(&summary_text);
        let source_interaction_blocks = collect_normalized_interaction_blocks(&source_messages);
        let source_interaction_messages = source_interaction_blocks
            .iter()
            .map(|block| block.message.clone())
            .collect::<Vec<_>>();
        let source_interaction_block_count = source_interaction_messages.len();
        let source_interaction_tokens = estimate_messages_tokens(&source_interaction_messages);
        let mut retained_tail_messages = collect_retained_tail_interaction_messages_for_compaction(
            &source_messages,
            current_user_index,
            COMPACTION_RETAINED_INTERACTION_BLOCK_COUNT,
            COMPACTION_RETAINED_TAIL_INTERACTION_TOKENS,
        );
        // Normalise the retained rows once, before they enter the live request:
        // the committed replacement then copies exactly these bytes instead of
        // committing a re-normalised near copy of what the model was sent.
        normalize_interaction_rows(&mut retained_tail_messages);
        let retained_tail_message_count = retained_tail_messages.len();
        let mut retained_tail_messages_for_rebuilt = retained_tail_messages.clone();
        mark_retained_interaction_messages(&mut retained_tail_messages_for_rebuilt);
        let mut retained_replay_messages = retained_tail_messages.clone();
        clear_compaction_inflight_markers(&mut retained_replay_messages);
        mark_retained_interaction_messages(&mut retained_replay_messages);
        let retained_interaction_message_count = retained_replay_messages.len();
        let retained_interaction_tokens = estimate_messages_tokens(&retained_replay_messages);
        let is_person = |m: &&Value| {
            m["role"] == "user"
                && crate::context_window::ContextUserKind::of_request_message(m)
                    == crate::context_window::ContextUserKind::Turn
        };
        let retained_user_message_count = retained_replay_messages.iter().filter(is_person).count();
        let retained_user_tokens = retained_replay_messages
            .iter()
            .filter(is_person)
            .map(estimate_message_tokens)
            .sum::<i64>();
        let current_user_replay = build_current_turn_replay_message(
            current_user_message.as_ref(),
            question_text.as_str(),
            message_budget,
            &current_turn_progress,
            resume_action,
            &summary_text,
        );
        let current_user_message_for_history_trimmed = current_user_replay.trimmed;
        let current_user_replay_mode = current_user_replay.mode;
        let current_turn_progress_state = current_turn_progress.state_label();

        let mut base_messages: Vec<Value> = Vec::new();
        if let Some(system_message) = replay_system_message.clone() {
            base_messages.push(system_message);
        }
        base_messages.extend(retained_tail_messages.iter().cloned());
        if let Some(current_turn_replay_message) = current_user_replay.message.clone() {
            base_messages.push(current_turn_replay_message);
        }
        let base_tokens = estimate_messages_tokens(&base_messages);
        for _ in 0..3 {
            let summary_message = build_compaction_summary_message(&summary_text);
            let total_tokens =
                base_tokens + estimate_message_tokens(&summary_message) + request_overhead_tokens;
            if total_tokens <= limit {
                break;
            }
            let overflow = total_tokens - limit;
            let summary_tokens = approx_token_count(&summary_text);
            if summary_tokens <= 1 {
                break;
            }
            let target_tokens = (summary_tokens - overflow).max(1);
            let trimmed = trim_text_to_tokens(
                &summary_text,
                target_tokens,
                COMPACTION_TEXT_TRUNCATION_SUFFIX,
            );
            let committed_trimmed =
                clamp_committed_compaction_summary(&trimmed, COMPACTION_SUMMARY_MAX_CHARS);
            if committed_trimmed == summary_text
                || is_invalid_compaction_summary(&committed_trimmed)
            {
                break;
            }
            summary_text = committed_trimmed;
        }
        let summary_chars = summary_text.chars().count();
        let injected_summary_text = summary_text.clone();
        let mut response_payload = json!({
            "content": summary_text.clone(),
            "reasoning": "",
            "purpose": "compaction_summary",
        });
        if let Value::Object(ref mut map) = response_payload {
            insert_compaction_id(map, compaction_id_ref);
            compaction_round.insert_into(map);
        }
        emitter.emit("llm_response", response_payload).await;

        let mut rebuilt = Vec::new();
        if let Some(system_message) = replay_system_message {
            rebuilt.push(system_message);
        }
        rebuilt.push(build_compaction_summary_message(&summary_text));
        rebuilt.extend(retained_tail_messages_for_rebuilt);
        if let Some(current_turn_replay_message) = current_user_replay.message {
            rebuilt.push(current_turn_replay_message);
        }
        let mut rebuilt = self.shrink_messages_to_limit(rebuilt, message_budget);
        let guard_stats = apply_rebuilt_context_guard(
            &mut rebuilt,
            message_budget,
            compaction_profile.prefer_preserving_summary,
        );
        ensure_frozen_system_message(&mut rebuilt, system_message.as_ref(), message_budget)?;
        let rebuilt_request_debug = build_compaction_message_debug_entries(&rebuilt);
        let committed_replacement_history =
            build_committed_replacement_history_from_rebuilt(&rebuilt, current_user_already_logged);
        let replacement_history_debug =
            build_compaction_message_debug_entries(&committed_replacement_history);
        clear_retained_interaction_markers(&mut rebuilt);
        clear_compaction_inflight_markers(&mut rebuilt);
        // The compaction summary chat row below carries the committed replacement
        // history in its meta; model input is derived from ThreadLog, so no
        // separate context table write is needed.

        let rebuilt_tokens = estimate_messages_tokens(&rebuilt);
        let observed_rebuilt_tokens = 0_i64;
        let committed_replacement_history_tokens =
            estimate_messages_tokens(&committed_replacement_history);

        let mut meta = serde_json::Map::new();
        meta.insert(
            "type".to_string(),
            Value::String(COMPACTION_META_TYPE.to_string()),
        );
        meta.insert(
            "compaction_id".to_string(),
            Value::String(compaction_id.clone()),
        );
        meta.insert(
            COMPACTION_REPLACEMENT_HISTORY_META_KEY.to_string(),
            Value::Array(committed_replacement_history.clone()),
        );
        meta.insert(
            "trigger_mode".to_string(),
            Value::String(compaction_profile.trigger_mode().to_string()),
        );
        let meta_value = Value::Object(meta);
        self.ensure_not_cancelled(session_id)?;
        self.try_append_chat(
            user_id,
            session_id,
            "system",
            Some(&Value::String(summary_text.clone())),
            None,
            Some(&meta_value),
            None,
            None,
            None,
            None,
            compaction_round,
        )
        .await
        .map_err(|error| OrchestratorError::internal(error.to_string()))?;

        // Publish what this checkpoint really did, for the mind map's compaction
        // block. Nothing here can be recovered later: the next request resets
        // the provider count and the pre-compaction history is already
        // replaced. The record carries numbers and bounded excerpts only — the
        // summary stays in the checkpoint above and is read back on demand.
        //
        // `history_usage` is the provider's own count whenever the caller had
        // one (the auto path passes the persisted observation). A manual
        // compaction passes none of its own, so fall back to the thread's last
        // real observation instead of reporting a fake zero.
        let before_tokens = if history_usage > 0 {
            history_usage
        } else {
            self.workspace
                .load_session_context_tokens_async(user_id, session_id)
                .await
        };
        let committed_summary =
            crate::context_window::effective_summary_text(&committed_replacement_history);
        let checkpoint_turn_id = compaction_round
            .thread_turn_id
            .map(|turn| turn.to_string())
            .unwrap_or_default();
        let record = crate::context_window::CompactionRecord::new(
            &compaction_id,
            &checkpoint_turn_id,
            before_tokens,
            rebuilt_tokens,
            crate::context_window::compaction_source_counts(&source_messages),
            crate::context_window::compaction_source_preview(&source_messages),
            committed_summary.as_deref(),
        );
        self.workspace
            .save_compaction_display_async(user_id, session_id, record)
            .await;

        if guard_stats.applied {
            let mut guard_payload = json!({
                "stage": "context_guard",
                "summary": "Context guard trimmed oversized compaction payload.",
                "tokens_before": guard_stats.tokens_before,
                "tokens_after": guard_stats.tokens_after,
                "estimated_message_tokens": guard_stats.tokens_after,
                "request_overhead_tokens": request_overhead_tokens,
                "message_budget": message_budget,
                "current_user_replay_trimmed": current_user_message_for_history_trimmed,
                "current_user_trimmed": guard_stats.current_user_trimmed,
                "summary_trimmed": guard_stats.summary_trimmed,
                "summary_removed": guard_stats.summary_removed,
                "fallback_trim_applied": guard_stats.fallback_trim_applied,
            });
            if let Value::Object(ref mut map) = guard_payload {
                if max_context > 0 {
                    map.insert("max_context".to_string(), json!(max_context));
                }
                insert_compaction_id(map, compaction_id_ref);
                insert_compaction_trigger_mode(map, trigger_mode);
                compaction_round.insert_into(map);
            }
            emitter.emit("progress", guard_payload).await;
        }

        let mut compaction_payload_map = serde_json::Map::new();
        compaction_payload_map.insert(
            "reason".to_string(),
            Value::String(
                if should_compact_by_history {
                    "history"
                } else {
                    "overflow"
                }
                .to_string(),
            ),
        );
        compaction_payload_map.insert(
            "trigger".to_string(),
            Value::String(compaction_trigger.to_string()),
        );
        compaction_payload_map.insert(
            "status".to_string(),
            Value::String(if summary_fallback { "fallback" } else { "done" }.to_string()),
        );
        compaction_payload_map.insert("summary_fallback".to_string(), json!(summary_fallback));
        compaction_payload_map.insert(
            "duration_ms".to_string(),
            json!(compaction_started.elapsed().as_millis() as i64),
        );
        compaction_payload_map.insert(
            "summary_model_output".to_string(),
            json!(summary_model_output),
        );
        compaction_payload_map.insert("summary_text".to_string(), json!(injected_summary_text));
        compaction_payload_map.insert("fresh_memory_injected".to_string(), json!(false));
        compaction_payload_map.insert("fresh_memory_count".to_string(), json!(0));
        compaction_payload_map.insert("fresh_memory_total_count".to_string(), json!(0));
        compaction_payload_map.insert(
            "retained_user_message_count".to_string(),
            json!(retained_user_message_count),
        );
        compaction_payload_map.insert(
            "retained_user_tokens".to_string(),
            json!(retained_user_tokens),
        );
        compaction_payload_map.insert(
            "retained_interaction_message_count".to_string(),
            json!(retained_interaction_message_count),
        );
        compaction_payload_map.insert(
            "retained_tail_message_count".to_string(),
            json!(retained_tail_message_count),
        );
        compaction_payload_map.insert(
            "retained_interaction_tokens".to_string(),
            json!(retained_interaction_tokens),
        );
        compaction_payload_map.insert(
            "source_interaction_block_count".to_string(),
            json!(source_interaction_block_count),
        );
        compaction_payload_map.insert(
            "source_interaction_tokens".to_string(),
            json!(source_interaction_tokens),
        );
        summary_input_stats.insert_into(&mut compaction_payload_map);
        compaction_payload_map.insert(
            "source_interaction_messages_debug".to_string(),
            Value::Array(build_compaction_message_debug_entries(
                &source_interaction_messages,
            )),
        );
        compaction_payload_map.insert(
            "retained_tail_messages_debug".to_string(),
            Value::Array(build_compaction_message_debug_entries(
                &retained_tail_messages,
            )),
        );
        compaction_payload_map.insert(
            "retained_tail_block_count_target".to_string(),
            json!(COMPACTION_RETAINED_INTERACTION_BLOCK_COUNT),
        );
        compaction_payload_map.insert(
            "retained_tail_exchange_count_target".to_string(),
            json!(COMPACTION_RETAINED_INTERACTION_EXCHANGE_COUNT),
        );
        compaction_payload_map.insert(
            "summary_tokens".to_string(),
            json!(approx_token_count(&summary_text)),
        );
        compaction_payload_map.insert(
            "replacement_history_message_count".to_string(),
            json!(committed_replacement_history.len()),
        );
        compaction_payload_map.insert(
            "replacement_history_tokens".to_string(),
            json!(committed_replacement_history_tokens),
        );
        compaction_payload_map.insert(
            "replacement_history_debug".to_string(),
            Value::Array(replacement_history_debug),
        );
        compaction_payload_map.insert(
            "rebuilt_request_debug".to_string(),
            Value::Array(rebuilt_request_debug),
        );
        compaction_payload_map.insert("summary_chars".to_string(), json!(summary_chars));
        compaction_payload_map.insert(
            "summary_chars_limit".to_string(),
            json!(COMPACTION_SUMMARY_MAX_CHARS),
        );
        compaction_payload_map.insert("total_tokens".to_string(), json!(total_tokens));
        compaction_payload_map.insert(
            "total_tokens_after".to_string(),
            json!(observed_rebuilt_tokens),
        );
        compaction_payload_map.insert("history_usage".to_string(), json!(history_usage));
        compaction_payload_map.insert("context_tokens".to_string(), json!(history_usage));
        compaction_payload_map.insert("observed_context_tokens".to_string(), json!(history_usage));
        compaction_payload_map.insert(
            "context_tokens_after".to_string(),
            json!(observed_rebuilt_tokens),
        );
        compaction_payload_map.insert(
            "observed_context_tokens_after".to_string(),
            json!(observed_rebuilt_tokens),
        );
        compaction_payload_map.insert(
            "estimated_message_tokens".to_string(),
            json!(estimated_message_tokens),
        );
        compaction_payload_map.insert(
            "estimated_message_tokens_after".to_string(),
            json!(rebuilt_tokens),
        );
        compaction_payload_map.insert(
            "context_usage_source".to_string(),
            Value::String("provider_observed".to_string()),
        );
        compaction_payload_map.insert(
            "context_usage_source_after".to_string(),
            Value::String("unobserved_after_compaction".to_string()),
        );
        compaction_payload_map.insert(
            "persisted_context_tokens".to_string(),
            json!(persisted_context_tokens),
        );
        compaction_payload_map.insert(
            "projected_request_tokens".to_string(),
            json!(projected_request_tokens),
        );
        compaction_payload_map.insert(
            "projected_request_tokens_after".to_string(),
            json!(observed_rebuilt_tokens),
        );
        compaction_payload_map.insert(
            "request_overhead_tokens".to_string(),
            json!(request_overhead_tokens),
        );
        compaction_payload_map.insert("history_threshold".to_string(), json!(history_threshold));
        compaction_payload_map.insert("limit".to_string(), json!(limit));
        compaction_payload_map.insert(
            "presampling_limit".to_string(),
            json!(compaction_decision.presampling_limit),
        );
        compaction_payload_map.insert("message_budget".to_string(), json!(message_budget));
        compaction_payload_map.insert(
            "compaction_run_mode".to_string(),
            Value::String(compaction_profile.trigger_mode().to_string()),
        );
        compaction_payload_map.insert(
            "summary_priority".to_string(),
            Value::Bool(compaction_profile.prefer_preserving_summary),
        );
        compaction_payload_map.insert(
            "current_user_replay_mode".to_string(),
            Value::String(current_user_replay_mode.as_str().to_string()),
        );
        compaction_payload_map.insert(
            "compaction_resume_action".to_string(),
            Value::String(resume_action.as_str().to_string()),
        );
        compaction_payload_map.insert(
            "current_turn_progress_state".to_string(),
            Value::String(current_turn_progress_state.to_string()),
        );
        compaction_payload_map.insert(
            "current_turn_has_post_user_progress".to_string(),
            json!(current_turn_progress.has_post_user_messages),
        );
        compaction_payload_map.insert(
            "current_turn_has_tool_success".to_string(),
            json!(current_turn_progress.has_tool_success),
        );
        compaction_payload_map.insert(
            "current_turn_has_tool_failure".to_string(),
            json!(current_turn_progress.has_tool_failure),
        );
        compaction_payload_map.insert(
            "context_guard_applied".to_string(),
            json!(guard_stats.applied),
        );
        compaction_payload_map.insert(
            "context_guard_tokens_before".to_string(),
            json!(guard_stats.tokens_before),
        );
        compaction_payload_map.insert(
            "context_guard_tokens_after".to_string(),
            json!(guard_stats.tokens_after),
        );
        compaction_payload_map.insert(
            "context_guard_current_user_replay_trimmed".to_string(),
            json!(current_user_message_for_history_trimmed),
        );
        compaction_payload_map.insert(
            "context_guard_current_user_trimmed".to_string(),
            json!(guard_stats.current_user_trimmed),
        );
        compaction_payload_map.insert(
            "context_guard_current_user_tokens_before".to_string(),
            json!(guard_stats.current_user_tokens_before),
        );
        compaction_payload_map.insert(
            "context_guard_current_user_tokens_after".to_string(),
            json!(guard_stats.current_user_tokens_after),
        );
        compaction_payload_map.insert(
            "context_guard_summary_trimmed".to_string(),
            json!(guard_stats.summary_trimmed),
        );
        compaction_payload_map.insert(
            "context_guard_summary_tokens_before".to_string(),
            json!(guard_stats.summary_tokens_before),
        );
        compaction_payload_map.insert(
            "context_guard_summary_tokens_after".to_string(),
            json!(guard_stats.summary_tokens_after),
        );
        compaction_payload_map.insert(
            "context_guard_summary_removed".to_string(),
            json!(guard_stats.summary_removed),
        );
        compaction_payload_map.insert(
            "context_guard_fallback_trim_applied".to_string(),
            json!(guard_stats.fallback_trim_applied),
        );
        let mut compaction_payload = Value::Object(compaction_payload_map);
        if let Value::Object(ref mut map) = compaction_payload {
            if max_context > 0 {
                map.insert("max_context".to_string(), json!(max_context));
            }
            insert_compaction_id(map, compaction_id_ref);
            insert_compaction_trigger_mode(map, trigger_mode);
            if let Some(reason) = summary_fallback_reason {
                map.insert(
                    "summary_fallback_reason".to_string(),
                    Value::String(reason.to_string()),
                );
            }
            if let Some(code) = summary_failure_code {
                map.insert("summary_failure_code".to_string(), Value::String(code));
            }
            if let Some(message) = summary_failure_message {
                map.insert(
                    "summary_failure_message".to_string(),
                    Value::String(message),
                );
            }
            if let Some(retryable) = summary_failure_retryable {
                map.insert(
                    "summary_failure_retryable".to_string(),
                    Value::Bool(retryable),
                );
            }
            compaction_round.insert_into(map);
        }
        emitter.emit("compaction", compaction_payload).await;
        self.mark_session_compacted(user_id, session_id).await;

        Ok(CompactionResult::compacted(rebuilt).with_summary_speed(summary_speed))
    }

    pub(crate) async fn force_compact_session(
        &self,
        user_id: &str,
        session_id: &str,
        is_admin: bool,
        model_name: Option<&str>,
        agent_id: Option<&str>,
        agent_prompt: Option<&str>,
        preview_skill_override: Option<bool>,
        manual_user_round_override: Option<i64>,
        manage_runtime_turn: bool,
    ) -> Result<Value, OrchestratorError> {
        let (queue_tx, mut queue_rx) = mpsc::channel::<StreamSignal>(STREAM_EVENT_QUEUE_SIZE);
        let emitter = EventEmitter::new(
            session_id.to_string(),
            user_id.to_string(),
            Some(queue_tx),
            Some(self.storage.clone()),
            self.monitor.clone(),
            is_admin,
            None,
        )
        .with_committer(self.committer.clone());
        let manual_turn_started_at = std::time::Instant::now();
        let mut manual_turn_decode_speed =
            crate::core::llm_speed::TurnDecodeSpeedAccumulator::default();
        let storage = self.storage.clone();
        let owner = user_id.to_string();
        let thread = session_id.to_string();
        let (round, durable_turn) = blocking::run_db("compaction.turn_identity", move || {
            let round = match manual_user_round_override {
                Some(round) => round,
                None => storage.latest_thread_user_round_by_session(&thread)?,
            };
            Ok((round, storage.find_thread_turn_id(&owner, &thread, round)?))
        })
        .await
        .map_err(|err| OrchestratorError::internal(err.to_string()))?;
        let mut lifecycle_round_info = RoundInfo::user_only(round);
        if let Some(turn) = durable_turn.as_deref() {
            emitter.bind_turn(turn, round);
            lifecycle_round_info.thread_turn_id = uuid::Uuid::parse_str(turn).ok();
            if manage_runtime_turn {
                self.committer
                    .update_turn(user_id, session_id, turn, "running", "", &json!({}))
                    .await
                    .map_err(|err| OrchestratorError::internal(err.to_string()))?;
                let _ = self
                    .committer
                    .append_item(
                        user_id,
                        &json!({
                            "session_id":session_id, "turn_id":turn,
                            // Assistant text identities are stable per model round.
                            // `/compact` is its own assistant response, so it uses
                            // the first text identity of its command turn too.
                            "item_id":format!("{turn}:text-1"),
                            "kind":"assistant_message", "role":"assistant", "status":"running",
                            "user_round":round, "model_round":1, "content":"",
                            "meta":{"type":"manual_compaction_marker","manual_compaction":true,"status":"running"}
                        }),
                    )
                    .await
                    .map_err(|err| OrchestratorError::internal(err.to_string()))?;
            }
        }
        let active_turn_id = if manage_runtime_turn {
            let active_turn = self.active_turns.begin_turn(session_id);
            let turn_id = active_turn.turn_id.clone();
            self.emit_thread_runtime_update(
                &emitter,
                lifecycle_round_info,
                self.thread_runtime.begin_turn(session_id, &turn_id),
            )
            .await;
            Some(turn_id)
        } else {
            None
        };

        let config = self.resolve_config(None).await;
        let (_llm_name, llm_config) = match self.resolve_llm_config(&config, model_name) {
            Ok(value) => value,
            Err(err) => {
                if manage_runtime_turn {
                    self.append_manual_compaction_transcript(
                        user_id,
                        session_id,
                        lifecycle_round_info,
                        "failed",
                        None,
                        None,
                        self.manual_compaction_message_stats(
                            &emitter,
                            is_admin,
                            &manual_turn_decode_speed,
                            manual_turn_started_at.elapsed().as_secs_f64(),
                        ),
                    )
                    .await;

                    self.emit_manual_compaction_failure(&emitter, lifecycle_round_info, &err)
                        .await;
                    self.finish_manual_compaction_turn(
                        user_id,
                        session_id,
                        active_turn_id.as_deref(),
                        &emitter,
                        lifecycle_round_info,
                        Err(&err),
                    )
                    .await;
                    emitter.finish().await;
                }
                return Err(err);
            }
        };
        // A provider-reported window limit belongs to this thread, not to the
        // next live turn: the manual summary must honor it too, otherwise it
        // can replay a prefix the provider has already refused to accept.
        let context_window_limit_hint = self
            .workspace
            .load_session_context_limit_hint_async(user_id, session_id)
            .await;
        let llm_config = super::execute_support::apply_context_window_limit_hint(
            &llm_config,
            context_window_limit_hint,
        );
        let skills_snapshot = self.skills.read().await.clone();
        let user_tool_bindings =
            self.user_tool_manager
                .build_bindings(&config, &skills_snapshot, user_id);
        let allowed_tool_names = self.filter_tools_for_model_capability(
            self.resolve_allowed_tool_names(
                &config,
                &[],
                &skills_snapshot,
                Some(&user_tool_bindings),
            ),
            Some(&llm_config),
        );
        let preview_skill = preview_skill_override.unwrap_or_else(|| {
            agent_id
                .and_then(|id| self.storage.get_user_agent(user_id, id).ok().flatten())
                .map(|record| record.preview_skill)
                .unwrap_or(false)
        });
        let allowed_tool_names =
            self.apply_preview_skill_tool_policy(allowed_tool_names, preview_skill);
        let tool_call_mode = self
            .resolve_frozen_session_tool_call_mode(user_id, session_id, &llm_config)
            .await
            .map_err(|error| OrchestratorError::internal(error.to_string()))?;
        let workspace_id = self.resolve_workspace_id(user_id, agent_id, None, None);
        let system_prompt = self
            .resolve_session_prompt(
                &config,
                None,
                &allowed_tool_names,
                tool_call_mode,
                &skills_snapshot,
                Some(&user_tool_bindings),
                user_id,
                &workspace_id,
                session_id,
                None,
                agent_id,
                is_admin,
                agent_prompt,
                preview_skill,
                None,
                None,
            )
            .await
            .map_err(|error| OrchestratorError::internal(error.to_string()))?;

        // SessionMeta must be frozen before materializing the accepted command.
        // Persist its turn boundary and input before the checkpoint/result so
        // the durable timeline and duration start at execution admission.
        if let Some(turn) = durable_turn.as_deref() {
            self.committer
                .begin_turn(
                    user_id,
                    session_id,
                    turn,
                    llm_config.model.as_deref().unwrap_or_default(),
                )
                .await
                .map_err(|error| OrchestratorError::internal(error.to_string()))?;
        }

        let context_manager = ContextManager;
        let mut messages = vec![json!({ "role": "system", "content": system_prompt })];
        let history_messages = self
            .thread_store
            .model_messages(
                &wunder_core::thread_store::ThreadId::new(session_id)
                    .map_err(|error| OrchestratorError::internal(error.to_string()))?,
                None,
            )
            .await
            .map_err(|error| OrchestratorError::internal(error.to_string()))?
            .iter()
            .filter_map(|item| crate::services::history::build_message_from_item(item, true))
            .collect::<Vec<_>>();
        messages.extend(history_messages);
        let messages = context_manager.normalize_messages(messages);
        let manual_round_info = lifecycle_round_info;

        if let Err(err) = self.ensure_not_cancelled(session_id) {
            if manage_runtime_turn {
                self.append_manual_compaction_result(
                    user_id,
                    session_id,
                    manual_round_info,
                    "cancelled",
                    None,
                    None,
                    self.manual_compaction_message_stats(
                        &emitter,
                        is_admin,
                        &manual_turn_decode_speed,
                        manual_turn_started_at.elapsed().as_secs_f64(),
                    ),
                )
                .await;

                self.emit_manual_compaction_failure(&emitter, manual_round_info, &err)
                    .await;
                self.finish_manual_compaction_turn(
                    user_id,
                    session_id,
                    active_turn_id.as_deref(),
                    &emitter,
                    manual_round_info,
                    Err(&err),
                )
                .await;
                emitter.finish().await;
            }
            return Err(err);
        }

        // Replay the thread's frozen tool definitions instead of a bare
        // message list: the summary request then shares the provider prefix it
        // is summarizing, and the rebuilt budget charges the same envelope the
        // next live request will carry.
        let frozen_tools = self.frozen_session_tool_payload(user_id, session_id);
        let tools_payload = frozen_tools.as_deref();
        let request_overhead_tokens = super::request_budget::tools_tokens(tools_payload);
        let messages = match self
            .maybe_compact_messages(
                &config,
                &llm_config,
                user_id,
                agent_id,
                session_id,
                is_admin,
                manual_round_info,
                messages,
                &emitter,
                "",
                0,
                request_overhead_tokens,
                true,
                false,
                // Manual compaction replays no current-user row at all
                // (`exclude_current_user` is false), so nothing is logged for
                // this checkpoint to duplicate.
                false,
                CompactionRunMode::Manual,
                tools_payload,
            )
            .await
        {
            Ok(result) => {
                manual_turn_decode_speed.record_summary(&result.summary_speed);
                result.messages
            }
            Err(err) => {
                if manage_runtime_turn {
                    self.append_manual_compaction_result(
                        user_id,
                        session_id,
                        manual_round_info,
                        if err.code() == "CANCELLED" {
                            "cancelled"
                        } else {
                            "failed"
                        },
                        None,
                        None,
                        self.manual_compaction_message_stats(
                            &emitter,
                            is_admin,
                            &manual_turn_decode_speed,
                            manual_turn_started_at.elapsed().as_secs_f64(),
                        ),
                    )
                    .await;
                }
                self.emit_manual_compaction_failure(&emitter, manual_round_info, &err)
                    .await;
                if manage_runtime_turn {
                    self.finish_manual_compaction_turn(
                        user_id,
                        session_id,
                        active_turn_id.as_deref(),
                        &emitter,
                        manual_round_info,
                        Err(&err),
                    )
                    .await;
                }
                emitter.finish().await;
                return Err(err);
            }
        };
        if let Err(err) = self.ensure_not_cancelled(session_id) {
            if manage_runtime_turn {
                self.append_manual_compaction_result(
                    user_id,
                    session_id,
                    manual_round_info,
                    "cancelled",
                    None,
                    None,
                    self.manual_compaction_message_stats(
                        &emitter,
                        is_admin,
                        &manual_turn_decode_speed,
                        manual_turn_started_at.elapsed().as_secs_f64(),
                    ),
                )
                .await;
            }
            self.emit_manual_compaction_failure(&emitter, manual_round_info, &err)
                .await;
            if manage_runtime_turn {
                self.finish_manual_compaction_turn(
                    user_id,
                    session_id,
                    active_turn_id.as_deref(),
                    &emitter,
                    manual_round_info,
                    Err(&err),
                )
                .await;
            }
            emitter.finish().await;
            return Err(err);
        }
        let messages = context_manager.normalize_messages(messages);
        // The rebuilt history is smaller, not empty. Publishing the unobserved
        // zero here drew 0 / max on every context gauge right after `/compact`,
        // and that false zero even became the response's `final_context_tokens`,
        // so clients only recovered on the next provider count. Report what the
        // rebuilt request actually measures, including its frozen tools. The
        // next live request will provide the provider's own count.
        let rebuilt_request_tokens = super::request_budget::estimate_request_tokens(
            &self.build_chat_messages(&messages),
            tools_payload,
        );
        let context_tokens = rebuilt_request_tokens;
        // Accounting stays "no provider observation": occupancy is a local
        // measurement until the next request reports the exact prompt size.
        self.workspace
            .save_session_context_tokens_async(user_id, session_id, 0)
            .await;
        let mut context_payload = json!({
            "context_tokens": context_tokens,
            "context_occupancy_tokens": context_tokens,
            "observed_context_tokens": 0,
            "context_usage_source": "rebuilt_history_projection",
            "message_count": messages.len(),
        });
        if let Value::Object(ref mut map) = context_payload {
            insert_compaction_trigger_mode(map, Some("manual"));
            manual_round_info.insert_into(map);
        }
        emitter.emit("context_usage", context_payload).await;
        let mut compaction_payload: Option<Value> = None;
        let mut final_context_payload: Option<Value> = None;
        while let Ok(signal) = queue_rx.try_recv() {
            let StreamSignal::Event(event) = signal else {
                continue;
            };
            let payload = event
                .data
                .get("data")
                .cloned()
                .unwrap_or_else(|| event.data.clone());
            match event.event.as_str() {
                "compaction" => compaction_payload = Some(payload),
                "context_usage" => final_context_payload = Some(payload),
                _ => {}
            }
        }

        // Materialize the compaction result as an assistant bubble belonging
        // to the same `/compact` user round. It is intentionally excluded from
        // the next model context by `HistoryManager`, but remains in the
        // durable transcript after refresh and thread switching.
        if manage_runtime_turn {
            if let Some(compaction) = compaction_payload.as_ref().and_then(Value::as_object) {
                let summary = compaction
                    .get("summary_text")
                    .or_else(|| compaction.get("summary_model_output"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .unwrap_or("Context compaction completed.");
                self.append_manual_compaction_result(
                    user_id,
                    session_id,
                    manual_round_info,
                    compaction
                        .get("status")
                        .and_then(Value::as_str)
                        .unwrap_or("done"),
                    Some(summary),
                    compaction.get("compaction_id"),
                    self.manual_compaction_message_stats(
                        &emitter,
                        is_admin,
                        &manual_turn_decode_speed,
                        manual_turn_started_at.elapsed().as_secs_f64(),
                    ),
                )
                .await;
            } else {
                self.append_manual_compaction_result(
                    user_id,
                    session_id,
                    manual_round_info,
                    "failed",
                    None,
                    None,
                    self.manual_compaction_message_stats(
                        &emitter,
                        is_admin,
                        &manual_turn_decode_speed,
                        manual_turn_started_at.elapsed().as_secs_f64(),
                    ),
                )
                .await;
            }
        }

        if manage_runtime_turn {
            self.finish_manual_compaction_turn(
                user_id,
                session_id,
                active_turn_id.as_deref(),
                &emitter,
                manual_round_info,
                Ok(()),
            )
            .await;
        }
        emitter.finish().await;

        let mut response_payload = compaction_payload.unwrap_or_else(|| {
            json!({
                "status": "done",
            })
        });
        if let (Some(response_obj), Some(context_obj)) = (
            response_payload.as_object_mut(),
            final_context_payload.as_ref().and_then(Value::as_object),
        ) {
            if let Some(context_tokens) = context_obj.get("context_tokens").and_then(Value::as_i64)
            {
                response_obj.insert("final_context_tokens".to_string(), json!(context_tokens));
            }
            if let Some(max_context) = context_obj.get("max_context").and_then(Value::as_i64) {
                response_obj.insert("max_context".to_string(), json!(max_context));
            }
            if let Some(message_count) = context_obj.get("message_count").and_then(Value::as_i64) {
                response_obj.insert("message_count".to_string(), json!(message_count));
            }
        }

        Ok(response_payload)
    }

    async fn append_manual_compaction_result(
        &self,
        user_id: &str,
        session_id: &str,
        round_info: RoundInfo,
        status: &str,
        summary: Option<&str>,
        compaction_id: Option<&Value>,
        message_stats: Value,
    ) {
        let status = match status.trim() {
            "cancelled" | "canceled" => "cancelled",
            "failed" | "error" => "failed",
            _ => "done",
        };
        let content = summary
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(match status {
                "cancelled" => "Context compaction cancelled.",
                "failed" => "Context compaction failed.",
                _ => "Context compaction completed.",
            });
        let mut marker_meta = serde_json::Map::new();
        marker_meta.insert(
            "type".to_string(),
            Value::String("manual_compaction_marker".to_string()),
        );
        marker_meta.insert("manual_compaction".to_string(), Value::Bool(true));
        marker_meta.insert(
            "trigger_mode".to_string(),
            Value::String("manual".to_string()),
        );
        marker_meta.insert("status".to_string(), Value::String(status.to_string()));
        marker_meta.insert("message_stats".to_string(), message_stats);
        if let Some(compaction_id) = compaction_id {
            marker_meta.insert("compaction_id".to_string(), compaction_id.clone());
        }
        round_info.insert_into(&mut marker_meta);
        if let Some(turn) = round_info.thread_turn_id {
            let payload = json!({
                "session_id":session_id, "turn_id":turn.to_string(),
                "item_id":format!("{turn}:text-1"),
                "kind":"assistant_message", "role":"assistant",
                "status":if status == "done" { "completed" } else { status },
                "user_round":round_info.user_round, "model_round":1, "content":content, "meta":marker_meta
            });
            if let Err(err) = self.committer.append_item(user_id, &payload).await {
                warn!("persist manual compaction result failed: {err}");
            }
        }
    }

    async fn append_manual_compaction_transcript(
        &self,
        user_id: &str,
        session_id: &str,
        round_info: RoundInfo,
        status: &str,
        summary: Option<&str>,
        compaction_id: Option<&Value>,
        message_stats: Value,
    ) {
        self.append_manual_compaction_result(
            user_id,
            session_id,
            round_info,
            status,
            summary,
            compaction_id,
            message_stats,
        )
        .await;
    }

    fn manual_compaction_message_stats(
        &self,
        emitter: &EventEmitter,
        is_admin: bool,
        turn_decode_speed: &crate::core::llm_speed::TurnDecodeSpeedAccumulator,
        interaction_duration_s: f64,
    ) -> Value {
        let usage = emitter.accumulated_usage();
        build_persisted_message_stats(
            &usage,
            &usage,
            Some(0),
            turn_decode_speed,
            interaction_duration_s,
            emitter.accumulated_model_requests(),
            emitter.accumulated_billable_account_credits(is_admin),
            0,
        )
    }

    async fn emit_manual_compaction_failure(
        &self,
        emitter: &EventEmitter,
        round_info: RoundInfo,
        err: &OrchestratorError,
    ) {
        let status = if err.code() == "CANCELLED" {
            "cancelled"
        } else {
            "failed"
        };
        let mut compaction_payload = json!({
            "stage": "manual_compaction",
            "reason": "manual",
            "trigger": "force",
            "trigger_mode": "manual",
            "status": status,
            "error_code": err.code(),
            "error_message": err.message(),
            // Keep the numbers that made it fail; without them the record only
            // says "failed" and the budget has to be re-derived by hand.
            "error_detail": err.detail(),
        });
        if let Value::Object(ref mut map) = compaction_payload {
            round_info.insert_into(map);
        }
        emitter.emit("compaction", compaction_payload).await;
    }

    async fn finish_manual_compaction_turn(
        &self,
        user_id: &str,
        session_id: &str,
        turn_id: Option<&str>,
        emitter: &EventEmitter,
        round_info: RoundInfo,
        outcome: Result<(), &OrchestratorError>,
    ) {
        let round_usage = emitter.accumulated_usage();
        // 手动压缩成功后、结清前停止可能已被受理：结清前再过一次取消闸
        // （llm.rs:330-343），已取消的执行不得按完成结清。
        let ensure_cancel_error;
        let persist_rejected_cancel;
        let mut outcome = outcome;
        if outcome.is_ok() {
            if let Err(err) = self.ensure_not_cancelled(session_id) {
                ensure_cancel_error = err;
                outcome = Err(&ensure_cancel_error);
            }
        }
        if let Some(turn) = round_info.thread_turn_id {
            let status = match outcome {
                Ok(()) => "completed",
                Err(err) => turn_terminal_status_for_error(err),
            };
            match self
                .committer
                .update_turn(
                    user_id,
                    session_id,
                    &turn.to_string(),
                    status,
                    "",
                    &json!({"status":status,"stop_reason":"manual_compaction"}),
                )
                .await
            {
                Ok(true) => {}
                // 控制面拒绝完成写入即轮次已被取消结清（thread_admission.rs:622-635
                // 终态不可逆）：改按取消语义结清，并尽力把轮次落为 cancelled。
                Ok(false) => {
                    if status == "completed" {
                        persist_rejected_cancel =
                            OrchestratorError::cancelled(i18n::t("error.session_cancelled"));
                        outcome = Err(&persist_rejected_cancel);
                        if let Err(err) = self
                            .committer
                            .update_turn(
                                user_id,
                                session_id,
                                &turn.to_string(),
                                "cancelled",
                                "",
                                &json!({"status":"cancelled","stop_reason":"manual_compaction"}),
                            )
                            .await
                        {
                            warn!("persist compaction cancel settlement failed: {err}");
                        }
                    }
                }
                Err(err) => warn!("persist compaction terminal failed: {err}"),
            }
        }
        match outcome {
            Ok(()) => {
                emit_turn_terminal_event(
                    emitter,
                    round_info,
                    TurnTerminalEvent {
                        status: "completed",
                        stop_reason: Some("manual_compaction"),
                        round_usage: Some(&round_usage),
                        error: None,
                        waiting_for_user_input: false,
                        stop_meta: None,
                    },
                )
                .await;
            }
            Err(err) => {
                emit_turn_terminal_event(
                    emitter,
                    round_info,
                    TurnTerminalEvent {
                        status: turn_terminal_status_for_error(err),
                        stop_reason: None,
                        round_usage: Some(&round_usage),
                        error: Some(err),
                        waiting_for_user_input: false,
                        stop_meta: None,
                    },
                )
                .await;
            }
        }
        if let Some(active_turn_id) = turn_id {
            self.finish_active_turn(
                session_id,
                active_turn_id,
                emitter,
                round_info,
                ThreadRuntimeStatus::Idle,
            )
            .await;
        }
        match outcome {
            Ok(()) => self.monitor.mark_finished(session_id),
            Err(err) if err.code() == "CANCELLED" => {
                let cancel_source = err
                    .detail()
                    .and_then(|detail| detail.get("cancel_source"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|value| !value.is_empty());
                if let Some(cancel_source) = cancel_source {
                    self.monitor
                        .mark_cancelled_with_source(session_id, cancel_source);
                } else {
                    self.monitor.mark_cancelled(session_id);
                }
            }
            Err(err) => self.monitor.mark_error(session_id, err.message()),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn append_memory_prompt(
        &self,
        user_id: &str,
        agent_id: Option<&str>,
        prompt: String,
        session_id: Option<&str>,
        round_id: Option<&str>,
        query_text: Option<&str>,
    ) -> String {
        if prompt.trim().is_empty() {
            return prompt;
        }

        fn collapse_blank_lines(text: &str) -> String {
            let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
            let mut out = String::with_capacity(normalized.len());
            let mut run = 0usize;
            for ch in normalized.chars() {
                if ch == '\n' {
                    run = run.saturating_add(1);
                    if run <= 2 {
                        out.push('\n');
                    }
                } else {
                    run = 0;
                    out.push(ch);
                }
            }
            out.trim().to_string()
        }
        let prompt = strip_existing_memory_block_text(&prompt);
        let placeholder = crate::prompting::SYSTEM_PROMPT_MEMORY_PLACEHOLDER;
        let has_placeholder = prompt.contains(placeholder);
        let config = self.config_store.get().await;
        let fragment_store =
            crate::services::memory_fragments::MemoryFragmentStore::new(self.storage.clone());
        let inventory = fragment_store
            .recall_for_prompt_inventory(
                Some(&config),
                user_id,
                agent_id,
                session_id,
                round_id,
                query_text,
                Some(PROMPT_MEMORY_RECALL_LIMIT),
            )
            .await;
        let block = fragment_store.build_prompt_block(&inventory.hits, inventory.total_available);

        if has_placeholder {
            let replacement = block.trim();
            let updated = if replacement.is_empty() {
                prompt.replace(placeholder, "")
            } else {
                prompt.replace(placeholder, replacement)
            };
            return collapse_blank_lines(&updated);
        }

        if block.is_empty() {
            return prompt;
        }
        format!("{}\n\n{}", prompt.trim_end(), block)
    }

    pub(super) fn spawn_auto_memory_extraction(
        &self,
        user_id: &str,
        agent_id: Option<&str>,
        session_id: &str,
        round_id: Option<&str>,
        question: &str,
        answer: &str,
        llm_config: LlmModelConfig,
    ) {
        let storage = self.storage.clone();
        let config_store = self.config_store.clone();
        let http = self.http.clone();
        let language = i18n::get_language();
        let user_id = user_id.trim().to_string();
        let agent_id = agent_id
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        let session_id = session_id.trim().to_string();
        let round_id = round_id
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        let question = question.trim().to_string();
        let answer = answer.trim().to_string();

        // Auto extraction is strictly opt-in per agent. It never mutates the
        // frozen system prompt of the current thread; it only writes long-term memories.
        long_task::spawn("orchestrator.memory.auto_extract", async move {
            i18n::with_language(language, async move {
                let enabled_storage = storage.clone();
                let enabled_user_id = user_id.clone();
                let enabled_agent_id = agent_id.clone();
                let enabled = match blocking::run_db("orchestrator.memory.auto_extract.enabled", move || {
                    Ok(crate::services::memory_agent_settings::AgentMemorySettingsService::new(
                        enabled_storage,
                    )
                    .auto_extract_enabled(&enabled_user_id, enabled_agent_id.as_deref()))
                })
                .await
                {
                    Ok(value) => value,
                    Err(err) => {
                        tracing::warn!(
                            target: "wunder_server",
                            user_id = %user_id,
                            agent_id = %agent_id.as_deref().unwrap_or("__default__"),
                            session_id = %session_id,
                            "auto memory extraction settings check failed: {err}"
                        );
                        return;
                    }
                };
                if !enabled {
                    return;
                }

                let prep_storage = storage.clone();
                let prep_user_id = user_id.clone();
                let prep_agent_id = agent_id.clone();
                let prep_session_id = session_id.clone();
                let prep_round_id = round_id.clone();
                let prep_question = question.clone();
                let prep_answer = answer.clone();
                let prepared = match blocking::run_db("orchestrator.memory.auto_extract.prepare", move || {
                    let service = crate::services::memory_auto_extract::MemoryAutoExtractService::new(prep_storage);
                    let window = service.build_recent_user_window(&prep_user_id, &prep_session_id, &prep_question);
                    let mut job = service.queue_turn_job(
                        &prep_user_id,
                        prep_agent_id.as_deref(),
                        &prep_session_id,
                        prep_round_id.as_deref(),
                        &prep_question,
                        &prep_answer,
                        &window,
                    )?;
                    service.mark_job_running(&mut job)?;
                    Ok::<_, anyhow::Error>((window, job))
                })
                .await
                {
                    Ok(result) => result,
                    Err(err) => {
                        tracing::warn!(
                            target: "wunder_server",
                            user_id = %user_id,
                            agent_id = %agent_id.as_deref().unwrap_or("__default__"),
                            session_id = %session_id,
                            "auto memory extraction job init failed: {err}"
                        );
                        return;
                    }
                };
                let (window, mut job) = prepared;

                let config = config_store.get().await;
                let prompt = crate::services::prompting::read_prompt_template_from_active_pack(
                    &config,
                    Path::new("prompts/memory_auto_extract.txt"),
                );
                let prompt = if prompt.trim().is_empty() {
                    default_auto_memory_extract_prompt().to_string()
                } else {
                    prompt.trim().to_string()
                };

                let mut extract_config = llm_config.clone();
                extract_config.max_rounds = Some(1);
                extract_config.temperature = Some(0.1);
                extract_config.stream = Some(false);
                extract_config.stream_include_usage = Some(false);

                if !is_llm_configured(&extract_config) {
                    let finalize_storage = storage.clone();
                    let finalize_job = job.clone();
                    let _ = blocking::run_db("orchestrator.memory.auto_extract.unconfigured", move || {
                        let mut job = finalize_job;
                        crate::services::memory_auto_extract::MemoryAutoExtractService::new(finalize_storage)
                            .finish_job_failed(&mut job, "memory auto extraction llm is not configured");
                        Ok(())
                    })
                    .await;
                    tracing::warn!(
                        target: "wunder_server",
                        user_id = %user_id,
                        agent_id = %agent_id.as_deref().unwrap_or("__default__"),
                        session_id = %session_id,
                        "auto memory extraction skipped because llm is not configured"
                    );
                    return;
                }

                let request_text = build_auto_memory_extract_request(&question, &answer, &window);
                let messages = vec![
                    ChatMessage {
                        role: "system".to_string(),
                        content: json!(prompt),
                        reasoning_content: None,
                        anthropic_thinking_blocks: None,
                        responses_reasoning: None,
                        tool_calls: None,
                        tool_call_id: None,
                    },
                    ChatMessage {
                        role: "user".to_string(),
                        content: json!(request_text),
                        reasoning_content: None,
                        anthropic_thinking_blocks: None,
                        responses_reasoning: None,
                        tool_calls: None,
                        tool_call_id: None,
                    },
                ];
                let client = build_llm_client(&extract_config, http.clone());
                let raw_output = match client.complete(&messages).await {
                    Ok(response) => response.content,
                    Err(err) => {
                        let finalize_storage = storage.clone();
                        let finalize_job = job.clone();
                        let error_message = err.to_string();
                        let _ = blocking::run_db("orchestrator.memory.auto_extract.llm_failed", move || {
                            let mut job = finalize_job;
                            crate::services::memory_auto_extract::MemoryAutoExtractService::new(finalize_storage)
                                .finish_job_failed(&mut job, &error_message);
                            Ok(())
                        })
                        .await;
                        tracing::warn!(
                            target: "wunder_server",
                            user_id = %user_id,
                            agent_id = %agent_id.as_deref().unwrap_or("__default__"),
                            session_id = %session_id,
                            "auto memory extraction llm call failed: {err}"
                        );
                        return;
                    }
                };

                let apply_storage = storage.clone();
                let apply_user_id = user_id.clone();
                let apply_agent_id = agent_id.clone();
                let apply_session_id = session_id.clone();
                let apply_round_id = round_id.clone();
                let apply_output = raw_output.clone();
                match blocking::run_db("orchestrator.memory.auto_extract.apply", move || {
                    let service = crate::services::memory_auto_extract::MemoryAutoExtractService::new(apply_storage);
                    let run = (|| -> anyhow::Result<(crate::services::memory_auto_extract::MemoryAutoExtractOutcome, usize)> {
                        let items = crate::services::memory_auto_extract::MemoryAutoExtractService::parse_llm_response(&apply_output)?;
                        let extracted_count = items.len();
                        let outcome = service.apply_llm_candidates(
                            &apply_user_id,
                            apply_agent_id.as_deref(),
                            &apply_session_id,
                            apply_round_id.as_deref(),
                            items,
                        )?;
                        Ok((outcome, extracted_count))
                    })();
                    match run {
                        Ok((outcome, extracted_count)) => {
                            service.finish_job_success(&mut job, &outcome, extracted_count)?;
                            Ok::<_, anyhow::Error>(outcome)
                        }
                        Err(err) => {
                            service.finish_job_failed(&mut job, &err.to_string());
                            Err(err)
                        }
                    }
                })
                .await
                {
                    Ok(outcome) => {
                        tracing::debug!(
                            target: "wunder_server",
                            user_id = %user_id,
                            agent_id = %agent_id.as_deref().unwrap_or("__default__"),
                            session_id = %session_id,
                            created = outcome.created,
                            updated = outcome.updated,
                            skipped = outcome.skipped,
                            "auto memory extraction finished"
                        );
                    }
                    Err(err) => {
                        tracing::warn!(
                            target: "wunder_server",
                            user_id = %user_id,
                            agent_id = %agent_id.as_deref().unwrap_or("__default__"),
                            session_id = %session_id,
                            "auto memory extraction failed: {err}"
                        );
                    }
                }
            }).await;
        });
    }

    pub(super) fn build_compaction_user_content(&self, messages: &[Value]) -> String {
        let separator = i18n::prompt_t("memory.summary.role.separator");
        let user_label = i18n::prompt_t("memory.summary.role.user");
        let assistant_label = i18n::prompt_t("memory.summary.role.assistant");
        let mut lines: Vec<String> = Vec::new();
        for message in messages {
            let Some(obj) = message.as_object() else {
                continue;
            };
            let role = obj.get("role").and_then(Value::as_str).unwrap_or("").trim();
            if role.is_empty() {
                continue;
            }
            // A summary or continuation from an earlier compaction is engine
            // text, not something a person said. Feeding it into the next
            // summary transcript would present the previous note as the
            // current request and copy its boilerplate into the new summary.
            // Only explicit provenance counts here: a person may type text that
            // looks like a compaction heading, and dropping it would silently
            // lose their words from the transcript.
            if is_compaction_generated_message(message) {
                continue;
            }
            let content =
                self.extract_memory_summary_text(obj.get("content").unwrap_or(&Value::Null));
            if content.is_empty() {
                continue;
            }
            let label = if role == "user" {
                user_label.as_str()
            } else if role == "assistant" {
                assistant_label.as_str()
            } else {
                role
            };
            lines.push(format!("{label}{separator}{content}"));
        }
        lines.join("\n").trim().to_string()
    }

    pub(super) fn extract_memory_summary_text(&self, content: &Value) -> String {
        extract_memory_summary_text_value(content)
    }

    pub(super) fn is_observation_message(role: &str, content: &Value) -> bool {
        if role != "user" {
            return false;
        }
        let Value::String(text) = content else {
            return false;
        };
        text.starts_with(OBSERVATION_PREFIX)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ensure_frozen_system_message_folds_retained_system_block() {
        let frozen = json!({ "role": "system", "content": "frozen prompt" });
        let mut messages = vec![
            json!({ "role": "system", "content": "frozen prompt" }),
            json!({ "role": "system", "content": "artifact index" }),
            json!({ "role": "user", "content": "question" }),
        ];

        ensure_frozen_system_message(&mut messages, Some(&frozen), 1_000_000)
            .expect("frozen prompt fits");

        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0]["role"], json!("system"));
        assert_eq!(
            messages[0]["content"],
            json!("frozen prompt\n\nartifact index")
        );
        assert_eq!(messages[1]["content"], json!("question"));
    }

    #[test]
    fn ensure_frozen_system_message_keeps_folded_head_when_trimming() {
        let frozen = json!({ "role": "system", "content": "frozen prompt" });
        let mut messages = vec![
            json!({ "role": "system", "content": "frozen prompt" }),
            json!({ "role": "system", "content": "artifact index" }),
            json!({ "role": "user", "content": "x".repeat(4000) }),
        ];

        ensure_frozen_system_message(&mut messages, Some(&frozen), 200).expect("trimmed to budget");

        assert_eq!(
            messages[0]["content"],
            json!("frozen prompt\n\nartifact index")
        );
        assert!(messages
            .iter()
            .skip(1)
            .all(|message| message["role"] != json!("system")));
    }
}
