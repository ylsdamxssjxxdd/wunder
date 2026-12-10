<template>
  <el-dialog
    :model-value="visible"
    class="workspace-dialog workspace-dialog--file-props"
    width="min(92vw, 440px)"
    top="clamp(24px, 12vh, 96px)"
    append-to-body
    :show-close="false"
    destroy-on-close
    @update:model-value="handleVisibleChange"
  >
    <template #header>
      <div class="messenger-dialog-header">
        <div class="messenger-dialog-header-copy">
          <strong>{{ t('messenger.filesArea.menu.properties') }}</strong>
          <span :title="props.path">{{ props.name }}</span>
        </div>
        <div class="messenger-dialog-header-actions">
          <button
            class="messenger-dialog-close"
            type="button"
            :aria-label="t('common.close')"
            @click="close"
          >
            <i class="fa-solid fa-xmark" aria-hidden="true"></i>
          </button>
        </div>
      </div>
    </template>

    <div class="workspace-file-props">
      <div class="workspace-file-props-name">
        <i
          :class="['fa-solid', isDir ? 'fa-folder' : 'fa-file', 'workspace-file-props-icon']"
          aria-hidden="true"
        ></i>
        <span class="workspace-file-props-name-text" :title="props.path">{{ props.name }}</span>
      </div>

      <dl class="workspace-file-props-list">
        <div class="workspace-file-props-row">
          <dt>{{ t('messenger.filesArea.properties.type') }}</dt>
          <dd>{{ typeLabel }}</dd>
        </div>
        <div class="workspace-file-props-row">
          <dt>{{ t('messenger.filesArea.properties.location') }}</dt>
          <dd class="is-path" :title="locationLabel">{{ locationLabel }}</dd>
        </div>
        <div class="workspace-file-props-row">
          <dt>{{ t('messenger.filesArea.properties.size') }}</dt>
          <dd>
            <span v-if="statsLoading" class="workspace-file-props-loading">
              <span class="workspace-files-spinner" aria-hidden="true"></span>
              {{ t('messenger.filesArea.properties.calculating') }}
            </span>
            <template v-else>{{ sizeLabel }}</template>
          </dd>
        </div>
        <div v-if="isDir" class="workspace-file-props-row">
          <dt>{{ t('messenger.filesArea.properties.contains') }}</dt>
          <dd>{{ containsLabel }}</dd>
        </div>
        <div class="workspace-file-props-row">
          <dt>{{ t('messenger.filesArea.properties.modified') }}</dt>
          <dd>{{ modifiedLabel }}</dd>
        </div>
      </dl>

      <div v-if="statsError" class="workspace-file-props-hint is-error">{{ statsError }}</div>
      <div v-else-if="stats?.truncated" class="workspace-file-props-hint">
        {{ t('messenger.filesArea.properties.truncated') }}
      </div>
    </div>

    <template #footer>
      <button class="workspace-btn secondary" type="button" @click="close">
        {{ t('common.close') }}
      </button>
    </template>
  </el-dialog>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, ref, watch } from 'vue';

import { useI18n } from '@/i18n';
import {
  fetchWorkspacePathStats,
  isWorkspaceRequestCancelled,
  resolveWorkspaceErrorMessage,
  type WorkspacePathStats
} from './workspaceFileApi';
import {
  formatWorkspaceBytes,
  formatWorkspaceTimestamp,
  workspaceFileExtension
} from './workspaceFileModel';

const props = withDefaults(
  defineProps<{
    visible: boolean;
    name: string;
    path: string;
    kind: 'file' | 'dir';
    size?: number;
    updatedTime?: string;
  }>(),
  { size: 0, updatedTime: '' }
);

const emit = defineEmits<{
  (event: 'update:visible', value: boolean): void;
}>();

const { t } = useI18n();

const isDir = computed(() => props.kind === 'dir');

const typeLabel = computed(() => {
  if (isDir.value) return t('messenger.filesArea.properties.typeDir');
  const extension = workspaceFileExtension(props.name);
  return extension
    ? t('messenger.filesArea.properties.typeFileWithExtension', { extension: `.${extension}` })
    : t('messenger.filesArea.properties.typeFile');
});

