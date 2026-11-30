<template>
  <!--
    轻量展示窗（线程视图）的工作过程折叠条：与完整投影的 MessageTimelineBlocks
    过程条同一形态（箭头沟槽 + 标题 + 步数），默认收起；首次展开时按需拉取该
    用户轮次的持久条目（getThreadLogTurn），就地渲染思考 / 工具 / 中间打印，
    收起即卸载 DOM。不再跳转轨迹视图。
  -->
  <div class="timeline-turn-process" :class="{ 'is-open': open }">
    <button
      class="timeline-process-head"
      data-turn-slot="process"
      :class="{ 'is-open': open }"
      type="button"
      :aria-expanded="open"
      @click="toggle"
    >
      <span class="timeline-process-gutter" aria-hidden="true">
        <i :class="['fa-solid', 'fa-caret-right', 'timeline-process-arrow', { 'is-open': open }]"></i>
      </span>
      <span class="timeline-process-title">{{ t('chat.timeline.workProcess') }}</span>
      <span class="timeline-process-count">{{ t('chat.timeline.workProcessSteps', { count }) }}</span>
      <span class="timeline-process-latest">{{ currentActivity }}</span>
      <span v-if="durationLabel" class="timeline-process-duration">{{ durationLabel }}</span>
    </button>

    <div v-if="open" class="timeline-process-scroll">
      <div ref="processBodyRef" class="timeline-process-body" @scroll.passive="handleProcessScroll" @wheel.passive="handleProcessWheel" @pointerdown="pageAnchor = null" @keydown="pageAnchor = null">
        <div v-if="loading && !loaded" class="timeline-process-note">{{ t('chat.timeline.processLoading') }}</div>
        <template v-else-if="error">
          <div class="timeline-process-note">{{ t('chat.timeline.processFailed') }}</div>
          <button class="timeline-process-retry" type="button" @click="load">{{ t('chat.timeline.processRetry') }}</button>
        </template>
        <template v-else>
          <div v-if="hasOlderItems" class="timeline-process-page-state timeline-process-page-state-top" role="status">
            {{ pageError ? t('chat.timeline.processPageFailed') : loadingMore ? t('chat.timeline.processLoading') : t('chat.timeline.processScrollEarlier') }}
          </div>
          <div class="timeline-group">
          <div v-for="row in displayRows" :key="row.key" :data-process-key="row.key">
            <MessageTimelineThinkingEntry
              v-if="row.kind === 'reasoning'"
              :entry="row.entry"
              :open="row.liveOnly ? !liveReasoningClosed : (openKeys.has(row.key) || (row.key === autoOpenReasoningKey && !closedReasoningKeys.has(row.key)))"
              @toggle="row.liveOnly ? toggleLiveReasoning() : toggleReasoningRow(row.key)"
            />
            <MessageTimelineToolEntry
              v-else-if="row.kind === 'tool'"
              :entry="row.entry"
              :open="isRowOpen(row.key)"
              :patch-view="patchViewFor(row.entry)"
              :structured-view="structuredViewFor(row.entry)"
              @toggle="toggleKey(row.key)"
            />
            <div
              v-else
              class="timeline-body-block"
              :class="{ 'timeline-live-print': row.live }"
              data-turn-slot="body"
            >
              <!-- The row the model is still printing renders as live plain text
                   in its own place: this is the only copy of that round's prose,
                   so nothing is appended to the fold a second time. -->
              <template v-if="row.live">{{ row.text }}</template>
              <MessageMarkdownBody
                v-else
                :cache-key="`${cacheKeyPrefix}${row.key}`"
                :content="row.text"
                :explicit-content="true"
                :assistant-display="true"
                @rendered="restorePageAnchor"
              />
            </div>
          </div>
          </div>
          <div v-if="hasNewerItems" class="timeline-process-page-state" role="status">
            {{ pageError ? t('chat.timeline.processPageFailed') : loadingMore ? t('chat.timeline.processLoading') : t('chat.timeline.processScrollLater') }}
          </div>
          <!-- 有工具轮次的流式尾部：正文区在思考/工具阶段让位，这段文字只在过程区
               直播，而且必须印在该轮自己的持久行里（见 displayRows / placeLivePrint）。
               它们还没落库时正文区仍在直播同一段文本，所以这里不再另起一行兜底：
               一处一轮，绝不同时出现两份。 -->
        </template>
      </div>
      <ThinScrollbar :target="processBodyRef" />
    </div>
  </div>
</template>

<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, shallowRef, triggerRef, watch } from 'vue';

import MessageMarkdownBody from './MessageMarkdownBody.vue';
import { placeLivePrint } from './livePrintRow';
import { resolveEntryOpen } from './timelineCommandFold';
import MessageTimelineThinkingEntry from './MessageTimelineThinkingEntry.vue';
import MessageTimelineToolEntry from './MessageTimelineToolEntry.vue';
import ThinScrollbar from '@/components/common/ThinScrollbar.vue';
import { t } from '@/i18n';
import { getThreadLogTurn } from '@/api/chat';
import {
  buildTimelineToolEntry,
  type TimelineReasoningEntry,
  type TimelineToolEntry
} from './toolTimelineModel';
import { buildWorkflowToolRuns } from './toolWorkflowRunModel';
import { collectProcessSlots, flattenItemPayload, type ProcessSlot } from './turnProcessRows';
import { buildTimelinePatchView } from './toolTimelinePatch';
import { buildTimelineStructuredView } from './toolTimelineStructured';
import type { ToolWorkflowPatchView, ToolWorkflowStructuredView } from './toolWorkflowTypes';
import { entryActivity, processActivityLabel, reasoningPreview, type ProcessActivity } from './timelineActivity';
import { completeProcessRefresh, requestProcessRefresh, type ProcessRefreshGateState } from './processRefreshGate';
import { resolveModelRoundMetrics } from '@/utils/modelRoundMetrics';

