// Real Vue render check for the cloud context card.
//
// It mounts the actual ContextWindowCard / ContextPartDetail / ContextItemDetail
// components through the Vite harness, mocks the existing context_window HTTP
// endpoints, and asserts what a reader sees:
//   * one full-width treemap, no `.cx-panel` column or banner;
//   * the compaction is an ordinary tile whose source/result open on click;
//   * a pure-call turn stays folded (no argument request, no argument DOM);
//   * each call row is `tool_name #N`, opens its own arguments, and only an
//     unmatched row says 无对应结果.
//
// Screenshots land in temp/context-call-check/cloud-{map,folded,expanded}.png.
import { mkdirSync, writeFileSync } from 'node:fs';
import { createHash } from 'node:crypto';
import crypto from 'node:crypto';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

import { chromium } from 'playwright';

// Vite 7 calls crypto.hash(), which only Node >= 20.12 ships. The local runtime
// is older; derive it from createHash so the harness runs on the same node the
// rest of the frontend scripts use.
if (typeof crypto.hash !== 'function') {
  crypto.hash = (algorithm, data, outputEncoding) =>
    createHash(algorithm).update(data).digest(outputEncoding);
}

const { createServer } = await import('vite');

const scriptDir = dirname(fileURLToPath(import.meta.url));
const frontendRoot = resolve(scriptDir, '..');
const repoRoot = resolve(frontendRoot, '..');
const outputDir = resolve(repoRoot, 'temp', 'context-call-check');
const fixtureDir = resolve(outputDir, 'fixtures');
const port = Number(process.env.CONTEXT_WINDOW_RENDER_PORT || 4319);
const browserPath =
  process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE || '/home/sjxx/.wunder/opt/browser/chrome-linux64/chrome';

mkdirSync(fixtureDir, { recursive: true });

const writeFixture = (name, payload) =>
  writeFileSync(resolve(fixtureDir, name), `${JSON.stringify(payload, null, 2)}\n`, 'utf8');

const mapSnapshot = {
  data: {
    model: 'example-model',
    provider: 'example-provider',
    window: 200_000,
    measured: true,
    turns: 4,
    parts: [
      {
        kind: 'system',
        tokens: 18_000,
        items: [{ tag: 'prompt', name: '', count: 1, tokens: 18_000, order: 0 }]
      },
      {
        kind: 'tools',
        tokens: 12_000,
        items: [{ tag: 'tool', name: 'read_file', count: 1, tokens: 12_000, order: 0 }]
      },
      {
        kind: 'results',
        tokens: 9_000,
        items: [{ tag: 'result', name: 'read_file', count: 1, tokens: 9_000, order: 1 }]
      },
      {
        kind: 'chat',
        tokens: 16_000,
        items: [{ tag: 'turn', name: '', count: 1, tokens: 16_000, order: 1 }]
      },
      {
        kind: 'compaction',
        tokens: 5_200,
        items: [{ tag: 'summary', name: '', count: 1, tokens: 5_200, order: 2 }]
      }
    ],
    compaction_display: {
      before_tokens: 120_000,
      after_estimate_tokens: 21_000,
      source_users: 12,
      source_assistants: -1,
      source_tools: 7,
      source_preview: '三份季度报告已通过工具读取',
      summary_preview: '已保留目标、约束和三次工具调用结果。',
      has_summary: true
    }
  }
};

const callsSnapshot = {
  data: {
    model: 'example-model',
    provider: 'example-provider',
    window: 200_000,
    measured: true,
    turns: 1,
    parts: [
      {
        kind: 'system',
        tokens: 18_000,
        items: [{ tag: 'prompt', name: '', count: 1, tokens: 18_000, order: 0 }]
      },
      {
        kind: 'tools',
        tokens: 12_000,
        items: [{ tag: 'tool', name: 'read_file', count: 1, tokens: 12_000, order: 0 }]
      },
      {
        kind: 'results',
        tokens: 6_500,
        items: [
          { tag: 'result', name: 'read_file', count: 1, tokens: 4_000, order: 1 },
          { tag: 'result', name: 'read_file', count: 2, tokens: 2_500, order: 2 }
        ]
      },
      {
        kind: 'chat',
        tokens: 26_000,
        items: [{ tag: 'turn', name: '', count: 1, tokens: 26_000, order: 1 }]
      }
    ]
  }
};

