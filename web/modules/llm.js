// AI生成
import { elements } from "./elements.js?v=20261016-01";
import { state } from "./state.js";
import { getWunderBase } from "./api.js";
import { appendLog } from "./log.js?v=20261011-01";
import { notify } from "./notify.js";
import { t, getCurrentLanguage } from "./i18n.js?v=20261016-01";
import { normalizeSimulationSpeed, renderSimulationConfig, showSimulationConfig, readSimulationConfig, readSimulationOptions } from "./llm-simulation.js?v=20260923-04";

let probeInFlight = false;
let ttsVoiceProbeTimer = null;
let ttsVoiceProbeInFlight = false;
let pendingTtsVoiceProbe = false;
let lastTtsVoiceProbeKey = "";
let lastTtsVoiceOptions = [];
let modelCandidateInFlight = false;
let modelCandidateCacheKey = "";
let modelCandidateCacheAt = 0;
let modelCandidates = [];
const providerBaseUrlDrafts = new Map();
const MODEL_CANDIDATE_CACHE_MS = 60_000;
const FLOAT_INPUT_PRECISION = 7;
const DEFAULT_PROVIDER_ID = "openai_compatible";
const VIRTUAL_REPLAY_PROVIDER_ID = "virtual_replay";
const DEFAULT_MODEL_PROVIDER_IDS = new Set(["openai_compatible", "vllm_omni"]);
const PROVIDER_PRESETS_BY_TYPE = {
  llm: [
    { id: VIRTUAL_REPLAY_PROVIDER_ID, label: "virtual_replay", baseUrl: "" },
    { id: "openai_compatible", label: "openai_compatible", baseUrl: "" },
    { id: "gufo", label: "gufo", baseUrl: "http://127.0.0.1:8080/v1" },
    { id: "openai", label: "openai", baseUrl: "https://api.openai.com/v1" },
    { id: "anthropic", label: "anthropic", baseUrl: "https://api.anthropic.com/v1" },
    { id: "google", label: "google", baseUrl: "https://generativelanguage.googleapis.com/v1beta/openai" },
    { id: "google_vertex", label: "google_vertex", baseUrl: "https://aiplatform.googleapis.com/v1" },
    { id: "openrouter", label: "openrouter", baseUrl: "https://openrouter.ai/api/v1" },
    { id: "siliconflow", label: "siliconflow", baseUrl: "https://api.siliconflow.cn/v1" },
    { id: "deepseek", label: "deepseek", baseUrl: "https://api.deepseek.com" },
    { id: "moonshot", label: "moonshot", baseUrl: "https://api.moonshot.ai/v1" },
    { id: "qwen", label: "qwen", baseUrl: "https://dashscope.aliyuncs.com/compatible-mode/v1" },
    { id: "groq", label: "groq", baseUrl: "https://api.groq.com/openai/v1" },
    { id: "mistral", label: "mistral", baseUrl: "https://api.mistral.ai/v1" },
    { id: "together", label: "together", baseUrl: "https://api.together.xyz/v1" },
    { id: "zai", label: "zai", baseUrl: "https://api.z.ai/api/paas/v4" },
    { id: "minimax", label: "minimax", baseUrl: "https://api.minimax.io/v1" },
    { id: "xai", label: "xai", baseUrl: "https://api.x.ai/v1" },
    { id: "cerebras", label: "cerebras", baseUrl: "https://api.cerebras.ai/v1" },
    { id: "deepinfra", label: "deepinfra", baseUrl: "https://api.deepinfra.com/v1/openai" },
    { id: "fireworks", label: "fireworks", baseUrl: "https://api.fireworks.ai/inference/v1" },
    { id: "nvidia", label: "nvidia", baseUrl: "https://integrate.api.nvidia.com/v1" },
    { id: "perplexity", label: "perplexity", baseUrl: "https://api.perplexity.ai" },
    { id: "ollama", label: "ollama", baseUrl: "http://127.0.0.1:11434/v1" },
    { id: "lmstudio", label: "lmstudio", baseUrl: "http://127.0.0.1:1234/v1" },
  ],
  embedding: [
    { id: "vllm_omni", label: "vllm_omni", baseUrl: "http://127.0.0.1:8000/v1" },
    { id: "gufo", label: "gufo", baseUrl: "http://127.0.0.1:8080/v1" },
    { id: "openai_compatible", label: "openai_compatible", baseUrl: "" },
    { id: "siliconflow", label: "siliconflow", baseUrl: "https://api.siliconflow.cn/v1" },
    { id: "qwen", label: "qwen", baseUrl: "https://dashscope.aliyuncs.com/compatible-mode/v1" },
    { id: "ollama", label: "ollama", baseUrl: "http://127.0.0.1:11434/v1" },
    { id: "lmstudio", label: "lmstudio", baseUrl: "http://127.0.0.1:1234/v1" },
  ],
  asr: [
    { id: "vllm_omni", label: "vllm-omni", baseUrl: "http://127.0.0.1:8000/v1" },
    { id: "gufo", label: "gufo", baseUrl: "http://127.0.0.1:8080/v1" },
    { id: "whisper_cpp", label: "whisper", baseUrl: "http://127.0.0.1:8080" },
  ],
  tts: [
    { id: "vllm_omni", label: "vllm-omni", baseUrl: "http://127.0.0.1:8000/v1" },
    { id: "gufo", label: "gufo", baseUrl: "http://127.0.0.1:8080/v1" },
  ],
  image: [
    { id: "vllm_omni", label: "vllm-omni", baseUrl: "http://127.0.0.1:8000/v1" },
    { id: "gufo", label: "gufo", baseUrl: "http://127.0.0.1:8080/v1" },
  ],
  video: [
    { id: "vllm_omni", label: "vllm-omni", baseUrl: "http://127.0.0.1:8000/v1" },
  ],
  decision: [
    { id: "laya", label: "laya", baseUrl: "http://127.0.0.1:8000" },
  ],
};
const PROVIDER_PRESET_MAP = new Map(
  Object.values(PROVIDER_PRESETS_BY_TYPE)
    .flat()
    .map((item) => [item.id, item]),
);
const PROVIDER_BADGES = {
  openai: ["OA", "provider-badge-openai"], openai_compatible: ["<>", "provider-badge-compatible"],
  gufo: ["GF", "provider-badge-compatible"],
  anthropic: ["AN", "provider-badge-anthropic"], google: ["G", "provider-badge-google"], google_vertex: ["GV", "provider-badge-google"],
  deepseek: ["DS", "provider-badge-deepseek"], qwen: ["Q", "provider-badge-qwen"], moonshot: ["K", "provider-badge-moonshot"],
  groq: ["GR", "provider-badge-groq"], mistral: ["MI", "provider-badge-mistral"], together: ["TO", "provider-badge-together"],
  zai: ["GLM", "provider-badge-zai"], minimax: ["MM", "provider-badge-minimax"], xai: ["X", "provider-badge-xai"],
  cerebras: ["CB", "provider-badge-cerebras"], deepinfra: ["DI", "provider-badge-deepinfra"], fireworks: ["FW", "provider-badge-fireworks"],
  nvidia: ["NV", "provider-badge-nvidia"], perplexity: ["PP", "provider-badge-perplexity"], ollama: ["OL", "provider-badge-ollama"], lmstudio: ["LS", "provider-badge-lmstudio"],
  laya: ["LA", "provider-badge-compatible"],
  [VIRTUAL_REPLAY_PROVIDER_ID]: ["VM", "provider-badge-virtual"], cloud: ["CL", "provider-badge-cloud"],
};
const PROVIDER_ICONS = {
  openai: "openai.svg", openai_compatible: "compatible.svg", anthropic: "anthropic.svg", google: "google.svg", google_vertex: "google-vertex.svg",
  deepseek: "deepseek.svg", qwen: "qwen.svg", moonshot: "moonshotai.svg", groq: "groq.svg", mistral: "mistral.svg", together: "togetherai.svg",
  zai: "zai.svg", minimax: "minimax.svg", xai: "xai.svg", cerebras: "cerebras.svg", deepinfra: "deepinfra.svg", fireworks: "fireworks-ai.svg",
  nvidia: "nvidia.svg", perplexity: "perplexity.svg", ollama: "ollama.svg", lmstudio: "lmstudio.svg", openrouter: "openrouter.svg", siliconflow: "siliconflow.svg",
  [VIRTUAL_REPLAY_PROVIDER_ID]: "virtual.svg",
};
const providerBadge = (provider) => PROVIDER_BADGES[normalizeProviderId(provider)] || ["AI", "provider-badge-default"];
const providerIcon = (provider) => PROVIDER_ICONS[normalizeProviderId(provider)] || "compatible.svg";

const renderProviderPicker = () => {
  const select = elements.llmProvider;
  const menu = elements.llmProviderMenu;
  if (!select || !menu) return;
  const current = normalizeProviderId(select.value);
  const [mark, className] = providerBadge(current);
  if (elements.llmProviderBadge) {
    elements.llmProviderBadge.textContent = "";
    elements.llmProviderBadge.className = `provider-badge ${className}`;
    const image = document.createElement("img");
    image.src = `/assets/provider-icons/${providerIcon(current)}`;
    image.alt = mark;
    elements.llmProviderBadge.appendChild(image);
  }
  if (elements.llmProviderLabel) elements.llmProviderLabel.textContent = select.selectedOptions[0]?.textContent || current;
  menu.textContent = "";
  Array.from(select.options).forEach((option) => {
    const item = document.createElement("button");
    item.type = "button";
    item.className = "provider-picker-option";
    item.setAttribute("role", "option");
    const [optionMark, optionClass] = providerBadge(option.value);
    const badge = document.createElement("span");
    badge.className = `provider-badge ${optionClass}`;
    const image = document.createElement("img");
    image.src = `/assets/provider-icons/${providerIcon(option.value)}`;
    image.alt = optionMark;
    badge.appendChild(image);
    const label = document.createElement("span");
    label.textContent = option.textContent;
    item.append(badge, label);
    if (normalizeProviderId(option.value) === current) item.classList.add("selected");
    item.addEventListener("click", () => {
      select.value = option.value;
      select.dispatchEvent(new Event("change", { bubbles: true }));
      menu.hidden = true;
      elements.llmProviderButton?.setAttribute("aria-expanded", "false");
    });
    menu.appendChild(item);
  });
};
const DEFAULT_BASE_URL_PLACEHOLDER =
  elements.llmBaseUrl?.getAttribute("placeholder") || "https://api.example.com";
let lastProviderSelection = DEFAULT_PROVIDER_ID;

const normalizeProviderId = (value) => {
  const raw = String(value || "").trim();
  if (!raw) {
    return DEFAULT_PROVIDER_ID;
  }
  const normalized = raw.toLowerCase().replace(/[\s-]+/g, "_");
  switch (normalized) {
    case "openai_compat":
      return "openai_compatible";
    case "openai_native":
      return "openai";
    case "claude":
    case "anthropic_api":
      return "anthropic";
    case "silicon_flow":
      return "siliconflow";
    case "vllmomni":
      return "vllm_omni";
    case "whispercpp":
      return "whisper_cpp";
    case "kimi":
      return "moonshot";
    case "dashscope":
      return "qwen";
    case "lm_studio":
      return "lmstudio";
    case "virtual":
    case "virtual_llm":
    case "virtual_model":
    case "replay":
    case "jsonl_replay":
    case "mock_replay":
      return VIRTUAL_REPLAY_PROVIDER_ID;
    default:
      return normalized;
  }
};

const getProviderPreset = (provider) =>
  PROVIDER_PRESET_MAP.get(normalizeProviderId(provider)) || null;

const resolveProviderBaseUrl = (provider) => getProviderPreset(provider)?.baseUrl || "";
const getProviderPresetsForType = (modelType) =>
  PROVIDER_PRESETS_BY_TYPE[modelType] || PROVIDER_PRESETS_BY_TYPE.llm;

const resolveDefaultToolCallMode = (provider) =>
  normalizeProviderId(provider) === "openai" ? "freeform_call" : "function_call";

const normalizeApiMode = (value) => {
  const normalized = String(value || "").trim().toLowerCase().replace(/[\s/-]+/g, "_");
  return ["responses", "response", "response_api", "v1_responses"].includes(normalized)
    ? "responses"
    : "chat_completions";
};

const toolCallModeForApiMode = (value) =>
  normalizeApiMode(value) === "responses" ? "freeform_call" : "function_call";

const syncToolCallModeForApiMode = () => {
  if (elements.llmApiMode && elements.llmToolCallMode) {
    elements.llmToolCallMode.value = toolCallModeForApiMode(elements.llmApiMode.value);
  }
};

const normalizeModelCandidate = (candidate) => {
  const model = String(candidate?.model || candidate?.id || "").trim();
  if (!model) {
    return null;
  }
  const apiMode = normalizeApiMode(candidate?.api_mode);
  return {
    model,
    label: String(candidate?.label || model).trim() || model,
    source: String(candidate?.source || "remote").trim() || "remote",
    api_mode: apiMode,
    tool_call_mode: toolCallModeForApiMode(apiMode),
    reasoning_effort: String(candidate?.reasoning_effort || "").trim(),
    support_vision: candidate?.support_vision !== false,
  };
};

const modelCandidateKey = (model) => String(model || "").trim().toLowerCase();

// 输入过程中把与输入匹配的候选排到前面：完全匹配优先，其次前缀命中、
// 包含命中，其余保持预置/端点分组和名称顺序。只调次序，不删候选。
const sortModelCandidates = (candidates, typed) => {
  const key = modelCandidateKey(typed);
  const matchScore = (candidate) => {
    if (!key) return 0;
    const model = modelCandidateKey(candidate.model);
    if (model === key) return 0;
    if (model.startsWith(key)) return 1;
    if (model.includes(key)) return 2;
    return 3;
  };
  return candidates.sort((left, right) => {
    const byMatch = matchScore(left) - matchScore(right);
    if (byMatch !== 0) return byMatch;
    const leftPreset = left.source === "preset" ? 0 : 1;
    const rightPreset = right.source === "preset" ? 0 : 1;
    return leftPreset - rightPreset || left.model.localeCompare(right.model);
  });
};