type ProcessRow =
  | { kind: 'reasoning'; key: string; entry: TimelineReasoningEntry; liveOnly?: boolean }
  | { kind: 'tool'; key: string; entry: TimelineToolEntry }
  | { kind: 'print'; key: string; text: string; live?: boolean };

const props = defineProps<{
  sessionId: string;
  turnId: string;
  count: number;
  processItems?: Array<Record<string, unknown>>;
  processRevision?: number;
  refreshRevision?: number;
  activity?: ProcessActivity | null;
  status?: string;
  waitAhead?: number | null;
  /** 流式期间的活动文本尾部：正文区让位时由过程区实时行承接展示。 */
  liveTail?: string;
  reasoning?: string;
  reasoningItemId?: string;
  /** The item-scoped reasoning stream may still be active after the process log loads. */
  reasoningStreaming?: boolean;
  /** Stable terminal assistant item from the chat view row. The lazy log can
   * contain several assistant prints; only this item belongs in the answer
   * block, all earlier prints stay in the work process. */
  finalItemId?: string;
  /** 本轮总耗时；空串表示没有可用统计，不渲染。 */
  durationLabel?: string;
  /**
   * 是否默认展开：主时间线里「最近的工作过程」由调用方下发（见
   * `timelineProcessDefault.ts`），第一次打开线程就把最新一轮的过程铺开；
   * 用户手动收起后不再自动重开。
   */
  defaultOpen?: boolean;
}>();

// 展开状态上报：父组件据此决定流式尾部是否外显（过程区收起时正文已让位，
// tail 若再不外显，流式期间用户将看不到任何输出）。
const emit = defineEmits<{ 'open-change': [open: boolean] }>();

const open = ref(Boolean(props.defaultOpen));
watch(open, (value) => emit('open-change', value));

/** 展开态需要持久条目：首次铺开就地拉取（默认展开也走同一条路）。 */
const ensureLoaded = (): void => {
  if (!open.value || loaded.value || loading.value) return;
  clearReloadTimer();
  void load();
};

// 默认展开只在抬升时生效：一轮不再是最新的那条时不要把它收起来。
watch(
  () => Boolean(props.defaultOpen),
  (value) => {
    if (!value) return;
    open.value = true;
    ensureLoaded();
  }
);
const loading = ref(false);
const error = ref(false);
const loaded = ref(false);
const rows = shallowRef<ProcessRow[]>([]);
/** A work process can be much larger than a message body. Keep its retained
 * data and DOM bounded; both edges are independently keyset-paged. */
const PROCESS_ITEM_PAGE_SIZE = 100;
const PROCESS_ITEM_WINDOW = 400;
const hasOlderItems = ref(false);
const hasNewerItems = ref(false);
const loadingMore = ref(false);
const pageError = ref(false);
const firstItemIndex = ref<number | null>(null);
const lastItemIndex = ref<number | null>(null);
const processItems = shallowRef<Array<Record<string, unknown>>>([]);
const openKeys = ref(new Set<string>());
const processBodyRef = ref<HTMLElement | null>(null);
const patchViews = new Map<string, ToolWorkflowPatchView | null>();
const structuredViews = new Map<string, ToolWorkflowStructuredView | null>();
let loadAbort: AbortController | null = null;
let reloadTimer: number | null = null;
const refreshGate: ProcessRefreshGateState = { pending: false };

const cacheKeyPrefix = computed(() => `turn-process:${props.sessionId}:${props.turnId}:`);
/** Row/stream statuses that mean the turn no longer produces output. */
const TERMINAL_STATUSES = ['completed', 'failed', 'cancelled', 'interrupted', 'rejected', 'stopped'];
const livePrint = computed(() => {
  const tail = String(props.liveTail || '');
  if (!tail) return '';
  // The live print is a stream-only artifact: once the turn is terminal the
  // answer block owns the text, so keeping this row would show the same answer
  // twice and leave its blinking caret behind forever.
  if (TERMINAL_STATUSES.includes(String(props.status || ''))) return '';
  return tail;
});
const reasoningText = computed(() => String(props.reasoning || '').trim());
/** Durable row key of the model round that is still printing. */
const livePrintKey = computed(() => {
  const id = String(props.finalItemId || '').trim();
  return livePrint.value && id ? `print:${id}` : '';
});
const currentActivity = computed(() => {
  let activity = props.activity;
  if (!activity) {
    if (props.reasoningStreaming) activity = { kind: 'thinking' };
    else if (!hasNewerItems.value) {
      for (let index = rows.value.length - 1; index >= 0; index--) {
        const row = rows.value[index];
        if (row.kind === 'print') continue;
        activity = entryActivity(row.entry);
        if (activity) break;
      }
    }
  }
  return processActivityLabel(activity, props.status || (props.reasoningStreaming ? 'running' : 'completed'), t, props.waitAhead);
});
/** The server gives the current reasoning item's durable identity.  Keep a
 * local fallback only for an older source that does not expose it yet. */
const currentReasoningItemId = computed(() => String(props.reasoningItemId || '').trim());
const fallbackReasoningKey = ref('projected:0');
const currentReasoningRowKey = computed(() => `reasoning:${currentReasoningItemId.value || fallbackReasoningKey.value}`);
/** The live row keeps one identity for the whole user turn: every model round
 * opens a new item id, and keying the row by it collapsed the panel on each
 * handoff, so the thought text appeared in bursts instead of streaming. */
const liveReasoningRowKey = computed(() => `reasoning:live:${String(props.turnId || 'turn')}`);
/** The live thought is open by default: the user opened the work process to
 * watch it, and hiding it behind a click made the stream look stalled. */
const liveReasoningClosed = ref(false);
const toggleLiveReasoning = (): void => {
  liveReasoningClosed.value = !liveReasoningClosed.value;
};
/** Current-round thoughts open by themselves; a manual collapse must stick
 * even after the row settles, so auto-open needs its own closed set. */
