use crate::config::LlmModelConfig;
use crate::services::virtual_llm::VIRTUAL_REPLAY_PROVIDER;
use reqwest::header::HeaderMap;
use serde::Serialize;
use url::Url;

use super::{
    build_headers, OpenAiApiMode, DEFAULT_ANTHROPIC_BASE_URL, DEFAULT_CEREBRAS_BASE_URL,
    DEFAULT_DEEPINFRA_BASE_URL, DEFAULT_DEEPSEEK_BASE_URL, DEFAULT_FIREWORKS_BASE_URL,
    DEFAULT_GOOGLE_BASE_URL, DEFAULT_GOOGLE_VERTEX_BASE_URL, DEFAULT_GROQ_BASE_URL,
    DEFAULT_GUFO_BASE_URL, DEFAULT_LMSTUDIO_BASE_URL, DEFAULT_MINIMAX_BASE_URL,
    DEFAULT_MISTRAL_BASE_URL, DEFAULT_MOONSHOT_BASE_URL, DEFAULT_NVIDIA_BASE_URL,
    DEFAULT_OLLAMA_BASE_URL, DEFAULT_OPENAI_BASE_URL, DEFAULT_OPENROUTER_BASE_URL,
    DEFAULT_PERPLEXITY_BASE_URL, DEFAULT_QWEN_BASE_URL, DEFAULT_SILICONFLOW_BASE_URL,
    DEFAULT_TOGETHER_BASE_URL, DEFAULT_VLLM_OMNI_BASE_URL, DEFAULT_WHISPER_CPP_BASE_URL,
    DEFAULT_XAI_BASE_URL, DEFAULT_ZAI_BASE_URL, DEFAULT_LAYA_BASE_URL, MESSAGES_RESOURCE,
    OPENAI_COMPAT_RESOURCE_SUFFIXES,
};

pub fn normalize_provider(provider: Option<&str>) -> String {
    let raw = provider.unwrap_or("openai_compatible").trim();
    if raw.is_empty() {
        return "openai_compatible".to_string();
    }
    let normalized = raw.trim().to_ascii_lowercase().replace(['-', ' '], "_");
    match normalized.as_str() {
        "openai_compat" => "openai_compatible".to_string(),
        "openai_native" => "openai".to_string(),
        "openai" => "openai".to_string(),
        "openai_compatible" => "openai_compatible".to_string(),
        "anthropic" => "anthropic".to_string(),
        "google_vertex" | "vertex" | "googlevertex" => "google_vertex".to_string(),
        "google" | "gemini" => "google".to_string(),
        "claude" => "anthropic".to_string(),
        "anthropic_api" => "anthropic".to_string(),
        "deepseek_messages" | "deepseek_anthropic" => "deepseek".to_string(),
        "openrouter" => "openrouter".to_string(),
        "silicon_flow" => "siliconflow".to_string(),
        "siliconflow" => "siliconflow".to_string(),
        "deepseek" => "deepseek".to_string(),
        "moonshot" => "moonshot".to_string(),
        "kimi" => "moonshot".to_string(),
        "dashscope" => "qwen".to_string(),
        "qwen" => "qwen".to_string(),
        "groq" => "groq".to_string(),
        "mistral" => "mistral".to_string(),
        "together" => "together".to_string(),
        "zai" | "zhipu" | "glm" => "zai".to_string(),
        "minimax" => "minimax".to_string(),
        "xai" | "grok" => "xai".to_string(),
        "cerebras" => "cerebras".to_string(),
        "deepinfra" => "deepinfra".to_string(),
        "fireworks" | "fireworks_ai" => "fireworks".to_string(),
        "nvidia" | "nvidia_nim" => "nvidia".to_string(),
        "perplexity" => "perplexity".to_string(),
        "vllm_omni" => "vllm_omni".to_string(),
        "laya" | "laya_serve" | "laya-serve" => "laya".to_string(),
        "vllmomni" => "vllm_omni".to_string(),
        "vllm_omni_api" => "vllm_omni".to_string(),
        "gufo" => "gufo".to_string(),
        "whisper_cpp" => "whisper_cpp".to_string(),
        "whispercpp" => "whisper_cpp".to_string(),
        "ollama" => "ollama".to_string(),
        "lm_studio" => "lmstudio".to_string(),
        "lmstudio" => "lmstudio".to_string(),
        "wunder_cloud" | "cloud" | "wundercloud" => {
            crate::services::cloud::CLOUD_PROVIDER.to_string()
        }
        "virtual"
        | "virtual_llm"
        | "virtual_model"
        | "replay"
        | "jsonl_replay"
        | "mock_replay"
        | VIRTUAL_REPLAY_PROVIDER => VIRTUAL_REPLAY_PROVIDER.to_string(),
        other => other.to_string(),
    }
}

