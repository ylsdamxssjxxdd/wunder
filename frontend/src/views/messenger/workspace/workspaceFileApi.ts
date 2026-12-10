// AI生成
/**
 * Thin request layer for the sidebar cloud-directory area (B2).
 *
 * Contract notes:
 * - Every `/wunder/workspace*` endpoint returns a **bare object** (no `{ data }` wrapper),
 *   so callers read `response.data` directly.
 * - No call here passes a container parameter: the cloud workspace is a single
 *   per-user root and the parameter is converged away on the server.
 */

import type { AxiosProgressEvent } from 'axios';

import {
  batchWorkspaceAction,
  clearWorkspace,
  createWorkspaceDir,
  deleteWorkspaceEntry,
  downloadWorkspaceArchive,
  downloadWorkspaceFile,
  fetchWorkspaceContent,
  fetchWorkspaceStats,
  listWorkspaceEntries,
  moveWorkspaceEntry,
  saveWorkspaceFile,
  searchWorkspace,
  uploadWorkspace
} from '@/api/workspace';
import type { QueryParams } from '@/api/types';
import { resolveApiError } from '@/utils/apiError';
import { saveBlobAsDownload } from '@/utils/downloadBlob';
import type { DownloadFeedbackOptions } from '@/utils/downloadBlob';
import { getFilenameFromHeaders } from '@/utils/workspaceResourceCards';
import {
  joinWorkspacePath,
  normalizeWorkspaceEntries,
  normalizeWorkspaceRelativePath,
  sortWorkspaceEntries,
  type WorkspaceEntry
} from './workspaceFileModel';

export type WorkspaceDirectoryPage = {
  path: string;
  entries: WorkspaceEntry[];
  workspaceId?: string;
  treeVersion?: number;
  total: number;
  offset: number;
  limit: number;
};

export type WorkspaceActionOutcome = {
  ok: boolean;
  message: string;
  files: string[];
};

const WORKSPACE_CLEAR_TIMEOUT_MS = 2 * 60 * 1000;

export const resolveWorkspaceErrorMessage = (error: unknown, fallback = ''): string =>
  resolveApiError(error, fallback).message || fallback;

export const isWorkspaceRequestCancelled = (error: unknown): boolean =>
  String((error as { code?: string } | null)?.code || '') === 'ERR_CANCELED';

const asRecord = (value: unknown): Record<string, unknown> =>
  value && typeof value === 'object' ? (value as Record<string, unknown>) : {};

export const fetchWorkspaceDirectory = async (
  path: string,
  options: { offset?: number; limit?: number; signal?: AbortSignal; refreshTree?: boolean } = {}
): Promise<WorkspaceDirectoryPage> => {
  const params: QueryParams = {
    path: normalizeWorkspaceRelativePath(path),
    offset: Math.max(0, Number(options.offset) || 0),
    limit: Math.max(0, Number(options.limit) || 0),
    sort_by: 'name',
    order: 'asc'
  };
  const response = await listWorkspaceEntries(params);
  const payload = asRecord(response?.data);
  const entries = sortWorkspaceEntries(normalizeWorkspaceEntries(payload.entries));
  return {
    path: normalizeWorkspaceRelativePath(payload.path ?? params.path),
    entries,
    workspaceId: String(payload.workspace_id || payload.workspaceId || ''),
    treeVersion: Number.isFinite(Number(payload.tree_version ?? payload.treeVersion))
      ? Number(payload.tree_version ?? payload.treeVersion)
      : undefined,
    total: Number(payload.total) || entries.length,
    offset: Number(payload.offset) || 0,
    limit: Number(payload.limit) || Number(params.limit) || 0
  };
};

/** Force the filesystem-backed content endpoint to rebuild its tree snapshot. */
export const fetchWorkspaceContentDirectory = async (
  path: string,
  options: { offset?: number; limit?: number; signal?: AbortSignal; refreshTree?: boolean } = {}
): Promise<WorkspaceDirectoryPage> => {
  const params: QueryParams = {
    path: normalizeWorkspaceRelativePath(path),
    include_content: true,
    depth: 1,
    offset: Math.max(0, Number(options.offset) || 0),
    limit: Math.max(0, Number(options.limit) || 0),
    sort_by: 'name',
    order: 'asc'
  };
  if (options.refreshTree) params.refresh_tree = true;
  const response = await fetchWorkspaceContent(params, { signal: options.signal });
  const payload = asRecord(response?.data);
  const entries = sortWorkspaceEntries(normalizeWorkspaceEntries(payload.entries));
  return {
    path: normalizeWorkspaceRelativePath(payload.path ?? params.path),
    entries,
    workspaceId: String(payload.workspace_id || payload.workspaceId || ''),
    treeVersion: Number.isFinite(Number(payload.tree_version ?? payload.treeVersion))
      ? Number(payload.tree_version ?? payload.treeVersion)
      : undefined,
    total: Number(payload.total) || entries.length,
    offset: Number(payload.offset) || 0,
    limit: Number(payload.limit) || Number(params.limit) || 0
  };
};