const closedReasoningKeys = ref(new Set<string>());
const toggleReasoningRow = (key: string): void => {
  const autoOpen = key === autoOpenReasoningKey.value && !closedReasoningKeys.value.has(key);
  if (autoOpen) {
    closedReasoningKeys.value = new Set([...closedReasoningKeys.value, key]);
    return;
  }
  toggleKey(key);
};
/** The reasoning row that is printing right now.
 *
 * `props.reasoningItemId` can lag behind the durable page (it arrives with the
 * next view change), and when it does not match any row the thought collapsed
 * mid-stream and then re-opened — the reader saw the text vanish and jump. Fall
 * back to the newest reasoning row so the row being written stays open.
 */
const autoOpenReasoningKey = computed(() => {
  const explicit = currentReasoningRowKey.value;
  if (rows.value.some(row => row.kind === 'reasoning' && row.key === explicit)) return explicit;
  for (let index = rows.value.length - 1; index >= 0; index -= 1) {
    const row = rows.value[index];
    // Only a row the durable page still marks as running is printing. A settled
    // row must never receive the live text — that overwrote a finished thought.
    if (row.kind === 'reasoning' && row.entry.streaming) return row.key;
  }
  return explicit;
});
const hasCurrentReasoningRow = computed(() => rows.value.some(row =>
  row.kind === 'reasoning' && row.key === currentReasoningRowKey.value
));
/** 该思考条目落库后的载荷：右侧两列在条目写入后才可读，实时行直接复用。 */
const currentReasoningMetrics = computed(() => {
  const id = currentReasoningItemId.value;
  if (!id) return undefined;
  const item = (props.processItems || []).find(entry => entry.item_id === id) ||
    processItems.value.find(entry => entry.item_id === id);
  return item ? resolveModelRoundMetrics(item) ?? undefined : undefined;
});
/** Live text placed into the durable row of the round that is still printing. */
const livePlacement = computed(() =>
  placeLivePrint(rows.value, livePrint.value, livePrintKey.value, !hasNewerItems.value)
);
/** Overlay the live reasoning tail onto its durable row. The process item is
 * committed in chunks, so without this overlay the thought body only advanced
 * when a durable chunk landed and the whole panel looked like it had stopped
 * streaming. */
const displayRows = computed<ProcessRow[]>(() => {
  const text = reasoningText.value;
  // The live text of the round that is still printing goes into its own durable
  // row, never into an extra block: one round prints once.
  const placed = livePlacement.value.rows;
  if (!text) return placed;
  const key = autoOpenReasoningKey.value;
  // Only the row that is printing follows the live tail. Touching other rows here
  // let a finished round's text move while the reader was watching the new one,
  // which read as "two thoughts" with a scrambled order.
  const overlaid = placed.map(row => {
    if (row.kind !== 'reasoning' || row.key !== key) return row;
    const streamingRow = currentReasoningStreaming.value || row.entry.streaming;
    if (!streamingRow && row.entry.text.length >= text.length) return row;
    return {
      ...row,
      entry: {
        ...row.entry,
        text,
        streaming: currentReasoningStreaming.value || row.entry.streaming
      }
    };
  });
  if (hasCurrentReasoningRow.value || hasNewerItems.value) return overlaid;
  // A round whose own record has not landed yet prints in its own place: right
  // before the tool call it opened. Appending it at the bottom made the thought
  // look like it came *after* that tool, which reads as a scrambled order until
  // the durable row finally sorts itself out.
  const liveRow: ProcessRow = {
    kind: 'reasoning', key: liveReasoningRowKey.value, entry: reasoningEntry.value, liveOnly: true
  };
  const toolIndex = overlaid.findIndex(row => row.kind === 'tool' && row.entry.status === 'loading');
  const at = toolIndex >= 0 ? toolIndex : overlaid.length;
  return [...overlaid.slice(0, at), liveRow, ...overlaid.slice(at)];
});
const reasoningEntry = computed<TimelineReasoningEntry>(() => ({
  kind: 'reasoning', key: liveReasoningRowKey.value, streaming: currentReasoningStreaming.value,
  summary: '', text: reasoningText.value,
  metrics: currentReasoningMetrics.value,
  // The live row keeps the round label of the item it is printing. Without it a
  // thought that arrived before its durable row looked like an unlabelled extra
  // entry sitting next to the previous round's thought.
  modelRound: currentReasoningRound.value
}));
/** Model round of the live thought: the durable item's when it is on the page,
 * otherwise the round the item id itself carries (`…:text-<round>`). */
const currentReasoningRound = computed<number | null>(() => {
  const id = currentReasoningItemId.value;
  if (!id) return null;
  const item = (props.processItems || []).find(entry => entry.item_id === id) ||
    processItems.value.find(entry => entry.item_id === id);
  const round = Number(flattenItemPayload(item?.payload).model_round ?? item?.model_round);
  if (Number.isSafeInteger(round) && round > 0) return round;
  const suffix = Number(id.slice(id.lastIndexOf(':text-') + ':text-'.length));
  return id.includes(':text-') && Number.isSafeInteger(suffix) && suffix > 0 ? suffix : null;
});
const currentReasoningStreaming = computed(() => {
  if (!props.reasoningStreaming || TERMINAL_STATUSES.includes(String(props.status || ''))) return false;
  const item = (props.processItems || []).find(item => item.item_id === currentReasoningItemId.value) ||
    processItems.value.find(item => item.item_id === currentReasoningItemId.value);
  return !item || item.status === 'running';
});

const clearReloadTimer = (): void => {
  if (reloadTimer !== null) {
    window.clearTimeout(reloadTimer);
    reloadTimer = null;
  }
};

