<template>
  <el-dialog
    :model-value="open"
    class="context-window-card"
    :show-close="false"
    append-to-body
    destroy-on-close
    align-center
    @update:model-value="handleVisibleChange"
  >
    <div class="cx-card">
      <!-- Head: title, model, badge, close -->
      <div class="cx-head">
        <span class="cx-title">{{ t('chat.contextWindow.title') }}</span>
        <span class="cx-head-stretch"></span>
        <template v-if="cardWidth >= 480 && modelLabelText">
          <i class="fa-solid fa-cubes cx-head-cubes" aria-hidden="true"></i>
          <span class="cx-head-model">{{ modelLabelText }}</span>
        </template>
        <span v-if="cardWidth >= 340 && hasData && !unobserved" class="cx-badge">
          {{ record?.measured ? t('chat.contextWindow.measured') : t('chat.contextWindow.estimate') }}
        </span>
        <button
          class="cx-close"
          type="button"
          :aria-label="t('common.close')"
          @click="emit('update:open', false)"
        >
          <i class="fa-solid fa-xmark" aria-hidden="true"></i>
        </button>
      </div>

      <div v-if="loading" class="cx-state">
        <span class="cx-spinner" aria-hidden="true"></span>
        <span>{{ t('common.loading') }}</span>
      </div>

      <div v-else-if="loadError" class="cx-state cx-state--error">{{ loadError }}</div>

      <template v-else-if="record">
        <!-- Occupancy: big number, share and remainder -->
        <div v-if="hasData && !unobserved" class="cx-occupancy">
          <div class="cx-occupancy-main">
            <span class="cx-used">{{ usedText }}</span>
            <span class="cx-capacity">/ {{ capacityText }} token</span>
          </div>
          <div class="cx-occupancy-sub">
            <span>{{ summaryText }}</span>
            <span v-if="record.turns > 0" class="cx-turns">
              · {{ t('chat.contextWindow.turns', { count: record.turns }) }}
            </span>
          </div>
        </div>

        <div v-if="unobserved" class="cx-note cx-note--stale">
          <span class="cx-note-text">{{ t('chat.contextWindow.unobserved') }}</span>
          <button
            v-if="compactionOpenable"
            class="cx-note-link"
            type="button"
            @click="openCompactionSummary"
          >
            {{ t('chat.contextWindow.compactionEntry') }}
          </button>
        </div>

        <!-- One treemap, one width: the map always spans the card and every
             part keeps its real token share. Compaction is an ordinary tile
             inside it; its source and result open from that tile or its
             legend row, never from a fixed column or banner. -->
        <div v-if="mapVisible" ref="mapRef" class="cx-map" @mouseleave="onLeaveMap">
          <button
            v-for="(tile, index) in laid.tiles"
            :key="`${tile.slot}-${tile.kind}-${tile.item}-${index}`"
            class="cx-tile"
            :class="{ 'is-hatch': tile.kind === 'free' }"
            :style="tileStyle(tile, index)"
            :title="tileTitle(tile)"
            type="button"
            @mouseenter="onTileEnter(index)"
            @click="onTileClick(index)"
          >
            <template v-if="tile.showName">
              <span class="cx-tile-label" :style="{ color: tileLabelColor(tile), width: `${tileTextWidth(tile)}px` }">{{ tileLabel(tile) }}</span>
              <span v-if="tile.showValue" class="cx-tile-value" :style="{ color: paletteFor(tile.slot).value, width: `${tileTextWidth(tile)}px` }">
                {{ tileValue(tile) }}
              </span>
              <span
                v-if="tile.slot === 6 && tileTextWidth(tile) >= 100 && tile.h * mapHeight >= 76 && compactionDisplay?.hasSummary && compactionDisplay.summaryPreview"
                class="cx-tile-excerpt"
              >{{ compactionDisplay.summaryPreview }}</span>
            </template>
          </button>

          <ContextHoverTip
            v-if="tip && tipRect"
            :tip="tip"
            :rect="tipRect"
            :map-width="mapWidth"
            :map-height="mapHeight"
          />
        </div>

        <ContextWindowLegend
          v-if="mapVisible"
          :legend="legend"
          :free-text="freeText"
          :free="freeTokens > 0"
          :wide="cardWidth >= 640"
          @legend-click="onLegendClick"
          @legend-enter="onLegendEnter"
          @legend-free-enter="onLegendFreeEnter"
        />

        <div v-else-if="!unobserved" class="cx-state cx-state--empty">{{ t('chat.contextWindow.noRequest') }}</div>
      </template>
    </div>

    <ContextItemDetail
      v-if="detail?.kind === 'item'"
      :state="detail"
      :part-label="partLabel(detail.slot, t)"
      @close="closeDetail"
      @toggle-call="toggleCall"
    />
    <ContextPartDetail
      v-else-if="detail?.kind === 'part'"
      :state="detail"
      @close="closeDetail"
      @toggle-row="togglePartRow"
      @toggle-call="toggleCall"
    />

    <CompactionSummaryDetail
      v-if="compactionDetail"
      :state="compactionDetail"
      :sources="compactionSources"
      :metrics="compactionMetrics"
      :source-preview="compactionSourcePreview"
      :estimate-note="compactionHasAfterEstimate"
      @close="closeCompactionDetail"
    />
  </el-dialog>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch, type ComputedRef } from 'vue';