const renderModelCandidates = (candidates) => {
  const normalized = (Array.isArray(candidates) ? candidates : [])
    .map(normalizeModelCandidate)
    .filter(Boolean);
  const current = modelCandidateKey(elements.llmModel?.value);
  if (current && !normalized.some((candidate) => modelCandidateKey(candidate.model) === current)) {
    normalized.unshift({
      model: String(elements.llmModel.value).trim(),
      label: String(elements.llmModel.value).trim(),
      source: "current",
      api_mode: normalizeApiMode(elements.llmApiMode?.value),
      tool_call_mode: toolCallModeForApiMode(elements.llmApiMode?.value),
      reasoning_effort: String(elements.llmReasoningEffort?.value || "").trim(),
      support_vision: elements.llmVision?.checked !== false,
    });
  }
  modelCandidates = sortModelCandidates(normalized, elements.llmModel?.value);
  renderModelCandidateMenu();
  renderModelCandidateDatalist();
};

const renderModelCandidateDatalist = () => {
  if (!elements.llmModelOptions) {
    return;
  }
  elements.llmModelOptions.textContent = "";
  modelCandidates.forEach((candidate) => {
    const option = document.createElement("option");
    option.value = candidate.model;
    option.label = candidate.source === "remote" ? `${candidate.label} · 端点` : candidate.label;
    elements.llmModelOptions.appendChild(option);
  });
};

const renderModelCandidateMenu = () => {
  const menu = elements.llmModelCandidateMenu;
  if (!menu) return;
  menu.textContent = "";
  modelCandidates.forEach((candidate) => {
    const option = document.createElement("button");
    option.type = "button";
    option.className = "llm-model-candidate-option";
    option.setAttribute("role", "option");
    option.dataset.model = candidate.model;
    const label = document.createElement("span");
    label.textContent = candidate.label;
    const source = document.createElement("small");
    source.textContent = candidate.source === "remote" ? "端点" : candidate.source === "current" ? "当前" : "预置";
    option.append(label, source);
    option.addEventListener("mousedown", (event) => event.preventDefault());
    option.addEventListener("click", () => {
      applyModelCandidate(candidate);
      menu.hidden = true;
    });
    menu.appendChild(option);
  });
  menu.hidden = modelCandidates.length === 0;
};

const showModelCandidateMenu = () => {
  if (modelCandidates.length > 0 && elements.llmModelCandidateMenu) {
    elements.llmModelCandidateMenu.hidden = false;
  }
};

const buildModelDiscoveryPayload = () => {
  const provider = normalizeProviderId(elements.llmProvider?.value || DEFAULT_PROVIDER_ID);
  if (isVirtualReplayProvider(provider)) {
    return null;
  }
  const baseUrl = elements.llmBaseUrl?.value.trim() || resolveProviderBaseUrl(provider);
  if (!baseUrl) {
    return null;
  }
  return {
    provider,
    base_url: baseUrl,
    api_key: elements.llmApiKey?.value.trim() || "",
    timeout_s: 15,
  };
};

const applyModelCandidate = (candidate) => {
  const selected = normalizeModelCandidate(candidate);
  if (!selected || !elements.llmModel) {
    return;
  }
  elements.llmModel.value = selected.model;
  if (elements.llmApiMode) {
    elements.llmApiMode.value = selected.api_mode;
  }
  syncToolCallModeForApiMode();
  if (elements.llmReasoningEffort && selected.reasoning_effort) {
    elements.llmReasoningEffort.value = selected.reasoning_effort;
  }
  if (elements.llmVision && selected.support_vision) {
    elements.llmVision.checked = true;
  }
  const source = selected.source === "remote" ? "端点检测" : "预置模型";
  if (elements.llmModelOptionsHint) {
    elements.llmModelOptionsHint.textContent = `${source}：${selected.model} · ${selected.api_mode === "responses" ? "Responses + freeform" : "Chat Completions + function calling"}`;
  }
  scheduleTtsVoiceProbe();
};

const requestModelCandidates = async ({ force = false } = {}) => {
  if (modelCandidateInFlight) {
    return;
  }
  const payload = buildModelDiscoveryPayload();
  if (!payload) {
    if (elements.llmModelOptionsHint) {
      elements.llmModelOptionsHint.textContent = t("llm.modelOptions.missing");
    }
    return;
  }
  const key = `${payload.provider}|${payload.base_url}|${payload.api_key ? 1 : 0}`;
  if (!force && key === modelCandidateCacheKey && Date.now() - modelCandidateCacheAt < MODEL_CANDIDATE_CACHE_MS) {
    return;
  }
  modelCandidateInFlight = true;
  if (elements.llmModelOptionsHint) {
    elements.llmModelOptionsHint.textContent = t("llm.modelOptions.loading");
  }
  try {
    const response = await fetch(`${getWunderBase()}/admin/llm/models`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(payload),
    });
    if (!response.ok) {
      throw new Error(t("common.requestFailed", { status: response.status }));
    }
    const result = await response.json();
    renderModelCandidates(result.models || []);
    modelCandidateCacheKey = key;
    modelCandidateCacheAt = Date.now();
    const warning = Array.isArray(result.warnings) ? result.warnings.filter(Boolean)[0] : "";
    if (elements.llmModelOptionsHint) {
      elements.llmModelOptionsHint.textContent = warning || t("llm.modelOptions.ready", { count: modelCandidates.length });
    }
  } catch (error) {
    renderModelCandidates([]);
    if (elements.llmModelOptionsHint) {
      elements.llmModelOptionsHint.textContent = t("llm.modelOptions.failed", { message: error.message });
    }
  } finally {
    modelCandidateInFlight = false;
  }
};

const handleModelCandidateInput = () => {
  const typed = elements.llmModel?.value || "";
  const selected = modelCandidates.find((candidate) =>
    modelCandidateKey(candidate.model) === modelCandidateKey(typed),
  );
  if (selected) {
    applyModelCandidate(selected);
    return;
  }
  if (!modelCandidates.length) {
    return;
  }
  // 输入时把匹配的候选排到前面，不重新请求上游；菜单保持展开。
  modelCandidates = sortModelCandidates([...modelCandidates], typed);
  renderModelCandidateMenu();
  renderModelCandidateDatalist();
  showModelCandidateMenu();
};

const TOOL_CALL_MODE_OPTIONS = new Set(["tool_call", "function_call", "freeform_call"]);
const normalizeToolCallMode = (value, provider) => {
  const raw = String(value || "").trim();
  if (!raw) {
    return resolveDefaultToolCallMode(provider);
  }
  const normalized = raw.toLowerCase().replace(/[\s-]+/g, "_");
  if (normalized === "function" || normalized === "functioncall" || normalized === "fc") {
    return "function_call";
  }
  if (
    normalized === "freeform" ||
    normalized === "freeformcall" ||
    normalized === "custom_tool_call"
  ) {
    return "freeform_call";
  }
  if (
    normalized === "tool" ||
    normalized === "toolcall" ||
    normalized === "tag" ||
    normalized === "xml"
  ) {
    return "tool_call";
  }
  return TOOL_CALL_MODE_OPTIONS.has(normalized)
    ? normalized
    : resolveDefaultToolCallMode(provider);
};

const normalizeReasoningEffort = (value) => {
  const raw = String(value || "").trim();
  if (!raw) {
    return "";
  }
  const normalized = raw.toLowerCase().replace(/[\s-]+/g, "_");
  if (
    normalized === "default" ||
    normalized === "auto" ||
    normalized === "inherit"
  ) {
    return "";
  }
  if (
    normalized === "none" ||
    normalized === "off" ||
    normalized === "disable" ||
    normalized === "disabled"
  ) {
    return "none";
  }
  if (normalized === "minimal" || normalized === "min") {
    return "minimal";
  }
  if (normalized === "low") return "low";
  if (normalized === "medium" || normalized === "med" || normalized === "normal") {
    return "medium";
  }
  if (normalized === "high") return "high";
  if (
    normalized === "xhigh" ||
    normalized === "x_high" ||
    normalized === "extra_high" ||
    normalized === "very_high"
  ) {
    return "xhigh";
  }
  return "";
};

const MODEL_TYPE_OPTIONS = new Set(["llm", "embedding", "asr", "tts", "image", "video", "decision"]);
const normalizeModelType = (value) => {
  const raw = String(value || "").trim().toLowerCase();
  if (!raw) {
    return "llm";
  }
  const normalized = raw.replace(/[\s-]+/g, "_");
  if (normalized === "embed" || normalized === "emb" || normalized === "embeddings") {
    return "embedding";
  }
  if (
    normalized === "asr" ||
    normalized === "stt" ||
    normalized === "speech_to_text" ||
    normalized === "speech2text" ||
    normalized === "audio_transcription" ||
    normalized === "transcription" ||
    normalized === "audio_to_text"
  ) {
    return "asr";
  }
  if (
    normalized === "tts" ||
    normalized === "speech" ||
    normalized === "text_to_speech" ||
    normalized === "text2speech" ||
    normalized === "audio_speech"
  ) {
    return "tts";
  }
  if (
    normalized === "image" ||
    normalized === "draw" ||
    normalized === "drawing" ||
    normalized === "text_to_image" ||
    normalized === "text2image" ||
    normalized === "image_generation"
  ) {
    return "image";
  }
  if (
    normalized === "video" ||
    normalized === "movie" ||
    normalized === "animation" ||
    normalized === "text_to_video" ||
    normalized === "text2video" ||
    normalized === "video_generation"
  ) {
    return "video";
  }
  if (
    normalized === "decision" ||
    normalized === "decide" ||
    normalized === "decision_model" ||
    normalized === "decision_engine"
  ) {
    return "decision";
  }
  return MODEL_TYPE_OPTIONS.has(normalized) ? normalized : "llm";
};

const isLlmConfig = (config) => normalizeModelType(config?.model_type) === "llm";

const resolveDefaultLlmName = (desiredName, models, order) => {
  const desired = String(desiredName || "").trim();
  if (desired && models[desired] && isLlmConfig(models[desired])) {
    return desired;
  }
  const fallback = order.find((name) => isLlmConfig(models[name]));
  return fallback || "";
};

const resolveDefaultModelNameByType = (desiredName, modelType, models, order) => {
  const normalizedType = normalizeModelType(modelType);
  const desired = String(desiredName || "").trim();
  if (
    desired &&
    models[desired] &&
    normalizeModelType(models[desired]?.model_type) === normalizedType
  ) {
    return desired;
  }
  return order.find((name) => normalizeModelType(models[name]?.model_type) === normalizedType) || "";
};

const getDefaultProviderIdForType = (modelType) => {
  const normalized = normalizeModelType(modelType);
  if (normalized === "llm") {
    return DEFAULT_PROVIDER_ID;
  }
  return normalized === "decision" ? "laya" : "vllm_omni";
};

const isVirtualReplayProvider = (provider) =>
  normalizeProviderId(provider) === VIRTUAL_REPLAY_PROVIDER_ID;

const renderProviderOptions = (activeProvider) => {
  if (!elements.llmProvider) {
    return;
  }
  const modelType = normalizeModelType(elements.llmModelType?.value || "llm");
  const current = normalizeProviderId(activeProvider || elements.llmProvider.value);
  elements.llmProvider.textContent = "";
  if (current && !PROVIDER_PRESET_MAP.has(current)) {
    const option = document.createElement("option");
    option.value = current;
    option.textContent = current;
    elements.llmProvider.appendChild(option);
  }
  getProviderPresetsForType(modelType).forEach((item) => {
    const option = document.createElement("option");
    option.value = item.id;
    option.textContent = item.label;
    elements.llmProvider.appendChild(option);
  });
  if (current && elements.llmProvider.querySelector(`option[value="${current}"]`)) {
    elements.llmProvider.value = current;
  } else {
    elements.llmProvider.value = DEFAULT_PROVIDER_ID;
  }
  renderProviderPicker();
};

const updateBaseUrlPlaceholder = (provider) => {
  if (!elements.llmBaseUrl) {
    return;
  }
  const preset = resolveProviderBaseUrl(provider);
  elements.llmBaseUrl.placeholder = preset || DEFAULT_BASE_URL_PLACEHOLDER;
};

const providerDraftKey = (provider) =>
  `${state.llm.activeName || ""}|${normalizeProviderId(provider)}`;

const rememberProviderBaseUrl = (provider, value = elements.llmBaseUrl?.value) => {
  const cleaned = String(value || "").trim();
  if (!state.llm.activeName || !provider) return;
  providerBaseUrlDrafts.set(providerDraftKey(provider), cleaned);
};

const applyProviderDefaults = (provider, options = {}) => {
  const normalized = normalizeProviderId(provider);
  if (isVirtualReplayProvider(normalized)) {
    updateBaseUrlPlaceholder(normalized);
    if (elements.llmBaseUrl) {
      elements.llmBaseUrl.value = "";
    }
    if (elements.llmApiKey) {
      elements.llmApiKey.value = "";
    }
    updateVirtualReplayVisibility();
    return;
  }
  const presetBaseUrl = resolveProviderBaseUrl(normalized);
  const forceBaseUrl = options.forceBaseUrl === true;
  updateBaseUrlPlaceholder(normalized);
  if (!elements.llmBaseUrl) {
    return;
  }
  const remembered = providerBaseUrlDrafts.get(providerDraftKey(normalized));
  if (options.providerSwitch === true) {
    elements.llmBaseUrl.value = remembered ?? presetBaseUrl;
    rememberProviderBaseUrl(normalized);
    updateVirtualReplayVisibility();
    return;
  }
  if (!presetBaseUrl) {
    return;
  }
  const currentValue = elements.llmBaseUrl.value.trim();
  const previousBaseUrl = resolveProviderBaseUrl(options.previousProvider || "");
  const shouldReplace =
    forceBaseUrl || !currentValue || (previousBaseUrl && currentValue === previousBaseUrl);
  if (shouldReplace) {
    elements.llmBaseUrl.value = presetBaseUrl;
  }
  updateVirtualReplayVisibility();
};