pub(super) fn should_strip_openai_tool_schema(provider: Option<&str>) -> bool {
    normalize_provider(provider) == "openai"
}

pub fn uses_anthropic_messages(config: &LlmModelConfig) -> bool {
    matches!(
        normalize_provider(config.provider.as_deref()).as_str(),
        "anthropic" | "deepseek"
    )
}

pub fn uses_deepseek_messages(config: &LlmModelConfig) -> bool {
    normalize_provider(config.provider.as_deref()) == "deepseek"
}

/// Provider presets for configuration UIs: normalized provider key plus its
/// default base URL. `provider_default_base_url` reads from this list so the
/// presets and URL resolution cannot drift apart.
pub const PROVIDER_PRESETS: &[(&str, &str)] = &[
    ("openai", DEFAULT_OPENAI_BASE_URL),
    ("anthropic", DEFAULT_ANTHROPIC_BASE_URL),
    ("google", DEFAULT_GOOGLE_BASE_URL),
    ("google_vertex", DEFAULT_GOOGLE_VERTEX_BASE_URL),
    ("openai_compatible", ""),
    ("openrouter", DEFAULT_OPENROUTER_BASE_URL),
    ("siliconflow", DEFAULT_SILICONFLOW_BASE_URL),
    ("deepseek", DEFAULT_DEEPSEEK_BASE_URL),
    ("moonshot", DEFAULT_MOONSHOT_BASE_URL),
    ("qwen", DEFAULT_QWEN_BASE_URL),
    ("groq", DEFAULT_GROQ_BASE_URL),
    ("mistral", DEFAULT_MISTRAL_BASE_URL),
    ("together", DEFAULT_TOGETHER_BASE_URL),
    ("zai", DEFAULT_ZAI_BASE_URL),
    ("minimax", DEFAULT_MINIMAX_BASE_URL),
    ("xai", DEFAULT_XAI_BASE_URL),
    ("cerebras", DEFAULT_CEREBRAS_BASE_URL),
    ("deepinfra", DEFAULT_DEEPINFRA_BASE_URL),
    ("fireworks", DEFAULT_FIREWORKS_BASE_URL),
    ("nvidia", DEFAULT_NVIDIA_BASE_URL),
    ("perplexity", DEFAULT_PERPLEXITY_BASE_URL),
    ("vllm_omni", DEFAULT_VLLM_OMNI_BASE_URL),
    ("laya", DEFAULT_LAYA_BASE_URL),
    ("gufo", DEFAULT_GUFO_BASE_URL),
    ("whisper_cpp", DEFAULT_WHISPER_CPP_BASE_URL),
    ("ollama", DEFAULT_OLLAMA_BASE_URL),
    ("lmstudio", DEFAULT_LMSTUDIO_BASE_URL),
];

/// A user-facing model choice. `source` is `preset`, `remote`, or
/// `preset+remote` when both sources returned the same id.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ModelCandidate {
    pub model: String,
    pub label: String,
    pub source: String,
    pub api_mode: String,
    pub tool_call_mode: String,
    pub reasoning_effort: Option<String>,
    pub support_vision: bool,
}