import {
  getSessionCompactionSummary,
  getSessionContextWindow,
  getSessionContextWindowCallText,
  getSessionContextWindowItemDetail,
  getSessionContextWindowText
} from '@/api/chat';
import { useI18n } from '@/i18n';
import {
  compactionSourceLabels,
  compactionSummaryItem,
  compactionTokenText,
  contextItemLabel,
  findListedItem,
  fmtK,
  hasContextData,
  layoutTiles,
  legendRows,
  modelLabel,
  normalizeCallEntries,
  normalizeContextWindow,
  paletteFor,
  partDetailRows,
  partLabel,
  pctText,
  tileTarget,
  type CompactionDetailState,
  type ContextCallEntry,
  type ContextDetailRow,
  type ContextTarget,
  type ContextTip,
  type ContextTile,
  type ContextWindowRecord,
  type DetailState,
  type ItemDetailState,
  type PartDetailState,
  type ContextLegendRow
} from '@/components/chat/contextWindowView';
import CompactionSummaryDetail from '@/components/chat/CompactionSummaryDetail.vue';
import ContextHoverTip from '@/components/chat/ContextHoverTip.vue';
import ContextItemDetail from '@/components/chat/ContextItemDetail.vue';
import ContextPartDetail from '@/components/chat/ContextPartDetail.vue';
import ContextWindowLegend from '@/components/chat/ContextWindowLegend.vue';

const props = defineProps<{
  open: boolean;
  sessionId: string;
  /** Whether the current occupancy has an observed provider count. */
  observed?: boolean;
  /** The thread's history has been replaced by a compaction summary. */
  compacted?: boolean;
}>();

const emit = defineEmits<{ 'update:open': [value: boolean] }>();

const { t } = useI18n();

const record = ref<ContextWindowRecord | null>(null);
const loading = ref(false);
const loadError = ref('');
const detail = ref<DetailState | null>(null);

const legacySummaryText = ref('');

const compactionDetail = ref<CompactionDetailState | null>(null);

const focusSlot = ref(0);
const focusItem = ref(-1);
const hoveredTile = ref(-1);
const tip = ref<ContextTip | null>(null);
const tipRect = ref<{ x: number; y: number; w: number; h: number } | null>(null);

// The dialog body is re-created on every open (destroy-on-close), so sizing
// is derived from the viewport and the fixed CSS rules instead of element
// observers that would miss the lazily mounted slots.
const viewport = ref({
  w: typeof window === 'undefined' ? 1280 : window.innerWidth,
  h: typeof window === 'undefined' ? 900 : window.innerHeight
});

const onViewportResize = (): void => {
  viewport.value = { w: window.innerWidth, h: window.innerHeight };
};

const narrowViewport = computed(() => viewport.value.w <= 420);
const cardWidth = computed(() =>
  Math.min(920, viewport.value.w - (narrowViewport.value ? 16 : 24))
);

const mapRef = ref<HTMLElement | null>(null);
const mapWidth = ref(880);
const mapHeight = ref(300);

let mapObserver: ResizeObserver | null = null;
let loadController: AbortController | null = null;
let textController: AbortController | null = null;
let callController: AbortController | null = null;
let callRequestId = 0;
let legacyPreviewController: AbortController | null = null;
let compactionDetailController: AbortController | null = null;

const unobserved = computed(() => Boolean(props.compacted) && !props.observed);
const hasData = computed(() => (record.value ? hasContextData(record.value) : false));
/** The map only describes the current request; stale snapshots hide it. */
const mapVisible = computed(() => hasData.value && !unobserved.value);

const usedText = computed(() => {
  if (!record.value || !hasData.value || unobserved.value) return '—';
  return fmtK(record.value.tokens);
});

