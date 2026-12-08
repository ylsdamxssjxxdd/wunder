import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';

import {
  compactionPart,
  compactionSourceLabels,
  compactionSummaryItem,
  compactionTokenText,
  contextCallLabel,
  contextItemLabel,
  findListedItem,
  fmtK,
  hasContextData,
  layoutTiles,
  legendRows,
  normalizeCallEntries,
  normalizeCompactionDisplay,
  normalizeContextWindow,
  partDetailRows,
  splitCallTimeline,
  threadCompaction,
  tileTarget,
  type ContextWindowRecord
} from '../../src/components/chat/contextWindowView';

const t = (key: string, params: Record<string, unknown> = {}): string => {
  const table: Record<string, string> = {
    'chat.contextWindow.partSystem': '系统',
    'chat.contextWindow.partTools': '工具',
    'chat.contextWindow.partFiles': '图片',
    'chat.contextWindow.partResults': '结果',
    'chat.contextWindow.partChat': '会话',
    'chat.contextWindow.partCompaction': '压缩',
    'chat.contextWindow.compacted': '已压缩',
    'chat.contextWindow.itemSummary': '压缩摘要',
    'chat.contextWindow.itemContinuation': '续接',
    'chat.contextWindow.itemResumed': '续接工作',
    'chat.contextWindow.itemTool': '工具定义',
    'chat.contextWindow.itemResult': '结果',
    'chat.contextWindow.itemPrompt': '提示词',
    'chat.contextWindow.itemReminder': '提醒',
    'chat.contextWindow.itemOther': '内容',
    'chat.contextWindow.turn': '第 {count} 轮',
    'chat.contextWindow.image': '图片 ×{count}',
    'chat.contextWindow.free': '剩余',
    'chat.contextWindow.moreItems': '另外 {count} 项',
    'chat.contextWindow.compactionSourceUsers': '{count} 条用户',
    'chat.contextWindow.compactionSourceAssistants': '{count} 条助手',
    'chat.contextWindow.compactionSourceTools': '{count} 个工具',
    'chat.contextWindow.compactionTokensBoth': '压缩前实测 {before} → 估算后 {after}',
    'chat.contextWindow.compactionBefore': '压缩前实测 {before}',
    'chat.contextWindow.compactionAfterEstimate': '估算后 {after}',
    'chat.contextWindow.thinking': '思考',
    'chat.contextWindow.toolResponse': '工具回执',
    'chat.contextWindow.callFallbackName': '工具'
  };
  const template = table[key] ?? key;
  return Object.entries(params).reduce(
    (text, [name, value]) => text.split(`{${name}}`).join(String(value)),
    template
  );
};

const buildRecord = (parts: Array<Record<string, unknown>>): ContextWindowRecord =>
  normalizeContextWindow({
    model: 'test-model',
    provider: 'test-provider',
    window: 262_144,
    tokens: 8_621,
    measured: true,
    turns: 2,
    parts
  });

const sampleParts = (): Array<Record<string, unknown>> => [
  {
    kind: 'system',
    tokens: 3_422,
    items: [{ tag: 'prompt', name: '', count: 1, tokens: 3_422, order: 0 }]
  },
  {
    kind: 'tools',
    tokens: 5_003,
    items: Array.from({ length: 19 }, (_, index) => ({
      tag: 'tool',
      name: `tool${index}`,
      count: 1,
      tokens: 263,
      order: 0
    }))
  },
  {
    kind: 'results',
    tokens: 40,
    items: [{ tag: 'result', name: 'read_file', count: 1, tokens: 40, order: 2 }]
  },
  {
    kind: 'chat',
    tokens: 196,
    items: [
      { tag: 'turn', name: '', count: 1, tokens: 188, order: 1 },
      { tag: 'turn', name: '', count: 2, tokens: 8, order: 3 }
    ]
  }
];

test('legend fills all five parts; missing parts read 0 instead of disappearing', () => {
  const record = buildRecord([
    { kind: 'system', tokens: 3_422, items: [] },
    { kind: 'chat', tokens: 196, items: [] }
  ]);
  const legend = legendRows(record, t);
  assert.equal(legend.length, 5);
  assert.deepEqual(
    legend.map((entry) => entry.kind),
    ['system', 'tools', 'files', 'results', 'chat']
  );
  const tools = legend.find((entry) => entry.slot === 2);
  assert.equal(tools?.tokens, 0);
});

