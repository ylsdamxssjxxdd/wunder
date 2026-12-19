// LLM 适配：支持 OpenAI 兼容的 Chat Completions 调用。
use crate::config::LlmModelConfig;
use crate::schemas::TokenUsage;
use crate::services::cloud::{
    network_error_summary, shared as cloud_shared, CloudQuotaInsufficient, CloudSessionExpired,
    CLOUD_PROVIDER, CLOUD_QUEUE_JITTER_MS, CLOUD_QUEUE_MAX_WAIT_SECS,
};
use anyhow::{anyhow, Context, Result};
use futures::StreamExt;
use reqwest::Client;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tracing::warn;

mod admission;
pub(crate) mod benchmark;
mod context_probe;
mod failure;
mod image_files;
pub(crate) use failure::{
    summarize_llm_transport_error, LlmHttpError, LlmPayloadError, ProviderFailureKind,
};
#[cfg(test)]
mod failure_tests;
pub(crate) mod output;
mod payload;
mod prompt_cache;
mod provider;
mod response;
mod responses;
mod responses_prefix;
#[cfg(test)]
mod thinking_replay_tests;
pub(crate) use responses::REPLAY_FIELD as RESPONSES_REASONING_FIELD;
pub(crate) use responses::{uses_openai_action_tools, uses_openai_responses};
pub(crate) use responses_prefix::ResponsesPrefix;
#[cfg(test)]
mod responses_tests;
mod usage;
#[cfg(test)]
use prompt_cache::apply_anthropic_prompt_cache;
use prompt_cache::{anthropic_cache_tail, apply_anthropic_prompt_cache_with_state};
#[cfg(test)]
mod prompt_cache_tests;
use usage::{merge_anthropic_usage, normalize_usage};
mod stream_decode;
mod stream_tool;
#[cfg(test)]
use context_probe::normalize_root_url;
use context_probe::{build_headers, normalize_api_key_token};
pub use context_probe::{
    discover_openai_models, discover_provider_models, probe_openai_context_window,
};
use payload::{
    build_responses_input, normalize_chat_tool_definition, normalize_responses_tool_definition,
    sanitize_chat_messages,
};
use provider::{
    build_anthropic_messages_endpoint, build_openai_resource_endpoint, resolve_base_url,
    should_strip_openai_tool_schema,
};
pub use provider::{
    build_model_auth_headers, build_openai_model_resource_endpoint, is_openai_compatible_provider,
    merge_model_candidates, model_candidate_for, model_candidates_for_provider,
    normalize_openai_api_mode, normalize_provider, provider_default_base_url,
    resolve_model_base_url, resolve_openai_api_mode, should_disable_streaming_for_native_tools,
    supports_model_discovery, uses_anthropic_messages, uses_deepseek_messages, ModelCandidate,
    PROVIDER_PRESETS,
};
#[cfg(test)]
use response::extract_tool_calls;
use response::{
    anthropic_thinking_blocks, build_anthropic_messages, extract_responses_output,
    has_stream_tool_activity, is_false_tool_stop_reason, openai_tool_definition_to_anthropic_tool,
    parse_anthropic_body, parse_chat_completion_body, parse_responses_body,
};
#[cfg(test)]
use stream_tool::merge_stream_delta_field;
use stream_tool::{
    finalize_stream_tool_calls, merge_stream_tool_call_item, resolve_stream_tool_call_arguments,
    resolve_stream_tool_call_name, update_responses_custom_tool_input,
    update_responses_tool_call_arguments, update_responses_tool_call_from_item,
    update_stream_tool_calls_delta, update_stream_tool_calls_snapshot,
    upsert_normalized_tool_calls, StreamToolCall, StreamToolFieldMode,
};

const DEFAULT_OPENAI_BASE_URL: &str = "https://api.openai.com/v1";
const DEFAULT_ANTHROPIC_BASE_URL: &str = "https://api.anthropic.com/v1";
const DEFAULT_OPENROUTER_BASE_URL: &str = "https://openrouter.ai/api/v1";
const DEFAULT_SILICONFLOW_BASE_URL: &str = "https://api.siliconflow.cn/v1";
const DEFAULT_DEEPSEEK_BASE_URL: &str = "https://api.deepseek.com/anthropic";
const DEFAULT_MOONSHOT_BASE_URL: &str = "https://api.moonshot.ai/v1";
const DEFAULT_QWEN_BASE_URL: &str = "https://dashscope.aliyuncs.com/compatible-mode/v1";
const DEFAULT_GROQ_BASE_URL: &str = "https://api.groq.com/openai/v1";
const DEFAULT_MISTRAL_BASE_URL: &str = "https://api.mistral.ai/v1";
const DEFAULT_TOGETHER_BASE_URL: &str = "https://api.together.xyz/v1";
const DEFAULT_GOOGLE_BASE_URL: &str = "https://generativelanguage.googleapis.com/v1beta/openai";
const DEFAULT_GOOGLE_VERTEX_BASE_URL: &str = "https://aiplatform.googleapis.com/v1";
const DEFAULT_ZAI_BASE_URL: &str = "https://api.z.ai/api/paas/v4";
const DEFAULT_MINIMAX_BASE_URL: &str = "https://api.minimax.io/v1";
const DEFAULT_XAI_BASE_URL: &str = "https://api.x.ai/v1";
const DEFAULT_CEREBRAS_BASE_URL: &str = "https://api.cerebras.ai/v1";
const DEFAULT_DEEPINFRA_BASE_URL: &str = "https://api.deepinfra.com/v1/openai";
const DEFAULT_FIREWORKS_BASE_URL: &str = "https://api.fireworks.ai/inference/v1";
const DEFAULT_NVIDIA_BASE_URL: &str = "https://integrate.api.nvidia.com/v1";
const DEFAULT_PERPLEXITY_BASE_URL: &str = "https://api.perplexity.ai";
const DEFAULT_VLLM_OMNI_BASE_URL: &str = "http://127.0.0.1:8000/v1";
const DEFAULT_GUFO_BASE_URL: &str = "http://127.0.0.1:8080/v1";
const DEFAULT_WHISPER_CPP_BASE_URL: &str = "http://127.0.0.1:8080";
const DEFAULT_OLLAMA_BASE_URL: &str = "http://127.0.0.1:11434/v1";
const DEFAULT_LMSTUDIO_BASE_URL: &str = "http://127.0.0.1:1234/v1";
const DEFAULT_MAX_OUTPUT_TOKENS: u32 = 8_192;
const DEFAULT_THINKING_TOKEN_BUDGET: u32 = 2_048;
const CHAT_COMPLETIONS_RESOURCE: &str = "chat/completions";
const RESPONSES_RESOURCE: &str = "responses";
const MESSAGES_RESOURCE: &str = "messages";
const EMBEDDINGS_RESOURCE: &str = "embeddings";
const ANTHROPIC_VERSION_HEADER_VALUE: &str = "2023-06-01";
const OPENAI_COMPAT_RESOURCE_SUFFIXES: [&[&str]; 4] = [
    &["chat", "completions"],
    &["responses"],
    &["embeddings"],
    &["models"],
];
const FINAL_RESPONSE_TOOL_NAMES: [&str; 2] = ["final_response", "最终回复"];
const FINAL_RESPONSE_STREAM_FIELD_NAMES: [&str; 3] = ["content", "answer", "message"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelType {
    Llm,
    Embedding,
    Asr,
    Tts,
    Image,
    Video,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolCallMode {
    ToolCall,
    FunctionCall,
    FreeformCall,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenAiApiMode {
    ChatCompletions,
    Responses,
}

pub fn normalize_model_type(value: Option<&str>) -> ModelType {
    let raw = value.unwrap_or("").trim();
    if raw.is_empty() {
        return ModelType::Llm;
    }
    match raw.to_ascii_lowercase().replace(['-', ' '], "_").as_str() {
        "embedding" | "embed" | "emb" => ModelType::Embedding,
        "asr"
        | "stt"
        | "speech_to_text"
        | "speech2text"
        | "audio_transcription"
        | "transcription"
        | "audio_to_text" => ModelType::Asr,
        "tts" | "speech" | "text_to_speech" | "text2speech" | "audio_speech" => ModelType::Tts,
        "image" | "draw" | "drawing" | "text_to_image" | "text2image" | "image_generation" => {
            ModelType::Image
        }
        "video" | "text_to_video" | "text2video" | "video_generation" | "movie" | "animation" => {
            ModelType::Video
        }
        _ => ModelType::Llm,
    }
}

pub fn is_embedding_model(config: &LlmModelConfig) -> bool {
    normalize_model_type(config.model_type.as_deref()) == ModelType::Embedding
}

pub fn is_llm_model(config: &LlmModelConfig) -> bool {
    normalize_model_type(config.model_type.as_deref()) == ModelType::Llm
}

pub fn is_asr_model(config: &LlmModelConfig) -> bool {
    normalize_model_type(config.model_type.as_deref()) == ModelType::Asr
}

pub fn is_tts_model(config: &LlmModelConfig) -> bool {
    normalize_model_type(config.model_type.as_deref()) == ModelType::Tts
}

pub fn is_image_model(config: &LlmModelConfig) -> bool {
    normalize_model_type(config.model_type.as_deref()) == ModelType::Image
}

pub fn is_video_model(config: &LlmModelConfig) -> bool {
    normalize_model_type(config.model_type.as_deref()) == ModelType::Video
}

pub fn normalize_tool_call_mode(value: Option<&str>) -> ToolCallMode {
    let raw = value.unwrap_or("").trim();
    if raw.is_empty() {
        return ToolCallMode::FunctionCall;
    }
    match raw.to_ascii_lowercase().replace(['-', ' '], "_").as_str() {
        "function_call" | "functioncall" | "function" | "fc" => ToolCallMode::FunctionCall,
        "freeform_call" | "freeformcall" | "freeform" | "custom_tool_call" => {
            ToolCallMode::FreeformCall
        }
        "tool_call" | "toolcall" | "tool" | "tag" | "xml" => ToolCallMode::ToolCall,
        _ => ToolCallMode::ToolCall,
    }
}

pub fn normalize_reasoning_effort(value: Option<&str>) -> Option<String> {
    let raw = value.unwrap_or("").trim();
    if raw.is_empty() {
        return None;
    }
    let normalized = raw.to_ascii_lowercase().replace(['-', ' '], "_");
    let canonical = match normalized.as_str() {
        "default" | "auto" | "inherit" => return None,
        "none" | "off" | "disable" | "disabled" => "none",
        "minimal" | "min" => "minimal",
        "low" => "low",
        "medium" | "med" | "normal" => "medium",
        "high" => "high",
        "xhigh" | "x_high" | "extra_high" | "very_high" => "xhigh",
        _ => return None,
    };
    Some(canonical.to_string())
}

fn disable_thinking_requested(config: &LlmModelConfig) -> bool {
    matches!(
        normalize_reasoning_effort(config.reasoning_effort.as_deref()).as_deref(),
        Some("none")
    )
}

/// DeepSeek 思考模式把 `reasoning_content` 当成历史契约：请求里每条带
/// `tool_calls` 的 assistant 消息都必须带上该字段，缺字段整条请求 400
/// （`The reasoning_content in the thinking mode must be passed back to the
/// API`），空字符串可以通过；请求显式 `reasoning_effort: "none"` 时服务端跳过
/// 校验。空输出恢复轮正好会关思考、不产生推理文本，若再被历史重建丢掉空字段，
/// 恢复轮之后第一个重新开思考的请求就会整条被拒。
fn requires_reasoning_content_passthrough(config: &LlmModelConfig) -> bool {
    if normalize_provider(config.provider.as_deref()) == "deepseek" {
        return true;
    }
    // 中转与自建网关常把 provider 写成 openai_compatible，只能靠地址或模型名识别。
    let deepseek_hosted = |value: Option<&str>| {
        value
            .unwrap_or("")
            .to_ascii_lowercase()
            .contains("deepseek")
    };
    deepseek_hosted(config.base_url.as_deref()) || deepseek_hosted(config.model.as_deref())
}

/// 只补空字段，不伪造内容：这类提供方要的是“字段在场”，空字符串即可通过。
fn backfill_reasoning_content(messages: &mut [ChatMessage], config: &LlmModelConfig) {
    if !requires_reasoning_content_passthrough(config) {
        return;
    }
    for message in messages {
        if message.role == "assistant"
            && message
                .tool_calls
                .as_ref()
                .is_some_and(|calls| !calls.is_null())
            && message.reasoning_content.is_none()
        {
            message.reasoning_content = Some(String::new());
        }
    }
}

fn should_retry_deepseek_without_thinking(
    status: u16,
    body: &str,
    config: &LlmModelConfig,
) -> bool {
    if status != 400 || !uses_deepseek_messages(config) || disable_thinking_requested(config) {
        return false;
    }
    let lower = body.to_ascii_lowercase();
    lower.contains("content[].thinking") && lower.contains("must be passed back")
}

// Detect provider-side rejection of the requested reasoning effort. vLLM
// answers 422 for values outside its protocol vocabulary and 400 for values
// outside the model chat template vocabulary; both bodies name the effort.
fn reasoning_effort_rejected(status: u16, body: &str) -> bool {
    if !matches!(status, 400 | 422 | 500) {
        return false;
    }
    let lower = body.to_ascii_lowercase();
    lower.contains("reasoning") && lower.contains("effort")
}

// Next degraded effort after a rejection. "medium" is the highest level
// shared by the OpenAI protocol vocabulary and hybrid Qwen chat templates,
// so it is the safest first fallback; after that the field is dropped and
// the model default applies.
fn degraded_reasoning_effort(current: &str) -> Option<Option<String>> {
    match current {
        "high" | "xhigh" => Some(Some("medium".to_string())),
        "minimal" | "low" | "medium" | "none" => Some(None),
        _ => None,
    }
}

fn should_emit_enable_thinking_flag(config: &LlmModelConfig) -> bool {
    matches!(
        normalize_provider(config.provider.as_deref()).as_str(),
        "openai_compatible" | "qwen" | "vllm" | "vllm_ascend" | "vllm_omni"
    )
}

fn should_emit_vllm_chat_template_kwargs(config: &LlmModelConfig) -> bool {
    let provider = normalize_provider(config.provider.as_deref());
    matches!(
        provider.as_str(),
        "openai_compatible" | "vllm" | "vllm_ascend" | "vllm_omni"
    )
}

/// Responses 的 `reasoning.effort` 是 OpenAI 标准字段，openai_compatible 网关
/// 仍按标准下发；只有明确配置成自建 vLLM 系时才把关闭信号收敛到
/// `enable_thinking=false`。
fn should_omit_none_effort_from_responses(config: &LlmModelConfig) -> bool {
    matches!(
        normalize_provider(config.provider.as_deref()).as_str(),
        "vllm" | "vllm_ascend" | "vllm_omni"
    )
}

fn resolved_max_output(config: &LlmModelConfig) -> u32 {
    config
        .max_output
        .filter(|value| *value > 0)
        .unwrap_or(DEFAULT_MAX_OUTPUT_TOKENS)
}

fn resolved_thinking_token_budget(config: &LlmModelConfig) -> Option<u32> {
    if disable_thinking_requested(config) || !is_llm_model(config) {
        return None;
    }
    Some(
        config
            .thinking_token_budget
            .filter(|value| *value > 0)
            .unwrap_or(DEFAULT_THINKING_TOKEN_BUDGET),
    )
}

/// 用户显式设置的思考预算。只有这种情况才在客户端做硬上限：未设置时把
/// 预算交给提供方默认值，避免擅自截断本来依赖长思考的任务。
fn explicit_thinking_token_budget(config: &LlmModelConfig) -> Option<u32> {
    if disable_thinking_requested(config) || !is_llm_model(config) {
        return None;
    }
    config.thinking_token_budget.filter(|value| *value > 0)
}

/// 把思考预算写进提供方认识的字段。此前统一向所有非 Anthropic 提供方发送
/// `thinking_token_budget`/`thinking_budget_tokens`，OpenAI、DeepSeek 等不识别
/// 的提供方会直接忽略，预算形同虚设；vLLM 只认前者，llama.cpp 只认后者，
/// DashScope/SiliconFlow 认 `thinking_budget`，OpenRouter 认 `reasoning.max_tokens`。
fn apply_thinking_budget(payload: &mut Value, config: &LlmModelConfig) {
    let Some(budget) = resolved_thinking_token_budget(config) else {
        return;
    };
    match normalize_provider(config.provider.as_deref()).as_str() {
        // vLLM 的 `thinking_token_budget` 与 llama.cpp 的 `thinking_budget_tokens`
        // 都是顶层字段，服务端会忽略自己不认识的扩展。
        "openai_compatible" | "vllm" | "vllm_ascend" | "vllm_omni" | "wunder_cloud" => {
            payload["thinking_token_budget"] = json!(budget);
            payload["thinking_budget_tokens"] = json!(budget);
        }
        // DashScope 与 SiliconFlow 的 OpenAI 兼容接口使用顶层 `thinking_budget`。
        "qwen" | "siliconflow" => {
            payload["enable_thinking"] = Value::Bool(true);
            payload["thinking_budget"] = json!(budget);
        }
        // OpenRouter 把预算归一化到 reasoning 对象里。
        "openrouter" => {
            let mut reasoning = payload
                .get("reasoning")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            reasoning.insert("max_tokens".to_string(), json!(budget));
            payload["reasoning"] = Value::Object(reasoning);
        }
        // OpenAI、DeepSeek、Moonshot 等没有预算字段，发送未知参数只会被拒绝
        // 或忽略；这类提供方由客户端硬上限兜底。
        _ => {}
    }
}

/// 提供方是否认识思考预算字段，与 `apply_thinking_budget` 的分支保持一致。
fn provider_accepts_thinking_budget(config: &LlmModelConfig) -> bool {
    matches!(
        normalize_provider(config.provider.as_deref()).as_str(),
        "openai_compatible"
            | "vllm"
            | "vllm_ascend"
            | "vllm_omni"
            | "wunder_cloud"
            | "qwen"
            | "siliconflow"
            | "openrouter"
    )
}

/// 端点是否在本机。本地引擎（gufo/llama.cpp）会把 reasoning effort 渲染进
/// prompt 顶部，切换 effort 等于改写整条前缀，所以这类端点优先用服务端预算。
fn is_loopback_url(url: &str) -> bool {
    let authority = url
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(url)
        .split('/')
        .next()
        .unwrap_or("");
    let host = authority.rsplit('@').next().unwrap_or(authority);
    let host = match host.strip_prefix('[') {
        Some(rest) => rest.split(']').next().unwrap_or(""),
        None => host.split(':').next().unwrap_or(""),
    };
    matches!(host, "localhost" | "127.0.0.1" | "::1")
}

/// Anthropic 的思考预算在 `thinking` 对象里，且要求 budget ≥ 1024、
/// max_tokens > budget；开启扩展思考时 temperature 必须为 1。
fn apply_anthropic_thinking(payload: &mut Value, config: &LlmModelConfig) {
    if uses_deepseek_messages(config) {
        if disable_thinking_requested(config) {
            payload["thinking"] = json!({ "type": "disabled" });
            return;
        }
        payload["thinking"] = json!({ "type": "enabled" });
        let effort = normalize_reasoning_effort(config.reasoning_effort.as_deref())
            .and_then(|value| match value.as_str() {
                "minimal" | "low" => Some("low"),
                "xhigh" => Some("max"),
                "medium" | "high" => Some("high"),
                _ => None,
            })
            .unwrap_or("high");
        payload["output_config"] = json!({ "effort": effort });
        return;
    }
    if disable_thinking_requested(config) {
        return;
    }
    let Some(requested) = explicit_thinking_token_budget(config) else {
        return;
    };
    let max_tokens = resolved_max_output(config);
    let budget = requested.max(1024).min(max_tokens.saturating_sub(1));
    if budget < 1024 {
        return;
    }
    payload["thinking"] = json!({ "type": "enabled", "budget_tokens": budget });
    payload["temperature"] = json!(1.0);
}

/// 思考预算触顶时注入流式回调的提示，随思考增量展示并落入线程记录。
/// 走 i18n，避免英文界面被硬编码中文污染。
pub(crate) fn reasoning_budget_notice() -> String {
    crate::i18n::t("llm.reasoning_budget_notice")
}

/// CJK 码点按 1 token 计；其余按全项目统一的 4 字节/token 计。
///
/// 扁平按字节估算会把中文思考低估约两倍：用户设 1000 token 预算，实际
/// 大约 400 个汉字就触顶断流，白白多一次恢复重发。思考预算直接决定
/// 「是否中断当前响应流」，比上下文裁剪更需要贴近真实 tokenizer，因此
/// 这里单独用 CJK 感知口径，最终裁剪与增量遮蔽共用同一函数。
fn is_cjk(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3000..=0x303F
            | 0x3040..=0x30FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF
            | 0xFF00..=0xFFEF
    )
}

fn reasoning_token_count(text: &str) -> usize {
    let mut cjk = 0usize;
    let mut other_bytes = 0usize;
    for ch in text.chars() {
        if is_cjk(ch) {
            cjk += 1;
        } else {
            other_bytes += ch.len_utf8();
        }
    }
    cjk + (other_bytes + 3) / 4
}

/// 把文本截到 `max` 个思考 token 以内，保持在字符边界上。
fn truncate_reasoning_to_tokens(text: &str, max: usize) -> &str {
    let mut cjk = 0usize;
    let mut other_bytes = 0usize;
    for (index, ch) in text.char_indices() {
        let (next_cjk, next_other) = if is_cjk(ch) {
            (cjk + 1, other_bytes)
        } else {
            (cjk, other_bytes + ch.len_utf8())
        };
        if next_cjk + (next_other + 3) / 4 > max {
            return &text[..index];
        }
        cjk = next_cjk;
        other_bytes = next_other;
    }
    text
}

/// 按思考预算裁剪完整思考文本；未设置预算时原样返回。
pub(crate) fn trim_reasoning_to_budget(reasoning: String, budget_tokens: Option<u32>) -> String {
    match budget_tokens {
        Some(budget) => truncate_reasoning_to_tokens(&reasoning, budget as usize).to_string(),
        None => reasoning,
    }
}

/// 思考预算的增量遮蔽器。部分提供方不识别预算字段（OpenAI、DeepSeek 等），
/// 模型仍可能继续思考；超出预算的思考文本不再交给上层，保证线程记录不超过
/// 用户设置。流式请求的"触顶断流并恢复重发"由 `stream_attempt` 的预算
/// 包装层负责，本结构用于非流式响应与最终落库的裁剪。
pub(crate) struct ReasoningBudgetCap {
    budget_tokens: Option<u32>,
    remaining_tokens: Option<usize>,
}

impl ReasoningBudgetCap {
    fn new(config: &LlmModelConfig) -> Self {
        let budget_tokens = explicit_thinking_token_budget(config);
        Self {
            budget_tokens,
            remaining_tokens: budget_tokens.map(|budget| budget as usize),
        }
    }

    pub(crate) fn cap_delta(&mut self, delta: String) -> String {
        let Some(remaining) = self.remaining_tokens.as_mut() else {
            return delta;
        };
        if delta.is_empty() {
            return delta;
        }
        if *remaining == 0 {
            return String::new();
        }
        let cost = reasoning_token_count(&delta);
        if cost <= *remaining {
            *remaining -= cost;
            return delta;
        }
        let truncated = truncate_reasoning_to_tokens(&delta, *remaining).to_string();
        *remaining = 0;
        truncated
    }

    fn trim(&self, reasoning: String) -> String {
        trim_reasoning_to_budget(reasoning, self.budget_tokens)
    }
}

/// 单次流式尝试的结果。`BudgetAborted` 表示思考预算触顶后已主动断流
/// （响应流被丢弃、连接关闭，提供方随之停止生成），并携带已收到的思考文本
/// 与本次请求已经产生的用量（断流不代表没计费）。
enum StreamAttempt {
    Completed(LlmResponse),
    BudgetAborted {
        partial_reasoning: String,
        usage: Option<TokenUsage>,
    },
    /// Dive 模式只接受工具调用：流里一出现正文增量就主动断开连接并结束本轮。
    TextAborted {
        usage: Option<TokenUsage>,
    },
}

/// Dive 模式遇到正文增量主动断流后的空响应：不含正文也不含工具调用，
/// 上层据空工具调用直接结束本轮并进入待命。
fn text_aborted_response(usage: Option<TokenUsage>) -> LlmResponse {
    LlmResponse {
        finish_reason: Some("text_aborted".to_string()),
        content: String::new(),
        reasoning: String::new(),
        usage,
        tool_calls: None,
        anthropic_thinking_blocks: None,
        responses_reasoning: None,
        recovery: None,
    }
}

/// 服务端把整个输出预算耗在思考上、正文为空的信号；恢复重发可以补救，
/// 否则调用方只会拿到一条空回答。
fn reasoning_consumed_entire_response(response: &LlmResponse) -> bool {
    matches!(
        response.finish_reason.as_deref(),
        Some("length") | Some("max_tokens")
    ) && response.content.trim().is_empty()
        && !response.reasoning.trim().is_empty()
        && !response
            .tool_calls
            .as_ref()
            .is_some_and(tool_call_payload_has_items)
}

/// A recovery reads the prompt again. Only the successful attempt belongs in
/// model history; the interrupted one contributes to display and turn cost.
#[derive(Debug, Clone)]
pub struct ReasoningRecovery {
    pub interrupted_usage: Option<TokenUsage>,
    pub display_reasoning: String,
}

fn merge_reasoning_capped_response(
    base_usage: Option<TokenUsage>,
    partial_reasoning: String,
    mut resent: LlmResponse,
    budget_tokens: Option<u32>,
) -> LlmResponse {
    let mut reasoning = trim_reasoning_to_budget(partial_reasoning, budget_tokens);
    reasoning.push_str(&reasoning_budget_notice());
    // stream_attempt has already capped the resend's own reasoning.
    if !resent.reasoning.trim().is_empty() {
        reasoning.push('\n');
        reasoning.push_str(&resent.reasoning);
    }
    resent.recovery = Some(ReasoningRecovery {
        interrupted_usage: base_usage,
        display_reasoning: reasoning,
    });
    resent
}

fn insert_chat_template_kwarg(payload: &mut Value, key: &str, value: Value) {
    let mut kwargs = payload
        .get("chat_template_kwargs")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    kwargs.insert(key.to_string(), value);
    payload["chat_template_kwargs"] = Value::Object(kwargs);
}

// vLLM forwards reasoning_effort to the model chat template, but vLLM's
// OpenAI protocol validates the top-level field against OpenAI's vocabulary
// (none/low/medium/high) before rendering. Model templates with a different
// vocabulary (hybrid Qwen families accept only xhigh/medium/low) therefore
// reject valid selections at two different layers. Routing the effort through
// chat_template_kwargs bypasses protocol validation and hands the value
// directly to the template. Applies to the same providers that already
// tolerate vLLM-specific chat_template_kwargs extensions.
fn should_route_reasoning_effort_via_template(config: &LlmModelConfig) -> bool {
    should_emit_vllm_chat_template_kwargs(config)
}

fn apply_disable_thinking_controls(payload: &mut Value, config: &LlmModelConfig) {
    if !disable_thinking_requested(config) {
        return;
    }
    if should_emit_enable_thinking_flag(config) {
        payload["enable_thinking"] = Value::Bool(false);
    }
    if should_emit_vllm_chat_template_kwargs(config) {
        insert_chat_template_kwarg(payload, "enable_thinking", Value::Bool(false));
    }
}

pub fn resolve_tool_call_mode(config: &LlmModelConfig) -> ToolCallMode {
    if let Some(value) = config
        .tool_call_mode
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        return normalize_tool_call_mode(Some(value));
    }
    if normalize_provider(config.provider.as_deref()) == "openai" {
        ToolCallMode::FreeformCall
    } else {
        ToolCallMode::FunctionCall
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anthropic_thinking_blocks: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub responses_reasoning: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct LlmResponse {
    pub finish_reason: Option<String>,
    pub content: String,
    pub reasoning: String,
    pub usage: Option<TokenUsage>,
    pub tool_calls: Option<Value>,
    pub anthropic_thinking_blocks: Option<Value>,
    pub responses_reasoning: Option<Value>,
    /// A streaming attempt whose thinking budget was exhausted already
    /// resent the request once using the provider's recovery mode. Recovery is a
    /// once-per-turn budget shared with `EmptyOutputGuard`, so the
    /// orchestrator must not grant a second retry for the same empty answer.
    pub recovery: Option<ReasoningRecovery>,
}

fn llm_response_has_payload(content: &str, reasoning: &str, tool_calls: Option<&Value>) -> bool {
    if !content.trim().is_empty() || !reasoning.trim().is_empty() {
        return true;
    }
    tool_calls.is_some_and(tool_call_payload_has_items)
}

#[derive(Debug, Default)]
struct StreamOutputState {
    finish_reason: Option<String>,
    displayed: String,
    displayed_tail: String,
    anthropic_thinking_blocks: BTreeMap<usize, Value>,
    responses_output: responses::OutputItems,
}

impl StreamOutputState {
    fn start_anthropic_block(&mut self, index: usize, block: &Value) {
        if matches!(
            block.get("type").and_then(Value::as_str),
            Some("thinking" | "redacted_thinking")
        ) {
            self.anthropic_thinking_blocks.insert(index, block.clone());
        }
    }

    fn append_anthropic_delta(&mut self, index: usize, delta: &Value) {
        let Some(block) = self.anthropic_thinking_blocks.get_mut(&index) else {
            return;
        };
        let delta_type = delta.get("type").and_then(Value::as_str).unwrap_or("");
        let (target, source) = match delta_type {
            "thinking_delta" => (
                "thinking",
                delta.get("thinking").or_else(|| delta.get("text")),
            ),
            "signature_delta" => ("signature", delta.get("signature")),
            _ => return,
        };
        if let Some(text) = source.and_then(Value::as_str) {
            let current = block
                .get(target)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            block[target] = Value::String(format!("{current}{text}"));
        }
    }

    fn anthropic_thinking_blocks(&self) -> Option<Value> {
        (!self.anthropic_thinking_blocks.is_empty())
            .then(|| Value::Array(self.anthropic_thinking_blocks.values().cloned().collect()))
    }

    fn active(&self) -> bool {
        !self.displayed.is_empty()
    }

    fn sync_from_tool_calls(&mut self, tool_calls: &[StreamToolCall]) -> Option<String> {
        if let Some(next) = extract_final_response_preview_text(tool_calls) {
            if let Some(delta) = visible_text_delta(self.displayed.as_str(), next.as_str()) {
                self.displayed.push_str(delta.as_str());
                self.displayed_tail.clear();
                return Some(delta);
            }
        }
        let tail = extract_final_response_preview_tail_delta(tool_calls, self.displayed.as_str())?;
        let delta = visible_text_delta(self.displayed_tail.as_str(), tail.as_str())?;
        self.displayed_tail.push_str(delta.as_str());
        self.displayed.push_str(delta.as_str());
        Some(delta)
    }
}

fn tool_call_payload_has_items(payload: &Value) -> bool {
    match payload {
        Value::Null => false,
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
        Value::String(text) => !text.trim().is_empty(),
        _ => true,
    }
}

fn sync_visible_final_response_tool_delta(
    combined: &str,
    reasoning: &str,
    preview: &mut StreamOutputState,
    tool_calls: &[StreamToolCall],
) -> Option<String> {
    if !preview.active() && (!combined.trim().is_empty() || !reasoning.trim().is_empty()) {
        return None;
    }
    preview.sync_from_tool_calls(tool_calls)
}

fn extract_final_response_preview_text(tool_calls: &[StreamToolCall]) -> Option<String> {
    for call in tool_calls {
        let Some(name) = resolve_stream_tool_call_name(call) else {
            continue;
        };
        if !is_final_response_tool_name(name.as_str()) {
            continue;
        }
        if let Some(text) = extract_final_response_argument_text(call) {
            if !text.is_empty() {
                return Some(text);
            }
        }
    }
    None
}

fn extract_final_response_preview_tail_delta(
    tool_calls: &[StreamToolCall],
    displayed: &str,
) -> Option<String> {
    if displayed.is_empty() {
        return None;
    }
    for call in tool_calls {
        let Some(name) = resolve_stream_tool_call_name(call) else {
            continue;
        };
        if !is_final_response_tool_name(name.as_str()) {
            continue;
        }
        if call.responses_final_arguments.is_some() {
            continue;
        }
        let delta = extract_final_response_argument_tail_fragment(call.arguments_delta.as_str())?;
        if !delta.is_empty() {
            return Some(delta);
        }
    }
    None
}

fn is_final_response_tool_name(name: &str) -> bool {
    let normalized = name.trim();
    FINAL_RESPONSE_TOOL_NAMES
        .iter()
        .any(|candidate| normalized.eq_ignore_ascii_case(candidate))
}

fn extract_final_response_argument_text(call: &StreamToolCall) -> Option<String> {
    if let Some(arguments) = call.responses_final_arguments.as_deref() {
        return extract_final_response_text_from_arguments(arguments);
    }
    let mut candidates: Vec<String> = Vec::new();
    let resolved = resolve_stream_tool_call_arguments(call);
    if !resolved.trim().is_empty() {
        candidates.push(resolved);
    }
    if let Some(snapshot) = call.arguments_snapshot.as_deref() {
        if !snapshot.trim().is_empty() {
            candidates.push(snapshot.to_string());
        }
    }
    if !call.arguments_delta.trim().is_empty() {
        candidates.push(call.arguments_delta.clone());
    }

    let mut best: Option<String> = None;
    for candidate in candidates {
        if let Some(text) = extract_final_response_text_from_arguments(candidate.as_str()) {
            if text.is_empty() {
                continue;
            }
            let replace = best
                .as_ref()
                .map(|current| text.chars().count() > current.chars().count())
                .unwrap_or(true);
            if replace {
                best = Some(text);
            }
        }
    }
    best
}

fn extract_final_response_argument_tail_fragment(raw: &str) -> Option<String> {
    if raw.is_empty() {
        return None;
    }
    let trimmed = raw.trim_start();
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        return None;
    }
    if FINAL_RESPONSE_STREAM_FIELD_NAMES
        .iter()
        .any(|field| trimmed.contains(&format!("\"{field}\"")))
    {
        return None;
    }
    let decoded = decode_json_string_tail_fragment(raw);
    (!decoded.is_empty()).then_some(decoded)
}

fn decode_json_string_tail_fragment(raw: &str) -> String {
    let mut output = String::new();
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => break,
            '\\' => match chars.next() {
                Some('"') => output.push('"'),
                Some('\\') => output.push('\\'),
                Some('/') => output.push('/'),
                Some('b') => output.push('\u{0008}'),
                Some('f') => output.push('\u{000c}'),
                Some('n') => output.push('\n'),
                Some('r') => output.push('\r'),
                Some('t') => output.push('\t'),
                Some('u') => {
                    let mut hex = String::new();
                    for _ in 0..4 {
                        let Some(next) = chars.peek().copied() else {
                            break;
                        };
                        if !next.is_ascii_hexdigit() {
                            break;
                        }
                        hex.push(next);
                        chars.next();
                    }
                    if hex.len() == 4 {
                        if let Ok(code) = u32::from_str_radix(hex.as_str(), 16) {
                            if let Some(decoded) = char::from_u32(code) {
                                output.push(decoded);
                            }
                        }
                    }
                }
                Some(other) => output.push(other),
                None => break,
            },
            _ => output.push(ch),
        }
    }
    output
}