const OPENAI_MODELS: &[&str] = &[
    "gpt-6.2-astra",
    "gpt-6.2-sol",
    "gpt-6.1-terra",
    "gpt-6.1-sol",
    "gpt-6-sol",
    "gpt-6-astra",
    "gpt-6-luna",
    "gpt-6-cyber",
    "gpt-5.6",
    "gpt-5.6-terra",
    "gpt-5.6-sol",
    "gpt-5.6-luna",
    "gpt-5.6-cyber",
    "gpt-5.5-pro",
    "gpt-5.5",
    "gpt-5.4-pro",
    "gpt-5.4",
    "gpt-5.4-mini",
    "gpt-5.2-pro",
    "gpt-5.2",
    "chat-latest",
];
const ANTHROPIC_MODELS: &[&str] = &[
    "claude-fable-5-2",
    "claude-opus-5-5",
    "claude-haiku-5-5",
    "claude-sonnet-5-5",
    "claude-fable-5-1",
    "claude-opus-5",
    "claude-sonnet-5",
    "claude-fable-5",
    "claude-opus-4-8",
    "claude-opus-4-7",
    "claude-sonnet-4-6",
    "claude-opus-4-6",
    "claude-haiku-4-5",
    "claude-haiku-4-5-20251001",
];
const OPENROUTER_MODELS: &[&str] = &[
    "openai/gpt-6.2-astra",
    "openai/gpt-6.2-sol",
    "openai/gpt-6.1-terra",
    "anthropic/claude-sonnet-5.5",
    "google/gemini-4-neon",
    "qwen/qwen4-max",
    "deepseek/deepseek-v4.1-flash-1017",
    "moonshotai/kimi-k3.1-pro",
];
const DEEPSEEK_MODELS: &[&str] = &["deepseek-flash", "deepseek-v4-pro"];
const QWEN_MODELS: &[&str] = &[
    "qwen4-max",
    "qwen3.8-max",
    "qwen3.8-flash",
    "qwen3.8-omni-flash",
    "qwen3.7-max",
    "qwen3.7-flash",
    "qwen3.7-plus",
    "qwen3.6-flash",
    "qwen3.6-plus",
    "qwen3.5-flash",
    "qwen3.5-122b-a10b",
    "qwen-plus",
    "qwen-flash",
];
const MOONSHOT_MODELS: &[&str] = &["kimi-k3.1-pro", "kimi-k3.1-pro-highspeed", "kimi-k3"];
const GROQ_MODELS: &[&str] = &[
    "openai/gpt-oss-safeguard-20b",
    "openai/gpt-oss-120b",
    "openai/gpt-oss-20b",
    "qwen/qwen3.8-27b",
];
const MISTRAL_MODELS: &[&str] = &[
    "mistral-large-4",
    "mistral-small-2603",
    "mistral-large-latest",
    "mistral-small-latest",
    "codestral-2508",
    "codestral-latest",
    "ministral-8b-latest",
    "ministral-14b-latest",
    "ministral-3b-latest",
];
const TOGETHER_MODELS: &[&str] = &[
    "Qwen/Qwen4-Max",
    "deepseek-ai/DeepSeek-V4.1-Flash-1017",
    "deepseek-ai/DeepSeek-V4.1-Flash-1017-fast",
    "moonshotai/Kimi-K3.1-Pro",
    "Qwen/Qwen3.8-Flash",
    "zai-org/GLM-5.3-Flash",
];
const SILICONFLOW_MODELS: &[&str] = &[
    "deepseek-ai/DeepSeek-V4-Pro",
    "deepseek-ai/DeepSeek-V4-Flash",
    "deepseek-ai/DeepSeek-V4-Flash-Vision-Exp",
    "deepseek-ai/DeepSeek-V4-Pro-0813",
    "Qwen/Qwen3.8-2.4T-A95B",
    "Qwen/Qwen3.6-35B-A3B",
    "Qwen/Qwen3.6-27B",
    "zai-org/GLM-5.3-Flash",
    "zai-org/GLM-5.3",
    "moonshotai/Kimi-K3",
];
const OLLAMA_MODELS: &[&str] = &[
    "deepseek-v4.1-flash",
    "deepseek-v4.1-flash:1017",
    "kimi-k3.1-pro",
    "glm-5.3-flash",
    "glm-5.3",
    "mistral-large-4",
    "gpt-oss:120b",
    "gpt-oss:20b",
];
const GOOGLE_MODELS: &[&str] = &[
    "gemini-4-neon",
    "gemini-4-hydrogen",
    "gemini-4-carbon",
    "gemini-3.8-flash",
];
const ZAI_MODELS: &[&str] = &[
    "glm-5.3-flashx-legal",
    "glm-5.3-flashx",
    "glm-5.3-flash",
    "glm-5.3",
];
const MINIMAX_MODELS: &[&str] = &["MiniMax-M3.1-Flash", "MiniMax-M3"];
const XAI_MODELS: &[&str] = &["grok-4.7", "grok-4.6", "grok-4.5", "grok-4.3"];
const CEREBRAS_MODELS: &[&str] = &["qwen-3.8-27b", "gpt-oss-120b"];
const DEEPINFRA_MODELS: &[&str] = &[
    "Qwen/Qwen4-Max",
    "deepseek-ai/DeepSeek-V4.1-Flash-1017",
    "moonshotai/Kimi-K3.1-Pro",
];
const FIREWORKS_MODELS: &[&str] = &[];
const NVIDIA_MODELS: &[&str] = &[
    "nvidia/nemotron-3.5-super-vl-120b-a12b",
    "minimaxai/minimax-m3.1-flash",
    "z-ai/glm-5.3-flash",
];
const PERPLEXITY_MODELS: &[&str] = &[];

pub fn model_candidates_for_provider(provider: &str) -> Vec<ModelCandidate> {
    let provider = normalize_provider(Some(provider));
    let models = match provider.as_str() {
        "openai" => OPENAI_MODELS,
        "anthropic" => ANTHROPIC_MODELS,
        "openrouter" => OPENROUTER_MODELS,
        "deepseek" => DEEPSEEK_MODELS,
        "qwen" => QWEN_MODELS,
        "moonshot" => MOONSHOT_MODELS,
        "groq" => GROQ_MODELS,
        "mistral" => MISTRAL_MODELS,
        "together" => TOGETHER_MODELS,
        "siliconflow" => SILICONFLOW_MODELS,
        "ollama" => OLLAMA_MODELS,
        "google" | "google_vertex" => GOOGLE_MODELS,
        "zai" => ZAI_MODELS,
        "minimax" => MINIMAX_MODELS,
        "xai" => XAI_MODELS,
        "cerebras" => CEREBRAS_MODELS,
        "deepinfra" => DEEPINFRA_MODELS,
        "fireworks" => FIREWORKS_MODELS,
        "nvidia" => NVIDIA_MODELS,
        "perplexity" => PERPLEXITY_MODELS,
        _ => &[],
    };
    models
        .iter()
        .map(|model| model_candidate_for(&provider, model, "preset"))
        .collect()
}