test('compaction is a sixth row only when the request carried a checkpoint', () => {
  const without = buildRecord([
    { kind: 'system', tokens: 3_422, items: [] },
    { kind: 'chat', tokens: 196, items: [] }
  ]);
  assert.equal(legendRows(without, t).length, 5);
  assert.equal(legendRows(without, t).some((row) => row.kind === 'compaction'), false);
  const emptyMap = layoutTiles(without, 880, 300);
  assert.equal(emptyMap.tiles.some((tile) => tile.slot === 6), false);

  const withCompaction = buildRecord([
    { kind: 'system', tokens: 3_422, items: [] },
    { kind: 'chat', tokens: 196, items: [] },
    {
      kind: 'compaction',
      tokens: 800,
      items: [
        { tag: 'summary', name: '', count: 1, tokens: 600, order: 1 },
        { tag: 'continuation', name: '', count: 1, tokens: 200, order: 2 }
      ]
    }
  ]);
  assert.equal(withCompaction.tokens, 3_422 + 196 + 800);
  const legend = legendRows(withCompaction, t);
  assert.equal(legend.length, 6);
  const compaction = legend[5];
  assert.equal(compaction.kind, 'compaction');
  assert.equal(compaction.slot, 6);
  assert.equal(compaction.label, '压缩');
  assert.equal(compaction.tokens, 800);
  const { tiles } = layoutTiles(withCompaction, 880, 300);
  const compactionTiles = tiles.filter((tile) => tile.slot === 6);
  assert.equal(compactionTiles.length, 1);
  assert.equal(compactionTiles[0].kind, 'part');
  assert.equal(compactionPart(withCompaction)?.slot, 6);
  assert.equal(compactionSummaryItem(withCompaction)?.tag, 'summary');
  assert.equal(
    contextItemLabel({ tag: 'summary', name: '', count: 1 }, t),
    '压缩摘要'
  );
  assert.equal(
    contextItemLabel({ tag: 'continuation', name: '', count: 1 }, t),
    '续接'
  );
  assert.equal(
    contextItemLabel({ tag: 'resumed', name: '', count: 1 }, t),
    '续接工作'
  );

  const continuationOnly = buildRecord([
    {
      kind: 'compaction',
      tokens: 200,
      items: [{ tag: 'continuation', name: '', count: 1, tokens: 200, order: 1 }]
    }
  ]);
  assert.equal(compactionPart(continuationOnly)?.slot, 6);
  assert.equal(compactionSummaryItem(continuationOnly), undefined);

  // A thread compacted after this request: thread-level marker only.
  assert.equal(threadCompaction(without, true), true);
  assert.equal(threadCompaction(withCompaction, true), false);
  assert.equal(threadCompaction(null, true), true);
  assert.equal(threadCompaction(without, false), false);
  // Unobserved after compaction: even a prior checkpoint in the old snapshot
  // is stale, so the header must not offer it as the current summary.
  assert.equal(threadCompaction(withCompaction, true, false), true);
});

test('item labels follow the desktop tag rule; turn ordinal comes from count', () => {
  assert.equal(
    contextItemLabel({ tag: 'turn', name: '', count: 3 }, t),
    '第 3 轮'
  );
  assert.equal(
    contextItemLabel({ tag: 'result', name: 'read_file', count: 1 }, t),
    'read_file · 结果 #1'
  );
  assert.equal(
    contextItemLabel({ tag: 'tool', name: 'read_file', count: 1 }, t),
    'read_file · 工具定义'
  );
  assert.equal(
    contextItemLabel({ tag: 'image', name: '', count: 4 }, t),
    '图片 ×4'
  );
  assert.equal(contextItemLabel({ tag: 'prompt', name: '', count: 1 }, t), '提示词');
  assert.equal(contextItemLabel({ tag: 'reminder', name: '', count: 1 }, t), '提醒');
  assert.equal(contextItemLabel({ tag: 'reply', name: 'custom-note', count: 1 }, t), 'custom-note');
  assert.equal(contextItemLabel({ tag: 'unknown', name: '', count: 1 }, t), '内容');
});

