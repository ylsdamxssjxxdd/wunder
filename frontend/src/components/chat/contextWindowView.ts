// Pure projection of the engine's recorded context window onto the cloud
// card. No HTTP, no store, no Vue: the snapshot shape, palette, labels,
// legend, two-level treemap tiles, hover tips and detail rows are all
// functions here so they can be unit-tested against the desktop reference
// projection (crates/wunder-desktop/frontend/src/context_window.rs).
//
// Token numbers come straight from the engine record; this module never
// estimates, re-derives or backfills a count.

export type ContextWindowItemRow = {
  slot: number;
  tag: string;
  name: string;
  count: number;
  tokens: number;
  order: number;
};

export type ContextWindowPartRow = {
  slot: number;
  kind: string;
  tokens: number;
  items: ContextWindowItemRow[];
};

/**
 * The optional compaction summary the engine may attach to a snapshot.
 *
 * `before_tokens` is the provider's last observed count; `after_estimate_tokens`
 * is a local estimate of the compacted messages. They come from different
 * bases, so this module never derives a saving percentage from them. Counts
 * that the engine does not know are -1 and must stay unrendered.
 */
export type CompactionDisplay = {
  beforeTokens: number;
  afterEstimateTokens: number;
  sourceUsers: number;
  sourceAssistants: number;
  sourceTools: number;
  /** Short excerpt of the human task inside the compacted history; may be ''. */
  sourcePreview: string;
  summaryPreview: string;
  hasSummary: boolean;
};

export type ContextWindowRecord = {
  model: string;
  provider: string;
  window: number;
  tokens: number;
  measured: boolean;
  turns: number;
  parts: ContextWindowPartRow[];
  /** Absent on old snapshots; when null there is no current compaction band. */
  compactionDisplay: CompactionDisplay | null;
};

export const PART_KINDS = ['system', 'tools', 'files', 'results', 'chat', 'compaction'] as const;

export const PART_SLOTS: Array<{ kind: string; slot: number }> = PART_KINDS.map(
  (kind, index) => ({ kind, slot: index + 1 })
);

import { paletteFor } from './contextWindowPalette';

export { paletteFor };
export type { Palette } from './contextWindowPalette';

const asNumber = (value: unknown): number => {
  if (typeof value === 'number' && Number.isFinite(value) && value >= 0) return Math.round(value);
  if (typeof value === 'string') {
    const parsed = Number(value.trim());
    if (Number.isFinite(parsed) && parsed >= 0) return Math.round(parsed);
  }
  return 0;
};

const asString = (value: unknown): string => String(value ?? '').trim();

const asCountOrUnknown = (value: unknown): number => {
  if (typeof value === 'number' && Number.isFinite(value)) {
    const rounded = Math.round(value);
    return rounded >= 0 ? rounded : -1;
  }
  if (typeof value === 'string' && value.trim() !== '') {
    const parsed = Number(value.trim());
    if (Number.isFinite(parsed)) {
      const rounded = Math.round(parsed);
      return rounded >= 0 ? rounded : -1;
    }
  }
  return -1;
};

const asPositiveTokens = (value: unknown): number => {
  const count = asCountOrUnknown(value);
  return count > 0 ? count : -1;
};

const asPreview = (value: unknown): string => {
  const text = asString(value).replace(/\s+/g, ' ');
  if (text.length <= 400) return text;
  return `${text.slice(0, 400).trimEnd()}…`;
};

/**
 * Normalize the optional `compaction_display` payload.
 *
 * Old snapshots omit it; a present object is the only source for source
 * counts and the before/after pair. An object with nothing knowable is
 * treated as absent so the band never invents a compaction.
 */