pub fn model_candidate_for(provider: &str, model: &str, source: &str) -> ModelCandidate {
    let provider = normalize_provider(Some(provider));
    let responses_provider = matches!(
        provider.as_str(),
        "openai" | "openai_compatible" | crate::services::cloud::CLOUD_PROVIDER
    );
    // `api_mode` 只描述 OpenAI 兼容端点的请求形态；DeepSeek 的 Anthropic
    // Messages 协议由 provider 决定（`uses_anthropic_messages`），不能把
    // `messages` 当成候选默认值写回配置，否则保存校验会拒绝它。
    let api_mode = if responses_provider && is_openai_responses_model(Some(model)) {
        "responses"
    } else {
        "chat_completions"
    };
    ModelCandidate {
        model: model.trim().to_string(),
        label: model.trim().to_string(),
        source: source.to_string(),
        api_mode: api_mode.to_string(),
        tool_call_mode: if api_mode == "responses" {
            "freeform_call"
        } else {
            "function_call"
        }
        .to_string(),
        reasoning_effort: None,
        support_vision: true,
    }
}

pub fn merge_model_candidates(
    provider: &str,
    presets: Vec<ModelCandidate>,
    remote_models: impl IntoIterator<Item = String>,
) -> Vec<ModelCandidate> {
    let mut merged = presets;
    for model in remote_models {
        let candidate = model_candidate_for(provider, &model, "remote");
        if let Some(existing) = merged.iter_mut().find(|item| {
            item.model
                .trim()
                .eq_ignore_ascii_case(candidate.model.trim())
        }) {
            existing.source = "preset+remote".to_string();
        } else {
            merged.push(candidate);
        }
    }
    merged
}

pub fn provider_default_base_url(provider: &str) -> Option<&'static str> {
    match provider {
        "openai" => Some(DEFAULT_OPENAI_BASE_URL),
        "anthropic" => Some(DEFAULT_ANTHROPIC_BASE_URL),
        "openrouter" => Some(DEFAULT_OPENROUTER_BASE_URL),
        "siliconflow" => Some(DEFAULT_SILICONFLOW_BASE_URL),
        "deepseek" => Some(DEFAULT_DEEPSEEK_BASE_URL),
        "moonshot" => Some(DEFAULT_MOONSHOT_BASE_URL),
        "qwen" => Some(DEFAULT_QWEN_BASE_URL),
        "groq" => Some(DEFAULT_GROQ_BASE_URL),
        "mistral" => Some(DEFAULT_MISTRAL_BASE_URL),
        "together" => Some(DEFAULT_TOGETHER_BASE_URL),
        "vllm_omni" => Some(DEFAULT_VLLM_OMNI_BASE_URL),
        "laya" => Some(DEFAULT_LAYA_BASE_URL),
        "gufo" => Some(DEFAULT_GUFO_BASE_URL),
        "whisper_cpp" => Some(DEFAULT_WHISPER_CPP_BASE_URL),
        "ollama" => Some(DEFAULT_OLLAMA_BASE_URL),
        "lmstudio" => Some(DEFAULT_LMSTUDIO_BASE_URL),
        "google" => Some(DEFAULT_GOOGLE_BASE_URL),
        "google_vertex" => Some(DEFAULT_GOOGLE_VERTEX_BASE_URL),
        "zai" => Some(DEFAULT_ZAI_BASE_URL),
        "minimax" => Some(DEFAULT_MINIMAX_BASE_URL),
        "xai" => Some(DEFAULT_XAI_BASE_URL),
        "cerebras" => Some(DEFAULT_CEREBRAS_BASE_URL),
        "deepinfra" => Some(DEFAULT_DEEPINFRA_BASE_URL),
        "fireworks" => Some(DEFAULT_FIREWORKS_BASE_URL),
        "nvidia" => Some(DEFAULT_NVIDIA_BASE_URL),
        "perplexity" => Some(DEFAULT_PERPLEXITY_BASE_URL),
        _ => None,
    }
}

