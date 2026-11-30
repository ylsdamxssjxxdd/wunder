<script setup lang="ts">
import { computed, ref, watch } from 'vue';

import { useI18n } from '@/i18n';
import {
  contextCallLabel,
  type ContextCallEntry
} from '@/components/chat/contextWindowView';

const props = defineProps<{
  calls: ContextCallEntry[];
  openKey: string;
  text: string;
  loading: boolean;
  unavailable: boolean;
}>();

const emit = defineEmits<{ toggle: [call: ContextCallEntry] }>();

const { t } = useI18n();
/** A long turn can hold dozens of calls; only this many rows are mounted. */
const PAGE = 12;
const limit = ref(PAGE);

const visibleCalls = computed(() => props.calls.slice(0, limit.value));
const remaining = computed(() => Math.max(0, props.calls.length - visibleCalls.value.length));

watch(
  () => props.calls,
  () => {
    limit.value = PAGE;
  }
);

const ariaLabel = (call: ContextCallEntry): string => {
  const label = contextCallLabel(call, t);
  const action = props.openKey === call.key
    ? t('chat.contextWindow.callHide')
    : t('chat.contextWindow.callShow');
  return call.matched
    ? `${label} · ${action}`
    : `${label} · ${t('chat.contextWindow.callUnmatched')} · ${action}`;
};
</script>

<template>
  <section v-if="calls.length" class="cx-calls" :aria-label="t('chat.contextWindow.callsTitle')">
    <div class="cx-calls-head">
      <span class="cx-calls-title">{{ t('chat.contextWindow.callsTitle') }}</span>
      <span class="cx-calls-count">{{ calls.length }}</span>
    </div>

    <!-- Every call is one folded row keyed by `tool_name #N`, the same number
         its result row carries. A row opens its own arguments whether or not a
         result answered it; an unanswered call only adds 无对应结果. -->
    <div v-for="call in visibleCalls" :key="call.key" class="cx-call">
      <button
        class="cx-call-row"
        :class="{ 'is-unmatched': !call.matched }"
        type="button"
        :data-call-key="call.key"
        :aria-expanded="openKey === call.key"
        :aria-label="ariaLabel(call)"
        @click="emit('toggle', call)"
      >
        <i
          class="fa-solid cx-call-chevron"
          :class="openKey === call.key ? 'fa-chevron-down' : 'fa-chevron-right'"
          aria-hidden="true"
        ></i>
        <span class="cx-call-label">{{ contextCallLabel(call, t) }}</span>
        <span v-if="!call.matched" class="cx-call-badge">
          {{ t('chat.contextWindow.callUnmatched') }}
        </span>
        <span v-else class="cx-call-hint">
          {{ openKey === call.key ? t('chat.contextWindow.callHide') : t('chat.contextWindow.callShow') }}
        </span>
      </button>

      <div v-if="openKey === call.key" class="cx-call-body" :data-call-body="call.key">
        <div v-if="loading" class="cx-call-note">{{ t('chat.contextWindow.callLoading') }}</div>
        <div v-else-if="unavailable" class="cx-call-note">
          {{ t('chat.contextWindow.callUnavailable') }}
        </div>
        <pre v-else class="cx-call-text">{{ text }}</pre>
      </div>
    </div>

    <button
      v-if="remaining > 0"
      class="cx-calls-more"
      type="button"
      @click="limit += PAGE"
    >
      {{ t('chat.contextWindow.callsMore', { count: remaining }) }}
    </button>
  </section>
</template>

<style scoped>
.cx-calls {
  display: flex;
  flex-direction: column;
  gap: 2px;
  margin-top: 8px;
  padding-top: 8px;
  border-top: 1px solid var(--mz-border, #e8e6e3);
}

.cx-calls-head {
  display: flex;
  align-items: center;
  gap: 6px;
  height: 18px;
  color: var(--mz-text-muted, #8a8f99);
  font-size: 11px;
  font-weight: 600;
}

.cx-calls-count {
  min-width: 16px;
  padding: 0 5px;
  border-radius: 8px;
  background: var(--mz-hover, #f1efec);
  color: var(--mz-text-muted, #8a8f99);
  font-size: 10px;
  line-height: 16px;
  text-align: center;
  font-variant-numeric: tabular-nums;
}

.cx-call {
  min-width: 0;
}

.cx-call-row {
  display: flex;
  align-items: center;
  gap: 7px;
  width: 100%;
  min-width: 0;
  min-height: 28px;
  padding: 0 7px;
  border: 0;
  border-radius: 6px;
  background: transparent;
  color: var(--mz-text, #1f2329);
  font: inherit;
  text-align: left;
  cursor: pointer;
}

.cx-call-row:hover,
.cx-call-row[aria-expanded='true'] {
  background: var(--mz-hover, #f1efec);
}

.cx-call-row:focus-visible {
  outline: 2px solid var(--mz-primary, #f97316);
  outline-offset: -2px;
}

.cx-call-row.is-unmatched .cx-call-label {
  color: var(--mz-text-secondary, #3d3d3d);
}

.cx-call-chevron {
  flex: 0 0 auto;
  width: 9px;
  color: var(--mz-text-muted, #8a8f99);
  font-size: 9px;
}

.cx-call-label {
  flex: 1 1 auto;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-size: 11.5px;
  font-weight: 500;
  font-variant-numeric: tabular-nums;
}

.cx-call-hint {
  flex: 0 0 auto;
  color: var(--mz-text-muted, #8a8f99);
  font-size: 10px;
}

.cx-call-badge {
  flex: 0 0 auto;
  padding: 0 6px;
  border-radius: 8px;
  background: var(--mz-hover, #f1efec);
  color: var(--mz-text-muted, #8a8f99);
  font-size: 10px;
  line-height: 16px;
}

.cx-call-body {
  padding: 2px 7px 6px 23px;
}

.cx-call-note {
  padding: 4px 0;
  color: var(--mz-text-muted, #8a8f99);
  font-size: 11px;
  line-height: 1.5;
}

.cx-call-text {
  margin: 0;
  padding: 7px 9px;
  border-radius: 6px;
  background: var(--mz-hover, #f1efec);
  color: var(--mz-text, #1f2329);
  font-family: "SFMono-Regular", Consolas, "Liberation Mono", Menlo, monospace;
  font-size: 11px;
  line-height: 1.55;
  white-space: pre-wrap;
  word-break: break-word;
}

.cx-calls-more {
  align-self: flex-start;
  height: 24px;
  margin: 3px 0 0 23px;
  padding: 0 8px;
  border: 1px solid var(--mz-border, #e8e6e3);
  border-radius: 6px;
  background: transparent;
  color: var(--mz-text-secondary, #3d3d3d);
  font: inherit;
  font-size: 10.5px;
  cursor: pointer;
}

.cx-calls-more:hover {
  background: var(--mz-hover, #f1efec);
}

.cx-calls-more:focus-visible {
  outline: 2px solid var(--mz-primary, #f97316);
  outline-offset: 2px;
}
</style>

<style scoped>
.cx-calls:first-child { border-top: 0; padding-top: 0; }
</style>