export type WorkspacePathStats = {
  path: string;
  files: number;
  dirs: number;
  usedBytes: number;
  /** 目录条目过多时服务端有界遍历提前结束，计数与字节数是下限。 */
  truncated: boolean;
};

/** 目录属性用的递归统计：文件数、子目录数与总字节数（服务端有界遍历并缓存）。 */
export const fetchWorkspacePathStats = async (
  path: string,
  options: { signal?: AbortSignal } = {}
): Promise<WorkspacePathStats> => {
  const response = await fetchWorkspaceStats(
    { path: normalizeWorkspaceRelativePath(path), recent_limit: 0 },
    { signal: options.signal, timeout: 0 }
  );
  const payload = asRecord(response?.data);
  return {
    path: normalizeWorkspaceRelativePath(payload.path ?? path),
    files: Math.max(0, Number(payload.files) || 0),
    dirs: Math.max(0, Number(payload.dirs) || 0),
    usedBytes: Math.max(0, Number(payload.used_bytes ?? payload.usedBytes) || 0),
    truncated: payload.truncated === true
  };
};

/** 递归按文件名搜索（服务端索引）；空关键词直接返回，不发请求。 */
export const searchWorkspaceEntries = async (
  keyword: string,
  options: { limit?: number; signal?: AbortSignal } = {}
): Promise<WorkspaceEntry[]> => {
  const trimmed = keyword.trim();
  if (!trimmed) return [];
  const response = await searchWorkspace(
    {
      keyword: trimmed,
      offset: 0,
      limit: Math.max(1, Math.min(500, Number(options.limit) || 200)),
      include_files: true,
      include_dirs: true
    },
    { signal: options.signal }
  );
  return normalizeWorkspaceEntries(asRecord(response?.data).entries);
};

export const readWorkspaceFileContent = async (
  path: string,
  maxBytes: number
): Promise<{ content: string; size: number; truncated: boolean; updatedTime: string }> => {
  const response = await fetchWorkspaceContent({
    path: normalizeWorkspaceRelativePath(path),
    include_content: true,
    max_bytes: Math.max(1024, Number(maxBytes) || 0)
  });
  const payload = asRecord(response?.data);
  return {
    content: typeof payload.content === 'string' ? payload.content : '',
    size: Number(payload.size) || 0,
    truncated: payload.truncated === true,
    updatedTime: String(payload.updated_time || '')
  };
};

export const writeWorkspaceFileContent = async (path: string, content: string): Promise<void> => {
  await saveWorkspaceFile({
    path: normalizeWorkspaceRelativePath(path),
    content,
    create_if_missing: false
  });
};

export const createWorkspaceDirectory = async (parentPath: string, name: string): Promise<void> => {
  await createWorkspaceDir({ path: joinWorkspacePath(parentPath, name) });
};

/**
 * Creates a workspace file at `parentPath/name`.
 * Empty content lets `/workspace/file` substitute an Office template for xlsx/docx/pptx;
 * text-like types (md/drawio/...) pass their starter content explicitly.
 */
export const createWorkspaceFile = async (
  parentPath: string,
  name: string,
  content = ''
): Promise<void> => {
  await saveWorkspaceFile({
    path: joinWorkspacePath(parentPath, name),
    content,
    create_if_missing: true
  });
};

export const moveWorkspacePath = async (source: string, destination: string): Promise<void> => {
  await moveWorkspaceEntry({
    source: normalizeWorkspaceRelativePath(source),
    destination: normalizeWorkspaceRelativePath(destination)
  });
};

export const deleteWorkspacePath = async (path: string): Promise<void> => {
  await deleteWorkspaceEntry({ path: normalizeWorkspaceRelativePath(path) });
};

export type WorkspaceBatchOutcome = {
  ok: boolean;
  message: string;
  succeeded: number;
  failed: number;
};

