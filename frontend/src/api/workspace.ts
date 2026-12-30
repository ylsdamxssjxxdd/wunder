import type { AxiosProgressEvent } from 'axios';

import api from './http';
import type { ApiPayload, QueryParams } from './types';
import { resolveApiBase } from '@/config/runtime';
import { saveObjectUrlAsDownload } from '@/utils/downloadBlob';

/** Single-file workspace upload limit (kept aligned with the backend). */
export const MAX_WORKSPACE_UPLOAD_BYTES = 4 * 1024 * 1024 * 1024;

type RequestConfig = {
  headers?: Record<string, string>;
  responseType?: 'blob' | 'json' | 'text';
  signal?: AbortSignal;
  /** 覆盖全局 30s 超时；打包/大文件下载等长耗时请求按需放宽。 */
  timeout?: number;
  onUploadProgress?: (event: AxiosProgressEvent) => void;
  onDownloadProgress?: (event: AxiosProgressEvent) => void;
};

const uploadWorkspaceFiles = (formData: FormData, config: RequestConfig = {}) => {
  const headers = { 'Content-Type': 'multipart/form-data', ...(config.headers || {}) };
  // 大文件上传耗时长，禁用全局 30s 超时，进度由 onUploadProgress 反馈。
  return api.post('/workspace/upload', formData, { ...config, headers, timeout: 0 });
};

/**
 * 单文件原始请求体上传：File 直接作为 PUT body 流式发送，避免 multipart
 * 封装与浏览器侧整包复制；大文件由 XHR 原生上传并回报进度。
 */
export const uploadWunderWorkspaceFileRaw = (
  params: QueryParams,
  file: File,
  config: RequestConfig = {}
) =>
  api.put('/workspace/upload', file, {
    ...config,
    params,
    headers: { 'Content-Type': 'application/octet-stream', ...(config.headers || {}) },
    timeout: 0
  });

/**
 * 交换短期下载票据后交给浏览器原生下载：不经过页面内存，支持浏览器下载栏
 * 的进度、暂停与失败重试，大文件不会撑爆标签页。
 */
const startNativeWorkspaceDownload = async (
  params: Record<string, unknown>,
  archive: boolean,
  fallbackName?: string,
  options: { signal?: AbortSignal } = {}
): Promise<void> => {
  const payload: Record<string, unknown> = {
    path: String(params.path ?? '').trim(),
    archive
  };
  if (params.user_id) payload.user_id = String(params.user_id);
  if (params.agent_id) payload.agent_id = String(params.agent_id);
  const response = await api.post('/workspace/download/ticket', payload, {
    signal: options.signal
  });
  const data =
    response?.data && typeof response.data === 'object'
      ? (response.data as Record<string, unknown>)
      : {};
  const token = String(data.token || '').trim();
  if (!token) {
    throw new Error('download ticket missing');
  }
  if (options.signal?.aborted) {
    const cancelled = new Error('cancelled') as Error & { code?: string };
    cancelled.code = 'ERR_CANCELED';
    throw cancelled;
  }
  const base = resolveApiBase().replace(/\/+$/, '');
  const endpoint = archive ? '/workspace/archive' : '/workspace/download';
  const url = `${base}${endpoint}?download_token=${encodeURIComponent(token)}`;
  const filename = String(data.filename || '').trim() || fallbackName || 'download';
  saveObjectUrlAsDownload(url, filename, { notify: false });
};

export const downloadWunderWorkspaceFileNative = (
  params: Record<string, unknown>,
  fallbackName?: string,
  options: { signal?: AbortSignal } = {}
): Promise<void> => startNativeWorkspaceDownload(params, false, fallbackName, options);

export const downloadWunderWorkspaceArchiveNative = (
  params: Record<string, unknown>,
  fallbackName?: string,
  options: { signal?: AbortSignal } = {}
): Promise<void> => startNativeWorkspaceDownload(params, true, fallbackName, options);

