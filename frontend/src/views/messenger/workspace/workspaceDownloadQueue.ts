import { reactive } from 'vue';

import {
  downloadWorkspaceDirectoryArchive,
  downloadWorkspacePath,
  isWorkspaceRequestCancelled,
  resolveWorkspaceErrorMessage,
  type WorkspaceDownloadOptions
} from './workspaceFileApi';
import { normalizeWorkspaceRelativePath } from './workspaceFileModel';

export type WorkspaceDownloadStatus = 'queued' | 'downloading' | 'done' | 'failed' | 'cancelled';

export type WorkspaceDownloadRequest = {
  path: string;
  name: string;
  size?: number;
  archive?: boolean;
};

export type WorkspaceDownloadTask = WorkspaceDownloadRequest & {
  id: string;
  path: string;
  name: string;
  size: number;
  loaded: number;
  status: WorkspaceDownloadStatus;
  error: string;
};

export type WorkspaceDownloadSummary = {
  done: number;
  failed: number;
  cancelled: number;
  name: string;
};

type DownloadExecutor = (
  path: string,
  fallbackName?: string,
  options?: WorkspaceDownloadOptions
) => Promise<void>;

export type WorkspaceDownloadQueueOptions = {
  concurrency?: number;
  maxQueue?: number;
  onDrained?: (summary: WorkspaceDownloadSummary) => void;
  downloadFile?: DownloadExecutor;
  downloadArchive?: DownloadExecutor;
};

type InternalTask = WorkspaceDownloadTask & {
  controller: AbortController | null;
};

const MAX_CONCURRENCY = 3;
const DEFAULT_MAX_QUEUE = 32;
let downloadTaskSeq = 0;