export const deleteWorkspacePaths = async (paths: string[]): Promise<WorkspaceBatchOutcome> => {
  const response = await batchWorkspaceAction({
    action: 'delete',
    paths: paths.map((path) => normalizeWorkspaceRelativePath(path)).filter(Boolean)
  });
  const payload = asRecord(response?.data);
  const failed = Array.isArray(payload.failed) ? payload.failed.length : 0;
  const succeeded = Array.isArray(payload.succeeded) ? payload.succeeded.length : 0;
  return {
    ok: payload.ok !== false && failed === 0,
    message: String(payload.message || ''),
    succeeded,
    failed
  };
};

export const clearWorkspaceRoot = async (): Promise<void> => {
  await clearWorkspace({}, { timeout: WORKSPACE_CLEAR_TIMEOUT_MS });
};

const resolveDownloadFilename = (headers: unknown, fallback: string): string =>
  getFilenameFromHeaders((headers || {}) as Record<string, unknown>, fallback) || fallback;

export type WorkspaceDownloadOptions = DownloadFeedbackOptions & {
  signal?: AbortSignal;
  onProgress?: (loaded: number, total: number) => void;
};

// 慢速大文件由用户主动取消，不用固定超时中断请求。
const downloadRequestConfig = (options: WorkspaceDownloadOptions) => ({
  timeout: 0,
  signal: options.signal,
  onDownloadProgress: (event: AxiosProgressEvent) => {
    options.onProgress?.(Math.max(0, Number(event.loaded) || 0), Math.max(0, Number(event.total) || 0));
  }
});

/** 单个文件/打包目录的落盘出口：只下载，不打开、不交给本机程序。 */
const triggerBlobDownload = (
  blob: Blob,
  filename: string,
  options: DownloadFeedbackOptions = {}
): void => {
  saveBlobAsDownload(blob, filename, options);
};

export const downloadWorkspacePath = async (
  path: string,
  fallbackName?: string,
  options: WorkspaceDownloadOptions = {}
): Promise<void> => {
  const normalized = normalizeWorkspaceRelativePath(path);
  const response = await downloadWorkspaceFile(
    { path: normalized },
    downloadRequestConfig(options)
  );
  const filename = resolveDownloadFilename(
    response.headers,
    fallbackName || normalized.split('/').pop() || 'download'
  );
  triggerBlobDownload(response.data as Blob, filename, options);
};

export const downloadWorkspaceDirectoryArchive = async (
  path: string,
  fallbackName?: string,
  options: WorkspaceDownloadOptions = {}
): Promise<void> => {
  const normalized = normalizeWorkspaceRelativePath(path);
  const response = await downloadWorkspaceArchive(
    { path: normalized },
    downloadRequestConfig(options)
  );
  const filename = resolveDownloadFilename(
    response.headers,
    fallbackName || `${normalized ? normalized.split('/').pop() : 'workspace'}.zip`
  );
  triggerBlobDownload(response.data as Blob, filename, options);
};

export const fetchWorkspacePathBlob = async (
  path: string,
  options: { preview?: string; signal?: AbortSignal } = {}
): Promise<{ blob: Blob; filename: string }> => {
  const normalized = normalizeWorkspaceRelativePath(path);
  const params: QueryParams = { path: normalized };
  if (options.preview) params.preview = options.preview;
  const response = await downloadWorkspaceFile(params, {
    responseType: 'blob',
    signal: options.signal
  });
  return {
    blob: response.data as Blob,
    filename: resolveDownloadFilename(response.headers, normalized.split('/').pop() || 'download')
  };
};

export const uploadWorkspaceEntry = (
  file: File,
  targetPath: string,
  options: {
    relativePath?: string;
    signal?: AbortSignal;
    onProgress?: (loaded: number, total: number) => void;
  } = {}
): Promise<WorkspaceActionOutcome> => {
  const formData = new FormData();
  formData.append('path', normalizeWorkspaceRelativePath(targetPath));
  formData.append('files', file, file.name);
  const relativePath = String(options.relativePath || '').trim();
  if (relativePath) {
    formData.append('relative_paths', relativePath);
  }
  return uploadWorkspace(formData, {
    signal: options.signal,
    onUploadProgress: (event: AxiosProgressEvent) => {
      if (!options.onProgress) return;
      const total = Number(event.total) || Number(file.size) || 0;
      const loaded = Number(event.loaded) || 0;
      options.onProgress(loaded, total);
    }
  }).then((response) => {
    const payload = asRecord(response?.data);
    const files = Array.isArray(payload.files) ? payload.files.map((item) => String(item || '')) : [];
    return {
      ok: payload.ok !== false,
      message: String(payload.message || ''),
      files
    };
  });
};