pub fn is_openai_compatible_provider(provider: &str) -> bool {
    let normalized = normalize_provider(Some(provider));
    if normalized == "anthropic" {
        return false;
    }
    // 决策模型（Laya）只提供 /v1/systemone，不是 OpenAI 兼容对话端点。
    if normalized == "laya" {
        return false;
    }
    if normalized == "openai_compatible" {
        return true;
    }
    // The wunder cloud channel is an OpenAI-compatible proxy by contract; it
    // intentionally has no provider preset because its base URL comes from the
    // login session, not from a preset table.
    if normalized == crate::services::cloud::CLOUD_PROVIDER {
        return true;
    }
    provider_default_base_url(&normalized).is_some()
}

pub fn supports_model_discovery(provider: &str) -> bool {
    let normalized = normalize_provider(Some(provider));
    normalized == "anthropic" || is_openai_compatible_provider(&normalized)
}

#[cfg(test)]
mod provider_preset_tests {
    use super::*;

    #[test]
    fn presets_stay_in_sync_with_url_resolution() {
        for (provider, url) in PROVIDER_PRESETS {
            assert_eq!(normalize_provider(Some(provider)), *provider);
            if url.is_empty() {
                assert_eq!(provider_default_base_url(provider), None);
            } else {
                assert_eq!(provider_default_base_url(provider), Some(*url));
            }
        }
    }

    #[test]
    fn model_candidates_merge_case_insensitively_and_sync_responses_mode() {
        let presets = vec![model_candidate_for(
            "openai_compatible",
            "gpt-6.2-sol",
            "preset",
        )];
        let merged = merge_model_candidates(
            "openai_compatible",
            presets,
            ["GPT-6.2-SOL".to_string(), "custom-model".to_string()],
        );
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].source, "preset+remote");
        assert_eq!(merged[0].api_mode, "responses");
        assert_eq!(merged[0].tool_call_mode, "freeform_call");
        assert_eq!(merged[1].tool_call_mode, "function_call");
    }

    #[test]
    fn openrouter_gpt_stays_on_chat_completions() {
        let candidate = model_candidate_for("openrouter", "openai/gpt-5.5", "preset");
        assert_eq!(candidate.api_mode, "chat_completions");
        assert_eq!(candidate.tool_call_mode, "function_call");
    }

    #[test]
    fn current_provider_presets_include_new_deepseek_and_qwen_models() {
        let deepseek = model_candidates_for_provider("deepseek");
        assert!(deepseek.iter().any(|item| item.model == "deepseek-flash"));
        assert!(deepseek.iter().any(|item| item.model == "deepseek-v4-pro"));

        let qwen = model_candidates_for_provider("qwen");
        assert!(qwen.iter().any(|item| item.model == "qwen4-max"));
        assert!(qwen.iter().any(|item| item.model == "qwen3.8-flash"));
    }

    #[test]
    fn current_presets_include_astra_and_latest_anthropic_families() {
        let openai = model_candidates_for_provider("openai");
        assert!(openai.iter().any(|item| item.model == "gpt-6-astra"));
        assert!(openai.iter().any(|item| item.model == "gpt-6.2-astra"));
        assert!(openai.iter().all(|item| item.api_mode == "responses"));

        let anthropic = model_candidates_for_provider("anthropic");
        assert!(anthropic
            .iter()
            .any(|item| item.model == "claude-sonnet-5.5"));
        assert!(anthropic
            .iter()
            .any(|item| item.model == "claude-fable-5-2"));
        assert!(!anthropic
            .iter()
            .any(|item| item.model == "claude-sonnet-4-5"));
    }

    #[test]
    fn deprecated_provider_aliases_are_not_presets() {
        for provider in [
            "openai",
            "anthropic",
            "deepseek",
            "qwen",
            "moonshot",
            "groq",
            "mistral",
            "together",
            "siliconflow",
            "ollama",
        ] {
            for candidate in model_candidates_for_provider(provider) {
                assert!(!candidate.model.contains("llama-3.3-70b-versatile"));
                assert!(!candidate.model.eq_ignore_ascii_case("qwen3.5-plus"));
                assert!(!candidate.model.eq_ignore_ascii_case("kimi-k2.6"));
                assert!(!candidate.model.eq_ignore_ascii_case("deepseek-r1"));
            }
        }
    }
}

pub fn should_disable_streaming_for_native_tools(
    _config: &LlmModelConfig,
    _has_native_tools: bool,
) -> bool {
    false
}

pub(super) fn resolve_base_url(config: &LlmModelConfig) -> Option<String> {
    let inline = config
        .base_url
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let provider = normalize_provider(config.provider.as_deref());
    if let Some(value) = inline {
        if provider == "deepseek" && is_official_deepseek_url(value) {
            return Some(DEFAULT_DEEPSEEK_BASE_URL.to_string());
        }
        return Some(value.to_string());
    }
    provider_default_base_url(&provider).map(ToString::to_string)
}

pub(super) fn is_official_deepseek_url(value: &str) -> bool {
    Url::parse(value)
        .ok()
        .and_then(|url| {
            url.host_str()
                .map(|host| host.eq_ignore_ascii_case("api.deepseek.com"))
        })
        .unwrap_or(false)
}