const capacityText = computed(() => {
  if (!record.value || record.value.window <= 0) return '—';
  return fmtK(record.value.window);
});

const freeTokens = computed(() => {
  if (!record.value) return 0;
  return Math.max(0, Math.max(record.value.window, record.value.tokens) - record.value.tokens);
});

const freeText = computed(() => fmtK(freeTokens.value));

const summaryText = computed(() => {
  if (!record.value || !hasData.value || unobserved.value || record.value.window <= 0) return '—';
  return t('chat.contextWindow.summary', {
    pct: pctText(record.value.tokens, record.value.window),
    free: freeText.value
  });
});

const modelLabelText = computed(() => (record.value ? modelLabel(record.value) : ''));

const compactionDisplay = computed(() => record.value?.compactionDisplay ?? null);
const legacySummaryItem = computed(() =>
  record.value ? compactionSummaryItem(record.value) : undefined
);
// A new signed display is current even while the recorded request is stale
// after a manual compaction. Nothing lives beside the map: the compaction is a
// normal proportional tile, and its source/result open as a sheet.
const compactionSources = computed(() =>
  compactionDisplay.value ? compactionSourceLabels(compactionDisplay.value, t) : []
);
const compactionMetrics = computed(() =>
  compactionDisplay.value ? compactionTokenText(compactionDisplay.value, t) : ''
);
// A display with source but no summary still opens the source/detail sheet.
const compactionOpenable = computed(() =>
  Boolean(compactionDisplay.value || legacySummaryItem.value)
);
const compactionHasAfterEstimate = computed(
  () => (compactionDisplay.value?.afterEstimateTokens ?? -1) > 0
);
const compactionSourcePreview = computed(() => compactionDisplay.value?.sourcePreview ?? '');

const legend: ComputedRef<ContextLegendRow[]> = computed(() =>
  record.value ? legendRows(record.value, t) : []
);

const laid = computed(() =>
  record.value ? layoutTiles(record.value, mapWidth.value, mapHeight.value) : { tiles: [], tips: [] }
);

// ---- Loading -------------------------------------------------------------

const load = async (): Promise<void> => {
  loadController?.abort();
  const controller = new AbortController();
  loadController = controller;
  loading.value = true;
  detail.value = null;
  textController?.abort();
  resetCallController();
  closeCompactionDetail();
  resetLegacySummary();
  try {
    if (!props.sessionId.trim()) {
      record.value = null;
      return;
    }
    const response = await getSessionContextWindow(props.sessionId, { signal: controller.signal });
    const next = normalizeContextWindow(response.data?.data);
    record.value = next;
    void loadLegacySummary(next);
  } catch (error) {
    if (controller.signal.aborted) return;
    record.value = null;
    loadError.value = resolveErrorMessage(error);
  } finally {
    if (!controller.signal.aborted) loading.value = false;
  }
};

const resetLegacySummary = (): void => {
  legacyPreviewController?.abort();
  legacyPreviewController = null;
  legacySummaryText.value = '';
};

/**
 * Old snapshots only carry a slot-6 summary row. Fetch its body through the
 * existing memory-only text endpoint so the detail sheet can show a genuine
 * full summary; nothing is synthesized when it is gone.
 */
const loadLegacySummary = async (value: ContextWindowRecord): Promise<void> => {
  if (value.compactionDisplay) return;
  // A manual compaction can happen after the recorded request. That snapshot
  // is stale; do not present its old summary or occupancy as the new result.
  if (props.compacted && !props.observed) return;
  const item = compactionSummaryItem(value);
  if (!item) return;
  const controller = new AbortController();
  legacyPreviewController = controller;
  try {
    const response = await getSessionContextWindowText(
      props.sessionId,
      { slot: item.slot, tag: item.tag, name: item.name, count: item.count },
      { signal: controller.signal }
    );
    if (controller.signal.aborted) return;
    const body = response.data?.data as { text?: unknown } | null | undefined;
    const text = String(body?.text ?? '');
    legacySummaryText.value = text;
  } catch {
    if (controller.signal.aborted) return;
  }
};

const resolveErrorMessage = (error: unknown): string => {
  const source = error as { response?: { status?: number }; message?: string };
  if (source?.response?.status === 404) return t('chat.contextWindow.unavailable');
  return source?.message || t('chat.contextWindow.loadError');
};

// ---- Map hover ------------------------------------------------------------

const clearMapFocus = (): void => {
  hoveredTile.value = -1;
  focusSlot.value = 0;
  focusItem.value = -1;
  tip.value = null;
  tipRect.value = null;
};

