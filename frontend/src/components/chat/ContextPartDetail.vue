<template>
  <div class="cx-detail-overlay" @mousedown.self="emit('close')">
    <div class="cx-detail-card cx-detail-card--part" :style="cardStyle" role="dialog" aria-modal="true">
      <div class="cx-detail-head">
        <span class="cx-detail-dot" :style="{ background: palette.ink }"></span>
        <span class="cx-detail-title">{{ state.label }}</span>
        <button class="cx-detail-close" type="button" :aria-label="t('common.close')" @click="emit('close')">
          <i class="fa-solid fa-xmark" aria-hidden="true"></i>
        </button>
      </div>
      <div class="cx-detail-sub">{{ state.tokensText }} token · {{ state.pctText }}</div>
      <div class="cx-detail-divider"></div>
      <div class="cx-detail-body">
        <div v-for="row in visibleRows" :key="`${row.tag}-${row.name}-${row.count}-${row.item}`" class="cx-part-row">
          <button
            class="cx-part-row-main"
            type="button"
            :class="{ 'is-open': state.openRow === row.item }"
            @click="emit('toggle-row', row)"
          >
            <i
              :class="[
                'fa-solid',
                state.openRow === row.item ? 'fa-chevron-down' : 'fa-chevron-right'
              ]"
              class="cx-part-row-chevron"
              aria-hidden="true"
            ></i>
            <span class="cx-part-row-dot" :style="{ background: paletteFor(row.slot).ink }"></span>
            <span class="cx-part-row-label">{{ row.label }}</span>
            <span class="cx-part-row-bar">
              <span class="cx-part-row-bar-fill" :style="{ width: barWidth(row) }"></span>
            </span>
            <span class="cx-part-row-value">{{ row.tokensText }}</span>
          </button>
          <div v-if="state.openRow === row.item" class="cx-part-row-body">
            <div v-if="state.rowLoading" class="cx-detail-note">{{ t('common.loading') }}</div>
            <div v-else-if="state.rowUnavailable" class="cx-detail-note">
              {{ t('chat.contextWindow.textReleased') }}
            </div>
            <pre v-else-if="state.rowText && !state.rowCalls.length" class="cx-detail-text">{{ state.rowText }}</pre>
            <ContextCallsPanel
              v-if="state.rowCalls.length"
              :calls="state.rowCalls"
              :tail="state.rowText"
              :open-key="state.openCallKey"
              :text="state.callText"
              :loading="state.callLoading"
              :unavailable="state.callUnavailable"
              @toggle="emit('toggle-call', $event)"
            />
          </div>
        </div>
        <button
          v-if="rowRemaining > 0"
          class="cx-part-more"
          type="button"
          @click="rowLimit += ROW_PAGE"
        >
          {{ t('chat.contextWindow.rowsMore', { count: rowRemaining }) }}
        </button>
      </div>
    </div>
  </div>
</template>

<script setup lang="ts">
import { computed, ref, watch } from 'vue';

import { useI18n } from '@/i18n';
import ContextCallsPanel from '@/components/chat/ContextCallsPanel.vue';
import {
  paletteFor,
  type ContextCallEntry,
  type ContextDetailRow,
  type PartDetailState
} from '@/components/chat/contextWindowView';

const props = defineProps<{ state: PartDetailState }>();

const emit = defineEmits<{
  close: [];
  'toggle-row': [row: ContextDetailRow];
  'toggle-call': [call: ContextCallEntry];
}>();

const { t } = useI18n();

const palette = computed(() => paletteFor(props.state.slot));

/** A repeated part can hold 100+ rows; mount only a page at a time. */
const ROW_PAGE = 8;
const rowLimit = ref(ROW_PAGE);
const visibleRows = computed(() => props.state.rows.slice(0, rowLimit.value));
const rowRemaining = computed(() =>
  Math.max(0, props.state.rows.length - visibleRows.value.length)
);

watch(
  () => props.state.rows,
  () => {
    rowLimit.value = ROW_PAGE;
  }
);

const cardStyle = computed(() => {
  // Keep the visible rows and an opened row's call list inside the sheet; the
  // body still scrolls for long argument blocks.
  const calls = props.state.openRow >= 0 ? Math.min(6, props.state.rowCalls.length) : 0;
  const opened = props.state.openRow >= 0 ? 50 : 0;
  const byRows =
    150 +
    visibleRows.value.length * 34 +
    (rowRemaining.value > 0 ? 30 : 0) +
    calls * 30 +
    opened;
  const height = Math.min(540, Math.max(260, byRows));
  return { height: `${height}px` };
});

const barWidth = (row: ContextDetailRow): string => `${Math.max(2, Math.round(72 * row.ratio))}px`;
</script>