fn extract_final_response_text_from_arguments(raw: &str) -> Option<String> {
    let trimmed = trim_empty_object_argument_prefix(raw);
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
        if let Some(text) = extract_final_response_text_value(&value) {
            return Some(text);
        }
    }
    for field in FINAL_RESPONSE_STREAM_FIELD_NAMES {
        if let Some(text) = extract_partial_json_string_field(trimmed, field) {
            return Some(text);
        }
    }
    None
}

fn trim_empty_object_argument_prefix(raw: &str) -> &str {
    let trimmed = raw.trim();
    trimmed
        .strip_prefix("{}")
        .map(str::trim_start)
        .unwrap_or(trimmed)
}

fn extract_final_response_text_value(value: &Value) -> Option<String> {
    match value {
        Value::Object(map) => {
            for field in FINAL_RESPONSE_STREAM_FIELD_NAMES {
                if let Some(inner) = map.get(field) {
                    if let Some(text) = extract_final_response_text_value(inner) {
                        return Some(text);
                    }
                }
            }
            None
        }
        Value::String(text) => Some(text.clone()),
        _ => None,
    }
}

fn extract_partial_json_string_field(raw: &str, field: &str) -> Option<String> {
    let key = format!("\"{field}\"");
    let bytes = raw.as_bytes();
    let mut search_start = 0usize;
    while search_start < raw.len() {
        let relative = raw[search_start..].find(key.as_str())?;
        let key_end = search_start + relative + key.len();
        let mut index = skip_ascii_ws(bytes, key_end);
        if bytes.get(index) != Some(&b':') {
            search_start = key_end;
            continue;
        }
        index = skip_ascii_ws(bytes, index.saturating_add(1));
        if bytes.get(index) != Some(&b'"') {
            search_start = key_end;
            continue;
        }
        return Some(decode_partial_json_string(&raw[index.saturating_add(1)..]));
    }
    None
}

fn skip_ascii_ws(bytes: &[u8], mut index: usize) -> usize {
    while let Some(byte) = bytes.get(index) {
        if !byte.is_ascii_whitespace() {
            break;
        }
        index = index.saturating_add(1);
    }
    index
}

fn decode_partial_json_string(raw: &str) -> String {
    let mut output = String::new();
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => break,
            '\\' => match chars.next() {
                Some('"') => output.push('"'),
                Some('\\') => output.push('\\'),
                Some('/') => output.push('/'),
                Some('b') => output.push('\u{0008}'),
                Some('f') => output.push('\u{000c}'),
                Some('n') => output.push('\n'),
                Some('r') => output.push('\r'),
                Some('t') => output.push('\t'),
                Some('u') => {
                    let mut hex = String::new();
                    for _ in 0..4 {
                        let Some(next) = chars.peek().copied() else {
                            break;
                        };
                        if !next.is_ascii_hexdigit() {
                            break;
                        }
                        hex.push(next);
                        chars.next();
                    }
                    if hex.len() == 4 {
                        if let Ok(code) = u32::from_str_radix(hex.as_str(), 16) {
                            if let Some(decoded) = char::from_u32(code) {
                                output.push(decoded);
                            }
                        }
                    }
                }
                Some(other) => output.push(other),
                None => break,
            },
            _ => output.push(ch),
        }
    }
    output
}

fn visible_text_delta(current: &str, next: &str) -> Option<String> {
    if next.is_empty() || next == current || current.starts_with(next) {
        return None;
    }
    if current.is_empty() {
        return Some(next.to_string());
    }
    if next.starts_with(current) {
        return Some(next[current.len()..].to_string()).filter(|delta| !delta.is_empty());
    }
    let overlap = text_overlap_len(current, next);
    if overlap == 0 || overlap >= next.len() {
        return None;
    }
    Some(next[overlap..].to_string()).filter(|delta| !delta.is_empty())
}

fn text_overlap_len(current: &str, next: &str) -> usize {
    let limit = current.len().min(next.len()).min(1024);
    let mut size = limit;
    while size > 0 {
        if current.is_char_boundary(current.len() - size)
            && next.is_char_boundary(size)
            && current.ends_with(&next[..size])
        {
            return size;
        }
        size -= 1;
    }
    0
}

/// Read a JSON error body without letting a malformed body fail the flow.
async fn read_body_json(response: reqwest::Response) -> Value {
    match response.text().await {
        Ok(text) => serde_json::from_str(&text).unwrap_or(Value::Null),
        Err(_) => Value::Null,
    }
}

fn parse_i64_header(headers: &reqwest::header::HeaderMap, name: &str) -> Option<i64> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<i64>().ok())
}

/// Bounded jitter for queue retries; a deterministic-enough spread derived
/// from the clock so no extra dependency is pulled in.
fn cloud_queue_jitter_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| u64::from(duration.subsec_nanos()) % CLOUD_QUEUE_JITTER_MS)
        .unwrap_or(0)
}

type AnthropicCacheTailSink = Arc<parking_lot::Mutex<Option<Value>>>;

#[derive(Clone)]
pub struct LlmClient {
    http: Client,
    config: LlmModelConfig,
    request_admission: Option<admission::RequestAdmission>,
    /// Optional per-call observer for cloud queue positions (§4.4.4).
    cloud_queue_hook: Option<Arc<dyn Fn(u64) + Send + Sync>>,
    prompt_cache_key: Option<String>,
    responses_prefix_sink: Option<Arc<parking_lot::Mutex<Option<ResponsesPrefix>>>>,
    previous_anthropic_cache_tail: Option<Value>,
    anthropic_cache_tail_sink: Option<AnthropicCacheTailSink>,
    anthropic_static_ttl_1h: bool,
    provider_file_store: Option<Arc<crate::workspace::WorkspaceManager>>,
}

impl LlmClient {
    pub fn new(http: Client, config: LlmModelConfig) -> Self {
        Self {
            http,
            config,
            request_admission: None,
            cloud_queue_hook: None,
            prompt_cache_key: None,
            responses_prefix_sink: None,
            previous_anthropic_cache_tail: None,
            anthropic_cache_tail_sink: None,
            anthropic_static_ttl_1h: false,
            provider_file_store: None,
        }
    }

    /// Attach a queue-position observer used by the cloud channel: invoked
    /// with the reported position whenever the server defers the call.
    pub fn with_cloud_queue_callback(mut self, hook: Arc<dyn Fn(u64) + Send + Sync>) -> Self {
        self.cloud_queue_hook = Some(hook);
        self
    }

    pub(crate) fn with_prompt_cache_key(mut self, key: String) -> Self {
        self.prompt_cache_key = Some(key);
        self
    }

    /// 严格网关（部分自建兼容服务）会拒绝未知字段。缓存路由键只是优化项，
    /// 被拒时去掉重试，不能让它导致整个请求失败。
    fn without_prompt_cache_key(&self) -> Self {
        let mut next = self.clone();
        next.prompt_cache_key = None;
        next
    }

    pub(crate) fn with_provider_file_store(
        mut self,
        store: Arc<crate::workspace::WorkspaceManager>,
    ) -> Self {
        self.provider_file_store = Some(store);
        self
    }

    pub(crate) fn with_responses_prefix_sink(
        mut self,
        sink: Arc<parking_lot::Mutex<Option<ResponsesPrefix>>>,
    ) -> Self {
        self.responses_prefix_sink = Some(sink);
        self
    }

    pub(crate) fn with_anthropic_cache_state(
        mut self,
        previous_tail: Option<Value>,
        current_tail_sink: AnthropicCacheTailSink,
        static_ttl_1h: bool,
    ) -> Self {
        self.previous_anthropic_cache_tail = previous_tail;
        self.anthropic_cache_tail_sink = Some(current_tail_sink);
        self.anthropic_static_ttl_1h = static_ttl_1h;
        self
    }

    /// 客户端思考预算守卫已内建到流式读取循环：预算触顶会断流并自动关思考
    /// 重发，见 `stream_attempt`。
    fn is_cloud_channel(&self) -> bool {
        normalize_provider(self.config.provider.as_deref()) == CLOUD_PROVIDER
    }

    fn is_anthropic_provider(&self) -> bool {
        uses_anthropic_messages(&self.config)
    }

    fn with_reasoning_effort(&self, effort: Option<String>) -> Self {
        let mut next = self.clone();
        next.config.reasoning_effort = effort;
        next
    }

    /// 触顶重试用：只补思考预算，不动 `reasoning_effort`，保住 prompt 前缀。
    fn with_thinking_budget(&self, budget: u32) -> Self {
        let mut next = self.clone();
        next.config.thinking_token_budget = Some(budget);
        next
    }

    /// 本地端点把 effort 写进 prompt，换 effort 会让整条前缀从第一个 token
    /// 起失效；这类端点优先让服务端按预算收敛思考。
    fn prefers_thinking_budget_retry(&self) -> bool {
        if !provider_accepts_thinking_budget(&self.config) {
            return false;
        }
        resolve_base_url(&self.config)
            .map(|url| is_loopback_url(&url))
            .unwrap_or(false)
    }

    // Compute the degraded effort for one retry after the provider rejected
    // the configured effort; None means the failure is unrelated (no retry).
    fn reasoning_effort_retry_step(&self, status: u16, body: &str) -> Option<Option<String>> {
        let current = normalize_reasoning_effort(self.config.reasoning_effort.as_deref())?;
        if !reasoning_effort_rejected(status, body) {
            return None;
        }
        degraded_reasoning_effort(&current)
    }

    /// Send the chat request. For the wunder cloud channel (§4.3/§4.4.3) this
    /// wraps the send with device/session headers, 401 session-expiry marking,
    /// and the 429 queue retry loop (same queue id, bounded total wait);
    /// stream starts are never retried once the 200 headers arrived.
    async fn send_request_aware(&self, payload: &Value) -> Result<reqwest::Response> {
        if let Some(sink) = &self.responses_prefix_sink {
            let prefix = ResponsesPrefix::capture(payload);
            *sink.lock() = Some(prefix);
        }
        if !self.is_cloud_channel() {
            return self
                .http
                .post(self.endpoint())
                .headers(self.payload_headers(payload))
                .json(payload)
                .send()
                .await
                .map_err(|err| {
                    anyhow!(
                        "LLM request failed: {}",
                        summarize_llm_transport_error(&err)
                    )
                });
        }
        self.send_cloud_request(payload).await
    }

    async fn send_cloud_request(&self, payload: &Value) -> Result<reqwest::Response> {
        let cloud = cloud_shared();
        let deadline = Instant::now() + Duration::from_secs(CLOUD_QUEUE_MAX_WAIT_SECS);
        let mut queue_id: Option<String> = None;
        // The token whose 401 already went through one recovery attempt; a
        // second 401 for the same token is terminal, while a rotated token
        // may recover again.
        let mut recovered_token: Option<String> = None;
        loop {
            let used_token = cloud
                .session()
                .map(|session| session.token)
                .or_else(|| self.config.api_key.clone());
            // The config snapshot carries the token from synthesis time; the
            // live session token wins so queue retries and post-refresh calls
            // always present the freshest credential.
            let mut header_map = self.payload_headers(payload);
            if let Some(token) = used_token.as_deref() {
                header_map.remove(reqwest::header::AUTHORIZATION);
                if let Ok(value) = format!("Bearer {token}").parse() {
                    header_map.insert(reqwest::header::AUTHORIZATION, value);
                }
            }
            let mut request = self.http.post(self.endpoint()).headers(header_map);
            if let Some(device_id) = cloud.device_id() {
                request = request.header("x-wunder-device-id", device_id);
            }
            if let Some(queue) = queue_id.as_deref() {
                request = request.header("x-wunder-queue-id", queue);
            }
            let response = match request.json(payload).send().await {
                Ok(response) => response,
                Err(err) => {
                    let summary = network_error_summary(&err);
                    cloud.mark_reconnecting(&summary);
                    return Err(anyhow!("cloud LLM request failed: {summary}"));
                }
            };
            let status = response.status();
            let error_code = response
                .headers()
                .get("x-error-code")
                .and_then(|value| value.to_str().ok())
                .map(str::to_ascii_uppercase);

            if status.as_u16() == 401 {
                let stale = used_token.unwrap_or_default();
                if recovered_token.as_deref() == Some(stale.as_str()) {
                    return Err(anyhow!(CloudSessionExpired));
                }
                cloud.report(
                    "warn",
                    "model",
                    "cloud_session_expired",
                    Some(&self.cloud_model_tag()),
                    None,
                );
                match cloud.recover_auth(&stale).await {
                    // Retry once with the rotated token; a second 401 for the
                    // same token is terminal (loop guard above).
                    Ok(true) => {
                        recovered_token = Some(stale);
                        continue;
                    }
                    Ok(false) => return Err(anyhow!(CloudSessionExpired)),
                    // Network-level refresh failure: retryable later.
                    Err(err) => return Err(err),
                }
            }

            if status.as_u16() == 429 {
                match error_code.as_deref() {
                    Some("CLOUD_BUSY") => {
                        let body = read_body_json(response).await;
                        let error = &body["error"];
                        let next_queue = error["queue_id"]
                            .as_str()
                            .map(str::to_string)
                            .or_else(|| queue_id.clone())
                            .ok_or_else(|| anyhow!("cloud busy response missing queue_id"))?;
                        let ahead = error["queue_ahead"].as_u64().unwrap_or(0);
                        let retry_after_ms = error["retry_after_ms"]
                            .as_u64()
                            .unwrap_or(3_000)
                            .clamp(200, 10_000);
                        if Instant::now() >= deadline {
                            return Err(anyhow!(
                                "cloud queue timeout: waited over {CLOUD_QUEUE_MAX_WAIT_SECS}s (position {ahead})"
                            ));
                        }
                        if let Some(hook) = &self.cloud_queue_hook {
                            hook(ahead);
                        }
                        cloud.report(
                            "info",
                            "model",
                            "cloud_queue_wait",
                            Some(&format!("{} position={ahead}", self.cloud_model_tag())),
                            None,
                        );
                        tokio::time::sleep(Duration::from_millis(
                            retry_after_ms + cloud_queue_jitter_ms(),
                        ))
                        .await;
                        queue_id = Some(next_queue);
                        continue;
                    }
                    Some("USER_QUOTA_INSUFFICIENT") => {
                        let body = read_body_json(response).await;
                        let error = &body["error"];
                        // The server emits a flat `quota_account` object
                        // (`quota_balance`, `quota_granted_total`, ...); older
                        // callers nested it under `quota_account.quota`. Read
                        // both so the surfaced quota never collapses to zero.
                        let account = &error["quota_account"];
                        let quota = account
                            .get("quota")
                            .filter(|value| value.is_object())
                            .unwrap_or(account);
                        let quota_error = CloudQuotaInsufficient {
                            balance: quota["balance"]
                                .as_i64()
                                .or_else(|| quota["quota_balance"].as_i64())
                                .unwrap_or(0),
                            granted_total: quota["granted_total"]
                                .as_i64()
                                .or_else(|| quota["quota_granted_total"].as_i64())
                                .unwrap_or(0),
                            used_total: quota["used_total"]
                                .as_i64()
                                .or_else(|| quota["quota_used_total"].as_i64())
                                .unwrap_or(0),
                            daily_grant: quota["daily_grant"]
                                .as_i64()
                                .or_else(|| quota["daily_quota_grant"].as_i64())
                                .unwrap_or(0),
                        };
                        cloud.report(
                            "warn",
                            "model",
                            "cloud_quota_rejected",
                            Some(&format!(
                                "{} balance={}",
                                self.cloud_model_tag(),
                                quota_error.balance
                            )),
                            None,
                        );
                        return Err(anyhow!(quota_error));
                    }
                    _ => return Ok(response),
                }
            }

            if status.is_success() {
                let headers = response.headers().clone();
                let balance = parse_i64_header(&headers, "x-wunder-quota-balance");
                let used = parse_i64_header(&headers, "x-wunder-quota-used");
                if balance.is_some() || used.is_some() {
                    cloud.update_quota_from_headers(balance, used);
                }
                cloud.mark_online();
                cloud.report(
                    "info",
                    "model",
                    "cloud_model_call_ok",
                    Some(&self.cloud_model_tag()),
                    None,
                );
                return Ok(response);
            }

            // Other failures pass through untouched so the existing error
            // mapping (reasoning-effort retry, stream fallback, ...) applies.
            cloud.report(
                "warn",
                "model",
                "cloud_model_call_failed",
                Some(&format!(
                    "{} status={}",
                    self.cloud_model_tag(),
                    status.as_u16()
                )),
                None,
            );
            return Ok(response);
        }
    }

    fn cloud_model_tag(&self) -> String {
        format!(
            "model={}",
            self.config.model.as_deref().unwrap_or("(unknown)")
        )
    }

    pub async fn complete(&self, messages: &[ChatMessage]) -> Result<LlmResponse> {
        self.complete_with_tools(messages, None).await
    }

    pub async fn complete_with_tools(
        &self,
        messages: &[ChatMessage],
        tools: Option<&[Value]>,
    ) -> Result<LlmResponse> {
        let api_mode = self.api_mode();
        self.admit_request().await?;
        let prepared_messages = self.prepare_provider_images(messages).await;
        let payload = self.build_payload(&prepared_messages, false, false, tools);
        let response = self.send_request_aware(&payload).await?;
        let status = response.status();
        let body_text = response.text().await.map_err(|error| {
            if status.is_success() {
                anyhow::Error::new(error).context("read llm response body")
            } else {
                anyhow::Error::new(LlmHttpError::new(
                    status.as_u16(),
                    "read error response body failed",
                ))
            }
        })?;
        let body = match serde_json::from_str::<Value>(&body_text) {
            Ok(value) => value,
            Err(err) => {
                warn!(
                    "LLM response json parse failed: {err}, body={}",
                    truncate_text(&body_text, 2048)
                );
                Value::Null
            }
        };
        if !status.is_success() {
            if let Some(next_effort) = self.reasoning_effort_retry_step(status.as_u16(), &body_text)
            {
                warn!(
                    "llm reasoning_effort {:?} rejected with {status}, retrying with {:?}",
                    self.config.reasoning_effort, next_effort
                );
                return Box::pin(
                    self.with_reasoning_effort(next_effort)
                        .complete_with_tools(messages, tools),
                )
                .await;
            }
            if should_retry_deepseek_without_thinking(status.as_u16(), &body_text, &self.config) {
                warn!(
                    "DeepSeek history is missing signed thinking; retrying with thinking disabled"
                );
                return Box::pin(
                    self.with_reasoning_effort(Some("none".to_string()))
                        .complete_with_tools(messages, tools),
                )
                .await;
            }
            if self.prompt_cache_key.is_some()
                && should_retry_without_prompt_cache_key(status.as_u16(), &body_text)
            {
                warn!("llm endpoint rejected prompt_cache_key with {status}, retrying without it");
                return Box::pin(
                    self.without_prompt_cache_key()
                        .complete_with_tools(messages, tools),
                )
                .await;
            }
            return Err(LlmHttpError::new(status.as_u16(), &body_text).into());
        }
        if body == Value::Null {
            return Err(anyhow!(
                "LLM response parse failed: {}",
                truncate_text(&body_text, 2048)
            ));
        }
        if let Some(error) = LlmPayloadError::from_payload(&body) {
            return Err(error.into());
        }
        let (content, reasoning, tool_calls) = if self.is_anthropic_provider() {
            parse_anthropic_body(&body)
        } else if matches!(api_mode, OpenAiApiMode::Responses)
            || body.get("output").is_some()
            || body.get("response").is_some()
        {
            parse_responses_body(&body)
        } else {
            parse_chat_completion_body(&body)
        };
        let usage = normalize_usage(body.get("usage")).or_else(|| {
            body.get("response")
                .and_then(|value| normalize_usage(value.get("usage")))
        });
        Ok(LlmResponse {
            finish_reason: output::finish_reason(&body),
            content,
            reasoning: ReasoningBudgetCap::new(&self.config).trim(reasoning),
            usage,
            tool_calls,
            anthropic_thinking_blocks: if self.is_anthropic_provider() {
                anthropic_thinking_blocks(&body)
            } else {
                None
            },
            responses_reasoning: (!self.is_anthropic_provider()
                && api_mode == OpenAiApiMode::Responses)
                .then(|| responses::OutputItems::from_body(&body, self.responses_replay_scope()))
                .flatten(),
            recovery: None,
        })
    }

    pub async fn stream_complete_with_callback<F, Fut>(
        &self,
        messages: &[ChatMessage],
        on_delta: F,
    ) -> Result<LlmResponse>
    where
        F: FnMut(String, String) -> Fut,
        Fut: Future<Output = Result<()>>,
    {
        self.stream_complete_with_callback_with_tools(messages, None, on_delta)
            .await
    }

    pub async fn stream_complete_with_callback_with_tools<F, Fut>(
        &self,
        messages: &[ChatMessage],
        tools: Option<&[Value]>,
        on_delta: F,
    ) -> Result<LlmResponse>
    where
        F: FnMut(String, String) -> Fut,
        Fut: Future<Output = Result<()>>,
    {
        self.stream_complete_with_callback_inner(messages, tools, on_delta, false)
            .await
    }

    /// Dive 模式专用：流式正文一出现就断开连接返回空响应，不等待剩余正文
    /// 生成，立即让上层进入待命。
    pub async fn stream_complete_with_callback_abort_on_text<F, Fut>(
        &self,
        messages: &[ChatMessage],
        on_delta: F,
    ) -> Result<LlmResponse>
    where
        F: FnMut(String, String) -> Fut,
        Fut: Future<Output = Result<()>>,
    {
        self.stream_complete_with_callback_with_tools_abort_on_text(messages, None, on_delta)
            .await
    }

    pub async fn stream_complete_with_callback_with_tools_abort_on_text<F, Fut>(
        &self,
        messages: &[ChatMessage],
        tools: Option<&[Value]>,
        on_delta: F,
    ) -> Result<LlmResponse>
    where
        F: FnMut(String, String) -> Fut,
        Fut: Future<Output = Result<()>>,
    {
        self.stream_complete_with_callback_inner(messages, tools, on_delta, true)
            .await
    }

    async fn stream_complete_with_callback_inner<F, Fut>(
        &self,
        messages: &[ChatMessage],
        tools: Option<&[Value]>,
        mut on_delta: F,
        abort_on_text: bool,
    ) -> Result<LlmResponse>
    where
        F: FnMut(String, String) -> Fut,
        Fut: Future<Output = Result<()>>,
    {
        // 首次尝试携带用户设置的思考预算：触顶即断流（连接关闭，提供方随之
        // 停止生成），随后按提供方协议重发一次，让模型直接产出正文或保留可回传的
        // 签名思考块，而不是在本地遮蔽增量、干等提供方把剩余思考跑完。
        let budget_tokens = explicit_thinking_token_budget(&self.config);
        let first = self
            .stream_attempt(
                messages,
                tools,
                &mut on_delta,
                budget_tokens,
                true,
                abort_on_text,
            )
            .await?;
        let (partial_reasoning, base_response, base_usage) = match first {
            StreamAttempt::TextAborted { usage } => return Ok(text_aborted_response(usage)),
            StreamAttempt::Completed(response) => {
                if !reasoning_consumed_entire_response(&response) {
                    return Ok(response);
                }
                // 服务端把整个输出预算耗在思考上、正文为空；同样转恢复重发。
                let usage = response.usage.clone();
                (response.reasoning.clone(), Some(response), usage)
            }
            StreamAttempt::BudgetAborted {
                partial_reasoning,
                usage,
            } => (partial_reasoning, None, usage),
        };
        // 本地端点（gufo/llama.cpp）把 effort 渲染进 prompt，切成 none 会让整条
        // 前缀从第一个 token 起失效；这类端点改用服务端预算收敛，effort 不变。
        // Anthropic 协议类端点则必须保留思考模式：关思考响应没有签名思考块，
        // 后续工具结果续传时会被 DeepSeek 等提供方拒绝。
        let budget_retry = (budget_tokens.is_none() && self.prefers_thinking_budget_retry())
            .then(|| self.with_thinking_budget(DEFAULT_THINKING_TOKEN_BUDGET))
            .and_then(|client| {
                resolved_thinking_token_budget(&client.config).map(|budget| (client, budget))
            });
        let retried_with_budget = budget_retry.is_some();
        let (resend_client, resend_budget) = match budget_retry {
            Some((client, budget)) => {
                warn!("thinking budget exhausted; retrying once with server budget {budget}");
                (client, Some(budget))
            }
            None if self.is_anthropic_provider() => {
                warn!("thinking budget exhausted; retrying once with signed thinking replay preserved");
                (self.clone(), budget_tokens)
            }
            None => {
                warn!("thinking budget exhausted; retrying once with thinking disabled");
                (
                    self.with_reasoning_effort(Some("none".to_string())),
                    budget_tokens,
                )
            }
        };
        match resend_client
            .stream_attempt(
                messages,
                tools,
                &mut on_delta,
                resend_budget,
                false,
                abort_on_text,
            )
            .await
        {
            Ok(StreamAttempt::Completed(response)) => Ok(merge_reasoning_capped_response(
                base_usage,
                partial_reasoning,
                response,
                resend_budget,
            )),
            Ok(StreamAttempt::TextAborted { usage }) => Ok(text_aborted_response(usage)),
            Ok(StreamAttempt::BudgetAborted { .. }) => {
                unreachable!("mask-mode attempt never aborts on the thinking budget")
            }
            Err(resend_err) => {
                warn!("thinking retry failed: {resend_err:#}");
                if let Some(response) = base_response {
                    return Ok(response);
                }
                // 预算字段被拒时退回关思考；关思考也被拒时按原配置重发一次，
                // 超限思考只在本地遮蔽，保证仍能拿到回答。
                let fallback_client = if retried_with_budget {
                    self.with_reasoning_effort(Some("none".to_string()))
                } else {
                    self.clone()
                };
                let fallback = fallback_client
                    .stream_attempt(
                        messages,
                        tools,
                        &mut on_delta,
                        budget_tokens,
                        false,
                        abort_on_text,
                    )
                    .await?;
                match fallback {
                    StreamAttempt::Completed(response) => Ok(merge_reasoning_capped_response(
                        base_usage,
                        partial_reasoning,
                        response,
                        budget_tokens,
                    )),
                    StreamAttempt::TextAborted { usage } => Ok(text_aborted_response(usage)),
                    StreamAttempt::BudgetAborted { .. } => {
                        unreachable!("mask-mode attempt never aborts on the thinking budget")
                    }
                }
            }
        }
    }

