<template>
  <div
    class="composer-model-popover"
    :class="{ 'composer-model-popover--sheet': variant === 'sheet' }"
    role="dialog"
    :aria-label="t('chat.composer.modelSelect')"
    @click.stop
  >
    <div class="composer-model-list" role="listbox">
      <div v-if="loading && !items.length" class="composer-model-state">
        <span class="composer-model-state-spinner" aria-hidden="true"></span>
        <span>{{ t('common.loading') }}</span>
      </div>
      <button
        v-else-if="failed && !items.length"
        class="composer-model-state composer-model-state--action"
        type="button"
        @click="emit('retry')"
      >
        <i class="fa-solid fa-rotate-right" aria-hidden="true"></i>
        <span>{{ t('chat.composer.modelReload') }}</span>
      </button>
      <div v-else-if="!items.length" class="composer-model-state">
        <i class="fa-solid fa-circle-info" aria-hidden="true"></i>
        <span>{{ t('chat.composer.modelEmpty') }}</span>
      </div>
      <template v-else>
        <button
          v-for="item in visibleItems"
          :key="item.id"
          class="composer-model-row"
          :class="{ 'is-active': isActiveModel(item) }"
          type="button"
          role="option"
          :aria-selected="isActiveModel(item)"
          :disabled="busy"
          @click="emit('select', item.id)"
        >
          <span class="composer-model-row-check" aria-hidden="true">
            <i v-if="isActiveModel(item)" class="fa-solid fa-check"></i>
          </span>
          <span
            class="composer-model-row-icon"
            :style="{
              '--composer-model-icon': `url('${resolveModelIcon(item)}')`,
              '--composer-model-icon-color': resolveModelIconColor(item)
            }"
            aria-hidden="true"
          ></span>
          <span class="composer-model-row-main">
            <span class="composer-model-row-name" :title="item.name">{{ item.name }}</span>
            <span v-if="resolveModelTags(item).length" class="composer-model-row-tags">
              <span
                v-for="tag in resolveModelTags(item)"
                :key="tag.key"
                class="composer-model-tag"
                :class="tag.className"
              >
                {{ tag.label }}
              </span>
            </span>
          </span>
        </button>
      </template>
    </div>

  </div>
</template>

<script setup lang="ts">
import { computed, type PropType } from 'vue';

import { useI18n } from '@/i18n';
import type { ComposerModelOption } from '@/components/chat/composerModelCatalog';
import { modelVendorColor, modelVendorIconUrl } from '@/components/chat/modelVendorIcon';

const props = defineProps({
  items: {
    type: Array as PropType<ComposerModelOption[]>,
    default: () => []
  },
  activeModelId: {
    type: String,
    default: ''
  },
  loading: {
    type: Boolean,
    default: false
  },
  failed: {
    type: Boolean,
    default: false
  },
  busy: {
    type: Boolean,
    default: false
  },
  /**
   * popover: 输入区上方的浮层（桌面）；
   * sheet: 手机顶部模型胶囊打开的底部面板，位置与外观交给外层卡片。
   */
  variant: {
    type: String,
    default: 'popover'
  }
});

const emit = defineEmits(['select', 'retry', 'close']);

const { t } = useI18n();
const MAX_VISIBLE_ROWS = 80;

const modelItems = computed<ComposerModelOption[]>(() =>
  (Array.isArray(props.items) ? props.items : []).filter(
    (item): item is ComposerModelOption => Boolean(item && typeof item === 'object')
  )
);

// 目录有界（<=200），渲染窗口再收一道，避免一次性铺满 DOM。
const visibleItems = computed(() => modelItems.value.slice(0, MAX_VISIBLE_ROWS));

const isActiveModel = (item: ComposerModelOption): boolean => {
  const active = String(props.activeModelId || '').trim().toLowerCase();
  if (!active) return false;
  return item.id.toLowerCase() === active || item.name.toLowerCase() === active;
};

const resolveModelIcon = (item: ComposerModelOption): string =>
  modelVendorIconUrl(item.vendor || item.source);

// 与模型配置里的供应商徽标同一份品牌色表：列表里的图标是彩色的。
const resolveModelIconColor = (item: ComposerModelOption): string =>
  modelVendorColor(item.vendor || item.source);

const formatContext = (tokens: number): string => {
  if (tokens >= 1000000) {
    const millions = tokens / 1000000;
    return `${Number.isInteger(millions) ? millions : millions.toFixed(1)}M`;
  }
  if (tokens >= 1000) return `${Math.round(tokens / 1000)}K`;
  return String(tokens);
};

const resolveModelTags = (item: ComposerModelOption): Array<{
  key: string;
  label: string;
  className: string;
}> => {
  const tags: Array<{ key: string; label: string; className: string }> = [];
  if (item.context !== null) {
    tags.push({
      key: 'context',
      label: formatContext(item.context),
      className: 'composer-model-tag--context'
    });
  }
  if (item.source === 'system') {
    tags.push({
      key: 'source',
      label: t('chat.composer.modelSourceSystem'),
      className: 'composer-model-tag--source'
    });
  } else if (item.source === 'user') {
    tags.push({
      key: 'source',
      label: t('chat.composer.modelSourceUser'),
      className: 'composer-model-tag--source'
    });
  }
  if (item.isDefault) {
    tags.push({
      key: 'default',
      label: t('chat.composer.modelDefault'),
      className: 'composer-model-tag--default'
    });
  }
  return tags;
};
</script>

