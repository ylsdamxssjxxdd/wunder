use super::execute_support::normalize_terminal_final_response;
use super::stream_timeout::StreamActivity;
use futures::future::BoxFuture;

pub(super) type DiveToolCallback<'a> = dyn FnMut(Value) -> BoxFuture<'a, Result<()>> + Send + 'a;
use super::*;
use crate::core::llm_speed::LlmSpeedSummary;
use crate::services::llm::output::OutputDiagnostics;
use sha2::{Digest, Sha256};

#[derive(Default)]
struct OutputTiming {
    first_output_at: Option<Instant>,
    last_output_at: Option<Instant>,
    first_content_at: Option<Instant>,
    last_content_at: Option<Instant>,
    /// Hidden reasoning window: the collapsed thinking row reports how long it
    /// thought, so the span is measured on its own instead of reusing the
    /// answer decode interval.
    first_reasoning_at: Option<Instant>,
    last_reasoning_at: Option<Instant>,
    output_chunk_count: u64,
    /// 可见正文的 chunk 数。只有一个 chunk 时没有可测量的解码区间：
    /// `last_content_at - first_content_at` 只是事件处理耗时，不能当成生成耗时。
    content_chunk_count: u64,
    content_delta_chars: usize,
    reasoning_delta_chars: usize,
    max_chunk_gap_s: f64,
}

struct ChatMessageRepairReport {
    messages: Vec<ChatMessage>,
    repair: Option<Value>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum LlmFailureKind {
    Other,
    ContextWindow,
    /// provider 明确无法读取图片输入。不是临时故障，重试同样的带图请求毫无
    /// 意义；执行器会改用纯文本降级版本再发一次。
    ImageUnsupported,
    /// 模型/网关没有产出完整、可解析的工具调用。重试同一份请求通常仍会失败，
    /// 而且会让用户等满整段退避时间；按不可重试的协议错误直接落地。
    ToolProtocol,
    Unavailable,
    Permanent,
}

const LLM_UNAVAILABLE_MIN_RETRIES: u32 = 5;
const LLM_UNAVAILABLE_RETRY_DELAYS_MS: [u64; 5] = [1_200, 3_000, 6_000, 12_000, 20_000];
const DEFAULT_LLM_MAX_ATTEMPTS: u32 = 2;
/// 可见正文的可测量解码窗口下限。低于 20ms 的跨度多半来自网关把整段响应
/// 缓冲后一次性分片下发，按它计算 t/s 会得到数量级失真的速度。
const MIN_DECODE_MEASURE_S: f64 = 0.02;
/// Synthetic-fault retry policy for the virtual (simulated) provider. Kept short
/// so a simulated hiccup resolves quickly while a persistent fault still
/// surfaces as `llm_unavailable` after the final attempt.
const VIRTUAL_MAX_ATTEMPTS: u32 = 3;
const VIRTUAL_RETRY_DELAYS_MS: [u64; 3] = [300, 800, 1_500];

impl OutputTiming {
    fn mark_output(&mut self, now: Instant, content_delta_len: usize, reasoning_delta_len: usize) {
        if content_delta_len > 0 {
            self.first_content_at.get_or_insert(now);
            self.last_content_at = Some(now);
            self.content_chunk_count = self.content_chunk_count.saturating_add(1);
        }
        if content_delta_len == 0 && reasoning_delta_len == 0 {
            return;
        }
        if reasoning_delta_len > 0 {
            self.first_reasoning_at.get_or_insert(now);
            self.last_reasoning_at = Some(now);
        }
        if self.first_output_at.is_none() {
            self.first_output_at = Some(now);
        }
        if let Some(previous) = self.last_output_at {
            self.max_chunk_gap_s = self
                .max_chunk_gap_s
                .max(now.saturating_duration_since(previous).as_secs_f64());
        }
        self.last_output_at = Some(now);
        self.output_chunk_count = self.output_chunk_count.saturating_add(1);
        self.content_delta_chars = self.content_delta_chars.saturating_add(content_delta_len);
        self.reasoning_delta_chars = self
            .reasoning_delta_chars
            .saturating_add(reasoning_delta_len);
    }

    /// 可见正文的可测量解码区间。
    ///
    /// 只有单个 content chunk 时，`last - first` 只是事件到达的瞬时差（实测
    /// 约 0.3ms），用它算 t/s 会得到十万级假速度；宁可返回 None 让界面不显示，
    /// 也不能把事件处理耗时当成模型生成耗时。两个 chunk 但间隔过短（网关把
    /// 整段响应一次性缓冲后分片下发）同样视为不可测量。
    fn measured_content_decode(&self) -> Option<Duration> {
        if self.content_chunk_count < 2 {
            return None;
        }
        let first = self.first_content_at?;
        let last = self.last_content_at?;
        let span = last.saturating_duration_since(first);
        (span.as_secs_f64() >= MIN_DECODE_MEASURE_S).then_some(span)
    }

    fn durations(
        &self,
        request_start: Instant,
        _response_end: Instant,
    ) -> (Option<f64>, Option<f64>) {
        let Some(first_output_at) = self.first_output_at else {
            return (None, None);
        };
        let prefill = first_output_at
            .saturating_duration_since(request_start)
            .as_secs_f64();
        // Match the visible output token numerator with the answer stream only.
        // Reasoning and tool-only chunks must not define its decode interval.
        let decode = self
            .measured_content_decode()
            .map(|duration| duration.as_secs_f64());
        (Some(prefill), decode)
    }