export const listWorkspaceEntries = (params: QueryParams) => api.get('/workspace', { params });
export const fetchWorkspaceContent = (params: QueryParams, config: RequestConfig = {}) =>
  api.get('/workspace/content', { ...config, params });
export const searchWorkspace = (params: QueryParams, config: RequestConfig = {}) =>
  api.get('/workspace/search', { ...config, params });
// Returns a bare payload: { user_id, path, files, dirs, used_bytes, truncated, quota_bytes, recent[] }.
// It is NOT wrapped in { data: ... }; quota_bytes is null while no quota is configured.
export const fetchWorkspaceStats = (params: QueryParams, config: RequestConfig = {}) =>
  api.get('/workspace/stats', { ...config, params });
export const uploadWorkspace = (formData: FormData, config: RequestConfig = {}) =>
  uploadWorkspaceFiles(formData, config);
export const createWorkspaceDir = (payload: ApiPayload) => api.post('/workspace/dir', payload);
export const moveWorkspaceEntry = (payload: ApiPayload) => api.post('/workspace/move', payload);
export const copyWorkspaceEntry = (payload: ApiPayload) => api.post('/workspace/copy', payload);
export const batchWorkspaceAction = (payload: ApiPayload) => api.post('/workspace/batch', payload);
export const clearWorkspace = (payload: ApiPayload, config: RequestConfig = {}) =>
  api.post('/workspace/clear', payload, config);
export const saveWorkspaceFile = (payload: ApiPayload) => api.post('/workspace/file', payload);
export const deleteWorkspaceEntry = (params: QueryParams) => api.delete('/workspace', { params });
export const downloadWorkspaceFile = (params: QueryParams, config: RequestConfig = {}) =>
  api.get('/workspace/download', { ...config, params, responseType: 'blob' });
export const downloadWorkspaceArchive = (params: QueryParams, config: RequestConfig = {}) =>
  api.get('/workspace/archive', { ...config, params, responseType: 'blob' });
export const fetchWorkspaceOnlyOfficeConfig = (params: QueryParams) =>
  api.get('/workspace/onlyoffice/config', { params });
export const fetchWorkspaceDrawioConfig = (params: QueryParams) =>
  api.get('/workspace/drawio/config', { params });

export const listWunderEntries = (params: QueryParams) => listWorkspaceEntries(params);
export const listWunderWorkspace = (params: QueryParams) => listWorkspaceEntries(params);
export const fetchWunderWorkspaceContent = (params: QueryParams) => fetchWorkspaceContent(params);
export const fetchWunderWorkspaceStats = (params: QueryParams, config: RequestConfig = {}) =>
  fetchWorkspaceStats(params, config);
export const searchWunderWorkspace = (params: QueryParams) => searchWorkspace(params);
export const uploadWunderWorkspace = (formData: FormData, config: RequestConfig = {}) =>
  uploadWorkspace(formData, config);
export const createWunderWorkspaceDir = (payload: ApiPayload) => createWorkspaceDir(payload);
export const moveWunderWorkspaceEntry = (payload: ApiPayload) => moveWorkspaceEntry(payload);
export const copyWunderWorkspaceEntry = (payload: ApiPayload) => copyWorkspaceEntry(payload);
export const batchWunderWorkspaceAction = (payload: ApiPayload) => batchWorkspaceAction(payload);
export const saveWunderWorkspaceFile = (payload: ApiPayload) => saveWorkspaceFile(payload);
export const deleteWunderWorkspaceEntry = (params: QueryParams) => deleteWorkspaceEntry(params);
export const downloadWunderWorkspaceFile = (params: QueryParams, config: RequestConfig = {}) =>
  downloadWorkspaceFile(params, config);
export const downloadWunderWorkspaceArchive = (params: QueryParams, config: RequestConfig = {}) =>
  downloadWorkspaceArchive(params, config);
export const fetchWunderWorkspaceOnlyOfficeConfig = (params: QueryParams) =>
  fetchWorkspaceOnlyOfficeConfig(params);
export const fetchWunderWorkspaceDrawioConfig = (params: QueryParams) =>
  fetchWorkspaceDrawioConfig(params);