<style scoped>
/* §8.3 popover: ~300px, above the trigger, white card with 12px radius. */
.composer-model-popover {
  position: absolute;
  right: 0;
  bottom: calc(100% + 8px);
  z-index: 40;
  display: flex;
  flex-direction: column;
  box-sizing: border-box;
  width: 300px;
  max-width: calc(100vw - 40px);
  /* 矮窗口下浮层向上长过视口：整卡限高，模型列表先让位。 */
  max-height: calc(100vh - 32px);
  padding: 8px;
  border: 1px solid var(--mz-border, #e8e6e3);
  border-radius: 12px;
  background: var(--mz-surface, #ffffff);
  box-shadow: 0 12px 32px rgba(31, 35, 41, 0.16);
}

.composer-model-list {
  display: flex;
  flex: 0 1 auto;
  flex-direction: column;
  gap: 1px;
  min-height: 0;
  max-height: 248px;
  overflow-y: auto;
}

/* 手机底部面板：外层卡片负责定位、圆角与阴影，这里只保留列表内容。 */
.composer-model-popover--sheet {
  position: static;
  width: 100%;
  max-width: none;
  max-height: none;
  padding: 0;
  border: 0;
  border-radius: 0;
  background: transparent;
  box-shadow: none;
}

.composer-model-popover--sheet .composer-model-list {
  max-height: min(56vh, 420px);
}

.composer-model-popover--sheet .composer-model-row {
  height: 52px;
  padding: 8px 6px;
}

.composer-model-popover--sheet .composer-model-row:hover:not(:disabled) {
  background: transparent;
}

.composer-model-popover--sheet .composer-model-row:active:not(:disabled) {
  background: var(--mz-hover, #f1efec);
}

.composer-model-row {
  display: flex;
  align-items: center;
  gap: 8px;
  box-sizing: border-box;
  width: 100%;
  height: 50px;
  padding: 6px 8px;
  border: 0;
  border-radius: 8px;
  background: transparent;
  color: var(--mz-text, #1f2329);
  font: inherit;
  text-align: left;
  cursor: pointer;
  overflow: hidden;
}

.composer-model-row:hover:not(:disabled) {
  background: var(--mz-hover, #f1efec);
}

.composer-model-row.is-active {
  color: var(--mz-primary, var(--ui-accent-ink));
}

.composer-model-row:disabled {
  cursor: progress;
  opacity: 0.7;
}

.composer-model-row:focus-visible {
  outline: 2px solid var(--mz-primary);
  outline-offset: -2px;
}

.composer-model-row-check {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  flex-shrink: 0;
  width: 12px;
  color: var(--mz-primary, var(--ui-accent-ink));
  font-size: 10px;
}

.composer-model-row-icon {
  flex-shrink: 0;
  width: 14px;
  height: 14px;
  /* 只取供应商图标的形状，颜色用供应商品牌色（与模型配置里的徽标一致）。 */
  background-color: var(--composer-model-icon-color, currentColor);
  -webkit-mask: var(--composer-model-icon) center / contain no-repeat;
  mask: var(--composer-model-icon) center / contain no-repeat;
}

.composer-model-row-main {
  display: flex;
  flex: 1 1 auto;
  flex-direction: column;
  gap: 2px;
  min-width: 0;
  overflow: hidden;
}

.composer-model-row-name {
  min-width: 0;
  overflow: hidden;
  font-size: 13px;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.composer-model-row-tags {
  display: flex;
  align-items: center;
  gap: 4px;
  min-width: 0;
  overflow: hidden;
  white-space: nowrap;
}

.composer-model-tag {
  flex: 0 0 auto;
  padding: 0 5px;
  border-radius: 4px;
  background: var(--mz-hover, #f1efec);
  color: var(--mz-text-muted, #8a8f99);
  font-size: 10px;
  line-height: 15px;
}

.composer-model-tag--default {
  background: var(--mz-primary-tint, var(--ui-accent-soft));
  color: var(--mz-primary, var(--ui-accent-ink));
}

.composer-model-state {
  display: flex;
  align-items: center;
  justify-content: center;
  gap: 6px;
  padding: 18px 10px;
  color: var(--mz-text-muted, #8a8f99);
  font-size: 12px;
  line-height: 1.4;
  text-align: center;
}

.composer-model-state--action {
  width: 100%;
  border: 0;
  background: transparent;
  color: var(--mz-primary, var(--ui-accent-ink));
  font: inherit;
  font-size: 12px;
  cursor: pointer;
}

.composer-model-state-spinner {
  width: 12px;
  height: 12px;
  border: 2px solid rgba(31, 35, 41, 0.14);
  border-top-color: var(--mz-primary, var(--ui-accent-ink));
  border-radius: 50%;
  animation: composer-model-state-spin 640ms linear infinite;
}

@keyframes composer-model-state-spin {
  to {
    transform: rotate(360deg);
  }
}

@media (prefers-reduced-motion: reduce) {
  .composer-model-state-spinner {
    animation: none;
  }
}
</style>
