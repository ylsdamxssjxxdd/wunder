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
  endpoint: elements.syncEndpoint,
  copyEndpointBtn: elements.syncCopyEndpointBtn,
  publicBaseUrl: elements.syncPublicBaseUrl,
  token: elements.syncToken,
  revealTokenBtn: elements.syncRevealTokenBtn,
  copyTokenBtn: elements.syncCopyTokenBtn,
  rotateTokenBtn: elements.syncRotateTokenBtn,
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

const copyText = async (text) => {
  if (!text) {
    notify(t("sync.toast.copyFailed"), "error");
    return;
  }
  try {
    await navigator.clipboard.writeText(text);
    notify(t("sync.toast.copySuccess"), "success");
  } catch {
    notify(t("sync.toast.copyFailed"), "error");
  }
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
  for (const name of tools) {
    const chip = document.createElement("span");
    chip.className = "sync-tool-chip";
    chip.textContent = name;
    refs.tools.appendChild(chip);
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
  if (refs.rotateTokenBtn) {
    refs.rotateTokenBtn.disabled = !supported;
  }
};

const render = (payload) => {
  const refs = syncElements();
  renderStatus(payload);
  if (refs.endpoint) {
    refs.endpoint.value = payload?.endpoint || "";
  }
  if (refs.publicBaseUrl && document.activeElement !== refs.publicBaseUrl) {
    refs.publicBaseUrl.value = payload?.public_base_url || "";
  }
  if (refs.token) {
    refs.token.value = payload?.token || "";
    refs.token.type = "password";
  }
  if (refs.revealTokenBtn) {
    refs.revealTokenBtn.title = t("sync.action.reveal");
  }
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

const savePublicBaseUrl = async () => {
  const refs = syncElements();
  if (!refs.publicBaseUrl) {
    return;
  }
  const response = await fetch(`${getWunderBase()}/admin/sync`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ public_base_url: refs.publicBaseUrl.value || "" }),
  });
  if (!response.ok) {
    throw await requestFailed(response);
  }
  render(await response.json());
};

const rotateToken = async () => {
  const response = await fetch(`${getWunderBase()}/admin/sync`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ rotate_token: true }),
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
    setEnabled(!currentEnabled)
      .then(() =>
        notify(
          t(currentEnabled ? "sync.toast.disabled" : "sync.toast.enabled"),
          "success"
        )
      )
      .catch((error) =>
        notify(t("sync.toast.saveFailed", { message: error.message }), "error")
      );
  });
  refs.logRefreshBtn?.addEventListener("click", () => {
    loadLogs().catch((error) =>
      notify(t("sync.toast.loadFailed", { message: error.message }), "error")
    );
  });
  refs.publicBaseUrl?.addEventListener("change", () => {
    savePublicBaseUrl()
      .then(() => notify(t("sync.toast.saveSuccess"), "success"))
      .catch((error) =>
        notify(t("sync.toast.saveFailed", { message: error.message }), "error")
      );
  });
  refs.rotateTokenBtn?.addEventListener("click", () => {
    if (!window.confirm(t("sync.confirm.rotate"))) {
      return;
    }
    rotateToken()
      .then(() => notify(t("sync.toast.rotateSuccess"), "success"))
      .catch((error) =>
        notify(t("sync.toast.rotateFailed", { message: error.message }), "error")
      );
  });
  refs.copyEndpointBtn?.addEventListener("click", () => copyText(refs.endpoint?.value));
  refs.copyTokenBtn?.addEventListener("click", () => copyText(refs.token?.value));
  refs.copyClientBtn?.addEventListener("click", () =>
    copyText(currentClientConfig ? JSON.stringify(currentClientConfig, null, 2) : "")
  );
  refs.revealTokenBtn?.addEventListener("click", () => {
    if (!refs.token) {
      return;
    }
    const revealing = refs.token.type === "password";
    refs.token.type = revealing ? "text" : "password";
    refs.revealTokenBtn.title = t(revealing ? "sync.action.hide" : "sync.action.reveal");
  });
};

export const loadSyncPanel = async () => {
  try {
    await refreshAll();
  } catch (error) {
    notify(t("sync.toast.loadFailed", { message: error.message }), "error");
  }
};
