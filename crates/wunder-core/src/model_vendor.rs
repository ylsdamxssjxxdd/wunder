//! 模型供应商识别：模型列表每一行该画哪一枚供应商图标。
//!
//! `provider` 是配置里写的接入方式。大量本地配置用通用接入
//! （`openai_compatible` / `vllm_omni`）去连各家端点，只看 provider 会把所有
//! 模型画成同一枚「通用」图标。这里先认 provider，缺失或通用时再看 base_url
//! 与模型名，得到一个稳定的供应商标识（图标与配色共用同一份判断）。

/// 虚拟模型：列表里画面具，不借用任何一家厂商的图标。
pub const VIRTUAL_VENDOR: &str = "virtual";
/// 云端模型（引擎注入的 `cloud/<id>` 条目）：画云。
pub const CLOUD_VENDOR: &str = "cloud";

/// 配置里的接入方式统一成小写下划线形式（`openai-native` → `openai_native`）。
pub fn normalize_provider(provider: Option<&str>) -> String {
    provider
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
        .replace(['-', ' '], "_")
}

/// 只有接入方式、没有厂商含义的 provider：需要继续看 base_url 与模型名。
fn is_generic(provider: &str) -> bool {
    matches!(
        provider,
        "" | "openai_compatible"
            | "openai_compat"
            | "compatible"
            | "vllm_omni"
            | "vllm_omni_api"
            | "vllmomni"
            | "custom"
    )
}

/// 有明确厂商含义的 provider 归一成图标的文件名主干。
fn canonical(provider: &str) -> Option<&'static str> {
    let vendor = match provider {
        "openai" | "openai_native" => "openai",
        "anthropic" | "claude" | "anthropic_api" => "anthropic",
        "google" | "gemini" => "google",
        "google_vertex" | "vertex" | "googlevertex" => "google_vertex",
        "openrouter" => "openrouter",
        "siliconflow" | "silicon_flow" => "siliconflow",
        "deepseek" => "deepseek",
        "moonshot" | "kimi" => "moonshot",
        "qwen" | "dashscope" => "qwen",
        "groq" => "groq",
        "mistral" => "mistral",
        "together" => "together",
        "zai" | "zhipu" | "glm" => "zai",
        "minimax" => "minimax",
        "xai" | "grok" => "xai",
        "cerebras" => "cerebras",
        "deepinfra" => "deepinfra",
        "fireworks" | "fireworks_ai" => "fireworks",
        "nvidia" | "nvidia_nim" => "nvidia",
        "perplexity" => "perplexity",
        "ollama" => "ollama",
        "lmstudio" | "lm_studio" => "lmstudio",
        "virtual_replay" | "virtual" | "virtual_llm" | "virtual_model" | "replay"
        | "jsonl_replay" | "mock_replay" => VIRTUAL_VENDOR,
        "cloud" | "wunder_cloud" | "wundercloud" => CLOUD_VENDOR,
        _ => return None,
    };
    Some(vendor)
}

fn infer_from_base_url(base_url: &str) -> Option<&'static str> {
    let url = base_url.trim().to_ascii_lowercase();
    if url.is_empty() {
        return None;
    }
    let host = url
        .split("://")
        .nth(1)
        .unwrap_or(url.as_str())
        .split('/')
        .next()
        .unwrap_or_default();
    let vendor = if host.contains("11434") || host.contains("ollama") {
        "ollama"
    } else if host.contains(":1234") || host.contains("lmstudio") {
        "lmstudio"
    } else if host.contains("deepseek") {
        "deepseek"
    } else if host.contains("moonshot") || host.contains("kimi") {
        "moonshot"
    } else if host.contains("dashscope") || host.contains("aliyuncs") {
        "qwen"
    } else if host.contains("siliconflow") {
        "siliconflow"
    } else if host.contains("openrouter") {
        "openrouter"
    } else if host.contains("aiplatform") {
        "google_vertex"
    } else if host.contains("generativelanguage")
        || host.contains("googleapis")
        || host.contains("gemini")
    {
        "google"
    } else if host.contains("anthropic") || host.contains("claude") {
        "anthropic"
    } else if host.contains("openai.com") || host.contains("openai.azure") {
        "openai"
    } else if host.contains("z.ai") || host.contains("bigmodel") || host.contains("zhipu") {
        "zai"
    } else if host.contains("minimax") {
        "minimax"
    } else if host.contains("x.ai") {
        "xai"
    } else if host.contains("groq") {
        "groq"
    } else if host.contains("mistral") {
        "mistral"
    } else if host.contains("together") {
        "together"
    } else if host.contains("cerebras") {
        "cerebras"
    } else if host.contains("deepinfra") {
        "deepinfra"
    } else if host.contains("fireworks") {
        "fireworks"
    } else if host.contains("nvidia") {
        "nvidia"
    } else if host.contains("perplexity") {
        "perplexity"
    } else {
        return None;
    };
    Some(vendor)
}