const onLeaveMap = (): void => {
  clearMapFocus();
};

const onTileEnter = (index: number): void => {
  const tile = laid.value.tiles[index];
  if (!tile) return;
  hoveredTile.value = index;
  focusSlot.value = tile.kind === 'free' ? -1 : tile.slot;
  focusItem.value = tile.kind === 'item' ? tile.item : -1;
  tip.value = laid.value.tips[index] ?? null;
  tipRect.value = { x: tile.x, y: tile.y, w: tile.w, h: tile.h };
};

const onLegendEnter = (slot: number): void => {
  focusSlot.value = slot;
  focusItem.value = -1;
};

const onLegendFreeEnter = (): void => {
  focusSlot.value = -1;
  focusItem.value = -1;
};

// ---- Click targets ---------------------------------------------------------

const onTileClick = (index: number): void => {
  const tile = laid.value.tiles[index];
  if (!tile || !record.value) return;
  if (tile.slot === 6 && compactionOpenable.value) {
    void openCompactionSummary();
    return;
  }
  const target = tileTarget(record.value, tile);
  if (target) openTarget(target);
};

const onLegendClick = (slot: number): void => {
  clearMapFocus();
  if (slot === 6 && compactionOpenable.value) {
    void openCompactionSummary();
    return;
  }
  openPart(slot);
};

const errorStatus = (error: unknown): number =>
  (error as { response?: { status?: number } })?.response?.status ?? 0;

const openTarget = (target: ContextTarget): void => {
  if (target.kind === 'part') openPart(target.slot);
  else void openItem(target);
};

/**
 * Load the real full text for this checkpoint. A display payload opens the
 * dedicated summary endpoint; an old slot-6 snapshot reuses the existing
 * memory-only text endpoint. A 404 is reported as unavailable rather than
 * echoing the preview as if it were the whole summary.
 */
const openCompactionSummary = async (): Promise<void> => {
  if (!record.value) return;
  const display = record.value.compactionDisplay;
  const legacyItem = compactionSummaryItem(record.value);
  if (!display && !legacyItem) return;
  clearMapFocus();
  detail.value = null;
  textController?.abort();
  resetCallController();
  compactionDetailController?.abort();
  const controller = new AbortController();
  compactionDetailController = controller;

  if (display && !display.hasSummary) {
    compactionDetailController = null;
    compactionDetail.value = {
      loading: false,
      text: '',
      unavailable: false,
      failed: false,
      noSummary: true
    };
    return;
  }

  compactionDetail.value = { loading: true, text: '', unavailable: false, failed: false, noSummary: false };

  if (!display && legacyItem) {
    if (legacySummaryText.value.trim()) {
      compactionDetailController = null;
      compactionDetail.value = {
        loading: false,
        text: legacySummaryText.value,
        unavailable: false,
        failed: false,
        noSummary: false
      };
      return;
    }
    try {
      const response = await getSessionContextWindowText(
        props.sessionId,
        { slot: legacyItem.slot, tag: legacyItem.tag, name: legacyItem.name, count: legacyItem.count },
        { signal: controller.signal }
      );
      if (controller.signal.aborted) return;
      const body = response.data?.data as { text?: unknown } | null | undefined;
      const text = String(body?.text ?? '');
      legacySummaryText.value = text;
      compactionDetail.value = {
        loading: false,
        text,
        unavailable: text.trim() === '',
        failed: false,
        noSummary: false
      };
    } catch (error) {
      if (controller.signal.aborted) return;
      compactionDetail.value = {
        loading: false,
        text: '',
        unavailable: errorStatus(error) === 404,
        failed: errorStatus(error) !== 404,
        noSummary: false
      };
    }
    return;
  }

  try {
    const response = await getSessionCompactionSummary(props.sessionId, {
      signal: controller.signal
    });
    if (controller.signal.aborted) return;
    const body = response.data?.data as { text?: unknown } | null | undefined;
    const text = String(body?.text ?? '');
    compactionDetail.value = {
      loading: false,
      text,
      unavailable: text.trim() === '',
      failed: false,
      noSummary: false
    };
  } catch (error) {
    if (controller.signal.aborted) return;
    compactionDetail.value = {
      loading: false,
      text: '',
      unavailable: errorStatus(error) === 404,
      failed: errorStatus(error) !== 404,
      noSummary: false
    };
  }
};

const closeCompactionDetail = (): void => {
  compactionDetailController?.abort();
  compactionDetailController = null;
  compactionDetail.value = null;
};

const isCallItemTag = (tag: string): boolean => tag === 'turn' || tag === 'resumed';