test('token counts read like the reference fmt_k', () => {
  assert.equal(fmtK(8_300), '8.3K');
  assert.equal(fmtK(992_000), '992K');
  assert.equal(fmtK(1_000_000), '1M');
  assert.equal(fmtK(1_250_000), '1.25M');
  assert.equal(fmtK(0), '0');
  // Whole-hundred K values keep their trailing zero: 260K must not render 26K.
  assert.equal(fmtK(260_000), '260K');
  assert.equal(fmtK(100_000), '100K');
  assert.equal(fmtK(128_000), '128K');
  assert.equal(fmtK(262_144), '262K');
  assert.equal(fmtK(251_000), '251K');
});

test('empty snapshot has no data and lays out no tiles', () => {
  const record = normalizeContextWindow({ parts: [] });
  assert.equal(hasContextData(record), false);
  const { tiles } = layoutTiles(record, 880, 300);
  assert.equal(tiles.length, 0);
});

test('a zero-token part stays out of the map while keeping its legend row', () => {
  const record = buildRecord([
    { kind: 'system', tokens: 3_422, items: [] },
    { kind: 'files', tokens: 0, items: [] },
    { kind: 'results', tokens: 0, items: [] },
    { kind: 'chat', tokens: 196, items: [] }
  ]);
  const { tiles } = layoutTiles(record, 880, 300);
  assert.equal(tiles.some((tile) => tile.slot === 3), false);
  assert.equal(tiles.some((tile) => tile.slot === 4), false);
  // system + chat + the free remainder only.
  assert.equal(tiles.length, 3);
  const legend = legendRows(record, t);
  assert.equal(legend.find((row) => row.slot === 3)?.tokens, 0);
  assert.equal(legend.find((row) => row.slot === 4)?.tokens, 0);
});

test('two-level treemap lays out part/item/more tiles and a free remainder', () => {
  const record = buildRecord(sampleParts());
  const { tiles, tips } = layoutTiles(record, 880, 300);
  assert.ok(tiles.length >= 5);
  assert.equal(tips.length, tiles.length);
  assert.ok(tiles.some((tile) => tile.kind === 'free'));
  assert.ok(tiles.some((tile) => tile.kind === 'more'), 'small tools gather into a more tile');
  assert.ok(tiles.some((tile) => tile.kind === 'item'));
  for (const tile of tiles) {
    assert.ok(tile.x >= -0.001 && tile.y >= -0.001);
    assert.ok(tile.x + tile.w <= 1.001 && tile.y + tile.h <= 1.001);
    assert.equal(typeof tile.showName, 'boolean');
    assert.equal(typeof tile.showValue, 'boolean');
  }
  for (let index = 0; index < tiles.length; index += 1) {
    for (let other = index + 1; other < tiles.length; other += 1) {
      const a = tiles[index];
      const b = tiles[other];
      const overlapX = Math.min(a.x + a.w, b.x + b.w) - Math.max(a.x, b.x);
      const overlapY = Math.min(a.y + a.h, b.y + b.h) - Math.max(a.y, b.y);
      assert.ok(overlapX <= 0.001 || overlapY <= 0.001);
    }
  }
});

test('the free remainder keeps its exact share of the window', () => {
  // 25K used of a 262,144 window: the free block starts where the real used
  // share ends, matching the desktop context_map::layout rule (no easing).
  const record = buildRecord([
    { kind: 'system', tokens: 10_000, items: [] },
    { kind: 'chat', tokens: 15_000, items: [] }
  ]);
  const { tiles } = layoutTiles(record, 880, 300);
  const free = tiles.find((tile) => tile.kind === 'free');
  assert.ok(free);
  const share = record.tokens / Math.max(record.window, record.tokens, 1);
  assert.ok(Math.abs(free!.x - share) < 0.001);
  assert.ok(Math.abs(free!.w - (1 - share)) < 0.001);
});

