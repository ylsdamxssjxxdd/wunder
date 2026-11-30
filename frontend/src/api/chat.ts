// AI鐢熸垚
import api from './http';

import { resolveAccessToken } from '@/api/requestAuth';
import { resolveApiBase } from '@/config/runtime';

type QueryValue = string | number | boolean | null | undefined;
type QueryParams = Record<string, QueryValue>;

type SocketProtocolOptions = {
  protocols?: string[] | string;
};

type OpenChatSocketOptions = SocketProtocolOptions & {
  allowQueryToken?: boolean;
  params?: QueryParams;
};

const resolveWsBase = (): string => {
  const base = resolveApiBase() || api.defaults.baseURL || '';
  const trimmed = base.replace(/\/$/, '');
  if (!trimmed) {
    return '';
  }
  if (/^https?:\/\//i.test(trimmed)) {
    return trimmed.replace(/^http/i, 'ws');
  }
  if (trimmed.startsWith('/')) {
    const protocol = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
    return `${protocol}//${window.location.host}${trimmed}`;
  }
  return trimmed;
};

const buildWsUrl = (path: string, params: URLSearchParams): string => {
  const base = resolveWsBase();
  const suffix = params.toString();
  if (!suffix) {
    return `${base}${path}`;
  }
  return `${base}${path}?${suffix}`;
};

const buildWsProtocols = (
  token: string | null,
  options: SocketProtocolOptions = {}
): string[] | null => {
  const protocols: string[] = [];
  const appendProtocol = (value: unknown): void => {
    const cleaned = String(value || '').trim();
    if (!cleaned || /\s/.test(cleaned)) return;
    if (!protocols.includes(cleaned)) {
      protocols.push(cleaned);
    }
  };
  if (Array.isArray(options.protocols)) {
    options.protocols.forEach(appendProtocol);
  } else if (typeof options.protocols === 'string') {
    appendProtocol(options.protocols);
  }
  appendProtocol('wunder');
  if (token) {
    appendProtocol(`wunder-auth.${token}`);
  }
  return protocols.length ? protocols : null;
};

const sanitizeQueryParams = (params: QueryParams = {}): QueryParams => {
  const output: QueryParams = {};
  Object.entries(params).forEach(([key, value]) => {
    if (value === undefined || value === null || value === '') return;
    if (typeof value === 'number' && !Number.isFinite(value)) return;
    output[key] = value;
  });
  return output;
};

// Creating an empty thread is a metadata write. It must never inherit a
// long-running request timeout and leave the messenger behind a modal blocker.
export const createSession = (payload: unknown) => api.post('/chat/sessions', payload, {
  timeout: 10_000
});
export const listSessions = (params: QueryParams, options: { signal?: AbortSignal } = {}) =>
  api.get('/chat/sessions', { params, ...options });
export const getSession = (id: string, options: { signal?: AbortSignal } = {}) =>
  api.get(`/chat/sessions/${id}`, options);
export const getSessionWithParams = (
  id: string,
  params: QueryParams = {},
  options: { signal?: AbortSignal } = {}
) => api.get(`/chat/sessions/${id}`, { params, ...options });
export const getSessionEvents = (id: string, options: { signal?: AbortSignal } = {}) =>
  api.get(`/chat/sessions/${id}/events`, options);
export const getSessionEventsWithParams = (
  id: string,
  params: QueryParams = {},
  options: { signal?: AbortSignal } = {}
) => api.get(`/chat/sessions/${id}/events`, { params, ...options });
export const getThreadLogTurns = (id: string, params: QueryParams = {}, options: { signal?: AbortSignal } = {}) =>
  api.get(`/chat/sessions/${id}/thread-log/turns`, { params, ...options });
type ThreadViewRequestOptions = { signal?: AbortSignal; timeout?: number };

// The server deliberately bounds the projection query, but a bootstrap also
// hydrates session metadata from the ordinary database lane.  A three-second
// client deadline made a successful transcript look like an open failure when
// that lane was briefly busy (especially for legacy large threads).  Keep the
// timeout explicit and overridable for tests while leaving cancellation intact.
export const getThreadViewBootstrap = (id: string, params: QueryParams = {}, options: ThreadViewRequestOptions = {}) =>
  api.get(`/chat/sessions/${encodeURIComponent(id)}/view/bootstrap`, { params, ...options, timeout: options.timeout ?? 10000 });
export const getThreadViewChatPage = (id: string, params: QueryParams = {}, options: ThreadViewRequestOptions = {}) =>
  api.get(`/chat/sessions/${encodeURIComponent(id)}/view/chat`, { params, ...options, timeout: options.timeout ?? 5000 });