export function normalizeCompactionDisplay(raw: unknown): CompactionDisplay | null {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return null;
  const source = raw as Record<string, unknown>;
  const beforeTokens = asPositiveTokens(source.before_tokens);
  const afterEstimateTokens = asPositiveTokens(source.after_estimate_tokens);
  const sourceUsers = asCountOrUnknown(source.source_users);
  const sourceAssistants = asCountOrUnknown(source.source_assistants);
  const sourceTools = asCountOrUnknown(source.source_tools);
  const preview = asPreview(source.summary_preview);
  const sourcePreview = asPreview(source.source_preview);
  const declaredSummary = source.has_summary;
  const hasSummary =
    declaredSummary === true ||
    (declaredSummary === undefined && preview !== '');
  const display: CompactionDisplay = {
    beforeTokens,
    afterEstimateTokens,
    sourceUsers,
    sourceAssistants,
    sourceTools,
    sourcePreview,
    summaryPreview: hasSummary ? preview : '',
    hasSummary
  };
  const known =
    display.beforeTokens > 0 ||
    display.afterEstimateTokens > 0 ||
    display.sourceUsers > 0 ||
    display.sourceAssistants > 0 ||
    display.sourceTools > 0 ||
    display.sourcePreview !== '' ||
    display.hasSummary;
  return known ? display : null;
}

const normalizeItems = (
  source: unknown,
  slot: number
): ContextWindowItemRow[] => {
  if (!Array.isArray(source)) return [];
  return source
    .map((entry) => {
      const record = entry && typeof entry === 'object' ? (entry as Record<string, unknown>) : {};
      return {
        slot,
        tag: asString(record.tag),
        name: asString(record.name),
        count: asNumber(record.count),
        tokens: asNumber(record.tokens),
        order: asNumber(record.order)
      };
    })
    .filter((item) => item.tokens > 0);
};

/**
 * Normalize the persisted snapshot from the endpoint. The engine only records
 * non-empty parts, so the stable legend parts are filled here with zero
 * tokens and an empty item list; readings still come from the engine record.
 * The compaction row is only shown when the snapshot carried a checkpoint.
 */
export function normalizeContextWindow(raw: unknown): ContextWindowRecord {
  const source = raw && typeof raw === 'object' ? (raw as Record<string, unknown>) : {};
  const sourceParts = Array.isArray(source.parts) ? source.parts : [];
  const byKind = new Map<string, Record<string, unknown>>();
  sourceParts.forEach((entry) => {
    if (entry && typeof entry === 'object') {
      const part = entry as Record<string, unknown>;
      byKind.set(asString(part.kind), part);
    }
  });

  const parts: ContextWindowPartRow[] = PART_KINDS.map((kind, index) => {
    const slot = index + 1;
    const partSource = byKind.get(kind);
    const items = normalizeItems(partSource?.items, slot);
    const tokens = partSource ? asNumber(partSource.tokens) : items.reduce((sum, item) => sum + item.tokens, 0);
    return { slot, kind, tokens, items };
  });

  return {
    model: asString(source.model),
    provider: asString(source.provider),
    window: asNumber(source.window),
    tokens: parts.reduce((sum, part) => sum + part.tokens, 0),
    measured: source.measured === true,
    turns: asNumber(source.turns),
    parts,
    compactionDisplay: normalizeCompactionDisplay(source.compaction_display)
  };
}

/** A thread that never sent a request has no composition to draw. */
export const hasContextData = (record: ContextWindowRecord): boolean =>
  record.parts.some((part) => part.tokens > 0) && record.tokens > 0;

/** Strip trailing zeros from a decimal fraction; integer parts keep their zeros. */
const trimZeros = (text: string): string => text.replace(/0+$/, '').replace(/\.$/, '');

export function fmtK(value: number): string {
  const amount = Math.max(0, Math.round(value));
  if (amount >= 1_000_000) {
    const digits = amount >= 10_000_000 ? 1 : 2;
    const text = (amount / 1_000_000).toFixed(digits);
    return `${digits > 0 ? trimZeros(text) : text}M`;
  }
  if (amount >= 1_000) {
    const digits = amount >= 100_000 ? 0 : 1;
    const text = (amount / 1_000).toFixed(digits);
    return `${digits > 0 ? trimZeros(text) : text}K`;
  }
  return String(amount);
}

export const pctValue = (value: number, total: number): number => {
  const denominator = Math.max(1, total);
  if (value <= 0) return 0;
  return Math.min(100, Math.round((value / denominator) * 100));
};

export const pctText = (value: number, total: number): string => `${pctValue(value, total)}%`;

type TranslateFn = (key: string, params?: Record<string, unknown>) => string;