fn infer_from_model(model: &str) -> Option<&'static str> {
    let id = model.trim().to_ascii_lowercase();
    if id.is_empty() {
        return None;
    }
    // 聚合平台常写 `Qwen/Qwen3-8B`：末段才是模型名。
    let name = id.rsplit('/').next().unwrap_or(id.as_str());
    let vendor = if name.starts_with("claude") {
        "anthropic"
    } else if name.starts_with("gemini") || name.starts_with("gemma") || name.starts_with("learnlm")
    {
        "google"
    } else if name.starts_with("deepseek") {
        "deepseek"
    } else if name.starts_with("qwen") || name.starts_with("qwq") {
        "qwen"
    } else if name.starts_with("kimi") || name.starts_with("moonshot") {
        "moonshot"
    } else if name.starts_with("glm") || name.starts_with("chatglm") {
        "zai"
    } else if name.starts_with("grok") {
        "xai"
    } else if name.starts_with("mistral")
        || name.starts_with("magistral")
        || name.starts_with("codestral")
        || name.starts_with("pixtral")
    {
        "mistral"
    } else if name.starts_with("minimax") || name.starts_with("abab") {
        "minimax"
    } else if name.starts_with("gpt")
        || name.starts_with("chatgpt")
        || name.starts_with("o1")
        || name.starts_with("o3")
        || name.starts_with("o4-mini")
        || name.starts_with("davinci")
    {
        "openai"
    } else {
        return None;
    };
    Some(vendor)
}

/// 解析一条模型的供应商标识。
///
/// 有明确 provider 时以它为准；通用接入则按 base_url、模型名依次推断，
/// 都推断不出来时保留通用 provider（界面画「通用接入」图标）。
/// provider 为空且无法推断时返回空串（界面回退成字母标记）。
pub fn resolve_vendor(
    provider: Option<&str>,
    base_url: Option<&str>,
    model: Option<&str>,
) -> String {
    let raw = normalize_provider(provider);
    if !raw.is_empty() {
        if let Some(known) = canonical(&raw) {
            return known.to_string();
        }
        if !is_generic(&raw) {
            return raw;
        }
    }
    if let Some(vendor) = base_url
        .and_then(infer_from_base_url)
        .or_else(|| model.and_then(infer_from_model))
    {
        return vendor.to_string();
    }
    raw
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_provider_wins() {
        assert_eq!(
            resolve_vendor(Some("anthropic"), Some("https://api.deepseek.com"), None),
            "anthropic"
        );
        assert_eq!(resolve_vendor(Some("Groq"), None, None), "groq");
        assert_eq!(resolve_vendor(Some("openai-native"), None, None), "openai");
    }

    #[test]
    fn generic_provider_falls_back_to_host_and_model() {
        assert_eq!(
            resolve_vendor(
                Some("openai_compatible"),
                Some("https://api.deepseek.com"),
                Some("deepseek-flash")
            ),
            "deepseek"
        );
        assert_eq!(
            resolve_vendor(
                Some("openai_compatible"),
                Some("https://api-inference.modelscope.cn/v1"),
                Some("Qwen/Qwen3.8-27B")
            ),
            "qwen"
        );
        assert_eq!(
            resolve_vendor(Some("openai_compatible"), Some(""), Some("gpt-5-mini")),
            "openai"
        );
        assert_eq!(
            resolve_vendor(Some("openai_compatible"), Some("https://example.com"), None),
            "openai_compatible"
        );
        assert_eq!(resolve_vendor(None, None, None), "");
    }

    #[test]
    fn virtual_and_cloud_keep_their_own_marks() {
        assert_eq!(
            resolve_vendor(Some("virtual_replay"), None, None),
            "virtual"
        );
        assert_eq!(resolve_vendor(Some("replay"), None, None), "virtual");
        assert_eq!(resolve_vendor(Some("cloud"), None, None), "cloud");
        assert_eq!(
            resolve_vendor(Some("wunder_cloud"), None, None),
            CLOUD_VENDOR
        );
    }

    #[test]
    fn local_endpoints_are_recognised() {
        assert_eq!(
            resolve_vendor(
                Some("openai_compatible"),
                Some("http://127.0.0.1:11434/v1"),
                None
            ),
            "ollama"
        );
        assert_eq!(
            resolve_vendor(
                Some("openai_compatible"),
                Some("http://127.0.0.1:1234/v1"),
                None
            ),
            "lmstudio"
        );
    }
}