export const createWorkspaceDownloadQueue = (options: WorkspaceDownloadQueueOptions = {}) => {
  const concurrency = Math.max(1, Math.min(MAX_CONCURRENCY, Number(options.concurrency) || MAX_CONCURRENCY));
  const maxQueue = Math.max(1, Number(options.maxQueue) || DEFAULT_MAX_QUEUE);
  const executeFile = options.downloadFile || downloadWorkspacePath;
  const executeArchive = options.downloadArchive || downloadWorkspaceDirectoryArchive;
  const state = reactive({ tasks: [] as WorkspaceDownloadTask[] });
  const internal = new Map<string, InternalTask>();
  const pending: string[] = [];
  const progressBuffer = new Map<string, { loaded: number; total: number }>();
  const summary: WorkspaceDownloadSummary = { done: 0, failed: 0, cancelled: 0, name: '' };
  let activeCount = 0;
  let frameHandle = 0;
  let sessionOpen = false;
  let disposed = false;

  const projectTask = (task: InternalTask): WorkspaceDownloadTask => ({
    id: task.id,
    path: task.path,
    name: task.name,
    size: task.size,
    loaded: task.loaded,
    archive: task.archive,
    status: task.status,
    error: task.error
  });

  const syncTask = (id: string) => {
    const task = internal.get(id);
    if (!task) return;
    const index = state.tasks.findIndex((item) => item.id === id);
    const projected = projectTask(task);
    if (index >= 0) state.tasks[index] = projected;
    else state.tasks.push(projected);
  };

  const rebuildTaskList = () => {
    state.tasks.splice(0, state.tasks.length, ...Array.from(internal.values()).map(projectTask));
  };

  const flushFrame = () => {
    frameHandle = 0;
    progressBuffer.forEach((value, id) => {
      const task = internal.get(id);
      if (!task) return;
      task.loaded = value.total > 0 ? Math.min(value.loaded, value.total) : value.loaded;
      if (value.total > 0) task.size = value.total;
      syncTask(id);
    });
    progressBuffer.clear();
  };

  const scheduleFlush = () => {
    if (frameHandle) return;
    if (typeof window === 'undefined' || typeof window.requestAnimationFrame !== 'function') {
      flushFrame();
      return;
    }
    frameHandle = window.requestAnimationFrame(flushFrame);
  };

  const beginSession = () => {
    if (sessionOpen) return;
    summary.done = 0;
    summary.failed = 0;
    summary.cancelled = 0;
    summary.name = '';
    sessionOpen = true;
  };

  const checkDrained = () => {
    if (disposed || !sessionOpen || activeCount > 0 || pending.length) return;
    sessionOpen = false;
    flushFrame();
    options.onDrained?.({ ...summary });
  };

  const runTask = async (id: string) => {
    const task = internal.get(id);
    if (!task || disposed) return;
    task.status = 'downloading';
    task.error = '';
    task.controller = new AbortController();
    activeCount += 1;
    syncTask(id);
    try {
      const execute = task.archive ? executeArchive : executeFile;
      await execute(task.path, task.name, {
        notify: false,
        signal: task.controller.signal,
        onProgress: (loaded, total) => {
          const buffered = progressBuffer.get(id);
          progressBuffer.set(id, {
            loaded,
            total: total || buffered?.total || task.size
          });
          scheduleFlush();
        }
      });
      if (progressBuffer.has(id)) flushFrame();
      task.loaded = task.size > 0 ? task.size : task.loaded;
      task.status = 'done';
      summary.done += 1;
      summary.name = task.name;
    } catch (error) {
      if (
        isWorkspaceRequestCancelled(error) ||
        String((error as { name?: string } | null)?.name || '') === 'AbortError'
      ) {
        task.status = 'cancelled';
        summary.cancelled += 1;
      } else {
        task.status = 'failed';
        task.error = resolveWorkspaceErrorMessage(error);
        summary.failed += 1;
      }
    } finally {
      task.controller = null;
      activeCount = Math.max(0, activeCount - 1);
      syncTask(id);
      pump();
      checkDrained();
    }
  };

  const pump = () => {
    while (!disposed && activeCount < concurrency && pending.length) {
      const id = pending.shift();
      if (!id) break;
      void runTask(id);
    }
  };

  const clearSettled = () => {
    const removable = state.tasks.filter((task) => task.status !== 'downloading' && task.status !== 'queued');
    if (!removable.length) return;
    removable.forEach((task) => internal.delete(task.id));
    rebuildTaskList();
  };

  const enqueue = (requests: WorkspaceDownloadRequest[]): { accepted: number; rejected: number } => {
    if (disposed) return { accepted: 0, rejected: requests.length };
    if (!activeCount && !pending.length) clearSettled();
    beginSession();
    let accepted = 0;
    let rejected = 0;
    requests.forEach((request) => {
      const path = normalizeWorkspaceRelativePath(request.path);
      if (!path || internal.size >= maxQueue) {
        rejected += 1;
        return;
      }
      downloadTaskSeq += 1;
      const id = `ws-download-${downloadTaskSeq}`;
      internal.set(id, {
        id,
        path,
        name: String(request.name || '').trim() || path.split('/').pop() || 'download',
        size: Math.max(0, Number(request.size) || 0),
        loaded: 0,
        archive: request.archive === true,
        status: 'queued',
        error: '',
        controller: null
      });
      pending.push(id);
      accepted += 1;
    });
    if (accepted) {
      rebuildTaskList();
      pump();
    } else {
      checkDrained();
    }
    return { accepted, rejected };
  };

  const cancel = (id: string) => {
    const task = internal.get(id);
    if (!task) return;
    const pendingIndex = pending.indexOf(id);
    if (pendingIndex >= 0) {
      pending.splice(pendingIndex, 1);
      task.status = 'cancelled';
      summary.cancelled += 1;
      syncTask(id);
      checkDrained();
      return;
    }
    if (task.status === 'downloading') task.controller?.abort();
  };

  const retry = (id: string) => {
    const task = internal.get(id);
    if (!task || task.status === 'downloading' || task.status === 'queued' || disposed) return;
    beginSession();
    task.status = 'queued';
    task.loaded = 0;
    task.error = '';
    pending.push(id);
    syncTask(id);
    pump();
  };

  const cancelAll = () => {
    pending.splice(0, pending.length).forEach((id) => {
      const task = internal.get(id);
      if (!task) return;
      task.status = 'cancelled';
      summary.cancelled += 1;
      syncTask(id);
    });
    internal.forEach((task) => {
      if (task.status === 'downloading') task.controller?.abort();
    });
    checkDrained();
  };

  const dispose = () => {
    disposed = true;
    cancelAll();
    if (frameHandle && typeof window !== 'undefined') window.cancelAnimationFrame(frameHandle);
    frameHandle = 0;
    progressBuffer.clear();
    internal.clear();
    pending.length = 0;
    state.tasks.splice(0, state.tasks.length);
  };

  return {
    get tasks(): WorkspaceDownloadTask[] {
      return state.tasks;
    },
    enqueue,
    cancel,
    retry,
    cancelAll,
    clearSettled,
    dispose
  };
};

export type WorkspaceDownloadQueue = ReturnType<typeof createWorkspaceDownloadQueue>;