test('part tips list at most five top items; item tips carry their own subline', () => {
  const record = buildRecord(sampleParts());
  const { tiles, tips } = layoutTiles(record, 880, 300);
  const moreTile = tiles.find((tile) => tile.kind === 'more');
  assert.ok(moreTile);
  const moreTip = tips[tiles.indexOf(moreTile!)];
  assert.ok(moreTip);
  assert.equal(moreTip.kind, 'part');
  assert.ok(moreTip.rows.length <= 5);
  assert.ok(moreTip.more > 0);

  const itemTile = tiles.find((tile) => tile.kind === 'item');
  assert.ok(itemTile);
  const itemTip = tips[tiles.indexOf(itemTile!)];
  assert.equal(itemTip.kind, 'item');
  assert.ok(itemTip.pct.length > 0);
});

test('click targets classify tiles into item, part or none', () => {
  const record = buildRecord(sampleParts());
  const { tiles } = layoutTiles(record, 880, 300);
  const freeTile = tiles.find((tile) => tile.kind === 'free');
  assert.equal(tileTarget(record, freeTile!), null);
  const itemTile = tiles.find((tile) => tile.kind === 'item');
  const itemTarget = tileTarget(record, itemTile!);
  assert.equal(itemTarget?.kind, 'item');
  assert.equal(itemTarget?.slot, itemTile!.slot);
  const partTile = tiles.find((tile) => tile.kind === 'part');
  if (partTile) {
    assert.equal(tileTarget(record, partTile)?.kind, 'part');
  }
});

test('part detail rows keep listed order and resolve their own item', () => {
  const record = buildRecord(sampleParts());
  const rows = partDetailRows(record, 2, t);
  assert.equal(rows.length, 19);
  assert.ok(rows.every((row) => row.slot === 2));
  const first = rows[0];
  const part = record.parts.find((entry) => entry.slot === 2);
  const item = part ? findListedItem(part, first.tag, first.name, first.count) : undefined;
  assert.ok(item);
  assert.equal(first.tokensText, fmtK(item!.tokens));
});

test('compaction display keeps concrete source and summary excerpts', () => {
  const display = normalizeCompactionDisplay({
    before_tokens: 86_400,
    after_estimate_tokens: 12_300,
    source_users: 24,
    source_assistants: -1,
    source_tools: 9,
    source_preview: '把季度报告整理成可执行的发布清单',
    summary_preview: '已保留目标、约束和三次工具调用结果。',
    has_summary: true
  });
  assert.ok(display);
  assert.equal(display!.beforeTokens, 86_400);
  assert.equal(display!.afterEstimateTokens, 12_300);
  assert.equal(display!.sourceUsers, 24);
  assert.equal(display!.sourceAssistants, -1);
  assert.equal(display!.sourceTools, 9);
  assert.equal(display!.sourcePreview, '把季度报告整理成可执行的发布清单');
  assert.equal(display!.hasSummary, true);

  // Unknown counts stay out; known counts are only auxiliary labels.
  assert.deepEqual(compactionSourceLabels(display!, t), ['24 条用户', '9 个工具']);

  const metrics = compactionTokenText(display!, t);
  assert.equal(metrics, '压缩前实测 86.4K → 估算后 12.3K');
  // The before/after bases differ; the UI must not render a saving percentage.
  assert.equal(metrics.includes('%'), false);

  const onlyBefore = normalizeCompactionDisplay({ before_tokens: 8_000, has_summary: false });
  assert.equal(compactionTokenText(onlyBefore!, t), '压缩前实测 8K');
  const onlyAfter = normalizeCompactionDisplay({ after_estimate_tokens: 1_200, has_summary: false });
  assert.equal(compactionTokenText(onlyAfter!, t), '估算后 1.2K');
});

test('compaction display never invents a summary or a source', () => {
  // Explicit has_summary:false wins over a stray preview.
  const noSummary = normalizeCompactionDisplay({
    before_tokens: 9_000,
    source_preview: '只保留的事实',
    summary_preview: '不应显示',
    has_summary: false
  });
  assert.ok(noSummary);
  assert.equal(noSummary!.hasSummary, false);
  assert.equal(noSummary!.summaryPreview, '');
  assert.equal(noSummary!.sourcePreview, '只保留的事实');

  // Nothing knowable means no band at all.
  assert.equal(normalizeCompactionDisplay({}), null);
  assert.equal(normalizeCompactionDisplay(null), null);
  assert.equal(normalizeCompactionDisplay({ source_assistants: -1 }), null);

  // Missing source_preview stays an empty string; the component degrades to
  // "source not recorded" instead of inventing a task.
  const noSource = normalizeCompactionDisplay({ before_tokens: 4_000, has_summary: false });
  assert.equal(noSource!.sourcePreview, '');
});