export const getThreadViewTrajectoryPage = (id: string, params: QueryParams = {}, options: ThreadViewRequestOptions = {}) =>
  api.get(`/chat/sessions/${encodeURIComponent(id)}/view/trajectory`, { params, ...options, timeout: options.timeout ?? 5000 });
export const getThreadViewBody = (id: string, bodyId: string, params: QueryParams = {}, options: ThreadViewRequestOptions = {}) =>
  api.get(`/chat/sessions/${encodeURIComponent(id)}/bodies/${encodeURIComponent(bodyId)}`, { params, ...options, timeout: options.timeout ?? 5000 });
export const getThreadLogTurn = (sessionId: string, turnId: string, params: QueryParams = {}, options: { signal?: AbortSignal } = {}) =>
  api.get(`/chat/sessions/${sessionId}/thread-log/turns/${encodeURIComponent(turnId)}`, { params, ...options });
// Atomic thread snapshot (plan 搂5 M2-C): cursor + completed turn/item rows read in
// one transaction; the v2 pipeline rebuilds its state from it. The server
// bounds the read to a tail window (W1-B); callers may narrow it further via
// `params` (max_turns / max_items / before_turn_index) for a
// first-paint budget or to page strictly older turns.
export const getThreadLogSnapshot = (
  id: string,
  params: QueryParams = {},
  options: { signal?: AbortSignal } = {}
) => api.get(`/chat/sessions/${id}/thread-log/snapshot`, { params, ...options });
export const getThreadLogChanges = (id: string, params: QueryParams = {}, options: { signal?: AbortSignal } = {}) =>
  api.get(`/chat/sessions/${id}/thread-log/changes`, { params, ...options });
export const getSessionGoal = (id: string, options: { signal?: AbortSignal } = {}) =>
  api.get(`/chat/sessions/${id}/goal`, options);
export const setSessionGoal = (id: string, payload: unknown) =>
  api.put(`/chat/sessions/${id}/goal`, payload);
export const clearSessionGoal = (id: string) => api.delete(`/chat/sessions/${id}/goal`);
export const getSessionCommandSessions = (id: string, options: { signal?: AbortSignal } = {}) =>
  api.get(`/chat/sessions/${id}/command-sessions`, options);
export const getSessionCommandSession = (
  sessionId: string,
  commandSessionId: string,
  options: { signal?: AbortSignal } = {}
) => api.get(`/chat/sessions/${sessionId}/command-sessions/${commandSessionId}`, options);
export const terminateSessionCommandSession = (sessionId: string, commandSessionId: string) =>
  api.delete(`/chat/sessions/${sessionId}/command-sessions/${encodeURIComponent(commandSessionId)}`);
export const getSessionHistoryPage = (id: string, params: QueryParams = {}) =>
  api.get(`/chat/sessions/${id}/thread-log/messages`, { params: sanitizeQueryParams(params) });
export const getSessionThreadItem = (
  sessionId: string,
  itemId: string,
  options: { signal?: AbortSignal } = {}
) => api.get(`/chat/sessions/${sessionId}/thread-log/items/${encodeURIComponent(itemId)}`, options);
export const getSessionSubagents = (
  id: string,
  params: QueryParams = {},
  options: { signal?: AbortSignal } = {}
) => api.get(`/chat/sessions/${id}/subagents`, { params, ...options });
// Read-only context window snapshot: the composition of the thread's last
// outgoing request as recorded by the engine. The snapshot carries no item
// text; the detail endpoint below fetches one row's memory-only body.
export const getSessionContextWindow = (id: string, options: { signal?: AbortSignal } = {}) =>
  api.get(`/chat/sessions/${encodeURIComponent(id)}/context_window`, options);
export const getSessionContextWindowText = (
  id: string,
  params: { slot: number; tag: string; name: string; count: number },
  options: { signal?: AbortSignal } = {}
) =>
  api.get(`/chat/sessions/${encodeURIComponent(id)}/context_window/text`, {
    params: sanitizeQueryParams(params),
    ...options
  });
// The full text of the compaction that produced the current snapshot. A 404
// means the process no longer holds it; callers must not fall back to the
// short preview as if it were the full summary.
export const getSessionCompactionSummary = (
  id: string,
  options: { signal?: AbortSignal } = {}
) =>
  api.get(`/chat/sessions/${encodeURIComponent(id)}/context_window/compaction_summary`, options);
// Turn/resumed detail: body plus the compact call index. The old text endpoint
// is deliberately not a fallback here because it would dump argument bodies.
export const getSessionContextWindowItemDetail = (
  id: string,
  params: { slot: number; tag: string; name: string; count: number },
  options: { signal?: AbortSignal } = {}
) =>
  api.get(`/chat/sessions/${encodeURIComponent(id)}/context_window/item_detail`, {
    params: sanitizeQueryParams(params),
    ...options
  });