const toggle = (): void => {
  open.value = !open.value;
  if (open.value && !loaded.value && !loading.value) {
    clearReloadTimer();
    void load();
  } else if (open.value && loaded.value && refreshGate.pending) {
    clearReloadTimer();
    if (requestProcessRefresh(refreshGate, !loadAbort && !hasNewerItems.value)) void loadPage('refresh');
  }
};

const toggleKey = (key: string): void => {
  const next = new Set(openKeys.value);
  if (next.has(key)) next.delete(key);
  else next.add(key);
  openKeys.value = next;
};

const isRowOpen = (key: string): boolean =>
  resolveEntryOpen({ key, open: openKeys.value });

const patchViewFor = (entry: TimelineToolEntry): ToolWorkflowPatchView | null => {
  if (!patchViews.has(entry.key)) patchViews.set(entry.key, buildTimelinePatchView(entry.run, t));
  return patchViews.get(entry.key) ?? null;
};

const structuredViewFor = (entry: TimelineToolEntry): ToolWorkflowStructuredView | null => {
  if (!structuredViews.has(entry.key)) structuredViews.set(entry.key, buildTimelineStructuredView(entry.run, t));
  return structuredViews.get(entry.key) ?? null;
};

const itemIndex = (item: Record<string, unknown> | undefined): number | null => {
  const value = item?.item_index;
  return typeof value === 'number' && Number.isSafeInteger(value) ? value : null;
};

const rebuildRows = (): void => {
  const merged = new Map(processItems.value.map(item => [String(item.item_id), item]));
  if (!hasNewerItems.value) for (const item of props.processItems || []) {
    const previous = merged.get(String(item.item_id));
    if (!previous) {
      merged.set(String(item.item_id), item);
      continue;
    }
    const previousRevision = Number(previous.revision || 0);
    const incomingRevision = Number(item.revision || 0);
    const regressesToRunning = previous.status !== 'running' && item.status === 'running';
    if (incomingRevision >= previousRevision && !regressesToRunning) {
      merged.set(String(item.item_id), item);
    }
  }
  const anchors = new Map<string, number>();
  const ordered = [...merged.values()].map(item => {
    const execution = String(item.turn_id || '');
    const index = itemIndex(item) ?? Number.MAX_SAFE_INTEGER;
    anchors.set(execution, Math.min(anchors.get(execution) ?? index, index));
    const sequence = Number(flattenItemPayload(item.payload).process_seq || 0);
    return { item, execution, index, sequence };
  });
  ordered.sort((previous, incoming) =>
    (anchors.get(previous.execution)! - anchors.get(incoming.execution)!) ||
    previous.execution.localeCompare(incoming.execution) ||
    Number(previous.sequence > 0) - Number(incoming.sequence > 0) ||
    (previous.sequence || previous.index) - (incoming.sequence || incoming.index) ||
    previous.index - incoming.index);
  rows.value = buildRows(ordered.map(value => value.item));
  firstItemIndex.value = itemIndex(processItems.value[0]);
  lastItemIndex.value = itemIndex(processItems.value.at(-1));
  const keys = new Set(rows.value.map(row => row.key));
  openKeys.value = new Set([...openKeys.value].filter(key => keys.has(key) || key === currentReasoningRowKey.value));
  // Derived tool views are tied to a row revision. Drop them when a new page
  // arrives so neither an evicted row nor an outdated result stays cached.
  patchViews.clear();
  structuredViews.clear();
};

type ProcessPageDirection = 'initial' | 'older' | 'newer' | 'refresh';
let pageRetryAfter = 0;
let fillFrame: number | null = null;
let fillBudget = 4;
let pageAnchor: { key?: string; offset: number; follow: boolean } | null = null;
let anchorFrame: number | null = null;
let restoredScrollTop = 0;
let followLatest = true;
let liveFrame: number | null = null;
// 过程区自带内滚动：只在真正落后于底部时才钉底，避免每帧重复提交滚动，
// 与外层消息列表的跟随叠成两套滚动位置。
const pinBodyToBottom = (body: HTMLElement): void => {
  const maxTop = Math.max(0, body.scrollHeight - body.clientHeight);
  if (body.scrollTop < maxTop) body.scrollTop = maxTop;
};
const followLiveTail = (): void => {
  if (!open.value || hasNewerItems.value || !followLatest || liveFrame !== null) return;
  liveFrame = window.requestAnimationFrame(() => {
    liveFrame = null;
    const body = processBodyRef.value;
    if (!body || !followLatest) return;
    pinBodyToBottom(body);
    restoredScrollTop = body.scrollTop;
  });
};
watch(() => [reasoningText.value, props.reasoningStreaming, livePrint.value], followLiveTail, { flush: 'post' });
// Markdown renders asynchronously. Keep the same anchor through those height
// changes too, until the reader scrolls again, instead of anchoring empty blocks.
const restorePageAnchor = (): void => {
  if (anchorFrame !== null || !pageAnchor) return;
  anchorFrame = window.requestAnimationFrame(() => {
    anchorFrame = null;
    const body = processBodyRef.value;
    if (!body || !pageAnchor) return;
    if (pageAnchor.follow) pinBodyToBottom(body);
    else {
      const row = [...body.querySelectorAll<HTMLElement>('[data-process-key]')]
        .find(node => node.dataset.processKey === pageAnchor?.key);
      if (row) body.scrollTop += row.getBoundingClientRect().top - body.getBoundingClientRect().top - pageAnchor.offset;
    }
    restoredScrollTop = body.scrollTop;
  });
};
const fillShortPage = (): void => {
  if (fillFrame !== null || !open.value || fillBudget <= 0) return;
  fillFrame = window.requestAnimationFrame(() => {
    fillFrame = null;
    const body = processBodyRef.value;
    if (!body || body.scrollHeight > body.clientHeight + 2 || loadAbort) return;
    const direction = hasOlderItems.value ? 'older' : hasNewerItems.value ? 'newer' : null;
    if (direction) { fillBudget--; void loadPage(direction); }
  });
};