const isCurrentItem = (slot: number, tag: string, name: string, count: number): boolean => {
  const current = detail.value;
  return (
    current?.kind === 'item' &&
    current.slot === slot &&
    current.tag === tag &&
    current.name === name &&
    current.count === count
  );
};

const isCurrentRow = (row: ContextDetailRow): boolean =>
  detail.value?.kind === 'part' &&
  detail.value.slot === row.slot &&
  detail.value.openRow === row.item;

const resetCallController = (): void => {
  callController?.abort();
  callController = null;
  callRequestId += 1;
};

const clearOpenCall = (): void => {
  resetCallController();
  const current = detail.value;
  if (!current) return;
  detail.value = {
    ...current,
    openCallKey: '',
    callText: '',
    callLoading: false,
    callUnavailable: false
  };
};

const openItem = async (target: { slot: number; tag: string; name: string; count: number }): Promise<void> => {
  if (!record.value) return;
  closeCompactionDetail();
  const part = record.value.parts.find((entry) => entry.slot === target.slot);
  const item = part ? findListedItem(part, target.tag, target.name, target.count) : undefined;
  if (!part || !item) return;
  textController?.abort();
  resetCallController();
  const controller = new AbortController();
  textController = controller;
  detail.value = {
    kind: 'item',
    slot: part.slot,
    tag: item.tag,
    name: item.name,
    count: item.count,
    label: contextItemLabel(item, t),
    tokensText: fmtK(item.tokens),
    pctText: pctText(item.tokens, record.value.tokens),
    text: '',
    loading: true,
    unavailable: false,
    calls: [],
    openCallKey: '',
    callText: '',
    callLoading: false,
    callUnavailable: false
  };
  try {
    if (isCallItemTag(item.tag)) {
      const response = await getSessionContextWindowItemDetail(
        props.sessionId,
        { slot: part.slot, tag: item.tag, name: item.name, count: item.count },
        { signal: controller.signal }
      );
      if (controller.signal.aborted) return;
      const body = response.data?.data as { text?: unknown; calls?: unknown } | null | undefined;
      const text = String(body?.text ?? '');
      const calls = normalizeCallEntries(body?.calls);
      if (isCurrentItem(part.slot, item.tag, item.name, item.count)) {
        detail.value = {
          ...(detail.value as ItemDetailState),
          text,
          calls,
          loading: false,
          unavailable: text.trim() === '' && calls.length === 0
        };
      }
    } else {
      const response = await getSessionContextWindowText(
        props.sessionId,
        { slot: part.slot, tag: item.tag, name: item.name, count: item.count },
        { signal: controller.signal }
      );
      if (controller.signal.aborted) return;
      const body = response.data?.data as { text?: unknown } | null | undefined;
      const text = String(body?.text ?? '');
      if (isCurrentItem(part.slot, item.tag, item.name, item.count)) {
        detail.value = {
          ...(detail.value as ItemDetailState),
          text,
          calls: [],
          loading: false,
          unavailable: text.trim() === ''
        };
      }
    }
  } catch (error) {
    if (controller.signal.aborted) return;
    if (isCurrentItem(part.slot, item.tag, item.name, item.count)) {
      detail.value = {
        ...(detail.value as ItemDetailState),
        loading: false,
        unavailable: true,
        calls: []
      };
    }
  }
};

const openPart = (slot: number): void => {
  if (!record.value) return;
  closeCompactionDetail();
  const part = record.value.parts.find((entry) => entry.slot === slot);
  if (!part) return;
  textController?.abort();
  resetCallController();
  detail.value = {
    kind: 'part',
    slot,
    label: partLabel(slot, t),
    tokensText: fmtK(part.tokens),
    pctText: pctText(part.tokens, record.value.tokens),
    rows: partDetailRows(record.value, slot, t),
    openRow: -1,
    rowText: '',
    rowLoading: false,
    rowUnavailable: false,
    rowCalls: [],
    openCallKey: '',
    callText: '',
    callLoading: false,
    callUnavailable: false
  };
};