export function partLabel(slot: number, t: TranslateFn): string {
  const kind = PART_SLOTS.find((entry) => entry.slot === slot)?.kind;
  const keyMap: Record<string, string> = {
    system: 'chat.contextWindow.partSystem',
    tools: 'chat.contextWindow.partTools',
    files: 'chat.contextWindow.partFiles',
    results: 'chat.contextWindow.partResults',
    chat: 'chat.contextWindow.partChat',
    compaction: 'chat.contextWindow.partCompaction'
  };
  return kind ? t(keyMap[kind]) : t('chat.contextWindow.free');
}

/**
 * Item label per the desktop `ContextText.item(tag, name, count)` rule.
 * `count` is overloaded by tag: turn = turn ordinal, result = that tool's
 * result ordinal, image = image count within one file, otherwise 1.
 */
export function contextItemLabel(
  item: Pick<ContextWindowItemRow, 'tag' | 'name' | 'count'>,
  t: TranslateFn
): string {
  const { tag, name, count } = item;
  if (tag === 'tool' && name) return `${name} · ${t('chat.contextWindow.itemTool')}`;
  // Results are one row per call; the ordinal keeps two calls of the same
  // tool apart and tells the row which answer it opens.
  if (tag === 'result') {
    const label = t('chat.contextWindow.itemResult');
    return `${name ? `${name} · ` : ''}${label} #${count}`;
  }
  if (tag === 'turn') return t('chat.contextWindow.turn', { count });
  // Compaction rows carry their own stable wording; a raw name would make a
  // continuation row look like a summary.
  if (tag === 'summary') return t('chat.contextWindow.itemSummary');
  if (tag === 'continuation') return t('chat.contextWindow.itemContinuation');
  if (tag === 'resumed') return t('chat.contextWindow.itemResumed');
  if (name) return name;
  if (tag === 'prompt') return t('chat.contextWindow.itemPrompt');
  if (tag === 'reminder') return t('chat.contextWindow.itemReminder');
  if (tag === 'image') {
    return count > 1 ? t('chat.contextWindow.image', { count }) : t('chat.contextWindow.partFiles');
  }
  return t('chat.contextWindow.itemOther');
}

export type ContextLegendRow = {
  slot: number;
  kind: string;
  label: string;
  tokens: number;
  tokensText: string;
};

export function legendRows(record: ContextWindowRecord, t: TranslateFn): ContextLegendRow[] {
  // System..chat keep their stable five rows even at zero; compaction is only
  // listed when the request actually carried a checkpoint, so the legend can
  // never suggest a summary that does not exist.
  return record.parts
    .filter(
      (part) =>
        part.kind !== 'compaction' || part.tokens > 0 || part.items.length > 0
    )
    .map((part) => ({
      slot: part.slot,
      kind: part.kind,
      label: partLabel(part.slot, t),
      tokens: part.tokens,
      tokensText: fmtK(part.tokens)
    }));
}

/** The checkpoint part, when this request carried one. */
export const compactionPart = (
  record: ContextWindowRecord
): ContextWindowPartRow | undefined =>
  record.parts.find((part) => part.kind === 'compaction' && part.tokens > 0);

/** The genuine summary row; continuation/resume-only checkpoints have none. */
export const compactionSummaryItem = (
  record: ContextWindowRecord
): ContextWindowItemRow | undefined =>
  compactionPart(record)?.items.find(
    (item) => item.tag === 'summary' && item.tokens > 0
  );

/**
 * The thread is compacted but the card's recorded request has no checkpoint
 * part (manual compaction happened after that request). Show a thread-level
 * marker only; there is no summary row to open in this snapshot.
 */
export const threadCompaction = (
  record: ContextWindowRecord | null | undefined,
  compacted: boolean,
  observed = true
): boolean =>
  Boolean(compacted) &&
  (!observed || !(record ? compactionPart(record) : undefined));

export const modelLabel = (record: ContextWindowRecord): string => {
  const provider = record.provider.trim();
  const model = record.model.trim();
  if (!provider) return model;
  if (!model) return provider;
  return `${provider} › ${model}`;
};

// ---- Compaction band ------------------------------------------------------

/**
 * The compacted history's source range. Unknown counts (-1) stay out; a known
 * zero adds no information to a one-line band and is omitted too.
 */
