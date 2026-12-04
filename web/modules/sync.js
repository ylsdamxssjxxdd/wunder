// 同步接口（系统 MCP）：管理员开启后，外部智能体通过专用令牌维护 wunder。
import { elements } from "./elements.js?v=20261113-01";
import { getWunderBase } from "./api.js";
import { notify } from "./notify.js";
import { t } from "./i18n.js?v=20261113-01";

const syncElements = () => ({
  panel: elements.syncPanel,
  refreshBtn: elements.syncRefreshBtn,
  toggleBtn: elements.syncToggleBtn,
  toggleLabel: elements.syncToggleLabel,
  copyClientBtn: elements.syncCopyClientBtn,
  clientConfig: elements.syncClientConfig,
  tools: elements.syncTools,
  logRefreshBtn: elements.syncLogRefreshBtn,
  logs: elements.syncLogs,
});

let currentClientConfig = null;
let currentEnabled = false;
let currentSupported = false;

const requestFailed = async (response) => {
  let detail = "";
  try {
    const body = await response.json();
    detail = body?.error || body?.message || "";
  } catch {
    detail = "";
  }
  return new Error(`HTTP ${response.status}${detail ? ` ${detail}` : ""}`);
};

/// 非安全上下文（http + 非 localhost）没有 navigator.clipboard，退回临时 textarea。
const legacyCopy = (text) => {
  const area = document.createElement("textarea");
  area.value = text;
  area.setAttribute("readonly", "");
  area.style.position = "fixed";
  area.style.top = "-1000px";
  area.style.opacity = "0";
  document.body.appendChild(area);
  area.select();
  area.setSelectionRange(0, text.length);
  let copied = false;
  try {
    copied = document.execCommand("copy");
  } catch {
    copied = false;
  }
  document.body.removeChild(area);
  return copied;
};

const copyText = async (text) => {
  if (!text) {
    notify(t("sync.toast.copyFailed"), "error");
    return;
  }
  if (window.isSecureContext && navigator.clipboard?.writeText) {
    try {
      await navigator.clipboard.writeText(text);
      notify(t("sync.toast.copySuccess"), "success");
      return;
    } catch {
      // 浏览器拒绝剪贴板权限时继续走旧方案
    }
  }
  if (legacyCopy(text)) {
    notify(t("sync.toast.copySuccess"), "success");
    return;
  }
  notify(t("sync.toast.copyFailed"), "error");
};

const renderTools = (tools) => {
  const refs = syncElements();
  if (!refs.tools) {
    return;
  }
  refs.tools.textContent = "";
  if (!Array.isArray(tools) || tools.length === 0) {
    const empty = document.createElement("span");
    empty.className = "sync-tools-empty";
    empty.textContent = t("sync.empty.tools");
    refs.tools.appendChild(empty);
    return;
  }
  for (const tool of tools) {
    const item = document.createElement("div");
    item.className = "sync-tool-item";

    const name = document.createElement("code");
    name.className = "sync-tool-name";
    name.textContent = tool?.name || "";

    const desc = document.createElement("span");
    desc.className = "sync-tool-desc";
    desc.textContent = tool?.description || "";

    item.append(name, desc);
    refs.tools.appendChild(item);
  }
};

const renderStatus = (payload) => {
  const refs = syncElements();
  const supported = Boolean(payload?.supported);
  const enabled = Boolean(payload?.enabled);
  currentSupported = supported;
  currentEnabled = enabled;
  if (refs.toggleBtn) {
    refs.toggleBtn.disabled = !supported;
    refs.toggleBtn.className = enabled ? "secondary btn-with-icon" : "btn-with-icon";
  }
  if (refs.toggleLabel) {
    refs.toggleLabel.textContent = !supported
      ? t("sync.action.unsupported")
      : enabled
        ? t("sync.action.disable")
        : t("sync.action.enable");
  }
};