// The offsets are in the same UTF-8 byte unit as the engine's message boundaries.
const firstText = '请核对样本数据。';
const itemDetail = { data: {
  text: firstText + '\n\n记录已核对。',
  calls: [
    { name:'read_file',count:1,key:'req-a:1',matched:true,kind:'call',text_offset:Buffer.byteLength(firstText) },
    { name:'read_file',count:2,key:'req-a:2',matched:true,kind:'call',text_offset:Buffer.byteLength(firstText) },
    { name:'search_content',count:1,key:'req-a:3',matched:false,kind:'call',text_offset:Buffer.byteLength(firstText) },
    { name:'',count:0,key:'req-a:tool_response',matched:false,kind:'tool_response',text_offset:Buffer.byteLength(firstText) },
    { name:'',count:0,key:'req-a:thinking',matched:false,kind:'thinking',text_offset:Buffer.byteLength(firstText) }
  ]
}};
const callText = {
  'req-a:1':'{\"path\":\"first.txt\"}', 'req-a:2':'{\"path\":\"second.txt\"}', 'req-a:3':'{\"query\":\"未回答的检索\"}',
  'req-a:tool_response':'tool_response: {\"kind\":\"completion\",\"message\":\"回执原文\"}', 'req-a:thinking':'本次核对过程'
};

const summaryText = {
  data: {
    text: '压缩摘要\n\n目标：把第三季度发布计划整理成可执行清单，并保留仍然有效的约束。\n\n保留的事实：\n1. 发布窗口定在两周后，灰度范围先覆盖一个内部租户。\n2. 两次工具调用失败，原因分别是权限不足和接口返回字段缺失。\n3. 风险清单还剩三项待确认：回滚脚本、通知模板、值班交接。'
  }
};

writeFixture('context-window-map.json', mapSnapshot);
writeFixture('context-window-calls.json', callsSnapshot);
writeFixture('context-window-item-detail.json', itemDetail);
writeFixture('context-window-call-text.json', callText);
writeFixture('context-window-summary.json', summaryText);

const server = await createServer({
  root: frontendRoot,
  server: { host: '127.0.0.1', port, strictPort: true },
  logLevel: 'error'
});
await server.listen();

const baseUrl = `http://127.0.0.1:${port}`;
const browser = await chromium.launch({ headless: true, executablePath: browserPath });

const failures = [];
const results = {};
const check = (ok, message) => {
  if (!ok) failures.push(message);
};
const sleep = (ms) => new Promise((done) => setTimeout(done, ms));

const json = (payload) => ({
  status: 200,
  contentType: 'application/json',
  body: JSON.stringify(payload)
});

const contextCalls = [];
const httpLog = [];

async function attachRoutes(page, options = {}) {
  page.on('request', (request) => {
    if (request.url().includes('/context_window')) {
      httpLog.push({ page: page.__name, url: request.url() });
    }
  });
  page.on('requestfailed', (request) => {
    if (request.url().includes('/context_window')) {
      httpLog.push({ page: page.__name, failed: request.url() });
    }
  });
  await page.route('**/wunder/chat/sessions/**', async (route) => {
    const url = new URL(route.request().url());
    const path = url.pathname;
    if (path.endsWith('/context_window/compaction_summary')) {
      await route.fulfill(json(summaryText));
      return;
    }
    if (path.endsWith('/context_window/item_detail')) {
      await route.fulfill(json(itemDetail));
      return;
    }
    if (path.endsWith('/context_window/call_text')) {
      const key = url.searchParams.get('key') || '';
      contextCalls.push({ page: page.__name, key, at: Date.now() });
      // One deliberately slow key so a stale response could paint the wrong row.
      if (options.slowKeys?.includes(key)) await sleep(700);
      const text = callText[key];
      await route.fulfill(text ? json({ data: { text } }) : { status: 404, body: '{}' });
      return;
    }
    if (path.endsWith('/context_window/text')) {
      await route.fulfill(json(summaryText));
      return;
    }
    if (path.endsWith('/context_window')) {
      if (path.includes('fixture-calls')) {
        await route.fulfill(json(callsSnapshot));
        return;
      }
      await route.fulfill(json(mapSnapshot));
      return;
    }
    await route.fulfill({ status: 404, contentType: 'application/json', body: '{}' });
  });
}