const syncToolCallModeForProvider = (nextProvider, previousProvider) => {
  if (!elements.llmToolCallMode) {
    return;
  }
  const prevDefault = resolveDefaultToolCallMode(previousProvider || DEFAULT_PROVIDER_ID);
  const current = normalizeToolCallMode(elements.llmToolCallMode.value, previousProvider);
  if (!elements.llmToolCallMode.value || current === prevDefault) {
    elements.llmToolCallMode.value = resolveDefaultToolCallMode(nextProvider);
  }
};

const roundFloat = (value) => {
  const factor = 10 ** FLOAT_INPUT_PRECISION;
  return Math.round(value * factor) / factor;
};

const trimTrailingZeros = (valueText) => {
  if (!valueText.includes(".")) {
    return valueText;
  }
  const trimmed = valueText.replace(/(?:\.0+|(\.\d*?[1-9])0+)$/, "$1").replace(/\.$/, "");
  return trimmed === "-0" ? "0" : trimmed;
};

const formatFloatForInput = (value, fallback) => {
  const num = Number.isFinite(value) ? value : fallback;
  if (!Number.isFinite(num)) {
    return "";
  }
  return trimTrailingZeros(roundFloat(num).toFixed(FLOAT_INPUT_PRECISION));
};

const parseFloatInput = (input, fallback) => {
  const parsed = Number.parseFloat(input?.value);
  if (!Number.isFinite(parsed)) {
    return fallback;
  }
  return roundFloat(parsed);
};

const parseOptionalIntInput = (input) => {
  const parsed = Number.parseInt(input?.value, 10);
  return Number.isFinite(parsed) && parsed > 0 ? parsed : null;
};

const parseOptionalFloatInput = (input) => {
  const parsed = Number.parseFloat(input?.value);
  return Number.isFinite(parsed) && parsed > 0 ? roundFloat(parsed) : null;
};

const normalizeTtsResponseFormat = (value) => {
  const raw = String(value || "").trim().toLowerCase();
  return ["wav", "mp3", "flac", "aac", "opus", "pcm"].includes(raw) ? raw : "wav";
};

const normalizeAsrResponseFormat = (value) => {
  const raw = String(value || "").trim().toLowerCase();
  return ["json", "text", "verbose_json", "srt", "vtt"].includes(raw) ? raw : "json";
};

const normalizeImageOutputFormat = (value) => {
  const raw = String(value || "").trim().toLowerCase();
  return ["png", "jpeg", "webp"].includes(raw) ? raw : "";
};

const ensureTtsVoiceDatalist = () => {
  if (!elements.llmTtsVoice || typeof document === "undefined") {
    return null;
  }
  let listId = elements.llmTtsVoice.getAttribute("list");
  let datalist = listId ? document.getElementById(listId) : null;
  if (!datalist) {
    listId = "llmTtsVoiceOptions";
    datalist = document.getElementById(listId);
    if (!datalist) {
      datalist = document.createElement("datalist");
      datalist.id = listId;
      document.body.appendChild(datalist);
    }
    elements.llmTtsVoice.setAttribute("list", listId);
  }
  return datalist;
};

const renderTtsVoiceOptions = (voices) => {
  lastTtsVoiceOptions = Array.isArray(voices) ? voices : [];
  const datalist = ensureTtsVoiceDatalist();
  if (!datalist) {
    return;
  }
  datalist.textContent = "";
  lastTtsVoiceOptions.forEach((voice) => {
    const option = document.createElement("option");
    option.value = voice;
    datalist.appendChild(option);
  });
};

// 规范化 LLM 配置，避免空值影响展示。
const normalizeVirtualReplayLogs = (logs) =>
  (Array.isArray(logs) ? logs : [])
    .map((item) => ({
      id: String(item?.id || "").trim(),
      name: String(item?.name || item?.id || "").trim(),
      enabled: item?.enabled !== false,
      format: String(item?.format || "").trim(),
      user_rounds: Number.isFinite(Number(item?.user_rounds)) ? Number(item.user_rounds) : 0,
      size_bytes: Number.isFinite(Number(item?.size_bytes)) ? Number(item.size_bytes) : 0,
      uploaded_at: String(item?.uploaded_at || "").trim(),
    }))
    .filter((item) => item.id);

const getSelectedVirtualReplayLog = () => {
  const fallbackModel = isVirtualReplayProvider(elements.llmProvider?.value)
    ? elements.llmModel?.value
    : "";
  const selectedId = String(elements.llmVirtualReplaySelect?.value || fallbackModel || "").trim();
  return state.llm.virtualLogs.find((log) => log.id === selectedId) || null;
};

const renderVirtualReplayOptions = () => {
  if (!elements.llmVirtualReplaySelect) {
    return;
  }
  const virtualSelected = isVirtualReplayProvider(elements.llmProvider?.value);
  const currentValue = String(virtualSelected ? elements.llmModel?.value ?? "" : elements.llmVirtualReplaySelect.value).trim();
  elements.llmVirtualReplaySelect.textContent = "";
  elements.llmVirtualReplaySelect.appendChild(new Option(
    getCurrentLanguage().startsWith("zh") ? "合成响应（不使用日志）" : "Synthetic response (no replay log)", ""
  ));
  {
    state.llm.virtualLogs.forEach((log) => {
      const option = document.createElement("option");
      option.value = log.id;
      option.textContent = `${log.name || log.id}${log.enabled ? "" : ` (${t("llm.virtual.disabled")})`} - ${t("llm.virtual.rounds", {
        rounds: log.user_rounds || 0,
      })}`;
      elements.llmVirtualReplaySelect.appendChild(option);
    });
  }
  const hasCurrent = Array.from(elements.llmVirtualReplaySelect.options).some(
    (option) => option.value === currentValue
  );
  if (currentValue && hasCurrent) {
    elements.llmVirtualReplaySelect.value = currentValue;
  } else {
    elements.llmVirtualReplaySelect.value = "";
  }
  if (virtualSelected && elements.llmModel) {
    elements.llmModel.value = elements.llmVirtualReplaySelect.value;
  }
  const selected = getSelectedVirtualReplayLog();
  if (elements.llmVirtualReplayStatus) {
    elements.llmVirtualReplayStatus.textContent = selected
      ? t("llm.virtual.status", {
          id: selected.id,
          rounds: selected.user_rounds || 0,
          state: selected.enabled ? t("llm.virtual.enabled") : t("llm.virtual.disabled"),
        })
      : t("llm.virtual.empty");
  }
};

const loadVirtualReplayLogs = async (options = {}) => {
  if (state.llm.virtualLogsLoaded && options.force !== true) {
    renderVirtualReplayOptions();
    return;
  }
  const wunderBase = getWunderBase();
  const response = await fetch(`${wunderBase}/admin/llm/virtual_logs`);
  if (!response.ok) {
    throw new Error(t("common.requestFailed", { status: response.status }));
  }
  const result = await response.json();
  state.llm.virtualLogs = normalizeVirtualReplayLogs(result.logs);
  state.llm.virtualLogsLoaded = true;
  renderVirtualReplayOptions();
};

const updateVirtualReplayVisibility = () => {
  const isLlm = normalizeModelType(elements.llmModelType?.value || "llm") === "llm";
  const virtualSelected = isLlm && isVirtualReplayProvider(elements.llmProvider?.value);
  showSimulationConfig(virtualSelected);
  if (elements.llmVirtualReplayRows) {
    elements.llmVirtualReplayRows.style.display = virtualSelected ? "" : "none";
  }
  if (elements.llmBaseUrl) {
    elements.llmBaseUrl.disabled = virtualSelected;
  }
  if (elements.llmApiKey) {
    elements.llmApiKey.disabled = virtualSelected;
  }
  if (elements.llmModel) {
    elements.llmModel.readOnly = virtualSelected;
  }
  if (elements.llmProbeContextBtn) {
    elements.llmProbeContextBtn.disabled = virtualSelected;
  }
  if (virtualSelected) {
    if (elements.llmBaseUrl) {
      elements.llmBaseUrl.value = "";
    }
    if (elements.llmApiKey) {
      elements.llmApiKey.value = "";
    }
    if (elements.llmModel && elements.llmVirtualReplaySelect?.value) {
      elements.llmModel.value = elements.llmVirtualReplaySelect.value;
    }
  }
  if (virtualSelected && !state.llm.virtualLogsLoaded) {
    loadVirtualReplayLogs().catch((error) => {
      appendLog(t("llm.virtual.loadFailed", { message: error.message }));
    });
  } else if (virtualSelected) {
    renderVirtualReplayOptions();
  }
};

// 子智能体能力块：并发上限默认 4，合法区间 1..=64（与核心配置保持一致）。
const SUBAGENT_DEFAULT_MAX_CONCURRENT = 4;
const SUBAGENT_MAX_CONCURRENT_LIMIT = 64;

const parseSubagentMaxConcurrent = (value) => {
  if (value === null || value === undefined || String(value).trim() === "") {
    return null;
  }
  const parsed = Number(String(value).trim());
  if (!Number.isInteger(parsed) || parsed < 1 || parsed > SUBAGENT_MAX_CONCURRENT_LIMIT) {
    return null;
  }
  return parsed;
};

// child_model 管理端不提供编辑，仅原样保留，避免整份覆盖保存时丢失。
const normalizeSubagentConfig = (raw) => {
  const childModel = String(raw?.child_model ?? "").trim();
  return {
    enabled: raw?.enabled === true,
    max_concurrent:
      parseSubagentMaxConcurrent(raw?.max_concurrent) ?? SUBAGENT_DEFAULT_MAX_CONCURRENT,
    child_model: childModel || null,
  };
};

const normalizeLlmConfig = (raw) => {
  const modelType = normalizeModelType(raw?.model_type);
  const provider = normalizeProviderId(raw?.provider || getDefaultProviderIdForType(modelType));
  return {
    subagent: normalizeSubagentConfig(raw?.subagent),
    simulation_speed: normalizeSimulationSpeed(raw?.simulation_speed),
    simulation: raw?.simulation ?? {},
    enable: raw?.enable !== false,
    model_type: modelType,
    provider,
    base_url: raw?.base_url || "",
    api_key: raw?.api_key || "",
    model: raw?.model || "",
    temperature:
      typeof raw?.temperature === "number" && !Number.isNaN(raw.temperature)
        ? raw.temperature
        : 0.7,
    timeout_s:
      typeof raw?.timeout_s === "number" && !Number.isNaN(raw.timeout_s) ? raw.timeout_s : 120,
    max_rounds:
      typeof raw?.max_rounds === "number" && !Number.isNaN(raw.max_rounds)
        ? raw.max_rounds
        : 1000,
    max_context:
      typeof raw?.max_context === "number" && !Number.isNaN(raw.max_context)
        ? raw.max_context
        : null,
    max_output:
      typeof raw?.max_output === "number" && !Number.isNaN(raw.max_output)
        ? raw.max_output
        : null,
    thinking_token_budget:
      typeof raw?.thinking_token_budget === "number" && !Number.isNaN(raw.thinking_token_budget)
        ? raw.thinking_token_budget
        : null,
    support_vision: raw?.support_vision === true,
    support_hearing: raw?.support_hearing === true,
    stream: raw?.stream === true,
    stream_include_usage: raw?.stream_include_usage !== false,
    api_mode: normalizeApiMode(raw?.api_mode),
    tool_call_mode: normalizeToolCallMode(raw?.tool_call_mode, provider),
    reasoning_effort: normalizeReasoningEffort(raw?.reasoning_effort),
    history_compaction_ratio:
      typeof raw?.history_compaction_ratio === "number" &&
      !Number.isNaN(raw.history_compaction_ratio)
        ? raw.history_compaction_ratio
        : 0.9,
    tts_voice: raw?.tts_voice || "",
    tts_instructions: raw?.tts_instructions || "",
    tts_response_format: normalizeTtsResponseFormat(raw?.tts_response_format),
    tts_speed: typeof raw?.tts_speed === "number" && !Number.isNaN(raw.tts_speed) ? raw.tts_speed : 1,
    asr_language: raw?.asr_language || "",
    asr_prompt: raw?.asr_prompt || "",
    asr_response_format: normalizeAsrResponseFormat(raw?.asr_response_format),
    asr_temperature:
      typeof raw?.asr_temperature === "number" && !Number.isNaN(raw.asr_temperature)
        ? raw.asr_temperature
        : 0,
    image_default_size: raw?.image_default_size || raw?.image_size || "",
    image_max_size: raw?.image_max_size || "",
    image_output_format: normalizeImageOutputFormat(raw?.image_output_format),
    image_negative_prompt: raw?.image_negative_prompt || "",
    image_num_inference_steps:
      typeof raw?.image_num_inference_steps === "number" && !Number.isNaN(raw.image_num_inference_steps)
        ? raw.image_num_inference_steps
        : 30,
    image_guidance_scale:
      typeof raw?.image_guidance_scale === "number" && !Number.isNaN(raw.image_guidance_scale)
        ? raw.image_guidance_scale
        : null,
    video_size: raw?.video_size || "",
    video_seconds: typeof raw?.video_seconds === "number" && !Number.isNaN(raw.video_seconds)
      ? raw.video_seconds
      : null,
    video_fps: typeof raw?.video_fps === "number" && !Number.isNaN(raw.video_fps)
      ? raw.video_fps
      : null,
    video_num_frames:
      typeof raw?.video_num_frames === "number" && !Number.isNaN(raw.video_num_frames)
        ? raw.video_num_frames
        : null,
    video_negative_prompt: raw?.video_negative_prompt || "",
    video_num_inference_steps:
      typeof raw?.video_num_inference_steps === "number" &&
      !Number.isNaN(raw.video_num_inference_steps)
        ? raw.video_num_inference_steps
        : null,
    video_guidance_scale:
      typeof raw?.video_guidance_scale === "number" &&
      !Number.isNaN(raw.video_guidance_scale)
        ? raw.video_guidance_scale
        : null,
    video_guidance_scale_2:
      typeof raw?.video_guidance_scale_2 === "number" &&
      !Number.isNaN(raw.video_guidance_scale_2)
        ? raw.video_guidance_scale_2
        : null,
    video_boundary_ratio:
      typeof raw?.video_boundary_ratio === "number" &&
      !Number.isNaN(raw.video_boundary_ratio)
        ? raw.video_boundary_ratio
        : null,
    video_flow_shift:
      typeof raw?.video_flow_shift === "number" && !Number.isNaN(raw.video_flow_shift)
        ? raw.video_flow_shift
        : null,
    video_enable_frame_interpolation: raw?.video_enable_frame_interpolation === true,
    mock_if_unconfigured: raw?.mock_if_unconfigured !== false,
  };
};