/** 位置直接用工作区相对路径，嵌套目录下的同名文件也能区分。 */
const locationLabel = computed(
  () => props.path || t('messenger.filesArea.properties.rootLocation')
);

const modifiedLabel = computed(() => formatWorkspaceTimestamp(props.updatedTime) || '—');

// --------------------------------------------------------------- directory stats

const stats = ref<WorkspacePathStats | null>(null);
const statsLoading = ref(false);
const statsError = ref('');
let statsAbort: AbortController | null = null;

const resetStats = () => {
  statsAbort?.abort();
  statsAbort = null;
  stats.value = null;
  statsLoading.value = false;
  statsError.value = '';
};

const loadStats = async (): Promise<void> => {
  if (!props.visible || !isDir.value || !props.path) return;
  resetStats();
  const controller = new AbortController();
  statsAbort = controller;
  statsLoading.value = true;
  try {
    const result = await fetchWorkspacePathStats(props.path, { signal: controller.signal });
    if (statsAbort !== controller) return;
    stats.value = result;
  } catch (error) {
    if (statsAbort !== controller || isWorkspaceRequestCancelled(error)) return;
    statsError.value = resolveWorkspaceErrorMessage(
      error,
      t('messenger.filesArea.properties.loadFailed')
    );
  } finally {
    if (statsAbort === controller) {
      statsAbort = null;
      statsLoading.value = false;
    }
  }
};

const sizeLabel = computed(() => {
  if (!isDir.value) return formatWorkspaceBytes(props.size);
  if (statsError.value) return '—';
  return stats.value ? formatWorkspaceBytes(stats.value.usedBytes) : '—';
});

const containsLabel = computed(() => {
  if (statsError.value) return '—';
  if (!stats.value) return t('messenger.filesArea.properties.calculating');
  return t('messenger.filesArea.properties.containsValue', {
    files: stats.value.files,
    dirs: stats.value.dirs
  });
});

watch(
  () => [props.visible, props.path, props.kind] as const,
  () => {
    if (!props.visible) {
      resetStats();
      return;
    }
    void loadStats();
  },
  { immediate: true }
);

onBeforeUnmount(resetStats);

const close = () => emit('update:visible', false);

const handleVisibleChange = (visible: boolean) => {
  if (!visible) resetStats();
  emit('update:visible', visible);
};
</script>

<style scoped>
.workspace-file-props {
  display: flex;
  flex-direction: column;
  gap: 14px;
  color: var(--mz-text);
  font-size: 13px;
}

.workspace-file-props-name {
  display: flex;
  align-items: center;
  gap: 8px;
  min-width: 0;
}

.workspace-file-props-icon {
  flex: 0 0 auto;
  color: var(--ui-accent-ink);
  font-size: 15px;
}

.workspace-file-props-name-text {
  overflow: hidden;
  font-weight: 600;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.workspace-file-props-list {
  display: flex;
  flex-direction: column;
  gap: 8px;
  margin: 0;
}

.workspace-file-props-row {
  display: grid;
  grid-template-columns: 64px minmax(0, 1fr);
  gap: 12px;
  align-items: start;
}

.workspace-file-props-row dt {
  color: var(--mz-text-muted);
  font-size: 12px;
  line-height: 20px;
}

.workspace-file-props-row dd {
  min-width: 0;
  margin: 0;
  line-height: 20px;
  overflow-wrap: anywhere;
}

.workspace-file-props-row dd.is-path {
  color: var(--mz-text-muted);
  font-size: 12px;
}

.workspace-file-props-loading {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  color: var(--mz-text-muted);
  font-size: 12px;
}

.workspace-file-props-hint {
  padding: 6px 10px;
  border-radius: 8px;
  background: rgba(var(--ui-accent-rgb), 0.06);
  color: var(--mz-text-muted);
  font-size: 12px;
  line-height: 1.6;
}

.workspace-file-props-hint.is-error {
  background: rgba(208, 74, 67, 0.08);
  color: var(--mz-danger, #d04a43);
}
</style>