async function openCard(page, session) {
  await page.goto(`${baseUrl}/scripts/context-window-render.html?session=${session}`, {
    waitUntil: 'networkidle'
  });
  await page.waitForSelector('.cx-map', { timeout: 30000 });
  // ResizeObserver -> tile layout runs on the next frames.
  await page.waitForFunction(() => document.querySelectorAll('.cx-tile').length > 2, null, {
    timeout: 10000
  });
  await sleep(350);
}

const rectOf = (element) => {
  if (!element) return null;
  const box = element.getBoundingClientRect();
  return {
    left: Math.round(box.left),
    top: Math.round(box.top),
    width: Math.round(box.width),
    height: Math.round(box.height),
    right: Math.round(box.right),
    bottom: Math.round(box.bottom)
  };
};

const readCardMetrics = (page) =>
  page.evaluate(() => {
    const card = document.querySelector('.cx-card');
    const map = document.querySelector('.cx-map');
    const style = card ? getComputedStyle(card) : null;
    const contentWidth =
      card && style
        ? Math.round(card.clientWidth - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight))
        : 0;
    const rect = (element) => {
      if (!element) return null;
      const box = element.getBoundingClientRect();
      return {
        left: Math.round(box.left),
        top: Math.round(box.top),
        width: Math.round(box.width),
        height: Math.round(box.height),
        right: Math.round(box.right),
        bottom: Math.round(box.bottom)
      };
    };
    return {
      contentWidth,
      map: rect(map),
      panels: document.querySelectorAll('.cx-panel').length,
      canvases: document.querySelectorAll('.cx-canvas').length,
      tiles: [...document.querySelectorAll('.cx-tile')].map((node) => ({
        text: (node.textContent || '').replace(/\s+/g, ' ').trim(),
        title: node.getAttribute('title') || '',
        rect: rect(node)
      })),
      legend: [...document.querySelectorAll('.cx-legend-row')].map((node) => ({
        text: (node.textContent || '').replace(/\s+/g, ' ').trim(),
        compaction: node.classList.contains('is-compaction')
      })),
      note: (document.querySelector('.cx-note')?.textContent || '').replace(/\s+/g, ' ').trim(),
      headText: (document.querySelector('.cx-head')?.textContent || '').replace(/\s+/g, ' ').trim(),
      noteLinks: document.querySelectorAll('.cx-note-link').length
    };
  });