export function compactionSourceLabels(
  display: CompactionDisplay,
  t: TranslateFn
): string[] {
  const rows: Array<[number, string]> = [
    [display.sourceUsers, 'chat.contextWindow.compactionSourceUsers'],
    [display.sourceAssistants, 'chat.contextWindow.compactionSourceAssistants'],
    [display.sourceTools, 'chat.contextWindow.compactionSourceTools']
  ];
  return rows
    .filter(([count]) => count > 0)
    .map(([count, key]) => t(key, { count }));
}

/**
 * Before/after in one short line. The two numbers use different bases, so
 * this deliberately never computes a percentage or a "saved" share.
 */
export function compactionTokenText(
  display: CompactionDisplay,
  t: TranslateFn
): string {
  const before = display.beforeTokens > 0 ? fmtK(display.beforeTokens) : '';
  const after = display.afterEstimateTokens > 0 ? fmtK(display.afterEstimateTokens) : '';
  if (before && after) return t('chat.contextWindow.compactionTokensBoth', { before, after });
  if (before) return t('chat.contextWindow.compactionBefore', { before });
  if (after) return t('chat.contextWindow.compactionAfterEstimate', { after });
  return '';
}

/** Normalize the call list of a turn/resumed item; keep the API order. */
export function normalizeCallEntries(raw: unknown): ContextCallEntry[] {
  if (!Array.isArray(raw)) return [];
  return raw
    .map((entry): ContextCallEntry => {
      const record = entry && typeof entry === 'object' ? (entry as Record<string, unknown>) : {};
      return {
        kind: record.kind === 'thinking' || record.kind === 'tool_response' ? record.kind : 'call',
        key: asString(record.key),
        name: asString(record.name),
        count: asNumber(record.count),
        matched: record.matched === true,
        textOffset: typeof record.text_offset === 'number' ? record.text_offset : undefined
      };
    })
    .filter((entry) => entry.key !== '');
}

/** Offsets are UTF-8 bytes in the engine's original (untrimmed) body. */
export function splitCallTimeline(text: string, raw: unknown) {
  const calls = normalizeCallEntries(raw);
  if (!calls.length) return { text, calls };
  const bytes = new TextEncoder().encode(text);
  const decoder = new TextDecoder('utf-8', { ignoreBOM: true });
  let offset = 0;
  for (const call of calls) {
    const end = call.textOffset ?? bytes.length; // older runtime: text before calls
    if (!Number.isSafeInteger(end) || end < offset || end > bytes.length || (end < bytes.length && (bytes[end]! & 0xc0) === 0x80)) continue;
    call.before = decoder.decode(bytes.subarray(offset, end)).replace(/^\n\n/, '');
    offset = end;
  }
  return { text: decoder.decode(bytes.subarray(offset)).replace(/^\n\n/, ''), calls };
}

/** Collapsed call row label; the same name/count used by the result row. */
export function contextCallLabel(call: ContextCallEntry, t: TranslateFn): string {
  if (call.kind === 'thinking') return t('chat.contextWindow.thinking');
  if (call.kind === 'tool_response') return t('chat.contextWindow.toolResponse');
  const name = call.name || t('chat.contextWindow.callFallbackName');
  return `${name} #${call.count}`;
}

// ---- Size-sorted helpers shared by the map, grid and detail ---------------

/** Items with tokens, sorted largest-first; the map and grid light this rank. */
export const sortedItems = (part: ContextWindowPartRow): ContextWindowItemRow[] =>
  part.items.filter((item) => item.tokens > 0).sort((a, b) => b.tokens - a.tokens);

/** Items as the request carried them; the contents list and detail keep this order. */
export const listedItems = (part: ContextWindowPartRow): ContextWindowItemRow[] =>
  part.items.filter((item) => item.tokens > 0);

export const findListedItem = (
  part: ContextWindowPartRow,
  tag: string,
  name: string,
  count: number
): ContextWindowItemRow | undefined =>
  listedItems(part).find((item) => item.tag === tag && item.name === name && item.count === count);

// ---- Two-level treemap: part blocks, item blocks, free remainder ---------

const TILE_BARE_W = 54;
const TILE_BARE_H = 30;
const TILE_LOW_H = 46;
const TILE_FLOOR = 700;
const TILE_SIDE = 16;
const TILE_MIN = 1500;
const TILE_MAX_ITEMS = 12;
const TIP_ROWS = 5;

