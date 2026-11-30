<template>
  <div
    class="cx-cmp-overlay"
    role="dialog"
    aria-modal="true"
    aria-labelledby="cx-cmp-title"
    @mousedown.self="emit('close')"
    @keydown.esc.stop.prevent="emit('close')"
  >
    <div class="cx-cmp-card">
      <div class="cx-cmp-head">
        <i class="fa-solid fa-box-archive cx-cmp-icon" aria-hidden="true"></i>
        <span id="cx-cmp-title" class="cx-cmp-title">
          {{ t('chat.contextWindow.compactionSummaryTitle') }}
        </span>
        <button
          ref="closeRef"
          class="cx-cmp-close"
          type="button"
          :aria-label="t('common.close')"
          @click="emit('close')"
        >
          <i class="fa-solid fa-xmark" aria-hidden="true"></i>
        </button>
      </div>

      <div v-if="metaText" class="cx-cmp-sub">{{ metaText }}</div>
      <div class="cx-cmp-source">
        <span class="cx-cmp-source-label">{{ t('chat.contextWindow.compactionSourceLabel') }}</span>
        <span class="cx-cmp-source-text" :class="{ 'is-muted': !sourcePreview }">
          {{ sourcePreview || t('chat.contextWindow.compactionSourceUnknown') }}
        </span>
      </div>
      <div v-if="estimateNote" class="cx-cmp-note">
        {{ t('chat.contextWindow.compactionEstimateNote') }}
      </div>
      <div class="cx-cmp-divider"></div>

      <div class="cx-cmp-body" aria-live="polite">
        <div v-if="state.loading" class="cx-cmp-state">
          <span class="cx-cmp-spinner" aria-hidden="true"></span>
          <span>{{ t('chat.contextWindow.compactionSummaryLoading') }}</span>
        </div>
        <div v-else-if="state.unavailable" class="cx-cmp-state">
          {{ t('chat.contextWindow.compactionSummaryUnavailable') }}
        </div>
        <div v-else-if="state.failed" class="cx-cmp-state cx-cmp-state--error">
          {{ t('chat.contextWindow.compactionSummaryFailed') }}
        </div>
        <div v-else-if="state.noSummary" class="cx-cmp-state">
          {{ t('chat.contextWindow.compactionNoResult') }}
        </div>
        <pre v-else class="cx-cmp-text">{{ state.text }}</pre>
      </div>
    </div>
  </div>
</template>

<script setup lang="ts">
import { computed, onMounted, ref } from 'vue';

import { useI18n } from '@/i18n';
import type { CompactionDetailState } from '@/components/chat/contextWindowView';

const props = defineProps<{
  state: CompactionDetailState;
  sources: string[];
  metrics: string;
  sourcePreview: string;
  estimateNote: boolean;
}>();

const emit = defineEmits<{ close: [] }>();

const { t } = useI18n();
const closeRef = ref<HTMLButtonElement | null>(null);

const metaText = computed(() =>
  [...props.sources, props.metrics].filter((part) => part !== '').join(' · ')
);

onMounted(() => {
  closeRef.value?.focus();
});
</script>

<style scoped>
.cx-cmp-overlay {
  position: fixed;
  inset: 0;
  z-index: 2150;
  display: flex;
  align-items: center;
  justify-content: center;
  padding: 12px;
  background: rgba(15, 18, 22, 0.35);
}

.cx-cmp-card {
  display: flex;
  flex-direction: column;
  box-sizing: border-box;
  gap: 8px;
  width: min(620px, calc(100vw - 24px));
  height: min(560px, calc(100vh - 24px));
  padding: 20px;
  border: 1px solid var(--mz-border, #e8e6e3);
  border-radius: 12px;
  background: var(--mz-surface, #ffffff);
  box-shadow: 0 16px 48px rgba(15, 18, 22, 0.24);
}

.cx-cmp-head {
  display: flex;
  align-items: center;
  gap: 8px;
  height: 24px;
  min-width: 0;
}

.cx-cmp-icon {
  flex: 0 0 auto;
  color: #b45309;
  font-size: 13px;
}

.cx-cmp-title {
  flex: 1 1 auto;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  color: var(--mz-text, #1f2329);
  font-size: 15px;
  font-weight: 700;
}

.cx-cmp-close {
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

.cx-cmp-close:hover,
.cx-cmp-close:focus-visible {
  background: var(--mz-hover, #f1efec);
}

.cx-cmp-sub {
  overflow: hidden;
  color: var(--mz-text-secondary, #3d3d3d);
  font-size: 12px;
  line-height: 18px;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.cx-cmp-note {
  color: var(--mz-text-muted, #8a8f99);
  font-size: 11px;
  line-height: 16px;
}

.cx-cmp-source {
  display: flex;
  align-items: baseline;
  gap: 6px;
  min-width: 0;
  font-size: 12px;
  line-height: 18px;
}

.cx-cmp-source-label {
  flex: 0 0 auto;
  color: #b45309;
  font-weight: 700;
}

.cx-cmp-source-text {
  min-width: 0;
  overflow: hidden;
  color: var(--mz-text-secondary, #3d3d3d);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.cx-cmp-source-text.is-muted {
  color: var(--mz-text-muted, #8a8f99);
}

.cx-cmp-divider {
  height: 1px;
  background: var(--mz-border, #e8e6e3);
}

.cx-cmp-body {
  flex: 1 1 auto;
  min-height: 0;
  overflow-y: auto;
}

.cx-cmp-state {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 12px 2px;
  color: var(--mz-text-muted, #8a8f99);
  font-size: 12px;
  line-height: 1.6;
}

.cx-cmp-state--error {
  color: var(--mz-danger, #d04a43);
}

.cx-cmp-spinner {
  width: 12px;
  height: 12px;
  border: 2px solid rgba(31, 35, 41, 0.14);
  border-top-color: var(--mz-primary, #f97316);
  border-radius: 50%;
  animation: cx-cmp-spin 640ms linear infinite;
}

@keyframes cx-cmp-spin {
  to { transform: rotate(360deg); }
}

.cx-cmp-text {
  margin: 0;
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
