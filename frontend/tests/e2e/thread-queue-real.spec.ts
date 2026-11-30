import {expect, test, type APIRequestContext, type Page} from '@playwright/test';

const USER = 'fixture-user';
const PASSWORD = 'fixture-password';
const THREAD_A = 'queue-thread-a';
const THREAD_B = 'queue-thread-b';
const THREAD_C = 'queue-thread-c';
const THREAD_D = 'queue-thread-d';

type Json = Record<string, any>;

const authHeaders = (token: string) => ({
  Authorization: `Bearer ${token}`,
  'x-wunder-session-scope': 'user_web',
  'x-wunder-language': 'zh-CN',
  'accept-language': 'zh-CN'
});

const json = async (response: {json: () => Promise<unknown>}) => (await response.json()) as Json;

async function sendMessage(
  request: APIRequestContext,
  headers: Record<string, string>,
  sessionId: string,
  content: string,
  clientMessageId: string
) {
  const started = Date.now();
  const response = await request.post(`/wunder/chat/sessions/${sessionId}/messages`, {
    headers,
    failOnStatusCode: false,
    timeout: 20_000,
    data: {content, stream: false, client_message_id: clientMessageId}
  });
  const body = await json(response);
  return {status: response.status(), data: (body.data || {}) as Json, ms: Date.now() - started};
}

async function sessionDetail(
  request: APIRequestContext,
  headers: Record<string, string>,
  sessionId: string
) {
  const response = await request.get(`/wunder/chat/sessions/${sessionId}`, {
    headers,
    failOnStatusCode: false,
    timeout: 20_000
  });
  return ((await json(response)).data || {}) as Json;
}

async function sessionQueue(
  request: APIRequestContext,
  headers: Record<string, string>,
  sessionId: string
) {
  const response = await request.get(`/wunder/chat/sessions/${sessionId}/queue`, {
    headers,
    failOnStatusCode: false,
    timeout: 20_000
  });
  return ((await json(response)).data || {}) as Json;
}

async function queueWaitAhead(
  request: APIRequestContext,
  headers: Record<string, string>,
  sessionId: string
): Promise<number | null> {
  const queue = await sessionQueue(request, headers, sessionId);
  const item = Array.isArray(queue.items) ? queue.items[0] || {} : {};
  const parsed = Number.parseInt(String(item.wait_ahead ?? ''), 10);
  return Number.isFinite(parsed) ? parsed : null;
}

function queuedWaitAhead(detail: Json): number | null {
  const transcript = Array.isArray(detail.transcript) ? detail.transcript : [];
  for (let index = transcript.length - 1; index >= 0; index -= 1) {
    const item = transcript[index] || {};
    if (item.role !== 'assistant' || item.status !== 'queued') continue;
    const events = Array.isArray(item.workflow_events) ? item.workflow_events : [];
    const enter = [...events].reverse().find((event: Json) => event?.event === 'queue_enter');
    const parsed = Number.parseInt(
      String(enter?.data?.wait_ahead ?? item?.queued_input?.wait_ahead ?? ''),
      10
    );
    return Number.isFinite(parsed) ? parsed : null;
  }
  return null;
}

function bubble(page: Page, content: string) {
  return page.locator('.messenger-turn').filter({hasText: content}).last();
}

async function expectBubbleRank(page: Page, content: string, count: number, timeout = 20_000) {
  await expect(bubble(page, content).locator('.messenger-message-stats')).toContainText(
    new RegExp(`前方还有\\s*${count}\\s*个任务`),
    {timeout}
  );
}

async function openThread(page: Page, sessionId: string) {
  await page.goto(`/app/chat?session_id=${sessionId}`);
  await expect(page.getByTestId('messenger-message-list')).toBeVisible({timeout: 20_000});
  await expect(page.getByTestId('chat-composer-input')).toBeVisible();
  // The first boot overlay can mount just after the shell paints.
  await page.waitForTimeout(1_000);
  await page
    .locator('.honeycomb-waiting-overlay')
    .waitFor({state: 'hidden', timeout: 20_000})
    .catch(() => {});
}