    fn stream_timing_payload(
        &self,
        request_start: Instant,
        response_end: Instant,
    ) -> Option<Value> {
        let first_output_at = self.first_output_at?;
        let last_output_at = self.last_output_at.unwrap_or(response_end);
        let prefill_ms = first_output_at
            .saturating_duration_since(request_start)
            .as_millis() as u64;
        let decode_ms = last_output_at
            .saturating_duration_since(first_output_at)
            .as_millis() as u64;
        let content_decode_ms = self
            .measured_content_decode()
            .map(|duration| duration.as_millis() as u64);
        // A provider may deliver the whole thought in one chunk, so a zero span
        // is measured up to the response boundary instead of reporting 0ms.
        let reasoning_ms = self.first_reasoning_at.map(|first| {
            let last = self.last_reasoning_at.unwrap_or(response_end);
            let duration = last.saturating_duration_since(first);
            let duration = if duration.is_zero() {
                response_end.saturating_duration_since(first)
            } else {
                duration
            };
            duration.as_millis() as u64
        });
        Some(json!({
            "chunk_count": self.output_chunk_count,
            "content_delta_chars": self.content_delta_chars,
            "reasoning_delta_chars": self.reasoning_delta_chars,
            "prefill_ms": prefill_ms,
            "decode_ms": decode_ms,
            "content_decode_ms": content_decode_ms,
            "reasoning_ms": reasoning_ms,
            "max_chunk_gap_ms": (self.max_chunk_gap_s * 1000.0).round() as u64,
        }))
    }
}

fn sanitize_chat_messages_for_request(messages: &[ChatMessage]) -> ChatMessageRepairReport {
    let mut repaired_count = 0usize;
    let messages = messages
        .iter()
        .map(|message| {
            let tool_calls = message.tool_calls.as_ref().map(|payload| {
                let sanitized =
                    crate::core::tool_args::sanitize_tool_call_payload_with_meta(payload);
                repaired_count = repaired_count.saturating_add(
                    sanitized
                        .repair
                        .as_ref()
                        .and_then(|value| value.get("count"))
                        .and_then(Value::as_u64)
                        .unwrap_or(0) as usize,
                );
                sanitized.value
            });
            ChatMessage {
                role: message.role.clone(),
                content: message.content.clone(),
                reasoning_content: message.reasoning_content.clone(),
                anthropic_thinking_blocks: message.anthropic_thinking_blocks.clone(),
                responses_reasoning: message.responses_reasoning.clone(),
                tool_calls,
                tool_call_id: message.tool_call_id.clone(),
            }
        })
        .collect();
    let repair = (repaired_count > 0).then(|| {
        json!({
            "kind": "chat_messages",
            "source": "tool_calls",
            "strategy": "sanitize_before_request",
            "count": repaired_count,
        })
    });
    ChatMessageRepairReport { messages, repair }
}

fn build_context_cache_probe(messages: &[ChatMessage], tools: Option<&[Value]>) -> Value {
    let message_count = messages.len();
    let message_value = serde_json::to_value(messages).unwrap_or_else(|_| Value::Array(vec![]));
    let prefix_without_last_value = if message_count > 0 {
        serde_json::to_value(&messages[..message_count - 1])
            .unwrap_or_else(|_| Value::Array(vec![]))
    } else {
        Value::Array(vec![])
    };
    let prefix_without_last_two_value = if message_count > 1 {
        serde_json::to_value(&messages[..message_count - 2])
            .unwrap_or_else(|_| Value::Array(vec![]))
    } else {
        Value::Array(vec![])
    };
    let mut role_counts: HashMap<String, usize> = HashMap::new();
    let mut tool_message_count = 0usize;
    let mut assistant_tool_call_message_count = 0usize;
    let mut content_chars = 0usize;
    for message in messages {
        let role = message.role.trim().to_ascii_lowercase();
        *role_counts.entry(role.clone()).or_default() += 1;
        if role == "tool" {
            tool_message_count = tool_message_count.saturating_add(1);
        }
        if role == "assistant" && message.tool_calls.is_some() {
            assistant_tool_call_message_count = assistant_tool_call_message_count.saturating_add(1);
        }
        content_chars = content_chars.saturating_add(json_content_len(&message.content));
    }
    let mut role_counts_json = Map::new();
    let mut role_keys = role_counts.keys().cloned().collect::<Vec<_>>();
    role_keys.sort();
    for key in role_keys {
        role_counts_json.insert(key.clone(), json!(role_counts[&key]));
    }
    let tail_start = message_count.saturating_sub(8);
    let tail = messages
        .iter()
        .enumerate()
        .skip(tail_start)
        .map(|(index, message)| {
            let mut item = json!({
                "index": index,
                "role": message.role,
                "content_chars": json_content_len(&message.content),
                "has_reasoning": message
                    .reasoning_content
                    .as_deref()
                    .is_some_and(|text| !text.trim().is_empty()),
                "has_tool_calls": message.tool_calls.is_some(),
            });
            if let Some(tool_call_id) = message
                .tool_call_id
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
            {
                item["tool_call_id"] = Value::String(tool_call_id.to_string());
            }
            item
        })
        .collect::<Vec<_>>();
    let tools_value = tools
        .map(|items| Value::Array(items.to_vec()))
        .unwrap_or_else(|| Value::Array(vec![]));
    let has_native_tools = tools.is_some_and(|items| !items.is_empty());
    let mut probe = json!({
        "message_count": message_count,
        "message_hash": stable_json_hash(&message_value),
        "prefix_without_last_hash": stable_json_hash(&prefix_without_last_value),
        "prefix_without_last_message_count": message_count.saturating_sub(1),
        "prefix_without_last_two_hash": stable_json_hash(&prefix_without_last_two_value),
        "prefix_without_last_two_message_count": message_count.saturating_sub(2),
        "role_counts": Value::Object(role_counts_json),
        "tool_message_count": tool_message_count,
        "assistant_tool_call_message_count": assistant_tool_call_message_count,
        "content_chars": content_chars,
        "tail": tail,
        "tools_count": tools.map_or(0, <[Value]>::len),
        "tools_hash": stable_json_hash(&tools_value),
        "tool_transport": if has_native_tools { "native_tools" } else { "prompt_protocol" },
    });
    if has_native_tools {
        probe["raw_prompt_prefix_stability_risk"] = json!(
            "native tools may be injected by the model server chat template outside the message prefix"
        );
    }
    if let Some(system_message) = messages.first().filter(|message| message.role == "system") {
        if let Ok(value) = serde_json::to_value(system_message) {
            probe["system_message_hash"] = Value::String(stable_json_hash(&value));
        }
    }
    if let Some(last_message) = messages.last() {
        if let Ok(value) = serde_json::to_value(last_message) {
            probe["last_message_hash"] = Value::String(stable_json_hash(&value));
        }
    }
    probe
}

/// Streams JSON straight into the digest. Messages that carry inline images are
/// several megabytes, and hashing them through `to_vec` allocated a full second
/// copy of the payload on every round; the writer keeps the cost at one buffer.
struct Sha256Sink(Sha256);

impl std::io::Write for Sha256Sink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.update(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub(super) fn stable_json_hash(value: &Value) -> String {
    let mut sink = Sha256Sink(Sha256::new());
    if serde_json::to_writer(&mut sink, value).is_err() {
        let empty = hex::encode(Sha256::new().finalize());
        return empty.chars().take(16).collect();
    }
    let digest = hex::encode(sink.0.finalize());
    digest.chars().take(16).collect()
}

fn json_content_len(value: &Value) -> usize {
    match value {
        Value::String(text) => text.chars().count(),
        Value::Null => 0,
        other => serde_json::to_string(other).map_or(0, |text| text.chars().count()),
    }
}

fn fallback_llm_model(config: &Config) -> Option<(&String, &LlmModelConfig)> {
    config.llm.models.iter().find(|(key, model)| {
        is_llm_model(model) && !crate::services::agent_execution::is_cloud_model_entry(key, model)
    })
}

impl Orchestrator {
    pub(super) fn resolve_llm_config(
        &self,
        config: &Config,
        model_name: Option<&str>,
    ) -> Result<(String, LlmModelConfig), OrchestratorError> {
        let name = model_name
            .filter(|value| !value.trim().is_empty())
            .unwrap_or(config.llm.default.as_str());
        if !name.trim().is_empty() {
            if let Some(configured) = config
                .llm
                .models
                .get(name)
                .filter(|model| is_llm_model(model))
            {
                return Ok((name.to_string(), configured.clone()));
            }
        }
        if let Some((fallback_name, fallback)) = fallback_llm_model(config) {
            return Ok((fallback_name.clone(), fallback.clone()));
        }
        let detail = i18n::t("error.llm_config_required");
        Err(OrchestratorError::llm_unavailable(i18n::t_with_params(
            "error.llm_unavailable",
            &HashMap::from([("detail".to_string(), detail)]),
        )))
    }

    pub(super) fn resolve_tool_call_mode(
        &self,
        config: &Config,
        model_name: Option<&str>,
    ) -> ToolCallMode {
        self.resolve_llm_config(config, model_name)
            .map(|(_, config)| crate::llm::resolve_tool_call_mode(&config))
            .unwrap_or(ToolCallMode::FunctionCall)
    }

    pub(super) fn ensure_not_cancelled(&self, session_id: &str) -> Result<(), OrchestratorError> {
        if self.monitor.is_cancelled(session_id)
            || self
                .task_runtime
                .read()
                .upgrade()
                .is_some_and(|runtime| runtime.execution_interrupted(session_id))
        {
            return Err(OrchestratorError::cancelled(i18n::t(
                "error.session_cancelled",
            )));
        }
        Ok(())
    }

    pub(super) async fn wait_for_cancelled(&self, session_id: &str) -> OrchestratorError {
        // Subscribe before checking the fence: a cancellation between the
        // check and the await must remain visible. Signals are bounded hints;
        // retain the slow check for administrative/legacy cancellation paths.
        let mut subscription = self.monitor.run_signals.subscribe(session_id);
        let child = self.monitor.child_run_token(session_id);
        loop {
            if self.monitor.is_cancelled(session_id)
                || self
                    .task_runtime
                    .read()
                    .upgrade()
                    .is_some_and(|runtime| runtime.execution_interrupted(session_id))
            {
                let detail = self
                    .monitor
                    .get_record(session_id)
                    .and_then(|record| record.get("cancel_source").cloned())
                    .and_then(|value| {
                        value
                            .as_str()
                            .map(str::trim)
                            .filter(|value| !value.is_empty())
                            .map(str::to_string)
                    });
                if let Some(cancel_source) = detail {
                    return OrchestratorError::cancelled_with_detail(
                        i18n::t("error.session_cancelled"),
                        json!({ "cancel_source": cancel_source }),
                    );
                }
                return OrchestratorError::cancelled(i18n::t("error.session_cancelled"));
            }
            tokio::select! {
                _ = async {
                    match &mut subscription {
                        Some(signal) => { let _ = signal.receiver.changed().await; }
                        None => std::future::pending().await,
                    }
                } => {},
                _ = async {
                    match &child {
                        Some(token) => token.cancelled().await,
                        None => std::future::pending().await,
                    }
                } => {},
                _ = tokio::time::sleep(Duration::from_millis(200)) => {},
            }
        }
    }

    pub(super) async fn sleep_or_cancel(
        &self,
        session_id: &str,
        duration: Duration,
    ) -> Result<(), OrchestratorError> {
        let cancel = self.wait_for_cancelled(session_id);
        tokio::select! {
            _ = tokio::time::sleep(duration) => Ok(()),
            err = cancel => Err(err),
        }
    }

    pub(super) async fn await_with_cancel<F, T>(
        &self,
        session_id: &str,
        timeout_s: u64,
        fut: F,
    ) -> Result<Result<T, anyhow::Error>, OrchestratorError>
    where
        F: std::future::Future<Output = Result<T, anyhow::Error>>,
    {
        let cancel = self.wait_for_cancelled(session_id);
        if timeout_s > 0 {
            tokio::select! {
                res = tokio::time::timeout(Duration::from_secs(timeout_s), fut) => {
                    Ok(res.map_err(|_| anyhow::anyhow!("timeout")).and_then(|inner| inner))
                }
                err = cancel => Err(err),
            }
        } else {
            tokio::select! {
                res = fut => Ok(res),
                err = cancel => Err(err),
            }
        }
    }

    pub(super) fn build_chat_messages(&self, messages: &[Value]) -> Vec<ChatMessage> {
        messages
            .iter()
            .filter_map(|message| {
                let role = message.get("role").and_then(Value::as_str)?.to_string();
                let content = message.get("content").cloned().unwrap_or(Value::Null);
                let reasoning_content = message
                    .get("reasoning_content")
                    .or_else(|| message.get("reasoning"))
                    .and_then(Value::as_str)
                    .and_then(|text| {
                        if text.trim().is_empty() {
                            None
                        } else {
                            Some(text.to_string())
                        }
                    });
                let tool_calls = message
                    .get("tool_calls")
                    .or_else(|| message.get("tool_call"))
                    .or_else(|| message.get("function_call"))
                    .cloned();
                let tool_call_id = message
                    .get("tool_call_id")
                    .or_else(|| message.get("toolCallId"))
                    .or_else(|| message.get("call_id"))
                    .or_else(|| message.get("callId"))
                    .and_then(|value| match value {
                        Value::String(text) => Some(text.clone()),
                        Value::Number(num) => Some(num.to_string()),
                        _ => None,
                    })
                    .and_then(|text| {
                        let cleaned = text.trim().to_string();
                        if cleaned.is_empty() {
                            None
                        } else {
                            Some(cleaned)
                        }
                    });
                let anthropic_thinking_blocks = message
                    .get("anthropic_thinking_blocks")
                    .cloned()
                    .filter(|value| value.as_array().is_some_and(|blocks| !blocks.is_empty()));
                Some(ChatMessage {
                    role,
                    content,
                    reasoning_content,
                    anthropic_thinking_blocks,
                    responses_reasoning: message
                        .get(crate::llm::RESPONSES_REASONING_FIELD)
                        .filter(|_| message["role"] == "assistant")
                        .cloned(),
                    tool_calls,
                    tool_call_id,
                })
            })
            .collect()
    }

    pub(super) fn estimate_token_usage(
        &self,
        messages: &[Value],
        content: &str,
        reasoning: &str,
    ) -> TokenUsage {
        let input = estimate_messages_tokens(messages).max(0) as u64;
        let output = approx_token_count(content).max(0) as u64;
        let reasoning_tokens = approx_token_count(reasoning).max(0) as u64;
        TokenUsage {
            input,
            output,
            reasoning: Some(reasoning_tokens),
            cache_read: 0,
            cache_write: 0,
            estimated: true,
            total: input
                .saturating_add(output)
                .saturating_add(reasoning_tokens),
        }
    }

    pub(super) fn resolve_llm_timeout_s(&self, config: &LlmModelConfig) -> u64 {
        let timeout_s = config.timeout_s.unwrap_or(DEFAULT_LLM_TIMEOUT_S);
        if timeout_s == 0 {
            DEFAULT_LLM_TIMEOUT_S
        } else {
            timeout_s
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn call_llm(
        &self,
        llm_config: &LlmModelConfig,
        messages: &[Value],
        user_id: &str,
        is_admin: bool,
        emitter: &EventEmitter,
        session_id: &str,
        stream: bool,
        round_info: RoundInfo,
        emit_events: bool,
        emit_quota_events: bool,
        tools: Option<&[Value]>,
        llm_config_override: Option<LlmModelConfig>,
        user_question: Option<&str>,
    ) -> Result<
        (
            String,
            String,
            TokenUsage,
            Option<Value>,
            LlmSpeedSummary,
            OutputDiagnostics,
        ),
        OrchestratorError,
    > {
        self.call_llm_with_actions(
            llm_config,
            messages,
            user_id,
            is_admin,
            emitter,
            session_id,
            stream,
            round_info,
            emit_events,
            emit_quota_events,
            tools,
            llm_config_override,
            user_question,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn call_llm_with_actions<'a>(
        &self,
        llm_config: &LlmModelConfig,
        messages: &[Value],
        user_id: &str,
        is_admin: bool,
        emitter: &EventEmitter,
        session_id: &str,
        stream: bool,
        round_info: RoundInfo,
        emit_events: bool,
        _emit_quota_events: bool,
        tools: Option<&[Value]>,
        llm_config_override: Option<LlmModelConfig>,
        // 本轮次权威的人类输入。虚拟模型的测试约定（数字决定模型轮次、`subagent`
        // 简拼强制派生）每轮都会重新解析它；压缩改写过的历史消息不能作为来源，
        // 否则同一回合跑到中途会换一份计划，轮次数不再等于用户给的数字。
        user_question: Option<&str>,
        early_tool_callback: Option<&'a mut DiveToolCallback<'a>>,
    ) -> Result<
        (
            String,
            String,
            TokenUsage,
            Option<Value>,
            LlmSpeedSummary,
            OutputDiagnostics,
        ),
        OrchestratorError,
    > {
        self.ensure_not_cancelled(session_id)?;
        let mut effective_config = llm_config_override.unwrap_or_else(|| llm_config.clone());
        if !is_llm_configured(&effective_config) {
            if effective_config.mock_if_unconfigured.unwrap_or(false) {
                let content = i18n::t("error.llm_not_configured");
                let usage = self.estimate_token_usage(messages, &content, "");
                let decode_output_tokens = usage.output;
                let round_speed = LlmSpeedSummary::from_usage_and_durations(
                    Some(usage.prompt_tokens()),
                    Some(decode_output_tokens),
                    None,
                    None,
                );
                if emit_events {
                    let mut output_payload = json!({
                        "content": content,
                        "reasoning": "",
                        "usage": usage,
                        "decode_output_tokens": decode_output_tokens,
                    });
                    if let Value::Object(ref mut map) = output_payload {
                        round_info.insert_into(map);
                        round_speed.insert_into_map(map);
                    }
                    emitter.emit("llm_output", output_payload).await;
                    let mut usage_payload = json!({
                        "input_tokens": usage.input,
                        // 占用口径：prompt 三个桶（未缓存 + 缓存读 + 缓存写）之和。
                        // `input_tokens` 只是其中未缓存的一份，客户端拿它当占用会掉到接近 0。
                        "context_occupancy_tokens": usage.prompt_tokens(),
                        "request_context_tokens": usage.prompt_tokens(),
                        "output_tokens": usage.output,
                        "total_tokens": usage.total,
                        "reasoning_tokens": usage.reasoning,
                        "estimated": usage.estimated,
                        "decode_output_tokens": decode_output_tokens,
                    });
                    if let Value::Object(ref mut map) = usage_payload {
                        round_info.insert_into(map);
                        round_speed.insert_into_map(map);
                    }
                    emitter.emit("token_usage", usage_payload).await;
                }
                self.account_model_usage(&usage, emitter, round_info, None, "mock")
                    .await?;
                let output = OutputDiagnostics::new(&effective_config, None, &usage);
                return Ok((content, String::new(), usage, None, round_speed, output));
            }
            let detail = i18n::t("error.llm_config_missing");
            return Err(OrchestratorError::llm_unavailable(i18n::t_with_params(
                "error.llm_unavailable",
                &HashMap::from([("detail".to_string(), detail)]),
            )));
        }

        let virtual_replay = crate::services::virtual_llm::is_virtual_replay_provider(
            effective_config.provider.as_deref(),
        );
        if virtual_replay {
            // Existing threads retain the protocol frozen with their system prompt.
            if let Some(mode) = self
                .workspace
                .load_session_frozen_tool_call_mode_async(user_id, session_id)
                .await
            {
                effective_config.tool_call_mode = Some(mode);
            }
        }

        let cache_key = stable_json_hash(&json!({
            "user_id": user_id,
            "session_id": session_id,
            "provider": effective_config.provider.as_deref(),
            "model": effective_config.model.as_deref(),
        }));
        let client = build_llm_client(&effective_config, self.http.clone())
            .with_prompt_cache_key(format!("wunder:{cache_key}"))
            .with_provider_file_store(self.workspace.clone());
        let mut client = if virtual_replay {
            client
        } else {
            self.with_quota_tracking_admission(
                client,
                user_id,
                is_admin,
                emitter,
                round_info,
                effective_config.model.as_deref(),
            )
        };
        let responses_prefix_sink =
            if emit_events && crate::llm::uses_openai_responses(&effective_config) {
                let sink = Arc::new(ParkingMutex::new(None));
                client = client.with_responses_prefix_sink(Arc::clone(&sink));
                Some(sink)
            } else {
                None
            };
        let mut anthropic_cache_sink = None;
        if user_question.is_some() && crate::llm::uses_anthropic_messages(&effective_config) {
            let state = self
                .workspace
                .load_session_anthropic_cache_state(user_id, session_id);
            let previous_tail = state.as_ref().and_then(|value| value.get("tail")).cloned();
            let previous_ts = state
                .as_ref()
                .and_then(|value| value.get("request_ts"))
                .and_then(Value::as_f64);
            let request_ts = chrono::Utc::now().timestamp_millis() as f64 / 1000.0;
            let static_ttl_1h = previous_ts
                .map(|previous| request_ts - previous > 240.0)
                .unwrap_or(false);
            let sink = std::sync::Arc::new(parking_lot::Mutex::new(None));
            client = client.with_anthropic_cache_state(
                previous_tail,
                std::sync::Arc::clone(&sink),
                static_ttl_1h,
            );
            anthropic_cache_sink = Some((sink, request_ts));
        }
        // Cloud queue visibility (§4.4.4): forward queue positions from the
        // cloud channel wrapper as `cloud_queue` incremental events.
        if crate::llm::normalize_provider(effective_config.provider.as_deref())
            == crate::services::cloud::CLOUD_PROVIDER
        {
            let queue_emitter = emitter.clone();
            let queue_session = session_id.to_string();
            client = client.with_cloud_queue_callback(std::sync::Arc::new(move |position| {
                let emitter = queue_emitter.clone();
                let session_id = queue_session.clone();
                tokio::spawn(async move {
                    emitter
                        .emit(
                            "cloud_queue",
                            json!({ "position": position, "session_id": session_id }),
                        )
                        .await;
                });
            }));
        }
        let context_manager = ContextManager;
        let request_messages = context_manager.normalize_messages(messages.to_vec());
        let message_repair = (request_messages.as_slice() != messages).then(|| {
            json!({
                "kind": "chat_messages",
                "source": "message_sequence",
                "strategy": "normalize_tool_result_adjacency",
                "before_count": messages.len(),
                "after_count": request_messages.len(),
            })
        });
        let mut chat_messages =
            sanitize_chat_messages_for_request(&self.build_chat_messages(&request_messages));
        if !crate::llm::uses_anthropic_messages(&effective_config) {
            for message in &mut chat_messages.messages {
                message.anthropic_thinking_blocks = None;
            }
        }
        if crate::llm::resolve_openai_api_mode(&effective_config)
            != crate::llm::OpenAiApiMode::Responses
            || crate::llm::uses_anthropic_messages(&effective_config)
        {
            for message in &mut chat_messages.messages {
                message.responses_reasoning = None;
            }
        }
        // The image budget in the executor keeps the request well below the
        // provider ceiling; this is the final byte-level gate for every caller
        // (including compaction) and gives a readable failure instead of an
        // oversized upload that a gateway drops without an HTTP status.
        let (inline_image_count, inline_image_bytes) =
            crate::services::image_context::inline_image_stats(messages);
        let request_bytes =
            crate::services::image_context::serialized_bytes(&chat_messages.messages)
                .saturating_add(
                    tools
                        .map(|items| crate::services::image_context::serialized_bytes(items))
                        .unwrap_or(0),
                )
                .saturating_add(crate::services::image_context::REQUEST_BODY_OVERHEAD_BYTES);
        let request_bytes_limit =
            crate::services::image_context::ImageContextPolicy::from_config(&effective_config)
                .max_request_bytes;
        if request_bytes > request_bytes_limit {
            let too_large = crate::services::image_context::RequestTooLarge {
                request_bytes,
                limit_bytes: request_bytes_limit,
                image_count: inline_image_count,
                image_bytes: inline_image_bytes,
            };
            return Err(OrchestratorError::llm_request_too_large(
                too_large.message(),
                too_large.detail(),
            ));
        }
        // This is the final local gate before a provider request. It deliberately
        // measures the sanitized messages and the exact native tool definitions
        // that will be serialized below, including image placeholders and tool
        // call arguments. Provider usage remains authoritative after a response,
        // but waiting for a provider overflow cannot protect the first request.
        let request_admission = super::request_budget::RequestBudget::measure(
            &effective_config,
            &chat_messages.messages,
            tools,
        )
        .ensure_admitted()?;
        // The context card describes the request that is about to leave, not a
        // re-derivation of the thread: record its composition here, at the last
        // gate, so system prompt, tool definitions, results and attachments are
        // accounted as they are actually sent. Internal summary calls
        // (`emit_events == false`) must never overwrite the user's thread view.
        let mut pending_window = if emit_events {
            // Keep the raw request beside the wire messages so the card can
            // tell a person's turn from an observation or an internal image
            // re-read; both would otherwise look like new turns.
            let user_kinds = crate::context_window::classify_request_messages(&request_messages);
            let snapshot = crate::context_window::ContextWindowSnapshot::build(
                effective_config.provider.as_deref().unwrap_or_default(),
                effective_config.model.as_deref().unwrap_or_default(),
                i64::from(effective_config.effective_max_context()),
                &chat_messages.messages,
                tools,
                Some(&user_kinds),
            );
            self.workspace
                .begin_context_window(user_id, session_id, snapshot)
                .await
        } else {
            None
        };
        let native_tools_attached = tools.is_some_and(|items| !items.is_empty());
        let stream_disabled_reason = crate::llm::should_disable_streaming_for_native_tools(
            &effective_config,
            native_tools_attached,
        )
        .then_some("native_tools_non_stream_policy");
        let initial_will_stream = stream && stream_disabled_reason.is_none();
        let mut context_cache_probe = build_context_cache_probe(&chat_messages.messages, tools);
        context_cache_probe["request_envelope_hash"] = Value::String(stable_json_hash(&json!({
            "message_hash": context_cache_probe["message_hash"].as_str(),
            "tools_hash": context_cache_probe["tools_hash"].as_str(),
            "provider": effective_config.provider.as_deref(),
            "model": effective_config.model.as_deref(),
            "api_mode": effective_config.api_mode.as_deref(),
            "tool_call_mode": effective_config.tool_call_mode.as_deref(),
            "thinking_token_budget": effective_config.thinking_token_budget,
            "reasoning_effort": effective_config.reasoning_effort.as_deref(),
        })));
        let virtual_turn = if virtual_replay {
            let app_config = self.config_store.get().await;
            // 用户消息可驱动两条测试约定：数字 -> 本次模型轮次；`subagent` / `s` 简拼
            // -> 必定调用子智能体工具（见 load_turn_for_round）。优先用调用方传来的
            // 权威人类输入，只有取不到时才回落到请求消息里的最新一条用户文本。
            let user_message = user_question
                .map(|text| text.to_string())
                .or_else(|| crate::services::virtual_llm::latest_user_text(&request_messages));
            // 子会话不再派生子智能体：`spawned_by` 判定当前会话是否由子智能体控制派生。
            // 判定属于阻塞 DB 读取，放到 blocking 线程池执行。
            let allow_subagent = {
                let store = self.storage.clone();
                let user = user_id.to_string();
                let session = session_id.to_string();
                crate::core::blocking::run_db("virtual_llm.session_is_child", move || {
                    Ok(store
                        .get_chat_session(&user, &session)
                        .ok()
                        .flatten()
                        .map(|record| !crate::services::subagents::tree::is_child(&record))
                        .unwrap_or(true))
                })
                .await
                .unwrap_or(true)
            };
            let turn = crate::services::virtual_llm::load_turn_for_round(
                app_config,
                &effective_config,
                session_id,
                round_info.user_round,
                round_info.model_round,
                tools,
                user_message.as_deref(),
                allow_subagent,
            )
            .await
            .map_err(|err| {
                OrchestratorError::llm_unavailable(i18n::t_with_params(
                    "error.llm_unavailable",
                    &HashMap::from([("detail".to_string(), err.to_string())]),
                ))
            })?;
            Some(
                crate::services::virtual_llm::request::prepare_turn(
                    super::virtual_replay_protocol::normalize(
                        turn,
                        crate::llm::resolve_tool_call_mode(&effective_config),
                    ),
                    &effective_config,
                    &request_messages,
                    tools,
                )
                .map_err(|error| {
                    if error.code == "context_length_exceeded" {
                        OrchestratorError::context_window_exceeded(error.to_string())
                    } else {
                        OrchestratorError::invalid_request_with_detail(
                            error.to_string(),
                            error.response(),
                        )
                    }
                })?,
            )
        } else {
            None
        };

        if emit_events {
            // llm_request events always use the compact profile; the full
            // request body is never emitted or persisted.
            let mut request_payload = json!({
                "provider": effective_config.provider,
                "model": effective_config.model,
                "base_url": effective_config.base_url,
                "stream": initial_will_stream,
                "stream_requested": stream,
                "payload_omitted": true,
                "context_cache_probe": context_cache_probe,
                "request_estimated_tokens": request_admission.estimated_tokens,
                "request_admission_limit_tokens": request_admission.limit_tokens,
                "request_output_reserve_tokens": request_admission.output_reserve_tokens,
                "request_safety_reserve_tokens": request_admission.safety_reserve_tokens,
                "request_estimated_bytes": request_bytes,
                "inline_image_count": inline_image_count,
                "inline_image_bytes": inline_image_bytes,
            });
            if let Value::Object(ref mut map) = request_payload {
                if let Some(repair) = chat_messages.repair.clone() {
                    map.insert("repair".to_string(), repair);
                }
                if let Some(repair) = message_repair.clone() {
                    map.insert("message_repair".to_string(), repair);
                }
                if let Some(reason) = stream_disabled_reason {
                    map.insert(
                        "stream_disabled_reason".to_string(),
                        Value::String(reason.to_string()),
                    );
                }
                if let Some(turn) = virtual_turn.as_ref() {
                    if let Value::Object(meta) =
                        crate::services::virtual_llm::build_virtual_request_meta(turn)
                    {
                        map.extend(meta);
                    }
                }
                round_info.insert_into(map);
            }
            emitter.emit("llm_request", request_payload).await;
        }

        let timeout_s = if is_admin {
            0
        } else {
            self.resolve_llm_timeout_s(&effective_config)
        };
        if let Some(virtual_turn) = virtual_turn {
            let fault_options = effective_config.simulation.clone().unwrap_or_default();
            let simulated_turn = crate::services::virtual_llm::is_simulated_turn(&virtual_turn);
            let fault_user_round = round_info.user_round.unwrap_or(0).max(0) as usize;
            let fault_model_round = round_info.model_round.unwrap_or(0).max(0) as usize;
            let mut virtual_attempt = 0u32;
            loop {
                self.ensure_not_cancelled(session_id)?;
                virtual_attempt += 1;
                if simulated_turn {
                    if let Some(fault) = crate::services::virtual_llm::sample_fault(
                        session_id,
                        fault_user_round,
                        fault_model_round,
                        virtual_attempt,
                        &fault_options,
                    ) {
                        let last_attempt = virtual_attempt >= VIRTUAL_MAX_ATTEMPTS;
                        let index =
                            (virtual_attempt as usize - 1).min(VIRTUAL_RETRY_DELAYS_MS.len() - 1);
                        let delay_ms = VIRTUAL_RETRY_DELAYS_MS[index];
                        let partial_limit = match fault {
                            crate::services::virtual_llm::SimulatedFault::ApiError { code } => {
                                if last_attempt {
                                    return Err(OrchestratorError::llm_unavailable(format!(
                                        "simulated virtual provider error: {code}"
                                    )));
                                }
                                None
                            }
                            crate::services::virtual_llm::SimulatedFault::Disconnect => {
                                if last_attempt {
                                    return Err(OrchestratorError::llm_unavailable(
                                        "simulated virtual provider disconnect".to_string(),
                                    ));
                                }
                                if initial_will_stream {
                                    Some(crate::services::virtual_llm::disconnect_delta_limit(
                                        session_id,
                                        fault_user_round,
                                        fault_model_round,
                                        virtual_attempt,
                                    ))
                                } else {
                                    None
                                }
                            }
                        };
                        // Show a partial answer before dropping so the retry looks real.
                        if let Some(limit) = partial_limit {
                            let simulation_speed =
                                effective_config.simulation_speed.unwrap_or_default();
                            let mut seen = 0usize;
                            let _ = crate::services::virtual_llm::emit_virtual_deltas(
                                &virtual_turn,
                                true,
                                simulation_speed,
                                move |_delta: String, _reasoning: String| {
                                    seen += 1;
                                    let fail = seen >= limit;
                                    async move {
                                        if fail {
                                            Err(anyhow::anyhow!("simulated stream disconnect"))
                                        } else {
                                            Ok::<(), anyhow::Error>(())
                                        }
                                    }
                                },
                            )
                            .await;
                        }
                        if emit_events {
                            let mut payload = json!({
                                "attempt": virtual_attempt,
                                "max_attempts": VIRTUAL_MAX_ATTEMPTS,
                                "delay_s": delay_ms as f64 / 1000.0,
                                "retry_reason": "simulated_provider_fault",
                                "stream": initial_will_stream,
                                "will_retry": true,
                                "error": "simulated virtual provider fault",
                            });
                            if let Value::Object(ref mut map) = payload {
                                round_info.insert_into(map);
                            }
                            emitter.emit("llm_stream_retry", payload).await;
                        }
                        self.sleep_or_cancel(session_id, Duration::from_millis(delay_ms))
                            .await?;
                        continue;
                    }
                }
                let request_started_at = Instant::now();
                let simulation_speed = effective_config.simulation_speed.unwrap_or_default();
                // Replay usage may describe an older prompt. Simulate prefill from this request.
                let input_tokens = virtual_turn.usage.as_ref().map_or(0, |usage| usage.input);
                self.await_with_cancel(session_id, timeout_s, async {
                    crate::services::virtual_llm::timing::wait_for_prefill(
                        input_tokens,
                        simulation_speed,
                    )
                    .await;
                    Ok(())
                })
                .await?
                .map_err(|error| OrchestratorError::llm_unavailable(error.to_string()))?;
                let output_timing = Arc::new(parking_lot::Mutex::new(OutputTiming::default()));
                let will_stream = initial_will_stream;
                if will_stream {
                    let emitter_snapshot = emitter.clone();
                    let timing_snapshot = Arc::clone(&output_timing);
                    let activity = StreamActivity::new();
                    let callback_activity = activity.clone();
                    let on_delta = move |delta: String, reasoning_delta: String| {
                        callback_activity.touch();
                        let emitter = emitter_snapshot.clone();
                        let timing = Arc::clone(&timing_snapshot);
                        async move {
                            let delta_len = delta.len();
                            let reasoning_delta_len = reasoning_delta.len();
                            timing.lock().mark_output(
                                Instant::now(),
                                delta_len,
                                reasoning_delta_len,
                            );
                            if emit_events && (!delta.is_empty() || !reasoning_delta.is_empty()) {
                                let mut payload = serde_json::Map::new();
                                if !delta.is_empty() {
                                    payload.insert("delta".to_string(), Value::String(delta));
                                }
                                if !reasoning_delta.is_empty() {
                                    payload.insert(
                                        "reasoning_delta".to_string(),
                                        Value::String(reasoning_delta),
                                    );
                                }
                                round_info.insert_into(&mut payload);
                                emitter
                                    .emit("llm_output_delta", Value::Object(payload))
                                    .await;
                            }
                            Ok(())
                        }
                    };
                    let fut = crate::services::virtual_llm::emit_virtual_deltas(
                        &virtual_turn,
                        true,
                        simulation_speed,
                        on_delta,
                    );
                    self.await_with_cancel(
                        session_id,
                        0,
                        activity.with_idle_timeout(Duration::from_secs(timeout_s), fut),
                    )
                    .await?
                    .map_err(|err| {
                        OrchestratorError::llm_unavailable(i18n::t_with_params(
                            "error.llm_unavailable",
                            &HashMap::from([("detail".to_string(), err.to_string())]),
                        ))
                    })?;
                }
                if !will_stream {
                    self.await_with_cancel(
                        session_id,
                        timeout_s,
                        crate::services::virtual_llm::emit_virtual_deltas(
                            &virtual_turn,
                            false,
                            simulation_speed,
                            |_, _| std::future::ready(Ok(())),
                        ),
                    )
                    .await?
                    .map_err(|error| OrchestratorError::llm_unavailable(error.to_string()))?;
                }
                let response_finished_at = Instant::now();
                let mut content = virtual_turn.content.clone();
                let reasoning = virtual_turn.reasoning.clone();
                let mut tool_calls = virtual_turn.tool_calls.clone();
                normalize_terminal_final_response(
                    &mut content,
                    &reasoning,
                    &mut tool_calls,
                    crate::llm::resolve_tool_call_mode(&effective_config),
                );
                let usage = crate::services::virtual_llm::estimate_virtual_usage(
                    &request_messages,
                    &virtual_turn,
                );
                let (prefill_duration_s, decode_duration_s) = if will_stream {
                    output_timing
                        .lock()
                        .durations(request_started_at, response_finished_at)
                } else {
                    (None, None)
                };
                let stream_timing = if will_stream {
                    output_timing
                        .lock()
                        .stream_timing_payload(request_started_at, response_finished_at)
                } else {
                    None
                };
                // Body speed must use visible answer tokens, excluding hidden reasoning.
                let decode_output_tokens = if content.trim().is_empty() {
                    usage.output
                } else {
                    approx_token_count(&content).max(0) as u64
                };
                let round_speed = LlmSpeedSummary::from_usage_and_durations(
                    Some(usage.prompt_tokens()),
                    Some(decode_output_tokens),
                    prefill_duration_s,
                    decode_duration_s,
                );
                let output = OutputDiagnostics::new(
                    &effective_config,
                    virtual_turn.finish_reason.clone(),
                    &usage,
                );
                self.workspace
                    .confirm_context_window(
                        user_id,
                        session_id,
                        pending_window.take(),
                        super::usage_accounting::simulated_request_context_tokens(&usage),
                    )
                    .await;
                if emit_events {
                    let mut output_payload = json!({
                        "content": content,
                        "reasoning": reasoning,
                        "usage": usage,
                        "decode_output_tokens": decode_output_tokens,
                        "tool_calls": tool_calls,
                        "prefill_duration_s": prefill_duration_s,
                        "decode_duration_s": decode_duration_s,
                        "stream_timing": stream_timing,
                    });
                    if let Value::Object(ref mut map) = output_payload {
                        if let Value::Object(meta) =
                            crate::services::virtual_llm::build_virtual_request_meta(&virtual_turn)
                        {
                            map.extend(meta);
                        }
                        round_info.insert_into(map);
                        round_speed.insert_into_map(map);
                        // Same diagnostics block as real provider responses so the
                        // persisted record shape stays identical.
                        output.insert_into(&mut output_payload);
                    }
                    emitter.emit("llm_output", output_payload).await;
                    let mut usage_payload = json!({
                        "virtual_replay": true,
                        "billable": false,
                        "input_tokens": usage.input,
                        "context_occupancy_tokens": usage.prompt_tokens(),
                        "request_context_tokens": usage.prompt_tokens(),
                        "output_tokens": usage.output,
                        "total_tokens": usage.total,
                            "reasoning_tokens": usage.reasoning,
                            "estimated": usage.estimated,
                        "decode_output_tokens": decode_output_tokens,
                        "prefill_duration_s": prefill_duration_s,
                        "decode_duration_s": decode_duration_s,
                    });
                    if let Value::Object(ref mut map) = usage_payload {
                        round_info.insert_into(map);
                        round_speed.insert_into_map(map);
                    }
                    emitter.emit("token_usage", usage_payload).await;
                }
                self.account_model_usage(&usage, emitter, round_info, None, "replay")
                    .await?;
                // Recorded/estimated usage is diagnostic only; replay never spends user quota.
                return Ok((content, reasoning, usage, tool_calls, round_speed, output));
            }
        }
        let mut early_tool_callback = early_tool_callback;
        // 提前动作在回调的 future 里执行，闭包按值捕获会把这面旗标写进副本，
        // 重试判断永远读到 false；共享一个原子旗标才能让外层看见。
        let early_action_executed = Arc::new(AtomicBool::new(false));
        let mut attempt = 0u32;
        let mut last_err: anyhow::Error;
        let call_started_at = Instant::now();
        loop {
            self.ensure_not_cancelled(session_id)?;
            attempt += 1;
            let tariff =
                crate::ops::model_cost::Tariff::for_request(&effective_config, chrono::Utc::now());
            let request_started_at = Instant::now();
            let output_timing = Arc::new(parking_lot::Mutex::new(OutputTiming::default()));
            let will_stream = initial_will_stream;
            let result = if will_stream {
                let emitter_snapshot = emitter.clone();
                let timing_snapshot = Arc::clone(&output_timing);
                let activity = StreamActivity::new();
                let callback_activity = activity.clone();
                // 思考预算的触顶断流与关思考重发已由 LlmClient 流式读取层负责，
                // 回调只负责把增量投递给线程事件流。
                let on_delta = move |delta: String, reasoning_delta: String| {
                    callback_activity.touch();
                    let emitter = emitter_snapshot.clone();
                    let timing = Arc::clone(&timing_snapshot);
                    async move {
                        let delta_len = delta.len();
                        let reasoning_delta_len = reasoning_delta.len();
                        timing
                            .lock()
                            .mark_output(Instant::now(), delta_len, reasoning_delta_len);
                        if emit_events && (!delta.is_empty() || !reasoning_delta.is_empty()) {
                            let mut payload = serde_json::Map::new();
                            if !delta.is_empty() {
                                payload.insert("delta".to_string(), Value::String(delta));
                            }
                            if !reasoning_delta.is_empty() {
                                payload.insert(
                                    "reasoning_delta".to_string(),
                                    Value::String(reasoning_delta),
                                );
                            }
                            round_info.insert_into(&mut payload);
                            emitter
                                .emit("llm_output_delta", Value::Object(payload))
                                .await;
                        }
                        Ok(())
                    }
                };
                let fut = async {
                    if let Some(callback) = early_tool_callback.as_deref_mut() {
                        let action_executed = Arc::clone(&early_action_executed);
                        client
                            .stream_complete_with_callback_with_tools_and_actions(
                                &chat_messages.messages,
                                tools,
                                on_delta,
                                |payload| {
                                    let future = callback(payload);
                                    let action_executed = Arc::clone(&action_executed);
                                    async move {
                                        let result = future.await;
                                        if result.is_ok() {
                                            action_executed.store(true, AtomicOrdering::Relaxed);
                                        }
                                        result
                                    }
                                },
                            )
                            .await
                    } else if tools.is_some() {
                        client
                            .stream_complete_with_callback_with_tools(
                                &chat_messages.messages,
                                tools,
                                on_delta,
                            )
                            .await
                    } else {
                        client
                            .stream_complete_with_callback(&chat_messages.messages, on_delta)
                            .await
                    }
                };
                self.await_with_cancel(
                    session_id,
                    0,
                    activity.with_idle_timeout(Duration::from_secs(timeout_s), fut),
                )
                .await?
            } else {
                let fut = client.complete_with_tools(&chat_messages.messages, tools);
                self.await_with_cancel(session_id, timeout_s, fut).await?
            };

            if result.is_ok() {
                if let Some((sink, request_ts)) = anthropic_cache_sink.as_ref() {
                    if let Some(tail) = sink.lock().clone() {
                        self.workspace.save_session_anthropic_cache_state(
                            user_id,
                            session_id,
                            &tail,
                            *request_ts,
                        );
                    }
                }
            }
            match result {
                Ok(response) => {
                    let recovery = response.recovery;
                    let finish_reason = response.finish_reason;
                    let anthropic_thinking_blocks = response.anthropic_thinking_blocks;
                    let responses_reasoning = response.responses_reasoning;
                    let response_finished_at = Instant::now();
                    let mut content = response.content;
                    let reasoning = response.reasoning;
                    let mut tool_calls = response.tool_calls;
                    normalize_terminal_final_response(
                        &mut content,
                        &reasoning,
                        &mut tool_calls,
                        crate::llm::resolve_tool_call_mode(&effective_config),
                    );
                    let mut usage = response.usage;
                    if let Some(item) = usage.as_mut() {
                        if item.total == 0 {
                            let total = item.input.saturating_add(item.output);
                            if total > 0 {
                                item.total = total;
                            }
                        }
                    }
                    let usage = usage.filter(|item| item.total > 0).unwrap_or_else(|| {
                        let mut estimated =
                            self.estimate_token_usage(&request_messages, &content, &reasoning);
                        let tool_tokens = tool_calls.as_ref().map_or(0, |calls| {
                            approx_token_count(&calls.to_string()).max(0) as u64
                        });
                        estimated.output = estimated.output.saturating_add(tool_tokens);
                        estimated.total = estimated.total.saturating_add(tool_tokens);
                        estimated
                    });
                    // Billing spans both attempts, but every consumer below (window,
                    // output limit, cache and replay) needs the final attempt only.
                    if let Some(interrupted) = recovery
                        .as_ref()
                        .and_then(|attempt| attempt.interrupted_usage.as_ref())
                    {
                        self.account_model_usage(
                            interrupted,
                            emitter,
                            round_info,
                            tariff,
                            "interrupted_thinking",
                        )
                        .await?;
                    }
                    self.account_model_usage(
                        &usage,
                        emitter,
                        round_info,
                        tariff,
                        if emit_events {
                            "response"
                        } else {
                            "compaction"
                        },
                    )
                    .await?;
                    let (prefill_duration_s, decode_duration_s) = if will_stream {
                        output_timing
                            .lock()
                            .durations(request_started_at, response_finished_at)
                    } else {
                        (None, None)
                    };
                    let stream_timing = if will_stream {
                        output_timing
                            .lock()
                            .stream_timing_payload(request_started_at, response_finished_at)
                    } else {
                        None
                    };
                    // OutputTiming already isolates visible content from reasoning
                    // and tool arguments. A tool call or missing provider usage
                    // does not invalidate that measured content interval.
                    // Body speed must use visible answer tokens, excluding hidden reasoning.
                    let decode_output_tokens = if content.trim().is_empty() {
                        usage.output
                    } else {
                        approx_token_count(&content).max(0) as u64
                    };
                    let round_speed = LlmSpeedSummary::from_usage_and_durations(
                        Some(usage.prompt_tokens()),
                        Some(decode_output_tokens),
                        prefill_duration_s,
                        decode_duration_s,
                    );
                    let mut output =
                        OutputDiagnostics::new(&effective_config, finish_reason, &usage);
                    output.transport_recovery_used = recovery.is_some();
                    output.anthropic_thinking_blocks = anthropic_thinking_blocks;
                    output.responses_reasoning = responses_reasoning;
                    self.workspace
                        .confirm_context_window(
                            user_id,
                            session_id,
                            pending_window.take(),
                            super::usage_accounting::request_context_tokens(&usage),
                        )
                        .await;
                    if emit_events {
                        let tool_calls_snapshot = tool_calls.clone();
                        let mut output_payload = json!({
                            "content": content,
                            "reasoning": recovery.as_ref().map_or(&reasoning, |r| &r.display_reasoning),
                            "usage": usage,
                            "request_context_tokens": usage.prompt_tokens(),
                            "decode_output_tokens": decode_output_tokens,
                            "tool_calls": tool_calls_snapshot,
                            "prefill_duration_s": prefill_duration_s,
                            "decode_duration_s": decode_duration_s,
                            "stream_timing": stream_timing,
                        });
                        if let Value::Object(ref mut map) = output_payload {
                            round_info.insert_into(map);
                            round_speed.insert_into_map(map);
                        }
                        if let Some(prefix) = responses_prefix_sink
                            .as_ref()
                            .and_then(|sink| sink.lock().take())
                        {
                            output_payload["responses_prefix"] =
                                emitter.compare_responses_prefix(prefix);
                        }
                        output.insert_into(&mut output_payload);
                        emitter.emit("llm_output", output_payload).await;
                        let mut usage_payload = json!({
                            "input_tokens": usage.input,
                            "context_occupancy_tokens": usage.prompt_tokens(),
                            "request_context_tokens": usage.prompt_tokens(),
                            "output_tokens": usage.output,
                            "total_tokens": usage.total,
                        "reasoning_tokens": usage.reasoning,
                        "estimated": usage.estimated,
                            "decode_output_tokens": decode_output_tokens,
                            "prefill_duration_s": prefill_duration_s,
                            "decode_duration_s": decode_duration_s,
                        });
                        if let Value::Object(ref mut map) = usage_payload {
                            round_info.insert_into(map);
                            round_speed.insert_into_map(map);
                        }
                        emitter.emit("token_usage", usage_payload).await;
                    }
                    return Ok((content, reasoning, usage, tool_calls, round_speed, output));
                }
                Err(err) => {
                    // Admission failures are terminal, not provider errors eligible for retry.
                    if err.is::<OrchestratorError>() {
                        return Err(err
                            .downcast::<OrchestratorError>()
                            .expect("admission error"));
                    }
                    let failure_kind = classify_llm_error(&err);
                    let max_attempts = resolve_llm_max_attempts(failure_kind);
                    let should_retry = !early_action_executed.load(AtomicOrdering::Relaxed)
                        && attempt < max_attempts;
                    let retry_delay = resolve_llm_retry_delay(attempt, failure_kind);
                    let http_status = err.chain().find_map(|source| {
                        source
                            .downcast_ref::<crate::llm::LlmHttpError>()
                            .map(|failure| failure.status)
                    });
                    // A transport failure without an HTTP status is usually a
                    // gateway dropping the upload; log the request size so this
                    // is distinguishable from a provider outage in the field.
                    tracing::warn!(
                        session_id = %session_id,
                        attempt = attempt,
                        max_attempts = max_attempts,
                        delay_s = retry_delay.as_secs_f64(),
                        retry_reason = llm_retry_reason(failure_kind),
                        http_status = ?http_status,
                        request_bytes = request_bytes,
                        error = %err,
                        "llm request failed"
                    );
                    if emit_events && should_retry {
                        let mut retry_payload = json!({
                            "attempt": attempt,
                            "max_attempts": max_attempts,
                            "delay_s": retry_delay.as_secs_f64(),
                            "retry_reason": llm_retry_reason(failure_kind),
                            "stream": will_stream,
                            "will_retry": true,
                            "model": effective_config.model.clone().unwrap_or_default(),
                            "http_status": http_status,
                            "request_bytes": request_bytes,
                            "error": err.to_string(),
                        });
                        if let Value::Object(ref mut map) = retry_payload {
                            round_info.insert_into(map);
                        }
                        emitter.emit("llm_stream_retry", retry_payload).await;
                    }
                    last_err = err;
                    if !should_retry {
                        break;
                    }
                    if !retry_delay.is_zero() {
                        self.sleep_or_cancel(session_id, retry_delay).await?;
                    }
                }
            }
        }

        let elapsed_ms = call_started_at.elapsed().as_millis() as u64;
        let last_detail = last_err.to_string();
        let failure_kind = classify_llm_error(&last_err);
        let message_key = match failure_kind {
            LlmFailureKind::Unavailable => "error.llm_unavailable",
            LlmFailureKind::ImageUnsupported => "error.llm_image_unsupported",
            LlmFailureKind::ToolProtocol => "error.llm_tool_protocol",
            _ => "error.llm_call_failed",
        };
        // A provider outage that survived the in-request retry budget is a
        // different user situation from a single rejected call; say how many
        // attempts were made so the timeline explains the wait.
        let retry_summary = if attempt > 1 {
            Some(i18n::t_with_params(
                "error.llm_retry_summary",
                &HashMap::from([
                    ("attempts".to_string(), attempt.to_string()),
                    (
                        "seconds".to_string(),
                        format!("{:.1}", elapsed_ms as f64 / 1000.0),
                    ),
                ]),
            ))
        } else {
            None
        };
        let detail = match retry_summary {
            Some(summary) => format!("{last_detail} · {summary}"),
            None => last_detail,
        };
        let message = i18n::t_with_params(
            message_key,
            &HashMap::from([("detail".to_string(), detail)]),
        );
        let error_detail = json!({
            "attempts": attempt,
            "elapsed_ms": elapsed_ms,
            "http_status": last_err.chain().find_map(|source| {
                source
                    .downcast_ref::<crate::llm::LlmHttpError>()
                    .map(|failure| failure.status)
            }),
            "request_bytes": request_bytes,
            "model": effective_config.model.clone().unwrap_or_default(),
        });
        match failure_kind {
            LlmFailureKind::ContextWindow => Err(OrchestratorError::new(
                "CONTEXT_WINDOW_EXCEEDED",
                message,
                Some(error_detail),
            )),
            LlmFailureKind::ImageUnsupported => Err(OrchestratorError::new(
                "LLM_IMAGE_UNSUPPORTED",
                message,
                Some(error_detail),
            )),
            LlmFailureKind::ToolProtocol => Err(OrchestratorError::new(
                "LLM_TOOL_PROTOCOL",
                message,
                Some(error_detail),
            )),
            LlmFailureKind::Unavailable => Err(OrchestratorError::new(
                "LLM_UNAVAILABLE",
                message,
                Some(error_detail),
            )),
            LlmFailureKind::Permanent => Err(OrchestratorError::new(
                "LLM_REQUEST_REJECTED",
                message,
                Some(error_detail),
            )),
            LlmFailureKind::Other => Err(OrchestratorError::new(
                "INTERNAL_ERROR",
                message,
                Some(error_detail),
            )),
        }
    }
}

#[cfg(test)]
fn classify_llm_failure(message: &str) -> LlmFailureKind {
    if is_image_input_unsupported_error_text(message) {
        return LlmFailureKind::ImageUnsupported;
    }
    if is_tool_protocol_error_text(message) {
        return LlmFailureKind::ToolProtocol;
    }
    if is_context_window_error_text(message) {
        return LlmFailureKind::ContextWindow;
    }
    if is_llm_unavailable_error_text(message) {
        return LlmFailureKind::Unavailable;
    }
    LlmFailureKind::Other
}

fn classify_llm_error(error: &anyhow::Error) -> LlmFailureKind {
    if let Some(failure) = error
        .chain()
        .find_map(|source| source.downcast_ref::<crate::llm::LlmHttpError>())
    {
        if is_image_input_unsupported_error_text(&failure.to_string()) {
            return LlmFailureKind::ImageUnsupported;
        }
        if is_tool_protocol_error_text(&failure.to_string()) {
            return LlmFailureKind::ToolProtocol;
        }
        if matches!(failure.status, 400 | 413 | 422)
            && (failure.kind == Some(crate::llm::ProviderFailureKind::ContextWindow)
                || (matches!(
                    failure.kind,
                    None | Some(crate::llm::ProviderFailureKind::InvalidRequest)
                ) && is_context_window_error_text(&failure.to_string())))
        {
            return LlmFailureKind::ContextWindow;
        }
        return if failure.retryable() {
            LlmFailureKind::Unavailable
        } else {
            LlmFailureKind::Permanent
        };
    }
    if let Some(failure) = error
        .chain()
        .find_map(|source| source.downcast_ref::<crate::llm::LlmPayloadError>())
    {
        if is_image_input_unsupported_error_text(&failure.to_string()) {
            return LlmFailureKind::ImageUnsupported;
        }
        match failure.kind {
            Some(crate::llm::ProviderFailureKind::InvalidRequest)
                if is_context_window_error_text(&failure.to_string()) =>
            {
                return LlmFailureKind::ContextWindow;
            }
            Some(crate::llm::ProviderFailureKind::InvalidRequest) => {
                return LlmFailureKind::Permanent;
            }
            Some(crate::llm::ProviderFailureKind::Permanent) => return LlmFailureKind::Permanent,
            Some(crate::llm::ProviderFailureKind::ContextWindow) => {
                return LlmFailureKind::ContextWindow;
            }
            Some(crate::llm::ProviderFailureKind::Transient) => return LlmFailureKind::Unavailable,
            None => {}
        }
    }
    if error.is::<crate::services::cloud::CloudSessionExpired>()
        || error.is::<crate::services::cloud::CloudQuotaInsufficient>()
    {
        return LlmFailureKind::Permanent;
    }
    let message = error.to_string();
    if is_image_input_unsupported_error_text(&message) {
        return LlmFailureKind::ImageUnsupported;
    }
    if is_tool_protocol_error_text(&message) {
        return LlmFailureKind::ToolProtocol;
    }
    if is_context_window_error_text(&message) {
        return LlmFailureKind::ContextWindow;
    }
    if is_llm_request_transport_error(error) || is_llm_unavailable_error_text(&message) {
        return LlmFailureKind::Unavailable;
    }
    LlmFailureKind::Other
}

/// provider 明确表示“这个模型看不到图片”。常见于文本模型配上视觉工具后，
/// 网关尝试用另一个模型代述图片却失败。这个错误是稳定能力问题，重试同一份
/// 带图请求只会持续失败，执行器会降级为纯文本后继续。
fn is_image_input_unsupported_error_text(message: &str) -> bool {
    let normalized = message.trim().to_ascii_lowercase();
    if normalized.is_empty() {
        return false;
    }
    [
        "can't see images",
        "cannot see images",
        "can not see images",
        "can't see the image",
        "cannot see the image",
        "does not support image",
        "doesn't support image",
        "not support image input",
        "image input is not supported",
        "image inputs are not supported",
        "image input not supported",
        "unsupported image input",
        "no vision capability",
        "does not have vision",
        "不支持图片",
        "不支持图像",
        "无法识图",
        "无法识别图片",
        "不支持视觉",
    ]
    .iter()
    .any(|needle| normalized.contains(needle))
}

fn is_llm_request_transport_error(error: &anyhow::Error) -> bool {
    error.chain().any(|source| {
        source.downcast_ref::<reqwest::Error>().is_some_and(|err| {
            err.is_timeout()
                || err.is_connect()
                || err.is_request()
                || err.is_body()
                || err.is_decode()
        })
    })
}

fn is_llm_unavailable_error_text(message: &str) -> bool {
    let normalized = message.trim().to_ascii_lowercase();
    if normalized.is_empty() {
        return false;
    }
    [
        "error sending request",
        "error trying to connect",
        "connection refused",
        "connection reset",
        "connection aborted",
        "connection closed",
        "server disconnected",
        "broken pipe",
        "failed to connect",
        "timed out",
        "timeout",
        "dns error",
        "too many requests",
        "rate limit",
        "bad gateway",
        "gateway timeout",
        "internal server error",
        "temporarily unavailable",
        "service unavailable",
        "unavailable_error",
        "error decoding response body",
        "read llm response body",
        "read body failed",
        "error reading a body from connection",
        "unexpected eof",
        "unexpected end of file",
        "end of file before message length reached",
        "loading model",
        "429",
        "500 internal server error",
        "502 bad gateway",
        "503",
        "504 gateway timeout",
        "empty response",
        "without payload",
        "without a completed response",
        "llm stream invalid utf-8",
        "llm stream ended with incomplete utf-8",
        "llm stream json parse failed",
        "without content",
        "without content, reasoning, or tool calls",
        "did not return a displayable final answer",
        "no choices",
    ]
    .iter()
    .any(|needle| normalized.contains(needle))
}

fn is_tool_protocol_error_text(message: &str) -> bool {
    let normalized = message.trim().to_ascii_lowercase();
    if normalized.is_empty() {
        return false;
    }
    let mentions_tool = normalized.contains("工具") || normalized.contains("tool");
    if mentions_tool && normalized.contains("未返回完整") {
        return true;
    }
    if normalized.contains("符合工具选择要求") || normalized.contains("工具选择要求")
    {
        return true;
    }
    mentions_tool
        && [
            "did not return a complete",
            "did not return a valid",
            "incomplete tool call",
            "invalid tool call",
            "tool call is incomplete",
            "tool call was not completed",
        ]
        .iter()
        .any(|needle| normalized.contains(needle))
}

fn resolve_llm_max_attempts(failure_kind: LlmFailureKind) -> u32 {
    if matches!(
        failure_kind,
        LlmFailureKind::Permanent
            | LlmFailureKind::ContextWindow
            | LlmFailureKind::ImageUnsupported
            | LlmFailureKind::ToolProtocol
    ) {
        1
    } else if matches!(failure_kind, LlmFailureKind::Unavailable) {
        DEFAULT_LLM_MAX_ATTEMPTS.max(LLM_UNAVAILABLE_MIN_RETRIES.saturating_add(1))
    } else {
        DEFAULT_LLM_MAX_ATTEMPTS
    }
}

fn resolve_llm_retry_delay(attempt: u32, failure_kind: LlmFailureKind) -> Duration {
    if matches!(failure_kind, LlmFailureKind::Unavailable) {
        let index = attempt.saturating_sub(1) as usize;
        let delay_ms = LLM_UNAVAILABLE_RETRY_DELAYS_MS
            .get(index)
            .copied()
            .unwrap_or(*LLM_UNAVAILABLE_RETRY_DELAYS_MS.last().unwrap_or(&30_000));
        Duration::from_millis(delay_ms)
    } else {
        Duration::from_secs_f64((attempt as f64).min(3.0))
    }
}

fn llm_retry_reason(failure_kind: LlmFailureKind) -> &'static str {
    match failure_kind {
        LlmFailureKind::ContextWindow => "context_window",
        LlmFailureKind::ImageUnsupported => "image_unsupported",
        LlmFailureKind::ToolProtocol => "tool_protocol",
        LlmFailureKind::Unavailable => "llm_unavailable",
        LlmFailureKind::Other => "provider_error",
        LlmFailureKind::Permanent => "request_rejected",
    }
}

pub(super) fn is_context_window_error_text(message: &str) -> bool {
    let normalized = message.trim().to_ascii_lowercase();
    if normalized.is_empty() {
        return false;
    }
    [
        "context_length_exceeded",
        "context_window_exceeded",
        "context length",
        "context window",
        "context window of this model",
        "maximum context",
        "maximum context length",
        "max context",
        "context size",
        "too many tokens",
        "your input exceeds the context window",
        "input exceeds the context window",
        "input exceeds the model's context window",
        "prompt is too long",
        "prompt too long",
        "input is too long",
        "input length should be",
        "range of input length",
        "range of prompt length",
        "input length exceeds",
        "input token count",
        "prompt token count",
        "maximum number of tokens",
        "requested tokens",
        "requested token count",
        "context overflow",
        "token limit exceeded",
        "reduce the length",
        "exceeds the model's context window",
        "exceeds the available context size",
        "this model's maximum context length is",
        "requested tokens exceed",
        "maximum input length",
        "input too large",
        "prompt exceeds",
        "上下文窗口",
        "上下文长度",
        "超出模型上下文",
        "超过模型上下文",
        "超出最大上下文",
        "超过最大上下文",
        "提示词过长",
        "输入太长",
        "输入长度应在",
        "长度范围",
        "最大输入长度",
        "最大上下文长度",
    ]
    .iter()
    .any(|needle| normalized.contains(needle))
}

pub(super) fn extract_context_window_limit_hint(message: &str) -> Option<i64> {
    let text = message.trim();
    if text.is_empty() {
        return None;
    }
    let regexes = context_window_limit_hint_regexes();
    for regex in regexes {
        if let Some(captures) = regex.captures(text) {
            let raw = captures.get(1).map(|matched| matched.as_str());
            if let Some(raw) = raw {
                if let Some(value) = parse_context_limit_number(raw) {
                    return Some(value);
                }
            }
        }
    }
    None
}

fn context_window_limit_hint_regexes() -> &'static Vec<Regex> {
    static REGEXES: OnceLock<Vec<Regex>> = OnceLock::new();
    REGEXES.get_or_init(|| {
        let patterns = [
            r"(?i)this model['’]s maximum context length is\s*([0-9][0-9_,]*)",
            r"(?i)maximum\s+context(?:\s+window)?\s+length\s+is\s*([0-9][0-9_,]*)",
            r"(?i)context window(?: of this model)?(?: is|:)?\s*([0-9][0-9_,]*)",
            r"(?i)input length should be\s*\[\s*\d+\s*[,，]\s*([0-9][0-9_,]*)\s*\]",
            r"(?i)range of input length should be\s*\[\s*\d+\s*[,，]\s*([0-9][0-9_,]*)\s*\]",
            r"(?i)range of prompt length should be\s*\[\s*\d+\s*[,，]\s*([0-9][0-9_,]*)\s*\]",
            r"(?i)tokens?\s*\+\s*max_new_tokens\s*must\s*be\s*<=\s*([0-9][0-9_,]*)",
            r"(?i)at most\s*([0-9][0-9_,]*)\s*tokens",
            r"最大(?:上下文|输入)(?:长度|窗口)?[^0-9]{0,12}([0-9][0-9_,]*)",
            r"上下文(?:长度|窗口)[^0-9]{0,12}([0-9][0-9_,]*)",
            r"长度范围[^\[]*\[\s*\d+\s*[,，]\s*([0-9][0-9_,]*)\s*\]",
        ];
        patterns
            .iter()
            .filter_map(|pattern| compile_regex(pattern, "context_window_limit_hint"))
            .collect()
    })
}

fn parse_context_limit_number(raw: &str) -> Option<i64> {
    let digits = raw
        .chars()
        .filter(|ch| ch.is_ascii_digit())
        .collect::<String>();
    if digits.is_empty() {
        return None;
    }
    digits.parse::<i64>().ok().filter(|value| *value > 0)
}

#[cfg(test)]
mod tests {
    use super::{
        build_context_cache_probe, classify_llm_failure, extract_context_window_limit_hint,
        is_context_window_error_text, is_image_input_unsupported_error_text,
        is_llm_unavailable_error_text, llm_retry_reason, resolve_llm_max_attempts,
        resolve_llm_retry_delay, LlmFailureKind, DEFAULT_LLM_MAX_ATTEMPTS,
        LLM_UNAVAILABLE_MIN_RETRIES,
    };
    use crate::core::config::LlmModelConfig;
    use crate::llm::ChatMessage;
    use serde_json::json;
    use std::time::{Duration, Instant};

    fn test_message(role: &str, content: &str) -> ChatMessage {
        ChatMessage {
            role: role.to_string(),
            content: json!(content),
            reasoning_content: None,
            anthropic_thinking_blocks: None,
            responses_reasoning: None,
            tool_calls: None,
            tool_call_id: None,
        }
    }

    #[test]
    fn output_timing_reports_stream_chunk_diagnostics() {
        let request_start = Instant::now();
        let first = request_start + Duration::from_millis(120);
        let second = first + Duration::from_millis(35);
        let end = second + Duration::from_millis(10);
        let mut timing = super::OutputTiming::default();

        timing.mark_output(first, 4, 0);
        timing.mark_output(second, 2, 3);

        let payload = timing
            .stream_timing_payload(request_start, end)
            .expect("stream timing payload");
        assert_eq!(payload["chunk_count"], json!(2));
        assert_eq!(payload["content_delta_chars"], json!(6));
        assert_eq!(payload["reasoning_delta_chars"], json!(3));
        assert_eq!(payload["prefill_ms"], json!(120));
        assert_eq!(payload["decode_ms"], json!(35));
        assert_eq!(payload["max_chunk_gap_ms"], json!(35));
        // One reasoning chunk still measures up to the response boundary.
        assert_eq!(payload["reasoning_ms"], json!(10));
    }

    #[test]
    fn output_timing_measures_the_reasoning_span_on_its_own() {
        let start = Instant::now();
        let mut timing = super::OutputTiming::default();
        timing.mark_output(start + Duration::from_secs(1), 0, 128);
        timing.mark_output(start + Duration::from_secs(4), 0, 128);
        timing.mark_output(start + Duration::from_secs(5), 32, 0);
        timing.mark_output(start + Duration::from_secs(9), 32, 0);
        let end = start + Duration::from_secs(10);

        let payload = timing
            .stream_timing_payload(start, end)
            .expect("stream timing payload");
        // Thinking ends when the answer starts; it must not inherit the answer
        // decode interval, and the visible decode must stay answer-only.
        assert_eq!(payload["reasoning_ms"], json!(3000));
        assert_eq!(payload["content_decode_ms"], json!(4000));
    }

    #[test]
    fn output_timing_measures_single_reasoning_chunk_until_response_end() {
        let start = Instant::now();
        let mut timing = super::OutputTiming::default();
        timing.mark_output(start + Duration::from_secs(1), 0, 64);
        let end = start + Duration::from_secs(3);

        let payload = timing
            .stream_timing_payload(start, end)
            .expect("stream timing payload");
        assert_eq!(payload["reasoning_ms"], json!(2000));
        // A reasoning-only round reports no visible answer timing.
        assert!(payload["content_decode_ms"].is_null());
    }

    #[test]
    fn output_timing_excludes_reasoning_and_empty_tool_chunks_from_decode() {
        let start = Instant::now();
        let mut timing = super::OutputTiming::default();
        timing.mark_output(start + Duration::from_secs(1), 0, 128);
        timing.mark_output(start + Duration::from_secs(60), 0, 128);
        timing.mark_output(start + Duration::from_secs(61), 8, 0);
        timing.mark_output(start + Duration::from_secs(63), 8, 0);
        timing.mark_output(start + Duration::from_secs(65), 0, 0);
        assert_eq!(
            timing.durations(start, start + Duration::from_secs(66)),
            (Some(1.0), Some(2.0))
        );
    }

    #[test]
    fn tool_round_visible_timing_survives_turn_stats_serialization() {
        let start = Instant::now();
        let mut timing = super::OutputTiming::default();
        timing.mark_output(start + Duration::from_secs(1), 0, 128);
        timing.mark_output(start + Duration::from_secs(10), 32, 0);
        timing.mark_output(start + Duration::from_secs(12), 32, 0);
        // Tool argument chunks do not add visible text or extend its interval.
        timing.mark_output(start + Duration::from_secs(20), 0, 0);
        let (prefill, decode) = timing.durations(start, start + Duration::from_secs(21));
        let summary = crate::core::llm_speed::LlmSpeedSummary::from_usage_and_durations(
            Some(1000),
            Some(32),
            prefill,
            decode,
        );
        let mut accumulator = crate::core::llm_speed::TurnDecodeSpeedAccumulator::default();
        accumulator.record_summary(&summary);
        let mut stats = serde_json::Map::new();
        accumulator.insert_into_map(&mut stats);
        let restored: serde_json::Value =
            serde_json::from_str(&serde_json::to_string(&stats).unwrap()).unwrap();
        assert_eq!(restored["visible_decode_speed_tps"], json!(16.0));
        assert_eq!(restored["visible_decode_duration_s"], json!(2.0));
        assert_eq!(restored["visible_decode_measured"], json!(true));
    }

    #[test]
    fn output_timing_never_fabricates_a_decode_span_for_single_visible_chunk() {
        let start = Instant::now();
        let content = start + Duration::from_secs(1);
        let end = content + Duration::from_secs(2);
        let mut timing = super::OutputTiming::default();
        timing.mark_output(content, 64, 0);

        // 单 chunk 响应没有可测量的生成区间：不能拿响应边界凑时长，
        // 否则 35 tokens / 0.3ms 会显示成十万级 t/s。
        assert_eq!(timing.durations(start, end), (Some(1.0), None));
        let payload = timing
            .stream_timing_payload(start, end)
            .expect("stream timing payload");
        assert!(payload["content_decode_ms"].is_null());
    }

    #[test]
    fn output_timing_ignores_buffered_bursts_shorter_than_the_measure_floor() {
        let start = Instant::now();
        let first = start + Duration::from_secs(1);
        let second = first + Duration::from_millis(1);
        let end = second + Duration::from_secs(2);
        let mut timing = super::OutputTiming::default();
        timing.mark_output(first, 32, 0);
        timing.mark_output(second, 32, 0);

        assert_eq!(timing.durations(start, end), (Some(1.0), None));
        let payload = timing
            .stream_timing_payload(start, end)
            .expect("stream timing payload");
        assert!(payload["content_decode_ms"].is_null());
    }

    #[test]
    fn detects_image_input_unsupported_errors() {
        let text = r#"LLM request failed: HTTP 502 {"error":{"message":"model \"doubaowork/person-deepseek-v4-1-flash\" can't see images, and \"vision-model\" couldn't describe the image for it."}}"#;
        assert!(is_image_input_unsupported_error_text(text));
        assert_eq!(classify_llm_failure(text), LlmFailureKind::ImageUnsupported);
        assert_eq!(
            resolve_llm_max_attempts(LlmFailureKind::ImageUnsupported),
            1
        );
        assert!(!is_image_input_unsupported_error_text(
            "LLM request failed: HTTP 502 Bad Gateway"
        ));
        assert!(is_image_input_unsupported_error_text(
            "当前模型不支持图片输入"
        ));
    }

    #[test]
    fn detects_context_window_error_from_common_phrases() {
        assert!(is_context_window_error_text(
            "LLM call failed: context_length_exceeded"
        ));
        assert!(is_context_window_error_text(
            "Prompt is too long and exceeds the model's context window."
        ));
        assert!(is_context_window_error_text(
            "This model's maximum context length is 16384 tokens, but you requested 19000 tokens."
        ));
        assert!(is_context_window_error_text(
            "input exceeds the available context size"
        ));
        assert!(is_context_window_error_text(
            "Your input exceeds the context window of this model. Please adjust your input and try again."
        ));
        assert!(is_context_window_error_text(
            "InternalError.Algo.InvalidParameter: Range of input length should be [1, 258048]"
        ));
        assert!(is_context_window_error_text(
            "模型调用失败: prompt too long"
        ));
    }

    #[test]
    fn ignores_non_context_window_error_messages() {
        assert!(!is_context_window_error_text(
            "LLM call failed: invalid api key"
        ));
        assert!(!is_context_window_error_text("network timeout"));
    }

    #[test]
    fn detects_context_window_error_from_chinese_phrases() {
        assert!(is_context_window_error_text(
            "模型调用失败：超过模型上下文窗口，请缩短输入后重试。"
        ));
        assert!(is_context_window_error_text(
            "提示词过长，超出最大上下文长度。"
        ));
    }

    #[test]
    fn extracts_context_window_limit_hint_from_common_errors() {
        assert_eq!(
            extract_context_window_limit_hint(
                "This model's maximum context length is 16384 tokens, but you requested 19000 tokens."
            ),
            Some(16384)
        );
        assert_eq!(
            extract_context_window_limit_hint(
                "InternalError.Algo.InvalidParameter: Range of input length should be [1, 258048]"
            ),
            Some(258048)
        );
        assert_eq!(
            extract_context_window_limit_hint(
                "MindIE request failed: Range of prompt length should be [1, 12288]"
            ),
            Some(12288)
        );
        assert_eq!(
            extract_context_window_limit_hint(
                "提示词过长：最大上下文长度为 32768，当前请求 40012。"
            ),
            Some(32768)
        );
        assert_eq!(extract_context_window_limit_hint("network timeout"), None);
    }

    #[test]
    fn detects_llm_unavailable_transport_errors() {
        assert!(is_llm_unavailable_error_text(
            "error sending request for url (http://127.0.0.1:8001/v1/chat/completions)"
        ));
        assert!(is_llm_unavailable_error_text(
            "LLM stream request failed: 503 {\"error\":{\"message\":\"Loading model\"}}"
        ));
        assert!(is_llm_unavailable_error_text(
            "error decoding response body"
        ));
        assert!(is_llm_unavailable_error_text(
            "LLM stream request failed: 200 OK (read body failed: error decoding response body)"
        ));
        assert!(is_llm_unavailable_error_text("read llm response body"));
        assert!(is_llm_unavailable_error_text(
            "LLM request failed: 429 Too Many Requests"
        ));
        assert!(is_llm_unavailable_error_text(
            "LLM stream request failed: 500 Internal Server Error"
        ));
        assert!(is_llm_unavailable_error_text(
            "LLM returned empty response without content, reasoning, or tool calls"
        ));
        assert!(is_llm_unavailable_error_text(
            "LLM stream finished with [DONE] but without payload; fallback request failed"
        ));
        assert!(matches!(
            classify_llm_failure("connection refused"),
            LlmFailureKind::Unavailable
        ));
        assert!(matches!(
            classify_llm_failure("error decoding response body"),
            LlmFailureKind::Unavailable
        ));
        assert!(matches!(
            classify_llm_failure("LLM request failed: 500 Internal Server Error"),
            LlmFailureKind::Unavailable
        ));
        assert!(matches!(
            classify_llm_failure("LLM returned empty response without content"),
            LlmFailureKind::Unavailable
        ));
    }

    #[test]
    fn llm_unavailable_retries_use_floor_and_long_backoff() {
        let attempts = resolve_llm_max_attempts(LlmFailureKind::Unavailable);
        assert_eq!(attempts, LLM_UNAVAILABLE_MIN_RETRIES + 1);
        assert_eq!(
            resolve_llm_retry_delay(1, LlmFailureKind::Unavailable).as_millis(),
            1_200
        );
        assert_eq!(
            resolve_llm_retry_delay(5, LlmFailureKind::Unavailable).as_secs(),
            20
        );
        assert_eq!(
            llm_retry_reason(LlmFailureKind::Unavailable),
            "llm_unavailable"
        );
    }

    #[test]
    fn non_unavailable_llm_failures_use_fixed_internal_attempt_budget() {
        assert_eq!(
            resolve_llm_max_attempts(LlmFailureKind::Other),
            DEFAULT_LLM_MAX_ATTEMPTS
        );
        assert_eq!(resolve_llm_max_attempts(LlmFailureKind::ContextWindow), 1);
        assert_eq!(resolve_llm_max_attempts(LlmFailureKind::Permanent), 1);
    }

    #[test]
    fn typed_http_status_takes_precedence_over_error_body_and_outer_context() {
        for status in [400, 401, 403, 404, 422] {
            let error = anyhow::Error::new(crate::llm::LlmHttpError::new(
                status,
                r#"{"error":{"message":"upstream timeout 429"}}"#,
            ))
            .context("503 service unavailable");
            assert_eq!(super::classify_llm_error(&error), LlmFailureKind::Permanent);
        }
        let error = anyhow::Error::new(crate::llm::LlmHttpError::new(
            400,
            r#"{"error":{"message":"context length exceeded"}}"#,
        ));
        assert_eq!(
            super::classify_llm_error(&error),
            LlmFailureKind::ContextWindow
        );
        let error = anyhow::Error::new(crate::llm::LlmHttpError::new(
            429,
            r#"{"error":{"code":"insufficient_quota"}}"#,
        ));
        assert_eq!(super::classify_llm_error(&error), LlmFailureKind::Permanent);
    }

    #[test]
    fn typed_payload_failure_codes_survive_context_wrapping() {
        for (payload, expected) in [
            (
                json!({"error":{"code":"invalid_api_key","message":"timeout 429 context length exceeded"}}),
                LlmFailureKind::Permanent,
            ),
            (
                json!({"error":{"type":"authentication_error","message":"context length exceeded"}}),
                LlmFailureKind::Permanent,
            ),
            (
                json!({"type":"error","code":"rate_limit_exceeded","message":"context length exceeded"}),
                LlmFailureKind::Unavailable,
            ),
            (
                json!({"type":"response.failed","response":{"error":{"code":"server_error"}}}),
                LlmFailureKind::Unavailable,
            ),
            (
                json!({"error":{"code":"context_length_exceeded","type":"invalid_request_error"}}),
                LlmFailureKind::ContextWindow,
            ),
            (
                json!({"error":{"code":"unrecognized_fixture","type":"overloaded_error"}}),
                LlmFailureKind::Unavailable,
            ),
            (
                json!({"error":{"type":"invalid_request_error","message":"context length exceeded"}}),
                LlmFailureKind::ContextWindow,
            ),
            (
                json!({"error":{"type":"invalid_request_error","message":"invalid fixture field"}}),
                LlmFailureKind::Permanent,
            ),
        ] {
            let error =
                anyhow::Error::new(crate::llm::LlmPayloadError::from_payload(&payload).unwrap())
                    .context("provider failure wrapped by caller");
            assert_eq!(super::classify_llm_error(&error), expected, "{payload}");
        }
        for message in [
            "LLM stream invalid UTF-8",
            "LLM stream ended with incomplete UTF-8",
            "LLM stream json parse failed",
        ] {
            assert_eq!(
                super::classify_llm_error(&anyhow::anyhow!(message)),
                LlmFailureKind::Unavailable
            );
        }
    }

    #[test]
    fn context_cache_probe_hashes_append_only_prefixes() {
        let previous = vec![
            test_message("system", "stable system"),
            test_message("user", "first"),
            test_message("assistant", "answer"),
        ];
        let mut appended = previous.clone();
        appended.push(test_message("assistant", "follow up answer"));
        appended.push(test_message("user", "next"));

        let previous_probe = build_context_cache_probe(&previous, None);
        let appended_probe = build_context_cache_probe(&appended, None);

        assert_eq!(
            previous_probe.get("message_hash"),
            appended_probe.get("prefix_without_last_two_hash")
        );
        assert_ne!(
            previous_probe.get("message_hash"),
            appended_probe.get("message_hash")
        );
    }

    #[test]
    fn context_cache_probe_marks_native_tools_prefix_risk() {
        let messages = vec![test_message("system", "stable system")];
        let tools = vec![json!({
            "type": "function",
            "function": {
                "name": "demo",
                "description": "Demo tool",
                "parameters": { "type": "object" },
            }
        })];
        let probe = build_context_cache_probe(&messages, Some(&tools));

        assert_eq!(probe.get("tool_transport"), Some(&json!("native_tools")));
        assert_eq!(
            probe.get("raw_prompt_prefix_stability_risk"),
            Some(&json!(
                "native tools may be injected by the model server chat template outside the message prefix"
            ))
        );
    }

    #[test]
    fn native_tools_keep_streaming_until_retry_recovery() {
        let config = LlmModelConfig {
            provider: Some("vllm_ascend".to_string()),
            base_url: Some("http://10.10.10.10:8000/v1".to_string()),
            ..Default::default()
        };

        assert!(!crate::llm::should_disable_streaming_for_native_tools(
            &config, true
        ));
        assert!(!crate::llm::should_disable_streaming_for_native_tools(
            &config, false
        ));
    }
}

#[cfg(test)]
mod cloud_fallback_tests {
    use super::fallback_llm_model;
    use crate::config::{Config, LlmModelConfig};

    fn model(provider: &str) -> LlmModelConfig {
        LlmModelConfig {
            provider: Some(provider.to_string()),
            model: Some("m".to_string()),
            model_type: Some("llm".to_string()),
            enable: Some(true),
            ..Default::default()
        }
    }

    #[test]
    fn resolve_llm_config_fallback_skips_synthesized_cloud_models() {
        let mut config = Config::default();
        config
            .llm
            .models
            .insert("cloud/a".to_string(), model("wunder_cloud"));
        config
            .llm
            .models
            .insert("local-b".to_string(), model("openai_compatible"));

        let (name, _) = fallback_llm_model(&config).expect("local fallback");
        assert_eq!(name, "local-b");
    }

    #[test]
    fn resolve_llm_config_fallback_never_auto_selects_cloud_only() {
        let mut config = Config::default();
        config
            .llm
            .models
            .insert("cloud/a".to_string(), model("wunder_cloud"));

        assert!(fallback_llm_model(&config).is_none());
    }
}