type Rect = { x: number; y: number; w: number; h: number };

type TileKind = 'part' | 'item' | 'more' | 'free';

type Entry = {
  value: number;
  tokens: number;
  kind: TileKind;
  slot: number;
  tag: string;
  name: string;
  count: number;
  item: number;
  its: number[];
};

export type ContextTile = {
  x: number;
  y: number;
  w: number;
  h: number;
  slot: number;
  kind: TileKind;
  tag: string;
  name: string;
  count: number;
  tokens: number;
  tokensText: string;
  /** Rank among the part's sorted items; -1 part, -2 gathered small, -3 free. */
  item: number;
  showName: boolean;
  showValue: boolean;
  its: number[];
};

export type ContextTipRow = {
  tag: string;
  name: string;
  count: number;
  value: string;
  on: boolean;
};

export type ContextTip = {
  kind: TileKind;
  slot: number;
  tag: string;
  name: string;
  count: number;
  value: string;
  pct: string;
  rows: ContextTipRow[];
  more: number;
};

const worstRatio = (
  entries: Entry[],
  row: number[],
  side: number,
  scale: number
): number => {
  let sum = 0;
  let hi = 0;
  let lo = Number.POSITIVE_INFINITY;
  for (const index of row) {
    const scaled = entries[index].value * scale;
    sum += scaled;
    hi = Math.max(hi, scaled);
    lo = Math.min(lo, scaled);
  }
  if (sum <= 0 || lo <= 0) return Number.POSITIVE_INFINITY;
  return Math.max(
    (side * side * hi) / (sum * sum),
    (sum * sum) / (side * side * lo)
  );
};

const layRow = (
  entries: Entry[],
  row: number[],
  scale: number,
  rect: Rect
): Array<[Rect, number]> => {
  const sum = row.reduce((acc, index) => acc + entries[index].value * scale, 0);
  const out: Array<[Rect, number]> = [];
  if (rect.w >= rect.h) {
    const columnWidth = sum / rect.h;
    let cy = rect.y;
    for (const index of row) {
      const height = (entries[index].value * scale) / columnWidth;
      out.push([{ x: rect.x, y: cy, w: columnWidth, h: height }, index]);
      cy += height;
    }
    rect.x += columnWidth;
    rect.w -= columnWidth;
  } else {
    const rowHeight = sum / rect.w;
    let cx = rect.x;
    for (const index of row) {
      const width = (entries[index].value * scale) / rowHeight;
      out.push([{ x: cx, y: rect.y, w: width, h: rowHeight }, index]);
      cx += width;
    }
    rect.y += rowHeight;
    rect.h -= rowHeight;
  }
  return out;
};

const squarify = (entries: Entry[], rect: Rect): Array<[Rect, number]> => {
  const out: Array<[Rect, number]> = [];
  const live = entries
    .map((entry, index) => ({ entry, index }))
    .filter(({ entry }) => entry.value > 0)
    .map(({ index }) => index);
  const total = live.reduce((acc, index) => acc + entries[index].value, 0);
  if (total <= 0 || rect.w <= 0 || rect.h <= 0) return out;
  const scale = (rect.w * rect.h) / total;
  let box = { ...rect };
  let row: number[] = [];
  for (const index of live) {
    const side = Math.min(box.w, box.h);
    if (row.length === 0) {
      row.push(index);
      continue;
    }
    const candidate = [...row, index];
    if (worstRatio(entries, candidate, side, scale) <= worstRatio(entries, row, side, scale)) {
      row = candidate;
      continue;
    }
    out.push(...layRow(entries, row, scale, box));
    row = [index];
  }
  if (row.length > 0) out.push(...layRow(entries, row, scale, box));
  return out;
};

/** Raise every value to at least the area share of `floorPx`, so a part with a
 *  handful of tokens still owns a tile one can point at. */
const floorAreas = (entries: Entry[], area: number, floorPx: number): void => {
  const sum = entries.reduce((acc, entry) => acc + entry.value, 0);
  if (sum <= 0 || area <= 0) return;
  const lo = (sum * floorPx) / area;
  entries.forEach((entry) => {
    entry.value = Math.max(entry.value, lo);
  });
};