    /// 单次流式尝试：建立连接并读取 SSE 直到完成；思考预算触顶时主动断流。
    /// `abort_on_budget` 为 false 时超限增量仅在本地遮蔽（思考恢复与降级
    /// 路径使用），保证不会二次触发断流。
    async fn stream_attempt<F, Fut>(
        &self,
        messages: &[ChatMessage],
        tools: Option<&[Value]>,
        on_delta: &mut F,
        budget_tokens: Option<u32>,
        abort_on_budget: bool,
        abort_on_text: bool,
    ) -> Result<StreamAttempt>
    where
        F: FnMut(String, String) -> Fut,
        Fut: Future<Output = Result<()>>,
    {
        let prepared_messages = self.prepare_provider_images(messages).await;
        let mut include_usage = self.config.stream_include_usage.unwrap_or(true);
        let mut usage_fallback = include_usage;
        loop {
            self.admit_request().await?;
            let payload = self.build_payload(&prepared_messages, true, include_usage, tools);
            let response = self.send_request_aware(&payload).await?;
            let status = response.status();
            if !status.is_success() {
                let text = match response.text().await {
                    Ok(value) => value,
                    Err(_) => {
                        return Err(LlmHttpError::new(
                            status.as_u16(),
                            "read error response body failed",
                        )
                        .into());
                    }
                };
                if let Some(next_effort) = self.reasoning_effort_retry_step(status.as_u16(), &text)
                {
                    warn!(
                        "llm stream reasoning_effort {:?} rejected with {status}, retrying with {:?}",
                        self.config.reasoning_effort, next_effort
                    );
                    return Box::pin(self.with_reasoning_effort(next_effort).stream_attempt(
                        messages,
                        tools,
                        on_delta,
                        budget_tokens,
                        abort_on_budget,
                        abort_on_text,
                    ))
                    .await;
                }
                if should_retry_deepseek_without_thinking(status.as_u16(), &text, &self.config) {
                    warn!("DeepSeek history is missing signed thinking; retrying with thinking disabled");
                    return Box::pin(
                        self.with_reasoning_effort(Some("none".to_string()))
                            .stream_attempt(
                                messages,
                                tools,
                                on_delta,
                                budget_tokens,
                                abort_on_budget,
                                abort_on_text,
                            ),
                    )
                    .await;
                }
                if self.prompt_cache_key.is_some()
                    && should_retry_without_prompt_cache_key(status.as_u16(), &text)
                {
                    warn!(
                        "llm endpoint rejected prompt_cache_key with {status}, retrying without it"
                    );
                    return Box::pin(self.without_prompt_cache_key().stream_attempt(
                        messages,
                        tools,
                        on_delta,
                        budget_tokens,
                        abort_on_budget,
                        abort_on_text,
                    ))
                    .await;
                }
                if usage_fallback
                    && include_usage
                    && matches!(status.as_u16(), 400 | 422)
                    && text.to_ascii_lowercase().contains("stream_options")
                {
                    include_usage = false;
                    usage_fallback = false;
                    continue;
                }
                if should_fallback_stream_failure_to_non_stream(status.as_u16(), &text) {
                    let response = self
                        .complete_with_tools(messages, tools)
                        .await
                        .with_context(|| {
                            format!(
                                "LLM stream request failed: {status} {}; fallback request failed",
                                truncate_text(&text, 2048)
                            )
                        })?;
                    return Ok(StreamAttempt::Completed(response));
                }
                return Err(LlmHttpError::new(status.as_u16(), &text).into());
            }
            // 思考预算包装层：按增量遮蔽超限思考；断流模式在触顶时向回调注入
            // 提示并置位触发标志，外层读取循环随即丢弃响应流、关闭连接。
            // Dive 模式额外开启正文断流：收到第一条正文增量就断开连接并结束。
            let tripped = Arc::new(AtomicBool::new(false));
            let text_tripped = Arc::new(AtomicBool::new(false));
            let mut remaining_tokens = budget_tokens.map(|budget| budget as usize);
            let mut on_budget_delta = {
                let tripped = Arc::clone(&tripped);
                let text_tripped = Arc::clone(&text_tripped);
                move |mut delta: String, mut reasoning_delta: String| {
                    // 仅空白增量（部分网关的占位换行）不算正文，避免误杀随后到达的工具调用。
                    let aborting = abort_on_text && !delta.trim().is_empty();
                    if aborting {
                        text_tripped.store(true, Ordering::Relaxed);
                        delta.clear();
                        reasoning_delta.clear();
                    }
                    let mut pass_reasoning = reasoning_delta;
                    let mut notice = false;
                    if let Some(remaining) = remaining_tokens.as_mut() {
                        if !pass_reasoning.is_empty() {
                            let cost = reasoning_token_count(&pass_reasoning);
                            if *remaining == 0 {
                                pass_reasoning = String::new();
                                if abort_on_budget && !tripped.swap(true, Ordering::Relaxed) {
                                    notice = true;
                                }
                            } else if cost <= *remaining {
                                *remaining -= cost;
                            } else {
                                pass_reasoning =
                                    truncate_reasoning_to_tokens(&pass_reasoning, *remaining)
                                        .to_string();
                                *remaining = 0;
                                if abort_on_budget && !tripped.swap(true, Ordering::Relaxed) {
                                    notice = true;
                                }
                            }
                        }
                    }
                    let main_fut = on_delta(delta, pass_reasoning);
                    let notice_fut = if notice {
                        Some(on_delta(String::new(), reasoning_budget_notice()))
                    } else {
                        None
                    };
                    async move {
                        main_fut.await?;
                        if let Some(notice_fut) = notice_fut {
                            notice_fut.await?;
                        }
                        Ok::<(), anyhow::Error>(())
                    }
                }
            };
            let mut stream = response.bytes_stream();
            let mut decoder = stream_decode::StreamDecoder::default();
            let mut buffer = String::new();
            let mut sse_cursor = 0usize;
            let mut combined = String::new();
            let mut reasoning_combined = String::new();
            let mut usage: Option<TokenUsage> = None;
            let mut tool_calls_accumulator: Vec<StreamToolCall> = Vec::new();
            let mut final_response_preview = StreamOutputState::default();
            let mut saw_done = false;
            'read: while let Some(item) = stream.next().await {
                let bytes = item?;
                decoder.push(&bytes, &mut buffer)?;

                while let Some(event_block) = take_next_sse_event(&mut buffer, &mut sse_cursor) {
                    if process_sse_event_block_with_preview(
                        event_block.as_str(),
                        &mut combined,
                        &mut reasoning_combined,
                        &mut usage,
                        &mut tool_calls_accumulator,
                        &mut final_response_preview,
                        &mut on_budget_delta,
                    )
                    .await?
                    {
                        saw_done = true;
                        break;
                    }
                    if text_tripped.load(Ordering::Relaxed) {
                        break 'read;
                    }
                    if tripped.load(Ordering::Relaxed) {
                        break 'read;
                    }
                }

                if saw_done {
                    break;
                }
            }

            if text_tripped.load(Ordering::Relaxed) {
                // Dive：正文一出现就丢弃响应流关闭连接，不再等待剩余正文。
                return Ok(StreamAttempt::TextAborted { usage });
            }

            if tripped.load(Ordering::Relaxed) && !saw_done {
                // 丢弃响应流即关闭连接，提供方随之停止生成；本次尝试到此为止。
                // 若完成帧已随触顶块一并到达，流已完整收尾，按正常完成处理。
                return Ok(StreamAttempt::BudgetAborted {
                    partial_reasoning: reasoning_combined,
                    usage,
                });
            }

            if !saw_done {
                decoder.finish()?;
            }
            while !saw_done {
                let Some(event_block) = take_next_sse_event(&mut buffer, &mut sse_cursor) else {
                    break;
                };
                if process_sse_event_block_with_preview(
                    event_block.as_str(),
                    &mut combined,
                    &mut reasoning_combined,
                    &mut usage,
                    &mut tool_calls_accumulator,
                    &mut final_response_preview,
                    &mut on_budget_delta,
                )
                .await?
                {
                    saw_done = true;
                    break;
                }
                if text_tripped.load(Ordering::Relaxed) {
                    break;
                }
            }
            if text_tripped.load(Ordering::Relaxed) {
                return Ok(StreamAttempt::TextAborted { usage });
            }
            if tripped.load(Ordering::Relaxed) && !saw_done {
                return Ok(StreamAttempt::BudgetAborted {
                    partial_reasoning: reasoning_combined,
                    usage,
                });
            }

            let remaining = buffer[sse_cursor..].trim();
            if !saw_done
                && !remaining.is_empty()
                && process_sse_event_block_with_preview(
                    remaining,
                    &mut combined,
                    &mut reasoning_combined,
                    &mut usage,
                    &mut tool_calls_accumulator,
                    &mut final_response_preview,
                    &mut on_budget_delta,
                )
                .await?
            {
                saw_done = true;
            }
            if text_tripped.load(Ordering::Relaxed) {
                return Ok(StreamAttempt::TextAborted { usage });
            }

            let tool_calls = finalize_stream_tool_calls(&tool_calls_accumulator);
            if !saw_done && final_response_preview.finish_reason.is_none() {
                return Err(anyhow!("LLM stream ended without a completed response"));
            }
            let anthropic_thinking_blocks = final_response_preview.anthropic_thinking_blocks();
            return Ok(StreamAttempt::Completed(LlmResponse {
                finish_reason: final_response_preview.finish_reason,
                content: combined,
                reasoning: trim_reasoning_to_budget(reasoning_combined, budget_tokens),
                usage,
                tool_calls,
                anthropic_thinking_blocks,
                responses_reasoning: final_response_preview
                    .responses_output
                    .into_replay(self.responses_replay_scope()),
                recovery: None,
            }));
        }
    }
    async fn prepare_provider_images(&self, messages: &[ChatMessage]) -> Vec<ChatMessage> {
        if !uses_deepseek_messages(&self.config) {
            return messages.to_vec();
        }
        image_files::prepare_file_references(
            &self.http,
            &self.config,
            self.provider_file_store.as_deref(),
            messages,
        )
        .await
        .unwrap_or_else(|error| {
            warn!("DeepSeek image upload failed; using bounded inline images: {error:#}");
            messages.to_vec()
        })
    }

    fn api_mode(&self) -> OpenAiApiMode {
        resolve_openai_api_mode(&self.config)
    }

    fn responses_replay_scope(&self) -> String {
        responses::replay_scope(&self.endpoint(), &self.config)
    }
    fn endpoint(&self) -> String {
        let base =
            resolve_base_url(&self.config).unwrap_or_else(|| DEFAULT_OPENAI_BASE_URL.to_string());
        if self.is_anthropic_provider() {
            return build_anthropic_messages_endpoint(&base)
                .unwrap_or_else(|| format!("{DEFAULT_ANTHROPIC_BASE_URL}/{MESSAGES_RESOURCE}"));
        }
        let resource = match self.api_mode() {
            OpenAiApiMode::Responses => RESPONSES_RESOURCE,
            OpenAiApiMode::ChatCompletions => CHAT_COMPLETIONS_RESOURCE,
        };
        build_openai_resource_endpoint(&base, resource)
            .unwrap_or_else(|| format!("{DEFAULT_OPENAI_BASE_URL}/{resource}"))
    }

    fn headers(&self) -> reqwest::header::HeaderMap {
        let mut headers = reqwest::header::HeaderMap::new();
        let Some(api_key) = self
            .config
            .api_key
            .as_deref()
            .and_then(normalize_api_key_token)
        else {
            return headers;
        };

        if self.is_anthropic_provider() {
            if let Ok(value) = api_key.parse() {
                headers.insert(reqwest::header::HeaderName::from_static("x-api-key"), value);
            }
            if let Ok(value) = ANTHROPIC_VERSION_HEADER_VALUE.parse() {
                headers.insert(
                    reqwest::header::HeaderName::from_static("anthropic-version"),
                    value,
                );
            }
        }

        let value = format!("Bearer {api_key}");
        if let Ok(header_value) = value.parse() {
            headers.insert(reqwest::header::AUTHORIZATION, header_value);
        }
        headers
    }

    fn payload_headers(&self, payload: &Value) -> reqwest::header::HeaderMap {
        let mut headers = self.headers();
        if uses_deepseek_messages(&self.config) && image_files::has_file_reference(payload) {
            if let Ok(value) = image_files::FILES_BETA_HEADER.parse() {
                headers.insert(
                    reqwest::header::HeaderName::from_static("anthropic-beta"),
                    value,
                );
            }
        }
        headers
    }

    pub fn build_request_payload(&self, messages: &[ChatMessage], stream: bool) -> Value {
        self.build_payload(
            messages,
            stream,
            self.config.stream_include_usage.unwrap_or(true),
            None,
        )
    }

    pub fn build_request_payload_with_tools(
        &self,
        messages: &[ChatMessage],
        stream: bool,
        tools: Option<&[Value]>,
    ) -> Value {
        self.build_payload(
            messages,
            stream,
            self.config.stream_include_usage.unwrap_or(true),
            tools,
        )
    }

    fn build_payload(
        &self,
        messages: &[ChatMessage],
        stream: bool,
        include_usage: bool,
        tools: Option<&[Value]>,
    ) -> Value {
        if self.is_anthropic_provider() {
            return self.build_anthropic_payload(messages, stream, include_usage, tools);
        }
        match self.api_mode() {
            OpenAiApiMode::Responses => self.build_responses_payload(messages, stream, tools),
            OpenAiApiMode::ChatCompletions => {
                self.build_chat_payload(messages, stream, include_usage, tools)
            }
        }
    }

    fn build_anthropic_payload(
        &self,
        messages: &[ChatMessage],
        stream: bool,
        _include_usage: bool,
        tools: Option<&[Value]>,
    ) -> Value {
        let (system_prompt, anthropic_messages) = build_anthropic_messages(messages);
        let max_tokens = resolved_max_output(&self.config);
        let mut payload = json!({
            "model": self
                .config
                .model
                .clone()
                .unwrap_or_else(|| "claude-sonnet-4-5".to_string()),
            "messages": anthropic_messages,
            "max_tokens": max_tokens,
            "stream": stream,
        });
        if let Some(system_prompt) = system_prompt.filter(|value| !value.trim().is_empty()) {
            payload["system"] = Value::String(system_prompt);
        }
        if let Some(temperature) = self.config.temperature {
            payload["temperature"] = json!(round_f32(temperature));
        }
        apply_anthropic_thinking(&mut payload, &self.config);
        if let Some(stop) = &self.config.stop {
            if !stop.is_empty() {
                payload["stop_sequences"] = json!(stop);
            }
        }
        if let Some(tool_defs) = tools {
            let anthropic_tools = tool_defs
                .iter()
                .filter_map(openai_tool_definition_to_anthropic_tool)
                .collect::<Vec<_>>();
            if !anthropic_tools.is_empty() {
                payload["tools"] = Value::Array(anthropic_tools);
                payload["tool_choice"] = json!({ "type": "auto" });
            }
        }
        let current_tail = anthropic_cache_tail(&payload["messages"]);
        if let Some(sink) = self.anthropic_cache_tail_sink.as_ref() {
            *sink.lock() = current_tail;
        }
        if !uses_deepseek_messages(&self.config) {
            apply_anthropic_prompt_cache_with_state(
                &mut payload,
                self.previous_anthropic_cache_tail.as_ref(),
                self.anthropic_static_ttl_1h,
            );
        }
        payload
    }

    fn build_chat_payload(
        &self,
        messages: &[ChatMessage],
        stream: bool,
        include_usage: bool,
        tools: Option<&[Value]>,
    ) -> Value {
        let mut messages = sanitize_chat_messages(messages);
        for message in &mut messages {
            message.anthropic_thinking_blocks = None;
        }
        backfill_reasoning_content(&mut messages, &self.config);
        let openai_top_level_schema_guard =
            should_strip_openai_tool_schema(self.config.provider.as_deref());
        let temperature = round_f32(self.config.temperature.unwrap_or(0.7));
        let mut payload = json!({
            "model": self.config.model.clone().unwrap_or_else(|| "gpt-4".to_string()),
            "messages": messages,
            "temperature": temperature,
            "stream": stream,
        });
        if let Some(reasoning_effort) =
            normalize_reasoning_effort(self.config.reasoning_effort.as_deref())
        {
            if reasoning_effort == "none" && should_emit_enable_thinking_flag(&self.config) {
                // Qwen/vLLM 系模板的关闭开关是 `enable_thinking=false`。Qwen4
                // 的 reasoning_effort 只认 xhigh/high/low，收到 "none" 会直接
                // raise_exception（vllm-ascend 对顶层字段的老版本协议也会
                // 400），所以关思考时不再下发 reasoning_effort，只由
                // `apply_disable_thinking_controls` 下发关闭字段。
            } else if reasoning_effort != "none"
                && should_route_reasoning_effort_via_template(&self.config)
            {
                insert_chat_template_kwarg(
                    &mut payload,
                    "reasoning_effort",
                    Value::String(reasoning_effort),
                );
            } else {
                payload["reasoning_effort"] = Value::String(reasoning_effort);
            }
        }
        apply_disable_thinking_controls(&mut payload, &self.config);
        if stream && include_usage {
            payload["stream_options"] = json!({ "include_usage": true });
        }
        payload["max_tokens"] = json!(resolved_max_output(&self.config));
        apply_thinking_budget(&mut payload, &self.config);
        if let Some(stop) = &self.config.stop {
            if !stop.is_empty() {
                payload["stop"] = json!(stop);
            }
        }
        if let Some(tool_defs) = tools {
            if !tool_defs.is_empty() {
                payload["tools"] = Value::Array(
                    tool_defs
                        .iter()
                        .map(|tool| {
                            normalize_chat_tool_definition(tool, openai_top_level_schema_guard)
                        })
                        .collect(),
                );
                payload["tool_choice"] = json!("auto");
            }
        }
        // OpenAI 兼容的 ChatCompletions 端点普遍用 prompt_cache_key 做前缀缓存
        // 路由；显式 Anthropic Messages 有自己的 cache_control 断点，不需要也不
        // 接受该字段。
        if !uses_anthropic_messages(&self.config) {
            self.apply_openai_prompt_cache_key(&mut payload);
        }
        payload
    }

    fn apply_openai_prompt_cache_key(&self, payload: &mut Value) {
        if let Some(key) = self.prompt_cache_key.as_ref() {
            payload["prompt_cache_key"] = Value::String(key.clone());
        }
    }

    fn build_responses_payload(
        &self,
        messages: &[ChatMessage],
        stream: bool,
        tools: Option<&[Value]>,
    ) -> Value {
        let openai_options = responses::uses_openai_options(&self.config);
        let effort = normalize_reasoning_effort(self.config.reasoning_effort.as_deref());
        let input = build_responses_input(messages, tools, &self.responses_replay_scope());
        let mut payload = json!({
            "model": self.config.model.clone().unwrap_or_else(|| "gpt-4".to_string()),
            "input": input,
            "stream": stream,
        });
        if openai_options {
            payload["store"] = json!(false);
            payload["include"] = json!(["reasoning.encrypted_content"]);
            self.apply_openai_prompt_cache_key(&mut payload);
            if let Some(temperature) = self.config.temperature.filter(|_| {
                responses::supports_temperature(self.config.model.as_deref(), effort.as_deref())
            }) {
                payload["temperature"] = json!(round_f32(temperature));
            }
        } else {
            payload["temperature"] = json!(round_f32(self.config.temperature.unwrap_or(0.7)));
        }
        if let Some(reasoning_effort) = effort {
            // 与 chat completions 同一契约：Qwen/vLLM 系端点关思考只认
            // `enable_thinking=false`，下发 effort=none 会被模板或协议层拒绝。
            if !(reasoning_effort == "none" && should_omit_none_effort_from_responses(&self.config))
            {
                payload["reasoning"] = json!({ "effort": reasoning_effort });
            }
        }
        payload["max_output_tokens"] = json!(resolved_max_output(&self.config));
        if !openai_options {
            apply_disable_thinking_controls(&mut payload, &self.config);
            apply_thinking_budget(&mut payload, &self.config);
            if let Some(stop) = self.config.stop.as_ref().filter(|stop| !stop.is_empty()) {
                payload["stop"] = json!(stop);
            }
        }
        if let Some(tool_defs) = tools {
            if !tool_defs.is_empty() {
                payload["tools"] = Value::Array(
                    tool_defs
                        .iter()
                        .map(|tool| normalize_responses_tool_definition(tool, openai_options))
                        .collect(),
                );
                payload["tool_choice"] = json!("auto");
            }
        }
        payload
    }
}

fn should_fallback_stream_failure_to_non_stream(status: u16, body_text: &str) -> bool {
    if !matches!(status, 400 | 404 | 405 | 422) {
        return false;
    }
    let normalized = body_text.trim().to_ascii_lowercase();
    if normalized.is_empty() {
        return false;
    }
    [
        "streaming is not supported",
        "streaming not supported",
        "stream is not supported",
        "does not support streaming",
        "unsupported stream",
    ]
    .iter()
    .any(|needle| normalized.contains(needle))
}

/// 端点把 `prompt_cache_key` 当作未知参数拒绝时，只丢掉这个可选优化字段。
fn should_retry_without_prompt_cache_key(status: u16, body_text: &str) -> bool {
    matches!(status, 400 | 422) && body_text.to_ascii_lowercase().contains("prompt_cache_key")
}

pub fn build_llm_client(config: &LlmModelConfig, http: Client) -> LlmClient {
    LlmClient::new(http, config.clone())
}

pub fn is_llm_configured(config: &LlmModelConfig) -> bool {
    if crate::services::virtual_llm::is_virtual_replay_provider(config.provider.as_deref()) {
        return true;
    }
    resolve_base_url(config)
        .map(|value| !value.trim().is_empty())
        .unwrap_or(false)
        && config
            .model
            .as_ref()
            .map(|value| !value.trim().is_empty())
            .unwrap_or(false)
}

pub fn is_embedding_configured(config: &LlmModelConfig) -> bool {
    is_llm_configured(config)
}

pub async fn embed_texts(
    config: &LlmModelConfig,
    inputs: &[String],
    timeout_s: u64,
) -> Result<Vec<Vec<f32>>> {
    if inputs.is_empty() {
        return Ok(Vec::new());
    }
    let base_url =
        resolve_base_url(config).ok_or_else(|| anyhow!("embedding base_url is required"))?;
    let model = config
        .model
        .as_ref()
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| anyhow!("embedding model is required"))?;
    let endpoint = build_openai_resource_endpoint(&base_url, EMBEDDINGS_RESOURCE)
        .ok_or_else(|| anyhow!("embedding base_url is required"))?;
    let timeout = Duration::from_secs(timeout_s.max(5));
    let client = Client::builder().timeout(timeout).build()?;
    let headers = build_headers(config.api_key.as_deref().unwrap_or(""));
    let mut include_encoding_format = true;
    let (status, body_text, body) = loop {
        let payload = if include_encoding_format {
            json!({
                "model": model,
                "input": inputs,
                "encoding_format": "float",
            })
        } else {
            json!({
                "model": model,
                "input": inputs,
            })
        };
        let response = client
            .post(&endpoint)
            .headers(headers.clone())
            .json(&payload)
            .send()
            .await?;
        let status = response.status();
        let body_text = response
            .text()
            .await
            .context("read embedding response body")?;
        let body = parse_embedding_response_json(&body_text);
        if status.is_success() {
            break (status, body_text, body);
        }
        if include_encoding_format
            && should_retry_embedding_without_encoding_format(status, &body, &body_text)
        {
            warn!("Embedding endpoint rejected encoding_format; retrying without this field");
            include_encoding_format = false;
            continue;
        }
        break (status, body_text, body);
    };
    if !status.is_success() {
        let detail = if body == Value::Null {
            json!({ "raw": truncate_text(&body_text, 2048) })
        } else {
            body
        };
        return Err(anyhow!("embedding request failed: {status} {detail}"));
    }
    if body == Value::Null {
        return Err(anyhow!(
            "embedding response parse failed: {}",
            truncate_text(&body_text, 2048)
        ));
    }
    let data = body
        .get("data")
        .and_then(Value::as_array)
        .cloned()
        .ok_or_else(|| anyhow!("embedding response missing data"))?;
    let mut outputs = vec![Vec::new(); inputs.len()];
    for item in data {
        let index = item.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
        let embedding = item
            .get("embedding")
            .and_then(Value::as_array)
            .ok_or_else(|| anyhow!("embedding response missing embedding"))?;
        let mut vector = Vec::with_capacity(embedding.len());
        for value in embedding {
            let num = value
                .as_f64()
                .ok_or_else(|| anyhow!("embedding value is not number"))?;
            vector.push(num as f32);
        }
        if index < outputs.len() {
            outputs[index] = vector;
        }
    }
    Ok(outputs)
}

fn parse_embedding_response_json(body_text: &str) -> Value {
    match serde_json::from_str::<Value>(body_text) {
        Ok(value) => value,
        Err(err) => {
            warn!(
                "Embedding response json parse failed: {err}, body={}",
                truncate_text(body_text, 2048)
            );
            Value::Null
        }
    }
}

fn should_retry_embedding_without_encoding_format(
    status: reqwest::StatusCode,
    body: &Value,
    body_text: &str,
) -> bool {
    if status != reqwest::StatusCode::BAD_REQUEST {
        return false;
    }
    let mut combined = body_text.to_ascii_lowercase();
    if body != &Value::Null {
        combined.push(' ');
        combined.push_str(&body.to_string().to_ascii_lowercase());
    }
    combined.contains("encoding_format")
}

pub(super) fn extract_stream_text(value: Option<&Value>) -> String {
    let Some(value) = value else {
        return String::new();
    };
    match value {
        Value::String(text) => text.to_string(),
        Value::Array(items) => items
            .iter()
            .filter_map(|item| {
                item.as_str()
                    .or_else(|| item.get("text").and_then(Value::as_str))
                    .or_else(|| item.get("content").and_then(Value::as_str))
            })
            .collect::<String>(),
        Value::Object(map) => map
            .get("text")
            .and_then(Value::as_str)
            .or_else(|| map.get("content").and_then(Value::as_str))
            .unwrap_or("")
            .to_string(),
        _ => String::new(),
    }
}

const SSE_BUFFER_COMPACT_BYTES: usize = 64 * 1024;

fn take_next_sse_event(buffer: &mut String, cursor: &mut usize) -> Option<String> {
    if *cursor >= SSE_BUFFER_COMPACT_BYTES && *cursor >= buffer.len() / 2 {
        buffer.drain(..*cursor);
        *cursor = 0;
    }
    let remaining = &buffer[*cursor..];
    let newline_event = remaining.find("\n\n").map(|index| (index, 2));
    let crlf_event = remaining.find("\r\n\r\n").map(|index| (index, 4));
    let (index, delimiter_len) = match (newline_event, crlf_event) {
        (Some(left), Some(right)) => {
            if left.0 <= right.0 {
                left
            } else {
                right
            }
        }
        (Some(value), None) | (None, Some(value)) => value,
        (None, None) => return None,
    };

    let start = *cursor;
    let event = buffer[start..start + index].to_string();
    *cursor = start + index + delimiter_len;
    if *cursor == buffer.len() {
        buffer.clear();
        *cursor = 0;
    } else if *cursor >= SSE_BUFFER_COMPACT_BYTES && *cursor >= buffer.len() / 2 {
        buffer.drain(..*cursor);
        *cursor = 0;
    }
    Some(event)
}

async fn process_sse_event_block_with_preview<F, Fut>(
    block: &str,
    combined: &mut String,
    reasoning_combined: &mut String,
    usage: &mut Option<TokenUsage>,
    tool_calls_accumulator: &mut Vec<StreamToolCall>,
    final_response_preview: &mut StreamOutputState,
    on_delta: &mut F,
) -> Result<bool>
where
    F: FnMut(String, String) -> Fut,
    Fut: Future<Output = Result<()>>,
{
    let mut data_lines = Vec::new();
    for raw_line in block.lines() {
        let line = raw_line.trim_end_matches('\r');
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with(':') {
            continue;
        }
        if let Some(data) = trimmed.strip_prefix("data:") {
            data_lines.push(data.trim_start());
        }
    }

    if data_lines.is_empty() {
        let fallback = block.trim();
        if fallback.starts_with('{') || fallback.starts_with('[') {
            return process_stream_payload(
                fallback,
                combined,
                reasoning_combined,
                usage,
                tool_calls_accumulator,
                final_response_preview,
                on_delta,
            )
            .await;
        }
        return Ok(false);
    }

    if data_lines.len() > 1 {
        let mut is_line_delimited_payload = true;
        for data in &data_lines {
            let payload = data.trim();
            if payload.is_empty() || payload == "[DONE]" {
                continue;
            }
            if serde_json::from_str::<Value>(payload).is_err() {
                is_line_delimited_payload = false;
                break;
            }
        }
        if is_line_delimited_payload {
            for data in data_lines {
                if process_stream_payload(
                    data.trim(),
                    combined,
                    reasoning_combined,
                    usage,
                    tool_calls_accumulator,
                    final_response_preview,
                    on_delta,
                )
                .await?
                {
                    return Ok(true);
                }
            }
            return Ok(false);
        }
    }

    let data = data_lines.join("\n");
    process_stream_payload(
        data.trim(),
        combined,
        reasoning_combined,
        usage,
        tool_calls_accumulator,
        final_response_preview,
        on_delta,
    )
    .await
}