async function cancelSession(
  request: APIRequestContext,
  headers: Record<string, string>,
  sessionId: string
) {
  const response = await request.post(`/wunder/chat/sessions/${sessionId}/cancel`, {
    headers,
    failOnStatusCode: false,
    timeout: 20_000
  });
  expect(response.ok(), `cancel ${sessionId}: ${response.status()}`).toBe(true);
}

test('capacity queue: 1/2/3 ranks, refresh, live advance and dequeue', async ({
  page,
  context,
  request
}, testInfo) => {
  test.setTimeout(120_000);
  const observed: Json = {};
  const pageErrors: string[] = [];
  page.on('pageerror', error => pageErrors.push(error.message));

  await page.goto('/login');
  await page.locator('input[autocomplete="username"]').fill(USER);
  await page.locator('input[autocomplete="current-password"]').fill(PASSWORD);
  await page.locator('button[type="submit"]').click();
  await page.waitForURL('**/app/**');
  const token = await page.evaluate(() => String(window.localStorage.getItem('access_token') || ''));
  expect(token).toBeTruthy();
  const headers = authHeaders(token);

  // A is a real browser turn and owns the only execution slot.
  await openThread(page, THREAD_A);
  await page.getByTestId('chat-composer-input').fill('1');
  await expect(page.getByTestId('chat-composer-send')).toBeEnabled();
  await page.getByTestId('chat-composer-send').click();
  await expect(page.getByTestId('chat-composer-send')).toHaveAttribute('data-mode', 'stop', {
    timeout: 30_000
  });
  await expect
    .poll(async () => Boolean((await sessionDetail(request, headers, THREAD_A)).running), {
      timeout: 30_000,
      intervals: [250]
    })
    .toBe(true);

  // Three independent threads hit the one-slot server.
  const b = await sendMessage(request, headers, THREAD_B, 'Fixture capacity B', `queue-real-b-${Date.now()}`);
  const c = await sendMessage(request, headers, THREAD_C, 'Fixture capacity C', `queue-real-c-${Date.now()}`);
  const d = await sendMessage(request, headers, THREAD_D, 'Fixture capacity D', `queue-real-d-${Date.now()}`);
  expect([b.status, c.status, d.status]).toEqual([202, 202, 202]);
  observed.initial_post = {
    status: [b.status, c.status, d.status],
    ms: [b.ms, c.ms, d.ms],
    wait_ahead: [b.data.wait_ahead, c.data.wait_ahead, d.data.wait_ahead],
    queue_ahead: [b.data.queue_ahead, c.data.queue_ahead, d.data.queue_ahead],
    active_ahead: [b.data.active_ahead, c.data.active_ahead, d.data.active_ahead],
    queue_total: [b.data.queue_total, c.data.queue_total, d.data.queue_total]
  };

  // wait_ahead = queue_ahead + active_ahead; the first capacity waiter is 1.
  expect(b.data.queue_ahead).toBe(0);
  expect(b.data.active_ahead).toBe(1);
  expect(b.data.wait_ahead).toBe(1);
  expect(c.data.queue_ahead).toBe(1);
  expect(c.data.wait_ahead).toBe(2);
  expect(d.data.queue_ahead).toBe(2);
  expect(d.data.wait_ahead).toBe(3);

  const queueC = await sessionQueue(request, headers, THREAD_C);
  expect(queueC.total).toBe(1);
  expect(queueC.items?.[0]?.wait_reason).toBe('capacity');
  expect(queueC.items?.[0]?.wait_ahead).toBe(2);

  // The session detail must expose the same queue state as the queue endpoint,
  // so a reopened thread can rebuild the bubble without a live frame.
  const detailC = await sessionDetail(request, headers, THREAD_C);
  observed.detail_c = {
    running: detailC.running,
    queued: detailC.queued,
    wait_ahead: queuedWaitAhead(detailC)
  };
  expect(detailC.running, 'capacity wait is not a running turn').toBe(false);
  expect(detailC.queued).toBe(true);
  expect(queuedWaitAhead(detailC)).toBe(2);

  const pageB = await context.newPage();
  const pageC = await context.newPage();
  const pageD = await context.newPage();
  pageB.on('pageerror', error => pageErrors.push(`B: ${error.message}`));
  pageC.on('pageerror', error => pageErrors.push(`C: ${error.message}`));
  pageD.on('pageerror', error => pageErrors.push(`D: ${error.message}`));

  await openThread(pageB, THREAD_B);
  await expectBubbleRank(pageB, 'Fixture capacity B', 1);
  await openThread(pageC, THREAD_C);
  await expectBubbleRank(pageC, 'Fixture capacity C', 2);
  const directoryRank = pageC.locator('.mz-thread-select[data-thread-title="Queue thread C"] .mz-thread-queue');
  await expect(directoryRank).toHaveText('前方 2 个');
  await pageC.screenshot({path: testInfo.outputPath('queue-real-c-2.png'), fullPage: false});
  await openThread(pageD, THREAD_D);
  await expectBubbleRank(pageD, 'Fixture capacity D', 3);

  // Refresh rebuilds the rank from the durable queue record.
  await pageC.reload();
  await expectBubbleRank(pageC, 'Fixture capacity C', 2);
  observed.refresh_rank = 2;

  // Release the blocking turn early; the same open C bubble must move 2 -> 1
  // without reload, and D must follow 3 -> 2.
  const cTurnKey = await bubble(pageC, 'Fixture capacity C').getAttribute('data-root-turn-id');
  expect(cTurnKey).toBeTruthy();
  await cancelSession(request, headers, THREAD_A);
  await expect.poll(async () => queueWaitAhead(request, headers, THREAD_C), {
    timeout: 30_000,
    intervals: [250]
  }).toBe(1);
  await expectBubbleRank(pageC, 'Fixture capacity C', 1);
  expect(await bubble(pageC, 'Fixture capacity C').getAttribute('data-root-turn-id')).toBe(cTurnKey);
  await expect(directoryRank).toHaveText('前方 1 个');
  await pageC.screenshot({path: testInfo.outputPath('queue-real-c-1-live.png'), fullPage: false});
  observed.live_advance_c = 1;

  // B leaves the capacity queue and starts executing; C/D move up.
  await expect.poll(async () => (await sessionQueue(request, headers, THREAD_B)).total, {
    timeout: 30_000,
    intervals: [250]
  }).toBe(0);
  await expect
    .poll(async () =>
      (await sessionDetail(request, headers, THREAD_B)).transcript?.some(
        (item: Json) => item.role === 'user' && item.content === 'Fixture capacity B'
      ),
      {timeout: 30_000, intervals: [250]}
    )
    .toBe(true);
  await expect(pageB.getByTestId('messenger-message-list')).not.toContainText('前方还有', {
    timeout: 20_000
  });
  await expect.poll(async () => queueWaitAhead(request, headers, THREAD_D), {
    timeout: 30_000,
    intervals: [250]
  }).toBe(2);
  await expectBubbleRank(pageD, 'Fixture capacity D', 2);
  observed.dequeued_b = true;
  observed.live_advance_d = 2;

  await cancelSession(request, headers, THREAD_B);
  await cancelSession(request, headers, THREAD_C);
  await cancelSession(request, headers, THREAD_D);
  for (const thread of [THREAD_B, THREAD_C, THREAD_D]) {
    await expect.poll(async () => (await sessionQueue(request, headers, thread)).total, {
      timeout: 20_000,
      intervals: [250]
    }).toBe(0);
  }
  observed.cleanup_empty = true;
  observed.page_errors = pageErrors;

  console.log(`QUEUE_REAL ${JSON.stringify(observed)}`);
  expect(pageErrors).toEqual([]);
});