const togglePartRow = async (row: ContextDetailRow): Promise<void> => {
  if (!detail.value || detail.value.kind !== 'part') return;
  if (detail.value.openRow === row.item) {
    textController?.abort();
    clearOpenCall();
    detail.value = {
      ...detail.value,
      openRow: -1,
      rowText: '',
      rowLoading: false,
      rowUnavailable: false,
      rowCalls: []
    };
    return;
  }
  textController?.abort();
  resetCallController();
  const controller = new AbortController();
  textController = controller;
  detail.value = {
    ...detail.value,
    openRow: row.item,
    rowText: '',
    rowLoading: true,
    rowUnavailable: false,
    rowCalls: [],
    openCallKey: '',
    callText: '',
    callLoading: false,
    callUnavailable: false
  };
  try {
    if (isCallItemTag(row.tag)) {
      const response = await getSessionContextWindowItemDetail(
        props.sessionId,
        { slot: row.slot, tag: row.tag, name: row.name, count: row.count },
        { signal: controller.signal }
      );
      if (controller.signal.aborted) return;
      const body = response.data?.data as { text?: unknown; calls?: unknown } | null | undefined;
      const text = String(body?.text ?? '');
      const calls = normalizeCallEntries(body?.calls);
      if (isCurrentRow(row)) {
        detail.value = {
          ...(detail.value as PartDetailState),
          rowText: text,
          rowCalls: calls,
          rowLoading: false,
          rowUnavailable: text.trim() === '' && calls.length === 0
        };
      }
    } else {
      const response = await getSessionContextWindowText(
        props.sessionId,
        { slot: row.slot, tag: row.tag, name: row.name, count: row.count },
        { signal: controller.signal }
      );
      if (controller.signal.aborted) return;
      const body = response.data?.data as { text?: unknown } | null | undefined;
      const text = String(body?.text ?? '');
      if (isCurrentRow(row)) {
        detail.value = {
          ...(detail.value as PartDetailState),
          rowText: text,
          rowCalls: [],
          rowLoading: false,
          rowUnavailable: text.trim() === ''
        };
      }
    }
  } catch (error) {
    if (controller.signal.aborted) return;
    if (isCurrentRow(row)) {
      detail.value = {
        ...(detail.value as PartDetailState),
        rowText: '',
        rowCalls: [],
        rowLoading: false,
        rowUnavailable: true
      };
    }
  }
};

/** Calls currently listed by whichever detail sheet is on screen. */
const callList = (state: DetailState): ContextCallEntry[] =>
  state.kind === 'item' ? state.calls : state.rowCalls;

/**
 * A call row opens its own arguments, whether or not a result answered it.
 * The key is opaque and request-bound; the membership check below only lets a
 * call that the visible sheet still lists through, so a late response can never
 * paint another row's arguments.
 */
const toggleCall = async (call: ContextCallEntry): Promise<void> => {
  const current = detail.value;
  if (!current || !call.key.trim()) return;
  if (!callList(current).some((entry) => entry.key === call.key)) return;
  if (current.openCallKey === call.key) {
    clearOpenCall();
    return;
  }
  resetCallController();
  const controller = new AbortController();
  callController = controller;
  const requestId = callRequestId;
  const patch = {
    openCallKey: call.key,
    callText: '',
    callLoading: true,
    callUnavailable: false
  };
  detail.value =
    current.kind === 'item' ? { ...current, ...patch } : { ...current, ...patch };
  try {
    const response = await getSessionContextWindowCallText(props.sessionId, call.key, {
      signal: controller.signal
    });
    if (controller.signal.aborted || requestId !== callRequestId) return;
    const body = response.data?.data as { text?: unknown } | null | undefined;
    const text = String(body?.text ?? '');
    const live = detail.value;
    if (!live || live.openCallKey !== call.key) return;
    const next = {
      callText: text,
      callLoading: false,
      callUnavailable: text.trim() === ''
    };
    detail.value = live.kind === 'item' ? { ...live, ...next } : { ...live, ...next };
  } catch (error) {
    if (controller.signal.aborted || requestId !== callRequestId) return;
    const live = detail.value;
    if (!live || live.openCallKey !== call.key) return;
    const next = { callText: '', callLoading: false, callUnavailable: true };
    detail.value = live.kind === 'item' ? { ...live, ...next } : { ...live, ...next };
  }
};

const closeDetail = (): void => {
  textController?.abort();
  resetCallController();
  clearMapFocus();
  detail.value = null;
};

// ---- Tile rendering helpers -----------------------------------------------

const tileLabel = (tile: ContextTile): string => {
  if (tile.kind === 'free') return t('chat.contextWindow.free');
  if (tile.kind === 'part') return partLabel(tile.slot, t);
  if (tile.kind === 'more') return t('chat.contextWindow.moreItems', { count: tile.count });
  return contextItemLabel(tile, t);
};

const tileLabelColor = (tile: ContextTile): string =>
  tile.kind === 'free' ? 'var(--mz-text-muted, #8a8f99)' : paletteFor(tile.slot).name;