const tipOf = (
  entry: Entry,
  sorted: ContextWindowItemRow[],
  promptTokens: number,
  scaleTokens: number
): ContextTip => {
  const kind: TileKind =
    entry.kind === 'part' || entry.kind === 'more' ? 'part' : entry.kind;
  const tip: ContextTip = {
    kind,
    slot: entry.slot,
    tag: entry.tag,
    name: entry.name,
    count: entry.count,
    value: fmtK(entry.tokens),
    pct: pctText(entry.tokens, entry.kind === 'free' ? scaleTokens : promptTokens),
    rows: [],
    more: 0
  };
  if (entry.kind === 'part' || entry.kind === 'more') {
    const take = Math.min(entry.its.length, TIP_ROWS);
    for (const rank of entry.its.slice(0, take)) {
      const item = sorted[rank];
      if (item) {
        tip.rows.push({
          tag: item.tag,
          name: item.name,
          count: item.count,
          value: fmtK(item.tokens),
          on: false
        });
      }
    }
    tip.more = entry.its.length - take;
  }
  return tip;
};

const emitTile = (
  laid: { tiles: ContextTile[]; tips: ContextTip[] },
  rect: Rect,
  entry: Entry,
  sorted: ContextWindowItemRow[],
  promptTokens: number,
  scaleTokens: number,
  mapW: number,
  mapH: number
): void => {
  const bare = rect.w < TILE_BARE_W || rect.h < TILE_BARE_H;
  const low = rect.h < TILE_LOW_H;
  laid.tiles.push({
    x: rect.x / mapW,
    y: rect.y / mapH,
    w: rect.w / mapW,
    h: rect.h / mapH,
    slot: entry.slot,
    kind: entry.kind,
    tag: entry.tag,
    name: entry.name,
    count: entry.count,
    tokens: entry.tokens,
    tokensText: fmtK(entry.tokens),
    item: entry.item,
    showName: !bare,
    showValue: !bare && !low,
    its: entry.its
  });
  laid.tips.push(tipOf(entry, sorted, promptTokens, scaleTokens));
};

/**
 * Two-level treemap laid out for the map's real pixel size. The used band
 * keeps its exact share of the long side so the free block covers exactly
 * the window's remaining share (desktop `context_map::layout` rule); only an
 * almost empty window reaches the 36px floor. A part lays its own items
 * inside its rectangle; items too small to read gather into one "more" tile.
 */
