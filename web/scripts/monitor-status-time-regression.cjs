// Run: node web/scripts/monitor-status-time-regression.cjs. Only synthetic monitor rows.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { chromium } = require('playwright');

(async () => {
  const root = path.resolve(__dirname, '..');
  const origin = 'http://monitor.test';
  const now = Date.now();
  const iso = (ms) => new Date(ms).toISOString();
  const rows = [
    { session_id: 'r-run', status: 'running', consumed_tokens: 10 },
    { session_id: 'r-wait', status: 'waiting', consumed_tokens: 20 },
    { session_id: 'r-queue', status: 'queued', consumed_tokens: 30 },
    { session_id: 'r-done', status: 'finished', consumed_tokens: 40 },
    { session_id: 'r-old', status: 'finished', consumed_tokens: 999 },
  ].map((row, index) => ({
    ...row,
    user_id: 'sample',
    question: row.session_id,
    start_time: iso(index === 4 ? now - 5 * 3600 * 1000 : now - 10 * 60 * 1000),
    updated_time: iso(index === 4 ? now - 5 * 3600 * 1000 : now - 10 * 60 * 1000),
  }));
  const index = fs.readFileSync(path.join(root, 'index.html'), 'utf8').split('<script src="./third/echarts/')[0];
  const browser = await chromium.launch({ headless: true, executablePath: process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH });
  try {
    const page = await browser.newPage({ locale: 'zh-CN' });
    const errors = [];
    const monitorRequests = [];
    page.on('pageerror', (e) => errors.push(e.message));
    await page.route('**/*', async (route) => {
      const url = new URL(route.request().url());
      if (url.origin !== origin) return route.abort();
      if (url.pathname === '/') return route.fulfill({ contentType: 'text/html', body: index });
      if (url.pathname === '/wunder/admin/monitor') {
        monitorRequests.push(url);
        return route.fulfill({ json: { sessions: rows, service: {} } });
      }
      if (!url.pathname.endsWith('.js')) return route.fulfill({ status: 204 });
      const file = path.resolve(root, '.' + url.pathname);
      if (!file.startsWith(root + path.sep)) return route.abort();
      return route.fulfill({ path: file, contentType: 'text/javascript' });
    });
    await page.goto(origin);
    await page.evaluate(async () => {
      window.chartOptions = [];
      window.echarts = { init: () => ({ on() {}, off() {}, resize() {}, setOption(option) { window.chartOptions.push(option); } }) };
      const monitor = await import('/modules/monitor.js');
      monitor.initMonitorPanel();
      window.refreshRows = (opts) => monitor.loadMonitorData(opts);
      await window.refreshRows();
    });
    assert.equal(await page.locator('#monitorTableBody tr').count(), 4, 'default 3h window hides the 5h-old row');
    const labels = await page.locator('#monitorTableBody .monitor-status').allTextContents();
    assert(labels.includes('运行中') && labels.includes('等待回答') && labels.includes('排队中'));

    // Active means running/cancelling only; waiting remains its own filter.
    await page.selectOption('#monitorStatusFilter', 'active');
    assert.deepEqual(await page.locator('#monitorTableBody .monitor-status').allTextContents(), ['运行中']);
    await page.selectOption('#monitorStatusFilter', 'waiting');
    assert.deepEqual(await page.locator('#monitorTableBody .monitor-status').allTextContents(), ['等待回答']);
    const waitingRow = page.locator('#monitorTableBody tr').first();
    assert.equal(await waitingRow.locator('td').nth(6).locator('button').first().textContent(), '终止');
    await page.selectOption('#monitorStatusFilter', 'all');

    const fmt = (ms) => {
      const d = new Date(ms);
      const pad = (v) => String(v).padStart(2, '0');
      return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:${pad(d.getMinutes())}`;
    };
    await page.evaluate(({ start, end }) => {
      const toggle = document.getElementById('monitorTimeFilterToggle');
      const startInput = document.getElementById('monitorTimeStart');
      const endInput = document.getElementById('monitorTimeEnd');
      toggle.checked = true;
      startInput.value = start;
      endInput.value = end;
      toggle.dispatchEvent(new Event('change'));
    }, { start: fmt(now - 50 * 60 * 1000), end: fmt(now + 5 * 60 * 1000) });
    await page.waitForFunction(() => {
      const line = window.chartOptions.filter((item) => item?.series?.[0]?.type === 'line').pop();
      return line && line.series[0].data.reduce((a, b) => a + b, 0) === 100;
    });
    assert.equal(await page.locator('#monitorTableBody tr').count(), 4);
    const pageInfo = await page.locator('#monitorActivePageInfo').textContent();
    assert(pageInfo.includes('4'), pageInfo);

    // Thread management uses sessions mode and must show every thread
    // regardless of the monitor time window configured above.
    await page.evaluate(() => window.refreshRows({ mode: 'sessions' }));
    assert.equal(await page.locator('#monitorTableBody tr').count(), 5, 'sessions mode shows the full thread list');
    const lastRequest = monitorRequests[monitorRequests.length - 1];
    assert.equal(lastRequest.searchParams.get('active_only'), 'false');
    assert.equal(lastRequest.searchParams.has('tool_hours'), false);
    assert.equal(lastRequest.searchParams.has('start_time'), false);
    assert.equal(lastRequest.searchParams.has('end_time'), false);
    assert.deepEqual(errors, []);
    console.log('PASS: monitor time window applies to table/pagination/token trend; active excludes waiting; waiting stays separate and cancellable');
  } finally {
    await browser.close();
  }
})().catch((error) => { console.error(error); process.exitCode = 1; });