/** The compaction tile is an ordinary tile; its source/result open on click. */
const tileTitle = (tile: ContextTile): string =>
  tile.slot === 6 ? t('chat.contextWindow.compactionOpen') : tileLabel(tile);

const tileValue = (tile: ContextTile): string => {
  if (tile.kind === 'item' || tile.kind === 'more') return `${tile.tokensText} · ${partLabel(tile.slot, t)}`;
  if (tile.kind === 'free') {
    const scale = Math.max(1, Math.max(record.value?.window ?? 0, record.value?.tokens ?? 0));
    return `${tile.tokensText} · ${pctText(tile.tokens, scale)}`;
  }
  return tile.tokensText;
};

const tileOpacity = (tile: ContextTile, index: number): number => {
  if (hoveredTile.value >= 0) return hoveredTile.value === index ? 1 : 0.55;
  if (focusSlot.value === 0) return 1;
  if (tile.kind === 'free') return focusSlot.value === -1 ? 1 : 0.55;
  if (tile.slot === focusSlot.value) {
    if (focusItem.value < 0 || tile.kind === 'part' || tile.item === focusItem.value) return 1;
  }
  return 0.55;
};

// Inner text width follows the measured tile rect minus the 9px horizontal
// padding on each side (desktop slint rule); no parent flex shrink chain.
const tileTextWidth = (tile: ContextTile): number => {
  const width = Math.max(0, tile.w * mapWidth.value - 3);
  return Math.max(0, Math.round(width - 18));
};

const tileStyle = (tile: ContextTile, index: number): Record<string, string> => {
  const palette = paletteFor(tile.slot);
  const hover = hoveredTile.value === index;
  const left = tile.x * mapWidth.value + 1.5;
  const top = tile.y * mapHeight.value + 1.5;
  const width = Math.max(0, tile.w * mapWidth.value - 3);
  const height = Math.max(0, tile.h * mapHeight.value - 3);
  return {
    left: `${left}px`,
    top: `${top}px`,
    width: `${width}px`,
    height: `${height}px`,
    paddingTop: tile.showValue ? '7px' : '5px',
    paddingBottom: tile.showValue ? '7px' : '5px',
    backgroundColor: tile.kind === 'free' ? '#FAFBFC' : hover ? palette.hoverFill : palette.fill,
    borderColor: tile.kind === 'free' ? '#E6E8EB' : hover ? palette.ink : palette.line,
    opacity: String(tileOpacity(tile, index)),
    zIndex: hover ? '3' : ''
  };
};

const handleVisibleChange = (value: boolean): void => {
  emit('update:open', value);
};

onMounted(() => {
  window.addEventListener('resize', onViewportResize);
});

// The dialog body is re-created on each open, so observe the map once its
// ref binds again (lazy mount); the reported client width and height drive
// tile layout, and the map stretches to fill the remaining card space.
watch(mapRef, (el) => {
  mapObserver?.disconnect();
  if (!el) return;
  mapObserver = new ResizeObserver(() => {
    if (el.clientWidth > 0) mapWidth.value = el.clientWidth;
    if (el.clientHeight > 0) mapHeight.value = el.clientHeight;
  });
  mapObserver.observe(el);
  if (el.clientWidth > 0) mapWidth.value = el.clientWidth;
  if (el.clientHeight > 0) mapHeight.value = el.clientHeight;
});

onBeforeUnmount(() => {
  window.removeEventListener('resize', onViewportResize);
  mapObserver?.disconnect();
  loadController?.abort();
  textController?.abort();
  resetCallController();
  legacyPreviewController?.abort();
  compactionDetailController?.abort();
});

watch(
  () => props.open,
  (value) => {
    if (value) {
      void load();
    } else {
      loadController?.abort();
      textController?.abort();
      resetCallController();
      legacyPreviewController?.abort();
      compactionDetailController?.abort();
      detail.value = null;
      compactionDetail.value = null;
      record.value = null;
      onLeaveMap();
    }
  },
  { immediate: true }
);
</script>