export function layoutTiles(
  record: ContextWindowRecord,
  width: number,
  height: number
): { tiles: ContextTile[]; tips: ContextTip[] } {
  const laid: { tiles: ContextTile[]; tips: ContextTip[] } = { tiles: [], tips: [] };
  if (!hasContextData(record)) return laid;
  const w = Math.max(200, width);
  const h = Math.max(60, height);
  const scale = Math.max(1, Math.max(record.window, record.tokens));
  const used = record.tokens;
  const long = Math.max(w, h);
  const across = w >= h;
  const usedLength =
    used < scale
      ? Math.min(long, Math.max(Math.min(36, long), (long * used) / scale))
      : long;
  const band: Rect = across
    ? { x: 0, y: 0, w: usedLength, h }
    : { x: 0, y: 0, w, h: usedLength };
  const freeRect: Rect = across
    ? { x: usedLength, y: 0, w: w - usedLength, h }
    : { x: 0, y: usedLength, w, h: h - usedLength };

  // Only parts that actually occupy tokens get a tile. A zero-token part (no
  // images, no tool results in this request) must not be floored into a small
  // block: the map shows real occupancy, the legend still lists the part.
  // Sort by value so squarify can keep every part closer to square; the fixed
  // slot order is presentation-only and the legend still lists the stable order.
  const drawable = record.parts
    .filter((part) => part.tokens > 0)
    .slice()
    .sort((a, b) => b.tokens - a.tokens);
  const partEntries: Entry[] = drawable.map((part) => {
    const sorted = sortedItems(part);
    return {
      value: part.tokens,
      tokens: part.tokens,
      kind: 'part' as TileKind,
      slot: part.slot,
      tag: '',
      name: '',
      count: 0,
      item: -1,
      its: sorted.map((_, rank) => rank)
    };
  });
  floorAreas(partEntries, band.w * band.h, TILE_FLOOR);
  let partRects = squarify(partEntries, band);
  // A part between large ones would be a strip too thin to point at: raise its
  // value until it is at least TILE_SIDE across both ways.
  for (let round = 0; round < 8; round += 1) {
    const thin = partRects
      .filter(([rect]) => Math.min(rect.w, rect.h) < TILE_SIDE)
      .map(([, index]) => index);
    if (thin.length === 0) break;
    for (const index of thin) {
      const rect = partRects.find(([, at]) => at === index)?.[0] ?? { x: 0, y: 0, w: 1, h: 1 };
      const side = Math.max(1, Math.min(rect.w, rect.h));
      partEntries[index].value *= (TILE_SIDE / side) * 1.05;
    }
    partRects = squarify(partEntries, band);
  }

  for (const [rect, index] of partRects) {
    const part = drawable[index];
    if (!part) continue;
    const entry = partEntries[index];
    const sorted = sortedItems(part);
    emitTile(laid, rect, entry, sorted, record.tokens, scale, w, h);
    // The compaction part is represented by its real token share as one tile;
    // the readable summary lives in the fixed panel beside the map. Splitting
    // it into summary/continuation items made a thin far-right strip with no
    // room for its own labels.
    if (part.kind === 'compaction') continue;
    if (sorted.length === 0) continue;
    const area = rect.w * rect.h;
    if (area < TILE_MIN * 2) continue;
    const itemSum = sorted.reduce((acc, item) => acc + item.tokens, 0);
    const kept: Entry[] = [];
    const rest: number[] = [];
    sorted.forEach((item, rank) => {
      if (kept.length < TILE_MAX_ITEMS && (item.tokens / itemSum) * area >= TILE_MIN) {
        kept.push({
          value: item.tokens,
          tokens: item.tokens,
          kind: 'item',
          slot: part.slot,
          tag: item.tag,
          name: item.name,
          count: item.count,
          item: rank,
          its: [rank]
        });
      } else {
        rest.push(rank);
      }
    });
    if (rest.length > 0) {
      if (rest.length === 1) {
        const rank = rest[0];
        const item = sorted[rank];
        if (item) {
          kept.push({
            value: item.tokens,
            tokens: item.tokens,
            kind: 'item',
            slot: part.slot,
            tag: item.tag,
            name: item.name,
            count: item.count,
            item: rank,
            its: [rank]
          });
        }
      } else {
        const tokens = rest.reduce((sum, rank) => sum + (sorted[rank]?.tokens ?? 0), 0);
        kept.push({
          value: tokens,
          tokens,
          kind: 'more',
          slot: part.slot,
          tag: '',
          name: '',
          count: rest.length,
          item: -2,
          its: rest
        });
      }
    }
    // A long tail of small results can outweigh every named row put together:
    // cap the aggregate at the named rows' own weight so it never swallows the
    // part. Its true tokens still ride on the tile and in the tip; only the
    // rectangle share is bounded.
    if (kept.length > 1) {
      const others = kept
        .filter((entry) => entry.kind !== 'more')
        .reduce((sum, entry) => sum + entry.value, 0);
      for (const entry of kept) {
        if (entry.kind === 'more') entry.value = Math.min(entry.value, others);
      }
    }
    floorAreas(kept, area, TILE_FLOOR);
    let laidItems = squarify(kept, rect);
    // A trailing row can still land as a sliver (one tiny turn after a
    // dominant one). Raise that row until it is pointable instead of throwing
    // the whole breakdown away and leaving one giant block.
    for (let round = 0; round < 8; round += 1) {
      const thin = laidItems
        .filter(([itemRect]) => Math.min(itemRect.w, itemRect.h) < TILE_SIDE)
        .map(([, itemIndex]) => itemIndex);
      if (thin.length === 0) break;
      for (const itemIndex of thin) {
        const itemEntry = kept[itemIndex];
        if (!itemEntry || itemEntry.kind === 'more') continue;
        const side = Math.max(
          1,
          Math.min(
            laidItems.find(([, at]) => at === itemIndex)?.[0].w ?? 1,
            laidItems.find(([, at]) => at === itemIndex)?.[0].h ?? 1
          )
        );
        itemEntry.value *= (TILE_SIDE / side) * 1.05;
      }
      laidItems = squarify(kept, rect);
    }
    if (laidItems.length > 0) {
      laid.tiles.pop();
      laid.tips.pop();
    }
    for (const [itemRect, itemIndex] of laidItems) {
      const itemEntry = kept[itemIndex];
      if (!itemEntry) continue;
      emitTile(laid, itemRect, itemEntry, sorted, record.tokens, scale, w, h);
    }
  }

  const free = Math.max(0, scale - record.tokens);
  if (freeRect.w > 0 && freeRect.h > 0) {
    const entry: Entry = {
      value: free,
      tokens: free,
      kind: 'free',
      slot: 0,
      tag: '',
      name: '',
      count: 0,
      item: -3,
      its: []
    };
    emitTile(laid, freeRect, entry, [], record.tokens, scale, w, h);
  }
  return laid;
}