// 新增模型默认开启视觉，并预填常用输出预算。
const buildNewLlmConfig = () =>
  normalizeLlmConfig({
    support_vision: true,
    max_output: 32768,
    thinking_token_budget: 16384,
  });

// 规范化多模型配置集合。
const normalizeLlmSet = (raw) => {
  const llm = raw || {};
  const models = llm.models || {};
  const normalizedModels = {};
  const order = [];
  Object.entries(models).forEach(([name, config]) => {
    const trimmed = String(name || "").trim();
    if (!trimmed) {
      return;
    }
    normalizedModels[trimmed] = normalizeLlmConfig(config || {});
    order.push(trimmed);
  });
  let defaultName = String(llm.default || "").trim();
  if (!defaultName || !normalizedModels[defaultName]) {
    defaultName = "";
  }
  defaultName = resolveDefaultLlmName(defaultName, normalizedModels, order);
  const defaultEmbeddingName = resolveDefaultModelNameByType(
    llm.default_embedding,
    "embedding",
    normalizedModels,
    order
  );
  const defaultAsrName = resolveDefaultModelNameByType(
    llm.default_asr,
    "asr",
    normalizedModels,
    order
  );
  const defaultTtsName = resolveDefaultModelNameByType(
    llm.default_tts,
    "tts",
    normalizedModels,
    order
  );
  const defaultImageName = resolveDefaultModelNameByType(
    llm.default_image,
    "image",
    normalizedModels,
    order
  );
  const defaultVideoName = resolveDefaultModelNameByType(
    llm.default_video,
    "video",
    normalizedModels,
    order
  );
  const defaultDecisionName = resolveDefaultModelNameByType(
    llm.default_decision,
    "decision",
    normalizedModels,
    order
  );
  return {
    defaultName,
    defaultEmbeddingName,
    defaultAsrName,
    defaultTtsName,
    defaultImageName,
    defaultVideoName,
    defaultDecisionName,
    models: normalizedModels,
    order,
  };
};

const getDisplayName = (name) => state.llm.nameEdits?.[name] || name;

const clearLlmForm = () => {
  renderSimulationConfig("fast");
  const modelType = normalizeModelType(elements.llmModelType?.value || "llm");
  const defaultProvider = getDefaultProviderIdForType(modelType);
  if (elements.llmConfigName) {
    elements.llmConfigName.value = "";
  }
  if (elements.llmModelType) {
    elements.llmModelType.value = "llm";
  }
  renderProviderOptions(defaultProvider);
  elements.llmProvider.value = defaultProvider;
  elements.llmModel.value = "";
  elements.llmBaseUrl.value = "";
  elements.llmApiKey.value = "";
  elements.llmTemperature.value = formatFloatForInput(0.7, 0.7);
  elements.llmTimeout.value = 120;
  elements.llmMaxRounds.value = 1000;
  elements.llmMaxContext.value = "";
  elements.llmMaxOutput.value = "";
  if (elements.llmThinkingTokenBudget) {
    elements.llmThinkingTokenBudget.value = "";
  }
  elements.llmVision.checked = false;
  elements.llmHearing.checked = false;
  elements.llmStreamIncludeUsage.checked = true;
  if (elements.llmApiMode) {
    elements.llmApiMode.value = "chat_completions";
  }
  if (elements.llmToolCallMode) {
    elements.llmToolCallMode.value = "function_call";
  }
  if (elements.llmSubagentEnabled) {
    elements.llmSubagentEnabled.checked = false;
  }
  if (elements.llmSubagentMax) {
    elements.llmSubagentMax.value = String(SUBAGENT_DEFAULT_MAX_CONCURRENT);
  }
  if (elements.llmReasoningEffort) {
    elements.llmReasoningEffort.value = "";
  }
  elements.llmHistoryCompactionRatio.value = formatFloatForInput(0.9, 0.9);
  if (elements.llmTtsVoice) elements.llmTtsVoice.value = "";
  if (elements.llmTtsInstructions) elements.llmTtsInstructions.value = "";
  if (elements.llmTtsResponseFormat) elements.llmTtsResponseFormat.value = "wav";
  if (elements.llmTtsSpeed) elements.llmTtsSpeed.value = formatFloatForInput(1, 1);
  if (elements.llmAsrLanguage) elements.llmAsrLanguage.value = "";
  if (elements.llmAsrPrompt) elements.llmAsrPrompt.value = "";
  if (elements.llmAsrResponseFormat) elements.llmAsrResponseFormat.value = "json";
  if (elements.llmAsrTemperature) elements.llmAsrTemperature.value = formatFloatForInput(0, 0);
  if (elements.llmImageDefaultSize) elements.llmImageDefaultSize.value = "";
  if (elements.llmImageMaxSize) elements.llmImageMaxSize.value = "";
  if (elements.llmImageOutputFormat) elements.llmImageOutputFormat.value = "";
  if (elements.llmImageSteps) elements.llmImageSteps.value = "";
  if (elements.llmImageGuidanceScale) elements.llmImageGuidanceScale.value = "";
  if (elements.llmImageNegativePrompt) elements.llmImageNegativePrompt.value = "";
  if (elements.llmVideoSize) elements.llmVideoSize.value = "";
  if (elements.llmVideoSeconds) elements.llmVideoSeconds.value = "";
  if (elements.llmVideoFps) elements.llmVideoFps.value = "";
  if (elements.llmVideoNumFrames) elements.llmVideoNumFrames.value = "";
  if (elements.llmVideoSteps) elements.llmVideoSteps.value = "";
  if (elements.llmVideoGuidanceScale) elements.llmVideoGuidanceScale.value = "";
  if (elements.llmVideoGuidanceScale2) elements.llmVideoGuidanceScale2.value = "";
  if (elements.llmVideoBoundaryRatio) elements.llmVideoBoundaryRatio.value = "";
  if (elements.llmVideoFlowShift) elements.llmVideoFlowShift.value = "";
  if (elements.llmVideoNegativePrompt) elements.llmVideoNegativePrompt.value = "";
  if (elements.llmVideoFrameInterpolation) elements.llmVideoFrameInterpolation.checked = false;
  if (elements.llmVideoSize) elements.llmVideoSize.value = "";
  if (elements.llmVideoSeconds) elements.llmVideoSeconds.value = "";
  if (elements.llmVideoFps) elements.llmVideoFps.value = "";
  if (elements.llmVideoNumFrames) elements.llmVideoNumFrames.value = "";
  if (elements.llmVideoSteps) elements.llmVideoSteps.value = "";
  if (elements.llmVideoGuidanceScale) elements.llmVideoGuidanceScale.value = "";
  if (elements.llmVideoGuidanceScale2) elements.llmVideoGuidanceScale2.value = "";
  if (elements.llmVideoBoundaryRatio) elements.llmVideoBoundaryRatio.value = "";
  if (elements.llmVideoFlowShift) elements.llmVideoFlowShift.value = "";
  if (elements.llmVideoNegativePrompt) elements.llmVideoNegativePrompt.value = "";
  if (elements.llmVideoFrameInterpolation) elements.llmVideoFrameInterpolation.checked = false;
  applyProviderDefaults(defaultProvider, { forceBaseUrl: false });
  lastProviderSelection = defaultProvider;
  updateLlmTypeVisibility("llm");
  updateVirtualReplayVisibility();
};

const updateLlmTypeVisibility = (modelType) => {
  const normalized = normalizeModelType(modelType || elements.llmModelType?.value || "llm");
  const isLlm = normalized === "llm";
  const isAsr = normalized === "asr";
  const isTts = normalized === "tts";
  const isImage = normalized === "image";
  const isVideo = normalized === "video";
  const showGeneration = true;
  const toggle = (element, visible) => {
    if (!element) {
      return;
    }
    element.style.display = visible ? "" : "none";
  };
  toggle(elements.llmGenerationCard, showGeneration);
  toggle(elements.llmTemperatureRow, isLlm);
  toggle(elements.llmTimeout?.closest(".form-row"), isLlm);
  toggle(elements.llmMaxOutputRow, isLlm);
  toggle(elements.llmThinkingTokenBudgetRow, isLlm);
  toggle(elements.llmMaxRoundsRow, isLlm);
  toggle(elements.llmMaxContextRow, isLlm);
  toggle(elements.llmAsrRows, isAsr);
  toggle(elements.llmTtsRows, isTts);
  toggle(elements.llmImageRows, isImage);
  toggle(elements.llmVideoRows, isVideo);
  toggle(elements.llmConnectionOnlyHint, !showGeneration);
  toggle(elements.llmCapabilitiesCard, isLlm);
  toggle(elements.llmSubagentRows, isLlm);
  toggle(elements.llmCompactionCard, isLlm);
  if (elements.llmGenerationTitle && showGeneration) {
    const titleKey =
      normalized === "tts"
        ? "llm.section.tts"
        : normalized === "asr"
          ? "llm.section.asr"
        : normalized === "image"
          ? "llm.section.image"
          : normalized === "video"
            ? "llm.section.video"
          : "llm.section.generation";
    elements.llmGenerationTitle.textContent = t(titleKey);
  }
  renderProviderOptions(elements.llmProvider?.value || DEFAULT_PROVIDER_ID);
  updateVirtualReplayVisibility();
};

// 将 LLM 配置渲染到表单。
const applyLlmConfigToForm = (name, config) => {
  if (!name || !config) {
    clearLlmForm();
    return;
  }
  const llm = normalizeLlmConfig(config || {});
  if (elements.llmEnableToggle) {
    elements.llmEnableToggle.checked = llm.enable !== false;
  }
  renderSimulationConfig(llm.simulation_speed, llm.simulation);
  if (elements.llmConfigName) {
    elements.llmConfigName.value = getDisplayName(name);
  }
  if (elements.llmModelType) {
    elements.llmModelType.value = normalizeModelType(llm.model_type);
  }
  renderProviderOptions(llm.provider);
  elements.llmProvider.value = llm.provider;
  elements.llmModel.value = llm.model;
  elements.llmBaseUrl.value = llm.base_url;
  rememberProviderBaseUrl(llm.provider, llm.base_url);
  elements.llmApiKey.value = llm.api_key;
  elements.llmTemperature.value = formatFloatForInput(llm.temperature, 0.7);
  elements.llmTimeout.value = llm.timeout_s;
  elements.llmMaxRounds.value = llm.max_rounds ?? 1000;
  elements.llmMaxContext.value = llm.max_context ?? "";
  elements.llmMaxOutput.value = llm.max_output ?? "";
  if (elements.llmThinkingTokenBudget) {
    elements.llmThinkingTokenBudget.value = llm.thinking_token_budget ?? "";
  }
  elements.llmVision.checked = llm.support_vision;
  elements.llmHearing.checked = llm.support_hearing;
  elements.llmStreamIncludeUsage.checked = llm.stream_include_usage === true;
  if (elements.llmApiMode) {
    elements.llmApiMode.value = normalizeApiMode(llm.api_mode);
  }
  if (elements.llmToolCallMode) {
    elements.llmToolCallMode.value = toolCallModeForApiMode(llm.api_mode);
  }
  if (elements.llmSubagentEnabled) {
    elements.llmSubagentEnabled.checked = llm.subagent.enabled === true;
  }
  if (elements.llmSubagentMax) {
    elements.llmSubagentMax.value = String(llm.subagent.max_concurrent);
  }
  if (elements.llmReasoningEffort) {
    elements.llmReasoningEffort.value = normalizeReasoningEffort(llm.reasoning_effort);
  }
  elements.llmHistoryCompactionRatio.value = formatFloatForInput(
    llm.history_compaction_ratio ?? 0.9,
    0.9
  );
  if (elements.llmTtsVoice) elements.llmTtsVoice.value = llm.tts_voice || "";
  if (elements.llmTtsInstructions) {
    elements.llmTtsInstructions.value = llm.tts_instructions || "";
  }
  if (elements.llmTtsResponseFormat) {
    elements.llmTtsResponseFormat.value = normalizeTtsResponseFormat(llm.tts_response_format);
  }
  if (elements.llmTtsSpeed) {
    elements.llmTtsSpeed.value = formatFloatForInput(llm.tts_speed ?? 1, 1);
  }
  if (elements.llmAsrLanguage) {
    elements.llmAsrLanguage.value = llm.asr_language || "";
  }
  if (elements.llmAsrPrompt) {
    elements.llmAsrPrompt.value = llm.asr_prompt || "";
  }
  if (elements.llmAsrResponseFormat) {
    elements.llmAsrResponseFormat.value = normalizeAsrResponseFormat(llm.asr_response_format);
  }
  if (elements.llmAsrTemperature) {
    elements.llmAsrTemperature.value = formatFloatForInput(llm.asr_temperature ?? 0, 0);
  }
  if (elements.llmImageDefaultSize) {
    elements.llmImageDefaultSize.value = llm.image_default_size || "";
  }
  if (elements.llmImageMaxSize) elements.llmImageMaxSize.value = llm.image_max_size || "";
  if (elements.llmImageOutputFormat) {
    elements.llmImageOutputFormat.value = normalizeImageOutputFormat(llm.image_output_format);
  }
  if (elements.llmImageSteps) elements.llmImageSteps.value = llm.image_num_inference_steps ?? 30;
  if (elements.llmImageGuidanceScale) {
    elements.llmImageGuidanceScale.value = llm.image_guidance_scale ?? "";
  }
  if (elements.llmImageNegativePrompt) {
    elements.llmImageNegativePrompt.value = llm.image_negative_prompt || "";
  }
  if (elements.llmVideoSize) elements.llmVideoSize.value = llm.video_size || "";
  if (elements.llmVideoSeconds) elements.llmVideoSeconds.value = llm.video_seconds ?? "";
  if (elements.llmVideoFps) elements.llmVideoFps.value = llm.video_fps ?? "";
  if (elements.llmVideoNumFrames) elements.llmVideoNumFrames.value = llm.video_num_frames ?? "";
  if (elements.llmVideoSteps) {
    elements.llmVideoSteps.value = llm.video_num_inference_steps ?? "";
  }
  if (elements.llmVideoGuidanceScale) {
    elements.llmVideoGuidanceScale.value = llm.video_guidance_scale ?? "";
  }
  if (elements.llmVideoGuidanceScale2) {
    elements.llmVideoGuidanceScale2.value = llm.video_guidance_scale_2 ?? "";
  }
  if (elements.llmVideoBoundaryRatio) {
    elements.llmVideoBoundaryRatio.value = llm.video_boundary_ratio ?? "";
  }
  if (elements.llmVideoFlowShift) {
    elements.llmVideoFlowShift.value = llm.video_flow_shift ?? "";
  }
  if (elements.llmVideoNegativePrompt) {
    elements.llmVideoNegativePrompt.value = llm.video_negative_prompt || "";
  }
  if (elements.llmVideoFrameInterpolation) {
    elements.llmVideoFrameInterpolation.checked = llm.video_enable_frame_interpolation === true;
  }
  updateLlmTypeVisibility(llm.model_type);
  applyProviderDefaults(llm.provider, {
    forceBaseUrl: !llm.base_url,
    previousProvider: lastProviderSelection,
  });
  if (isVirtualReplayProvider(llm.provider) && elements.llmModel) {
    elements.llmModel.value = llm.model;
  }
  updateVirtualReplayVisibility();
  renderVirtualReplayOptions();
  lastProviderSelection = llm.provider;
};