#[cfg(test)]
async fn process_sse_event_block<F, Fut>(
    block: &str,
    combined: &mut String,
    reasoning_combined: &mut String,
    usage: &mut Option<TokenUsage>,
    tool_calls_accumulator: &mut Vec<StreamToolCall>,
    on_delta: &mut F,
) -> Result<bool>
where
    F: FnMut(String, String) -> Fut,
    Fut: Future<Output = Result<()>>,
{
    let mut final_response_preview = StreamOutputState::default();
    process_sse_event_block_with_preview(
        block,
        combined,
        reasoning_combined,
        usage,
        tool_calls_accumulator,
        &mut final_response_preview,
        on_delta,
    )
    .await
}

async fn process_stream_payload<F, Fut>(
    data: &str,
    combined: &mut String,
    reasoning_combined: &mut String,
    usage: &mut Option<TokenUsage>,
    tool_calls_accumulator: &mut Vec<StreamToolCall>,
    final_response_preview: &mut StreamOutputState,
    on_delta: &mut F,
) -> Result<bool>
where
    F: FnMut(String, String) -> Fut,
    Fut: Future<Output = Result<()>>,
{
    if data.is_empty() {
        return Ok(false);
    }
    if data == "[DONE]" {
        return Ok(true);
    }

    match serde_json::from_str::<Value>(data) {
        Ok(payload) => {
            if let Some(reason) = output::finish_reason(&payload) {
                final_response_preview.finish_reason = Some(reason);
            }
            if let Some(error) = LlmPayloadError::from_payload(&payload) {
                return Err(error.into());
            }
            if is_anthropic_stream_payload(&payload) {
                return process_anthropic_stream_payload(
                    &payload,
                    combined,
                    reasoning_combined,
                    usage,
                    tool_calls_accumulator,
                    final_response_preview,
                    on_delta,
                )
                .await;
            }
            if is_responses_stream_payload(&payload) {
                return process_responses_stream_payload(
                    &payload,
                    combined,
                    reasoning_combined,
                    usage,
                    tool_calls_accumulator,
                    final_response_preview,
                    on_delta,
                )
                .await;
            }
            if let Some(new_usage) = normalize_usage(payload.get("usage")) {
                *usage = Some(new_usage);
            }
            let choice = payload.get("choices").and_then(|value| value.get(0));
            let delta = choice
                .and_then(|value| value.get("delta"))
                .cloned()
                .unwrap_or(Value::Null);
            let mut content_delta = extract_stream_text(delta.get("content"));
            if content_delta.is_empty() {
                content_delta = extract_stream_text(
                    choice
                        .and_then(|value| value.get("message"))
                        .and_then(|value| value.get("content")),
                );
            }
            let mut reasoning_delta = extract_stream_text(
                delta
                    .get("reasoning_content")
                    .or_else(|| delta.get("reasoning")),
            );
            if reasoning_delta.is_empty() {
                reasoning_delta =
                    extract_stream_text(choice.and_then(|value| value.get("message")).and_then(
                        |value| {
                            value
                                .get("reasoning_content")
                                .or_else(|| value.get("reasoning"))
                        },
                    ));
            }
            let tool_activity = has_stream_tool_activity(Some(&delta))
                || has_stream_tool_activity(choice.and_then(|value| value.get("message")))
                || has_stream_tool_activity(choice)
                || has_stream_tool_activity(Some(&payload));
            let false_tool_stop =
                is_false_tool_stop_reason(choice.and_then(|value| value.get("finish_reason")))
                    || is_false_tool_stop_reason(payload.get("finish_reason"))
                    || is_false_tool_stop_reason(payload.get("stop_reason"))
                    || is_false_tool_stop_reason(payload.get("stopReason"));
            update_stream_tool_calls_delta(tool_calls_accumulator, &delta);
            if let Some(message) = choice.and_then(|value| value.get("message")) {
                update_stream_tool_calls_snapshot(tool_calls_accumulator, message);
            }
            if let Some(choice_payload) = choice {
                if choice_payload.get("message").is_none() {
                    update_stream_tool_calls_snapshot(tool_calls_accumulator, choice_payload);
                }
            }
            if let Some(payload_tool_calls) = payload.get("tool_calls") {
                update_stream_tool_calls_snapshot(tool_calls_accumulator, payload_tool_calls);
            }
            if let Some(payload_function_call) = payload.get("function_call") {
                update_stream_tool_calls_snapshot(tool_calls_accumulator, payload_function_call);
            }
            let preview_delta = if content_delta.is_empty() && reasoning_delta.is_empty() {
                sync_visible_final_response_tool_delta(
                    combined,
                    reasoning_combined,
                    final_response_preview,
                    tool_calls_accumulator,
                )
            } else {
                None
            };
            if !content_delta.is_empty() {
                combined.push_str(content_delta.as_str());
            }
            if !reasoning_delta.is_empty() {
                reasoning_combined.push_str(reasoning_delta.as_str());
            }
            if !content_delta.is_empty() || !reasoning_delta.is_empty() {
                on_delta(content_delta, reasoning_delta).await?;
            } else if let Some(preview_delta) = preview_delta {
                on_delta(preview_delta, String::new()).await?;
            } else if tool_activity && !false_tool_stop {
                on_delta(String::new(), String::new()).await?;
            }
        }
        Err(err) => {
            return Err(anyhow!("LLM stream json parse failed: {err}"));
        }
    }

    Ok(false)
}

fn is_responses_stream_payload(payload: &Value) -> bool {
    payload.get("type").is_some()
        || payload.get("output").is_some()
        || payload.get("response").is_some()
}

fn is_anthropic_stream_payload(payload: &Value) -> bool {
    let payload_type = payload
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        payload_type.as_str(),
        "message"
            | "message_start"
            | "message_delta"
            | "message_stop"
            | "content_block_start"
            | "content_block_delta"
            | "content_block_stop"
            | "ping"
            | "error"
    )
}