// ---- Detail projections ---------------------------------------------------

export type ContextDetailRow = {
  slot: number;
  tag: string;
  name: string;
  count: number;
  tokens: number;
  tokensText: string;
  ratio: number;
  /** Index in the part's listed (not size-sorted) order. */
  item: number;
  label: string;
};

/** A part's detail rows: listed order, each with its share of the largest row. */
export function partDetailRows(
  record: ContextWindowRecord,
  slot: number,
  t: TranslateFn
): ContextDetailRow[] {
  const part = record.parts.find((entry) => entry.slot === slot);
  if (!part) return [];
  const listed = listedItems(part);
  const most = Math.max(1, ...listed.map((item) => item.tokens));
  return listed.map((item, index) => ({
    slot: part.slot,
    tag: item.tag,
    name: item.name,
    count: item.count,
    tokens: item.tokens,
    tokensText: fmtK(item.tokens),
    ratio: Math.min(1, item.tokens / most),
    item: index,
    label: contextItemLabel(item, t)
  }));
}

// ---- Click target classification ----------------------------------------

export type ContextTarget =
  | { kind: 'item'; slot: number; tag: string; name: string; count: number; itemRank: number }
  | { kind: 'part'; slot: number };

/** A tile opens its item, its part, or nothing for the free remainder. */
export function tileTarget(record: ContextWindowRecord, tile: ContextTile): ContextTarget | null {
  if (tile.kind === 'free') return null;
  if (tile.kind === 'item') {
    return {
      kind: 'item',
      slot: tile.slot,
      tag: tile.tag,
      name: tile.name,
      count: tile.count,
      itemRank: tile.item
    };
  }
  return { kind: 'part', slot: tile.slot };
}

/** One tool call recorded inside a turn/resumed item. */
export type ContextCallEntry = {
  kind?: 'call' | 'thinking' | 'tool_response';
  before?: string;
  textOffset?: number;
  key: string;
  name: string;
  count: number;
  matched: boolean;
};

/** State held for the item detail overlay; text comes only from the memory endpoint. */
export type ItemDetailState = {
  kind: 'item';
  slot: number;
  tag: string;
  name: string;
  count: number;
  label: string;
  tokensText: string;
  pctText: string;
  text: string;
  loading: boolean;
  unavailable: boolean;
  calls: ContextCallEntry[];
  openCallKey: string;
  callText: string;
  callLoading: boolean;
  callUnavailable: boolean;
};

/** State held for the part detail overlay; one row expands its own text. */
export type PartDetailState = {
  kind: 'part';
  slot: number;
  label: string;
  tokensText: string;
  pctText: string;
  rows: ContextDetailRow[];
  openRow: number;
  rowText: string;
  rowLoading: boolean;
  rowUnavailable: boolean;
  rowCalls: ContextCallEntry[];
  openCallKey: string;
  callText: string;
  callLoading: boolean;
  callUnavailable: boolean;
};

export type DetailState = ItemDetailState | PartDetailState;

/** Full compaction summary loaded on demand; never a preview standing in. */
export type CompactionDetailState = {
  loading: boolean;
  text: string;
  unavailable: boolean;
  failed: boolean;
  /** A real compaction checkpoint that has no summary body at all. */
  noSummary: boolean;
};