pub fn resolve_model_base_url(config: &LlmModelConfig) -> Option<String> {
    resolve_base_url(config)
}

pub fn build_openai_model_resource_endpoint(base_url: &str, resource: &str) -> Option<String> {
    build_openai_resource_endpoint(base_url, resource)
}

pub fn build_model_auth_headers(api_key: &str) -> HeaderMap {
    build_headers(api_key)
}

pub fn resolve_openai_api_mode(config: &LlmModelConfig) -> OpenAiApiMode {
    if let Some(value) = config.api_mode.as_deref() {
        return normalize_openai_api_mode(Some(value));
    }
    if let Some(base_url) = config.base_url.as_deref() {
        if base_url
            .to_ascii_lowercase()
            .trim_end_matches('/')
            .contains("/responses")
        {
            return OpenAiApiMode::Responses;
        }
    }
    if should_default_to_responses_api(config) {
        return OpenAiApiMode::Responses;
    }
    OpenAiApiMode::ChatCompletions
}

fn should_default_to_responses_api(config: &LlmModelConfig) -> bool {
    normalize_provider(config.provider.as_deref()) == "openai"
        && is_openai_responses_model(config.model.as_deref())
}

pub(super) fn is_openai_responses_model(model: Option<&str>) -> bool {
    let lowered = model.unwrap_or_default().trim().to_ascii_lowercase();
    let model = lowered
        .rsplit_once('/')
        .map(|(_, value)| value)
        .unwrap_or(&lowered)
        .strip_prefix("openai.")
        .unwrap_or_else(|| {
            lowered
                .strip_prefix("openai/")
                .unwrap_or(&lowered)
                .strip_prefix("openai.")
                .unwrap_or(&lowered)
        });
    model.starts_with("gpt-5")
        || model.starts_with("gpt5")
        || is_gpt6_model(model)
        || model.starts_with("o1")
        || model.starts_with("o3")
        || model.starts_with("o4")
}

pub(super) fn is_gpt6_model(model: &str) -> bool {
    let model = model
        .strip_prefix("openai.")
        .or_else(|| model.strip_prefix("openai/"))
        .unwrap_or(model);
    if let Some(suffix) = model.strip_prefix("gpt-6") {
        return suffix.is_empty()
            || suffix.starts_with(['-', '.', '_'])
            || suffix.chars().next().is_some_and(|ch| ch.is_ascii_digit());
    }
    if let Some(suffix) = model.strip_prefix("gpt6") {
        return suffix.is_empty()
            || suffix.starts_with(['-', '.', '_'])
            || suffix.chars().next().is_some_and(|ch| ch.is_ascii_digit());
    }
    false
}

pub(super) fn build_openai_resource_endpoint(base_url: &str, resource: &str) -> Option<String> {
    let normalized_base = normalize_base_url(base_url)?;
    let trimmed = resource.trim_matches('/');
    if trimmed.is_empty() {
        return Some(normalized_base);
    }
    Some(format!("{normalized_base}/{trimmed}"))
}

pub(super) fn build_anthropic_messages_endpoint(base_url: &str) -> Option<String> {
    let normalized_base = normalize_anthropic_base_url(base_url)?;
    Some(format!("{normalized_base}/{MESSAGES_RESOURCE}"))
}

pub(super) fn build_anthropic_files_endpoint(base_url: &str) -> Option<String> {
    let normalized_base = normalize_anthropic_base_url(base_url)?;
    Some(format!("{normalized_base}/files"))
}

pub(super) fn parse_url_without_query_fragment(value: &str) -> Option<Url> {
    let mut parsed = Url::parse(value).ok()?;
    parsed.set_query(None);
    parsed.set_fragment(None);
    Some(parsed)
}

pub(super) fn parse_or_clean_base_url(base_url: &str) -> Option<(Option<Url>, String)> {
    let trimmed = base_url.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(parsed) = parse_url_without_query_fragment(trimmed) {
        return Some((Some(parsed), String::new()));
    }
    let cleaned = trimmed
        .split(['?', '#'])
        .next()
        .unwrap_or(trimmed)
        .trim_end_matches('/')
        .to_string();
    if cleaned.is_empty() {
        None
    } else {
        Some((None, cleaned))
    }
}

pub(super) fn collect_path_segments(path: &str) -> Vec<String> {
    path.split('/')
        .filter(|segment| !segment.is_empty())
        .map(ToString::to_string)
        .collect()
}

pub(super) fn strip_openai_resource_suffix(segments: &mut Vec<String>) {
    for suffix in OPENAI_COMPAT_RESOURCE_SUFFIXES {
        if segments.len() < suffix.len() {
            continue;
        }
        let start = segments.len() - suffix.len();
        if segments[start..]
            .iter()
            .map(String::as_str)
            .eq(suffix.iter().copied())
        {
            segments.truncate(start);
            break;
        }
    }
}