test('old snapshots keep slot-6 summarization for the detail sheet', () => {
  const record = normalizeContextWindow({
    window: 128_000,
    measured: true,
    parts: [
      { kind: 'system', tokens: 4_000, items: [{ tag: 'prompt', tokens: 4_000 }] },
      {
        kind: 'compaction',
        tokens: 900,
        items: [{ tag: 'summary', name: '', count: 1, tokens: 900, order: 1 }]
      }
    ]
  });
  assert.equal(record.compactionDisplay, null);
  assert.equal(compactionSummaryItem(record)?.tag, 'summary');
  assert.equal(compactionSummaryItem(record)?.count, 1);
});

test('the compaction block is one ordinary token-share tile in the map', () => {
  const record = buildRecord([
    { kind: 'system', tokens: 3_422, items: [] },
    { kind: 'chat', tokens: 196, items: [] },
    {
      kind: 'compaction',
      tokens: 800,
      items: [{ tag: 'summary', name: '', count: 1, tokens: 800, order: 1 }]
    }
  ]);
  const { tiles, tips } = layoutTiles(record, 880, 300);
  const compactionTiles = tiles.filter((tile) => tile.slot === 6);
  assert.equal(compactionTiles.length, 1);
  const tile = compactionTiles[0];
  assert.equal(tile.kind, 'part');
  assert.equal(tile.item, -1);
  assert.equal(tile.tokens, 800);
  assert.ok(tile.w > 0 && tile.h > 0, 'the tile keeps a real share, not a hidden block');
  assert.equal(tips[tiles.indexOf(tile)].kind, 'part');
});

test('the cloud card draws one full-width map, never a fixed side column', () => {
  const source = readFileSync('src/components/chat/ContextWindowCard.vue', 'utf8');
  const css = readFileSync('src/components/chat/contextWindowMap.css', 'utf8');
  const chatDir = readdirSync('src/components/chat');
  // The 30% right column, its canvas shell and the in-card result banner are
  // gone for good; nothing may reintroduce them just to satisfy an old test.
  assert.equal(source.includes('cx-canvas'), false);
  assert.equal(source.includes('CompactionPanel'), false);
  assert.equal(source.includes('cx-panel'), false);
  assert.equal(chatDir.includes('CompactionPanel.vue'), false);
  assert.equal(css.includes('cx-canvas'), false);
  assert.equal(css.includes('grid-template-columns'), false);
  // The map itself is a normal, full-width block inside the card.
  assert.match(source, /class="cx-map"/);
  assert.match(css, /\.cx-map\s*\{[^}]*width:\s*100%/);
  // Source and result open from the compaction tile or its original legend row.
  assert.match(source, /tile\.slot === 6/);
  assert.match(source, /slot === 6/);
  assert.match(source, /compactionOpenable/);
  assert.equal(source.includes('compactionTileLink'), false);
});

test('an unmeasured compaction keeps one light link, not a banner', () => {
  const source = readFileSync('src/components/chat/ContextWindowCard.vue', 'utf8');
  const note = source.slice(source.indexOf('cx-note--stale'), source.indexOf('class="cx-map"'));
  assert.match(note, /compactionEntry/);
  assert.match(note, /cx-note-link/);
  // No map and no block occupy the card while the count is unobserved.
  assert.equal(note.includes('cx-map'), false);
  assert.equal(note.includes('cx-panel'), false);
});

test('a call row is numbered exactly like the result row it answers', () => {
  assert.equal(contextCallLabel({ key: 'a:1', name: 'read_file', count: 1, matched: true }, t), 'read_file #1');
  assert.equal(contextCallLabel({ key: 'a:2', name: 'read_file', count: 2, matched: true }, t), 'read_file #2');
  assert.equal(
    contextItemLabel({ tag: 'result', name: 'read_file', count: 2 }, t),
    'read_file · 结果 #2'
  );
});