<style scoped>
.cx-detail-overlay {
  position: fixed;
  inset: 0;
  z-index: 2100;
  display: flex;
  align-items: center;
  justify-content: center;
  padding: 12px;
  background: rgba(15, 18, 22, 0.35);
}

.cx-detail-card {
  display: flex;
  flex-direction: column;
  gap: 8px;
  box-sizing: border-box;
  width: min(560px, calc(100vw - 24px));
  padding: 20px;
  border: 1px solid var(--mz-border, #e8e6e3);
  border-radius: 12px;
  background: var(--mz-surface, #ffffff);
  box-shadow: 0 16px 48px rgba(15, 18, 22, 0.24);
}

.cx-detail-head {
  display: flex;
  align-items: center;
  gap: 8px;
  height: 24px;
}

.cx-detail-dot {
  flex: 0 0 auto;
  width: 8px;
  height: 8px;
  border-radius: 4px;
}

.cx-detail-title {
  flex: 1 1 auto;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-size: 15px;
  font-weight: 700;
  color: var(--mz-text, #1f2329);
}

.cx-detail-close {
  flex: 0 0 auto;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 24px;
  height: 24px;
  border: 0;
  border-radius: 6px;
  background: transparent;
  color: var(--mz-text-muted, #8a8f99);
  font-size: 16px;
  cursor: pointer;
}

.cx-detail-close:hover {
  background: var(--mz-hover, #f1efec);
}

.cx-detail-sub {
  height: 18px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  color: var(--mz-text-muted, #8a8f99);
  font-size: 12px;
  line-height: 18px;
}

.cx-detail-divider {
  height: 1px;
  background: var(--mz-border, #e8e6e3);
}

.cx-detail-body {
  flex: 1 1 auto;
  min-height: 0;
  overflow-y: auto;
  display: flex;
  flex-direction: column;
  gap: 2px;
}

.cx-part-row-main {
  display: flex;
  align-items: center;
  gap: 10px;
  width: 100%;
  height: 30px;
  padding: 0;
  border: 0;
  border-radius: 6px;
  background: transparent;
  color: var(--mz-text, #1f2329);
  font: inherit;
  text-align: left;
  cursor: pointer;
}

.cx-part-row-main:hover,
.cx-part-row-main.is-open {
  background: var(--mz-hover, #f1efec);
}

.cx-part-row-chevron {
  flex: 0 0 auto;
  width: 9px;
  margin-left: 7px;
  color: var(--mz-text-muted, #8a8f99);
  font-size: 9px;
}

.cx-part-row-dot {
  flex: 0 0 auto;
  width: 6px;
  height: 6px;
  margin-left: 6px;
  border-radius: 3px;
}

.cx-part-row-label {
  flex: 1 1 auto;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-size: 13px;
  font-weight: 500;
}

.cx-part-row-bar {
  flex: 0 0 auto;
  width: 72px;
  height: 4px;
  border-radius: 2px;
  background: var(--mz-selected, #edeae6);
  overflow: hidden;
}

.cx-part-row-bar-fill {
  display: block;
  height: 100%;
  border-radius: 2px;
}

.cx-part-row-value {
  flex: 0 0 auto;
  width: 72px;
  text-align: right;
  color: var(--mz-text-secondary, #3d3d3d);
  font-size: 12px;
  font-variant-numeric: tabular-nums;
}

.cx-part-row-body {
  padding: 0 2px;
}

.cx-part-more {
  align-self: flex-start;
  height: 26px;
  margin: 4px 0 2px 23px;
  padding: 0 8px;
  border: 1px solid var(--mz-border, #e8e6e3);
  border-radius: 6px;
  background: transparent;
  color: var(--mz-text-secondary, #3d3d3d);
  font: inherit;
  font-size: 10.5px;
  cursor: pointer;
}

.cx-part-more:hover {
  background: var(--mz-hover, #f1efec);
}

.cx-part-more:focus-visible {
  outline: 2px solid var(--mz-primary, #f97316);
  outline-offset: 2px;
}

.cx-detail-note {
  padding: 6px 8px;
  color: var(--mz-text-muted, #8a8f99);
  font-size: 12px;
  line-height: 1.6;
}

.cx-detail-text {
  margin: 6px 0;
  padding: 8px 10px;
  border-radius: 6px;
  background: var(--mz-hover, #f1efec);
  color: var(--mz-text, #1f2329);
  font-family: "SFMono-Regular", Consolas, "Liberation Mono", Menlo, monospace;
  font-size: 11.5px;
  line-height: 1.6;
  white-space: pre-wrap;
  word-break: break-word;
}
</style>
