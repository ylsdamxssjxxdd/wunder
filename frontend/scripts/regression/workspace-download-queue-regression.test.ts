import assert from 'node:assert/strict';
import test from 'node:test';

import {
  createWorkspaceDownloadQueue,
  type WorkspaceDownloadSummary
} from '../../src/views/messenger/workspace/workspaceDownloadQueue';

const deferred = () => {
  let resolve = () => {};
  let reject = (_error: unknown) => {};
  const promise = new Promise<void>((resolvePromise, rejectPromise) => {
    resolve = resolvePromise;
    reject = rejectPromise;
  });
  return { promise, resolve, reject };
};

test('大文件下载立即进入任务态并按帧投影进度', async () => {
  const pending = deferred();
  let drained = (_summary: WorkspaceDownloadSummary) => {};
  const drainedPromise = new Promise<WorkspaceDownloadSummary>((resolve) => {
    drained = resolve;
  });
  const queue = createWorkspaceDownloadQueue({
    downloadFile: async (_path, _name, options) => {
      options?.onProgress?.(4 * 1024 * 1024, 16 * 1024 * 1024);
      await pending.promise;
    },
    onDrained: drained
  });

  const accepted = queue.enqueue([{ path: 'large.bin', name: 'large.bin' }]);
  assert.deepEqual(accepted, { accepted: 1, rejected: 0 });
  assert.equal(queue.tasks[0].status, 'downloading');
  assert.equal(queue.tasks[0].loaded, 4 * 1024 * 1024);
  assert.equal(queue.tasks[0].size, 16 * 1024 * 1024);

  pending.resolve();
  const summary = await drainedPromise;
  assert.equal(summary.done, 1);
  assert.equal(summary.failed, 0);
  assert.equal(summary.name, 'large.bin');
  assert.equal(queue.tasks[0].status, 'done');
  assert.equal(queue.tasks[0].loaded, queue.tasks[0].size);
  queue.dispose();
});

test('取消慢速下载不会误报失败', async () => {
  let drained = (_summary: WorkspaceDownloadSummary) => {};
  const drainedPromise = new Promise<WorkspaceDownloadSummary>((resolve) => {
    drained = resolve;
  });
  const queue = createWorkspaceDownloadQueue({
    downloadFile: async (_path, _name, options) =>
      new Promise<void>((_resolve, reject) => {
        options?.signal?.addEventListener('abort', () => {
          reject(Object.assign(new Error('cancelled'), { code: 'ERR_CANCELED' }));
        }, { once: true });
      }),
    onDrained: drained
  });

  queue.enqueue([{ path: 'slow.bin', name: 'slow.bin' }]);
  queue.cancel(queue.tasks[0].id);
  const summary = await drainedPromise;
  assert.equal(summary.cancelled, 1);
  assert.equal(summary.failed, 0);
  assert.equal(queue.tasks[0].status, 'cancelled');
  queue.dispose();
});

test('目录打包复用下载队列并限制并发', async () => {
  const gates = [deferred(), deferred(), deferred()];
  const active: string[] = [];
  let maxActive = 0;
  let fileCalls = 0;
  let drained = (_summary: WorkspaceDownloadSummary) => {};
  const drainedPromise = new Promise<WorkspaceDownloadSummary>((resolve) => {
    drained = resolve;
  });
  const execute = async (path: string) => {
    active.push(path);
    maxActive = Math.max(maxActive, active.length);
    await gates[Number(path.slice(-1))].promise;
    active.splice(active.indexOf(path), 1);
  };
  const queue = createWorkspaceDownloadQueue({
    concurrency: 2,
    downloadFile: async () => {
      fileCalls += 1;
    },
    downloadArchive: execute,
    onDrained: drained
  });

  queue.enqueue([0, 1, 2].map((index) => ({
    path: `dir-${index}`,
    name: `dir-${index}.zip`,
    archive: true
  })));
  assert.equal(maxActive, 2);
  assert.equal(queue.tasks.filter((task) => task.status === 'queued').length, 1);
  gates[0].resolve();
  gates[1].resolve();
  await new Promise((resolve) => setImmediate(resolve));
  gates[2].resolve();
  const summary = await drainedPromise;
  assert.equal(summary.done, 3);
  assert.equal(maxActive, 2);
  assert.equal(fileCalls, 0);
  assert.ok(queue.tasks.every((task) => task.status === 'done'));
  queue.dispose();
});