test('unmatched calls keep their own key and a #N label', () => {
  const entries = normalizeCallEntries([
    { key: 'a:1', name: 'read_file', count: 1, matched: true },
    { key: 'a:2', name: 'read_file', count: 2, matched: true },
    { key: 'a:3', name: 'search_content', count: 1, matched: false },
    { name: 'no-key', count: 4, matched: true }
  ]);
  assert.deepEqual(entries.map((entry) => entry.key), ['a:1', 'a:2', 'a:3']);
  assert.equal(entries[2]?.matched, false);
  assert.equal(contextCallLabel(entries[2]!, t), 'search_content #1');
});

test('every call row opens its own arguments; only an unmatched row says so', () => {
  const panel = readFileSync('src/components/chat/ContextCallsPanel.vue', 'utf8');
  const card = readFileSync('src/components/chat/ContextWindowCard.vue', 'utf8');
  const part = readFileSync('src/components/chat/ContextPartDetail.vue', 'utf8');
  // One button per call: no matched-only branch and no separate static row.
  assert.equal((panel.match(/class="cx-call-row"/g) ?? []).length, 1);
  assert.equal(panel.includes("role=\"group\""), false);
  assert.match(panel, /v-if="openKey === call\.key"/);
  assert.match(panel, /callUnmatched/);
  // The card used to refuse unmatched rows; that guard must be gone, while the
  // key membership check keeps one sheet from painting another's arguments.
  assert.equal(card.includes('!call.matched'), false);
  assert.match(card, /callList\(current\)\.some/);
  // Both detail entrances (item sheet and part row) must forward the toggle;
  // a missing listener made the rows look clickable but stay silent.
  assert.equal((card.match(/@toggle-call="toggleCall"/g) ?? []).length, 2);
  assert.match(part, /import ContextCallsPanel from '@\/components\/chat\/ContextCallsPanel\.vue';/);
});

test('a turn reads as its timeline: prose, folded calls, receipts and thinking in order', () => {
  const prose = '先核对样本。';
  const detail = {
    text: `${prose}\n\n${'记录已核对。'}`,
    calls: [
      { key: 'r:1', name: 'read_file', count: 1, matched: true, kind: 'call', text_offset: Buffer.byteLength(prose) },
      { key: 'r:2', name: 'search_content', count: 1, matched: false, kind: 'call', text_offset: Buffer.byteLength(prose) },
      { key: 'r:resp', name: '', count: 0, matched: false, kind: 'tool_response', text_offset: Buffer.byteLength(prose) },
      { key: 'r:th', name: '', count: 0, matched: false, kind: 'thinking', text_offset: Buffer.byteLength(prose) }
    ]
  };
  const { text, calls } = splitCallTimeline(detail.text, detail.calls);
  // The head of the row hangs above the first folded row; the rest is the tail.
  assert.equal(calls[0]?.before, prose);
  assert.deepEqual(calls.slice(1).map((call) => call.before), ['', '', '']);
  assert.equal(text, '记录已核对。');
  assert.deepEqual(calls.map((call) => contextCallLabel(call, t)), [
    'read_file #1', 'search_content #1', '工具回执', '思考'
  ]);
  // Only the call that nothing answered says 无对应结果.
  assert.deepEqual(calls.map((call) => call.kind === 'call' && !call.matched), [false, true, false, false]);
});

test('a byte offset inside a multi-byte character never splits the text', () => {
  const text = '甲乙丙';
  const { text: tail, calls } = splitCallTimeline(text, [
    { key: 'r:1', name: 'read_file', count: 1, matched: true, kind: 'call', text_offset: 4 }
  ]);
  // 4 bytes lands inside 乙; the offset is refused instead of cutting a glyph.
  assert.equal(calls[0]?.before, undefined);
  assert.equal(tail, '甲乙丙');
});

test('older payloads without offsets keep their prose above the call list', () => {
  const { text, calls } = splitCallTimeline('整段正文', [
    { key: 'r:1', name: 'read_file', count: 1, matched: true },
    { key: 'r:2', name: 'read_file', count: 2, matched: true }
  ]);
  assert.equal(calls[0]?.before, '整段正文');
  assert.equal(calls[1]?.before, '');
  assert.equal(text, '');
});