async fn process_anthropic_stream_payload<F, Fut>(
    payload: &Value,
    combined: &mut String,
    reasoning_combined: &mut String,
    usage: &mut Option<TokenUsage>,
    tool_calls_accumulator: &mut Vec<StreamToolCall>,
    final_response_preview: &mut StreamOutputState,
    on_delta: &mut F,
) -> Result<bool>
where
    F: FnMut(String, String) -> Fut,
    Fut: Future<Output = Result<()>>,
{
    let payload_type = payload
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    match payload_type.as_str() {
        "message_start" => {
            merge_anthropic_usage(
                usage,
                payload.get("message").and_then(|value| value.get("usage")),
            );
        }
        "message_delta" => {
            merge_anthropic_usage(usage, payload.get("usage"));
        }
        "content_block_start" => {
            let index = payload.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
            if let Some(block) = payload.get("content_block") {
                final_response_preview.start_anthropic_block(index, block);
                let block_type = block
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_ascii_lowercase();
                match block_type.as_str() {
                    "text" => {
                        let delta = block.get("text").and_then(Value::as_str).unwrap_or("");
                        if !delta.is_empty() {
                            combined.push_str(delta);
                            on_delta(delta.to_string(), String::new()).await?;
                        }
                    }
                    "thinking" => {
                        let delta = block
                            .get("thinking")
                            .or_else(|| block.get("text"))
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        if !delta.is_empty() {
                            reasoning_combined.push_str(delta);
                            on_delta(String::new(), delta.to_string()).await?;
                        }
                    }
                    "tool_use" => {
                        let call = json!({
                            "index": index,
                            "id": block.get("id").cloned().unwrap_or(Value::Null),
                            "function": {
                                "name": block.get("name").cloned().unwrap_or(Value::Null),
                                "arguments": block
                                    .get("input")
                                    .and_then(|value| serde_json::to_string(value).ok())
                                    .unwrap_or_else(|| "{}".to_string()),
                            }
                        });
                        merge_stream_tool_call_item(
                            tool_calls_accumulator,
                            &call,
                            StreamToolFieldMode::Snapshot,
                        );
                        if let Some(preview_delta) = sync_visible_final_response_tool_delta(
                            combined,
                            reasoning_combined,
                            final_response_preview,
                            tool_calls_accumulator,
                        ) {
                            on_delta(preview_delta, String::new()).await?;
                        } else {
                            on_delta(String::new(), String::new()).await?;
                        }
                    }
                    _ => {}
                }
            }
        }
        "content_block_delta" => {
            let index = payload.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
            if let Some(delta) = payload.get("delta") {
                final_response_preview.append_anthropic_delta(index, delta);
                let delta_type = delta
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_ascii_lowercase();
                match delta_type.as_str() {
                    "text_delta" => {
                        let text = delta.get("text").and_then(Value::as_str).unwrap_or("");
                        if !text.is_empty() {
                            combined.push_str(text);
                            on_delta(text.to_string(), String::new()).await?;
                        }
                    }
                    "thinking_delta" => {
                        let text = delta
                            .get("thinking")
                            .or_else(|| delta.get("text"))
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        if !text.is_empty() {
                            reasoning_combined.push_str(text);
                            on_delta(String::new(), text.to_string()).await?;
                        }
                    }
                    "input_json_delta" => {
                        let partial = delta
                            .get("partial_json")
                            .or_else(|| delta.get("text"))
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        if !partial.is_empty() {
                            let call = json!({
                                "index": index,
                                "function": {
                                    "arguments": partial,
                                }
                            });
                            merge_stream_tool_call_item(
                                tool_calls_accumulator,
                                &call,
                                StreamToolFieldMode::Delta,
                            );
                            if let Some(slot) = tool_calls_accumulator.get_mut(index) {
                                if let Some(snapshot) = slot.arguments_snapshot.as_mut() {
                                    if snapshot == "{}" || snapshot.starts_with("{}") {
                                        snapshot.push_str(partial);
                                    }
                                }
                            }
                            if let Some(preview_delta) = sync_visible_final_response_tool_delta(
                                combined,
                                reasoning_combined,
                                final_response_preview,
                                tool_calls_accumulator,
                            ) {
                                on_delta(preview_delta, String::new()).await?;
                            } else {
                                on_delta(String::new(), String::new()).await?;
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        "message" => {
            if let Some(new_usage) = normalize_usage(payload.get("usage")) {
                *usage = Some(new_usage);
            }
            if final_response_preview.anthropic_thinking_blocks.is_empty() {
                if let Some(Value::Array(blocks)) = anthropic_thinking_blocks(payload) {
                    for (index, block) in blocks.iter().enumerate() {
                        final_response_preview.start_anthropic_block(index, block);
                    }
                }
            }
            let (text, reasoning, tool_calls) = parse_anthropic_body(payload);
            if combined.is_empty() && !text.is_empty() {
                combined.push_str(&text);
                on_delta(text, String::new()).await?;
            }
            if reasoning_combined.is_empty() && !reasoning.is_empty() {
                reasoning_combined.push_str(&reasoning);
                on_delta(String::new(), reasoning).await?;
            }
            if let Some(Value::Array(items)) = tool_calls {
                upsert_normalized_tool_calls(tool_calls_accumulator, &items);
                if let Some(preview_delta) = sync_visible_final_response_tool_delta(
                    combined,
                    reasoning_combined,
                    final_response_preview,
                    tool_calls_accumulator,
                ) {
                    on_delta(preview_delta, String::new()).await?;
                } else if combined.is_empty() && reasoning_combined.is_empty() {
                    on_delta(String::new(), String::new()).await?;
                }
            }
            return Ok(true);
        }
        "message_stop" => {
            return Ok(true);
        }
        _ => {}
    }
    Ok(false)
}

async fn process_responses_stream_payload<F, Fut>(
    payload: &Value,
    combined: &mut String,
    reasoning_combined: &mut String,
    usage: &mut Option<TokenUsage>,
    tool_calls_accumulator: &mut Vec<StreamToolCall>,
    final_response_preview: &mut StreamOutputState,
    on_delta: &mut F,
) -> Result<bool>
where
    F: FnMut(String, String) -> Fut,
    Fut: Future<Output = Result<()>>,
{
    if let Some(new_usage) = normalize_usage(payload.get("usage")) {
        *usage = Some(new_usage);
    }

    let payload_type = payload
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    match payload_type.as_str() {
        "response.output_text.delta" => {
            let delta = payload.get("delta").and_then(Value::as_str).unwrap_or("");
            if !delta.is_empty() {
                combined.push_str(delta);
                on_delta(delta.to_string(), String::new()).await?;
            }
        }
        "response.output_text.done" => {
            let text = payload.get("text").and_then(Value::as_str).unwrap_or("");
            if !text.is_empty() && combined.is_empty() {
                combined.push_str(text);
                on_delta(text.to_string(), String::new()).await?;
            }
        }
        "response.reasoning_summary_part.added" => {
            if !reasoning_combined.is_empty() {
                reasoning_combined.push_str("\n\n");
            }
        }
        "response.reasoning_summary_text.delta" => {
            let delta = payload.get("delta").and_then(Value::as_str).unwrap_or("");
            if !delta.is_empty() {
                reasoning_combined.push_str(delta);
                on_delta(String::new(), delta.to_string()).await?;
            }
        }
        "response.output_item.added" => {
            if let Some(item) = payload.get("item") {
                update_responses_tool_call_from_item(
                    tool_calls_accumulator,
                    item,
                    StreamToolFieldMode::Snapshot,
                );
                if let Some(preview_delta) = sync_visible_final_response_tool_delta(
                    combined,
                    reasoning_combined,
                    final_response_preview,
                    tool_calls_accumulator,
                ) {
                    on_delta(preview_delta, String::new()).await?;
                } else {
                    on_delta(String::new(), String::new()).await?;
                }
            }
        }
        "response.output_item.done" => {
            if let Some(item) = payload.get("item") {
                if let Some(index) = payload.get("output_index").and_then(Value::as_u64) {
                    final_response_preview
                        .responses_output
                        .record(index as usize, item);
                }
                update_responses_tool_call_from_item(
                    tool_calls_accumulator,
                    item,
                    StreamToolFieldMode::Final,
                );
            }
        }
        "response.custom_tool_call_input.delta" => {
            update_responses_custom_tool_input(
                tool_calls_accumulator,
                payload,
                StreamToolFieldMode::Delta,
            );
        }
        "response.custom_tool_call_input.done" => {
            update_responses_custom_tool_input(
                tool_calls_accumulator,
                payload,
                StreamToolFieldMode::Final,
            );
        }
        "response.function_call_arguments.delta" => {
            update_responses_tool_call_arguments(
                tool_calls_accumulator,
                payload,
                StreamToolFieldMode::Delta,
            );
            if let Some(preview_delta) = sync_visible_final_response_tool_delta(
                combined,
                reasoning_combined,
                final_response_preview,
                tool_calls_accumulator,
            ) {
                on_delta(preview_delta, String::new()).await?;
            } else {
                on_delta(String::new(), String::new()).await?;
            }
        }
        "response.function_call_arguments.done" => {
            update_responses_tool_call_arguments(
                tool_calls_accumulator,
                payload,
                StreamToolFieldMode::Final,
            );
            if let Some(preview_delta) = sync_visible_final_response_tool_delta(
                combined,
                reasoning_combined,
                final_response_preview,
                tool_calls_accumulator,
            ) {
                on_delta(preview_delta, String::new()).await?;
            } else {
                on_delta(String::new(), String::new()).await?;
            }
        }
        "response.completed" | "response.incomplete" => {
            if let Some(response) = payload.get("response") {
                if let Some(new_usage) = normalize_usage(response.get("usage")) {
                    *usage = Some(new_usage);
                }
                final_response_preview
                    .responses_output
                    .record_response(response);
                let (text, reasoning, tool_calls) = extract_responses_output(response);
                if combined.is_empty() && !text.is_empty() {
                    combined.push_str(&text);
                    on_delta(text, String::new()).await?;
                }
                if reasoning_combined.is_empty() && !reasoning.is_empty() {
                    reasoning_combined.push_str(&reasoning);
                    on_delta(String::new(), reasoning).await?;
                }
                if !tool_calls.is_empty() {
                    sync_responses_final_tool_calls(tool_calls_accumulator, response);
                    if let Some(preview_delta) = sync_visible_final_response_tool_delta(
                        combined,
                        reasoning_combined,
                        final_response_preview,
                        tool_calls_accumulator,
                    ) {
                        on_delta(preview_delta, String::new()).await?;
                    } else if combined.is_empty() && reasoning_combined.is_empty() {
                        on_delta(String::new(), String::new()).await?;
                    }
                }
            }
            return Ok(true);
        }
        _ => {}
    }

    if payload_type.is_empty() && payload.get("output").is_some() {
        final_response_preview
            .responses_output
            .record_response(payload);
        let (text, reasoning, tool_calls) = extract_responses_output(payload);
        if combined.is_empty() && !text.is_empty() {
            combined.push_str(&text);
            on_delta(text, String::new()).await?;
        }
        if reasoning_combined.is_empty() && !reasoning.is_empty() {
            reasoning_combined.push_str(&reasoning);
            on_delta(String::new(), reasoning).await?;
        }
        if !tool_calls.is_empty() {
            sync_responses_final_tool_calls(tool_calls_accumulator, payload);
            if let Some(preview_delta) = sync_visible_final_response_tool_delta(
                combined,
                reasoning_combined,
                final_response_preview,
                tool_calls_accumulator,
            ) {
                on_delta(preview_delta, String::new()).await?;
            } else if combined.is_empty() && reasoning_combined.is_empty() {
                on_delta(String::new(), String::new()).await?;
            }
        }
        if let Some(new_usage) = normalize_usage(payload.get("usage")) {
            *usage = Some(new_usage);
        }
        return Ok(true);
    }

    Ok(false)
}

fn sync_responses_final_tool_calls(calls: &mut Vec<StreamToolCall>, response: &Value) {
    if let Some(items) = response.get("output").and_then(Value::as_array) {
        for item in items {
            update_responses_tool_call_from_item(calls, item, StreamToolFieldMode::Final);
        }
    }
}

fn round_f32(value: f32) -> f64 {
    const DECIMALS: i32 = 6;
    let factor = 10_f64.powi(DECIMALS);
    ((value as f64) * factor).round() / factor
}

fn truncate_text(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut end = max;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut output = text[..end].to_string();
    output.push_str("...");
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    fn thinking_budget_config(provider: &str, api_mode: &str) -> LlmModelConfig {
        LlmModelConfig {
            enable: Some(true),
            provider: Some(provider.to_string()),
            api_mode: Some(api_mode.to_string()),
            model: Some("test-model".to_string()),
            max_output: Some(4_096),
            thinking_token_budget: Some(2_048),
            model_type: Some("llm".to_string()),
            ..Default::default()
        }
    }

    #[test]
    fn loopback_endpoints_retry_with_thinking_budget() {
        let mut config = thinking_budget_config("openai_compatible", "chat_completions");
        config.thinking_token_budget = None;
        config.reasoning_effort = Some("high".to_string());
        config.base_url = Some("http://127.0.0.1:18094/v1".to_string());
        let client = LlmClient::new(Client::new(), config);
        assert!(client.prefers_thinking_budget_retry());
        let retry = client.with_thinking_budget(2_048);
        assert_eq!(
            retry.build_request_payload(&[], false)["thinking_budget_tokens"],
            2_048
        );
        assert_eq!(retry.config.reasoning_effort.as_deref(), Some("high"));
    }

    #[test]
    fn hosted_providers_keep_effort_switch_for_budget_retry() {
        let mut config = thinking_budget_config("openai", "chat_completions");
        config.thinking_token_budget = None;
        config.base_url = Some("https://api.example.invalid/v1".to_string());
        assert!(!LlmClient::new(Client::new(), config).prefers_thinking_budget_retry());
    }

    #[test]
    fn loopback_url_detection_covers_local_forms() {
        for url in [
            "http://127.0.0.1:18094/v1",
            "http://localhost:8080/v1",
            "http://[::1]:9000/v1",
        ] {
            assert!(is_loopback_url(url), "{url}");
        }
        for url in [
            "https://api.example.invalid/v1",
            "http://192.168.1.9:18094/v1",
        ] {
            assert!(!is_loopback_url(url), "{url}");
        }
    }

    #[test]
    fn take_next_sse_event_handles_crlf_and_lf_delimiters() {
        let mut buffer = "data: {\"x\":1}\r\n\r\ndata: {\"y\":2}\n\n".to_string();
        let mut cursor = 0;
        let first = take_next_sse_event(&mut buffer, &mut cursor).expect("first event");
        assert_eq!(first, "data: {\"x\":1}");
        let second = take_next_sse_event(&mut buffer, &mut cursor).expect("second event");
        assert_eq!(second, "data: {\"y\":2}");
        assert!(take_next_sse_event(&mut buffer, &mut cursor).is_none());
    }

    #[test]
    fn prompt_cache_key_is_dropped_only_when_the_endpoint_rejects_it() {
        let mut config = thinking_budget_config("openai_compatible", "chat_completions");
        config.base_url = Some("https://gateway.example.invalid/v1".to_string());
        let client = LlmClient::new(Client::new(), config)
            .with_prompt_cache_key("wunder:thread".to_string());
        assert_eq!(
            client.build_request_payload(&[], false)["prompt_cache_key"],
            "wunder:thread"
        );
        assert!(client
            .without_prompt_cache_key()
            .build_request_payload(&[], false)
            .get("prompt_cache_key")
            .is_none());
        assert!(should_retry_without_prompt_cache_key(
            400,
            r#"{"error":{"message":"Unknown parameter: prompt_cache_key"}}"#
        ));
        assert!(!should_retry_without_prompt_cache_key(
            400,
            "invalid api key"
        ));
    }

    #[test]
    fn sse_cursor_compacts_consumed_prefix_without_losing_partial_event() {
        let mut buffer = format!(
            "data: {}\n\ndata: second\n\npartial",
            "x".repeat(SSE_BUFFER_COMPACT_BYTES)
        );
        let mut cursor = 0;
        let first = take_next_sse_event(&mut buffer, &mut cursor).unwrap();
        assert_eq!(first.len(), SSE_BUFFER_COMPACT_BYTES + 6);
        assert_eq!(cursor, 0);
        assert!(buffer.starts_with("data: second"));
        assert_eq!(
            take_next_sse_event(&mut buffer, &mut cursor).as_deref(),
            Some("data: second")
        );
        assert_eq!(&buffer[cursor..], "partial");
        assert!(take_next_sse_event(&mut buffer, &mut cursor).is_none());
    }
    #[test]
    fn build_anthropic_messages_converts_system_tools_and_tool_results() {
        let messages = vec![
            ChatMessage {
                role: "system".to_string(),
                content: Value::String("You are a test assistant.".to_string()),
                reasoning_content: None,
                anthropic_thinking_blocks: None,
                responses_reasoning: None,
                tool_calls: None,
                tool_call_id: None,
            },
            ChatMessage {
                role: "user".to_string(),
                content: Value::String("list files".to_string()),
                reasoning_content: None,
                anthropic_thinking_blocks: None,
                responses_reasoning: None,
                tool_calls: None,
                tool_call_id: None,
            },
            ChatMessage {
                role: "assistant".to_string(),
                content: Value::String(String::new()),
                reasoning_content: Some("step 1".into()),
                anthropic_thinking_blocks: Some(json!([
                    {"type": "thinking", "thinking": "step 1", "signature": "signed-abc"}
                ])),
                responses_reasoning: None,
                tool_calls: Some(json!([{
                    "id": "call_1",
                    "type": "function",
                    "function": {
                        "name": "list_files",
                        "arguments": "{\"path\":\".\"}"
                    }
                }])),
                tool_call_id: None,
            },
            ChatMessage {
                role: "tool".to_string(),
                content: Value::String("[\"src\",\"Cargo.toml\"]".to_string()),
                reasoning_content: None,
                anthropic_thinking_blocks: None,
                responses_reasoning: None,
                tool_calls: None,
                tool_call_id: Some("call_1".to_string()),
            },
        ];

        let (system, anthropic_messages) = build_anthropic_messages(&messages);
        assert_eq!(system, Some("You are a test assistant.".to_string()));
        assert_eq!(anthropic_messages[0]["role"], "user");
        assert_eq!(anthropic_messages[1]["role"], "assistant");
        assert_eq!(anthropic_messages[1]["content"][0]["type"], "thinking");
        assert_eq!(
            anthropic_messages[1]["content"][0]["signature"],
            "signed-abc"
        );
        assert_eq!(anthropic_messages[1]["content"][1]["type"], "tool_use");
        assert_eq!(anthropic_messages[1]["content"][1]["name"], "list_files");
        assert_eq!(anthropic_messages[2]["role"], "user");
        assert_eq!(anthropic_messages[2]["content"][0]["type"], "tool_result");
        assert_eq!(anthropic_messages[2]["content"][0]["tool_use_id"], "call_1");
    }

    #[test]
    fn parse_anthropic_body_extracts_text_reasoning_and_tool_calls() {
        let body = json!({
            "content": [
                { "type": "thinking", "thinking": "step 1" },
                { "type": "text", "text": "done" },
                { "type": "tool_use", "id": "toolu_1", "name": "read_file", "input": { "path": "README.md" } }
            ]
        });
        let (content, reasoning, tool_calls) = parse_anthropic_body(&body);
        assert_eq!(content, "done");
        assert_eq!(reasoning, "step 1");
        let tool_calls = tool_calls.expect("tool calls");
        assert_eq!(tool_calls[0]["function"]["name"], "read_file");
        assert_eq!(
            serde_json::from_str::<Value>(
                tool_calls[0]["function"]["arguments"]
                    .as_str()
                    .unwrap_or("")
            )
            .expect("tool arguments"),
            json!({ "path": "README.md" })
        );
    }

    #[test]
    fn normalize_api_key_token_accepts_prefixed_values() {
        assert_eq!(normalize_api_key_token("sk-test"), Some("sk-test"));
        assert_eq!(normalize_api_key_token("Bearer sk-test"), Some("sk-test"));
        assert_eq!(
            normalize_api_key_token("Authorization: Bearer sk-test"),
            Some("sk-test")
        );
        assert_eq!(normalize_api_key_token(""), None);
    }

    #[test]
    fn build_headers_avoids_duplicate_bearer_prefix() {
        let headers = build_headers("Bearer sk-test");
        let auth = headers
            .get(reqwest::header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok());
        assert_eq!(auth, Some("Bearer sk-test"));
    }

    #[test]
    fn anthropic_headers_include_x_api_key_and_normalized_authorization() {
        let config = LlmModelConfig {
            enable: Some(true),
            provider: Some("anthropic".to_string()),
            api_mode: None,
            base_url: Some("https://api.anthropic.com/v1".to_string()),
            api_key: Some("Bearer sk-test".to_string()),
            model: Some("claude-sonnet-4-5-20250929".to_string()),
            temperature: None,
            timeout_s: None,
            max_rounds: None,
            max_context: None,
            max_output: None,
            thinking_token_budget: None,
            support_vision: None,
            support_hearing: None,
            stream: Some(true),
            stream_include_usage: Some(true),
            history_compaction_ratio: None,
            tool_call_mode: Some("function_call".to_string()),
            reasoning_effort: None,
            model_type: Some("llm".to_string()),
            stop: None,
            mock_if_unconfigured: None,
            ..Default::default()
        };
        let headers = LlmClient::new(Client::new(), config).headers();
        let auth = headers
            .get(reqwest::header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok());
        let x_api_key = headers
            .get("x-api-key")
            .and_then(|value| value.to_str().ok());
        assert_eq!(auth, Some("Bearer sk-test"));
        assert_eq!(x_api_key, Some("sk-test"));
    }

    #[test]
    fn virtual_replay_is_configured_without_model_or_base_url() {
        let config = LlmModelConfig {
            provider: Some("virtual_replay".to_string()),
            model: None,
            base_url: None,
            api_key: None,
            ..Default::default()
        };

        assert!(is_llm_configured(&config));
    }

    #[test]
    fn normalize_root_url_trims_version_segment_only() {
        let root =
            normalize_root_url("https://open.bigmodel.cn/api/paas/v4/").expect("normalized root");
        assert_eq!(root, "https://open.bigmodel.cn/api/paas");
    }

    #[tokio::test]
    async fn embed_texts_retries_without_encoding_format_when_rejected() {
        use axum::routing::post;
        use axum::Router;
        use tokio::net::TcpListener;

        let app = Router::new().route(
            "/v1/embeddings",
            post(
                |axum::extract::Json(payload): axum::extract::Json<Value>| async move {
                    if payload.get("encoding_format").is_some() {
                        return (
                            axum::http::StatusCode::BAD_REQUEST,
                            axum::Json(json!({
                                "error": { "message": "unknown field encoding_format" }
                            })),
                        );
                    }
                    (
                        axum::http::StatusCode::OK,
                        axum::Json(json!({
                            "data": [{ "index": 0, "embedding": [0.1, 0.2, 0.3] }]
                        })),
                    )
                },
            ),
        );

        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind listener");
        let addr = listener.local_addr().expect("local addr");
        tokio::spawn(async move {
            axum::serve(listener, app).await.expect("serve test app");
        });

        let config = LlmModelConfig {
            enable: Some(true),
            provider: Some("openai_compatible".to_string()),
            api_mode: None,
            base_url: Some(format!("http://{addr}/v1")),
            api_key: Some("test-key".to_string()),
            model: Some("test-embed-model".to_string()),
            temperature: None,
            timeout_s: None,
            max_rounds: None,
            max_context: None,
            max_output: None,
            thinking_token_budget: None,
            support_vision: None,
            support_hearing: None,
            stream: Some(false),
            stream_include_usage: Some(false),
            history_compaction_ratio: None,
            tool_call_mode: Some("function_call".to_string()),
            reasoning_effort: None,
            model_type: Some("embedding".to_string()),
            stop: None,
            mock_if_unconfigured: None,
            ..Default::default()
        };
        let outputs = embed_texts(&config, &["hello".to_string()], 10)
            .await
            .expect("embed should succeed after retry");
        assert_eq!(outputs, vec![vec![0.1_f32, 0.2_f32, 0.3_f32]]);
    }

    #[tokio::test]
    async fn process_sse_event_block_parses_delta_without_done() {
        let mut combined = String::new();
        let mut reasoning = String::new();
        let mut usage: Option<TokenUsage> = None;
        let mut tool_calls = Vec::new();
        let mut on_delta = |_content: String, _reasoning: String| async { Ok(()) };

        let done = process_sse_event_block(
            "data: {\"choices\":[{\"delta\":{\"content\":\"hello\"}}]}",
            &mut combined,
            &mut reasoning,
            &mut usage,
            &mut tool_calls,
            &mut on_delta,
        )
        .await
        .expect("process sse block");

        assert!(!done);
        assert_eq!(combined, "hello");
        assert!(reasoning.is_empty());
        assert!(usage.is_none());
    }

    #[tokio::test]
    async fn process_sse_event_block_uses_message_content_fallback() {
        let mut combined = String::new();
        let mut reasoning = String::new();
        let mut usage: Option<TokenUsage> = None;
        let mut tool_calls = Vec::new();
        let mut on_delta = |_content: String, _reasoning: String| async { Ok(()) };

        let done = process_sse_event_block(
            "data: {\"choices\":[{\"message\":{\"content\":\"fallback\"}}]}",
            &mut combined,
            &mut reasoning,
            &mut usage,
            &mut tool_calls,
            &mut on_delta,
        )
        .await
        .expect("process sse block");

        assert!(!done);
        assert_eq!(combined, "fallback");
    }

    #[tokio::test]
    async fn process_sse_event_block_supports_multiline_json_data() {
        let mut combined = String::new();
        let mut reasoning = String::new();
        let mut usage: Option<TokenUsage> = None;
        let mut tool_calls = Vec::new();
        let mut on_delta = |_content: String, _reasoning: String| async { Ok(()) };

        let block = "event: message\n\
                     data: {\n\
                     data: \"choices\": [{\"delta\": {\"content\": \"ok\"}}]\n\
                     data: }";
        let done = process_sse_event_block(
            block,
            &mut combined,
            &mut reasoning,
            &mut usage,
            &mut tool_calls,
            &mut on_delta,
        )
        .await
        .expect("process sse block");

        assert!(!done);
        assert_eq!(combined, "ok");
    }

    #[tokio::test]
    async fn process_sse_event_block_supports_line_delimited_json_without_event_separator() {
        let mut combined = String::new();
        let mut reasoning = String::new();
        let mut usage: Option<TokenUsage> = None;
        let mut tool_calls = Vec::new();
        let mut on_delta = |_content: String, _reasoning: String| async { Ok(()) };

        let block = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"A\"}}]}\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"B\"}}]}"
        );
        let done = process_sse_event_block(
            block,
            &mut combined,
            &mut reasoning,
            &mut usage,
            &mut tool_calls,
            &mut on_delta,
        )
        .await
        .expect("process line-delimited block");

        assert!(!done);
        assert_eq!(combined, "AB");
    }

    #[tokio::test]
    async fn process_sse_event_block_supports_anthropic_message_payload() {
        let mut combined = String::new();
        let mut reasoning = String::new();
        let mut usage: Option<TokenUsage> = None;
        let mut tool_calls = Vec::new();
        let mut on_delta = |_content: String, _reasoning: String| async { Ok(()) };

        let done = process_sse_event_block(
            "data: {\"type\":\"message\",\"content\":[{\"type\":\"text\",\"text\":\"anthropic-ok\"}]}",
            &mut combined,
            &mut reasoning,
            &mut usage,
            &mut tool_calls,
            &mut on_delta,
        )
        .await
        .expect("process anthropic message block");

        assert!(done);
        assert_eq!(combined, "anthropic-ok");
        assert!(reasoning.is_empty());
    }

    #[tokio::test]
    async fn anthropic_stream_preserves_signed_and_redacted_thinking_blocks() {
        let mut combined = String::new();
        let mut reasoning = String::new();
        let mut usage: Option<TokenUsage> = None;
        let mut tool_calls = Vec::new();
        let mut preview = StreamOutputState::default();
        let mut on_delta = |_content: String, _reasoning: String| async { Ok(()) };
        for event in [
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"step \"}}",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"one\"}}",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"signature_delta\",\"signature\":\"signed-abc\"}}",
            "data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"redacted_thinking\",\"data\":\"encrypted-data\"}}",
        ] {
            process_sse_event_block_with_preview(
                event,
                &mut combined,
                &mut reasoning,
                &mut usage,
                &mut tool_calls,
                &mut preview,
                &mut on_delta,
            )
            .await
            .expect("process thinking stream");
        }

        assert_eq!(reasoning, "step one");
        assert_eq!(
            preview.anthropic_thinking_blocks(),
            Some(json!([
                {"type": "thinking", "thinking": "step one", "signature": "signed-abc"},
                {"type": "redacted_thinking", "data": "encrypted-data"}
            ]))
        );
    }

    #[tokio::test]
    async fn process_sse_event_block_reads_tool_calls_from_message_payload() {
        let mut combined = String::new();
        let mut reasoning = String::new();
        let mut usage: Option<TokenUsage> = None;
        let mut tool_calls = Vec::new();
        let mut on_delta = |_content: String, _reasoning: String| async { Ok(()) };

        let done = process_sse_event_block(
            "data: {\"choices\":[{\"delta\":{},\"message\":{\"tool_calls\":[{\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"notes.txt\\\"}\"}}]}}]}",
            &mut combined,
            &mut reasoning,
            &mut usage,
            &mut tool_calls,
            &mut on_delta,
        )
        .await
        .expect("process tool-call message block");

        assert!(!done);
        let finalized = finalize_stream_tool_calls(&tool_calls).expect("tool calls should exist");
        assert_eq!(finalized[0]["function"]["name"], "read_file");
        assert_eq!(
            finalized[0]["function"]["arguments"],
            "{\"path\":\"notes.txt\"}"
        );
    }

    #[tokio::test]
    async fn process_sse_event_block_merges_openai_delta_and_message_snapshot_without_duplication()
    {
        let mut combined = String::new();
        let mut reasoning = String::new();
        let mut usage: Option<TokenUsage> = None;
        let mut tool_calls = Vec::new();
        let mut on_delta = |_content: String, _reasoning: String| async { Ok(()) };

        let done = process_sse_event_block(
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"read_\",\"arguments\":\"{\\\"path\\\":\\\"\"}}]}}]}",
            &mut combined,
            &mut reasoning,
            &mut usage,
            &mut tool_calls,
            &mut on_delta,
        )
        .await
        .expect("process first delta");
        assert!(!done);

        let done = process_sse_event_block(
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"file\",\"arguments\":\"notes.txt\\\"}\"}}]},\"message\":{\"tool_calls\":[{\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"notes.txt\\\"}\"}}]}}]}",
            &mut combined,
            &mut reasoning,
            &mut usage,
            &mut tool_calls,
            &mut on_delta,
        )
        .await
        .expect("process delta plus snapshot");
        assert!(!done);

        let finalized = finalize_stream_tool_calls(&tool_calls).expect("tool calls should exist");
        assert_eq!(finalized.as_array().map(Vec::len), Some(1));
        assert_eq!(finalized[0]["id"], "call_1");
        assert_eq!(finalized[0]["function"]["name"], "read_file");
        assert_eq!(
            finalized[0]["function"]["arguments"],
            "{\"path\":\"notes.txt\"}"
        );
    }

    #[tokio::test]
    async fn process_sse_event_block_collects_custom_tool_call_input_deltas() {
        let mut combined = String::new();
        let mut reasoning = String::new();
        let mut usage: Option<TokenUsage> = None;
        let mut tool_calls = Vec::new();
        let mut on_delta = |_content: String, _reasoning: String| async { Ok(()) };

        // custom 工具（freeform）的输入不走 function_call_arguments，而是
        // item.added + custom_tool_call_input.delta + output_item.done 三段。
        let done = process_sse_event_block(
            "data: {\"type\":\"response.output_item.added\",\"item\":{\"type\":\"custom_tool_call\",\"id\":\"ctc_1\",\"call_id\":\"call_1\",\"name\":\"apply_patch\",\"input\":\"\"}}",
            &mut combined,
            &mut reasoning,
            &mut usage,
            &mut tool_calls,
            &mut on_delta,
        )
        .await
        .expect("process custom item added");
        assert!(!done);

        let done = process_sse_event_block(
            "data: {\"type\":\"response.custom_tool_call_input.delta\",\"item_id\":\"ctc_1\",\"call_id\":\"call_1\",\"delta\":\"*** Begin Patch\\n*** Add File: notes.txt\\n+hello\\n\"}",
            &mut combined,
            &mut reasoning,
            &mut usage,
            &mut tool_calls,
            &mut on_delta,
        )
        .await
        .expect("process custom input delta");
        assert!(!done);

        let done = process_sse_event_block(
            "data: {\"type\":\"response.custom_tool_call_input.delta\",\"item_id\":\"ctc_1\",\"call_id\":\"call_1\",\"delta\":\"*** End Patch\"}",
            &mut combined,
            &mut reasoning,
            &mut usage,
            &mut tool_calls,
            &mut on_delta,
        )
        .await
        .expect("process custom input trailer");
        assert!(!done);

        let finalized = finalize_stream_tool_calls(&tool_calls).expect("tool calls should exist");
        assert_eq!(finalized.as_array().map(Vec::len), Some(1));
        assert_eq!(finalized[0]["id"], "call_1");
        assert_eq!(finalized[0]["function"]["name"], "apply_patch");
        assert_eq!(
            finalized[0]["function"]["arguments"],
            "{\"input\":\"*** Begin Patch\\n*** Add File: notes.txt\\n+hello\\n*** End Patch\"}"
        );
    }

    #[tokio::test]
    async fn process_sse_event_block_ignores_empty_tool_calls_array() {
        let mut combined = String::new();
        let mut reasoning = String::new();
        let mut usage: Option<TokenUsage> = None;
        let mut tool_calls = Vec::new();
        let mut on_delta = |_content: String, _reasoning: String| async { Ok(()) };

        let done = process_sse_event_block(
            "data: {\"choices\":[{\"delta\":{},\"message\":{\"tool_calls\":[]},\"finish_reason\":\"tool_calls\"}]}",
            &mut combined,
            &mut reasoning,
            &mut usage,
            &mut tool_calls,
            &mut on_delta,
        )
        .await
        .expect("process empty tool-calls block");

        assert!(!done);
        assert!(combined.is_empty());
        assert!(reasoning.is_empty());
        assert!(finalize_stream_tool_calls(&tool_calls).is_none());
    }

    #[tokio::test]
    async fn process_sse_event_block_ignores_assistant_name_metadata_in_delta() {
        let mut combined = String::new();
        let mut reasoning = String::new();
        let mut usage: Option<TokenUsage> = None;
        let mut tool_calls = Vec::new();
        let mut on_delta = |_content: String, _reasoning: String| async { Ok(()) };

        let done = process_sse_event_block(
            "data: {\"choices\":[{\"delta\":{\"content\":\"hello\",\"role\":\"assistant\",\"name\":\"MiniMax AI\",\"audio_content\":\"\"}}]}",
            &mut combined,
            &mut reasoning,
            &mut usage,
            &mut tool_calls,
            &mut on_delta,
        )
        .await
        .expect("process minimax-style delta");

        assert!(!done);
        assert_eq!(combined, "hello");
        assert!(reasoning.is_empty());
        assert!(usage.is_none());
        assert!(finalize_stream_tool_calls(&tool_calls).is_none());
    }

    #[test]
    fn update_stream_tool_calls_merges_delta_then_snapshot_without_duplication() {
        let mut acc = Vec::new();
        update_stream_tool_calls_delta(
            &mut acc,
            &json!({
                "tool_calls": [{
                    "index": 0,
                    "function": {
                        "name": "read_",
                        "arguments": "{\"path\":\""
                    }
                }]
            }),
        );
        update_stream_tool_calls_delta(
            &mut acc,
            &json!({
                "tool_calls": [{
                    "index": 0,
                    "function": {
                        "name": "file",
                        "arguments": "demo.txt\"}"
                    }
                }]
            }),
        );
        update_stream_tool_calls_snapshot(
            &mut acc,
            &json!({
                "tool_calls": [{
                    "index": 0,
                    "function": {
                        "name": "read_file",
                        "arguments": "{\"path\":\"demo.txt\"}"
                    }
                }]
            }),
        );

        assert_eq!(acc.len(), 1);
        assert_eq!(
            resolve_stream_tool_call_name(&acc[0]).as_deref(),
            Some("read_file")
        );
        assert_eq!(
            resolve_stream_tool_call_arguments(&acc[0]),
            "{\"path\":\"demo.txt\"}"
        );
    }

    #[test]
    fn extract_tool_calls_ignores_empty_array_payload() {
        let payload = json!({
            "tool_calls": []
        });
        assert!(extract_tool_calls(&payload).is_none());
    }

    #[test]
    fn is_false_tool_stop_reason_matches_known_variants() {
        assert!(is_false_tool_stop_reason(Some(&json!("tool_calls"))));
        assert!(is_false_tool_stop_reason(Some(&json!("toolUse"))));
        assert!(is_false_tool_stop_reason(Some(&json!("tool_use"))));
        assert!(!is_false_tool_stop_reason(Some(&json!("stop"))));
    }

    #[test]
    fn merge_stream_delta_field_preserves_whitespace_between_fragments() {
        let mut merged = String::new();
        merge_stream_delta_field(&mut merged, "import ");
        merge_stream_delta_field(&mut merged, "json\nfrom datetime import ");
        merge_stream_delta_field(&mut merged, "datetime, timedelta");

        assert_eq!(
            merged,
            "import json\nfrom datetime import datetime, timedelta"
        );
    }

    #[test]
    fn merge_stream_delta_field_keeps_brace_only_fragments() {
        // 参数正文永远以左花括号开头，所以“单独一个左花括号”的分片恰好是
        // 累积文本的前缀。前缀去重若把它当成过期快照丢掉，落盘就会静默少一个。
        let brace = char::from(123).to_string();
        let mut merged = String::new();
        let fragments = [
            brace.clone(),
            "\"content\": \"a ".to_string(),
            brace.clone(),
            ":.1f}".to_string(),
            brace.clone(),
            "}".to_string(),
        ];
        for fragment in &fragments {
            merge_stream_delta_field(&mut merged, fragment);
        }

        let mut expected = String::new();
        for fragment in &fragments {
            expected.push_str(fragment);
        }
        assert_eq!(merged, expected, "分片被当成重复快照丢弃了");
    }

    #[test]
    fn merge_stream_delta_field_preserves_whitespace_only_fragment() {
        let mut merged = String::new();
        for fragment in ["which", " ", "python3"] {
            merge_stream_delta_field(&mut merged, fragment);
        }

        assert_eq!(merged, "which python3");
    }

    #[test]
    fn update_stream_tool_calls_keeps_a_lone_brace_delta() {
        // 真实故障形态：提供方把单独一个左花括号作为一个 delta 分片发来。
        // 参数正文本身就以左花括号开头，前缀去重会把它当重复丢掉。
        let brace = char::from(123).to_string();
        let mut head = String::from(brace.as_str());
        head.push_str("\"content\": \"a ");
        let tail = String::from(":.1f}\"}");

        let mut expected = String::new();
        expected.push_str(&head);
        expected.push_str(&brace);
        expected.push_str(&tail);

        let mut acc = Vec::new();
        for fragment in [head.as_str(), brace.as_str(), tail.as_str()] {
            update_stream_tool_calls_delta(
                &mut acc,
                &json!({
                    "tool_calls": [{
                        "index": 0,
                        "function": {
                            "name": "write_file",
                            "arguments": fragment
                        }
                    }]
                }),
            );
        }

        let finalized = finalize_stream_tool_calls(&acc).expect("tool calls should exist");
        assert_eq!(
            finalized[0]["function"]["arguments"], expected,
            "流式分片里的左花括号被吞掉了"
        );
    }

    fn update_stream_tool_calls_preserves_whitespace_in_arguments() {
        let mut acc = Vec::new();
        update_stream_tool_calls_delta(
            &mut acc,
            &json!({
                "tool_calls": [{
                    "index": 0,
                    "function": {
                        "name": "execute_command",
                        "arguments": "{\"content\":\"import "
                    }
                }]
            }),
        );
        update_stream_tool_calls_delta(
            &mut acc,
            &json!({
                "tool_calls": [{
                    "index": 0,
                    "function": {
                        "arguments": "json\\nfrom datetime import "
                    }
                }]
            }),
        );
        update_stream_tool_calls_delta(
            &mut acc,
            &json!({
                "tool_calls": [{
                    "index": 0,
                    "function": {
                        "arguments": "datetime, timedelta\"}"
                    }
                }]
            }),
        );

        let finalized = finalize_stream_tool_calls(&acc).expect("tool calls should exist");
        assert_eq!(finalized[0]["function"]["name"], "execute_command");
        assert_eq!(
            finalized[0]["function"]["arguments"],
            "{\"content\":\"import json\\nfrom datetime import datetime, timedelta\"}"
        );
    }

    #[test]
    fn update_stream_tool_calls_preserves_incremental_fragments() {
        let mut acc = Vec::new();
        for (index, fragment) in [
            "{",
            "\"content\":\"",
            "for",
            " i",
            " in",
            " range",
            "(12):",
            "\\n  ",
            "  print",
            "(i)",
            "\"",
            ",\"filename\":\"script.py\"",
            "}",
        ]
        .into_iter()
        .enumerate()
        {
            let mut function = json!({ "arguments": fragment });
            if index == 0 {
                function["name"] = json!("sample_tool");
            }
            update_stream_tool_calls_delta(
                &mut acc,
                &json!({
                    "tool_calls": [{
                        "index": 0,
                        "function": function,
                    }]
                }),
            );
        }

        let finalized = finalize_stream_tool_calls(&acc).expect("tool calls should exist");
        assert_eq!(finalized[0]["function"]["name"], "sample_tool");
        assert_eq!(
            finalized[0]["function"]["arguments"],
            "{\"content\":\"for i in range(12):\\n    print(i)\",\"filename\":\"script.py\"}"
        );
    }

    #[test]
    fn update_stream_tool_calls_preserves_whitespace_only_argument_fragments() {
        let mut acc = Vec::new();
        update_stream_tool_calls_delta(
            &mut acc,
            &json!({
                "tool_calls": [{
                    "index": 0,
                    "function": {
                        "name": "execute_command",
                        "arguments": "{\"content\":\"which"
                    }
                }]
            }),
        );
        update_stream_tool_calls_delta(
            &mut acc,
            &json!({
                "tool_calls": [{
                    "index": 0,
                    "function": {
                        "arguments": " "
                    }
                }]
            }),
        );
        update_stream_tool_calls_delta(
            &mut acc,
            &json!({
                "tool_calls": [{
                    "index": 0,
                    "function": {
                        "arguments": "python3\"}"
                    }
                }]
            }),
        );

        let finalized = finalize_stream_tool_calls(&acc).expect("tool calls should exist");
        assert_eq!(finalized[0]["function"]["name"], "execute_command");
        assert_eq!(
            finalized[0]["function"]["arguments"],
            "{\"content\":\"which python3\"}"
        );
    }

    #[test]
    fn update_stream_tool_calls_ignores_assistant_name_metadata() {
        let mut acc = Vec::new();
        update_stream_tool_calls_delta(
            &mut acc,
            &json!({
                "content": "<think>...</think>",
                "role": "assistant",
                "name": "MiniMax AI",
                "audio_content": ""
            }),
        );
        assert!(finalize_stream_tool_calls(&acc).is_none());
    }

    #[test]
    fn update_responses_tool_call_from_item_keeps_latest_custom_tool_snapshot() {
        let mut acc = Vec::new();
        update_responses_tool_call_from_item(
            &mut acc,
            &json!({
                "type": "custom_tool_call",
                "id": "item_patch",
                "call_id": "call_patch",
                "name": "apply_patch",
                "input": ""
            }),
            StreamToolFieldMode::Snapshot,
        );
        update_responses_tool_call_from_item(
            &mut acc,
            &json!({
                "type": "custom_tool_call",
                "id": "item_patch",
                "call_id": "call_patch",
                "name": "apply_patch",
                "input": "*** Begin Patch\n*** Add File: hello.txt\n+hello world\n*** End Patch"
            }),
            StreamToolFieldMode::Final,
        );

        assert_eq!(acc.len(), 1);
        assert_eq!(
            resolve_stream_tool_call_name(&acc[0]).as_deref(),
            Some("apply_patch")
        );
        assert_eq!(
            resolve_stream_tool_call_arguments(&acc[0]),
            "*** Begin Patch\n*** Add File: hello.txt\n+hello world\n*** End Patch"
        );
    }

    #[test]
    fn resolve_stream_tool_call_arguments_merges_snapshot_with_delta_data() {
        let call = StreamToolCall {
            arguments_delta: "{\"content\":\"hello\"}".to_string(),
            arguments_snapshot: Some("{\"raw\":\"tail\",\"path\":\"draw_heart.py\"}".to_string()),
            ..Default::default()
        };
        assert_eq!(
            serde_json::from_str::<Value>(&resolve_stream_tool_call_arguments(&call))
                .expect("valid json"),
            json!({
                "content": "hello",
                "raw": "tail",
                "path": "draw_heart.py"
            })
        );
    }

    #[test]
    fn resolve_stream_tool_call_arguments_prefers_snapshot_for_complete_object() {
        let call = StreamToolCall {
            arguments_delta: "{}".to_string(),
            arguments_snapshot: Some(
                "{\"filename\":\"draw_heart.py\",\"content\":\"print('ok')\"}".to_string(),
            ),
            ..Default::default()
        };
        assert_eq!(
            serde_json::from_str::<Value>(&resolve_stream_tool_call_arguments(&call))
                .expect("valid json"),
            json!({
                "filename": "draw_heart.py",
                "content": "print('ok')"
            })
        );
    }

    #[test]
    fn merge_stream_tool_call_item_replaces_empty_json_seed_from_anthropic_tool_use() {
        let mut acc = Vec::new();
        merge_stream_tool_call_item(
            &mut acc,
            &json!({
                "index": 0,
                "id": "call_1",
                "function": {
                    "name": "execute_command",
                    "arguments": "{}"
                }
            }),
            StreamToolFieldMode::Snapshot,
        );
        merge_stream_tool_call_item(
            &mut acc,
            &json!({
                "index": 0,
                "function": {
                    "arguments": "{\"filename\":\"draw_heart.py\",\"content\":\"print('ok')\"}"
                }
            }),
            StreamToolFieldMode::Snapshot,
        );

        assert_eq!(acc.len(), 1);
        assert_eq!(
            resolve_stream_tool_call_name(&acc[0]).as_deref(),
            Some("execute_command")
        );
        assert_eq!(
            resolve_stream_tool_call_arguments(&acc[0]),
            "{\"filename\":\"draw_heart.py\",\"content\":\"print('ok')\"}"
        );
    }

    #[test]
    fn merge_stream_tool_call_item_replaces_empty_json_seed_and_merges_incremental_fragments() {
        let mut acc = Vec::new();
        merge_stream_tool_call_item(
            &mut acc,
            &json!({
                "index": 0,
                "id": "call_1",
                "function": {
                    "name": "execute_command",
                    "arguments": "{}"
                }
            }),
            StreamToolFieldMode::Snapshot,
        );
        for fragment in [
            "{",
            "\"filename\": ",
            "\"demo",
            ".py",
            "\"",
            ", ",
            "\"content\": ",
            "\"print",
            "(",
            "1",
            ")",
            "\"",
            "}",
        ] {
            merge_stream_tool_call_item(
                &mut acc,
                &json!({
                    "index": 0,
                    "function": {
                        "arguments": fragment
                    }
                }),
                StreamToolFieldMode::Delta,
            );
        }

        assert_eq!(acc.len(), 1);
        assert_eq!(
            resolve_stream_tool_call_name(&acc[0]).as_deref(),
            Some("execute_command")
        );
        assert_eq!(
            resolve_stream_tool_call_arguments(&acc[0]),
            "{\"filename\": \"demo.py\", \"content\": \"print(1)\"}"
        );
    }

    #[tokio::test]
    async fn process_anthropic_stream_tool_use_appends_empty_input_seed() {
        let mut combined = String::new();
        let mut reasoning = String::new();
        let mut usage: Option<TokenUsage> = None;
        let mut tool_calls = Vec::new();
        let mut on_delta = |_content: String, _reasoning: String| async { Ok(()) };

        let done = process_sse_event_block(
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"call_1\",\"name\":\"execute_command\",\"input\":{}}}",
            &mut combined,
            &mut reasoning,
            &mut usage,
            &mut tool_calls,
            &mut on_delta,
        )
        .await
        .expect("process anthropic tool_use start");
        assert!(!done);

        let done = process_sse_event_block(
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"filename\\\":\\\"draw_heart.py\\\",\\\"content\\\":\\\"print('ok')\\\"}\"}}",
            &mut combined,
            &mut reasoning,
            &mut usage,
            &mut tool_calls,
            &mut on_delta,
        )
        .await
        .expect("process anthropic input json delta");
        assert!(!done);

        assert_eq!(tool_calls.len(), 1);
        assert_eq!(
            tool_calls[0].name_snapshot.as_deref(),
            Some("execute_command")
        );
        assert_eq!(
            tool_calls[0].arguments_snapshot.as_deref(),
            Some("{}{\"filename\":\"draw_heart.py\",\"content\":\"print('ok')\"}")
        );
    }

    #[test]
    fn extract_tool_calls_repairs_multiline_arguments_json() {
        let message = json!({
            "tool_calls": [{
                "id": "call_1",
                "type": "function",
                "function": {
                    "name": "execute_command",
                    "arguments": "{\"content\": \"python3 -c \\\"\nprint('Map saved')\n\\\", \"workdir\": \".\"}"
                }
            }]
        });

        let tool_calls = extract_tool_calls(&message).expect("tool calls");
        assert_eq!(
            tool_calls,
            json!([{
                "id": "call_1",
                "type": "function",
                "function": {
                    "name": "execute_command",
                    "arguments": "{\"content\":\"python3 -c \\\"\\nprint('Map saved')\\n\\\"\",\"workdir\":\".\"}"
                }
            }])
        );
    }

    #[tokio::test]
    async fn process_sse_event_block_accepts_raw_json_without_data_prefix() {
        let mut combined = String::new();
        let mut reasoning = String::new();
        let mut usage: Option<TokenUsage> = None;
        let mut tool_calls = Vec::new();
        let mut on_delta = |_content: String, _reasoning: String| async { Ok(()) };

        let done = process_sse_event_block(
            r#"{"choices":[{"message":{"content":"raw-json"}}]}"#,
            &mut combined,
            &mut reasoning,
            &mut usage,
            &mut tool_calls,
            &mut on_delta,
        )
        .await
        .expect("process raw json block");

        assert!(!done);
        assert_eq!(combined, "raw-json");
        assert!(reasoning.is_empty());
    }

    #[tokio::test]
    async fn process_sse_event_block_marks_openai_tool_stream_as_activity() {
        let mut combined = String::new();
        let mut reasoning = String::new();
        let mut usage: Option<TokenUsage> = None;
        let mut tool_calls = Vec::new();
        let callbacks = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(String, String)>::new()));
        let callbacks_for_closure = std::sync::Arc::clone(&callbacks);
        let mut on_delta = move |content: String, reasoning: String| {
            let callbacks = std::sync::Arc::clone(&callbacks_for_closure);
            async move {
                callbacks
                    .lock()
                    .expect("lock callbacks")
                    .push((content, reasoning));
                Ok(())
            }
        };

        let done = process_sse_event_block(
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"execute_command\",\"arguments\":\"{\\\"command\\\":\\\"echo hi\\\"}\"}}]}}]}",
            &mut combined,
            &mut reasoning,
            &mut usage,
            &mut tool_calls,
            &mut on_delta,
        )
        .await
        .expect("process tool-call stream block");

        assert!(!done);
        assert!(combined.is_empty());
        assert!(reasoning.is_empty());
        assert_eq!(
            callbacks.lock().expect("lock callbacks").as_slice(),
            &[(String::new(), String::new())]
        );
        let finalized = finalize_stream_tool_calls(&tool_calls).expect("tool calls should exist");
        assert_eq!(finalized[0]["function"]["name"], "execute_command");
    }

    #[tokio::test]
    async fn process_sse_event_block_streams_final_response_tool_arguments_as_visible_delta() {
        let mut combined = String::new();
        let mut reasoning = String::new();
        let mut usage: Option<TokenUsage> = None;
        let mut tool_calls = Vec::new();
        let mut final_response_preview = StreamOutputState::default();
        let callbacks = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(String, String)>::new()));
        let callbacks_for_closure = std::sync::Arc::clone(&callbacks);
        let mut on_delta = move |content: String, reasoning: String| {
            let callbacks = std::sync::Arc::clone(&callbacks_for_closure);
            async move {
                callbacks
                    .lock()
                    .expect("lock callbacks")
                    .push((content, reasoning));
                Ok(())
            }
        };

        let done = process_sse_event_block_with_preview(
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_final","type":"function","function":{"name":"final_response","arguments":"{\"content\":\"Hel"}}]}}]}"#,
            &mut combined,
            &mut reasoning,
            &mut usage,
            &mut tool_calls,
            &mut final_response_preview,
            &mut on_delta,
        )
        .await
        .expect("process first final response argument delta");
        assert!(!done);

        let done = process_sse_event_block_with_preview(
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_final","type":"function","function":{"arguments":"lo\"}"}}]}}]}"#,
            &mut combined,
            &mut reasoning,
            &mut usage,
            &mut tool_calls,
            &mut final_response_preview,
            &mut on_delta,
        )
        .await
        .expect("process second final response argument delta");
        assert!(!done);

        assert!(combined.is_empty());
        assert!(reasoning.is_empty());
        assert_eq!(
            callbacks.lock().expect("lock callbacks").as_slice(),
            &[
                ("Hel".to_string(), String::new()),
                ("lo".to_string(), String::new())
            ]
        );
        let finalized = finalize_stream_tool_calls(&tool_calls).expect("tool calls should exist");
        assert_eq!(finalized[0]["function"]["name"], "final_response");
        assert_eq!(
            serde_json::from_str::<Value>(
                finalized[0]["function"]["arguments"].as_str().unwrap_or("")
            )
            .expect("final response args"),
            json!({ "content": "Hello" })
        );
    }

    #[tokio::test]
    async fn process_sse_event_block_prefers_cumulative_final_response_arguments() {
        let mut combined = String::new();
        let mut reasoning = String::new();
        let mut usage: Option<TokenUsage> = None;
        let mut tool_calls = Vec::new();
        let mut final_response_preview = StreamOutputState::default();
        let callbacks = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(String, String)>::new()));
        let callbacks_for_closure = std::sync::Arc::clone(&callbacks);
        let mut on_delta = move |content: String, reasoning: String| {
            let callbacks = std::sync::Arc::clone(&callbacks_for_closure);
            async move {
                callbacks
                    .lock()
                    .expect("lock callbacks")
                    .push((content, reasoning));
                Ok(())
            }
        };

        process_sse_event_block_with_preview(
            r#"data: {"choices":[{"message":{"tool_calls":[{"index":0,"id":"call_final","type":"function","function":{"name":"final_response","arguments":"{\"content\":\"Hel\"}"}}]}}]}"#,
            &mut combined,
            &mut reasoning,
            &mut usage,
            &mut tool_calls,
            &mut final_response_preview,
            &mut on_delta,
        )
        .await
        .expect("process initial final response snapshot");

        process_sse_event_block_with_preview(
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_final","type":"function","function":{"arguments":"lo\"}"}}]}}]}"#,
            &mut combined,
            &mut reasoning,
            &mut usage,
            &mut tool_calls,
            &mut final_response_preview,
            &mut on_delta,
        )
        .await
        .expect("process cumulative final response delta");

        assert!(combined.is_empty());
        assert_eq!(
            callbacks.lock().expect("lock callbacks").as_slice(),
            &[
                ("Hel".to_string(), String::new()),
                ("lo".to_string(), String::new())
            ]
        );
    }

    #[tokio::test]
    async fn process_sse_event_block_streams_responses_final_response_arguments() {
        let mut combined = String::new();
        let mut reasoning = String::new();
        let mut usage: Option<TokenUsage> = None;
        let mut tool_calls = Vec::new();
        let mut final_response_preview = StreamOutputState::default();
        let callbacks = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(String, String)>::new()));
        let callbacks_for_closure = std::sync::Arc::clone(&callbacks);
        let mut on_delta = move |content: String, reasoning: String| {
            let callbacks = std::sync::Arc::clone(&callbacks_for_closure);
            async move {
                callbacks
                    .lock()
                    .expect("lock callbacks")
                    .push((content, reasoning));
                Ok(())
            }
        };

        process_sse_event_block_with_preview(
            r#"data: {"type":"response.output_item.added","item":{"type":"function_call","id":"item_final","call_id":"call_final","name":"final_response","arguments":"{}"}}"#,
            &mut combined,
            &mut reasoning,
            &mut usage,
            &mut tool_calls,
            &mut final_response_preview,
            &mut on_delta,
        )
        .await
        .expect("process responses final tool start");

        process_sse_event_block_with_preview(
            r#"data: {"type":"response.function_call_arguments.delta","item_id":"item_final","call_id":"call_final","delta":"{\"answer\":\"H"}"#,
            &mut combined,
            &mut reasoning,
            &mut usage,
            &mut tool_calls,
            &mut final_response_preview,
            &mut on_delta,
        )
        .await
        .expect("process first responses final argument delta");

        process_sse_event_block_with_preview(
            r#"data: {"type":"response.function_call_arguments.delta","item_id":"item_final","call_id":"call_final","delta":"i\"}"}"#,
            &mut combined,
            &mut reasoning,
            &mut usage,
            &mut tool_calls,
            &mut final_response_preview,
            &mut on_delta,
        )
        .await
        .expect("process second responses final argument delta");

        assert!(combined.is_empty());
        assert_eq!(
            callbacks.lock().expect("lock callbacks").as_slice(),
            &[
                (String::new(), String::new()),
                ("H".to_string(), String::new()),
                ("i".to_string(), String::new())
            ]
        );
        let finalized = finalize_stream_tool_calls(&tool_calls).expect("tool calls should exist");
        assert_eq!(finalized[0]["function"]["name"], "final_response");
        assert_eq!(
            serde_json::from_str::<Value>(
                finalized[0]["function"]["arguments"].as_str().unwrap_or("")
            )
            .expect("final response args"),
            json!({ "answer": "Hi" })
        );
    }

    #[tokio::test]
    async fn process_sse_event_block_streams_anthropic_final_response_input_json() {
        let mut combined = String::new();
        let mut reasoning = String::new();
        let mut usage: Option<TokenUsage> = None;
        let mut tool_calls = Vec::new();
        let mut final_response_preview = StreamOutputState::default();
        let callbacks = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(String, String)>::new()));
        let callbacks_for_closure = std::sync::Arc::clone(&callbacks);
        let mut on_delta = move |content: String, reasoning: String| {
            let callbacks = std::sync::Arc::clone(&callbacks_for_closure);
            async move {
                callbacks
                    .lock()
                    .expect("lock callbacks")
                    .push((content, reasoning));
                Ok(())
            }
        };

        process_sse_event_block_with_preview(
            r#"data: {"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"call_final","name":"final_response","input":{}}}"#,
            &mut combined,
            &mut reasoning,
            &mut usage,
            &mut tool_calls,
            &mut final_response_preview,
            &mut on_delta,
        )
        .await
        .expect("process anthropic final tool start");

        process_sse_event_block_with_preview(
            r#"data: {"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"message\":\"Hel"}}"#,
            &mut combined,
            &mut reasoning,
            &mut usage,
            &mut tool_calls,
            &mut final_response_preview,
            &mut on_delta,
        )
        .await
        .expect("process first anthropic final input delta");

        process_sse_event_block_with_preview(
            r#"data: {"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"lo\"}"}}"#,
            &mut combined,
            &mut reasoning,
            &mut usage,
            &mut tool_calls,
            &mut final_response_preview,
            &mut on_delta,
        )
        .await
        .expect("process second anthropic final input delta");

        assert!(combined.is_empty());
        assert_eq!(
            callbacks.lock().expect("lock callbacks").as_slice(),
            &[
                (String::new(), String::new()),
                ("Hel".to_string(), String::new()),
                ("lo".to_string(), String::new())
            ]
        );
    }

    #[tokio::test]
    async fn process_sse_event_block_marks_responses_tool_stream_as_activity() {
        let mut combined = String::new();
        let mut reasoning = String::new();
        let mut usage: Option<TokenUsage> = None;
        let mut tool_calls = Vec::new();
        let callbacks = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(String, String)>::new()));
        let callbacks_for_closure = std::sync::Arc::clone(&callbacks);
        let mut on_delta = move |content: String, reasoning: String| {
            let callbacks = std::sync::Arc::clone(&callbacks_for_closure);
            async move {
                callbacks
                    .lock()
                    .expect("lock callbacks")
                    .push((content, reasoning));
                Ok(())
            }
        };

        let done = process_sse_event_block(
            "data: {\"type\":\"response.output_item.added\",\"item\":{\"type\":\"function_call\",\"id\":\"item_1\",\"call_id\":\"call_1\",\"name\":\"execute_command\",\"arguments\":\"{\\\"command\\\":\\\"echo hi\\\"}\"}}",
            &mut combined,
            &mut reasoning,
            &mut usage,
            &mut tool_calls,
            &mut on_delta,
        )
        .await
        .expect("process responses tool stream block");

        assert!(!done);
        assert!(combined.is_empty());
        assert!(reasoning.is_empty());
        assert_eq!(
            callbacks.lock().expect("lock callbacks").as_slice(),
            &[(String::new(), String::new())]
        );
        let finalized = finalize_stream_tool_calls(&tool_calls).expect("tool calls should exist");
        assert_eq!(finalized[0]["function"]["name"], "execute_command");
    }

    #[tokio::test]
    async fn stream_complete_accepts_finished_tail_without_done_or_newline() {
        use axum::body::Body;
        use axum::http::StatusCode;
        use axum::response::Response;
        use axum::routing::post;
        use axum::Router;
        use bytes::Bytes;
        use futures::stream;
        use tokio::net::TcpListener;

        let app = Router::new().route(
            "/v1/chat/completions",
            post(|| async {
                let stream = stream::iter(vec![Ok::<_, std::convert::Infallible>(Bytes::from(
                    r#"data: {"choices":[{"delta":{"content":"tail"},"finish_reason":"stop"}]}"#,
                ))]);
                Response::builder()
                    .status(StatusCode::OK)
                    .header("content-type", "text/event-stream")
                    .body(Body::from_stream(stream))
                    .expect("build sse response")
            }),
        );

        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind listener");
        let addr = listener.local_addr().expect("local addr");
        tokio::spawn(async move {
            axum::serve(listener, app).await.expect("serve test app");
        });

        let config = LlmModelConfig {
            enable: Some(true),
            provider: Some("openai_compatible".to_string()),
            api_mode: None,
            base_url: Some(format!("http://{addr}/v1")),
            api_key: Some("test-key".to_string()),
            model: Some("test-model".to_string()),
            temperature: None,
            timeout_s: None,
            max_rounds: None,
            max_context: None,
            max_output: None,
            thinking_token_budget: None,
            support_vision: None,
            support_hearing: None,
            stream: Some(true),
            stream_include_usage: Some(true),
            history_compaction_ratio: None,
            tool_call_mode: Some("tool_call".to_string()),
            reasoning_effort: None,
            model_type: Some("llm".to_string()),
            stop: None,
            mock_if_unconfigured: None,
            ..Default::default()
        };
        let client = LlmClient::new(Client::new(), config);
        let messages = vec![ChatMessage {
            role: "user".to_string(),
            content: Value::String("hello".to_string()),
            reasoning_content: None,
            anthropic_thinking_blocks: None,
            responses_reasoning: None,
            tool_calls: None,
            tool_call_id: None,
        }];

        let response = client
            .stream_complete_with_callback(&messages, |_delta, _reasoning| async { Ok(()) })
            .await
            .expect("stream complete");

        assert_eq!(response.content, "tail");
        assert!(response.reasoning.is_empty());
    }

    #[tokio::test]
    async fn abort_on_text_returns_empty_response_without_waiting_for_stream_end() {
        use axum::body::Body;
        use axum::http::StatusCode;
        use axum::response::Response;
        use axum::routing::post;
        use axum::Router;
        use bytes::Bytes;
        use futures::stream;
        use tokio::net::TcpListener;

        let app = Router::new().route(
            "/v1/chat/completions",
            post(|| async {
                let first = Ok::<_, std::convert::Infallible>(Bytes::from_static(
                    b"data: {\"choices\":[{\"delta\":{\"content\":\"\xe6\x88\x91\xe6\x9d\xa5\xe5\xb8\xae\xe4\xbd\xa0\"}}]}\n\n",
                ));
                // 模拟提供方仍在生成后续正文：断流后绝不能继续等待。
                let body = stream::iter(vec![first]).chain(stream::pending());
                Response::builder()
                    .status(StatusCode::OK)
                    .header("content-type", "text/event-stream")
                    .body(Body::from_stream(body))
                    .expect("build sse response")
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind listener");
        let addr = listener.local_addr().expect("local addr");
        tokio::spawn(async move {
            axum::serve(listener, app).await.expect("serve test app");
        });
        let config = LlmModelConfig {
            enable: Some(true),
            provider: Some("openai_compatible".to_string()),
            base_url: Some(format!("http://{addr}/v1")),
            api_key: Some("test-key".to_string()),
            model: Some("test-model".to_string()),
            stream: Some(true),
            model_type: Some("llm".to_string()),
            ..Default::default()
        };
        let client = LlmClient::new(Client::new(), config);
        let messages = vec![ChatMessage {
            role: "user".to_string(),
            content: Value::String("hello".to_string()),
            reasoning_content: None,
            anthropic_thinking_blocks: None,
            responses_reasoning: None,
            tool_calls: None,
            tool_call_id: None,
        }];
        let deltas = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let deltas_for_callback = std::sync::Arc::clone(&deltas);
        let response = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            client.stream_complete_with_callback_abort_on_text(
                &messages,
                move |delta, reasoning| {
                    let deltas = std::sync::Arc::clone(&deltas_for_callback);
                    async move {
                        deltas
                            .lock()
                            .expect("lock deltas")
                            .push((delta, reasoning));
                        Ok(())
                    }
                },
            ),
        )
        .await
        .expect("abort on text must not wait for the rest of the stream")
        .expect("aborted stream response");
        assert_eq!(response.finish_reason.as_deref(), Some("text_aborted"));
        assert!(response.content.is_empty());
        assert!(response.tool_calls.is_none());
        assert!(deltas
            .lock()
            .expect("lock deltas")
            .iter()
            .all(|(delta, reasoning)| delta.is_empty() && reasoning.is_empty()));
    }

    #[tokio::test]
    async fn stream_forwards_each_delta_immediately_within_one_network_chunk() {
        use axum::body::Body;
        use axum::http::StatusCode;
        use axum::response::Response;
        use axum::routing::post;
        use axum::Router;
        use std::sync::{Arc, Mutex as StdMutex};
        use tokio::net::TcpListener;

        let events = [
            r#"{"choices":[{"delta":{"reasoning_content":"aa"}}]}"#,
            r#"{"choices":[{"delta":{"reasoning_content":"bb"}}]}"#,
            r#"{"choices":[{"delta":{"content":"h"}}]}"#,
            r#"{"choices":[{"delta":{"content":"i!"},"finish_reason":"stop"}]}"#,
        ];
        let mut sse = events
            .into_iter()
            .map(|event| format!("data: {event}\n\n"))
            .collect::<String>();
        sse.push_str("data: [DONE]\n\n");
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move || {
                let body = sse.clone();
                async move {
                    Response::builder()
                        .status(StatusCode::OK)
                        .header("content-type", "text/event-stream")
                        .body(Body::from(body))
                        .unwrap()
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let config = LlmModelConfig {
            enable: Some(true),
            provider: Some("openai_compatible".into()),
            base_url: Some(format!("http://{address}/v1")),
            api_key: Some("test-key".into()),
            model: Some("test-model".into()),
            stream: Some(true),
            model_type: Some("llm".into()),
            ..Default::default()
        };
        let client = LlmClient::new(Client::new(), config);
        let messages = vec![ChatMessage {
            role: "user".into(),
            content: Value::String("hello".into()),
            reasoning_content: None,
            anthropic_thinking_blocks: None,
            responses_reasoning: None,
            tool_calls: None,
            tool_call_id: None,
        }];
        let seen = Arc::new(StdMutex::new(Vec::<(String, String)>::new()));
        let callback_seen = Arc::clone(&seen);
        let response = client
            .stream_complete_with_callback(&messages, move |delta, reasoning| {
                callback_seen.lock().unwrap().push((delta, reasoning));
                async { Ok(()) }
            })
            .await
            .unwrap();

        assert_eq!(response.content, "hi!");
        assert_eq!(response.reasoning, "aabb");
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 4, "every delta must be forwarded immediately");
        assert_eq!(
            seen.iter()
                .map(|(delta, _)| delta.as_str())
                .collect::<String>(),
            "hi!"
        );
        assert_eq!(
            seen.iter()
                .map(|(_, reasoning)| reasoning.as_str())
                .collect::<String>(),
            "aabb"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stream_release_probe() {
        use axum::body::Body;
        use axum::http::StatusCode;
        use axum::response::Response;
        use axum::routing::post;
        use axum::Router;
        use std::sync::{Arc, Mutex as StdMutex};
        use tokio::net::TcpListener;

        if std::env::var_os("WUNDER_STREAM_RELEASE_PROBE").is_none() {
            return;
        }
        let event_count = 20_000usize;
        let mut sse = (0..event_count)
            .map(|index| {
                format!(
                    "data: {{\"choices\":[{{\"delta\":{{\"reasoning_content\":\"r{index}:\"}}}}]}}\n\n"
                )
            })
            .collect::<String>();
        sse.push_str(
            "data: {\"choices\":[{\"delta\":{\"content\":\"done\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
        );
        let sse_bytes = sse.len();
        let baseline_sse = sse.clone();
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move || {
                let body = sse.clone();
                async move {
                    Response::builder()
                        .status(StatusCode::OK)
                        .header("content-type", "text/event-stream")
                        .body(Body::from(body))
                        .unwrap()
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let config = LlmModelConfig {
            enable: Some(true),
            provider: Some("openai_compatible".into()),
            base_url: Some(format!("http://{address}/v1")),
            api_key: Some("test-key".into()),
            model: Some("test-model".into()),
            stream: Some(true),
            model_type: Some("llm".into()),
            ..Default::default()
        };
        let client = LlmClient::new(Client::new(), config);
        let messages = vec![ChatMessage {
            role: "user".into(),
            content: Value::String("hello".into()),
            reasoning_content: None,
            anthropic_thinking_blocks: None,
            responses_reasoning: None,
            tool_calls: None,
            tool_call_id: None,
        }];
        let callbacks = Arc::new(StdMutex::new(Vec::<(String, String)>::new()));
        let callback_rows = Arc::clone(&callbacks);
        let cpu_before = {
            let mut value = libc::timespec {
                tv_sec: 0,
                tv_nsec: 0,
            };
            unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &mut value) };
            std::time::Duration::new(value.tv_sec as u64, value.tv_nsec as u32)
        };
        let started = std::time::Instant::now();
        let response = client
            .stream_complete_with_callback(&messages, move |delta, reasoning| {
                callback_rows.lock().unwrap().push((delta, reasoning));
                async { Ok(()) }
            })
            .await
            .unwrap();
        let wall_ms = started.elapsed().as_secs_f64() * 1000.0;
        let cpu_ms = {
            let mut value = libc::timespec {
                tv_sec: 0,
                tv_nsec: 0,
            };
            unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &mut value) };
            std::time::Duration::new(value.tv_sec as u64, value.tv_nsec as u32)
                .saturating_sub(cpu_before)
                .as_secs_f64()
                * 1000.0
        };
        let callbacks = callbacks.lock().unwrap();
        let expected_reasoning_bytes = (0..event_count)
            .map(|index| format!("r{index}:").len())
            .sum::<usize>();
        assert_eq!(response.content, "done");
        assert_eq!(response.reasoning.len(), expected_reasoning_bytes);
        assert_eq!(
            callbacks
                .iter()
                .map(|(_, reasoning)| reasoning.len())
                .sum::<usize>(),
            expected_reasoning_bytes
        );
        assert!(
            callbacks.len() >= event_count,
            "every reasoning delta must remain visible: {}",
            callbacks.len()
        );
        println!(
            "STREAM_RELEASE_PROBE events={event_count} sse_bytes={sse_bytes} callbacks={} wall_ms={wall_ms:.2} cpu_ms={cpu_ms:.2}",
            callbacks.len()
        );

        fn legacy_take_next(buffer: &mut String) -> Option<String> {
            let newline = buffer.find("\n\n").map(|index| (index, 2));
            let crlf = buffer.find("\r\n\r\n").map(|index| (index, 4));
            let (index, delimiter) = match (newline, crlf) {
                (Some(left), Some(right)) => {
                    if left.0 <= right.0 {
                        left
                    } else {
                        right
                    }
                }
                (Some(value), None) | (None, Some(value)) => value,
                (None, None) => return None,
            };
            let event = buffer[..index].to_string();
            *buffer = buffer[index + delimiter..].to_string();
            Some(event)
        }

        let mut legacy_buffer = baseline_sse;
        let mut legacy_content = String::new();
        let mut legacy_reasoning = String::new();
        let mut legacy_usage = None;
        let mut legacy_tools = Vec::new();
        let mut legacy_preview = StreamOutputState::default();
        let mut legacy_callbacks = Vec::<(String, String)>::new();
        let legacy_cpu_before = {
            let mut value = libc::timespec {
                tv_sec: 0,
                tv_nsec: 0,
            };
            unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &mut value) };
            std::time::Duration::new(value.tv_sec as u64, value.tv_nsec as u32)
        };
        while let Some(event) = legacy_take_next(&mut legacy_buffer) {
            if process_sse_event_block_with_preview(
                &event,
                &mut legacy_content,
                &mut legacy_reasoning,
                &mut legacy_usage,
                &mut legacy_tools,
                &mut legacy_preview,
                &mut |delta, reasoning| {
                    legacy_callbacks.push((delta, reasoning));
                    async { Ok(()) }
                },
            )
            .await
            .unwrap()
            {
                break;
            }
        }
        let legacy_cpu_ms = {
            let mut value = libc::timespec {
                tv_sec: 0,
                tv_nsec: 0,
            };
            unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &mut value) };
            std::time::Duration::new(value.tv_sec as u64, value.tv_nsec as u32)
                .saturating_sub(legacy_cpu_before)
                .as_secs_f64()
                * 1000.0
        };
        assert_eq!(legacy_content, response.content);
        assert_eq!(legacy_reasoning, response.reasoning);
        println!(
            "STREAM_LEGACY_PROBE events={event_count} callbacks={} cpu_ms={legacy_cpu_ms:.2}",
            legacy_callbacks.len()
        );
    }

    #[tokio::test]
    async fn stream_budget_exhaustion_aborts_and_resends_without_thinking() {
        use axum::body::Body;
        use axum::http::StatusCode;
        use axum::response::Response;
        use axum::routing::post;
        use axum::Router;
        use bytes::Bytes;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Mutex as StdMutex};
        use tokio::net::TcpListener;

        let hits = Arc::new(AtomicUsize::new(0));
        let payloads: Arc<StdMutex<Vec<Value>>> = Arc::new(StdMutex::new(Vec::new()));
        let app_hits = Arc::clone(&hits);
        let app_payloads = Arc::clone(&payloads);
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move |body: Bytes| {
                let hits = Arc::clone(&app_hits);
                let payloads = Arc::clone(&app_payloads);
                async move {
                    let index = hits.fetch_add(1, Ordering::SeqCst);
                    payloads
                        .lock()
                        .expect("lock payloads")
                        .push(serde_json::from_slice::<Value>(&body).expect("parse payload"));
                    let events: Vec<String> = if index == 0 {
                        vec![
                            r#"{"choices":[{"delta":{"reasoning_content":"aaaa"}}]}"#.to_string(),
                            r#"{"choices":[{"delta":{"reasoning_content":"bb"}}]}"#.to_string(),
                            r#"{"choices":[{"delta":{"reasoning_content":"ccc"}}]}"#.to_string(),
                            r#"{"choices":[{"delta":{"content":"SHOULD_NOT_READ"},"finish_reason":"stop"}]}"#.to_string(),
                        ]
                    } else {
                        vec![r#"{"choices":[{"delta":{"content":"no-think answer"},"finish_reason":"stop"}]}"#.to_string()]
                    };
                    let mut sse = String::new();
                    for event in events {
                        sse.push_str("data: ");
                        sse.push_str(&event);
                        sse.push_str("\n\n");
                    }
                    sse.push_str("data: [DONE]\n\n");
                    Response::builder()
                        .status(StatusCode::OK)
                        .header("content-type", "text/event-stream")
                        .body(Body::from(sse))
                        .expect("build sse response")
                }
            }),
        );

        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind listener");
        let addr = listener.local_addr().expect("local addr");
        tokio::spawn(async move {
            axum::serve(listener, app).await.expect("serve test app");
        });

        let config = LlmModelConfig {
            enable: Some(true),
            provider: Some("openai_compatible".to_string()),
            base_url: Some(format!("http://{addr}/v1")),
            api_key: Some("test-key".to_string()),
            model: Some("test-model".to_string()),
            thinking_token_budget: Some(2),
            stream: Some(true),
            stream_include_usage: Some(true),
            tool_call_mode: Some("tool_call".to_string()),
            model_type: Some("llm".to_string()),
            ..Default::default()
        };
        let client = LlmClient::new(Client::new(), config);
        let messages = vec![ChatMessage {
            role: "user".to_string(),
            content: Value::String("hello".to_string()),
            reasoning_content: None,
            anthropic_thinking_blocks: None,
            responses_reasoning: None,
            tool_calls: None,
            tool_call_id: None,
        }];

        let response = client
            .stream_complete_with_callback(&messages, |_delta, _reasoning| async { Ok(()) })
            .await
            .expect("stream complete");

        assert_eq!(hits.load(Ordering::SeqCst), 2);
        let stored = payloads.lock().expect("lock payloads");
        assert_eq!(stored[0]["thinking_token_budget"], 2);
        assert!(stored[0].get("reasoning_effort").is_none());
        // 关思考重发只带 enable_thinking=false，不再带 reasoning_effort=none：
        // Qwen4 模板不认 none，vllm-ascend 老协议也会直接 400。
        assert!(stored[1].get("reasoning_effort").is_none());
        assert_eq!(stored[1]["enable_thinking"], false);
        assert_eq!(stored[1]["chat_template_kwargs"]["enable_thinking"], false);
        assert!(stored[1].get("thinking_token_budget").is_none());
        assert_eq!(response.content, "no-think answer");
        assert!(response.reasoning.is_empty());
        assert_eq!(
            response.recovery.unwrap().display_reasoning,
            format!("aaaabbcc{}", reasoning_budget_notice())
        );
        assert_eq!(response.finish_reason.as_deref(), Some("stop"));
    }

    #[tokio::test]
    async fn stream_budget_resend_failure_falls_back_to_masked_retry() {
        use axum::body::Body;
        use axum::http::StatusCode;
        use axum::response::Response;
        use axum::routing::post;
        use axum::Router;
        use bytes::Bytes;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Mutex as StdMutex};
        use tokio::net::TcpListener;

        let hits = Arc::new(AtomicUsize::new(0));
        let payloads: Arc<StdMutex<Vec<Value>>> = Arc::new(StdMutex::new(Vec::new()));
        let app_hits = Arc::clone(&hits);
        let app_payloads = Arc::clone(&payloads);
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move |body: Bytes| {
                let hits = Arc::clone(&app_hits);
                let payloads = Arc::clone(&app_payloads);
                async move {
                    let index = hits.fetch_add(1, Ordering::SeqCst);
                    payloads
                        .lock()
                        .expect("lock payloads")
                        .push(serde_json::from_slice::<Value>(&body).expect("parse payload"));
                    if index == 1 {
                        return Response::builder()
                            .status(StatusCode::BAD_REQUEST)
                            .body(Body::from("reasoning effort none is not supported"))
                            .expect("build error response");
                    }
                    let events: Vec<String> = if index == 0 {
                        vec![
                            r#"{"choices":[{"delta":{"reasoning_content":"aaaa"}}]}"#.to_string(),
                            r#"{"choices":[{"delta":{"reasoning_content":"ccccc"}}]}"#.to_string(),
                        ]
                    } else {
                        vec![r#"{"choices":[{"delta":{"content":"masked answer","reasoning_content":"tail"},"finish_reason":"stop"}]}"#.to_string()]
                    };
                    let mut sse = String::new();
                    for event in events {
                        sse.push_str("data: ");
                        sse.push_str(&event);
                        sse.push_str("\n\n");
                    }
                    sse.push_str("data: [DONE]\n\n");
                    Response::builder()
                        .status(StatusCode::OK)
                        .header("content-type", "text/event-stream")
                        .body(Body::from(sse))
                        .expect("build sse response")
                }
            }),
        );

        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind listener");
        let addr = listener.local_addr().expect("local addr");
        tokio::spawn(async move {
            axum::serve(listener, app).await.expect("serve test app");
        });

        let config = LlmModelConfig {
            enable: Some(true),
            provider: Some("openai_compatible".to_string()),
            base_url: Some(format!("http://{addr}/v1")),
            api_key: Some("test-key".to_string()),
            model: Some("test-model".to_string()),
            thinking_token_budget: Some(2),
            stream: Some(true),
            stream_include_usage: Some(true),
            tool_call_mode: Some("tool_call".to_string()),
            model_type: Some("llm".to_string()),
            ..Default::default()
        };
        let client = LlmClient::new(Client::new(), config);
        let messages = vec![ChatMessage {
            role: "user".to_string(),
            content: Value::String("hello".to_string()),
            reasoning_content: None,
            anthropic_thinking_blocks: None,
            responses_reasoning: None,
            tool_calls: None,
            tool_call_id: None,
        }];

        let response = client
            .stream_complete_with_callback(&messages, |_delta, _reasoning| async { Ok(()) })
            .await
            .expect("stream complete");

        assert_eq!(hits.load(Ordering::SeqCst), 3);
        let stored = payloads.lock().expect("lock payloads");
        assert!(stored[1].get("reasoning_effort").is_none());
        assert!(stored[2].get("reasoning_effort").is_none());
        assert_eq!(response.content, "masked answer");
        assert_eq!(response.reasoning, "tail");
        assert_eq!(
            response.recovery.unwrap().display_reasoning,
            format!("aaaacccc{}\ntail", reasoning_budget_notice())
        );
    }

    #[tokio::test]
    async fn stream_thinking_only_length_response_resends_with_server_budget() {
        use axum::body::Body;
        use axum::http::StatusCode;
        use axum::response::Response;
        use axum::routing::post;
        use axum::Router;
        use bytes::Bytes;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Mutex as StdMutex};
        use tokio::net::TcpListener;

        let hits = Arc::new(AtomicUsize::new(0));
        let payloads: Arc<StdMutex<Vec<Value>>> = Arc::new(StdMutex::new(Vec::new()));
        let app_hits = Arc::clone(&hits);
        let app_payloads = Arc::clone(&payloads);
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move |body: Bytes| {
                let hits = Arc::clone(&app_hits);
                let payloads = Arc::clone(&app_payloads);
                async move {
                    let index = hits.fetch_add(1, Ordering::SeqCst);
                    payloads
                        .lock()
                        .expect("lock payloads")
                        .push(serde_json::from_slice::<Value>(&body).expect("parse payload"));
                    let events: Vec<String> = if index == 0 {
                        vec![r#"{"choices":[{"delta":{"reasoning_content":"long think"},"finish_reason":"length"}]}"#.to_string()]
                    } else {
                        vec![r#"{"choices":[{"delta":{"content":"rescued answer"},"finish_reason":"stop"}]}"#.to_string()]
                    };
                    let mut sse = String::new();
                    for event in events {
                        sse.push_str("data: ");
                        sse.push_str(&event);
                        sse.push_str("\n\n");
                    }
                    sse.push_str("data: [DONE]\n\n");
                    Response::builder()
                        .status(StatusCode::OK)
                        .header("content-type", "text/event-stream")
                        .body(Body::from(sse))
                        .expect("build sse response")
                }
            }),
        );

        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind listener");
        let addr = listener.local_addr().expect("local addr");
        tokio::spawn(async move {
            axum::serve(listener, app).await.expect("serve test app");
        });

        let config = LlmModelConfig {
            enable: Some(true),
            provider: Some("openai_compatible".to_string()),
            base_url: Some(format!("http://{addr}/v1")),
            api_key: Some("test-key".to_string()),
            model: Some("test-model".to_string()),
            stream: Some(true),
            stream_include_usage: Some(true),
            tool_call_mode: Some("tool_call".to_string()),
            model_type: Some("llm".to_string()),
            ..Default::default()
        };
        let client = LlmClient::new(Client::new(), config);
        let messages = vec![ChatMessage {
            role: "user".to_string(),
            content: Value::String("hello".to_string()),
            reasoning_content: None,
            anthropic_thinking_blocks: None,
            responses_reasoning: None,
            tool_calls: None,
            tool_call_id: None,
        }];

        let response = client
            .stream_complete_with_callback(&messages, |_delta, _reasoning| async { Ok(()) })
            .await
            .expect("stream complete");

        assert_eq!(hits.load(Ordering::SeqCst), 2);
        let stored = payloads.lock().expect("lock payloads");
        // 本地端点切 effort 会让 prompt 前缀整体失效，改用服务端预算收敛。
        assert!(stored[1].get("reasoning_effort").is_none());
        assert_eq!(stored[1]["thinking_budget_tokens"], 2_048);
        assert_eq!(stored[1]["thinking_token_budget"], 2_048);
        assert_eq!(response.content, "rescued answer");
        assert!(response.reasoning.is_empty());
        assert_eq!(
            response.recovery.unwrap().display_reasoning,
            format!("long think{}", reasoning_budget_notice())
        );
        assert_eq!(response.finish_reason.as_deref(), Some("stop"));
    }

    #[tokio::test]
    async fn stream_complete_falls_back_for_explicitly_unsupported_streaming() {
        use axum::extract::State;
        use axum::http::StatusCode;
        use axum::routing::post;
        use axum::{Json, Router};
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;
        use tokio::net::TcpListener;

        #[derive(Clone)]
        struct AppState {
            stream_calls: Arc<AtomicUsize>,
            non_stream_calls: Arc<AtomicUsize>,
        }

        let state = AppState {
            stream_calls: Arc::new(AtomicUsize::new(0)),
            non_stream_calls: Arc::new(AtomicUsize::new(0)),
        };
        let app = Router::new()
            .route(
                "/v1/chat/completions",
                post(
                    |State(state): State<AppState>, Json(payload): Json<Value>| async move {
                        if payload.get("stream").and_then(Value::as_bool) == Some(true) {
                            state.stream_calls.fetch_add(1, Ordering::SeqCst);
                            return (
                                StatusCode::BAD_REQUEST,
                                Json(json!({
                                    "error": {
                                        "message": "This model does not support streaming"
                                    }
                                })),
                            );
                        }
                        state.non_stream_calls.fetch_add(1, Ordering::SeqCst);
                        (
                            StatusCode::OK,
                            Json(json!({
                                "choices": [
                                    {
                                        "message": {
                                            "content": "fallback-ok"
                                        }
                                    }
                                ],
                                "usage": {
                                    "prompt_tokens": 12,
                                    "completion_tokens": 3,
                                    "total_tokens": 15
                                }
                            })),
                        )
                    },
                ),
            )
            .with_state(state.clone());

        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind listener");
        let addr = listener.local_addr().expect("local addr");
        tokio::spawn(async move {
            axum::serve(listener, app).await.expect("serve test app");
        });

        let config = LlmModelConfig {
            enable: Some(true),
            provider: Some("openai_compatible".to_string()),
            api_mode: Some("chat_completions".to_string()),
            base_url: Some(format!("http://{addr}/v1")),
            api_key: Some("test-key".to_string()),
            model: Some("test-model".to_string()),
            temperature: None,
            timeout_s: None,
            max_rounds: None,
            max_context: None,
            max_output: None,
            thinking_token_budget: None,
            support_vision: None,
            support_hearing: None,
            stream: Some(true),
            stream_include_usage: Some(true),
            history_compaction_ratio: None,
            tool_call_mode: Some("tool_call".to_string()),
            reasoning_effort: None,
            model_type: Some("llm".to_string()),
            stop: None,
            mock_if_unconfigured: None,
            ..Default::default()
        };
        let client = LlmClient::new(Client::new(), config);
        let messages = vec![ChatMessage {
            role: "user".to_string(),
            content: Value::String("hello".to_string()),
            reasoning_content: None,
            anthropic_thinking_blocks: None,
            responses_reasoning: None,
            tool_calls: None,
            tool_call_id: None,
        }];

        let response = client
            .stream_complete_with_callback(&messages, |_delta, _reasoning| async { Ok(()) })
            .await
            .expect("fallback response");

        assert_eq!(response.content, "fallback-ok");
        assert_eq!(
            state.stream_calls.load(Ordering::SeqCst),
            1,
            "stream request should be attempted once"
        );
        assert_eq!(
            state.non_stream_calls.load(Ordering::SeqCst),
            1,
            "non-stream fallback should be attempted once"
        );
    }

    #[tokio::test]
    async fn complete_with_tools_returns_empty_success_for_turn_recovery() {
        use axum::http::StatusCode;
        use axum::routing::post;
        use axum::{Json, Router};
        use tokio::net::TcpListener;

        let app = Router::new().route(
            "/v1/chat/completions",
            post(|| async {
                (
                    StatusCode::OK,
                    Json(json!({
                        "choices": [
                            {
                                "message": {
                                    "content": ""
                                }
                            }
                        ],
                        "usage": {
                            "prompt_tokens": 12,
                            "completion_tokens": 0,
                            "total_tokens": 12
                        }
                    })),
                )
            }),
        );

        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind listener");
        let addr = listener.local_addr().expect("local addr");
        tokio::spawn(async move {
            axum::serve(listener, app).await.expect("serve test app");
        });

        let config = LlmModelConfig {
            enable: Some(true),
            provider: Some("openai_compatible".to_string()),
            api_mode: Some("chat_completions".to_string()),
            base_url: Some(format!("http://{addr}/v1")),
            api_key: Some("test-key".to_string()),
            model: Some("test-model".to_string()),
            stream: Some(false),
            stream_include_usage: Some(false),
            model_type: Some("llm".to_string()),
            ..Default::default()
        };
        let client = LlmClient::new(Client::new(), config);
        let messages = vec![ChatMessage {
            role: "user".to_string(),
            content: Value::String("hello".to_string()),
            reasoning_content: None,
            anthropic_thinking_blocks: None,
            responses_reasoning: None,
            tool_calls: None,
            tool_call_id: None,
        }];

        let response = client
            .complete_with_tools(&messages, None)
            .await
            .expect("completed empty response");

        assert!(response.content.is_empty());
        assert_eq!(response.usage.unwrap().input, 12);
    }

    #[tokio::test]
    async fn stream_complete_returns_empty_done_without_hidden_retry() {
        use axum::extract::State;
        use axum::http::StatusCode;
        use axum::routing::post;
        use axum::{Json, Router};
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;
        use tokio::net::TcpListener;

        #[derive(Clone)]
        struct AppState {
            stream_calls: Arc<AtomicUsize>,
            non_stream_calls: Arc<AtomicUsize>,
        }

        let state = AppState {
            stream_calls: Arc::new(AtomicUsize::new(0)),
            non_stream_calls: Arc::new(AtomicUsize::new(0)),
        };
        let app = Router::new()
            .route(
                "/v1/chat/completions",
                post(
                    |State(state): State<AppState>, Json(payload): Json<Value>| async move {
                        if payload.get("stream").and_then(Value::as_bool) == Some(true) {
                            state.stream_calls.fetch_add(1, Ordering::SeqCst);
                            return (StatusCode::OK, "data: [DONE]\n\n".to_string());
                        }
                        state.non_stream_calls.fetch_add(1, Ordering::SeqCst);
                        (
                            StatusCode::OK,
                            serde_json::to_string(&json!({
                                "choices": [
                                    {
                                        "message": {
                                            "content": ""
                                        }
                                    }
                                ],
                                "usage": {
                                    "prompt_tokens": 12,
                                    "completion_tokens": 0,
                                    "total_tokens": 12
                                }
                            }))
                            .expect("serialize response"),
                        )
                    },
                ),
            )
            .with_state(state.clone());

        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind listener");
        let addr = listener.local_addr().expect("local addr");
        tokio::spawn(async move {
            axum::serve(listener, app).await.expect("serve test app");
        });

        let config = LlmModelConfig {
            enable: Some(true),
            provider: Some("openai_compatible".to_string()),
            api_mode: Some("chat_completions".to_string()),
            base_url: Some(format!("http://{addr}/v1")),
            api_key: Some("test-key".to_string()),
            model: Some("test-model".to_string()),
            stream: Some(true),
            stream_include_usage: Some(true),
            model_type: Some("llm".to_string()),
            ..Default::default()
        };
        let client = LlmClient::new(Client::new(), config);
        let messages = vec![ChatMessage {
            role: "user".to_string(),
            content: Value::String("hello".to_string()),
            reasoning_content: None,
            anthropic_thinking_blocks: None,
            responses_reasoning: None,
            tool_calls: None,
            tool_call_id: None,
        }];

        let response = client
            .stream_complete_with_callback(&messages, |_delta, _reasoning| async { Ok(()) })
            .await
            .expect("completed empty stream");

        assert!(response.content.is_empty());
        assert_eq!(state.stream_calls.load(Ordering::SeqCst), 1);
        assert_eq!(state.non_stream_calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn process_sse_event_block_stops_on_done_payload() {
        let mut combined = String::new();
        let mut reasoning = String::new();
        let mut usage: Option<TokenUsage> = None;
        let mut tool_calls = Vec::new();
        let mut on_delta = |_content: String, _reasoning: String| async { Ok(()) };

        let done = process_sse_event_block(
            "data: [DONE]",
            &mut combined,
            &mut reasoning,
            &mut usage,
            &mut tool_calls,
            &mut on_delta,
        )
        .await
        .expect("process sse block");

        assert!(done);
        assert!(combined.is_empty());
        assert!(reasoning.is_empty());
    }

    #[tokio::test]
    async fn process_sse_event_block_returns_context_window_error_from_response_failed() {
        let mut combined = String::new();
        let mut reasoning = String::new();
        let mut usage: Option<TokenUsage> = None;
        let mut tool_calls = Vec::new();
        let mut on_delta = |_content: String, _reasoning: String| async { Ok(()) };

        let err = process_sse_event_block(
            "data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"code\":\"context_length_exceeded\",\"message\":\"Your input exceeds the context window of this model. Please adjust your input and try again.\"}}}",
            &mut combined,
            &mut reasoning,
            &mut usage,
            &mut tool_calls,
            &mut on_delta,
        )
        .await
        .expect_err("context window error should bubble up");

        let message = err.to_string();
        assert!(message.contains("context_length_exceeded"));
        assert!(message.contains("context window"));
    }

    #[tokio::test]
    async fn process_sse_event_block_returns_top_level_error_payload() {
        let mut combined = String::new();
        let mut reasoning = String::new();
        let mut usage: Option<TokenUsage> = None;
        let mut tool_calls = Vec::new();
        let mut on_delta = |_content: String, _reasoning: String| async { Ok(()) };

        let err = process_sse_event_block(
            "data: {\"error\":{\"code\":\"context_length_exceeded\",\"message\":\"Prompt is too long.\"}}",
            &mut combined,
            &mut reasoning,
            &mut usage,
            &mut tool_calls,
            &mut on_delta,
        )
        .await
        .expect_err("top-level stream error should bubble up");

        assert!(err.to_string().contains("Prompt is too long"));
    }

    #[test]
    fn normalize_tool_call_mode_accepts_freeform_call_aliases() {
        assert_eq!(
            normalize_tool_call_mode(Some("freeform_call")),
            ToolCallMode::FreeformCall
        );
        assert_eq!(
            normalize_tool_call_mode(Some("freeform")),
            ToolCallMode::FreeformCall
        );
        assert_eq!(
            normalize_tool_call_mode(Some("custom_tool_call")),
            ToolCallMode::FreeformCall
        );
    }

    #[test]
    fn normalize_tool_call_mode_defaults_to_function_call() {
        assert_eq!(normalize_tool_call_mode(None), ToolCallMode::FunctionCall);
    }

    #[test]
    fn normalize_reasoning_effort_accepts_codex_levels() {
        assert_eq!(
            normalize_reasoning_effort(Some("minimal")),
            Some("minimal".to_string())
        );
        assert_eq!(
            normalize_reasoning_effort(Some("x_high")),
            Some("xhigh".to_string())
        );
        assert_eq!(
            normalize_reasoning_effort(Some("disabled")),
            Some("none".to_string())
        );
        assert_eq!(normalize_reasoning_effort(Some("default")), None);
        assert_eq!(normalize_reasoning_effort(Some("unknown")), None);
    }

    #[test]
    fn thinking_budget_uses_provider_specific_fields() {
        let messages = vec![ChatMessage {
            role: "user".to_string(),
            content: Value::String("hello".to_string()),
            reasoning_content: None,
            anthropic_thinking_blocks: None,
            responses_reasoning: None,
            tool_calls: None,
            tool_call_id: None,
        }];

        let vllm = LlmClient::new(
            Client::new(),
            thinking_budget_config("vllm", "chat_completions"),
        )
        .build_request_payload(&messages, false);
        assert_eq!(vllm["thinking_token_budget"], 2_048);
        assert_eq!(vllm["thinking_budget_tokens"], 2_048);

        let qwen = LlmClient::new(
            Client::new(),
            thinking_budget_config("qwen", "chat_completions"),
        )
        .build_request_payload(&messages, false);
        assert_eq!(qwen["enable_thinking"], true);
        assert_eq!(qwen["thinking_budget"], 2_048);

        let openrouter = LlmClient::new(
            Client::new(),
            thinking_budget_config("openrouter", "chat_completions"),
        )
        .build_request_payload(&messages, false);
        assert_eq!(openrouter["reasoning"]["max_tokens"], 2_048);
    }

    /// 空输出恢复轮会关思考、不产生推理文本；这类 assistant 消息回放时必须带上
    /// 空的 `reasoning_content`，否则 DeepSeek 在思考模式下把整条请求 400
    /// （`reasoning_content ... must be passed back`）。空字符串是服务端接受的
    /// 最小占位，不伪造任何推理内容。
    #[test]
    fn deepseek_replay_backfills_empty_reasoning_content() {
        let messages = vec![
            ChatMessage {
                role: "user".to_string(),
                content: Value::String("go".to_string()),
                reasoning_content: None,
                anthropic_thinking_blocks: None,
                responses_reasoning: None,
                tool_calls: None,
                tool_call_id: None,
            },
            ChatMessage {
                role: "assistant".to_string(),
                content: Value::String(String::new()),
                reasoning_content: None,
                anthropic_thinking_blocks: None,
                responses_reasoning: None,
                tool_calls: Some(json!([{
                    "id": "call_1",
                    "type": "function",
                    "function": { "name": "execute_command", "arguments": "{}" }
                }])),
                tool_call_id: None,
            },
            ChatMessage {
                role: "assistant".to_string(),
                content: Value::String("answer".to_string()),
                reasoning_content: None,
                anthropic_thinking_blocks: None,
                responses_reasoning: None,
                tool_calls: None,
                tool_call_id: None,
            },
        ];
        let deepseek = LlmModelConfig {
            base_url: Some("https://api.deepseek.com".to_string()),
            ..thinking_budget_config("openai_compatible", "chat_completions")
        };
        let payload =
            LlmClient::new(Client::new(), deepseek).build_request_payload(&messages, false);
        assert_eq!(payload["messages"][1]["reasoning_content"], json!(""));
        // 没有 tool_calls 的 assistant 消息不补，请求体保持最小。
        assert!(payload["messages"][2].get("reasoning_content").is_none());

        // provider 直接写成 deepseek 时同样生效。
        let payload = LlmClient::new(
            Client::new(),
            thinking_budget_config("deepseek", "chat_completions"),
        )
        .build_request_payload(&messages, false);
        assert_eq!(payload["messages"][1]["reasoning_content"], json!(""));

        // 其它提供方保持原样：严格校验未知字段的服务端不该收到该键。
        let payload = LlmClient::new(
            Client::new(),
            thinking_budget_config("openai", "chat_completions"),
        )
        .build_request_payload(&messages, false);
        assert!(payload["messages"][1].get("reasoning_content").is_none());
    }

    #[test]
    fn anthropic_thinking_budget_clamps_and_forces_temperature() {
        let config = LlmModelConfig {
            temperature: Some(0.7),
            thinking_token_budget: Some(512),
            ..thinking_budget_config("anthropic", "chat_completions")
        };
        let payload = LlmClient::new(Client::new(), config).build_request_payload(
            &[ChatMessage {
                role: "user".to_string(),
                content: Value::String("hello".to_string()),
                reasoning_content: None,
                anthropic_thinking_blocks: None,
                responses_reasoning: None,
                tool_calls: None,
                tool_call_id: None,
            }],
            false,
        );
        assert_eq!(payload["thinking"]["type"], "enabled");
        // Anthropic 要求思考预算至少 1024，且开启思考时 temperature 必须为 1。
        assert_eq!(payload["thinking"]["budget_tokens"], 1_024);
        assert_eq!(payload["temperature"], 1.0);
    }

    #[test]
    fn reasoning_budget_cap_truncates_stream_and_final_text() {
        let config = thinking_budget_config("deepseek", "chat_completions");
        let mut cap = ReasoningBudgetCap::new(&config);
        // 预算 2048 token ≈ 8192 字节。
        let first = cap.cap_delta("a".repeat(4_000));
        let second = cap.cap_delta("b".repeat(4_000));
        let third = cap.cap_delta("c".repeat(4_000));
        assert_eq!(first.len(), 4_000);
        assert_eq!(second.len(), 4_000);
        assert_eq!(third.len(), 192);
        assert!(cap.cap_delta("d".repeat(4_000)).is_empty());

        let trimmed = ReasoningBudgetCap::new(&config).trim("x".repeat(10_000));
        assert_eq!(trimmed.len(), 8_192);
    }

    /// 汉字按 1 token 计，不再被 4 字节口径低估：预算 2 时只保留两个汉字，
    /// 而不是把 8 字节的「思考中」当成不足 2 token 全部放行。
    #[test]
    fn reasoning_budget_counts_cjk_as_one_token() {
        assert_eq!(reasoning_token_count("思考"), 2);
        assert_eq!(reasoning_token_count("abcd"), 1);
        assert_eq!(reasoning_token_count(""), 0);
        assert_eq!(truncate_reasoning_to_tokens("思考中", 2), "思考");
        assert_eq!(
            trim_reasoning_to_budget("思考中".to_string(), Some(2)),
            "思考"
        );
        assert_eq!(
            trim_reasoning_to_budget("思考中".to_string(), None),
            "思考中"
        );
    }

    #[test]
    fn build_chat_payload_includes_reasoning_effort_when_configured() {
        let config = LlmModelConfig {
            enable: Some(true),
            provider: Some("deepseek".to_string()),
            api_mode: Some("chat_completions".to_string()),
            base_url: Some("http://127.0.0.1:18000/v1".to_string()),
            api_key: Some("test-key".to_string()),
            model: Some("test-model".to_string()),
            temperature: Some(0.7),
            timeout_s: Some(15),
            max_rounds: Some(4),
            max_context: Some(16_384),
            max_output: Some(256),
            thinking_token_budget: None,
            support_vision: Some(false),
            support_hearing: Some(false),
            stream: Some(false),
            stream_include_usage: Some(false),
            history_compaction_ratio: None,
            tool_call_mode: Some("tool_call".to_string()),
            reasoning_effort: Some("x_high".to_string()),
            model_type: Some("llm".to_string()),
            stop: None,
            mock_if_unconfigured: None,
            ..Default::default()
        };
        let client = LlmClient::new(Client::new(), config);
        let payload = client.build_request_payload(
            &[ChatMessage {
                role: "user".to_string(),
                content: Value::String("hello".to_string()),
                reasoning_content: None,
                anthropic_thinking_blocks: None,
                responses_reasoning: None,
                tool_calls: None,
                tool_call_id: None,
            }],
            false,
        );
        assert_eq!(
            payload.get("reasoning_effort"),
            Some(&Value::String("xhigh".to_string()))
        );
        assert_eq!(payload["max_tokens"], 256);
        // DeepSeek 不识别思考预算字段，预算由客户端的流式硬上限兜底。
        assert!(payload.get("thinking_token_budget").is_none());
        assert!(payload.get("thinking_budget_tokens").is_none());
    }

    #[test]
    fn build_chat_payload_routes_reasoning_effort_via_template_for_vllm_compatible() {
        for provider in ["vllm", "vllm_ascend", "vllm_omni", "openai_compatible"] {
            let config = LlmModelConfig {
                enable: Some(true),
                provider: Some(provider.to_string()),
                api_mode: Some("chat_completions".to_string()),
                base_url: Some("http://127.0.0.1:18000/v1".to_string()),
                api_key: Some("test-key".to_string()),
                model: Some("test-model".to_string()),
                temperature: Some(0.7),
                timeout_s: Some(15),
                max_rounds: Some(4),
                max_context: Some(16_384),
                max_output: Some(256),
                thinking_token_budget: None,
                support_vision: Some(false),
                support_hearing: Some(false),
                stream: Some(false),
                stream_include_usage: Some(false),
                history_compaction_ratio: None,
                tool_call_mode: Some("tool_call".to_string()),
                reasoning_effort: Some("xhigh".to_string()),
                model_type: Some("llm".to_string()),
                stop: None,
                mock_if_unconfigured: None,
                ..Default::default()
            };
            let client = LlmClient::new(Client::new(), config);
            let payload = client.build_request_payload(
                &[ChatMessage {
                    role: "user".to_string(),
                    content: Value::String("hello".to_string()),
                    reasoning_content: None,
                    anthropic_thinking_blocks: None,
                    responses_reasoning: None,
                    tool_calls: None,
                    tool_call_id: None,
                }],
                false,
            );
            assert_eq!(
                payload["chat_template_kwargs"]["reasoning_effort"],
                Value::String("xhigh".to_string()),
                "provider {provider} should route reasoning_effort via chat_template_kwargs"
            );
            assert!(
                payload.get("reasoning_effort").is_none(),
                "provider {provider} should not send top-level reasoning_effort"
            );
            assert_eq!(payload["max_tokens"], 256);
        }
    }

    #[test]
    fn build_chat_payload_never_sends_none_reasoning_effort_to_vllm_family() {
        let config = LlmModelConfig {
            enable: Some(true),
            provider: Some("vllm".to_string()),
            api_mode: Some("chat_completions".to_string()),
            base_url: Some("http://127.0.0.1:18000/v1".to_string()),
            api_key: Some("test-key".to_string()),
            model: Some("test-model".to_string()),
            temperature: Some(0.7),
            timeout_s: Some(15),
            max_rounds: Some(4),
            max_context: Some(16_384),
            max_output: Some(256),
            thinking_token_budget: None,
            support_vision: Some(false),
            support_hearing: Some(false),
            stream: Some(false),
            stream_include_usage: Some(false),
            history_compaction_ratio: None,
            tool_call_mode: Some("tool_call".to_string()),
            reasoning_effort: Some("none".to_string()),
            model_type: Some("llm".to_string()),
            stop: None,
            mock_if_unconfigured: None,
            ..Default::default()
        };
        let client = LlmClient::new(Client::new(), config);
        let payload = client.build_request_payload(
            &[ChatMessage {
                role: "user".to_string(),
                content: Value::String("hello".to_string()),
                reasoning_content: None,
                anthropic_thinking_blocks: None,
                responses_reasoning: None,
                tool_calls: None,
                tool_call_id: None,
            }],
            false,
        );
        // Qwen4 只认 xhigh/high/low；"none" 既不能进顶层也不能进
        // chat_template_kwargs，否则模板 raise_exception，重发直接 400。
        assert!(payload.get("reasoning_effort").is_none());
        assert_eq!(payload["enable_thinking"], Value::Bool(false));
        assert_eq!(
            payload["chat_template_kwargs"]["enable_thinking"],
            Value::Bool(false)
        );
        assert!(payload["chat_template_kwargs"]
            .get("reasoning_effort")
            .is_none());
    }

    #[test]
    fn reasoning_effort_rejection_detection_covers_protocol_and_template_errors() {
        let protocol_422 = json!({
            "detail": [{
                "loc": ["body", "reasoning_effort"],
                "msg": "Input should be 'none', 'low', 'medium' or 'high'",
                "type": "literal_error"
            }]
        })
        .to_string();
        assert!(reasoning_effort_rejected(422, &protocol_422));

        let template_400 = json!({
            "error": {
                "message": "Unexpected reasoning effort high. Supported types are xhigh (default), medium, and low."
            }
        })
        .to_string();
        assert!(reasoning_effort_rejected(400, &template_400));

        assert!(!reasoning_effort_rejected(
            400,
            r#"{"error":{"message":"maximum context length exceeded"}}"#
        ));
        assert!(!reasoning_effort_rejected(401, &template_400));

        assert_eq!(
            degraded_reasoning_effort("high"),
            Some(Some("medium".to_string()))
        );
        assert_eq!(
            degraded_reasoning_effort("xhigh"),
            Some(Some("medium".to_string()))
        );
        assert_eq!(degraded_reasoning_effort("medium"), Some(None));
        assert_eq!(degraded_reasoning_effort("low"), Some(None));
        // 关思考档被端点拒绝时退化为不带字段，而不是把错误直接抛给上层。
        assert_eq!(degraded_reasoning_effort("none"), Some(None));
    }

    #[tokio::test]
    async fn complete_with_tools_degrades_rejected_reasoning_effort() {
        use axum::extract::State;
        use axum::http::StatusCode;
        use axum::routing::post;
        use axum::{Json, Router};
        use std::sync::{Arc, Mutex};
        use tokio::net::TcpListener;

        #[derive(Clone, Default)]
        struct AppState {
            seen_efforts: Arc<Mutex<Vec<String>>>,
        }

        let state = AppState::default();
        let app = Router::new()
            .route(
                "/v1/chat/completions",
                post(
                    |State(state): State<AppState>, Json(payload): Json<Value>| async move {
                        let effort = payload["chat_template_kwargs"]["reasoning_effort"]
                            .as_str()
                            .unwrap_or("")
                            .to_string();
                        state
                            .seen_efforts
                            .lock()
                            .expect("lock efforts")
                            .push(effort.clone());
                        if effort == "high" {
                            return (
                                StatusCode::BAD_REQUEST,
                                Json(json!({
                                    "error": {
                                        "message": "Unexpected reasoning effort high. Supported types are xhigh (default), medium, and low."
                                    }
                                })),
                            );
                        }
                        (
                            StatusCode::OK,
                            Json(json!({
                                "choices": [
                                    { "message": { "content": "degraded-ok" } }
                                ],
                                "usage": {
                                    "prompt_tokens": 4,
                                    "completion_tokens": 2,
                                    "total_tokens": 6
                                }
                            })),
                        )
                    },
                ),
            )
            .with_state(state.clone());

        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind listener");
        let addr = listener.local_addr().expect("local addr");
        tokio::spawn(async move {
            axum::serve(listener, app).await.expect("serve test app");
        });

        let config = LlmModelConfig {
            enable: Some(true),
            provider: Some("openai_compatible".to_string()),
            api_mode: Some("chat_completions".to_string()),
            base_url: Some(format!("http://{addr}/v1")),
            api_key: Some("test-key".to_string()),
            model: Some("test-model".to_string()),
            temperature: None,
            timeout_s: None,
            max_rounds: None,
            max_context: None,
            max_output: None,
            thinking_token_budget: None,
            support_vision: None,
            support_hearing: None,
            stream: Some(false),
            stream_include_usage: Some(false),
            history_compaction_ratio: None,
            tool_call_mode: Some("tool_call".to_string()),
            reasoning_effort: Some("high".to_string()),
            model_type: Some("llm".to_string()),
            stop: None,
            mock_if_unconfigured: None,
            ..Default::default()
        };
        let client = LlmClient::new(Client::new(), config);
        let messages = vec![ChatMessage {
            role: "user".to_string(),
            content: Value::String("hello".to_string()),
            reasoning_content: None,
            anthropic_thinking_blocks: None,
            responses_reasoning: None,
            tool_calls: None,
            tool_call_id: None,
        }];

        let response = client
            .complete_with_tools(&messages, None)
            .await
            .expect("degraded response");

        assert_eq!(response.content, "degraded-ok");
        assert_eq!(
            state.seen_efforts.lock().expect("lock efforts").clone(),
            vec!["high".to_string(), "medium".to_string()]
        );
    }

    /// 复现 Qwen4（vllm-ascend）的关思考重发：模板只认 xhigh/high/low 三档，
    /// 收到 `reasoning_effort: "none"` 会 raise_exception，vllm-ascend 老版本
    /// 协议层也会对顶层 none 报错。思考预算触顶后的重发必须走
    /// `enable_thinking=false`，不能再携带 reasoning_effort。
    #[tokio::test]
    async fn qwen4_thinking_budget_resend_uses_enable_thinking_instead_of_none() {
        use axum::extract::State;
        use axum::http::StatusCode;
        use axum::response::IntoResponse;
        use axum::routing::post;
        use axum::{Json, Router};
        use std::sync::{Arc, Mutex};
        use tokio::net::TcpListener;

        #[derive(Clone, Default)]
        struct AppState {
            requests: Arc<Mutex<Vec<Value>>>,
        }

        // 按 chat_template.jinja 的语义：reasoning_effort 只接受
        // xhigh/high/low，其余取值直接 raise_exception。
        fn template_rejects_effort(payload: &Value) -> Option<String> {
            let effort = payload["chat_template_kwargs"]["reasoning_effort"]
                .as_str()
                .or_else(|| payload["reasoning_effort"].as_str())?;
            (!matches!(effort, "xhigh" | "high" | "low")).then(|| effort.to_string())
        }

        let state = AppState::default();
        let app = Router::new()
            .route(
                "/v1/chat/completions",
                post(|State(state): State<AppState>, Json(payload): Json<Value>| async move {
                    state
                        .requests
                        .lock()
                        .expect("lock requests")
                        .push(payload.clone());
                    if let Some(effort) = template_rejects_effort(&payload) {
                        return (
                            StatusCode::BAD_REQUEST,
                            Json(json!({
                                "error": {
                                    "message": format!(
                                        "Unexpected reasoning effort {effort}. Supported types are xhigh, high, and low."
                                    )
                                }
                            })),
                        )
                            .into_response();
                    }
                    let thinking_off = payload["chat_template_kwargs"]["enable_thinking"]
                        == Value::Bool(false)
                        || payload["enable_thinking"] == Value::Bool(false);
                    let mut body = String::new();
                    if !thinking_off {
                        for _ in 0..6 {
                            body.push_str(&format!(
                                "data: {}\n\n",
                                json!({
                                    "choices": [{ "delta": {
                                        "reasoning_content": "反复推敲这个问题的每个细节和边界情况"
                                    }}]
                                })
                            ));
                        }
                    }
                    body.push_str(&format!(
                        "data: {}\n\n",
                        json!({
                            "choices": [{ "delta": { "content": "ok after retry" }, "finish_reason": "stop" }]
                        })
                    ));
                    body.push_str(&format!(
                        "data: {}\n\n",
                        json!({
                            "choices": [],
                            "usage": { "prompt_tokens": 12, "completion_tokens": 4, "total_tokens": 16 }
                        })
                    ));
                    body.push_str("data: [DONE]\n\n");
                    (
                        StatusCode::OK,
                        [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                        body,
                    )
                        .into_response()
                }),
            )
            .with_state(state.clone());

        let listener = TcpListener::bind("0.0.0.0:0").await.expect("bind listener");
        let port = listener.local_addr().expect("local addr").port();
        tokio::spawn(async move {
            axum::serve(listener, app).await.expect("serve test app");
        });

        let config = LlmModelConfig {
            enable: Some(true),
            provider: Some("vllm_ascend".to_string()),
            api_mode: Some("chat_completions".to_string()),
            // 非 loopback 地址才会走「关思考重发」而不是服务端预算重试。
            base_url: Some(format!("http://127.0.0.2:{port}/v1")),
            api_key: Some("EMPTY".to_string()),
            model: Some("Qwen/Qwen4-35B-A3B".to_string()),
            timeout_s: Some(15),
            max_output: Some(2_048),
            thinking_token_budget: Some(32),
            stream: Some(true),
            stream_include_usage: Some(true),
            tool_call_mode: Some("tool_call".to_string()),
            reasoning_effort: Some("xhigh".to_string()),
            model_type: Some("llm".to_string()),
            ..Default::default()
        };
        let messages = vec![ChatMessage {
            role: "user".to_string(),
            content: Value::String("hello".to_string()),
            reasoning_content: None,
            anthropic_thinking_blocks: None,
            responses_reasoning: None,
            tool_calls: None,
            tool_call_id: None,
        }];
        let response = LlmClient::new(Client::new(), config)
            .stream_complete_with_callback_with_tools(&messages, None, |_delta, _reasoning| async {
                Ok::<(), anyhow::Error>(())
            })
            .await
            .expect("thinking-budget resend must not fail on Qwen4");

        assert_eq!(response.content, "ok after retry");
        let requests = state.requests.lock().expect("lock requests");
        assert_eq!(
            requests.len(),
            2,
            "one budget-aborted attempt plus one thinking-off resend"
        );
        assert_eq!(
            requests[0]["chat_template_kwargs"]["reasoning_effort"],
            "xhigh"
        );
        assert!(requests[0].get("reasoning_effort").is_none());
        assert!(
            requests[1].get("reasoning_effort").is_none(),
            "Qwen4 template rejects reasoning_effort=none"
        );
        assert!(requests[1]["chat_template_kwargs"]
            .get("reasoning_effort")
            .is_none());
        assert_eq!(requests[1]["enable_thinking"], Value::Bool(false));
        assert_eq!(
            requests[1]["chat_template_kwargs"]["enable_thinking"],
            Value::Bool(false)
        );
    }

    #[test]
    fn build_responses_payload_includes_reasoning_effort_when_configured() {
        let config = LlmModelConfig {
            enable: Some(true),
            provider: Some("openai".to_string()),
            api_mode: Some("responses".to_string()),
            base_url: Some("https://api.openai.com/v1".to_string()),
            api_key: Some("test-key".to_string()),
            model: Some("gpt-5.2".to_string()),
            temperature: Some(0.7),
            timeout_s: Some(15),
            max_rounds: Some(4),
            max_context: Some(16_384),
            max_output: Some(256),
            thinking_token_budget: None,
            support_vision: Some(false),
            support_hearing: Some(false),
            stream: Some(false),
            stream_include_usage: Some(false),
            history_compaction_ratio: None,
            tool_call_mode: Some("freeform_call".to_string()),
            reasoning_effort: Some("high".to_string()),
            model_type: Some("llm".to_string()),
            stop: None,
            mock_if_unconfigured: None,
            ..Default::default()
        };
        let client = LlmClient::new(Client::new(), config);
        let payload = client.build_request_payload(
            &[ChatMessage {
                role: "user".to_string(),
                content: Value::String("hello".to_string()),
                reasoning_content: None,
                anthropic_thinking_blocks: None,
                responses_reasoning: None,
                tool_calls: None,
                tool_call_id: None,
            }],
            false,
        );
        assert_eq!(payload["reasoning"]["effort"], "high");
        assert_eq!(payload["max_output_tokens"], 256);
        // OpenAI Responses 没有思考预算参数，预算由客户端硬上限兜底。
        assert!(payload.get("thinking_token_budget").is_none());
        assert!(payload.get("thinking_budget_tokens").is_none());
    }

    #[test]
    fn build_responses_payload_never_sends_none_effort_to_vllm_family() {
        let config = LlmModelConfig {
            enable: Some(true),
            provider: Some("vllm_ascend".to_string()),
            api_mode: Some("responses".to_string()),
            base_url: Some("http://10.0.0.8:8000/v1".to_string()),
            api_key: Some("EMPTY".to_string()),
            model: Some("Qwen/Qwen4-35B-A3B".to_string()),
            max_output: Some(256),
            tool_call_mode: Some("tool_call".to_string()),
            reasoning_effort: Some("none".to_string()),
            model_type: Some("llm".to_string()),
            ..Default::default()
        };
        let payload = LlmClient::new(Client::new(), config).build_request_payload(
            &[ChatMessage {
                role: "user".to_string(),
                content: Value::String("hello".to_string()),
                reasoning_content: None,
                anthropic_thinking_blocks: None,
                responses_reasoning: None,
                tool_calls: None,
                tool_call_id: None,
            }],
            false,
        );
        assert!(payload.get("reasoning").is_none());
        assert_eq!(payload["enable_thinking"], Value::Bool(false));
        assert_eq!(
            payload["chat_template_kwargs"]["enable_thinking"],
            Value::Bool(false)
        );
    }

    #[test]
    fn build_chat_payload_disables_thinking_for_qwen_compatible_requests() {
        let config = LlmModelConfig {
            enable: Some(true),
            provider: Some("qwen".to_string()),
            api_mode: Some("chat_completions".to_string()),
            base_url: Some("https://dashscope.aliyuncs.com/compatible-mode/v1".to_string()),
            api_key: Some("test-key".to_string()),
            model: Some("qwen3.5-32b".to_string()),
            temperature: Some(0.7),
            timeout_s: Some(15),
            max_rounds: Some(4),
            max_context: Some(16_384),
            max_output: Some(256),
            thinking_token_budget: None,
            support_vision: Some(false),
            support_hearing: Some(false),
            stream: Some(false),
            stream_include_usage: Some(false),
            history_compaction_ratio: None,
            tool_call_mode: Some("tool_call".to_string()),
            reasoning_effort: Some("disabled".to_string()),
            model_type: Some("llm".to_string()),
            stop: None,
            mock_if_unconfigured: None,
            ..Default::default()
        };
        let client = LlmClient::new(Client::new(), config);
        let payload = client.build_request_payload(
            &[ChatMessage {
                role: "user".to_string(),
                content: Value::String("hello".to_string()),
                reasoning_content: None,
                anthropic_thinking_blocks: None,
                responses_reasoning: None,
                tool_calls: None,
                tool_call_id: None,
            }],
            false,
        );

        assert!(payload.get("reasoning_effort").is_none());
        assert_eq!(payload["enable_thinking"], false);
        assert!(payload.get("chat_template_kwargs").is_none());
        assert!(payload.get("thinking_token_budget").is_none());
        assert!(payload.get("thinking_budget_tokens").is_none());
    }

    #[test]
    fn build_chat_payload_disables_thinking_for_local_vllm_requests() {
        let config = LlmModelConfig {
            enable: Some(true),
            provider: Some("openai_compatible".to_string()),
            api_mode: Some("chat_completions".to_string()),
            base_url: Some("http://127.0.0.1:8000/v1".to_string()),
            api_key: Some("test-key".to_string()),
            model: Some("Qwen/Qwen3-8B".to_string()),
            temperature: Some(0.7),
            timeout_s: Some(15),
            max_rounds: Some(4),
            max_context: Some(16_384),
            max_output: Some(256),
            thinking_token_budget: None,
            support_vision: Some(false),
            support_hearing: Some(false),
            stream: Some(false),
            stream_include_usage: Some(false),
            history_compaction_ratio: None,
            tool_call_mode: Some("tool_call".to_string()),
            reasoning_effort: Some("none".to_string()),
            model_type: Some("llm".to_string()),
            stop: None,
            mock_if_unconfigured: None,
            ..Default::default()
        };
        let client = LlmClient::new(Client::new(), config);
        let payload = client.build_request_payload(
            &[ChatMessage {
                role: "user".to_string(),
                content: Value::String("hello".to_string()),
                reasoning_content: None,
                anthropic_thinking_blocks: None,
                responses_reasoning: None,
                tool_calls: None,
                tool_call_id: None,
            }],
            false,
        );

        assert!(payload.get("reasoning_effort").is_none());
        assert_eq!(payload["enable_thinking"], false);
        assert_eq!(payload["chat_template_kwargs"]["enable_thinking"], false);
        assert!(payload.get("thinking_token_budget").is_none());
        assert!(payload.get("thinking_budget_tokens").is_none());
    }

    #[test]
    fn build_chat_payload_disables_thinking_for_remote_openai_compatible_requests() {
        let config = LlmModelConfig {
            enable: Some(true),
            provider: Some("openai_compatible".to_string()),
            api_mode: Some("chat_completions".to_string()),
            base_url: Some("https://dashscope.aliyuncs.com/compatible-mode/v1".to_string()),
            api_key: Some("test-key".to_string()),
            model: Some("qwen3.5-35b-a3b".to_string()),
            temperature: Some(0.7),
            timeout_s: Some(15),
            max_rounds: Some(4),
            max_context: Some(16_384),
            max_output: Some(256),
            thinking_token_budget: None,
            support_vision: Some(false),
            support_hearing: Some(false),
            stream: Some(false),
            stream_include_usage: Some(false),
            history_compaction_ratio: None,
            tool_call_mode: Some("tool_call".to_string()),
            reasoning_effort: Some("none".to_string()),
            model_type: Some("llm".to_string()),
            stop: None,
            mock_if_unconfigured: None,
            ..Default::default()
        };
        let client = LlmClient::new(Client::new(), config);
        let payload = client.build_request_payload(
            &[ChatMessage {
                role: "user".to_string(),
                content: Value::String("hello".to_string()),
                reasoning_content: None,
                anthropic_thinking_blocks: None,
                responses_reasoning: None,
                tool_calls: None,
                tool_call_id: None,
            }],
            false,
        );

        assert!(payload.get("reasoning_effort").is_none());
        assert_eq!(payload["enable_thinking"], false);
        assert_eq!(payload["chat_template_kwargs"]["enable_thinking"], false);
        assert!(payload.get("thinking_token_budget").is_none());
        assert!(payload.get("thinking_budget_tokens").is_none());
    }

    #[test]
    fn keeps_native_tool_streaming_for_private_openai_compatible_backends() {
        let config = LlmModelConfig {
            provider: Some("openai_compatible".to_string()),
            base_url: Some("http://192.168.1.88:8000/v1".to_string()),
            ..Default::default()
        };

        assert!(!should_disable_streaming_for_native_tools(&config, true));
        assert!(!should_disable_streaming_for_native_tools(&config, false));
    }

    #[test]
    fn keeps_native_tool_streaming_for_public_openai_compatible_backends() {
        let config = LlmModelConfig {
            provider: Some("openai_compatible".to_string()),
            base_url: Some("https://api.openrouter.ai/v1".to_string()),
            ..Default::default()
        };

        assert!(!should_disable_streaming_for_native_tools(&config, true));
    }

    #[test]
    fn keeps_native_tool_streaming_for_vllm_ascend_provider_until_retry_recovery() {
        let config = LlmModelConfig {
            provider: Some("vllm_ascend".to_string()),
            base_url: Some("http://10.0.0.8:8000/v1".to_string()),
            ..Default::default()
        };

        assert!(!should_disable_streaming_for_native_tools(&config, true));
    }

    #[test]
    fn keeps_native_tool_streaming_for_official_openai_provider() {
        let config = LlmModelConfig {
            provider: Some("openai".to_string()),
            base_url: Some("https://api.openai.com/v1".to_string()),
            ..Default::default()
        };

        assert!(!should_disable_streaming_for_native_tools(&config, true));
    }

    #[test]
    fn build_responses_payload_keeps_openai_disable_thinking_standard_only() {
        let config = LlmModelConfig {
            enable: Some(true),
            provider: Some("openai".to_string()),
            api_mode: Some("responses".to_string()),
            base_url: Some("https://api.openai.com/v1".to_string()),
            api_key: Some("test-key".to_string()),
            model: Some("gpt-5.2".to_string()),
            temperature: Some(0.7),
            timeout_s: Some(15),
            max_rounds: Some(4),
            max_context: Some(16_384),
            max_output: Some(256),
            thinking_token_budget: None,
            support_vision: Some(false),
            support_hearing: Some(false),
            stream: Some(false),
            stream_include_usage: Some(false),
            history_compaction_ratio: None,
            tool_call_mode: Some("freeform_call".to_string()),
            reasoning_effort: Some("disabled".to_string()),
            model_type: Some("llm".to_string()),
            stop: None,
            mock_if_unconfigured: None,
            ..Default::default()
        };
        let client = LlmClient::new(Client::new(), config);
        let payload = client.build_request_payload(
            &[ChatMessage {
                role: "user".to_string(),
                content: Value::String("hello".to_string()),
                reasoning_content: None,
                anthropic_thinking_blocks: None,
                responses_reasoning: None,
                tool_calls: None,
                tool_call_id: None,
            }],
            false,
        );

        assert_eq!(payload["reasoning"]["effort"], "none");
        assert!(payload.get("enable_thinking").is_none());
        assert!(payload.get("chat_template_kwargs").is_none());
        assert!(payload.get("thinking_token_budget").is_none());
        assert!(payload.get("thinking_budget_tokens").is_none());
    }

    #[test]
    fn build_chat_payload_uses_global_defaults_when_max_output_is_unset() {
        let config = LlmModelConfig {
            enable: Some(true),
            provider: Some("openai_compatible".to_string()),
            api_mode: Some("chat_completions".to_string()),
            base_url: Some("http://127.0.0.1:18000/v1".to_string()),
            api_key: Some("test-key".to_string()),
            model: Some("test-model".to_string()),
            temperature: Some(0.7),
            timeout_s: Some(15),
            max_rounds: Some(4),
            max_context: Some(16_384),
            max_output: None,
            thinking_token_budget: None,
            support_vision: Some(false),
            support_hearing: Some(false),
            stream: Some(false),
            stream_include_usage: Some(false),
            history_compaction_ratio: None,
            tool_call_mode: Some("tool_call".to_string()),
            reasoning_effort: None,
            model_type: Some("llm".to_string()),
            stop: None,
            mock_if_unconfigured: None,
            ..Default::default()
        };
        let client = LlmClient::new(Client::new(), config);
        let payload = client.build_request_payload(
            &[ChatMessage {
                role: "user".to_string(),
                content: Value::String("hello".to_string()),
                reasoning_content: None,
                anthropic_thinking_blocks: None,
                responses_reasoning: None,
                tool_calls: None,
                tool_call_id: None,
            }],
            false,
        );

        assert_eq!(payload["max_tokens"], 8_192);
        assert_eq!(payload["thinking_token_budget"], 2_048);
        assert_eq!(payload["thinking_budget_tokens"], 2_048);
    }

    #[test]
    fn build_anthropic_payload_does_not_include_thinking_budget_fields() {
        let config = LlmModelConfig {
            enable: Some(true),
            provider: Some("anthropic".to_string()),
            api_mode: None,
            base_url: Some("https://api.anthropic.com/v1".to_string()),
            api_key: Some("sk-test".to_string()),
            model: Some("claude-sonnet-4-5-20250929".to_string()),
            temperature: Some(0.7),
            timeout_s: Some(15),
            max_rounds: Some(4),
            max_context: Some(16_384),
            max_output: None,
            thinking_token_budget: None,
            support_vision: Some(false),
            support_hearing: Some(false),
            stream: Some(false),
            stream_include_usage: Some(false),
            history_compaction_ratio: None,
            tool_call_mode: Some("function_call".to_string()),
            reasoning_effort: None,
            model_type: Some("llm".to_string()),
            stop: None,
            mock_if_unconfigured: None,
            ..Default::default()
        };
        let client = LlmClient::new(Client::new(), config);
        let payload = client.build_request_payload(
            &[ChatMessage {
                role: "user".to_string(),
                content: Value::String("hello".to_string()),
                reasoning_content: None,
                anthropic_thinking_blocks: None,
                responses_reasoning: None,
                tool_calls: None,
                tool_call_id: None,
            }],
            false,
        );

        assert!(payload.get("thinking_token_budget").is_none());
        assert!(payload.get("thinking_budget_tokens").is_none());
        assert_eq!(payload["max_tokens"], 8_192);
    }

    fn provider_test_config(provider: &str) -> LlmModelConfig {
        LlmModelConfig {
            enable: Some(true),
            provider: Some(provider.to_string()),
            model: Some("test-model".to_string()),
            temperature: Some(0.7),
            stream: Some(false),
            stream_include_usage: Some(false),
            model_type: Some("llm".to_string()),
            ..Default::default()
        }
    }

    fn cache_control_count(value: &Value) -> usize {
        match value {
            Value::Object(map) => map
                .iter()
                .map(|(key, value)| {
                    usize::from(key == "cache_control") + cache_control_count(value)
                })
                .sum(),
            Value::Array(items) => items.iter().map(cache_control_count).sum(),
            _ => 0,
        }
    }

    fn prompt_cache_messages() -> Vec<ChatMessage> {
        vec![
            ChatMessage {
                role: "system".to_string(),
                content: Value::String("You are a test assistant.".to_string()),
                reasoning_content: None,
                anthropic_thinking_blocks: None,
                responses_reasoning: None,
                tool_calls: None,
                tool_call_id: None,
            },
            ChatMessage {
                role: "user".to_string(),
                content: Value::String("list files".to_string()),
                reasoning_content: None,
                anthropic_thinking_blocks: None,
                responses_reasoning: None,
                tool_calls: None,
                tool_call_id: None,
            },
            ChatMessage {
                role: "assistant".to_string(),
                content: Value::String(String::new()),
                reasoning_content: None,
                anthropic_thinking_blocks: None,
                responses_reasoning: None,
                tool_calls: Some(json!([{
                    "id": "call_1",
                    "type": "function",
                    "function": { "name": "list_files", "arguments": "{\"path\":\".\"}" }
                }])),
                tool_call_id: None,
            },
            ChatMessage {
                role: "tool".to_string(),
                content: Value::String("[\"src\",\"Cargo.toml\"]".to_string()),
                reasoning_content: None,
                anthropic_thinking_blocks: None,
                responses_reasoning: None,
                tool_calls: None,
                tool_call_id: Some("call_1".to_string()),
            },
        ]
    }

    fn prompt_cache_tools() -> Vec<Value> {
        vec![
            json!({
                "type": "function",
                "function": {
                    "name": "list_files",
                    "description": "List files under a path",
                    "parameters": { "type": "object", "properties": {} }
                }
            }),
            json!({
                "type": "function",
                "function": {
                    "name": "read_file",
                    "description": "Read a file",
                    "parameters": { "type": "object", "properties": {} }
                }
            }),
        ]
    }

    #[test]
    fn build_anthropic_payload_marks_three_prompt_cache_breakpoints() {
        let client = LlmClient::new(Client::new(), provider_test_config("anthropic"));
        let messages = prompt_cache_messages();
        let tools = prompt_cache_tools();
        let payload =
            client.build_request_payload_with_tools(&messages, false, Some(tools.as_slice()));

        // 断点 1：最后一个 tool 定义。
        let tool_breakpoints = payload["tools"]
            .as_array()
            .expect("tools")
            .iter()
            .filter(|tool| tool.get("cache_control").is_some())
            .count();
        assert_eq!(tool_breakpoints, 1);
        assert_eq!(
            payload["tools"][1]["cache_control"],
            json!({ "type": "ephemeral" })
        );
        assert!(payload["tools"][0].get("cache_control").is_none());

        // 断点 2：system 由字符串转成带断点的 text 块数组。
        assert_eq!(payload["system"][0]["type"], "text");
        assert_eq!(payload["system"][0]["text"], "You are a test assistant.");
        assert_eq!(
            payload["system"][0]["cache_control"],
            json!({ "type": "ephemeral" })
        );

        // 断点 3：最后一条消息（tool_result）的最后一个块。
        let messages_json = payload["messages"].as_array().expect("messages");
        let last_blocks = messages_json
            .last()
            .and_then(|message| message["content"].as_array())
            .expect("last message blocks");
        assert_eq!(last_blocks[0]["type"], "tool_result");
        assert_eq!(last_blocks[0]["tool_use_id"], "call_1");
        assert_eq!(
            last_blocks[0]["cache_control"],
            json!({ "type": "ephemeral" })
        );
        assert_eq!(last_blocks[0]["content"], "[\"src\",\"Cargo.toml\"]");

        // Anthropic 上限 4 个断点，这里恰好 3 个，且没有重复挂载。
        assert_eq!(cache_control_count(&payload), 3);
    }

    #[test]
    fn apply_anthropic_prompt_cache_is_idempotent() {
        let client = LlmClient::new(Client::new(), provider_test_config("anthropic"));
        let messages = prompt_cache_messages();
        let tools = prompt_cache_tools();
        let mut payload =
            client.build_request_payload_with_tools(&messages, false, Some(tools.as_slice()));
        let once = payload.clone();

        apply_anthropic_prompt_cache(&mut payload);
        apply_anthropic_prompt_cache(&mut payload);

        // 重复调用不改变结构：不嵌套数组、不重复字段、断点仍为 3 个。
        assert_eq!(payload, once);
        assert_eq!(cache_control_count(&payload), 3);
        assert_eq!(
            payload["system"],
            json!([{
                "type": "text",
                "text": "You are a test assistant.",
                "cache_control": { "type": "ephemeral" },
            }])
        );
    }

    #[test]
    fn non_anthropic_payload_contains_no_cache_control() {
        let messages = prompt_cache_messages();
        let tools = prompt_cache_tools();
        // provider=deepseek 默认走 Anthropic Messages（cache_control 断点），
        // 其 OpenAI 兼容入口用 openai_compatible 配置，不在本组断言内。
        for provider in ["openai_compatible", "qwen", "vllm"] {
            let client = LlmClient::new(Client::new(), provider_test_config(provider));
            let payload =
                client.build_request_payload_with_tools(&messages, false, Some(tools.as_slice()));
            let serialized = serde_json::to_string(&payload).expect("serialize payload");
            assert!(
                !serialized.contains("cache_control"),
                "{provider} 请求体不应包含缓存断点：{serialized}"
            );
            // system 仍按 OpenAI 风格保留为普通消息，没有被 Anthropic 分支改写。
            assert!(
                payload["messages"][0]["content"].is_string(),
                "{provider} 消息内容不应被转成分块数组"
            );
        }
    }

    #[test]
    fn anthropic_prompt_cache_skips_empty_sections() {
        let client = LlmClient::new(Client::new(), provider_test_config("anthropic"));
        let payload = client.build_request_payload(
            &[ChatMessage {
                role: "user".to_string(),
                content: Value::String("hello".to_string()),
                reasoning_content: None,
                anthropic_thinking_blocks: None,
                responses_reasoning: None,
                tool_calls: None,
                tool_call_id: None,
            }],
            false,
        );

        assert!(payload.get("system").is_none());
        assert!(payload.get("tools").is_none());
        // 只有消息尾部的 1 个断点。
        assert_eq!(cache_control_count(&payload), 1);
        assert_eq!(
            payload["messages"][0]["content"][0]["cache_control"],
            json!({ "type": "ephemeral" })
        );

        // 空 system / 空 tools / 空 messages 一律不加断点。
        let mut empty = json!({ "system": "", "tools": [], "messages": [] });
        let before = empty.clone();
        apply_anthropic_prompt_cache(&mut empty);
        assert_eq!(empty, before);
    }

    #[test]
    fn anthropic_prompt_cache_handles_system_array_and_string_content() {
        let mut payload = json!({
            "system": [
                { "type": "text", "text": "first" },
                { "type": "text", "text": "second" }
            ],
            "messages": [
                { "role": "user", "content": "plain text" }
            ]
        });
        apply_anthropic_prompt_cache(&mut payload);

        assert!(payload["system"][0].get("cache_control").is_none());
        assert_eq!(
            payload["system"][1]["cache_control"],
            json!({ "type": "ephemeral" })
        );
        assert_eq!(
            payload["messages"][0]["content"],
            json!([{
                "type": "text",
                "text": "plain text",
                "cache_control": { "type": "ephemeral" },
            }])
        );
        assert_eq!(cache_control_count(&payload), 2);
    }

    #[test]
    fn resolve_tool_call_mode_defaults_by_provider() {
        let mut config = LlmModelConfig {
            enable: Some(true),
            provider: Some("openai".to_string()),
            api_mode: None,
            base_url: None,
            api_key: None,
            model: Some("gpt-4.1".to_string()),
            temperature: None,
            timeout_s: None,
            max_rounds: None,
            max_context: None,
            max_output: None,
            thinking_token_budget: None,
            support_vision: None,
            support_hearing: None,
            stream: Some(true),
            stream_include_usage: Some(true),
            history_compaction_ratio: None,
            tool_call_mode: None,
            reasoning_effort: None,
            model_type: Some("llm".to_string()),
            stop: None,
            mock_if_unconfigured: None,
            ..Default::default()
        };
        assert_eq!(resolve_tool_call_mode(&config), ToolCallMode::FreeformCall);

        config.provider = Some("openai_compatible".to_string());
        assert_eq!(resolve_tool_call_mode(&config), ToolCallMode::FunctionCall);
    }

    #[test]
    fn resolve_openai_api_mode_defaults_to_responses_for_gpt5_on_openai_provider() {
        let config = LlmModelConfig {
            enable: Some(true),
            provider: Some("openai".to_string()),
            api_mode: None,
            base_url: Some("https://api.openai.com/v1".to_string()),
            api_key: Some("test-key".to_string()),
            model: Some("gpt-5.2".to_string()),
            temperature: None,
            timeout_s: None,
            max_rounds: None,
            max_context: None,
            max_output: None,
            thinking_token_budget: None,
            support_vision: None,
            support_hearing: None,
            stream: Some(true),
            stream_include_usage: Some(true),
            history_compaction_ratio: None,
            tool_call_mode: Some("tool_call".to_string()),
            reasoning_effort: None,
            model_type: Some("llm".to_string()),
            stop: None,
            mock_if_unconfigured: None,
            ..Default::default()
        };
        assert_eq!(resolve_openai_api_mode(&config), OpenAiApiMode::Responses);
    }

    #[test]
    fn normalize_usage_excludes_reasoning_tokens_from_output() {
        let usage = normalize_usage(Some(&json!({
            "input_tokens": 120,
            "output_tokens": 80,
            "total_tokens": 200,
            "output_tokens_details": {
                "reasoning_tokens": 30
            }
        })))
        .expect("usage should be parsed");
        assert_eq!(usage.input, 120);
        assert_eq!(usage.output, 50);
        assert_eq!(usage.total, 200);
    }

    #[test]
    fn normalize_usage_estimates_total_with_raw_output_when_missing_total() {
        let usage = normalize_usage(Some(&json!({
            "prompt_tokens": 20,
            "completion_tokens": 14,
            "completion_tokens_details": {
                "reasoning_tokens": 4
            }
        })))
        .expect("usage should be parsed");
        assert_eq!(usage.input, 20);
        assert_eq!(usage.output, 10);
        assert_eq!(usage.total, 34);
    }
}