const loadPage = async (direction: ProcessPageDirection): Promise<void> => {
  const sessionId = props.sessionId.trim();
  const turnId = props.turnId.trim();
  if (!sessionId || !turnId || loadAbort || !open.value) return;
  const initial = direction === 'initial';
  const older = direction === 'older';
  const refresh = direction === 'refresh';
  if (older && (!hasOlderItems.value || firstItemIndex.value === null)) return;
  if (direction === 'newer' && (!hasNewerItems.value || lastItemIndex.value === null)) return;
  if (refresh && hasNewerItems.value) return; // Never move a reader away from history.
  const controller = new AbortController();
  loadAbort = controller;
  loading.value = initial;
  loadingMore.value = !initial;
  error.value = false;
  pageError.value = false;
  try {
    // A high exclusive bound requests the latest page with an indexed DESC
    // query. Subsequent pages use the actual first/last durable item index.
    const params = initial ? { item_before: Number.MAX_SAFE_INTEGER, limit: PROCESS_ITEM_PAGE_SIZE }
      : older ? { item_before: firstItemIndex.value, limit: PROCESS_ITEM_PAGE_SIZE }
      : { item_after: refresh ? (itemIndex(processItems.value.at(-20)) ?? firstItemIndex.value ?? 0) - 1 : lastItemIndex.value,
          limit: PROCESS_ITEM_PAGE_SIZE };
    const response = await getThreadLogTurn(sessionId, turnId, params, { signal: controller.signal });
    if (controller.signal.aborted) return;
    const turn = response.data?.data?.turn;
    if (!Array.isArray(turn?.items)) throw new Error('Invalid process page');
    const batch = turn.items as Array<Record<string, unknown>>;
    // Capture geometry immediately before applying the page, after any user
    // scrolling during the request. Total-height deltas cannot anchor a window
    // that adds rows at one edge and evicts rows at the other.
    const body = processBodyRef.value;
    const top = body?.getBoundingClientRect().top ?? 0;
    const anchor = body && [...body.querySelectorAll<HTMLElement>('[data-process-key]')]
      .find(node => node.getBoundingClientRect().bottom > top);
    const anchorKey = anchor?.dataset.processKey;
    const anchorOffset = anchor ? anchor.getBoundingClientRect().top - top : 0;
    const follow = initial || (refresh && body && body.scrollHeight - body.clientHeight - body.scrollTop <= 72);
    pageAnchor = { key: anchorKey, offset: anchorOffset, follow: Boolean(follow) };
    followLatest = Boolean(follow);
    if (initial) {
      processItems.value = batch;
      hasOlderItems.value = Boolean(turn.has_older ?? turn.has_more);
      hasNewerItems.value = Boolean(turn.has_newer);
    } else if (batch.length) {
      const byId = new Map(processItems.value.map(item => [String(item.item_id), item]));
      for (const item of batch) {
        const previous = byId.get(String(item.item_id));
        if (!previous || Number(item.revision || 0) >= Number(previous.revision || 0)) byId.set(String(item.item_id), item);
      }
      const merged = [...byId.values()].sort((a, b) => (itemIndex(a) ?? 0) - (itemIndex(b) ?? 0));
      const evicted = merged.length > PROCESS_ITEM_WINDOW;
      processItems.value = older ? merged.slice(0, PROCESS_ITEM_WINDOW) : merged.slice(-PROCESS_ITEM_WINDOW);
      if (older) {
        hasOlderItems.value = Boolean(turn.has_older ?? turn.has_more);
        hasNewerItems.value ||= evicted;
      } else {
        hasNewerItems.value = Boolean(turn.has_newer ?? turn.has_more);
        hasOlderItems.value ||= evicted;
      }
    } else if (older) hasOlderItems.value = false;
    else hasNewerItems.value = false;
    rebuildRows();
    loaded.value = true;
    await nextTick();
    if (controller.signal.aborted || !body) return;
    if (follow) pinBodyToBottom(body);
    else if (anchorKey) {
      const restored = [...body.querySelectorAll<HTMLElement>('[data-process-key]')]
        .find(node => node.dataset.processKey === anchorKey);
      if (restored) body.scrollTop += restored.getBoundingClientRect().top - body.getBoundingClientRect().top - anchorOffset;
    }
    if (older && !hasOlderItems.value) {
      body.scrollTop = 0;
      pageAnchor = null;
    }
    restoredScrollTop = body.scrollTop;
    restorePageAnchor();
  } catch {
    if (!controller.signal.aborted) {
      if (initial) error.value = true;
      else pageError.value = true;
      pageRetryAfter = Date.now() + 1500;
    }
  } finally {
    if (loadAbort === controller) {
      loadAbort = null;
      loading.value = false;
      loadingMore.value = false;
      if (!pageError.value && !error.value) fillShortPage();
      if (!pageError.value && !error.value && open.value && loaded.value &&
          completeProcessRefresh(refreshGate, !hasNewerItems.value)) {
        void loadPage('refresh');
      }
    }
  }
};

const load = (): Promise<void> => loadPage('initial');
const handleProcessScroll = (): void => {
  const body = processBodyRef.value;
  if (body) followLatest = body.scrollHeight - body.clientHeight - body.scrollTop <= 72;
  if (!body || loadingMore.value || Date.now() < pageRetryAfter) return;
  if (Math.abs(body.scrollTop - restoredScrollTop) > 2) pageAnchor = null;
  fillBudget = 4;
  if (body.scrollTop <= 96 && hasOlderItems.value) void loadPage('older');
  else if (body.scrollHeight - body.clientHeight - body.scrollTop <= 96 && hasNewerItems.value) void loadPage('newer');
};
// A page containing only filtered items may not create a scrollbar. A wheel
// gesture must still be able to continue reading it without a load button.
const handleProcessWheel = (event: WheelEvent): void => {
  pageAnchor = null;
  if (event.deltaY < 0) followLatest = false;
  const body = processBodyRef.value;
  if (!body || body.scrollHeight > body.clientHeight + 2 || Date.now() < pageRetryAfter) return;
  fillBudget = 4;
  void loadPage(event.deltaY < 0 ? 'older' : 'newer');
};