const render = (payload) => {
  const refs = syncElements();
  renderStatus(payload);
  currentClientConfig = payload?.client_config || null;
  if (refs.clientConfig) {
    refs.clientConfig.textContent = currentClientConfig
      ? JSON.stringify(currentClientConfig, null, 2)
      : t("sync.empty.client");
  }
  if (refs.copyClientBtn) {
    refs.copyClientBtn.disabled = !currentClientConfig;
  }
  renderTools(payload?.tools);
};

const formatTime = (seconds) => {
  if (!Number.isFinite(seconds) || seconds <= 0) {
    return "--:--:--";
  }
  return new Date(seconds * 1000).toLocaleTimeString([], { hour12: false });
};

const renderLogs = (items) => {
  const refs = syncElements();
  if (!refs.logs) {
    return;
  }
  refs.logs.textContent = "";
  if (!Array.isArray(items) || items.length === 0) {
    const empty = document.createElement("div");
    empty.className = "sync-logs-empty";
    empty.textContent = t("sync.log.empty");
    refs.logs.appendChild(empty);
    return;
  }
  for (const entry of items) {
    const row = document.createElement("div");
    row.className = "sync-log-row";
    row.dataset.level = entry?.ok ? "ok" : "error";

    const time = document.createElement("span");
    time.className = "sync-log-time";
    time.textContent = formatTime(entry?.at);

    const source = document.createElement("span");
    source.className = "sync-log-source";
    source.textContent = entry?.source || "-";

    const detail = document.createElement("span");
    detail.className = "sync-log-detail";
    detail.textContent = entry?.detail || "";
    detail.title = entry?.detail || "";

    const duration = document.createElement("span");
    duration.className = "sync-log-duration";
    duration.textContent = `${entry?.duration_ms ?? 0}ms`;

    row.append(time, source, detail, duration);
    refs.logs.appendChild(row);
  }
};

const loadSync = async () => {
  const refs = syncElements();
  if (!refs.panel) {
    return;
  }
  const response = await fetch(`${getWunderBase()}/admin/sync`);
  if (!response.ok) {
    throw await requestFailed(response);
  }
  render(await response.json());
};

const loadLogs = async () => {
  const refs = syncElements();
  if (!refs.logs) {
    return;
  }
  const response = await fetch(`${getWunderBase()}/admin/sync/logs?limit=50`);
  if (!response.ok) {
    throw await requestFailed(response);
  }
  const payload = await response.json();
  renderLogs(payload?.items);
};

const refreshAll = async () => {
  await loadSync();
  await loadLogs();
};

const setEnabled = async (enabled) => {
  const response = await fetch(`${getWunderBase()}/admin/sync`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ enabled }),
  });
  if (!response.ok) {
    throw await requestFailed(response);
  }
  render(await response.json());
  await loadLogs();
};

export const initSyncPanel = () => {
  const refs = syncElements();
  if (!refs.panel) {
    return;
  }
  refs.refreshBtn?.addEventListener("click", () => {
    refreshAll().catch((error) =>
      notify(t("sync.toast.loadFailed", { message: error.message }), "error")
    );
  });
  refs.toggleBtn?.addEventListener("click", () => {
    const next = !currentEnabled;
    setEnabled(next)
      .then(() => notify(t(next ? "sync.toast.enabled" : "sync.toast.disabled"), "success"))
      .catch((error) =>
        notify(t("sync.toast.saveFailed", { message: error.message }), "error")
      );
  });
  refs.logRefreshBtn?.addEventListener("click", () => {
    loadLogs().catch((error) =>
      notify(t("sync.toast.loadFailed", { message: error.message }), "error")
    );
  });
  refs.copyClientBtn?.addEventListener("click", () => {
    if (!currentClientConfig) {
      notify(t("sync.empty.client"), "error");
      return;
    }
    copyText(JSON.stringify(currentClientConfig, null, 2));
  });
};

export const loadSyncPanel = async () => {
  try {
    await refreshAll();
  } catch (error) {
    notify(t("sync.toast.loadFailed", { message: error.message }), "error");
  }
};