const updateDetailHeader = () => {
  const activeName = state.llm.activeName;
  const config = state.llm.configs[activeName];
  if (!activeName || !config) {
    if (elements.llmDetailTitle) {
      elements.llmDetailTitle.textContent = t("llm.detail.emptyTitle");
    }
    if (elements.llmDetailMeta) {
      elements.llmDetailMeta.textContent = t("llm.detail.emptyMeta");
    }
    if (elements.llmSetDefaultBtn) {
      elements.llmSetDefaultBtn.disabled = true;
      elements.llmSetDefaultBtn.classList.remove("llm-default-btn");
    }
    if (elements.llmEnableToggle) {
      elements.llmEnableToggle.disabled = true;
      elements.llmEnableToggle.checked = false;
    }
    if (elements.llmDeleteBtn) {
      elements.llmDeleteBtn.disabled = true;
    }
    return;
  }
  const title = getDisplayName(activeName);
  if (elements.llmDetailTitle) {
    elements.llmDetailTitle.textContent = title;
  }
  if (elements.llmDetailMeta) {
    const parts = [];
    const modelType = normalizeModelType(config?.model_type);
    const isDefault =
      (modelType === "llm" && activeName === state.llm.defaultName) ||
      (modelType === "embedding" && activeName === state.llm.defaultEmbeddingName) ||
      (modelType === "asr" && activeName === state.llm.defaultAsrName) ||
      (modelType === "tts" && activeName === state.llm.defaultTtsName) ||
      (modelType === "image" && activeName === state.llm.defaultImageName) ||
      (modelType === "video" && activeName === state.llm.defaultVideoName) ||
      (modelType === "decision" && activeName === state.llm.defaultDecisionName);
    if (isDefault) {
      parts.push(t("llm.default"));
    }
    if (config.model) {
      parts.push(
        isVirtualReplayProvider(config.provider)
          ? `JSONL: ${config.model}`
          : t("llm.modelLabel", { model: config.model })
      );
    }
    if (config.base_url) {
      parts.push(config.base_url);
    }
    elements.llmDetailMeta.textContent = parts.join(" · ") || t("llm.detail.selected");
  }
  if (elements.llmSetDefaultBtn) {
    const modelType = normalizeModelType(config?.model_type);
    const isDefault =
      (modelType === "llm" && activeName === state.llm.defaultName) ||
      (modelType === "embedding" && activeName === state.llm.defaultEmbeddingName) ||
      (modelType === "asr" && activeName === state.llm.defaultAsrName) ||
      (modelType === "tts" && activeName === state.llm.defaultTtsName) ||
      (modelType === "image" && activeName === state.llm.defaultImageName) ||
      (modelType === "video" && activeName === state.llm.defaultVideoName) ||
      (modelType === "decision" && activeName === state.llm.defaultDecisionName);
    elements.llmSetDefaultBtn.disabled = isDefault;
    elements.llmSetDefaultBtn.classList.toggle("llm-default-btn", isDefault);
  }
  if (elements.llmEnableToggle) {
    elements.llmEnableToggle.disabled = false;
    elements.llmEnableToggle.checked = config.enable !== false;
  }
  if (elements.llmDeleteBtn) {
    elements.llmDeleteBtn.disabled = state.llm.order.length <= 1;
  }
};

// 渲染模型配置列表，支持默认标记与当前选中状态。
const renderLlmList = () => {
  if (!elements.llmConfigList) {
    return;
  }
  elements.llmConfigList.textContent = "";
  if (!state.llm.order.length) {
    elements.llmConfigList.textContent = t("llm.list.empty");
    return;
  }
  state.llm.order.forEach((name) => {
    const config = state.llm.configs[name];
    const item = document.createElement("button");
    item.type = "button";
    item.className = "list-item";
    if (name === state.llm.activeName) {
      item.classList.add("active");
    }

    const title = document.createElement("div");
    title.className = "llm-list-item-title";
    const modelType = normalizeModelType(config?.model_type);
    const icon = document.createElement("i");
    const iconClass =
      modelType === "embedding"
        ? "fa-cube"
        : modelType === "asr"
          ? "fa-microphone-lines"
        : modelType === "tts"
          ? "fa-volume-high"
          : modelType === "image"
            ? "fa-image"
            : modelType === "video"
              ? "fa-film"
              : modelType === "decision"
                ? "fa-route"
                : "fa-robot";
    icon.className = `fa-solid ${iconClass} llm-type-icon is-${modelType}`;
    const titleText = document.createElement("span");
    titleText.className = "llm-list-item-name";
    titleText.textContent = getDisplayName(name);
    title.appendChild(icon);
    title.appendChild(titleText);
    const isDefault =
      (modelType === "llm" && name === state.llm.defaultName) ||
      (modelType === "embedding" && name === state.llm.defaultEmbeddingName) ||
      (modelType === "asr" && name === state.llm.defaultAsrName) ||
      (modelType === "tts" && name === state.llm.defaultTtsName) ||
      (modelType === "image" && name === state.llm.defaultImageName) ||
      (modelType === "video" && name === state.llm.defaultVideoName) ||
      (modelType === "decision" && name === state.llm.defaultDecisionName);
    if (isDefault) {
      const badge = document.createElement("span");
      badge.className = "llm-default-tag";
      badge.innerHTML = `<i class="fa-solid fa-star"></i>${t("llm.defaultBadge")}`;
      title.appendChild(badge);
    }
    if (modelType === "llm" && config?.subagent?.enabled === true) {
      const subagentTag = document.createElement("span");
      subagentTag.className = "llm-subagent-tag";
      subagentTag.textContent = t("llm.subagentBadge");
      title.appendChild(subagentTag);
    }
    if (config?.enable === false) {
      const disabledTag = document.createElement("span");
      disabledTag.className = "llm-disabled-tag";
      disabledTag.textContent = t("llm.disabled");
      title.appendChild(disabledTag);
    }

    const meta = document.createElement("small");
    const metaParts = [];
    if (config?.model) {
      metaParts.push(config.model);
    }
    if (config?.base_url) {
      metaParts.push(config.base_url);
    }
    meta.textContent = metaParts.join(" · ") || t("llm.meta.empty");

    item.appendChild(title);
    item.appendChild(meta);
    item.addEventListener("click", () => {
      try { selectLlmConfig(name); } catch { /* Keep the current form open to correct invalid settings. */ }
    });
    elements.llmConfigList.appendChild(item);
  });
};

// 从表单构建 LLM 配置。
const buildLlmConfigFromForm = (baseConfig) => {
  const base = normalizeLlmConfig(baseConfig || {});
  const temperature = parseFloatInput(elements.llmTemperature, 0.7);
  const timeout = Number.parseInt(elements.llmTimeout.value, 10);
  const maxRounds = Number.parseInt(elements.llmMaxRounds.value, 10);
  const maxContext = Number.parseInt(elements.llmMaxContext.value, 10);
  const maxOutput = Number.parseInt(elements.llmMaxOutput.value, 10);
  const thinkingTokenBudget = Number.parseInt(elements.llmThinkingTokenBudget?.value, 10);
  const historyCompactionRatio = parseFloatInput(elements.llmHistoryCompactionRatio, 0.9);
  const modelType = normalizeModelType(elements.llmModelType?.value || base.model_type);
  const provider = normalizeProviderId(elements.llmProvider.value || base.provider);
  const virtualSelected = modelType === "llm" && isVirtualReplayProvider(provider);
  const baseUrl = virtualSelected ? "" : elements.llmBaseUrl.value.trim();
  const apiKey = virtualSelected ? "" : elements.llmApiKey.value.trim();
  const model = virtualSelected
    ? String(elements.llmVirtualReplaySelect?.value || elements.llmModel.value || "").trim()
    : elements.llmModel.value.trim();
  const timeoutValue = Number.isFinite(timeout) ? timeout : 120;
  // 子智能体最大数目：留空按默认 4，填了就必须是 1..64 的整数。
  const subagentMaxRaw = String(elements.llmSubagentMax?.value ?? "").trim();
  const subagentMaxConcurrent = subagentMaxRaw
    ? parseSubagentMaxConcurrent(subagentMaxRaw)
    : SUBAGENT_DEFAULT_MAX_CONCURRENT;
  if (modelType === "llm" && subagentMaxConcurrent === null) {
    throw new Error(t("llm.field.subagentMaxInvalid"));
  }
  const reasoningEffort = normalizeReasoningEffort(
    elements.llmReasoningEffort?.value || base.reasoning_effort
  );
  const commonConfig = {
    enable: elements.llmEnableToggle ? elements.llmEnableToggle.checked : base.enable,
    model_type: modelType,
    provider,
    base_url: baseUrl,
    api_key: apiKey,
    model,
    mock_if_unconfigured: base.mock_if_unconfigured,
  };
  if (modelType === "embedding") {
    return commonConfig;
  }
  if (modelType === "asr") {
    return {
      ...commonConfig,
      asr_language: elements.llmAsrLanguage?.value.trim() || undefined,
      asr_prompt: elements.llmAsrPrompt?.value.trim() || undefined,
      asr_response_format: normalizeAsrResponseFormat(elements.llmAsrResponseFormat?.value),
      asr_temperature: parseFloatInput(elements.llmAsrTemperature, 0),
    };
  }
  if (modelType === "tts") {
    return {
      ...commonConfig,
      tts_voice: elements.llmTtsVoice?.value.trim() || undefined,
      tts_instructions: elements.llmTtsInstructions?.value.trim() || undefined,
      tts_response_format: normalizeTtsResponseFormat(elements.llmTtsResponseFormat?.value),
      tts_speed: parseOptionalFloatInput(elements.llmTtsSpeed) ?? 1,
    };
  }
  if (modelType === "image") {
    return {
      ...commonConfig,
      image_default_size: elements.llmImageDefaultSize?.value.trim() || undefined,
      image_max_size: elements.llmImageMaxSize?.value.trim() || undefined,
      image_output_format:
        normalizeImageOutputFormat(elements.llmImageOutputFormat?.value) || undefined,
      image_negative_prompt: elements.llmImageNegativePrompt?.value.trim() || undefined,
      image_num_inference_steps: parseOptionalIntInput(elements.llmImageSteps) || undefined,
      image_guidance_scale: parseOptionalFloatInput(elements.llmImageGuidanceScale) || undefined,
    };
  }
  if (modelType === "video") {
    return {
      ...commonConfig,
      video_size: elements.llmVideoSize?.value.trim() || undefined,
      video_seconds: parseOptionalFloatInput(elements.llmVideoSeconds) || undefined,
      video_fps: parseOptionalIntInput(elements.llmVideoFps) || undefined,
      video_num_frames: parseOptionalIntInput(elements.llmVideoNumFrames) || undefined,
      video_negative_prompt: elements.llmVideoNegativePrompt?.value.trim() || undefined,
      video_num_inference_steps: parseOptionalIntInput(elements.llmVideoSteps) || undefined,
      video_guidance_scale: parseOptionalFloatInput(elements.llmVideoGuidanceScale) || undefined,
      video_guidance_scale_2: parseOptionalFloatInput(elements.llmVideoGuidanceScale2) || undefined,
      video_boundary_ratio: parseOptionalFloatInput(elements.llmVideoBoundaryRatio) || undefined,
      video_flow_shift: parseOptionalFloatInput(elements.llmVideoFlowShift) || undefined,
      video_enable_frame_interpolation: elements.llmVideoFrameInterpolation?.checked === true,
    };
  }
  return {
    ...commonConfig,
    // 子智能体块仅对话模型拥有；child_model 不在表单里，沿用原值。
    subagent: {
      enabled: elements.llmSubagentEnabled?.checked === true,
      max_concurrent: subagentMaxConcurrent ?? SUBAGENT_DEFAULT_MAX_CONCURRENT,
      child_model: base.subagent?.child_model || null,
    },
    temperature: Number.isFinite(temperature) ? temperature : 0.7,
    timeout_s: timeoutValue,
    max_rounds: Number.isFinite(maxRounds) && maxRounds > 0 ? maxRounds : base.max_rounds ?? 1000,
    max_context: Number.isFinite(maxContext) && maxContext > 0 ? maxContext : null,
    max_output: Number.isFinite(maxOutput) && maxOutput > 0 ? maxOutput : null,
    thinking_token_budget:
      Number.isFinite(thinkingTokenBudget) && thinkingTokenBudget > 0 ? thinkingTokenBudget : null,
    support_vision: elements.llmVision.checked,
    support_hearing: elements.llmHearing.checked,
    stream: base.stream,
    stream_include_usage: elements.llmStreamIncludeUsage.checked,
    api_mode: normalizeApiMode(elements.llmApiMode?.value || base.api_mode),
    tool_call_mode: normalizeToolCallMode(
      toolCallModeForApiMode(elements.llmApiMode?.value || base.api_mode),
      provider
    ),
    reasoning_effort: reasoningEffort || null,
    simulation_speed: readSimulationConfig(),
    simulation: virtualSelected ? readSimulationOptions() : undefined,
    history_compaction_ratio:
      Number.isFinite(historyCompactionRatio) && historyCompactionRatio > 0
        ? historyCompactionRatio
        : base.history_compaction_ratio ?? 0.9,
  };
};

