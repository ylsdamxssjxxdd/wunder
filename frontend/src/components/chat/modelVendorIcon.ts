/**
 * 模型列表行首的供应商图标（`/assets/provider-icons/*.svg`，与模型配置共用一套）。
 *
 * 图标用 CSS mask 上色：形状来自供应商，颜色取同一份品牌色表（与桌面版
 * `ProviderBadge`、管理端 `.provider-badge-*` 保持一致），所以列表里的图标
 * 和「设置 → 模型」里的供应商徽标一样是彩色的。虚拟模型是双面具，云端模型
 * 是云，通用接入推断不出真实厂商时退回「通用接入」图标。
 */
const ICON_FILES: Record<string, string> = {
  openai: 'openai.svg',
  openai_compatible: 'compatible.svg',
  anthropic: 'anthropic.svg',
  google: 'google.svg',
  google_vertex: 'google-vertex.svg',
  deepseek: 'deepseek.svg',
  qwen: 'qwen.svg',
  moonshot: 'moonshotai.svg',
  groq: 'groq.svg',
  mistral: 'mistral.svg',
  together: 'togetherai.svg',
  zai: 'zai.svg',
  minimax: 'minimax.svg',
  xai: 'xai.svg',
  cerebras: 'cerebras.svg',
  deepinfra: 'deepinfra.svg',
  fireworks: 'fireworks-ai.svg',
  nvidia: 'nvidia.svg',
  perplexity: 'perplexity.svg',
  ollama: 'ollama.svg',
  lmstudio: 'lmstudio.svg',
  openrouter: 'openrouter.svg',
  siliconflow: 'siliconflow.svg',
  virtual: 'virtual.svg',
  cloud: 'wunder-cloud.svg'
};

/** 品牌色与桌面版 `ProviderBadge.provider-color` 一一对应。 */
const VENDOR_COLORS: Record<string, string> = {
  openai: '#2f7d62',
  openai_compatible: '#64748b',
  anthropic: '#b56b4a',
  google: '#4285f4',
  google_vertex: '#4285f4',
  deepseek: '#3568d4',
  qwen: '#6d4aff',
  moonshot: '#28324a',
  groq: '#e06b2f',
  mistral: '#e2a72e',
  together: '#171717',
  zai: '#3155b5',
  minimax: '#c94c48',
  xai: '#111827',
  cerebras: '#5265d8',
  deepinfra: '#4b5563',
  fireworks: '#d34c68',
  nvidia: '#6aa52d',
  perplexity: '#208b83',
  ollama: '#4b5563',
  lmstudio: '#8b5cf6',
  openrouter: '#64748b',
  siliconflow: '#64748b',
  virtual: '#6f5bd6',
  cloud: '#4a90d9'
};

/** 旧数据只带 provider：把常见别名收敛到上表的主干。 */
const VENDOR_ALIASES: Record<string, string> = {
  openai_native: 'openai',
  openai_compat: 'openai_compatible',
  claude: 'anthropic',
  anthropic_api: 'anthropic',
  gemini: 'google',
  vertex: 'google_vertex',
  googlevertex: 'google_vertex',
  silicon_flow: 'siliconflow',
  kimi: 'moonshot',
  dashscope: 'qwen',
  zhipu: 'zai',
  glm: 'zai',
  grok: 'xai',
  fireworks_ai: 'fireworks',
  nvidia_nim: 'nvidia',
  lm_studio: 'lmstudio',
  virtual_replay: 'virtual',
  virtual_llm: 'virtual',
  virtual_model: 'virtual',
  replay: 'virtual',
  jsonl_replay: 'virtual',
  mock_replay: 'virtual',
  wunder_cloud: 'cloud',
  wundercloud: 'cloud'
};

const FALLBACK_KEY = 'openai_compatible';
const FALLBACK_COLOR = '#64748b';

const vendorKey = (vendor: string): string => {
  const raw = String(vendor || '')
    .trim()
    .toLowerCase()
    .replace(/[-\s]+/g, '_');
  return VENDOR_ALIASES[raw] ?? raw;
};

/** 供应商标识 → 图标地址；未知厂商回退到「通用接入」。 */
export const modelVendorIconUrl = (vendor: string): string => {
  const key = vendorKey(vendor);
  return `/assets/provider-icons/${ICON_FILES[key] ?? ICON_FILES[FALLBACK_KEY]}`;
};

/** 供应商标识 → 品牌色；未知厂商回退到中性灰。 */
export const modelVendorColor = (vendor: string): string =>
  VENDOR_COLORS[vendorKey(vendor)] ?? FALLBACK_COLOR;