const resetState = (): void => {
  clearReloadTimer();
  refreshGate.pending = false;
  loadAbort?.abort();
  loadAbort = null;
  // 虚拟列表复用行：新轮次按它自己的默认开合重新起（最新那一轮仍铺开）。
  open.value = Boolean(props.defaultOpen);
  loading.value = false;
  error.value = false;
  loaded.value = false;
  rows.value = [];
  pageError.value = false;
  pageRetryAfter = 0;
  fillBudget = 4;
  if (fillFrame !== null) window.cancelAnimationFrame(fillFrame);
  fillFrame = null;
  if (anchorFrame !== null) window.cancelAnimationFrame(anchorFrame);
  anchorFrame = null;
  if (liveFrame !== null) window.cancelAnimationFrame(liveFrame);
  liveFrame = null;
  followLatest = true;
  pageAnchor = null;
  processItems.value = [];
  hasOlderItems.value = false;
  hasNewerItems.value = false;
  firstItemIndex.value = null;
  lastItemIndex.value = null;
  openKeys.value = new Set();
  fallbackReasoningKey.value = 'projected:0';
  // 展开态沿用（默认展开的行复位后仍铺开）时不要丢掉已挂载的滚动容器引用。
  if (!open.value) processBodyRef.value = null;
  patchViews.clear();
  structuredViews.clear();
};

// 轮次身份变化（虚拟列表行复用）即复位；轮次仍在运行时步数会增长，展开态跟随刷新。
watch(() => [props.sessionId, props.turnId], () => {
  resetState();
  ensureLoaded();
});

// 默认展开的那一轮（最近的工作过程）进来就拉持久条目，不等用户点开。
onMounted(ensureLoaded);

// Some legacy row sources do not yet carry `reasoning_item_id`. Their current
// preview still represents one model round; advance a local identity when its
// text clears and starts again so a later thought is appended, never recycled.
watch(
  () => [currentReasoningItemId.value, reasoningText.value] as const,
  ([itemId, text], [previousItemId, previousText]) => {
    if (itemId || !text || previousItemId || !previousText) return;
    const sequence = Number(fallbackReasoningKey.value.split(':')[1] || '0') + 1;
    fallbackReasoningKey.value = `projected:${sequence}`;
  }
);

/**
 * The lazy log is deliberately not refetched for every reasoning tail.  Once
 * its current row exists, replace only that shallow row's entry in place; Vue
 * keeps all other keyed process DOM stable and the live text cannot jump to a
 * completed entry above it.
 */
const syncCurrentReasoningRow = (): void => {
  if (!loaded.value) return;
  let changed = false;
  // A subsequent model request starts a different item. Mark the preceding
  // thought final immediately, before the debounced log refresh supplies its
  // durable status, so an old row never keeps the live spinner.
  for (let index = 0; index < rows.value.length; index += 1) {
    const row = rows.value[index];
    if (row.kind !== 'reasoning' || !row.entry.streaming || row.key === currentReasoningRowKey.value) continue;
    rows.value[index] = {
      ...row,
      entry: { ...row.entry, streaming: false }
    };
    changed = true;
  }
  if (reasoningText.value) {
    const targetKey = currentReasoningRowKey.value;
    const index = rows.value.findIndex((row) => row.kind === 'reasoning' && row.key === targetKey);
    const current = index >= 0 ? rows.value[index] : null;
    if (current?.kind === 'reasoning') {
      const next = { ...reasoningEntry.value };
      if (!next.streaming && current.entry.text.length > next.text.length) {
        next.text = current.entry.text;
        next.summary = reasoningPreview(next.text);
      }
      if (current.entry.text !== next.text || current.entry.streaming !== next.streaming) {
        rows.value[index] = { ...current, entry: { ...next, key: current.key } };
        changed = true;
      }
    }
  }
  if (changed) triggerRef(rows);
};
watch(
  () => [currentReasoningItemId.value, reasoningText.value, currentReasoningStreaming.value, loaded.value],
  syncCurrentReasoningRow
);

// The final-answer identity can be corrected after a streamed assistant item
// gains tool_calls. Reclassify the already loaded durable rows immediately:
// waiting for the debounced page refresh left that item's prose hidden for the
// whole tool run, then made it pop back into place on completion.
watch(
  () => [props.finalItemId, props.processRevision],
  () => {
    if (!open.value || !loaded.value) return;
    rebuildRows();
    restorePageAnchor();
  }
);

// A tool that just started (or a new model round) is already in the view row's
// `processItems`. Rebuild the rows from it immediately: waiting for the debounced
// page refresh left the fold showing the previous phase for the whole first part
// of a tool run, which reads as "it froze right when the tool started".
watch(
  () => props.processItems,
  () => {
    if (!open.value || !loaded.value) return;
    rebuildRows();
    syncCurrentReasoningRow();
  },
  { flush: 'post' }
);