const buildLlmConfigForPayload = (rawConfig) => {
  const config = normalizeLlmConfig(rawConfig || {});
  const provider = normalizeProviderId(config.provider);
  const virtualReplay = normalizeModelType(config.model_type) === "llm" && isVirtualReplayProvider(provider);
  const commonConfig = {
    enable: config.enable,
    model_type: normalizeModelType(config.model_type),
    provider,
    base_url: virtualReplay ? undefined : config.base_url || undefined,
    api_key: virtualReplay ? undefined : config.api_key || undefined,
    model: config.model || undefined,
    mock_if_unconfigured: config.mock_if_unconfigured,
  };
  if (commonConfig.model_type === "embedding") {
    return commonConfig;
  }
  if (commonConfig.model_type === "asr") {
    return {
      ...commonConfig,
      asr_language: config.asr_language || undefined,
      asr_prompt: config.asr_prompt || undefined,
      asr_response_format: normalizeAsrResponseFormat(config.asr_response_format),
      asr_temperature:
        Number.isFinite(config.asr_temperature) && config.asr_temperature >= 0
          ? config.asr_temperature
          : 0,
    };
  }
  if (commonConfig.model_type === "tts") {
    return {
      ...commonConfig,
      tts_voice: config.tts_voice || undefined,
      tts_instructions: config.tts_instructions || undefined,
      tts_response_format: normalizeTtsResponseFormat(config.tts_response_format),
      tts_speed: Number.isFinite(config.tts_speed) && config.tts_speed > 0 ? config.tts_speed : 1,
    };
  }
  if (commonConfig.model_type === "image") {
    return {
      ...commonConfig,
      image_default_size: config.image_default_size || undefined,
      image_max_size: config.image_max_size || undefined,
      image_output_format: config.image_output_format || undefined,
      image_negative_prompt: config.image_negative_prompt || undefined,
      image_num_inference_steps:
        Number.isFinite(config.image_num_inference_steps) && config.image_num_inference_steps > 0
          ? config.image_num_inference_steps
          : undefined,
      image_guidance_scale:
        Number.isFinite(config.image_guidance_scale) && config.image_guidance_scale > 0
          ? config.image_guidance_scale
          : undefined,
    };
  }
  if (commonConfig.model_type === "video") {
    return {
      ...commonConfig,
      video_size: config.video_size || undefined,
      video_seconds:
        Number.isFinite(config.video_seconds) && config.video_seconds > 0
          ? config.video_seconds
          : undefined,
      video_fps:
        Number.isFinite(config.video_fps) && config.video_fps > 0
          ? config.video_fps
          : undefined,
      video_num_frames:
        Number.isFinite(config.video_num_frames) && config.video_num_frames > 0
          ? config.video_num_frames
          : undefined,
      video_negative_prompt: config.video_negative_prompt || undefined,
      video_num_inference_steps:
        Number.isFinite(config.video_num_inference_steps) && config.video_num_inference_steps > 0
          ? config.video_num_inference_steps
          : undefined,
      video_guidance_scale:
        Number.isFinite(config.video_guidance_scale) && config.video_guidance_scale > 0
          ? config.video_guidance_scale
          : undefined,
      video_guidance_scale_2:
        Number.isFinite(config.video_guidance_scale_2) && config.video_guidance_scale_2 > 0
          ? config.video_guidance_scale_2
          : undefined,
      video_boundary_ratio:
        Number.isFinite(config.video_boundary_ratio) && config.video_boundary_ratio > 0
          ? config.video_boundary_ratio
          : undefined,
      video_flow_shift:
        Number.isFinite(config.video_flow_shift) && config.video_flow_shift > 0
          ? config.video_flow_shift
          : undefined,
      video_enable_frame_interpolation: config.video_enable_frame_interpolation === true,
    };
  }
  return {
    ...commonConfig,
    // 服务端用整份 llm 覆盖保存，对话模型必须显式带上子智能体块，否则已有标记会被清空。
    subagent: {
      enabled: config.subagent?.enabled === true,
      max_concurrent: config.subagent?.max_concurrent ?? SUBAGENT_DEFAULT_MAX_CONCURRENT,
      child_model: config.subagent?.child_model || null,
    },
    api_mode: config.api_mode || undefined,
    temperature: config.temperature,
    timeout_s: config.timeout_s,
    max_rounds: config.max_rounds,
    max_context: config.max_context || undefined,
    max_output: config.max_output || undefined,
    thinking_token_budget: config.thinking_token_budget || undefined,
    support_vision: config.support_vision,
    support_hearing: config.support_hearing,
    stream: config.stream,
    stream_include_usage: config.stream_include_usage,
    tool_call_mode: config.tool_call_mode,
    reasoning_effort: config.reasoning_effort || undefined,
    simulation_speed: virtualReplay ? config.simulation_speed : undefined,
    simulation: virtualReplay ? config.simulation : undefined,
    history_compaction_ratio: config.history_compaction_ratio,
  };
};

// 将当前表单内容写回状态，避免切换时丢失编辑内容。
const syncActiveConfigToState = () => {
  const activeName = state.llm.activeName;
  if (!activeName || !state.llm.configs[activeName]) {
    return;
  }
  try {
    state.llm.configs[activeName] = buildLlmConfigFromForm(state.llm.configs[activeName]);
  } catch (error) {
    notify(error.message, "error");
    throw error;
  }
};

const handleVirtualReplaySelection = () => {
  if (!elements.llmVirtualReplaySelect) {
    return;
  }
  if (isVirtualReplayProvider(elements.llmProvider?.value) && elements.llmModel) {
    elements.llmModel.value = elements.llmVirtualReplaySelect.value || "";
    syncActiveConfigToState();
  }
  renderVirtualReplayOptions();
};

const uploadVirtualReplayLog = async () => {
  const file = elements.llmVirtualReplayUploadInput?.files?.[0];
  if (!file) {
    notify(t("llm.virtual.fileRequired"), "warn");
    return;
  }
  const form = new FormData();
  form.append("file", file);
  form.append("name", file.name);
  const wunderBase = getWunderBase();
  const response = await fetch(`${wunderBase}/admin/llm/virtual_logs`, {
    method: "POST",
    body: form,
  });
  if (!response.ok) {
    throw new Error(t("common.requestFailed", { status: response.status }));
  }
  const result = await response.json();
  state.llm.virtualLogs = normalizeVirtualReplayLogs(result.logs);
  state.llm.virtualLogsLoaded = true;
  const uploadedId = String(result.log?.id || "").trim();
  if (uploadedId && elements.llmVirtualReplaySelect) {
    elements.llmVirtualReplaySelect.value = uploadedId;
  }
  handleVirtualReplaySelection();
  if (elements.llmVirtualReplayUploadInput) {
    elements.llmVirtualReplayUploadInput.value = "";
  }
};

const setSelectedVirtualReplayEnabled = async () => {
  const selected = getSelectedVirtualReplayLog();
  if (!selected) {
    notify(t("llm.virtual.selectFirst"), "warn");
    return;
  }
  const wunderBase = getWunderBase();
  const response = await fetch(
    `${wunderBase}/admin/llm/virtual_logs/${encodeURIComponent(selected.id)}`,
    {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ enabled: !selected.enabled }),
    }
  );
  if (!response.ok) {
    throw new Error(t("common.requestFailed", { status: response.status }));
  }
  const result = await response.json();
  state.llm.virtualLogs = normalizeVirtualReplayLogs(result.logs);
  state.llm.virtualLogsLoaded = true;
  renderVirtualReplayOptions();
};

const deleteSelectedVirtualReplayLog = async () => {
  const selected = getSelectedVirtualReplayLog();
  if (!selected) {
    notify(t("llm.virtual.selectFirst"), "warn");
    return;
  }
  if (!window.confirm(t("llm.virtual.deleteConfirm", { name: selected.name || selected.id }))) {
    return;
  }
  const wunderBase = getWunderBase();
  const response = await fetch(
    `${wunderBase}/admin/llm/virtual_logs/${encodeURIComponent(selected.id)}`,
    { method: "DELETE" }
  );
  if (!response.ok) {
    throw new Error(t("common.requestFailed", { status: response.status }));
  }
  const result = await response.json();
  state.llm.virtualLogs = normalizeVirtualReplayLogs(result.logs);
  state.llm.virtualLogsLoaded = true;
  renderVirtualReplayOptions();
  handleVirtualReplaySelection();
};

const selectLlmConfig = (name) => {
  if (!name || name === state.llm.activeName) {
    return;
  }
  syncActiveConfigToState();
  state.llm.activeName = name;
  applyLlmConfigToForm(name, state.llm.configs[name]);
  renderLlmList();
  updateDetailHeader();
  scheduleTtsVoiceProbe();
};

// 构建模型上下文探测请求体。
const buildContextProbePayload = () => {
  const modelType = normalizeModelType(elements.llmModelType?.value || "llm");
  if (modelType !== "llm") {
    return null;
  }
  const provider = normalizeProviderId(elements.llmProvider.value || DEFAULT_PROVIDER_ID);
  if (isVirtualReplayProvider(provider)) {
    return null;
  }
  const baseUrl = elements.llmBaseUrl.value.trim() || resolveProviderBaseUrl(provider);
  const model = elements.llmModel.value.trim();
  const apiKey = elements.llmApiKey.value.trim();
  if (!baseUrl || !model) {
    return null;
  }
  return {
    provider,
    base_url: baseUrl,
    api_key: apiKey,
    model,
    timeout_s: 15,
  };
};

const buildTtsVoiceProbePayload = () => {
  const modelType = normalizeModelType(elements.llmModelType?.value || "llm");
  if (modelType !== "tts") {
    return null;
  }
  const provider = normalizeProviderId(elements.llmProvider.value || DEFAULT_PROVIDER_ID);
  if (isVirtualReplayProvider(provider)) {
    return null;
  }
  const baseUrl = elements.llmBaseUrl.value.trim() || resolveProviderBaseUrl(provider);
  const model = elements.llmModel.value.trim();
  const apiKey = elements.llmApiKey.value.trim();
  if (!baseUrl || !model) {
    return null;
  }
  return {
    provider,
    base_url: baseUrl,
    api_key: apiKey,
    model,
    timeout_s: 15,
  };
};

// 手动请求模型最大上下文长度，仅在用户点击探测按钮时触发。
const requestContextWindow = async () => {
  if (probeInFlight) {
    return;
  }
  const payload = buildContextProbePayload();
  if (!payload) {
    return;
  }
  const probeKey = `${payload.provider}|${payload.base_url}|${payload.model}|${payload.api_key ? 1 : 0}`;
  probeInFlight = true;
  try {
    const wunderBase = getWunderBase();
    const endpoint = `${wunderBase}/admin/llm/context_window`;
    const response = await fetch(endpoint, {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
      },
      body: JSON.stringify(payload),
    });
    if (!response.ok) {
      throw new Error(t("common.requestFailed", { status: response.status }));
    }
    const result = await response.json();
    const latestPayload = buildContextProbePayload();
    const latestKey = latestPayload
      ? `${latestPayload.provider}|${latestPayload.base_url}|${latestPayload.model}|${
          latestPayload.api_key ? 1 : 0
        }`
      : "";
    if (latestKey && latestKey !== probeKey) {
      return;
    }
    if (Number.isFinite(result.max_context) && result.max_context > 0) {
      elements.llmMaxContext.value = String(result.max_context);
      appendLog(t("llm.contextProbe.auto", { value: result.max_context }));
      notify(t("llm.contextProbe.auto", { value: result.max_context }), "info");
      return;
    }
    if (result.message) {
      appendLog(t("llm.contextProbe.result", { message: result.message }));
      notify(t("llm.contextProbe.result", { message: result.message }), "warn");
    }
  } catch (error) {
    appendLog(t("llm.contextProbe.failed", { message: error.message }));
    notify(t("llm.contextProbe.failed", { message: error.message }), "error");
  } finally {
    probeInFlight = false;
  }
};