pub(super) fn is_version_segment(segment: &str) -> bool {
    let Some(rest) = segment
        .strip_prefix('v')
        .or_else(|| segment.strip_prefix('V'))
    else {
        return false;
    };
    !rest.is_empty() && rest.chars().all(|ch| ch.is_ascii_digit())
}

pub(super) fn normalize_base_url(base_url: &str) -> Option<String> {
    let (parsed, cleaned_fallback) = parse_or_clean_base_url(base_url)?;
    if let Some(mut parsed) = parsed {
        let mut segments = collect_path_segments(parsed.path());
        strip_openai_resource_suffix(&mut segments);
        if !segments
            .last()
            .is_some_and(|segment| is_version_segment(segment))
        {
            segments.push("v1".to_string());
        }
        parsed.set_path(&format!("/{}", segments.join("/")));
        return Some(parsed.to_string().trim_end_matches('/').to_string());
    }

    let mut base = cleaned_fallback;
    for suffix in ["/chat/completions", "/responses", "/embeddings", "/models"] {
        if let Some(stripped) = base.strip_suffix(suffix) {
            base = stripped.trim_end_matches('/').to_string();
            break;
        }
    }
    if base.is_empty() {
        return None;
    }
    if base.rsplit('/').next().is_some_and(is_version_segment) {
        Some(base)
    } else {
        Some(format!("{base}/v1"))
    }
}

pub fn normalize_openai_api_mode(value: Option<&str>) -> OpenAiApiMode {
    let raw = value.unwrap_or("").trim();
    if raw.is_empty() {
        return OpenAiApiMode::ChatCompletions;
    }
    match raw
        .to_ascii_lowercase()
        .replace(['-', ' ', '/'], "_")
        .as_str()
    {
        "responses" | "response" | "response_api" | "v1_responses" => OpenAiApiMode::Responses,
        "chat" | "chat_completions" | "chatcompletion" | "chat_completions_api" => {
            OpenAiApiMode::ChatCompletions
        }
        _ => OpenAiApiMode::ChatCompletions,
    }
}

pub(super) fn normalize_anthropic_base_url(base_url: &str) -> Option<String> {
    let (parsed, cleaned_fallback) = parse_or_clean_base_url(base_url)?;
    if let Some(mut parsed) = parsed {
        let mut segments = collect_path_segments(parsed.path());
        if segments
            .last()
            .is_some_and(|segment| segment.eq_ignore_ascii_case(MESSAGES_RESOURCE))
        {
            segments.pop();
        }
        if !segments
            .last()
            .is_some_and(|segment| is_version_segment(segment))
        {
            segments.push("v1".to_string());
        }
        parsed.set_path(&format!("/{}", segments.join("/")));
        return Some(parsed.to_string().trim_end_matches('/').to_string());
    }

    let mut base = cleaned_fallback.trim_end_matches('/').to_string();
    if let Some(stripped) = base.strip_suffix("/messages") {
        base = stripped.trim_end_matches('/').to_string();
    }
    if base.is_empty() {
        return None;
    }
    if base
        .rsplit('/')
        .next()
        .is_none_or(|segment| !is_version_segment(segment))
    {
        base = format!("{base}/v1");
    }
    Some(base)
}

#[cfg(test)]
mod tests {
    use super::{
        build_openai_resource_endpoint, is_openai_compatible_provider, is_openai_responses_model,
        normalize_anthropic_base_url, normalize_base_url, normalize_provider,
        provider_default_base_url, should_strip_openai_tool_schema,
    };
    use crate::services::llm::CHAT_COMPLETIONS_RESOURCE;

    #[test]
    fn normalize_base_url_keeps_existing_version_segment() {
        let normalized = normalize_base_url("https://open.bigmodel.cn/api/paas/v4/")
            .expect("normalized base url");
        assert_eq!(normalized, "https://open.bigmodel.cn/api/paas/v4");
    }

    #[test]
    fn normalize_base_url_strips_resource_suffixes() {
        let normalized = normalize_base_url("https://example.com/v1/chat/completions")
            .expect("normalized base url");
        assert_eq!(normalized, "https://example.com/v1");
    }

    #[test]
    fn build_openai_resource_endpoint_uses_detected_version_path() {
        let endpoint = build_openai_resource_endpoint(
            "https://open.bigmodel.cn/api/paas/v4/",
            CHAT_COMPLETIONS_RESOURCE,
        )
        .expect("chat endpoint");
        assert_eq!(
            endpoint,
            "https://open.bigmodel.cn/api/paas/v4/chat/completions"
        );
    }

    #[test]
    fn normalize_provider_maps_anthropic_aliases() {
        assert_eq!(normalize_provider(Some("anthropic")), "anthropic");
        assert_eq!(normalize_provider(Some("claude")), "anthropic");
        assert_eq!(normalize_provider(Some("anthropic_api")), "anthropic");
    }