// One call's arguments, fetched only after the user expands that call.
export const getSessionContextWindowCallText = (
  id: string,
  key: string,
  options: { signal?: AbortSignal } = {}
) =>
  api.get(`/chat/sessions/${encodeURIComponent(id)}/context_window/call_text`, {
    params: { key },
    ...options
  });
export const deleteSession = (id: string) => api.delete(`/chat/sessions/${id}`);
export const archiveSession = (id: string) => api.post(`/chat/sessions/${id}/archive`);
export const restoreSession = (id: string) => api.post(`/chat/sessions/${id}/restore`);
export const forkSession = (id: string, payload: { user_round: number }) =>
  api.post(`/chat/sessions/${encodeURIComponent(id)}/fork`, payload, { timeout: 30_000 });
export const renameSession = (id: string, payload: unknown) =>
  api.post(`/chat/sessions/${id}/title`, payload);
export const sendMessage = (id: string, payload: unknown) => api.post(`/chat/sessions/${id}/messages`, payload);
export const submitMessageFeedback = (
  sessionId: string,
  itemId: string,
  payload: unknown
) => api.post(`/chat/sessions/${sessionId}/thread-log/items/${encodeURIComponent(itemId)}/feedback`, payload);
export const fetchSessionSystemPrompt = (id: string, payload: unknown) =>
  api.post(`/chat/sessions/${id}/system-prompt`, payload);
export const fetchRealtimeSystemPrompt = (payload: unknown) => api.post('/chat/system-prompt', payload);
export const updateSessionTools = (id: string, payload: unknown) => api.post(`/chat/sessions/${id}/tools`, payload);
export const updateSessionReasoningEffort = (id: string, payload: unknown) =>
  api.post(`/chat/sessions/${id}/reasoning-effort`, payload);
export const updateSessionModel = (id: string, payload: unknown) =>
  api.post(`/chat/sessions/${id}/model`, payload);
export const controlSessionSubagents = (id: string, payload: unknown) =>
  api.post(`/chat/sessions/${id}/subagents/control`, payload);
export const getSessionQueue = (id: string, options: { signal?: AbortSignal } = {}) =>
  api.get(`/chat/sessions/${id}/queue`, options);
export const prioritizeQueuedTurn = (id: string, queueId: string) =>
  api.post(`/chat/sessions/${id}/queue/${encodeURIComponent(queueId)}/prioritize`);
export const cancelQueuedTurn = (id: string, queueId: string) =>
  api.post(`/chat/sessions/${id}/queue/${encodeURIComponent(queueId)}/cancel`);
export const reorderSessionQueue = (id: string, payload: unknown) =>
  api.post(`/chat/sessions/${id}/queue/reorder`, payload);
export const convertChatAttachment = (file: File) => {
  const formData = new FormData();
  formData.append('file', file);
  return api.post('/chat/attachments/convert', formData);
};

export const processChatMediaAttachment = (formData: FormData) =>
  api.post('/chat/attachments/media/process', formData);

export const transcribeChatAudio = (formData: FormData) =>
  api.post('/chat/attachments/media/process', formData);

export const synthesizeChatTts = (payload: unknown) =>
  api.post('/chat/tts', payload, {
    responseType: 'blob',
    timeout: 0
  });

export const cancelMessageStream = (id: string) => api.post(`/chat/sessions/${id}/cancel`);
export const compactSession = (
  id: string,
  payload: unknown = {},
  options: { signal?: AbortSignal; timeout?: number } = {}
) =>
  api.post(`/chat/sessions/${id}/compaction`, payload, {
    ...options,
    timeout: options.timeout ?? 0
  });

export const openChatSocket = (options: OpenChatSocketOptions = {}): WebSocket => {
  const token = resolveAccessToken();
  const params = new URLSearchParams();
  const allowQueryToken = options.allowQueryToken === true;
  if (allowQueryToken && token) {
    params.set('access_token', token);
  }
  if (options.params) {
    Object.entries(options.params).forEach(([key, value]) => {
      if (value === undefined || value === null || value === '') return;
      params.set(key, String(value));
    });
  }
  const url = buildWsUrl('/chat/ws', params);
  const protocols = buildWsProtocols(token, options);
  return protocols ? new WebSocket(url, protocols) : new WebSocket(url);
};

export const exportThreadLog = (sessionId: string) =>
  api.get(`/chat/sessions/${encodeURIComponent(sessionId)}/thread-log/export`, { responseType: 'blob' });

export const searchThreadView = (id:string,q:string,options:{signal?:AbortSignal}={}) =>
  api.get(`/chat/sessions/${encodeURIComponent(id)}/view/search`,{params:{q},signal:options.signal});