const requestTtsVoices = async (force = false) => {
  if (ttsVoiceProbeInFlight) {
    pendingTtsVoiceProbe = true;
    return;
  }
  const payload = buildTtsVoiceProbePayload();
  if (!payload) {
    renderTtsVoiceOptions([]);
    lastTtsVoiceProbeKey = "";
    return;
  }
  const probeKey = `${payload.provider}|${payload.base_url}|${payload.model}|${payload.api_key ? 1 : 0}`;
  if (!force && probeKey === lastTtsVoiceProbeKey && lastTtsVoiceOptions.length) {
    return;
  }
  ttsVoiceProbeInFlight = true;
  try {
    const wunderBase = getWunderBase();
    const endpoint = `${wunderBase}/admin/llm/tts_voices`;
    const response = await fetch(endpoint, {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
      },
      body: JSON.stringify(payload),
    });
    if (!response.ok) {
      throw new Error(t("common.requestFailed", { status: response.status }));
    }
    const result = await response.json();
    const latestPayload = buildTtsVoiceProbePayload();
    const latestKey = latestPayload
      ? `${latestPayload.provider}|${latestPayload.base_url}|${latestPayload.model}|${
          latestPayload.api_key ? 1 : 0
        }`
      : "";
    if (latestKey && latestKey !== probeKey) {
      return;
    }
    const voices = Array.isArray(result.voices)
      ? result.voices.map((item) => String(item || "").trim()).filter(Boolean)
      : [];
    renderTtsVoiceOptions(voices);
    lastTtsVoiceProbeKey = probeKey;
  } catch (error) {
    renderTtsVoiceOptions([]);
    lastTtsVoiceProbeKey = "";
  } finally {
    ttsVoiceProbeInFlight = false;
    if (pendingTtsVoiceProbe) {
      pendingTtsVoiceProbe = false;
      setTimeout(() => {
        requestTtsVoices(true);
      }, 0);
    }
  }
};

const scheduleTtsVoiceProbe = () => {
  if (ttsVoiceProbeTimer) {
    clearTimeout(ttsVoiceProbeTimer);
  }
  ttsVoiceProbeTimer = setTimeout(() => {
    requestTtsVoices(false);
  }, 400);
};

const renderDebugModelOptions = () => {
  if (!elements.debugModelName) {
    return;
  }
  const select = elements.debugModelName;
  const currentValue = select.value;
  select.textContent = "";
  const defaultOption = document.createElement("option");
  const defaultLabel = state.llm.defaultName
    ? t("llm.defaultWithName", { name: state.llm.defaultName })
    : t("llm.default");
  defaultOption.value = "";
  defaultOption.textContent = defaultLabel;
  select.appendChild(defaultOption);
  state.llm.order.forEach((name) => {
    const config = state.llm.configs[name] || {};
    if (normalizeModelType(config.model_type) !== "llm") {
      return;
    }
    const option = document.createElement("option");
    option.value = name;
    option.textContent = name;
    select.appendChild(option);
  });
  if (currentValue && select.querySelector(`option[value="${currentValue}"]`)) {
    select.value = currentValue;
  }
};

const applyLlmSet = (raw, options = {}) => {
  const normalized = normalizeLlmSet(raw || {});
  if (!normalized.order.length) {
    // 首次无模型配置时，模拟点击新增的状态，避免表单无法保存。
    const baseName = t("llm.newName");
    let name = baseName;
    let index = 1;
    while (normalized.models[name]) {
      name = `${baseName}${index}`;
      index += 1;
    }
    normalized.models[name] = buildNewLlmConfig();
    normalized.order = [name];
    normalized.defaultName = name;
  }
  state.llm.configs = normalized.models;
  state.llm.order = normalized.order;
  state.llm.defaultName = normalized.defaultName;
  state.llm.defaultEmbeddingName = normalized.defaultEmbeddingName;
  state.llm.defaultAsrName = normalized.defaultAsrName;
  state.llm.defaultTtsName = normalized.defaultTtsName;
  state.llm.defaultImageName = normalized.defaultImageName;
  state.llm.defaultVideoName = normalized.defaultVideoName;
  state.llm.defaultDecisionName = normalized.defaultDecisionName;
  state.llm.virtualLogs = normalizeVirtualReplayLogs(raw?.virtual_replay?.enabled_logs);
  state.llm.virtualLogsLoaded = true;
  state.llm.loaded = true;
  state.llm.nameEdits = {};
  const desiredActive = state.llm.activeName;
  state.llm.activeName =
    (desiredActive && normalized.models[desiredActive] && desiredActive) ||
    normalized.defaultName ||
    normalized.order[0] ||
    "";
  renderLlmList();
  updateDetailHeader();
  if (state.llm.activeName && state.llm.configs[state.llm.activeName]) {
    applyLlmConfigToForm(state.llm.activeName, state.llm.configs[state.llm.activeName]);
  } else {
    clearLlmForm();
  }
  if (options.syncDebug) {
    renderDebugModelOptions();
  }
  if (typeof window !== "undefined") {
    window.dispatchEvent(
      new CustomEvent("wunder:llm-updated", {
        detail: {
          defaultName: state.llm.defaultName,
          order: [...state.llm.order],
        },
      })
    );
  }
};

// 获取当前 LLM 配置。
export const loadLlmConfig = async (options = {}) => {
  if (state.llm.loaded && options.force !== true) {
    renderLlmList();
    updateDetailHeader();
    renderDebugModelOptions();
    if (state.llm.activeName && state.llm.configs[state.llm.activeName]) {
      applyLlmConfigToForm(state.llm.activeName, state.llm.configs[state.llm.activeName]);
    }
    return;
  }
  const wunderBase = getWunderBase();
  const endpoint = `${wunderBase}/admin/llm`;
  const response = await fetch(endpoint);
  if (!response.ok) {
    throw new Error(t("common.requestFailed", { status: response.status }));
  }
  const result = await response.json();
  applyLlmSet(result.llm || {}, { syncDebug: true });
};

export const ensureLlmConfigLoaded = async () => {
  if (state.llm.loaded) {
    renderDebugModelOptions();
    return;
  }
  await loadLlmConfig();
};

const commitActiveConfigEdits = () => {
  const activeName = state.llm.activeName;
  if (!activeName) {
    throw new Error(t("llm.error.selectFirst"));
  }
  const desiredName = String(elements.llmConfigName?.value || "").trim();
  if (!desiredName) {
    throw new Error(t("llm.error.nameRequired"));
  }
  if (desiredName !== activeName && state.llm.configs[desiredName]) {
    throw new Error(t("llm.error.nameExists"));
  }
  syncActiveConfigToState();
  const currentConfig = state.llm.configs[activeName] || normalizeLlmConfig({});
  if (desiredName !== activeName) {
    delete state.llm.configs[activeName];
    state.llm.configs[desiredName] = currentConfig;
    state.llm.order = state.llm.order.map((item) =>
      item === activeName ? desiredName : item
    );
    if (state.llm.defaultName === activeName) {
      state.llm.defaultName = desiredName;
    }
    if (state.llm.defaultEmbeddingName === activeName) {
      state.llm.defaultEmbeddingName = desiredName;
    }
    if (state.llm.defaultAsrName === activeName) {
      state.llm.defaultAsrName = desiredName;
    }
    if (state.llm.defaultTtsName === activeName) {
      state.llm.defaultTtsName = desiredName;
    }
    if (state.llm.defaultImageName === activeName) {
      state.llm.defaultImageName = desiredName;
    }
    if (state.llm.defaultVideoName === activeName) {
      state.llm.defaultVideoName = desiredName;
    }
    if (state.llm.defaultDecisionName === activeName) {
      state.llm.defaultDecisionName = desiredName;
    }
    delete state.llm.nameEdits[activeName];
  } else {
    state.llm.configs[activeName] = currentConfig;
    delete state.llm.nameEdits[activeName];
  }
  if (!state.llm.defaultName) {
    state.llm.defaultName = desiredName;
  }
  state.llm.defaultName = resolveDefaultLlmName(
    state.llm.defaultName,
    state.llm.configs,
    state.llm.order
  );
  state.llm.defaultEmbeddingName = resolveDefaultModelNameByType(
    state.llm.defaultEmbeddingName,
    "embedding",
    state.llm.configs,
    state.llm.order
  );
  state.llm.defaultAsrName = resolveDefaultModelNameByType(
    state.llm.defaultAsrName,
    "asr",
    state.llm.configs,
    state.llm.order
  );
  state.llm.defaultTtsName = resolveDefaultModelNameByType(
    state.llm.defaultTtsName,
    "tts",
    state.llm.configs,
    state.llm.order
  );
  state.llm.defaultImageName = resolveDefaultModelNameByType(
    state.llm.defaultImageName,
    "image",
    state.llm.configs,
    state.llm.order
  );
  state.llm.defaultVideoName = resolveDefaultModelNameByType(
    state.llm.defaultVideoName,
    "video",
    state.llm.configs,
    state.llm.order
  );
  state.llm.defaultDecisionName = resolveDefaultModelNameByType(
    state.llm.defaultDecisionName,
    "decision",
    state.llm.configs,
    state.llm.order
  );
  state.llm.activeName = desiredName;
};

// 子智能体是全局单一席位：保存前只保留一个 enabled，优先当前选中的模型。
const enforceSingleSubagentSeat = (models, preferredName) => {
  const enabledNames = Object.keys(models).filter(
    (name) => models[name]?.subagent?.enabled === true
  );
  if (enabledNames.length <= 1) {
    return;
  }
  const keeper = enabledNames.includes(preferredName) ? preferredName : enabledNames[0];
  enabledNames
    .filter((name) => name !== keeper)
    .forEach((name) => {
      models[name].subagent = { ...models[name].subagent, enabled: false };
      if (state.llm.configs[name]?.subagent) {
        state.llm.configs[name].subagent = {
          ...state.llm.configs[name].subagent,
          enabled: false,
        };
      }
    });
};

const buildLlmPayload = () => {
  const models = {};
  state.llm.order.forEach((name) => {
    if (state.llm.configs[name]) {
      models[name] = buildLlmConfigForPayload(state.llm.configs[name]);
    }
  });
  enforceSingleSubagentSeat(models, state.llm.activeName);
  const defaultName = resolveDefaultLlmName(
    state.llm.defaultName,
    state.llm.configs,
    state.llm.order
  );
  state.llm.defaultName = defaultName;
  const defaultEmbeddingName = resolveDefaultModelNameByType(
    state.llm.defaultEmbeddingName,
    "embedding",
    state.llm.configs,
    state.llm.order
  );
  const defaultAsrName = resolveDefaultModelNameByType(
    state.llm.defaultAsrName,
    "asr",
    state.llm.configs,
    state.llm.order
  );
  const defaultTtsName = resolveDefaultModelNameByType(
    state.llm.defaultTtsName,
    "tts",
    state.llm.configs,
    state.llm.order
  );
  const defaultImageName = resolveDefaultModelNameByType(
    state.llm.defaultImageName,
    "image",
    state.llm.configs,
    state.llm.order
  );
  const defaultVideoName = resolveDefaultModelNameByType(
    state.llm.defaultVideoName,
    "video",
    state.llm.configs,
    state.llm.order
  );
  const defaultDecisionName = resolveDefaultModelNameByType(
    state.llm.defaultDecisionName,
    "decision",
    state.llm.configs,
    state.llm.order
  );
  state.llm.defaultEmbeddingName = defaultEmbeddingName;
  state.llm.defaultAsrName = defaultAsrName;
  state.llm.defaultTtsName = defaultTtsName;
  state.llm.defaultImageName = defaultImageName;
  state.llm.defaultVideoName = defaultVideoName;
  state.llm.defaultDecisionName = defaultDecisionName;
  return {
    default: defaultName,
    default_embedding: defaultEmbeddingName || undefined,
    default_asr: defaultAsrName || undefined,
    default_tts: defaultTtsName || undefined,
    default_image: defaultImageName || undefined,
    default_video: defaultVideoName || undefined,
    default_decision: defaultDecisionName || undefined,
    virtual_replay: {
      enabled_logs: state.llm.virtualLogs,
    },
    models,
  };
};

// 保存 LLM 配置。
export const saveLlmConfig = async () => {
  commitActiveConfigEdits();
  const wunderBase = getWunderBase();
  const endpoint = `${wunderBase}/admin/llm`;
  const payload = buildLlmPayload();
  const response = await fetch(endpoint, {
    method: "POST",
    headers: {
      "Content-Type": "application/json",
    },
    body: JSON.stringify({ llm: payload }),
  });
  if (!response.ok) {
    throw new Error(t("common.requestFailed", { status: response.status }));
  }
  const result = await response.json();
  applyLlmSet(result.llm || {}, { syncDebug: true });
};

const handleAddConfig = () => {
  syncActiveConfigToState();
  const baseName = t("llm.newName");
  let name = baseName;
  let index = 1;
  while (state.llm.configs[name]) {
    name = `${baseName}${index}`;
    index += 1;
  }
  state.llm.configs[name] = buildNewLlmConfig();
  state.llm.order.push(name);
  if (!state.llm.defaultName) {
    state.llm.defaultName = name;
  }
  state.llm.activeName = name;
  renderLlmList();
  applyLlmConfigToForm(name, state.llm.configs[name]);
  updateDetailHeader();
  appendLog(t("llm.added", { name }));
};