<style scoped src="./contextWindowMap.css"></style>
<style scoped>
.cx-card {
  display: flex;
  flex-direction: column;
  gap: 10px;
  box-sizing: border-box;
  height: 100%;
  padding: 20px;
  overflow: hidden;
  background-color: var(--mz-surface, #ffffff);
}

.cx-head {
  display: flex;
  align-items: center;
  flex-wrap: nowrap;
  gap: 6px;
  height: 24px;
  min-width: 0;
}

.cx-title {
  flex: 0 0 auto;
  min-width: 0;
  overflow: hidden;
  white-space: nowrap;
  color: var(--mz-text, #1f2329);
  font-size: 15px;
  font-weight: 700;
}

.cx-head-stretch {
  flex: 1 1 auto;
}

.cx-head-cubes {
  color: var(--mz-text-muted, #8a8f99);
  font-size: 14px;
}

.cx-head-model {
  min-width: 0;
  max-width: 220px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  color: var(--mz-text-secondary, #3d3d3d);
  font-size: 12px;
}

.cx-badge {
  height: 17px;
  padding: 0 8px;
  border-radius: 9px;
  background: var(--mz-hover, #f1efec);
  color: var(--mz-text-muted, #8a8f99);
  font-size: 11px;
  font-weight: 600;
  line-height: 17px;
}

.cx-close {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 24px;
  height: 24px;
  border: 0;
  border-radius: 6px;
  background: transparent;
  color: var(--mz-text-muted, #8a8f99);
  font-size: 12px;
  cursor: pointer;
}

.cx-close:hover {
  background: var(--mz-hover, #f1efec);
}

.cx-occupancy {
  display: flex;
  flex-direction: column;
  flex: 0 0 auto;
  gap: 2px;
}

.cx-occupancy-main {
  display: flex;
  align-items: baseline;
  gap: 6px;
  height: 34px;
}

.cx-used {
  color: var(--mz-text, #1f2329);
  font-size: 26px;
  font-weight: 600;
  font-variant-numeric: tabular-nums;
}

.cx-capacity {
  color: var(--mz-text-muted, #8a8f99);
  font-size: 13px;
}

.cx-occupancy-sub {
  display: flex;
  align-items: center;
  gap: 6px;
  height: 16px;
  color: var(--mz-text-muted, #8a8f99);
  font-size: 12px;
}

.cx-turns {
  color: var(--mz-text-muted, #8a8f99);
}

.cx-note {
  padding: 8px 10px;
  border-radius: 8px;
  background: var(--mz-hover, #f1efec);
  color: var(--mz-text-muted, #8a8f99);
  font-size: 12px;
}

.cx-note--stale {
  display: flex;
  align-items: center;
  justify-content: space-between;
  flex-wrap: wrap;
  gap: 6px 10px;
}

.cx-note-text {
  min-width: 0;
}

/* Just-compacted, not measured yet: one text entry, never a block beside the
   map and never a banner that pushes the treemap down. */
.cx-note-link {
  flex: 0 0 auto;
  padding: 0;
  border: 0;
  background: transparent;
  color: var(--mz-primary, #f97316);
  font: inherit;
  font-size: 12px;
  cursor: pointer;
}

.cx-note-link:hover,
.cx-note-link:focus-visible {
  text-decoration: underline;
}

.cx-state {
  display: flex;
  align-items: center;
  justify-content: center;
  gap: 8px;
  padding: 24px 12px;
  color: var(--mz-text-muted, #8a8f99);
  font-size: 13px;
  text-align: center;
}

.cx-state--error {
  color: var(--mz-danger, #d04a43);
}

.cx-state--empty {
  height: 32px;
  padding: 0;
}

.cx-spinner {
  width: 12px;
  height: 12px;
  border: 2px solid rgba(31, 35, 41, 0.14);
  border-top-color: var(--mz-primary, #f97316);
  border-radius: 50%;
  animation: cx-spin 640ms linear infinite;
}

@keyframes cx-spin {
  to { transform: rotate(360deg); }
}
</style>

<!-- Dialog shell is teleported to body, so its overrides must live in a
     non-scoped block; the inner `.cx-*` classes stay scoped above. -->
<style>
.context-window-card.el-dialog {
  width: min(920px, calc(100vw - 24px));
  height: min(720px, calc(100vh - 24px));
  max-width: min(920px, calc(100vw - 24px));
  max-height: min(720px, calc(100vh - 24px));
  margin: 0 auto;
  top: 50%;
  transform: translateY(-50%);
  overflow: hidden;
  --el-dialog-bg-color: #ffffff;
  background-color: var(--mz-surface, #ffffff);
}

.context-window-card.el-dialog .el-dialog__header {
  display: none;
}

.context-window-card.el-dialog .el-dialog__body {
  height: 100%;
  padding: 0;
  overflow: hidden;
  background: var(--mz-surface, #ffffff);
}

@media (max-width: 420px) {
  .context-window-card.el-dialog {
    width: calc(100vw - 16px);
    height: calc(100vh - 16px);
    max-width: calc(100vw - 16px);
    max-height: calc(100vh - 16px);
  }
}
</style>
