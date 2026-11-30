// Run: node web/scripts/monitor-queue-regression.cjs. Only synthetic monitor rows.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { chromium } = require('playwright');

(async () => {
  const root = path.resolve(__dirname, '..');
  const origin = 'http://monitor.test';
  const now = new Date().toISOString();
  const rows = [
    { session_id: 'sample-b', status: 'queued', wait_ahead: 1, queue_ahead: 0 },
    { session_id: 'sample-c', status: 'queued', wait_ahead: 2, queue_ahead: 1 },
    { session_id: 'sample-w', status: 'waiting' }
  ].map(row => ({ ...row, user_id: 'sample', start_time: now, updated_time: now }));
  // Use the real markup and monitor module. Only the chart click and the API
  // response are controlled; neither login nor a live admin connection is needed.
  const index = fs.readFileSync(path.join(root, 'index.html'), 'utf8').split('<script src="./third/echarts/')[0];
  const browser = await chromium.launch({headless: true, executablePath: process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH});
  try {
    const page = await browser.newPage({ locale: 'zh-CN' });
    const errors = [];
    page.on('pageerror', e => errors.push(e.message));
    await page.route('**/*', async route => {
      const url = new URL(route.request().url());
      if (url.origin !== origin) return route.abort();
      if (url.pathname === '/') return route.fulfill({ contentType: 'text/html', body: index });
      if (url.pathname === '/wunder/admin/monitor') return route.fulfill({ json: {sessions: rows} });
      if (!url.pathname.endsWith('.js')) return route.fulfill({status: 204});
      const file = path.resolve(root, '.' + url.pathname);
      if (!file.startsWith(root + path.sep)) return route.abort();
      return route.fulfill({ path: file, contentType: 'text/javascript' });
    });
    await page.goto(origin);
    await page.evaluate(async () => {
      window.echarts = { init: () => ({
        on(event, cb) { if (event === 'click') window.clickSlice = cb; }, off() {}, resize() {}, setOption() {}
      }) };
      const monitor = await import('/modules/monitor.js');
      monitor.initMonitorPanel();
      window.refreshRows = () => monitor.loadMonitorData({mode: 'sessions'});
      await window.refreshRows();
      window.clickSlice({seriesType:'pie', name:'排队中', data:{statusKey:'queued'}});
    });
    const table = page.locator('#monitorTableBody .monitor-status');
    const modal = page.locator('#monitorStatusList .monitor-status');
    const ranked = ['排队中 · 前方 1 个', '排队中 · 前方 2 个'];
    assert.deepEqual(await table.allTextContents(), [...ranked, '等待回答']);
    assert.deepEqual(await modal.allTextContents(), ranked);
    rows[0].status = 'running'; rows[1].wait_ahead = 1;
    await page.evaluate(() => window.refreshRows());
    assert.deepEqual(await modal.allTextContents(), [ranked[0]]);
    assert.equal((await table.allTextContents()).filter(label => label.includes('前方')).length, 1);
    assert.deepEqual(errors, []);
    console.log('PASS: table and open queue dialog show 1/2 ahead, advance to 1, and omit input waits');
  } finally { await browser.close(); }
})().catch(error => { console.error(error); process.exitCode = 1; });