const handleDeleteConfig = async () => {
  const activeName = state.llm.activeName;
  if (!activeName) {
    return;
  }
  if (state.llm.order.length <= 1) {
    notify(t("llm.error.keepOne"), "warn");
    return;
  }
  const confirmed = window.confirm(t("llm.deleteConfirm", { name: activeName }));
  if (!confirmed) {
    return;
  }
  delete state.llm.configs[activeName];
  delete state.llm.nameEdits[activeName];
  state.llm.order = state.llm.order.filter((name) => name !== activeName);
  if (state.llm.defaultName === activeName) {
    state.llm.defaultName = resolveDefaultLlmName("", state.llm.configs, state.llm.order);
  }
  if (state.llm.defaultEmbeddingName === activeName) {
    state.llm.defaultEmbeddingName = resolveDefaultModelNameByType(
      "",
      "embedding",
      state.llm.configs,
      state.llm.order
    );
  }
  if (state.llm.defaultAsrName === activeName) {
    state.llm.defaultAsrName = resolveDefaultModelNameByType(
      "",
      "asr",
      state.llm.configs,
      state.llm.order
    );
  }
  if (state.llm.defaultTtsName === activeName) {
    state.llm.defaultTtsName = resolveDefaultModelNameByType(
      "",
      "tts",
      state.llm.configs,
      state.llm.order
    );
  }
  if (state.llm.defaultImageName === activeName) {
    state.llm.defaultImageName = resolveDefaultModelNameByType(
      "",
      "image",
      state.llm.configs,
      state.llm.order
    );
  }
  if (state.llm.defaultVideoName === activeName) {
    state.llm.defaultVideoName = resolveDefaultModelNameByType(
      "",
      "video",
      state.llm.configs,
      state.llm.order
    );
  }
  if (state.llm.defaultDecisionName === activeName) {
    state.llm.defaultDecisionName = resolveDefaultModelNameByType(
      "",
      "decision",
      state.llm.configs,
      state.llm.order
    );
  }
  state.llm.activeName = state.llm.defaultName || state.llm.order[0] || "";
  renderLlmList();
  if (state.llm.activeName && state.llm.configs[state.llm.activeName]) {
    applyLlmConfigToForm(state.llm.activeName, state.llm.configs[state.llm.activeName]);
  } else {
    clearLlmForm();
  }
  updateDetailHeader();
  try {
    const wunderBase = getWunderBase();
    const response = await fetch(`${wunderBase}/admin/llm`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ llm: buildLlmPayload() }),
    });
    if (!response.ok) {
      throw new Error(t("common.requestFailed", { status: response.status }));
    }
    const result = await response.json();
    applyLlmSet(result.llm || {}, { syncDebug: true });
    appendLog(t("llm.removed", { name: activeName }));
    notify(t("llm.removed", { name: activeName }), "success");
  } catch (error) {
    await loadLlmConfig({ force: true });
    notify(t("llm.saveFailed", { message: error.message }), "error");
  }
};

const handleSetDefault = () => {
  const activeName = state.llm.activeName;
  if (!activeName) {
    return;
  }
  const activeConfig = state.llm.configs[activeName];
  const modelType = normalizeModelType(activeConfig?.model_type);
  if (modelType === "embedding") {
    state.llm.defaultEmbeddingName = activeName;
  } else if (modelType === "asr") {
    state.llm.defaultAsrName = activeName;
  } else if (modelType === "tts") {
    state.llm.defaultTtsName = activeName;
  } else if (modelType === "image") {
    state.llm.defaultImageName = activeName;
  } else if (modelType === "video") {
    state.llm.defaultVideoName = activeName;
  } else if (modelType === "decision") {
    state.llm.defaultDecisionName = activeName;
  } else {
    state.llm.defaultName = activeName;
  }
  renderLlmList();
  updateDetailHeader();
  appendLog(t("llm.setDefault", { name: activeName }));
  notify(t("llm.setDefault", { name: activeName }), "info");
};

const handleEnableToggle = () => {
  const activeName = state.llm.activeName;
  if (!activeName || !state.llm.configs[activeName]) {
    return;
  }
  state.llm.configs[activeName].enable = elements.llmEnableToggle?.checked === true;
  renderLlmList();
  updateDetailHeader();
};

// 子智能体全局单一席位：勾选当前模型时立即清掉其它模型的标记。
const handleSubagentEnableToggle = () => {
  const activeName = state.llm.activeName;
  if (!activeName || !state.llm.configs[activeName]) {
    return;
  }
  const enabled = elements.llmSubagentEnabled?.checked === true;
  if (enabled) {
    Object.entries(state.llm.configs).forEach(([name, config]) => {
      if (name !== activeName && config?.subagent?.enabled === true) {
        config.subagent = { ...config.subagent, enabled: false };
      }
    });
  }
  const current = state.llm.configs[activeName];
  state.llm.configs[activeName] = {
    ...current,
    subagent: { ...current.subagent, enabled },
  };
  renderLlmList();
};

const handleNameEdit = () => {
  const activeName = state.llm.activeName;
  if (!activeName) {
    return;
  }
  const value = String(elements.llmConfigName?.value || "").trim();
  if (!value) {
    delete state.llm.nameEdits[activeName];
  } else {
    state.llm.nameEdits[activeName] = value;
  }
  renderLlmList();
  updateDetailHeader();
};

const handleModelTypeChange = () => {
  const activeName = state.llm.activeName;
  const modelType = normalizeModelType(elements.llmModelType?.value || "llm");
  if (!activeName) {
    updateLlmTypeVisibility(modelType);
    return;
  }
  syncActiveConfigToState();
  const desiredProvider = getDefaultProviderIdForType(modelType);
  const currentProvider = normalizeProviderId(elements.llmProvider?.value || "");
  const availableProviders = new Set(
    getProviderPresetsForType(modelType).map((item) => normalizeProviderId(item.id)),
  );
  if (!availableProviders.has(currentProvider)) {
    renderProviderOptions(desiredProvider);
    if (elements.llmProvider) {
      elements.llmProvider.value = desiredProvider;
    }
    syncToolCallModeForProvider(desiredProvider, currentProvider);
    applyProviderDefaults(desiredProvider, {
      previousProvider: currentProvider,
      forceBaseUrl: false,
    });
    lastProviderSelection = desiredProvider;
  }
  if (modelType !== "llm" && state.llm.defaultName === activeName) {
    state.llm.defaultName = resolveDefaultLlmName("", state.llm.configs, state.llm.order);
  }
  if (modelType !== "embedding" && state.llm.defaultEmbeddingName === activeName) {
    state.llm.defaultEmbeddingName = resolveDefaultModelNameByType(
      "",
      "embedding",
      state.llm.configs,
      state.llm.order
    );
  }
  if (modelType !== "asr" && state.llm.defaultAsrName === activeName) {
    state.llm.defaultAsrName = resolveDefaultModelNameByType(
      "",
      "asr",
      state.llm.configs,
      state.llm.order
    );
  }
  if (modelType !== "tts" && state.llm.defaultTtsName === activeName) {
    state.llm.defaultTtsName = resolveDefaultModelNameByType(
      "",
      "tts",
      state.llm.configs,
      state.llm.order
    );
  }
  if (modelType !== "image" && state.llm.defaultImageName === activeName) {
    state.llm.defaultImageName = resolveDefaultModelNameByType(
      "",
      "image",
      state.llm.configs,
      state.llm.order
    );
  }
  if (modelType !== "video" && state.llm.defaultVideoName === activeName) {
    state.llm.defaultVideoName = resolveDefaultModelNameByType(
      "",
      "video",
      state.llm.configs,
      state.llm.order
    );
  }
  if (modelType !== "decision" && state.llm.defaultDecisionName === activeName) {
    state.llm.defaultDecisionName = resolveDefaultModelNameByType(
      "",
      "decision",
      state.llm.configs,
      state.llm.order
    );
  }
  applyLlmConfigToForm(activeName, state.llm.configs[activeName]);
  renderLlmList();
  updateDetailHeader();
  renderDebugModelOptions();
};

// 初始化模型配置面板交互。
export const initLlmPanel = () => {
  renderSimulationConfig("fast");
  renderProviderOptions(DEFAULT_PROVIDER_ID);
  updateBaseUrlPlaceholder(DEFAULT_PROVIDER_ID);
  ensureTtsVoiceDatalist();
  lastProviderSelection = normalizeProviderId(elements.llmProvider.value || DEFAULT_PROVIDER_ID);
  elements.saveLlmBtn.addEventListener("click", async () => {
    try {
      await saveLlmConfig();
      appendLog(t("llm.saved"));
      notify(t("llm.saved"), "success");
    } catch (error) {
      appendLog(t("llm.saveFailed", { message: error.message }));
      notify(t("llm.saveFailed", { message: error.message }), "error");
    }
  });

  elements.llmAddBtn?.addEventListener("click", handleAddConfig);
  elements.llmDeleteBtn?.addEventListener("click", handleDeleteConfig);
  elements.llmSetDefaultBtn?.addEventListener("click", handleSetDefault);
  elements.llmEnableToggle?.addEventListener("change", handleEnableToggle);
  elements.llmSubagentEnabled?.addEventListener("change", handleSubagentEnableToggle);
  elements.llmConfigName?.addEventListener("input", handleNameEdit);
  elements.llmModelType?.addEventListener("change", () => {
    handleModelTypeChange();
    scheduleTtsVoiceProbe();
  });
  elements.llmProviderButton?.addEventListener("click", () => {
    const menu = elements.llmProviderMenu;
    if (!menu) return;
    menu.hidden = !menu.hidden;
    elements.llmProviderButton.setAttribute("aria-expanded", String(!menu.hidden));
  });
  document.addEventListener("click", (event) => {
    if (!event.target.closest?.(".provider-picker")) {
      if (elements.llmProviderMenu) elements.llmProviderMenu.hidden = true;
      elements.llmProviderButton?.setAttribute("aria-expanded", "false");
    }
  });
  elements.llmApiMode?.addEventListener("change", syncToolCallModeForApiMode);
  elements.llmModel?.addEventListener("focus", () => { showModelCandidateMenu(); requestModelCandidates(); });
  elements.llmModel?.addEventListener("click", () => { showModelCandidateMenu(); requestModelCandidates(); });
  elements.llmModel?.addEventListener("change", handleModelCandidateInput);
  elements.llmModel?.addEventListener("input", handleModelCandidateInput);
  elements.llmModel?.addEventListener("blur", () => {
    window.setTimeout(() => {
      if (elements.llmModelCandidateMenu) elements.llmModelCandidateMenu.hidden = true;
    }, 120);
  });
  elements.llmProbeContextBtn?.addEventListener("click", () => {
    // 手动触发最大上下文探测，缺少必要字段时给出提示
    if (!buildContextProbePayload()) {
      notify(t("llm.error.probeMissing"), "warn");
      return;
    }
    requestContextWindow();
  });
  elements.llmVirtualReplaySelect?.addEventListener("change", handleVirtualReplaySelection);
  elements.llmVirtualReplayRefreshBtn?.addEventListener("click", async () => {
    try {
      await loadVirtualReplayLogs({ force: true });
    } catch (error) {
      notify(t("llm.virtual.loadFailed", { message: error.message }), "error");
    }
  });
  elements.llmVirtualReplayUploadBtn?.addEventListener("click", async () => {
    try {
      await uploadVirtualReplayLog();
      notify(t("llm.virtual.uploaded"), "success");
    } catch (error) {
      notify(t("llm.virtual.uploadFailed", { message: error.message }), "error");
    }
  });
  elements.llmVirtualReplayToggleBtn?.addEventListener("click", async () => {
    try {
      await setSelectedVirtualReplayEnabled();
    } catch (error) {
      notify(t("llm.virtual.updateFailed", { message: error.message }), "error");
    }
  });
  elements.llmVirtualReplayDeleteBtn?.addEventListener("click", async () => {
    try {
      await deleteSelectedVirtualReplayLog();
    } catch (error) {
      notify(t("llm.virtual.deleteFailed", { message: error.message }), "error");
    }
  });

  elements.llmBaseUrl.addEventListener("input", scheduleTtsVoiceProbe);
  elements.llmModel.addEventListener("input", scheduleTtsVoiceProbe);
  elements.llmApiKey.addEventListener("input", scheduleTtsVoiceProbe);
  elements.llmProvider.addEventListener("change", () => {
    const nextProvider = normalizeProviderId(elements.llmProvider.value);
    const previousProvider = lastProviderSelection;
    rememberProviderBaseUrl(previousProvider);
    elements.llmProvider.value = nextProvider;
    renderProviderPicker();
    syncToolCallModeForProvider(nextProvider, previousProvider);
    applyProviderDefaults(nextProvider, {
      previousProvider,
      providerSwitch: true,
    });
    lastProviderSelection = nextProvider;
    updateVirtualReplayVisibility();
    modelCandidateCacheKey = "";
    renderModelCandidates([]);
    scheduleTtsVoiceProbe();
  });
  elements.llmBaseUrl.addEventListener("input", () => {
    rememberProviderBaseUrl(elements.llmProvider?.value);
    modelCandidateCacheKey = "";
    renderModelCandidates([]);
  });
  elements.llmApiKey.addEventListener("input", () => {
    modelCandidateCacheKey = "";
  });
  elements.llmBaseUrl.addEventListener("blur", () => requestTtsVoices(true));
  elements.llmModel.addEventListener("blur", () => requestTtsVoices(true));
  elements.llmApiKey.addEventListener("blur", () => requestTtsVoices(true));
  scheduleTtsVoiceProbe();
};