try {
  // ---- 1. The map ---------------------------------------------------------
  const mapPage = await browser.newPage({ viewport: { width: 1280, height: 860 } });
  mapPage.__name = 'map';
  mapPage.on('pageerror', (error) => failures.push(`map pageerror: ${error.message}`));
  await attachRoutes(mapPage);
  await openCard(mapPage, 'fixture-map');

  const metrics = await readCardMetrics(mapPage);
  results.map = metrics;

  check(metrics.panels === 0, 'the card must not render a cx-panel column');
  check(metrics.canvases === 0, 'the card must not render a cx-canvas shell');
  check(
    !metrics.headText.includes('已压缩'),
    `the header must not bring back a compaction badge, got "${metrics.headText}"`
  );
  check(Boolean(metrics.map), 'the treemap must be present');
  if (metrics.map) {
    check(
      Math.abs(metrics.map.width - metrics.contentWidth) <= 1,
      `map width ${metrics.map.width} must equal the card content width ${metrics.contentWidth}`
    );
    check(metrics.map.width > 600, `map must keep a normal full width, got ${metrics.map.width}`);
  }

  const compactionTile = metrics.tiles.find((tile) => tile.title === '查看本次压缩结果全文');
  check(Boolean(compactionTile), 'the compaction must be an ordinary tile in the map');
  if (compactionTile) {
    check(
      compactionTile.rect.width >= 40 && compactionTile.rect.height >= 24,
      `compaction tile must keep a real share, got ${compactionTile.rect.width}x${compactionTile.rect.height}`
    );
    check(
      compactionTile.text.startsWith('压缩') && compactionTile.text.includes('已保留目标'),
      `compaction tile must read as a normal part tile, got "${compactionTile.text}"`
    );
    check(
      !metrics.legend.some((row) => row.compaction && row.text === ''),
      'the compaction legend row must stay labelled'
    );
  }
  check(
    metrics.legend.some((row) => row.compaction),
    'the original legend must keep the compaction row'
  );

  await mapPage.screenshot({ path: resolve(outputDir, 'cloud-map.png'), fullPage: false });

  await mapPage.click('.cx-tile[title="查看本次压缩结果全文"]');
  await mapPage.waitForSelector('.cx-cmp-text', { timeout: 10000 });
  const sheet = await mapPage.evaluate(() => ({
    source: (document.querySelector('.cx-cmp-source-text')?.textContent || '').trim(),
    text: (document.querySelector('.cx-cmp-text')?.textContent || '').trim(),
    title: (document.querySelector('.cx-cmp-title')?.textContent || '').trim(),
    panels: document.querySelectorAll('.cx-panel').length
  }));
  results.compactionSheet = sheet;
  check(sheet.source.includes('三份季度报告'), 'the sheet must show the compaction source');
  check(sheet.text.includes('保留的事实'), 'the sheet must show the real compaction result');
  check(sheet.panels === 0, 'opening the sheet must not create a side panel');
  await mapPage.click('.cx-cmp-close');
  await mapPage.waitForSelector('.cx-cmp-text', { state: 'detached', timeout: 10000 });

  // The original legend row opens the same source/result sheet.
  await mapPage.click('.cx-legend-row.is-compaction');
  await mapPage.waitForSelector('.cx-cmp-text', { timeout: 10000 });
  results.compactionViaLegend = await mapPage.evaluate(
    () => (document.querySelector('.cx-cmp-text')?.textContent || '').includes('保留的事实')
  );
  check(results.compactionViaLegend === true, 'the compaction legend row must open the source/result');
  await mapPage.click('.cx-cmp-close');
  await mapPage.close();

  // ---- 2. Folded calls (item tile entry) ---------------------------------
  const foldedPage = await browser.newPage({ viewport: { width: 1280, height: 860 } });
  foldedPage.__name = 'folded';
  foldedPage.on('pageerror', (error) => failures.push(`folded pageerror: ${error.message}`));
  await attachRoutes(foldedPage);
  await openCard(foldedPage, 'fixture-calls');

  const foldedCard = await readCardMetrics(foldedPage);
  results.foldedCard = foldedCard;
  check(foldedCard.panels === 0, 'the calls card must not render a cx-panel column');
  check(
    Boolean(foldedCard.map) && Math.abs(foldedCard.map.width - foldedCard.contentWidth) <= 1,
    'the calls map must keep the card width'
  );

  const callsBefore = contextCalls.length;
  await foldedPage.click('.cx-tile[title="第 1 轮"]');
  await foldedPage.waitForSelector('.cx-calls', { timeout: 10000 });
  await sleep(250);

  const folded = await foldedPage.evaluate(() => ({
    labels: [...document.querySelectorAll('.cx-call-label')].map((node) =>
      (node.textContent || '').trim()
    ),
    rows: document.querySelectorAll('.cx-call-row').length,
    bodies: document.querySelectorAll('.cx-call-body').length,
    texts: document.querySelectorAll('.cx-call-text').length,
    badges: [...document.querySelectorAll('.cx-call-badge')].map((node) =>
      (node.textContent || '').trim()
    ),
    expanded: [...document.querySelectorAll('.cx-call-row')].map(
      (node) => node.getAttribute('aria-expanded')
    ),
    itemTitle: (document.querySelector('.cx-detail-title')?.textContent || '').trim()
  }));
  results.folded = folded;
  check(
    JSON.stringify(folded.labels) ===
      JSON.stringify(['read_file #1', 'read_file #2', 'search_content #1', '工具回执', '思考']),
    `call rows must read tool_name #N, got ${JSON.stringify(folded.labels)}`
  );
  check(folded.rows === 5, `every call keeps one row, got ${folded.rows}`);
  check(folded.bodies === 0 && folded.texts === 0, 'folded calls must render no argument DOM');
  check(
    folded.expanded.every((value) => value === 'false'),
    'every call row must start collapsed'
  );
  check(
    JSON.stringify(folded.badges) === JSON.stringify(['无对应结果']),
    `only the unmatched row may say 无对应结果, got ${JSON.stringify(folded.badges)}`
  );
  check(
    contextCalls.length === callsBefore,
    'opening a call list must not request any call arguments'
  );

  const order = await foldedPage.locator('.cx-timeline-prose,.cx-call-label').allTextContents();
  check(JSON.stringify(order.map(x=>x.trim())) === JSON.stringify([firstText,...folded.labels,'记录已核对。']), 'prose and collapsed rows must follow the request timeline');
  for(const kind of ['thinking','tool_response']) {
    const row = foldedPage.locator(`[data-call-key="req-a:${kind}"]`); await row.click();
    await foldedPage.waitForFunction(text => document.querySelector('.cx-call-text')?.textContent === text,callText[`req-a:${kind}`]);
    await row.click();
  }
  await foldedPage.screenshot({ path: resolve(outputDir, 'cloud-folded.png'), fullPage: false });

  // The item sheet forwards the same toggle: its rows really open arguments.
  const itemRows = foldedPage.locator('.cx-call-row');
  await itemRows.nth(1).click();
  await foldedPage.waitForSelector('.cx-call-text', { timeout: 10000 });
  const itemCallText = await foldedPage.locator('.cx-call-text').innerText();
  results.itemCall = itemCallText;
  check(
    itemCallText.includes('second.txt'),
    `the item sheet must open its own call arguments, got ${itemCallText}`
  );
  await itemRows.nth(1).click();
  await foldedPage.waitForSelector('.cx-call-text', { state: 'detached', timeout: 10000 });
  await foldedPage.close();

  // ---- 3. Expanded calls (part row entry) --------------------------------
  const expandedPage = await browser.newPage({ viewport: { width: 1280, height: 860 } });
  expandedPage.__name = 'expanded';
  expandedPage.on('pageerror', (error) => failures.push(`expanded pageerror: ${error.message}`));
  await attachRoutes(expandedPage, { slowKeys: ['req-a:1'] });
  await openCard(expandedPage, 'fixture-calls');

  await expandedPage.click('.cx-legend-row:has-text("会话")');
  await expandedPage.waitForSelector('.cx-detail-card--part', { timeout: 10000 });
  await expandedPage.click('.cx-part-row-main');
  await expandedPage.waitForSelector('.cx-calls', { timeout: 10000 });
  await sleep(200);

  const partEntry = await expandedPage.evaluate(() => ({
    rows: document.querySelectorAll('.cx-call-row').length,
    labels: [...document.querySelectorAll('.cx-call-label')].map((node) =>
      (node.textContent || '').trim()
    )
  }));
  results.partEntry = partEntry;
  check(partEntry.rows === 5, 'the part row entry must list the same three calls');
  check(
    partEntry.labels[1] === 'read_file #2',
    'the part row entry must keep the #N labels'
  );

  // Click #1 (slow) then #2 at once: the late answer must not paint row #1.
  const rows = expandedPage.locator('.cx-call-row');
  await rows.nth(0).click();
  await sleep(60);
  await rows.nth(1).click();
  await expandedPage.waitForSelector('.cx-call-text', { timeout: 10000 });
  await sleep(900);
  const race = await expandedPage.evaluate(() => ({
    text: (document.querySelector('.cx-call-text')?.textContent || '').trim(),
    bodies: document.querySelectorAll('.cx-call-body').length,
    expanded: [...document.querySelectorAll('.cx-call-row')].map(
      (node) => node.getAttribute('aria-expanded')
    ),
    page: document.body.innerText
  }));
  results.race = { text: race.text, bodies: race.bodies, expanded: race.expanded };
  check(race.text.includes('second.txt'), `row #2 must show its own arguments, got ${race.text}`);
  check(!race.page.includes('first.txt'), 'a stale answer must never paint another row');
  check(race.bodies === 1, 'only one call may stay open');
  check(
    race.expanded[1] === 'true' && race.expanded[0] === 'false',
    'the open row must be #2 only'
  );

  // Collapse #2: the argument DOM and its request state are gone.
  await rows.nth(1).click();
  await sleep(150);
  const collapsed = await expandedPage.evaluate(() => ({
    texts: document.querySelectorAll('.cx-call-text').length,
    bodies: document.querySelectorAll('.cx-call-body').length
  }));
  results.collapsed = collapsed;
  check(collapsed.texts === 0 && collapsed.bodies === 0, 'collapsing a call must drop its arguments');

  // #1 opens its own arguments.
  await rows.nth(0).click();
  await expandedPage.waitForSelector('.cx-call-text', { timeout: 10000 });
  const firstCallText = await expandedPage.locator('.cx-call-text').innerText();
  results.firstCall = firstCallText;
  check(firstCallText.includes('first.txt'), `row #1 must show first.txt, got ${firstCallText}`);
  await rows.nth(0).click();
  await sleep(150);

  // The unmatched row opens its own arguments and still says 无对应结果.
  await rows.nth(2).click();
  await expandedPage.waitForSelector('.cx-call-text', { timeout: 10000 });
  const unmatched = await expandedPage.evaluate(() => ({
    text: (document.querySelector('.cx-call-text')?.textContent || '').trim(),
    badge: (document.querySelectorAll('.cx-call-row')[2]?.querySelector('.cx-call-badge')?.textContent || '').trim(),
    expanded: document.querySelectorAll('.cx-call-row')[2]?.getAttribute('aria-expanded')
  }));
  results.unmatched = unmatched;
  check(unmatched.text.includes('未回答的检索'), 'an unmatched call must open its own arguments');
  check(unmatched.badge === '无对应结果', 'an unmatched call must keep the 无对应结果 hint');
  check(unmatched.expanded === 'true', 'the unmatched row must expand like any other row');

  await rows.nth(2).click();
  await sleep(150);
  await rows.nth(1).click();
  await expandedPage.waitForSelector('.cx-call-text', { timeout: 10000 });
  await sleep(200);
  await expandedPage.screenshot({ path: resolve(outputDir, 'cloud-expanded.png'), fullPage: false });

  // The #N numbering matches the result rows of the same request.
  await expandedPage.click('.cx-detail-close');
  await expandedPage.waitForSelector('.cx-detail-card--part', { state: 'detached', timeout: 10000 });
  await expandedPage.click('.cx-legend-row:has-text("结果")');
  await expandedPage.waitForSelector('.cx-detail-card--part', { timeout: 10000 });
  const resultRows = await expandedPage.evaluate(() =>
    [...document.querySelectorAll('.cx-part-row-label')].map((node) => (node.textContent || '').trim())
  );
  results.resultRows = resultRows;
  check(
    resultRows.includes('read_file · 结果 #1') && resultRows.includes('read_file · 结果 #2'),
    `result rows must carry the same #N labels, got ${JSON.stringify(resultRows)}`
  );
  await expandedPage.close();

  // ---- 4. Just compacted, no measurement yet -------------------------------
  const stalePage = await browser.newPage({ viewport: { width: 1280, height: 860 } });
  stalePage.__name = 'stale';
  stalePage.on('pageerror', (error) => failures.push(`stale pageerror: ${error.message}`));
  await attachRoutes(stalePage);
  await stalePage.goto(
    `${baseUrl}/scripts/context-window-render.html?session=fixture-map&compacted=1&observed=0`,
    { waitUntil: 'networkidle' }
  );
  await stalePage.waitForSelector('.cx-note', { timeout: 30000 });
  await sleep(300);
  const stale = await stalePage.evaluate(() => {
    const note = document.querySelector('.cx-note');
    const link = document.querySelector('.cx-note-link');
    const noteRect = note ? note.getBoundingClientRect() : null;
    return {
      noteText: (note?.textContent || '').replace(/\s+/g, ' ').trim(),
      linkText: (link?.textContent || '').trim(),
      noteHeight: noteRect ? Math.round(noteRect.height) : 0,
      maps: document.querySelectorAll('.cx-map').length,
      panels: document.querySelectorAll('.cx-panel').length,
      canvases: document.querySelectorAll('.cx-canvas').length
    };
  });
  results.stale = stale;
  check(stale.maps === 0, 'an unmeasured compaction must not draw the old map');
  check(stale.panels === 0 && stale.canvases === 0, 'an unmeasured compaction needs no block');
  check(stale.linkText.length > 0, 'an unmeasured compaction must offer a light detail entry');
  check(stale.noteHeight <= 40, `the light entry must stay one line, got ${stale.noteHeight}px`);
  await stalePage.click('.cx-note-link');
  await stalePage.waitForSelector('.cx-cmp-text', { timeout: 10000 });
  const staleDetail = await stalePage.evaluate(
    () => (document.querySelector('.cx-cmp-text')?.textContent || '').includes('保留的事实')
  );
  check(staleDetail === true, 'the light entry must open the compaction source/result');
  await stalePage.close();
} catch (error) {
  failures.push(`render check aborted: ${error?.message || error}`);
} finally {
  await browser.close();
  await server.close();
}

const report = {
  results,
  failures,
  callRequests: contextCalls.map(({ page, key }) => ({ page, key })),
  httpLog
};
console.log(JSON.stringify(report, null, 2));
if (failures.length) {
  process.exitCode = 1;
} else {
  console.log(`context card render check passed; screenshots in ${outputDir}`);
}