// Debounce structural/phase changes; individual text deltas patch only their
// live row. A phase ending also reloads the complete durable reasoning text.
watch(
  () => [props.count, props.finalItemId, props.status, Boolean(props.reasoningStreaming), props.processRevision, props.refreshRevision, props.activity?.item_id, props.activity?.kind],
  () => {
    refreshGate.pending = true;
    if (!open.value || (!loaded.value && !loadAbort)) return;
    if (reloadTimer !== null) return;
    reloadTimer = window.setTimeout(() => {
      reloadTimer = null;
      if (requestProcessRefresh(refreshGate, open.value && loaded.value && !loadAbort && !hasNewerItems.value)) {
        void loadPage('refresh');
      }
    }, 120);
  }
);
onBeforeUnmount(() => {
  if (liveFrame !== null) window.cancelAnimationFrame(liveFrame);
  if (anchorFrame !== null) window.cancelAnimationFrame(anchorFrame);
  if (fillFrame !== null) window.cancelAnimationFrame(fillFrame);
  clearReloadTimer();
  refreshGate.pending = false;
  loadAbort?.abort();
});

const buildRows = (items: Array<Record<string, unknown>>): ProcessRow[] => {
  const rows: ProcessRow[] = [];
  if (!Array.isArray(items) || items.length === 0) return rows;
  // 最后一条助手消息的正文就是正式回复（由正文区渲染），不进过程区。
  // The view row owns the terminal answer identity. Inferring it from the
  // currently loaded page made an intermediate model print disappear whenever
  // the page was truncated or a late item arrived.
  const lastAssistantId = String(props.finalItemId || '');
  // 条目装配（含压缩条目的身份判定）在 turnProcessRows 里，与桌面端同口径并单独测试。
  const { slots, mappedItems } = collectProcessSlots(items);
  if (!slots.length) return rows;
  // The process endpoint can overlap a durable assistant row with the live
  // hand-off row while a model round is being committed.  Those rows have
  // different ids but represent one visible identity.  Collapse by execution
  // turn and model round before creating reasoning entries; otherwise the chat
  // area shows the same thinking step twice.
  const selectedMessages = new Map<string, ProcessSlot>();
  const messageIdentity = (item: Record<string, unknown>): string => {
    const payload = flattenItemPayload(item.payload);
    const turnId = String(item.turn_id || payload.turn_id || '');
    const round = Number(item.model_round ?? payload.model_round ?? 0);
    return turnId ? `${turnId}\u0000${Number.isFinite(round) ? round : 0}` : String(item.item_id || '');
  };
  const messageScore = (item: Record<string, unknown>): number => {
    const payload = flattenItemPayload(item.payload);
    return String(payload.content || '').length + String(payload.reasoning || payload.reasoning_content || '').length;
  };
  for (const slot of slots) {
    if (slot.type !== 'message') continue;
    const identity = messageIdentity(slot.item);
    const current = selectedMessages.get(identity);
    if (!current || messageScore(slot.item) > messageScore(current.item) ||
      (messageScore(slot.item) === messageScore(current.item) &&
       String(slot.item.item_id || '').endsWith(`:text-${String(slot.item.model_round ?? flattenItemPayload(slot.item.payload).model_round ?? 0)}`))) {
      selectedMessages.set(identity, slot);
    }
  }
  const dedupedSlots = slots.filter((slot) => {
    if (slot.type !== 'message') return true;
    const identity = messageIdentity(slot.item);
    return selectedMessages.get(identity) === slot;
  });
  // run 折叠（call/output/result 配对）复用既有链路；有界窗口与折叠提示同投影语义。
  const runs = buildWorkflowToolRuns(mappedItems);
  const entryByItemId = new Map<string, TimelineToolEntry>();
  for (const run of runs) {
    const entry = buildTimelineToolEntry(run, t);
    entryByItemId.set(String(run.key), entry);
    for (const item of [run.callItem, run.outputItem, run.resultItem]) {
      if (item) entryByItemId.set(String(item.id ?? ''), entry);
    }
  }
  const emittedTools = new Set<string>();
  for (const slot of dedupedSlots) {
    if (slot.type === 'tool') {
      const entry = entryByItemId.get(String(slot.item?.item_id || ''));
      if (entry && !emittedTools.has(entry.key)) {
        emittedTools.add(entry.key);
        // 行键直接就是条目身份：自动开合按条目 key 判定（见 timelineCommandFold），
        // 这里再加前缀会让「运行中的执行命令」永远匹配不上。思考行同理用自己的
        // `reasoning:` 身份，两类行不会撞键。
        rows.push({ kind: 'tool', key: entry.key, entry });
      }
      continue;
    }
    const payload = flattenItemPayload(slot.item?.payload);
    const itemId = String(slot.item?.item_id || '');
    const persistedReasoning = typeof payload.reasoning === 'string'
      ? payload.reasoning.trim()
      : typeof payload.reasoning_content === 'string' ? payload.reasoning_content.trim() : '';
    // The bounded display row carries only the newest reasoning preview. Merge
    // it into its durable assistant item so it stays at the right point in the
    // timeline instead of being pinned above all process records.
    const isCurrentReasoning = itemId === currentReasoningItemId.value;
    // The thread-view row contains the newest bounded preview. Prefer it for
    // its matching durable item so the active entry updates without a reload.
    const reasoning = (isCurrentReasoning && currentReasoningStreaming.value ? reasoningText.value : '') || persistedReasoning ||
      (isCurrentReasoning ? reasoningText.value : '');
    if (reasoning) {
      const key = `reasoning:${itemId}`;
      const round = Number(payload.model_round ?? slot.item?.model_round);
      rows.push({
        kind: 'reasoning',
        key,
        entry: {
          kind: 'reasoning', key,
          streaming: isCurrentReasoning && currentReasoningStreaming.value,
          summary: reasoningPreview(reasoning), text: reasoning,
          metrics: resolveModelRoundMetrics(slot.item) ?? undefined,
          modelRound: Number.isSafeInteger(round) && round > 0 ? round : null
        }
      });
    }
    const content = typeof payload.content === 'string' ? payload.content.trim() : '';
    if (content && (itemId !== lastAssistantId || (Array.isArray(payload.tool_calls) && payload.tool_calls.length > 0))) {
      rows.push({ kind: 'print', key: `print:${itemId}`, text: content });
    }
  }
  return rows;
};
</script>