    #[test]
    fn is_openai_compatible_provider_excludes_anthropic() {
        assert!(!is_openai_compatible_provider("anthropic"));
        assert!(!is_openai_compatible_provider("claude"));
        assert!(is_openai_compatible_provider("openai_compatible"));
    }

    #[test]
    fn gufo_provider_speaks_openai_protocol_with_local_default() {
        assert_eq!(normalize_provider(Some("gufo")), "gufo");
        assert!(is_openai_compatible_provider("gufo"));
        assert_eq!(
            provider_default_base_url("gufo"),
            Some("http://127.0.0.1:8080/v1")
        );
    }

    #[test]
    fn normalize_anthropic_base_url_adds_v1_and_strips_messages_suffix() {
        let normalized =
            normalize_anthropic_base_url("https://aiproxy.test/cosphere").expect("anthropic base");
        assert_eq!(normalized, "https://aiproxy.test/cosphere/v1");

        let normalized = normalize_anthropic_base_url("https://api.anthropic.com/v1/messages")
            .expect("anthropic messages endpoint");
        assert_eq!(normalized, "https://api.anthropic.com/v1");
    }

    #[test]
    fn should_strip_openai_tool_schema_only_for_openai_provider() {
        assert!(should_strip_openai_tool_schema(Some("openai")));
        assert!(!should_strip_openai_tool_schema(Some("openai_compatible")));
        assert!(!should_strip_openai_tool_schema(Some("groq")));
    }

    #[test]
    fn normalize_provider_maps_wunder_cloud_aliases() {
        assert_eq!(
            normalize_provider(Some("wunder_cloud")),
            crate::services::cloud::CLOUD_PROVIDER
        );
        assert_eq!(
            normalize_provider(Some("cloud")),
            crate::services::cloud::CLOUD_PROVIDER
        );
        assert_eq!(
            normalize_provider(Some("Wunder-Cloud")),
            crate::services::cloud::CLOUD_PROVIDER
        );
    }

    #[test]
    fn wunder_cloud_is_openai_compatible_without_preset() {
        assert!(is_openai_compatible_provider("wunder_cloud"));
        assert!(is_openai_compatible_provider("cloud"));
        assert!(super::provider_default_base_url(crate::services::cloud::CLOUD_PROVIDER).is_none());
        assert!(!super::PROVIDER_PRESETS
            .iter()
            .any(|(provider, _)| *provider == crate::services::cloud::CLOUD_PROVIDER));
    }

    #[test]
    fn responses_model_detection_accepts_namespaced_and_compact_gpt_names() {
        for model in [
            "gpt-6.2-sol",
            "gpt6.2sol",
            "openai.gpt-6.2-sol",
            "openai/gpt-6.2-sol",
            "proxy/openai.gpt6.2sol",
            "gpt-5.5",
            "o3-mini",
        ] {
            assert!(is_openai_responses_model(Some(model)), "{model}");
        }
        assert!(!is_openai_responses_model(Some("gpt-4.1")));
        assert!(!is_openai_responses_model(Some("custom-gpt6ish")));
    }

    #[test]
    fn deepseek_uses_native_messages_protocol_and_migrates_legacy_url() {
        let config = crate::config::LlmModelConfig {
            provider: Some("deepseek".to_string()),
            ..Default::default()
        };
        assert!(super::uses_anthropic_messages(&config));
        assert!(super::uses_deepseek_messages(&config));
        assert_eq!(
            super::resolve_base_url(&config).as_deref(),
            Some("https://api.deepseek.com/anthropic")
        );
        // Messages 协议由 provider 决定；候选的 `api_mode` 必须落在配置
        // 字段的合法值域内，直接保存不会触发「API 模式 无效」。
        assert!(super::model_candidates_for_provider("deepseek")
            .iter()
            .all(|candidate| candidate.api_mode == "chat_completions"));
        let legacy = crate::config::LlmModelConfig {
            provider: Some("deepseek".to_string()),
            base_url: Some("https://api.deepseek.com".to_string()),
            ..Default::default()
        };
        assert_eq!(
            super::resolve_base_url(&legacy).as_deref(),
            Some("https://api.deepseek.com/anthropic")
        );
        assert!(!super::PROVIDER_PRESETS
            .iter()
            .any(|(provider, _)| *provider == "deepseek_messages"));
        assert_eq!(
            super::PROVIDER_PRESETS
                .iter()
                .filter(|(provider, _)| *provider == "deepseek")
                .count(),
            1
        );
    }

    #[test]
    fn anthropic_supports_model_discovery_without_openai_compatibility() {
        assert!(super::supports_model_discovery("anthropic"));
        assert!(!is_openai_compatible_provider("anthropic"));
    }
}