<style scoped>
/* 过程条与 MessageTimelineBlocks 的 .timeline-process-head 同一形态（样式为 scoped，各自持有）。 */
/* 卡片容器：收起时是浅暖底圆角胶囊，展开后是白底细边卡片，与气泡正文明确分区。 */
.timeline-turn-process {
  width: 100%;
  min-width: 0;
  background: transparent;
}

.timeline-turn-process.is-open {
  background: transparent;
}

.timeline-process-head {
  display: flex;
  align-items: center;
  gap: 8px;
  box-sizing: border-box;
  width: 100%;
  height: 40px;
  padding: 0 24px;
  border: 0;
  border-radius: 0;
  background: transparent;
  color: var(--mz-text-secondary, #3d3d3d);
  font-size: calc(14px * var(--messenger-font-scale, 1));
  text-align: left;
  cursor: pointer;
}

/* The work-process row is an unobtrusive disclosure, not a selected list row.
   Hover feedback lives on the chevron button so scanning the timeline remains calm. */
.timeline-process-head:hover {
  background: transparent;
}

.timeline-process-head:focus-visible {
  outline: none;
}

.timeline-process-head:focus-visible .timeline-process-gutter::before {
  border-color: rgba(var(--ui-accent-rgb), 0.48);
  box-shadow: 0 0 0 2px rgba(var(--ui-accent-rgb), 0.14);
}

.timeline-process-gutter {
  position: relative;
  flex: 0 0 auto;
  align-self: stretch;
  width: 26px;
}

.timeline-process-gutter::before {
  content: '';
  position: absolute;
  top: 8px;
  bottom: 8px;
  left: 1px;
  width: 24px;
  box-sizing: border-box;
  border: 1px solid var(--mz-border, #e8e6e3);
  border-radius: 10px;
  background: var(--mz-surface, #ffffff);
  box-shadow: 0 1px 2px rgba(31, 35, 41, 0.06);
  transition: border-color 0.16s ease, box-shadow 0.16s ease;
}

.timeline-process-gutter:hover::before {
  border-color: var(--mz-border-strong, #d8d5d0);
  box-shadow: 0 2px 5px rgba(31, 35, 41, 0.08);
}

.timeline-process-arrow {
  position: absolute;
  z-index: 1;
  top: 50%;
  left: 5px;
  width: 16px;
  margin-top: -8px;
  color: var(--mz-text-muted, #8a8f99);
  font-size: 14px;
  line-height: 16px;
  text-align: center;
  transition: transform 0.16s ease;
}

.timeline-process-arrow.is-open {
  transform: rotate(90deg);
}

.timeline-process-title {
  flex: 0 0 auto;
  font-weight: 500;
}

.timeline-process-count {
  flex: 0 0 auto;
  padding: 0;
  border-radius: 0;
  background: transparent;
  color: var(--mz-text-muted, #8a8f99);
  font-size: 13px;
  font-weight: 400;
  line-height: inherit;
  white-space: nowrap;
}

.timeline-process-latest {
  flex: 1 1 auto;
  min-width: 0;
  color: var(--mz-text-muted, #8a8f99);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.timeline-process-duration {
  flex: 0 0 auto;
  color: var(--mz-text-muted, #8a8f99);
  font-family: ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace;
  font-size: 12px;
  white-space: nowrap;
}

/* 过程体与细滚动条共处一层：滚动条贴过程体右缘覆盖显示，不占布局宽度。 */
.timeline-process-scroll {
  position: relative;
  width: 100%;
  min-width: 0;
}

/* 过程体限高滚动：一次工作过程固定在同一区域内展开，长轮次不撑开整条消息。 */
.timeline-process-body {
  width: 100%;
  min-width: 0;
  max-height: min(420px, 48vh);
  overflow-y: auto;
  overscroll-behavior: contain;
  overflow-anchor: none;
}

.timeline-process-note {
  padding: 4px 24px;
  font-size: 12px;
  color: var(--mz-text-muted, #8a8f99);
}

.timeline-process-retry {
  margin: 0 24px 4px;
  padding: 2px 10px;
  border: 1px solid var(--border-color, #ddd);
  border-radius: 6px;
  background: transparent;
  font-size: 12px;
  cursor: pointer;
}

.timeline-process-page-state {
  display: block;
  max-width: calc(100% - 48px);
  margin: 8px 24px 12px 52px;
  padding: 5px 10px;
  border: 1px solid rgba(100, 116, 139, 0.22);
  border-radius: 6px;
  background: var(--mz-surface, #fff);
  color: var(--mz-text-secondary, #64748b);
  font-size: 12px;
  cursor: default;
}

.timeline-process-page-state:hover {
  border-color: rgba(59, 130, 246, 0.38);
  color: var(--mz-text, #1f2937);
}

.timeline-process-page-state[aria-busy="true"] {
  cursor: wait;
  opacity: 0.65;
}

/* 中间打印块度量与投影正文块一致：全宽、左右 24px、上下 6px。 */
.timeline-body-block {
  position: relative;
  width: 100%;
  min-width: 0;
  padding: 6px 24px;
  color: var(--mz-text, #1f2329);
  font-size: calc(14px * var(--messenger-font-scale, 1));
  line-height: 1.7;
}

/* 流式实时行：与正文块同度量，色度略降 + 尾部闪烁光标，提示内容仍在生成。 */
.timeline-live-print {
  color: var(--mz-text-secondary, #3d3d3d);
}

.timeline-live-print::after {
  content: '';
  display: inline-block;
  width: 2px;
  height: 1em;
  margin-left: 2px;
  vertical-align: -0.15em;
  background: var(--mz-primary, var(--ui-accent-ink));
  animation: timeline-live-print-caret 0.9s steps(1) infinite;
}

@keyframes timeline-live-print-caret {
  50% {
    opacity: 0;
  }
}
</style>
