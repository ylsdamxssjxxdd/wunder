<template>
  <div
    class="workspace-files"
    :class="{ 'is-dragover': dragActive }"
    @dragenter="handleDragEnter($event)"
    @dragover.prevent="handleDragOver"
    @dragleave="handleDragLeave"
    @drop.prevent="handleDrop"
  >
    <div class="messenger-sidebar-files-head">
      <template v-if="!searchOpen">
        <span class="workspace-files-head-title">{{ t('messenger.filesArea.group') }}</span>
        <div class="workspace-files-actions" role="toolbar" :aria-label="t('messenger.filesArea.group')">
          <template v-if="!remoteInterlinkActive">
            <input
              ref="uploadInputRef"
              class="workspace-files-upload-input"
              type="file"
              multiple
              tabindex="-1"
              @change="handleUploadInputChange"
            />
            <button
              class="workspace-files-action workspace-files-action--icon"
              type="button"
              :title="t('messenger.filesArea.upload')"
              :aria-label="t('messenger.filesArea.upload')"
              @click="openUploadPicker"
            >
              <i class="fa-solid fa-arrow-up-from-bracket" aria-hidden="true"></i>
            </button>
            <button
              class="workspace-files-action workspace-files-action--icon"
              type="button"
              :title="t('messenger.filesArea.search')"
              :aria-label="t('messenger.filesArea.search')"
              @click="openSearch"
            >
              <i class="fa-solid fa-magnifying-glass" aria-hidden="true"></i>
            </button>
            <button
              class="workspace-files-action workspace-files-action--icon is-danger"
              type="button"
              :disabled="busy || archiving"
              :title="t('messenger.filesArea.clear')"
              :aria-label="t('messenger.filesArea.clear')"
              @click="handleClearWorkspace"
            >
              <i class="fa-solid fa-broom" aria-hidden="true"></i>
            </button>
          </template>
          <button
            class="workspace-files-action workspace-files-action--icon"
            type="button"
            :disabled="refreshing"
            :title="t('common.refresh')"
            :aria-label="t('common.refresh')"
            @click="handleRefresh({ forceTree: true })"
          >
            <i class="fa-solid fa-rotate-right" :class="{ 'fa-spin': refreshing }" aria-hidden="true"></i>
          </button>
        </div>
      </template>
      <div v-else class="workspace-files-search" role="search">
        <i class="fa-solid fa-magnifying-glass" aria-hidden="true"></i>
        <input
          ref="searchInputRef"
          v-model="searchQuery"
          class="workspace-files-search-input"
          type="search"
          :placeholder="t('messenger.filesArea.searchPlaceholder')"
          :aria-label="t('messenger.filesArea.search')"
          @keydown.enter.prevent="runSearchNow"
          @keydown.esc.stop.prevent="exitSearch"
        />
        <button
          class="workspace-files-action workspace-files-action--icon"
          type="button"
          :title="t('common.cancel')"
          :aria-label="t('common.cancel')"
          @click="exitSearch"
        >
          <i class="fa-solid fa-xmark" aria-hidden="true"></i>
        </button>
      </div>
    </div>

    <div v-if="remoteOperationState" class="workspace-files-remote-note" role="status">
      {{ remoteOperationState }}
      <button type="button" @click="cancelRemoteOperation">{{ t('common.cancel') }}</button>
    </div>
    <div v-if="remoteTruncated" class="workspace-files-remote-note" aria-live="polite">
      {{ t('interlink.workspace.treeTruncated') }}
    </div>

    <WorkspaceFileTree
      :rows="visibleFileRows"
      :active-path="searchActive ? '' : activePath"
      :highlighted-path="searchActive ? '' : highlightedPath"
      :loading="visibleFilesLoading"
      :error="visibleFilesError"
      :selected-paths="selectedList"
      :archiving-path="archivingPath"
      :read-only="!searchActive && remoteInterlinkActive && !remoteWritable"
      :remote="!searchActive && remoteInterlinkActive"
      :empty-text="visibleEmptyText"
      :empty-hint="visibleEmptyHint"
      @toggle-dir="handleToggleDirectory"
      @load-more="handleLoadMore"
      @activate="handleActivateRow"
      @select="handleRowSelect"
      @open="handleOpenRow"
      @exit-selection="handleExitSelection"
      @retry="handleRetry"
      @command="handleRowCommand"
      @context="handleContextTarget"
      @blank-activate="handleBlankActivate"
      @move="handleTreeMove"
    />

    <div v-if="!remoteInterlinkActive && uploadTasks.length" class="workspace-files-uploads">
      <div class="workspace-files-uploads-head">
        <span>{{ t('messenger.filesArea.uploadingCount', { count: uploadTasks.length }) }}</span>
        <button type="button" @click="uploadQueue.clearSettled()">
          {{ t('messenger.filesArea.uploadClear') }}
        </button>
        <button type="button" @click="uploadQueue.cancelAll()">{{ t('common.cancel') }}</button>
      </div>
      <div v-for="task in uploadTasks" :key="task.id" class="workspace-files-upload-row">
        <span class="workspace-files-upload-name" :title="task.name">{{ task.name }}</span>
        <span class="workspace-files-upload-track" aria-hidden="true">
          <span
            class="workspace-files-upload-bar"
            :class="{ 'is-error': task.status === 'failed' }"
            :style="{ width: `${uploadPercent(task)}%` }"
          ></span>
        </span>
        <span class="workspace-files-upload-state">
          <template v-if="task.status === 'failed'">
            <button type="button" :title="t('messenger.filesArea.uploadRetry')" @click="uploadQueue.retry(task.id)">
              <i class="fa-solid fa-rotate-right" aria-hidden="true"></i>
            </button>
          </template>
          <template v-else-if="task.status === 'uploading' || task.status === 'queued'">
            <button type="button" :title="t('common.cancel')" @click="uploadQueue.cancel(task.id)">
              <i class="fa-solid fa-xmark" aria-hidden="true"></i>
            </button>
          </template>
          <template v-else-if="task.status === 'done'">
            <i class="fa-solid fa-check" aria-hidden="true"></i>
          </template>
          <template v-else>
            <i class="fa-solid fa-ban" aria-hidden="true"></i>
          </template>
        </span>
      </div>
    </div>

    <div
      v-if="downloadTasks.length"
      class="workspace-files-uploads workspace-files-downloads"
      aria-live="polite"
    >
      <div class="workspace-files-uploads-head">
        <span>{{ t('messenger.filesArea.downloadTasks') }}</span>
        <button type="button" @click="downloadQueue.clearSettled()">
          {{ t('messenger.filesArea.uploadClear') }}
        </button>
        <button v-if="activeDownloadCount" type="button" @click="downloadQueue.cancelAll()">
          {{ t('common.cancel') }}
        </button>
      </div>
      <div v-for="task in downloadTasks" :key="task.id" class="workspace-files-upload-row">
        <span class="workspace-files-upload-name" :title="task.error || task.name">{{ task.name }}</span>
        <span class="workspace-files-download-progress">{{ downloadProgressLabel(task) }}</span>
        <span
          class="workspace-files-upload-track"
          :class="{ 'is-indeterminate': task.status === 'downloading' && !task.size }"
          role="progressbar"
          :aria-label="task.name"
          :aria-valuemin="0"
          :aria-valuemax="100"
          :aria-valuenow="downloadPercent(task)"
        >
          <span
            class="workspace-files-upload-bar"
            :class="{ 'is-error': task.status === 'failed' }"
            :style="{ width: `${downloadPercent(task)}%` }"
          ></span>
        </span>
        <span class="workspace-files-upload-state">
          <button
            v-if="task.status === 'failed'"
            type="button"
            :title="t('messenger.filesArea.uploadRetry')"
            @click="downloadQueue.retry(task.id)"
          >
            <i class="fa-solid fa-rotate-right" aria-hidden="true"></i>
          </button>
          <button
            v-else-if="task.status === 'downloading' || task.status === 'queued'"
            type="button"
            :title="t('common.cancel')"
            :aria-label="t('messenger.filesArea.cancelDownload', { name: task.name })"
            @click="downloadQueue.cancel(task.id)"
          >
            <i class="fa-solid fa-xmark" aria-hidden="true"></i>
          </button>
          <i v-else-if="task.status === 'done'" class="fa-solid fa-check" aria-hidden="true"></i>
          <i v-else class="fa-solid fa-ban" aria-hidden="true"></i>
        </span>
      </div>
    </div>
  </div>

  <WorkspaceDocumentDialog
    v-if="preview.visible"
    :visible="preview.visible"
    :loading="preview.loading"
    :title="preview.title"
    :path="preview.path"
    :meta="preview.metaLabel"
    :hint="preview.hint"
    :error="preview.error"
    :too-large="preview.tooLarge"
    :editable="preview.editable"
    :saving="preview.saving"
    :preview-kind="preview.previewKind"
    :preview-url="preview.previewUrl"
    :content="preview.content"
    @close="closePreview"
    @download="handlePreviewDownload"
    @save="handlePreviewSave"
  />

  <component
    :is="OnlyOfficeEditorDialog"
    v-if="officeDialog.visible"
    :visible="officeDialog.visible"
    :path="officeDialog.path"
    preserve-sidebar
    :sidebar-visible="false"
    @update:visible="handleOfficeVisibleChange"
    @saved="handleEditorSaved"
  />

  <component
    :is="DrawioEditorDialog"
    v-if="drawioDialog.visible"
    :visible="drawioDialog.visible"
    :path="drawioDialog.path"
    preserve-sidebar
    :sidebar-visible="false"
    @update:visible="handleDrawioVisibleChange"
    @saved="handleEditorSaved"
  />

  <WorkspaceNewFileDialog
    v-model:visible="newFileDialog.visible"
    :file-type-options="workspaceNewFileTemplates"
    :directory="newFileDialog.directory"
    @confirm="handleNewFileConfirm"
  />

  <WorkspacePropertiesDialog
    v-model:visible="propertiesDialog.visible"
    :name="propertiesDialog.name"
    :path="propertiesDialog.path"
    :kind="propertiesDialog.kind"
    :size="propertiesDialog.size"
    :updated-time="propertiesDialog.updatedTime"
  />
</template>

<script setup lang="ts">
import { computed, defineAsyncComponent, nextTick, onBeforeUnmount, onMounted, reactive, ref, watch } from 'vue';
import { ElMessage } from 'element-plus';

import { useI18n } from '@/i18n';
import type { InterlinkShadowWorkspace } from '@/api/interlink';
import {
  extractWorkspaceResourceExtension,
  normalizeWorkspacePreviewBlob,
  resolveWorkspacePreviewTooLargeHint,
  resolveWorkspacePreviewUnsupportedHint,
  resolveWorkspaceResourcePreviewKind
} from '@/utils/workspaceResourcePreview';
import { saveBlobAsDownload, saveObjectUrlAsDownload } from '@/utils/downloadBlob';
import { hasWorkspaceDragPaths } from '@/components/chat/workspaceDrag';
import { mzConfirm, mzPrompt } from '@/utils/mzDialog';
import WorkspaceNewFileDialog, {
  type WorkspaceNewFileTemplate
} from '@/components/chat/WorkspaceNewFileDialog.vue';
import { WorkspaceDocumentDialog } from '@/views/messenger/sections/asyncDialogs';
import WorkspaceFileTree from './WorkspaceFileTree.vue';
import WorkspacePropertiesDialog from './WorkspacePropertiesDialog.vue';
import { useInterlinkNodeTarget } from '@/views/messenger/interlink/interlinkNodeTarget';
import type { InterlinkNode } from '@/api/interlink';
import type { useInterlinkShadow } from '@/views/messenger/interlink/useInterlinkShadow';
import { interlinkCommandError, listRemoteDirectory, readRemoteFile, runInterlinkCommand } from '@/views/messenger/interlink/interlinkCommandRunner';
import {
  DISABLED_REASON_KEY,
  REMOTE_PREVIEW_MAX_BYTES,
  groupShadowTreeByDirectory,
  normalizeRemoteDirectoryEntries,
  resolveDisabledReason,
  sortEntriesByName
} from '@/views/messenger/interlink/interlinkNodeModel';
import {
  clearWorkspaceRoot,
  createWorkspaceDirectory,
  createWorkspaceFile,
  deleteWorkspacePath,
  deleteWorkspacePaths,
  fetchWorkspaceDirectory,
  fetchWorkspaceContentDirectory,
  fetchWorkspacePathBlob,
  isWorkspaceRequestCancelled,
  moveWorkspacePath,
  readWorkspaceFileContent,
  resolveWorkspaceErrorMessage,
  searchWorkspaceEntries,
  writeWorkspaceFileContent
} from './workspaceFileApi';
import {
  clearWorkspaceReveal,
  pendingWorkspaceReveal,
  queueWorkspaceChatReference
} from './workspaceChatReference';
import {
  formatWorkspaceBytes,
  isValidWorkspaceEntryName,
  joinWorkspacePath,
  normalizeWorkspaceRelativePath,
  workspaceFileExtension,
  workspaceParentPath,
  type WorkspaceEntry,
  type WorkspaceVisibleRow
} from './workspaceFileModel';
import { useWorkspaceFileTree } from './workspaceFileTree';
import { createWorkspaceDirectoryRefresh } from './workspaceDirectoryRefresh';
import { createWorkspaceUploadQueue, WORKSPACE_UPLOAD_WINDOW, type WorkspaceUploadTask } from './workspaceUploadQueue';
import {
  createWorkspaceDownloadQueue,
  type WorkspaceDownloadRequest,
  type WorkspaceDownloadTask
} from './workspaceDownloadQueue';
import { onWorkspaceRefresh } from '@/utils/workspaceEvents';
import {
  collectWorkspaceDropTree,
  resolveEmptyDropDirectories,
  type WorkspaceDropEntry
} from '@/utils/workspaceDrop';
import { WORKSPACE_DOCUMENT_TEXT_MAX_BYTES, loadWorkspaceDocumentPreview } from './workspaceDocumentPreview';

// The heavy editors are loaded only when the user actually opens such a file.
const OnlyOfficeEditorDialog = defineAsyncComponent(
  () => import('@/components/chat/OnlyOfficeEditorDialog.vue')
);
const DrawioEditorDialog = defineAsyncComponent(
  () => import('@/components/chat/DrawioEditorDialog.vue')
);

const { t } = useI18n();

/** Text/code editing is capped; larger files are download-only (plan §6.3). */
const SEARCH_DEBOUNCE_MS = 250;
const SEARCH_RESULT_LIMIT = 200;
const METAFILE_EXTENSIONS = new Set(['wmf', 'emf']);

// 「新建文件」对话框的六种类型（与旧工作区面板同一套模板）。
const WORKSPACE_DOC_ICON_BASE = `${(import.meta.env.BASE_URL || '/').replace(/\/+$/, '/')}doc-icons`;
const WORKSPACE_TEXT_FILE_ICON = `${WORKSPACE_DOC_ICON_BASE}/txt.png`;
const WORKSPACE_WORD_FILE_ICON = `${WORKSPACE_DOC_ICON_BASE}/docx.png`;
const WORKSPACE_EXCEL_FILE_ICON = `${WORKSPACE_DOC_ICON_BASE}/xlsx.png`;
const WORKSPACE_PPT_FILE_ICON = `${WORKSPACE_DOC_ICON_BASE}/pptx.png`;
const WORKSPACE_DIAGRAM_FILE_ICON = `${WORKSPACE_DOC_ICON_BASE}/processon_flow.png`;

const workspaceNewFileTemplates = computed<WorkspaceNewFileTemplate[]>(() => [
  {
    id: 'text',
    label: t('workspace.createFile.type.text'),
    extension: 'txt',
    extensionLabel: '.txt',
    icon: WORKSPACE_TEXT_FILE_ICON,
    hint: t('workspace.createFile.typeHint.text'),
    defaultName: 'untitled.txt',
    content: ''
  },
  {
    id: 'markdown',
    label: t('workspace.createFile.type.markdown'),
    extension: 'md',
    extensionLabel: '.md',
    icon: WORKSPACE_TEXT_FILE_ICON,
    hint: t('workspace.createFile.typeHint.markdown'),
    defaultName: 'notes.md',
    content: '# Title\n'
  },
  {
    id: 'word',
    label: t('workspace.createFile.type.word'),
    extension: 'docx',
    extensionLabel: '.docx',
    icon: WORKSPACE_WORD_FILE_ICON,
    hint: t('workspace.createFile.typeHint.word'),
    defaultName: 'document.docx',
    content: ''
  },
  {
    id: 'sheet',
    label: t('workspace.createFile.type.sheet'),
    extension: 'xlsx',
    extensionLabel: '.xlsx',
    icon: WORKSPACE_EXCEL_FILE_ICON,
    hint: t('workspace.createFile.typeHint.sheet'),
    defaultName: 'sheet.xlsx',
    content: ''
  },
  {
    id: 'slides',
    label: t('workspace.createFile.type.slides'),
    extension: 'pptx',
    extensionLabel: '.pptx',
    icon: WORKSPACE_PPT_FILE_ICON,
    hint: t('workspace.createFile.typeHint.slides'),
    defaultName: 'slides.pptx',
    content: ''
  },
  {
    id: 'diagram',
    label: t('workspace.createFile.type.flowchart'),
    extension: 'drawio',
    extensionLabel: '.drawio',
    icon: WORKSPACE_DIAGRAM_FILE_ICON,
    hint: t('workspace.createFile.typeHint.flowchart'),
    defaultName: 'flowchart.drawio',
    content: '<mxfile><diagram name="Flowchart"></diagram></mxfile>'
  }
]);

// ---------------------------------------------------------- 互通远程节点（§6.3）
// 目标工作区由路由 `?node=&ws=` 决定（侧栏工作区行是唯一入口），面板只跟随；
// 云端与远程共用同一棵目录树、同一套行渲染，差异只在数据源与只读状态。

const props = defineProps<{ node: InterlinkNode | null; shadowApi: ReturnType<typeof useInterlinkShadow>; workspaceId: string }>();
const {
  target: interlinkTarget,
  deviceId: remoteInterlinkDeviceId,
  workspaceId: routeWorkspaceId,
  isRemote: interlinkIsRemote
} = useInterlinkNodeTarget();
const interlinkWorkspaceId = computed(() => routeWorkspaceId.value || props.workspaceId);

/** 选中本地设备＝云端目录整块让位给影子视图（默认云端行为零变化）。 */
const remoteInterlinkActive = computed(() => interlinkIsRemote.value);
const remoteInterlinkNode = computed(() => {
  const deviceId = remoteInterlinkDeviceId.value;
  if (!deviceId) return null;
  return props.node?.node_id === deviceId ? props.node : null;
});

const listBlockedReason = computed(() => {
  if (!remoteInterlinkActive.value) return '';
  const reason = resolveDisabledReason(remoteInterlinkNode.value, 'workspace.list');
  return reason ? t(DISABLED_REASON_KEY[reason]) : '';
});

const remoteWritable = computed(() => !resolveDisabledReason(remoteInterlinkNode.value, 'workspace.write'));
const remoteMutation = async (kind: string, args: Record<string, unknown>) => {
  const target = interlinkTarget.value;
  const workspace = interlinkWorkspaceId.value;
  const abort = directoryAbort;
  const blocked = resolveDisabledReason(remoteInterlinkNode.value, kind);
  if (blocked) throw new Error(t(DISABLED_REASON_KEY[blocked]));
  const outcome = await runInterlinkCommand({
    to: interlinkTarget.value, kind,
    args: { ...args, ...(interlinkWorkspaceId.value ? { workspace_id: interlinkWorkspaceId.value } : {}) },
    signal: directoryAbort.signal,
    timeoutMs: 135_000,
    onState: ({ record }) => { if (abort === directoryAbort) remoteOperationState.value = record?.approval_state === 'pending' ? t('interlink.operation.waitApproval') : String(record?.status || ''); }
  });
  if (abort !== directoryAbort || target !== interlinkTarget.value || workspace !== interlinkWorkspaceId.value) throw new Error(t('common.cancel'));
  remoteOperationState.value = '';
  if (outcome.status !== 'succeeded') throw new Error(interlinkCommandError(outcome));
};
const remoteOperationState = ref('');

const readBlockedReason = computed(() => {
  if (!remoteInterlinkActive.value) return '';
  const reason = resolveDisabledReason(remoteInterlinkNode.value, 'workspace.read');
  return reason ? t(DISABLED_REASON_KEY[reason]) : '';
});

// 每次切换目标都换一个 controller：旧命令轮询不会继续回填状态。
let directoryAbort = createAbortHost();
const cancelRemoteOperation = () => {
  directoryAbort.controller.abort();
  directoryAbort = createAbortHost();
  remoteOperationState.value = '';
  busy.value = false;
  preview.saving = false;
};

const isCurrentWorkspace = (request: ReturnType<typeof createAbortHost>): boolean =>
  request === directoryAbort && !request.signal.aborted;

function createAbortHost(): { controller: AbortController; signal: AbortSignal } {
  const controller = new AbortController();
  return { controller, signal: controller.signal };
}

const tree = useWorkspaceFileTree({
  onError: (message) => {
    if (message) ElMessage.error(message);
  },
  loadPage: async (path, pageOptions) => {
    if (!remoteInterlinkActive.value) {
      return pageOptions.refreshTree
        ? fetchWorkspaceContentDirectory(path, { ...pageOptions, refreshTree: true })
        : fetchWorkspaceDirectory(path, pageOptions);
    }
    const signal = directoryAbort.signal;
    const outcome = await listRemoteDirectory({
      to: interlinkTarget.value,
      workspaceId: interlinkWorkspaceId.value || undefined,
      path,
      offset: pageOptions.offset,
      limit: pageOptions.limit,
      signal
    });
    if (outcome.failure) {
      const thrown = new Error(outcome.failure) as Error & { code?: string };
      // 切换目标导致的主动取消不渲染成错误。
      if (signal.aborted) thrown.code = 'ERR_CANCELED';
      throw thrown;
    }
    return {
      path,
      entries: normalizeRemoteDirectoryEntries(outcome.entries),
      total: outcome.total,
      offset: pageOptions.offset,
      limit: pageOptions.limit
    };
  }
});
const {
  rows,
  activePath,
  highlightedPath,
  selectedList,
  loadMore,
  refreshDirectory,
  loadDirectory,
  revealPath,
  removePaths,
  setActivePath,
  clearSelection
} = tree;

const uploadTarget = ref('');
const uploadInputRef = ref<HTMLInputElement | null>(null);
const busy = ref(false);
const refreshing = ref(false);
const dragActive = ref(false);
const newFileDialog = reactive({ visible: false, directory: '' });
const propertiesDialog = reactive({
  visible: false,
  name: '',
  path: '',
  kind: 'file' as 'file' | 'dir',
  size: 0,
  updatedTime: ''
});
let workspaceRefreshStop: (() => void) | null = null;

const rootLoading = computed(() => Boolean(tree.directories.get('')?.loading));
const rootError = computed(() => String(tree.directories.get('')?.error || ''));

// ----------------------------------------------------------------- shadow seed
// 影子投影（§6.1）负责两件事：离线时仍有可浏览的目录快照；在线时先给内容再换实时列表。

const shadowApi = props.shadowApi;

const remoteShadowWorkspace = computed<InterlinkShadowWorkspace | null>(() => {
  if (!remoteInterlinkActive.value) return null;
  const list = shadowApi.shadow.value?.workspaces || [];
  if (!list.length) return null;
  const wanted = interlinkWorkspaceId.value;
  if (wanted) {
    // A missing selected named workspace must not display a different local
    // directory as its fallback. The live listing may arrive later, but until
    // then the panel stays empty instead of making an unsafe visual switch.
    return list.find((item) => item.workspace_id === wanted) || null;
  }
  return list.find((item) => !item.workspace_id) || list[0] || null;
});

const remoteTruncated = computed(() => remoteShadowWorkspace.value?.truncated === true);
const remoteEmptyHint = computed(() => listBlockedReason.value);

const filesLoading = computed(() => {
  if (!remoteInterlinkActive.value) return rootLoading.value;
  return (shadowApi.loading.value || rootLoading.value) && !rows.value.length;
});

const filesError = computed(() => {
  if (!remoteInterlinkActive.value) return rootError.value;
  if (rootError.value || rows.value.length) return rootError.value;
  return String(shadowApi.error.value || '');
});

// ------------------------------------------------------------------- search
// 文件名搜索走服务端递归索引；搜索期间工具栏收起、头部换成搜索框，结果平铺进同一个行视图。

const searchOpen = ref(false);
const searchQuery = ref('');
const searchLoading = ref(false);
const searchError = ref('');
const searchResults = ref<WorkspaceEntry[]>([]);
const searchInputRef = ref<HTMLInputElement | null>(null);
let searchTimer: number | null = null;
let searchAbort: AbortController | null = null;
let searchSerial = 0;

const clearSearchTimer = () => {
  if (searchTimer !== null) window.clearTimeout(searchTimer);
  searchTimer = null;
};

const openSearch = () => {
  if (remoteInterlinkActive.value) return;
  searchOpen.value = true;
  void nextTick(() => searchInputRef.value?.focus());
};

const exitSearch = () => {
  if (!searchOpen.value) return;
  searchOpen.value = false;
  searchQuery.value = '';
  searchResults.value = [];
  searchError.value = '';
  searchLoading.value = false;
  searchSerial += 1;
  clearSearchTimer();
  searchAbort?.abort();
  searchAbort = null;
};

const runSearch = async (): Promise<void> => {
  const keyword = searchQuery.value.trim();
  if (!searchOpen.value) return;
  if (!keyword) {
    searchResults.value = [];
    searchError.value = '';
    searchLoading.value = false;
    return;
  }
  const serial = (searchSerial += 1);
  searchAbort?.abort();
  const controller = new AbortController();
  searchAbort = controller;
  searchLoading.value = true;
  searchError.value = '';
  try {
    const entries = await searchWorkspaceEntries(keyword, {
      limit: SEARCH_RESULT_LIMIT,
      signal: controller.signal
    });
    if (serial !== searchSerial) return;
    searchResults.value = entries;
  } catch (error) {
    if (serial !== searchSerial || isWorkspaceRequestCancelled(error)) return;
    searchResults.value = [];
    searchError.value = resolveWorkspaceErrorMessage(error, t('common.requestFailed'));
  } finally {
    if (serial === searchSerial) searchLoading.value = false;
  }
};

/** 回车立即搜索，跳过防抖等待。 */
const runSearchNow = () => {
  clearSearchTimer();
  void runSearch();
};

watch(searchQuery, () => {
  if (!searchOpen.value) return;
  clearSearchTimer();
  if (searchQuery.value.trim()) searchLoading.value = true;
  searchTimer = window.setTimeout(() => {
    searchTimer = null;
    void runSearch();
  }, SEARCH_DEBOUNCE_MS);
});

/** 关键词为空时仍显示目录树，只有真正有查询才切换到平铺结果。 */
const searchActive = computed(() => searchOpen.value && searchQuery.value.trim().length > 0);

/** 结果平铺：目录不再有展开箭头，父子目录用行尾路径提示区分同名项。 */
const searchRows = computed<WorkspaceVisibleRow[]>(() =>
  searchResults.value.map((entry) => ({
    key: `search:${entry.path}`,
    path: entry.path,
    name: entry.name,
    pathHint: workspaceParentPath(entry.path),
    kind: entry.kind,
    size: entry.size,
    updatedTime: entry.updatedTime,
    depth: 0,
    expanded: false,
    loading: false,
    expandable: false
  }))
);

const visibleFileRows = computed(() => (searchActive.value ? searchRows.value : rows.value));
const visibleFilesLoading = computed(() =>
  searchActive.value ? searchLoading.value : filesLoading.value
);
const visibleFilesError = computed(() => (searchActive.value ? searchError.value : filesError.value));
const visibleEmptyText = computed(() =>
  searchActive.value ? t('messenger.filesArea.searchEmpty') : ''
);
const visibleEmptyHint = computed(() =>
  searchActive.value ? t('messenger.filesArea.searchEmptyHint') : remoteEmptyHint.value
);

const handleExitSelection = () => {
  if (searchOpen.value) {
    exitSearch();
    return;
  }
  // 快捷多选（Ctrl/⌘、Shift）没有多选模式，Esc 只清选择集合。
  if (selectedList.value.length) clearSelection();
};

const handleRetry = () => {
  if (searchActive.value) {
    void runSearch();
    return;
  }
  void handleRefresh();
};

const seedTreeFromShadow = (): void => {
  const keepExpanded = Array.from(tree.expandedPaths);
  tree.reset();
  const entries = remoteShadowWorkspace.value?.tree || [];
  const groups = groupShadowTreeByDirectory(entries);
  groups.forEach((list, parent) => {
    tree.patchDirectoryEntries(parent, sortEntriesByName(list));
  });
  // 根节点必须存在，否则行铺平函数走不到任何目录。
  if (!groups.has('')) tree.patchDirectoryEntries('', []);
  keepExpanded.forEach((path) => {
    if (groups.has(path)) tree.expandedPaths.add(path);
  });
};

/** 进入一个远程工作区：先铺影子快照，在线时再把根目录换成实时列表。 */
let enteringDirectory: typeof directoryAbort | null = null;
const enterRemoteWorkspace = async (): Promise<void> => {
  if (!remoteInterlinkActive.value) return;
  const target = interlinkTarget.value;
  const deviceId = remoteInterlinkDeviceId.value;
  const workspaceId = interlinkWorkspaceId.value;
  remoteOperationState.value = '';
  directoryAbort.controller.abort();
  directoryAbort = createAbortHost();
  const request = directoryAbort;
  enteringDirectory = request;
  closePreview();
  await shadowApi.load(deviceId || '');
  if (enteringDirectory === request) enteringDirectory = null;
  // The target can change while the bounded shadow request is in flight. A
  // late completion must not seed its directory into the newly selected local
  // workspace.
  if (
    !remoteInterlinkActive.value ||
    request !== directoryAbort ||
    request.signal.aborted ||
    target !== interlinkTarget.value ||
    deviceId !== remoteInterlinkDeviceId.value ||
    workspaceId !== interlinkWorkspaceId.value
  ) return;
  seedTreeFromShadow();
  if (!listBlockedReason.value) void tree.loadDirectory('', { force: true });
};

// ------------------------------------------------------------------ uploads

type WorkspaceUploadItem = { file: File; relativePath?: string };
type WorkspaceUploadWindow = { items: WorkspaceUploadItem[]; targetPath: string };

/**
 * 整目录上传不再按单次上限截断：遍历结果按队列窗口分批投递，
 * 队列本身保持有界，后段文件不会被静默丢掉。
 */
const uploadWindows: WorkspaceUploadWindow[] = [];
const uploadTotals = { done: 0 };

const uploadQueue = createWorkspaceUploadQueue({
  concurrency: 2,
  onUploaded: (task) => {
    uploadTotals.done += 1;
    void handleUploadFinished(task);
  },
  onDrained: () => {
    // 还有未投递的窗口：清掉已完成行，继续下一批，不提示完成。
    if (uploadWindows.length) {
      uploadQueue.clearSucceeded();
      pumpUploadWindows();
      return;
    }
    // 失败行会保留在列表里（可重试），这里按当前状态统计才不会被历史失败误导。
    const failed = uploadQueue.tasks.filter((task) => task.status === 'failed').length;
    const done = uploadTotals.done;
    uploadTotals.done = 0;
    if (failed > 0) {
      // Failed rows stay visible so the user can retry them.
      ElMessage.error(t('messenger.filesArea.uploadFailedCount', { count: failed }));
      uploadQueue.clearSucceeded();
      return;
    }
    if (done > 0) {
      ElMessage.success(t('messenger.filesArea.uploadDone', { count: done }));
      uploadQueue.clearSucceeded();
    }
  }
});

const pumpUploadWindows = () => {
  while (uploadWindows.length) {
    const window = uploadWindows[0];
    let result = uploadQueue.enqueue(window.items, window.targetPath);
    if (result.rejected > 0 && result.accepted === 0) {
      // 队列里滞留的已完成/失败行占满了容量：清掉后重试，避免整批卡死。
      uploadQueue.clearSettled();
      result = uploadQueue.enqueue(window.items, window.targetPath);
    }
    if (result.rejected > 0) {
      // 队列仍被在途任务占用，保留剩余文件，等队列清空后再投递。
      window.items = window.items.slice(result.accepted);
      return;
    }
    uploadWindows.shift();
  }
};
// 整目录拖入可能一次排队上百个文件；侧栏只展示未完成项（外加最近完成项），
// 避免上传条把文件树挤没，总数量仍由标题行展示。
const UPLOAD_VISIBLE_TASKS = 12;
const uploadTasks = computed(() => {
  const tasks = uploadQueue.tasks;
  const pending = tasks.filter((task) => task.status !== 'done');
  if (pending.length >= UPLOAD_VISIBLE_TASKS) return pending.slice(0, UPLOAD_VISIBLE_TASKS);
  return [...pending, ...tasks.filter((task) => task.status === 'done').slice(-2)];
});

const uploadPercent = (task: WorkspaceUploadTask): number => {
  if (task.status === 'done') return 100;
  if (!task.size) return task.status === 'uploading' ? 30 : 0;
  return Math.max(2, Math.min(100, Math.round((task.loaded / task.size) * 100)));
};

const handleUploadFinished = async (task: WorkspaceUploadTask) => {
  const uploadedPaths = task.uploadedPaths.length
    ? task.uploadedPaths
    : [joinWorkspacePath(task.targetPath, task.relativePath || task.name)];
  const targetPath = normalizeWorkspaceRelativePath(task.targetPath);
  const directoriesToRefresh = new Set<string>();
  // 目录拖入时文件落在 target/目录名/... 之下，必须刷新落点本身才能让新目录行出现；
  // 更深层的父目录只在已经展开时刷新，避免为未展开的目录多发请求。
  directoriesToRefresh.add(targetPath);
  uploadedPaths.forEach((path) => {
    const parent = workspaceParentPath(path);
    if (parent === targetPath || tree.isExpanded(parent)) directoriesToRefresh.add(parent);
  });
  // 整目录上传会连续结算多个任务，走合并刷新避免每个文件都重建一次目录。
  await directoryRefresh.request({
    paths: Array.from(directoriesToRefresh),
    forceTree: true
  });
  const first = uploadedPaths[0];
  if (first) {
    // 高亮落在落点下的第一层条目：拖入目录时高亮目录本身，而不是其中某个深层文件。
    const highlight = resolveTopLevelUploadPath(first, targetPath);
    highlightedPath.value = highlight;
    window.setTimeout(() => {
      if (highlightedPath.value === highlight) highlightedPath.value = '';
    }, 2400);
  }
};

/** 取上传结果在落点下的第一层路径，用于在树里定位并高亮新出现的条目。 */
const resolveTopLevelUploadPath = (path: string, targetPath: string): string => {
  const normalized = normalizeWorkspaceRelativePath(path);
  const target = normalizeWorkspaceRelativePath(targetPath);
  if (!target) {
    const head = normalized.split('/')[0] || '';
    return head || path;
  }
  if (normalized === target) return target;
  const prefix = `${target}/`;
  if (!normalized.startsWith(prefix)) return path;
  const rest = normalized.slice(prefix.length);
  const head = rest.split('/')[0] || '';
  return head ? joinWorkspacePath(target, head) : path;
};

const enqueueFiles = (items: WorkspaceUploadItem[], targetPath: string) => {
  if (!items.length) return;
  // A new batch starts from a clean slate; finished rows from the last batch
  // would otherwise pile up in a 240px-wide column.
  const idle = !uploadWindows.length
    && !uploadQueue.tasks.some((task) => task.status === 'queued' || task.status === 'uploading');
  if (idle) {
    uploadQueue.clearSettled();
    uploadTotals.done = 0;
  }
  for (let index = 0; index < items.length; index += WORKSPACE_UPLOAD_WINDOW) {
    uploadWindows.push({
      items: items.slice(index, index + WORKSPACE_UPLOAD_WINDOW),
      targetPath
    });
  }
  pumpUploadWindows();
};

const openUploadPicker = () => {
  if (remoteInterlinkActive.value) return;
  uploadInputRef.value?.click();
};

const handleUploadInputChange = (event: Event) => {
  const input = event.target as HTMLInputElement | null;
  const files = Array.from(input?.files || []);
  // Clear the input before queueing so retrying the same local file opens a
  // new upload request instead of being ignored by the browser change event.
  if (input) input.value = '';
  enqueueFiles(
    files.map((file) => ({ file })),
    uploadTarget.value
  );
};

const handleDragEnter = (event: DragEvent) => {
  // 远程节点是只读投影，不接受拖拽上传（写入要走 workspace.write + 本地审批）。
  if (remoteInterlinkActive.value) return;
  // 工作区内部的条目拖拽是「移动」，不是「松手上传」，不要点亮上传高亮。
  if (event.dataTransfer && hasWorkspaceDragPaths(event.dataTransfer)) return;
  event.preventDefault();
  dragActive.value = true;
};

const handleDragOver = (event: DragEvent) => {
  if (remoteInterlinkActive.value) return;
  if (event.dataTransfer && hasWorkspaceDragPaths(event.dataTransfer)) {
    // 内部拖拽保持 move 光标，别被面板的 copy 语义覆盖。
    event.dataTransfer.dropEffect = 'move';
    return;
  }
  dragActive.value = true;
  if (event.dataTransfer) event.dataTransfer.dropEffect = 'copy';
};

const handleDragLeave = (event: DragEvent) => {
  const related = event.relatedTarget as Node | null;
  const current = event.currentTarget as Node | null;
  if (related && current && current.contains(related)) return;
  dragActive.value = false;
};

const handleDrop = async (event: DragEvent) => {
  dragActive.value = false;
  if (remoteInterlinkActive.value) return;
  const transfer = event.dataTransfer;
  if (!transfer) return;
  // 工作区内部拖拽是「移动条目」，不是上传。树上的 drop 已 stopPropagation，
  // 这里再兜一层：拖起的条目松手在面板空白处时，不能被当成文件落盘。
  if (hasWorkspaceDragPaths(transfer)) return;
  const collected: WorkspaceUploadItem[] = [];
  const entries = Array.from(transfer.items || [])
    .map((item) => (typeof item.webkitGetAsEntry === 'function' ? item.webkitGetAsEntry() : null))
    .filter(Boolean) as unknown as WorkspaceDropEntry[];
  let tree: Awaited<ReturnType<typeof collectWorkspaceDropTree>> | null = null;

  if (entries.length) {
    // 完整展开目录树：不设文件数上限，深层与空目录都在清单里。
    tree = await collectWorkspaceDropTree(entries);
    collected.push(...tree.files);
    if (tree.depthSkipped > 0) {
      ElMessage.warning(t('messenger.filesArea.uploadDepthSkipped', { count: tree.depthSkipped }));
    }
    if (tree.unreadable > 0) {
      ElMessage.warning(t('messenger.filesArea.uploadUnreadable', { count: tree.unreadable }));
    }
  } else {
    // 没有 FileSystemEntry 通道时退回扁平文件列表，尽量保留浏览器给出的相对路径。
    Array.from(transfer.files || []).forEach((file) => {
      const relative = String(
        (file as File & { webkitRelativePath?: string }).webkitRelativePath || ''
      );
      collected.push({ file, relativePath: relative });
    });
  }

  // 只有文件没有空目录信息时创建不出空目录；这里按「无文件后代」补齐。
  const sawDirectory = Boolean(tree?.directories.length);
  const emptyDirectories = tree ? resolveEmptyDropDirectories(tree.directories, tree.files) : [];
  if (emptyDirectories.length) {
    const failed = await createEmptyDropDirectories(emptyDirectories, uploadTarget.value);
    if (failed > 0) {
      ElMessage.warning(t('messenger.filesArea.uploadEmptyDirFailed', { count: failed }));
    }
  }

  if (!collected.length) {
    if (!sawDirectory) return;
    if (emptyDirectories.length) {
      await directoryRefresh.request({ paths: [uploadTarget.value], forceTree: true });
      ElMessage.success(t('messenger.filesArea.uploadEmptyDirsDone'));
      return;
    }
    ElMessage.info(t('messenger.filesArea.folderUnsupported'));
    return;
  }
  enqueueFiles(collected, uploadTarget.value);
};

/**
 * 创建拖入目录里没有任何文件后代的目录；create_dir_all 会补出祖先，
 * 所以只给最深一层的空目录即可。并发 4 条，失败计数交给调用方提示。
 */
const createEmptyDropDirectories = async (directories: string[], targetPath: string): Promise<number> => {
  let failed = 0;
  for (let index = 0; index < directories.length; index += 4) {
    const batch = directories.slice(index, index + 4);
    const results = await Promise.allSettled(
      batch.map((directory) => createWorkspaceDirectory(targetPath, directory))
    );
    failed += results.filter((result) => result.status === 'rejected').length;
  }
  return failed;
};

// --------------------------------------------------------------- tree wiring

/**
 * 展开/收起一个目录。云端直接翻树；远程在线展开时把影子快照换成实时列表，
 * 离线或无能力时只翻种子内容，不发命令。
 */
const toggleDirectoryPath = async (path: string): Promise<void> => {
  if (!remoteInterlinkActive.value) {
    await tree.toggleDirectory(path);
    return;
  }
  const wasExpanded = tree.isExpanded(path);
  const seeded = Boolean(tree.getDirectory(path)?.loaded);
  if (listBlockedReason.value) {
    if (!seeded) {
      ElMessage.warning(listBlockedReason.value);
      return;
    }
    if (!wasExpanded) await tree.toggleDirectory(path);
    return;
  }
  await tree.toggleDirectory(path);
  if (!wasExpanded && seeded) await tree.refreshDirectory(path);
};

const handleActivateRow = (row: WorkspaceVisibleRow) => {
  setActivePath(row.path);
  // 选中的行同时决定「新建 / 上传」的落点：目录落到自己，文件落到它所在的目录。
  // 放在搜索分支之前，搜索结果里的行也照样能作为落点。
  uploadTarget.value = row.kind === 'dir' ? row.path : workspaceParentPath(row.path);
  // 普通点击把快捷多选收敛到这一行，后续 Ctrl/Shift 直接从这里扩选。
  if (!searchActive.value && !remoteInterlinkActive.value) {
    const key = normalizeWorkspaceRelativePath(row.path);
    if (key) {
      tree.setSelection([key]);
      selectionAnchorPath.value = key;
    }
  }
  // 搜索结果平铺，点选只记高亮，不展开目录。
  if (searchActive.value) return;
  if (row.kind === 'dir') void toggleDirectoryPath(row.path);
};

/** 空白区就是工作区根：清掉选中行，并把新建/上传落点收回根目录。 */
const handleBlankActivate = () => {
  if (busy.value) return;
  setActivePath('');
  uploadTarget.value = '';
  // 快捷多选与锚点一并复位。
  if (selectedList.value.length) clearSelection();
  selectionAnchorPath.value = '';
};

const handleOpenRow = (row: WorkspaceVisibleRow) => {
  if (searchActive.value) {
    if (row.kind === 'dir') {
      exitSearch();
      void revealPath(row.path);
    } else {
      void openPreview(row.path, row.name, row.size);
    }
    return;
  }
  if (row.kind === 'dir') {
    uploadTarget.value = row.path;
    void toggleDirectoryPath(row.path);
    return;
  }
  void openPreview(row.path, row.name, row.size);
};

const handleToggleDirectory = (path: string) => {
  if (searchActive.value) {
    exitSearch();
    void revealPath(path);
    return;
  }
  // 展开/折叠只是浏览动作，不改新建落点；落点由「点选行」和「点空白区」决定。
  void toggleDirectoryPath(path);
};

const handleLoadMore = (path: string) => {
  if (searchActive.value) return;
  void loadMore(path);
};

const handleRefresh = async (options: { forceTree?: boolean } = {}) => {
  if (remoteInterlinkActive.value) {
    if (refreshing.value) return;
    refreshing.value = true;
    try {
      await enterRemoteWorkspace();
    } finally {
      refreshing.value = false;
    }
    return;
  }
  await directoryRefresh.request(options);
};

/** Shift 扩选的锚点：最近一次点选的行；行列变化后按路径重新定位。 */
const selectionAnchorPath = ref('');

const applySelection = (paths: string[], additive: boolean) => {
  if (!additive) {
    tree.setSelection(paths);
    return;
  }
  const next = new Set(selectedList.value);
  paths.forEach((path) => next.add(path));
  tree.setSelection(Array.from(next));
};

/**
 * 行点击的多选语义：Ctrl/⌘ 切换单项；Shift 以锚点为起点按当前可见行序扩选区间。
 * 两者都只改选择集合，批量动作（下载/删除）由行与空白区右键菜单按整批执行。
 */
const handleRowSelect = (payload: { row: WorkspaceVisibleRow; additive: boolean; range: boolean }) => {
  if (remoteInterlinkActive.value || searchActive.value) {
    handleActivateRow(payload.row);
    return;
  }
  const target = normalizeWorkspaceRelativePath(payload.row.path);
  if (!target) return;
  if (payload.range) {
    const rows = visibleFileRows.value.filter((row) => row.kind !== 'more');
    const targetIndex = rows.findIndex(
      (row) => normalizeWorkspaceRelativePath(row.path) === target
    );
    const anchor = normalizeWorkspaceRelativePath(selectionAnchorPath.value);
    const anchorIndex = anchor
      ? rows.findIndex((row) => normalizeWorkspaceRelativePath(row.path) === anchor)
      : -1;
    if (targetIndex >= 0 && anchorIndex >= 0) {
      const start = Math.min(anchorIndex, targetIndex);
      const end = Math.max(anchorIndex, targetIndex);
      applySelection(
        rows.slice(start, end + 1).map((row) => row.path),
        payload.additive
      );
      return;
    }
    selectionAnchorPath.value = target;
    applySelection([target], payload.additive);
    return;
  }
  tree.toggleSelection(target);
  selectionAnchorPath.value = target;
};

/**
 * 右键/⋯ 菜单目标：不在选择集合里就收敛成单选；已在集合里则保留整批，
 * 菜单里的删除、下载等操作按整批生效。
 */
const handleContextTarget = (row: WorkspaceVisibleRow | null) => {
  if (!row || remoteInterlinkActive.value || searchActive.value) return;
  const key = normalizeWorkspaceRelativePath(row.path);
  if (!key) return;
  if (!selectedList.value.includes(key)) tree.setSelection([key]);
  selectionAnchorPath.value = key;
};

/** 需要按整批执行的菜单动作：右键行属于当前多选时返回整批，否则只作用于该行。 */
const commandSelectionPaths = (row: WorkspaceVisibleRow): string[] => {
  const key = normalizeWorkspaceRelativePath(row.path);
  if (key && selectedList.value.length > 1 && selectedList.value.includes(key)) {
    return selectedList.value.slice();
  }
  return [row.path];
};

const archiveDirectoryName = (path: string): string =>
  path.split('/').filter(Boolean).pop() || t('messenger.filesArea.group');

/**
 * 打包下载一个目录（右键菜单入口）：先弹确认（含目标目录名与耗时提醒），
 * 确认后进入打包中状态（状态条 + 目录行内联转圈），失败时给统一错误提示。
 */
const archiveDirectory = async (path: string, title: string): Promise<void> => {
  if (archiving.value) return;
  const name = archiveDirectoryName(path);
  const confirmed = await mzConfirm({
    title,
    message: t('messenger.filesArea.archiveConfirm', { name }),
    confirmText: t('common.download'),
    cancelText: t('common.cancel')
  });
  if (!confirmed) return;
  enqueueDownloads([{ path, name: `${name}.zip`, archive: true }]);
};

const handleDownloadCurrentDirectory = async () => {
  if (remoteInterlinkActive.value) return;
  await archiveDirectory(uploadTarget.value, t('messenger.filesArea.archiveCurrent'));
};

const directoryRefresh = createWorkspaceDirectoryRefresh(tree, {
  onBusy: value => { refreshing.value = value; }
});

const refreshFromWorkspaceEvent = (event: Event) => {
  if (remoteInterlinkActive.value) return;
  const detail = (event as CustomEvent<Record<string, unknown>>).detail || {};
  void directoryRefresh.handleEvent(detail);
};

/** 菜单里的新建落点：目录行落到自己，文件行落到它所在目录，空白区落到当前落点。 */
const createTargetPath = (row: WorkspaceVisibleRow | null): string => {
  if (!row) return uploadTarget.value;
  return row.kind === 'dir' ? row.path : workspaceParentPath(row.path);
};

const handleCreateEntry = async (kind: 'dir' | 'file', row: WorkspaceVisibleRow | null) => {
  if (busy.value) return;
  const request = directoryAbort;
  const directory = createTargetPath(row);
  if (kind === 'file') {
    // 文件类型交给专用对话框选择（文本 / Markdown / Word / 表格 / 演示文稿 / 流程图）。
    newFileDialog.directory = directory;
    newFileDialog.visible = true;
    return;
  }
  try {
    const value = await mzPrompt({
      title: t('messenger.filesArea.newDir'),
      message: t('messenger.filesArea.newDirPromptIn', {
        path: directory || t('workspace.createFile.locationRoot')
      }),
      placeholder: t('messenger.filesArea.namePlaceholder'),
      validator: (input: string) =>
        isValidWorkspaceEntryName(input) ? true : t('messenger.filesArea.invalidName')
    });
    const name = String(value || '').trim();
    if (!name || !isCurrentWorkspace(request)) return;
    busy.value = true;
    if (remoteInterlinkActive.value) await remoteMutation('workspace.mkdir', { path: joinWorkspacePath(directory, name) });
    else await createWorkspaceDirectory(directory, name);
    if (!isCurrentWorkspace(request)) return;
    await refreshDirectory(directory);
    await revealPath(joinWorkspacePath(directory, name));
    ElMessage.success(t('messenger.filesArea.newDirSuccess'));
  } catch (error) {
    if (isCurrentWorkspace(request) && (error instanceof Error || (error as { response?: unknown })?.response)) {
      ElMessage.error(resolveWorkspaceErrorMessage(error, t('common.requestFailed')));
    }
  } finally {
    if (isCurrentWorkspace(request)) busy.value = false;
  }
};

/** 「新建文件」对话框确认：按所选类型写入带模板内容的新文件。 */
const handleNewFileConfirm = async (payload: { name: string; content: string; typeId: string }) => {
  if (!newFileDialog.visible) return;
  const request = directoryAbort;
  const name = String(payload.name || '').trim();
  newFileDialog.visible = false;
  if (!name || !isValidWorkspaceEntryName(name)) {
    if (name) ElMessage.warning(t('messenger.filesArea.invalidName'));
    return;
  }
  const directory = newFileDialog.directory;
  busy.value = true;
  try {
    if (remoteInterlinkActive.value) await remoteMutation('workspace.write', { path: joinWorkspacePath(directory, name), content: payload.content || '' });
    else await createWorkspaceFile(directory, name, payload.content || '');
    if (!isCurrentWorkspace(request)) return;
    await refreshDirectory(directory);
    await revealPath(joinWorkspacePath(directory, name));
    ElMessage.success(t('messenger.filesArea.newFileSuccess'));
  } catch (error) {
    if (isCurrentWorkspace(request)) ElMessage.error(resolveWorkspaceErrorMessage(error, t('common.requestFailed')));
  } finally {
    if (isCurrentWorkspace(request)) busy.value = false;
  }
};

// -------------------------------------------------------------- row commands

/** 搜索结果里会改动工作区的命令；执行后重跑一次搜索，避免列表留旧行。 */
const SEARCH_RERUN_COMMANDS = new Set(['new-dir', 'new-file', 'rename', 'delete']);

const handleRowCommand = async (command: string, row: WorkspaceVisibleRow | null) => {
  if (searchActive.value) {
    if (command === 'refresh') {
      void runSearch();
      return;
    }
    if (command === 'toggle' && row?.kind === 'dir') {
      exitSearch();
      void revealPath(row.path);
      return;
    }
  }
  await runRowCommand(command, row);
  if (searchActive.value && SEARCH_RERUN_COMMANDS.has(command)) void runSearch();
};

const runRowCommand = async (command: string, row: WorkspaceVisibleRow | null) => {
  if (remoteInterlinkActive.value) {
    if (command === 'refresh') { await handleRefresh({ forceTree: true }); return; }
    if (command === 'new-dir' || command === 'new-file') {
      await handleCreateEntry(command === 'new-dir' ? 'dir' : 'file', row); return;
    }
    if (!row) return;
    if (command === 'toggle') await toggleDirectoryPath(row.path);
    else if (command === 'preview') await openPreview(row.path, row.name, row.size);
    else if (command === 'download') await downloadRemoteFile(row.path, row.name);
    else if (command === 'rename' && remoteWritable.value) await renameEntry(row);
    else if (command === 'delete' && remoteWritable.value) await deleteEntry(row);
    return;
  }
  // 空白区菜单没有宿主行：创建落在当前目录，其余三项承接自已下线的头部 ⋯。
  switch (command) {
    case 'refresh':
      if (!row) {
        await handleRefresh({ forceTree: true });
      } else {
        await refreshDirectory(
          row.kind === 'dir' ? row.path : workspaceParentPath(row.path),
          { refreshTree: true }
        );
      }
      return;
    case 'new-dir':
      await handleCreateEntry('dir', row);
      return;
    case 'new-file':
      await handleCreateEntry('file', row);
      return;
    case 'archive-root':
      await archiveDirectory(uploadTarget.value, t('messenger.filesArea.archiveCurrent'));
      return;
    case 'clear':
      await handleClearWorkspace();
      return;
    default:
      break;
  }
  if (!row) return;
  switch (command) {
    case 'toggle':
      await toggleDirectoryPath(row.path);
      return;
    case 'preview':
      await openPreview(row.path, row.name, row.size);
      return;
    case 'download': {
      const paths = commandSelectionPaths(row);
      if (paths.length > 1) await downloadSelectionPaths(paths);
      else enqueueDownloads([{ path: row.path, name: row.name, size: row.size }]);
      return;
    }
    case 'archive': {
      const paths = commandSelectionPaths(row);
      if (paths.length > 1) await downloadSelectionPaths(paths);
      else await archiveDirectory(row.path, t('messenger.filesArea.menu.archive'));
      return;
    }
    case 'rename':
      await renameEntry(row);
      return;
    case 'quote':
      quoteEntryToChat(row);
      return;
    case 'properties':
      openProperties(row);
      return;
    case 'delete': {
      const paths = commandSelectionPaths(row);
      if (paths.length > 1) await deleteSelection(paths);
      else await deleteEntry(row);
      return;
    }
    default:
      return;
  }
};

const renameEntry = async (row: WorkspaceVisibleRow) => {
  const request = directoryAbort;
  try {
    const value = await mzPrompt({
      title: t('common.edit'),
      message: t('messenger.filesArea.renamePrompt'),
      inputValue: row.name,
      validator: (input: string) =>
        isValidWorkspaceEntryName(input) ? true : t('messenger.filesArea.invalidName')
    });
    const nextName = String(value || '').trim();
    if (!nextName || nextName === row.name || !isCurrentWorkspace(request)) return;
    busy.value = true;
    const parent = workspaceParentPath(row.path);
    if (remoteInterlinkActive.value) await remoteMutation('workspace.move', { path: row.path, destination: joinWorkspacePath(parent, nextName) });
    else await moveWorkspacePath(row.path, joinWorkspacePath(parent, nextName));
    if (!isCurrentWorkspace(request)) return;
    removePaths([row.path]);
    await refreshDirectory(parent);
    ElMessage.success(t('messenger.filesArea.renameSuccess'));
  } catch (error) {
    if (isCurrentWorkspace(request) && ((error as { response?: unknown })?.response || error instanceof Error)) {
      ElMessage.error(resolveWorkspaceErrorMessage(error, t('common.requestFailed')));
    }
  } finally {
    if (isCurrentWorkspace(request)) busy.value = false;
  }
};

/**
 * 树内拖拽移动：把拖起的条目移进目标目录。
 * 目标目录展开时刷新它；源条目已从树里移除，不必再刷源目录。
 */
const handleTreeMove = async (payload: { paths: string[]; targetDir: string }) => {
  // 空串是合法目标：它表示工作区根目录，不能当成「没给目标」丢掉。
  const targetDir = String(payload?.targetDir ?? '').trim();
  const sources = (Array.isArray(payload?.paths) ? payload.paths : [])
    .map((path) => String(path || '').trim())
    .filter(Boolean);
  if (!sources.length) return;
  const request = directoryAbort;
  const moves: Array<{ from: string; to: string }> = [];
  let hitSameDir = false;
  for (const from of sources) {
    const name = from.split('/').pop() || '';
    if (!name) continue;
    const to = joinWorkspacePath(targetDir, name);
    if (to === from) {
      hitSameDir = true;
      continue;
    }
    moves.push({ from, to });
  }
  if (!moves.length) {
    if (hitSameDir) ElMessage.info(t('workspace.move.sameDir'));
    return;
  }
  busy.value = true;
  const moved: string[] = [];
  try {
    for (const move of moves) {
      if (remoteInterlinkActive.value) {
        await remoteMutation('workspace.move', { path: move.from, destination: move.to });
      } else {
        await moveWorkspacePath(move.from, move.to);
      }
      moved.push(move.from);
    }
    if (!isCurrentWorkspace(request)) return;
    if (moved.length) await refreshDirectory(targetDir);
    ElMessage.success(t('workspace.move.success'));
  } catch (error) {
    if (isCurrentWorkspace(request) && ((error as { response?: unknown })?.response || error instanceof Error)) {
      ElMessage.error(resolveWorkspaceErrorMessage(error, t('workspace.move.failed')));
    }
  } finally {
    // 批量中途失败也要把已移动的条目从原位置摘掉，避免树里留下幽灵行。
    if (moved.length) removePaths(moved);
    if (isCurrentWorkspace(request)) busy.value = false;
  }
};

const confirmDelete = async (count: number, name?: string): Promise<boolean> => {
  const message = name
    ? t('messenger.filesArea.deleteConfirm', { name })
    : t('messenger.filesArea.batchDeleteConfirm', { count });
  return mzConfirm({
    title: t('common.delete'),
    message,
    confirmText: t('common.delete'),
    cancelText: t('common.cancel'),
    tone: 'danger'
  });
};

const deleteEntry = async (row: WorkspaceVisibleRow) => {
  const request = directoryAbort;
  if (!(await confirmDelete(1, row.name)) || !isCurrentWorkspace(request)) return;
  busy.value = true;
  try {
    if (remoteInterlinkActive.value) await remoteMutation('workspace.delete', { path: row.path });
    else await deleteWorkspacePath(row.path);
    if (!isCurrentWorkspace(request)) return;
    removePaths([row.path]);
    await refreshDirectory(workspaceParentPath(row.path));
    ElMessage.success(t('messenger.filesArea.deleteSuccess'));
  } catch (error) {
    if (isCurrentWorkspace(request)) ElMessage.error(resolveWorkspaceErrorMessage(error, t('common.requestFailed')));
  } finally {
    if (isCurrentWorkspace(request)) busy.value = false;
  }
};

/** 批量删除：多选模式的批量条与右键多选菜单共用。 */
const deleteSelection = async (paths: string[]) => {
  if (!paths.length) return;
  if (!(await confirmDelete(paths.length))) return;
  busy.value = true;
  try {
    let outcome = { ok: true, succeeded: paths.length, failed: 0 };
    if (remoteInterlinkActive.value) {
      let failed = 0;
      for (const path of paths) {
        try {
          await remoteMutation('workspace.delete', { path });
        } catch {
          failed += 1;
        }
      }
      outcome = { ok: failed === 0, succeeded: paths.length - failed, failed };
    } else {
      outcome = await deleteWorkspacePaths(paths);
    }
    removePaths(paths);
    clearSelection();
    const directories = new Set(paths.map((path) => workspaceParentPath(path)));
    for (const directory of directories) {
      await refreshDirectory(directory);
    }
    if (outcome.ok) {
      ElMessage.success(t('messenger.filesArea.deleteSuccess'));
    } else {
      ElMessage.warning(
        t('messenger.filesArea.partialDelete', { done: outcome.succeeded, failed: outcome.failed })
      );
    }
  } catch (error) {
    ElMessage.error(resolveWorkspaceErrorMessage(error, t('common.requestFailed')));
  } finally {
    busy.value = false;
  }
};

const DOWNLOAD_VISIBLE_TASKS = 12;
const DOWNLOAD_AUTO_CLEAR_DELAY_MS = 2000;
let downloadAutoClearTimer: number | null = null;

const cancelDownloadAutoClear = () => {
  if (downloadAutoClearTimer === null) return;
  window.clearTimeout(downloadAutoClearTimer);
  downloadAutoClearTimer = null;
};

/** 全部任务成功后自动收起下载框；有失败项时保留，方便用户重试。 */
const scheduleDownloadAutoClear = (failed: number) => {
  cancelDownloadAutoClear();
  if (failed > 0) return;
  downloadAutoClearTimer = window.setTimeout(() => {
    downloadAutoClearTimer = null;
    downloadQueue.clearSettled();
  }, DOWNLOAD_AUTO_CLEAR_DELAY_MS);
};

const downloadQueue = createWorkspaceDownloadQueue({
  concurrency: 3,
  onDrained: (summary) => {
    if (summary.done === 1 && summary.failed === 0) {
      ElMessage.success(t('common.downloaded', { name: summary.name }));
    } else if (summary.done > 0) {
      ElMessage.success(t('messenger.filesArea.batchDownloadDone', { count: summary.done }));
    }
    if (summary.failed > 0) {
      ElMessage.error(t('messenger.filesArea.downloadFailedCount', { count: summary.failed }));
    }
    scheduleDownloadAutoClear(summary.failed);
  }
});

const archiving = computed(() =>
  downloadQueue.tasks.some((task) =>
    task.archive && (task.status === 'queued' || task.status === 'downloading')
  )
);
const archivingPath = computed(() =>
  downloadQueue.tasks.find((task) =>
    task.archive && (task.status === 'queued' || task.status === 'downloading')
  )?.path || ''
);
const activeDownloadCount = computed(() =>
  downloadQueue.tasks.filter((task) => task.status === 'queued' || task.status === 'downloading').length
);
const downloadTasks = computed(() => {
  const tasks = downloadQueue.tasks;
  const pending = tasks.filter((task) => task.status !== 'done');
  if (pending.length >= DOWNLOAD_VISIBLE_TASKS) return pending.slice(0, DOWNLOAD_VISIBLE_TASKS);
  return [...pending, ...tasks.filter((task) => task.status === 'done').slice(-2)];
});

const downloadPercent = (task: WorkspaceDownloadTask): number => {
  if (task.status === 'done') return 100;
  if (!task.size) return task.status === 'downloading' ? 100 : 0;
  return Math.max(0, Math.min(100, Math.round((task.loaded / task.size) * 100)));
};

const downloadProgressLabel = (task: WorkspaceDownloadTask): string => {
  if (task.status === 'queued') return t('messenger.filesArea.downloadQueued');
  if (task.status === 'failed') return t('messenger.filesArea.downloadFailedShort');
  if (task.status === 'cancelled') return t('messenger.filesArea.downloadCancelled');
  if (task.status === 'done') return '100%';
  return task.size ? `${downloadPercent(task)}%` : formatWorkspaceBytes(task.loaded);
};

const enqueueDownloads = (requests: WorkspaceDownloadRequest[]): void => {
  if (!requests.length) return;
  cancelDownloadAutoClear();
  const result = downloadQueue.enqueue(requests);
  if (result.rejected > 0) {
    ElMessage.warning(t('messenger.filesArea.downloadQueueFull', { count: result.rejected }));
  }
};

/** 批量下载：右键菜单对多选集合按整批执行。 */
const downloadSelectionPaths = async (paths: string[]) => {
  const rowByPath = new Map(rows.value.map((row) => [row.path, row]));
  enqueueDownloads(paths.map((path) => {
    const row = rowByPath.get(path);
    return {
      path,
      name: row?.name || path.split('/').pop() || 'download',
      size: row?.size,
      archive: row?.kind === 'dir'
    };
  }));
};

const quoteEntryToChat = (row: WorkspaceVisibleRow) => {
  const ok = queueWorkspaceChatReference({
    path: row.path
  });
  if (ok) {
    ElMessage.success(t('messenger.filesArea.quoteSuccess'));
  } else {
    ElMessage.warning(t('messenger.filesArea.quoteFailed'));
  }
};

// --------------------------------------------------------------- properties

/** 行属性：文件直接展示行内大小，目录由对话框拉取服务端递归统计。 */
const openProperties = (row: WorkspaceVisibleRow) => {
  propertiesDialog.name = row.name;
  propertiesDialog.path = row.path;
  propertiesDialog.kind = row.kind === 'dir' ? 'dir' : 'file';
  propertiesDialog.size = row.size;
  propertiesDialog.updatedTime = row.updatedTime;
  propertiesDialog.visible = true;
};

// ------------------------------------------------------------------ preview

type PreviewKind = 'text' | 'html' | 'image' | 'svg' | 'pdf' | 'audio' | 'video' | 'model' | 'onlyoffice' | 'drawio' | 'unsupported';

const preview = reactive({
  visible: false,
  loading: false,
  title: '',
  path: '',
  metaLabel: '',
  hint: '',
  error: '',
  tooLarge: false,
  editable: false,
  saving: false,
  previewKind: 'text' as PreviewKind,
  previewUrl: '',
  content: ''
});

const officeDialog = reactive({ visible: false, path: '' });
const drawioDialog = reactive({ visible: false, path: '' });
let previewHtmlObjectUrls: string[] = [];

const releasePreviewUrl = () => {
  if (preview.previewUrl) {
    URL.revokeObjectURL(preview.previewUrl);
    preview.previewUrl = '';
  }
  previewHtmlObjectUrls.forEach((url) => URL.revokeObjectURL(url));
  previewHtmlObjectUrls = [];
};

let previewAbort: AbortController | null = null;
let previewSerial = 0;

const openPreview = async (path: string, name: string, size: number) => {
  if (remoteInterlinkActive.value) {
    await openRemoteFilePreview(path, name, size);
    return;
  }
  const kind = resolveWorkspaceResourcePreviewKind(name, 0) as PreviewKind;
  if (kind === 'onlyoffice') {
    officeDialog.path = path;
    officeDialog.visible = true;
    return;
  }
  if (kind === 'drawio') {
    drawioDialog.path = path;
    drawioDialog.visible = true;
    return;
  }

  releasePreviewUrl();
  Object.assign(preview, {
    visible: true,
    loading: true,
    title: name,
    path,
    metaLabel: `${path}  ·  ${formatWorkspaceBytes(size)}`,
    hint: '',
    error: '',
    tooLarge: false,
    editable: false,
    saving: false,
    previewKind: kind,
    previewUrl: '',
    content: ''
  });

  try {
    if (kind === 'text') {
      const loaded = await loadWorkspaceDocumentPreview({
        path,
        sizeBytes: size,
        maxBytes: WORKSPACE_DOCUMENT_TEXT_MAX_BYTES,
        readText: () => readWorkspaceFileContent(path, WORKSPACE_DOCUMENT_TEXT_MAX_BYTES),
        fetchBlob: async (relativePath) => (await fetchWorkspacePathBlob(relativePath)).blob
      });
      if (loaded.status === 'too-large') {
        preview.tooLarge = true;
        preview.hint = resolveWorkspacePreviewTooLargeHint();
        return;
      }
      preview.previewKind = loaded.kind;
      previewHtmlObjectUrls = loaded.objectUrls;
      preview.previewUrl = loaded.previewUrl;
      preview.content = loaded.content;
      preview.editable = loaded.editable;
      if (loaded.truncated) preview.hint = t('workspace.preview.truncatedHint');
      else if (!loaded.editable) preview.hint = t('workspace.preview.previewOnlyHint');
      preview.metaLabel = `${path}  ·  ${formatWorkspaceBytes(loaded.size || size)}`;
      return;
    }
    if (kind === 'unsupported') {
      preview.hint = t('workspace.preview.unsupportedHint');
      return;
    }
    const extension = name.split('.').pop()?.toLowerCase() || '';
    const blob = await fetchWorkspacePathBlob(path, {
      preview: METAFILE_EXTENSIONS.has(extension) ? 'png' : undefined
    });
    // 下载端点的 Content-Type 未必等于预览类型（音频/视频、元文件转 PNG 都如此），
    // 这里按预览类型归一化一次：blob 的类型就是媒体元素判断能否解码的依据。
    preview.previewUrl = URL.createObjectURL(
      normalizeWorkspacePreviewBlob(blob.blob, kind, extension)
    );
  } catch (error) {
    preview.error = resolveWorkspaceErrorMessage(error, t('messenger.filesArea.openFailed'));
  } finally {
    preview.loading = false;
  }
};

/**
 * 远程只读预览：内容走一条 L0 `workspace.read` 命令；编辑器类文件
 * （OnlyOffice/drawio 依赖云端文件端点）降级为提示。
 */
const openRemoteFilePreview = async (path: string, name: string, size: number) => {
  const blocked = readBlockedReason.value;
  if (blocked) {
    ElMessage.warning(blocked);
    return;
  }

  const extension = extractWorkspaceResourceExtension(name) || workspaceFileExtension(name);
  previewSerial += 1;
  const serial = previewSerial;
  releasePreviewUrl();
  Object.assign(preview, {
    visible: true,
    loading: true,
    title: name,
    path,
    metaLabel: `${path}  ·  ${formatWorkspaceBytes(size)}`,
    hint: '',
    error: '',
    tooLarge: false,
    editable: false,
    saving: false,
    previewKind: 'unsupported' as PreviewKind,
    previewUrl: '',
    content: ''
  });

  if (Number(size) > REMOTE_PREVIEW_MAX_BYTES) {
    preview.loading = false;
    preview.tooLarge = true;
    preview.hint = resolveWorkspacePreviewTooLargeHint();
    return;
  }

  const declaredKind = resolveWorkspaceResourcePreviewKind(name, size);
  const isEditorOnly = declaredKind === 'onlyoffice' || declaredKind === 'drawio';

  const controller = new AbortController();
  previewAbort = controller;
  const outcome = await readRemoteFile({
    to: interlinkTarget.value,
    workspaceId: interlinkWorkspaceId.value || undefined,
    path,
    signal: controller.signal
  });

  if (serial !== previewSerial) return;
  previewAbort = null;
  preview.loading = false;

  if (!outcome.payload) {
    preview.error = outcome.failure || t('messenger.filesArea.openFailed');
    preview.previewKind = 'unsupported';
    return;
  }

  if (outcome.payload.truncated) {
    preview.hint = t('interlink.workspace.truncatedHint', {
      size: formatWorkspaceBytes(outcome.payload.size)
    });
  }

  if (isEditorOnly) {
    preview.previewKind = 'unsupported';
    preview.hint = t('interlink.workspace.editorUnsupported');
    return;
  }

  if (declaredKind === 'text' || declaredKind === 'unsupported') {
    if (typeof outcome.payload.text === 'string') {
      preview.previewKind = 'text';
      preview.content = outcome.payload.text;
      preview.editable = remoteWritable.value && !outcome.payload.truncated;
      return;
    }
    preview.previewKind = 'unsupported';
    preview.hint = resolveWorkspacePreviewUnsupportedHint();
    return;
  }

  const bytes = outcome.payload.bytes;
  if (!bytes) {
    preview.error = t('messenger.filesArea.openFailed');
    preview.previewKind = 'unsupported';
    return;
  }

  const blob = normalizeWorkspacePreviewBlob(new Blob([bytes]), declaredKind, extension);
  preview.previewUrl = URL.createObjectURL(blob);
  preview.previewKind = declaredKind as PreviewKind;
};

/** Read a remote file once and save the exact bytes. A truncated command result
 * is never presented as a complete download. */
const downloadRemoteFile = async (path: string, name: string) => {
  const blocked = readBlockedReason.value;
  if (blocked) {
    ElMessage.warning(blocked);
    return;
  }
  busy.value = true;
  const request = directoryAbort;
  try {
    const outcome = await readRemoteFile({
      to: interlinkTarget.value,
      workspaceId: interlinkWorkspaceId.value || undefined,
      path,
      signal: request.signal
    });
    if (request !== directoryAbort || request.signal.aborted) return;
    if (!outcome.payload) throw new Error(outcome.failure || outcome.errorCode || 'READ_FAILED');
    if (outcome.payload.truncated) {
      ElMessage.warning(t('interlink.workspace.truncatedHint', { size: formatWorkspaceBytes(outcome.payload.size) }));
      return;
    }
    const blob = outcome.payload.bytes
      ? new Blob([outcome.payload.bytes])
      : new Blob([outcome.payload.text], { type: 'text/plain;charset=utf-8' });
    saveBlobAsDownload(blob, name || 'download');
  } catch (error) {
    if (request === directoryAbort && !request.signal.aborted) {
      ElMessage.error(resolveWorkspaceErrorMessage(error, t('messenger.filesArea.downloadFailed')));
    }
  } finally {
    if (request === directoryAbort) busy.value = false;
  }
};

const closePreview = () => {
  if (preview.saving) return;
  previewAbort?.abort();
  previewAbort = null;
  previewSerial += 1;
  preview.visible = false;
  releasePreviewUrl();
};

const handlePreviewDownload = async () => {
  if (!preview.path) return;
  // 远程文件不落云端存储：已取回的内容直接另存为本地文件。
  if (remoteInterlinkActive.value) {
    if (preview.previewUrl) {
      saveObjectUrlAsDownload(preview.previewUrl, preview.title || 'download');
      return;
    }
    if (preview.content) {
      const blob = new Blob([preview.content], { type: 'text/plain;charset=utf-8' });
      saveBlobAsDownload(blob, preview.title || 'download');
      return;
    }
    ElMessage.warning(t('interlink.workspace.downloadUnavailable'));
    return;
  }
  enqueueDownloads([{ path: preview.path, name: preview.title || 'download' }]);
};

const handlePreviewSave = async (content: string) => {
  if (!preview.path || preview.saving) return;
  const request = directoryAbort;
  preview.saving = true;
  try {
    if (remoteInterlinkActive.value) await remoteMutation('workspace.write', { path: preview.path, content });
    else await writeWorkspaceFileContent(preview.path, content);
    if (!isCurrentWorkspace(request)) return;
    preview.content = content;
    await refreshDirectory(workspaceParentPath(preview.path));
    ElMessage.success(t('messenger.filesArea.saved'));
  } catch (error) {
    if (isCurrentWorkspace(request)) ElMessage.error(resolveWorkspaceErrorMessage(error, t('messenger.filesArea.saveFailed')));
  } finally {
    if (isCurrentWorkspace(request)) preview.saving = false;
  }
};

const handleOfficeVisibleChange = (visible: boolean) => {
  officeDialog.visible = visible;
  if (!visible) officeDialog.path = '';
};

const handleDrawioVisibleChange = (visible: boolean) => {
  drawioDialog.visible = visible;
  if (!visible) drawioDialog.path = '';
};

const handleEditorSaved = async (payload?: { path?: string }) => {
  const path = String(payload?.path || officeDialog.path || drawioDialog.path || '');
  if (!path) return;
  await refreshDirectory(workspaceParentPath(path));
};

// ------------------------------------------------------------ clear workspace

const handleClearWorkspace = async () => {
  if (busy.value) return;
  const confirmed = await mzConfirm({
    title: t('messenger.filesArea.clear'),
    message: t('messenger.filesArea.clearWarning'),
    confirmText: t('common.clear'),
    cancelText: t('common.cancel'),
    tone: 'danger'
  });
  if (!confirmed) return;
  busy.value = true;
  try {
    await clearWorkspaceRoot();
    // Root and every expanded directory changed; reset to a single fresh load.
    tree.reset();
    uploadTarget.value = '';
    selectionAnchorPath.value = '';
    await loadDirectory('', { force: true });
    ElMessage.success(t('messenger.filesArea.clearSuccess'));
  } catch (error) {
    ElMessage.error(resolveWorkspaceErrorMessage(error, t('common.requestFailed')));
  } finally {
    busy.value = false;
  }
};

// -------------------------------------------------------- cross-module wiring

/** Esc closes search or clears the shortcut selection from anywhere in the file area (plan §6.1). */
const handleWindowKeydown = (event: KeyboardEvent) => {
  if (event.key !== 'Escape') return;
  if (searchOpen.value) {
    exitSearch();
    return;
  }
  if (selectedList.value.length) clearSelection();
};

// Timeline / patch labels (B3) can ask the file area to reveal a path.
watch(
  () => pendingWorkspaceReveal.value?.token,
  async () => {
    const request = pendingWorkspaceReveal.value;
    if (!request) return;
    // 远程投影里没有云端路径可定位，直接消费掉请求，不触发云端目录分页拉取。
    if (remoteInterlinkActive.value) {
      clearWorkspaceReveal(request.token);
      ElMessage.info(t('messenger.filesArea.revealMissing'));
      return;
    }
    const found = await revealPath(request.path);
    if (!found) ElMessage.info(t('messenger.filesArea.revealMissing'));
    clearWorkspaceReveal(request.token);
  }
);

onMounted(() => {
  window.addEventListener('keydown', handleWindowKeydown);
  workspaceRefreshStop = onWorkspaceRefresh(refreshFromWorkspaceEvent);
  if (remoteInterlinkActive.value) {
    void enterRemoteWorkspace();
    return;
  }
  void loadDirectory('');
});

// 目标工作区变化（设备或工作区参数任一变化）：重铺影子快照并尝试实时根目录。
watch(
  () =>
    remoteInterlinkActive.value
      ? `${remoteInterlinkDeviceId.value || ''}\n${interlinkWorkspaceId.value || ''}`
      : '',
  () => {
    directoryRefresh.reset();
    directoryAbort.controller.abort();
    directoryAbort = createAbortHost();
    tree.reset();
    busy.value = false;
    uploadTarget.value = '';
    remoteOperationState.value = '';
    preview.saving = false;
    closePreview();
    officeDialog.visible = false;
    drawioDialog.visible = false;
    newFileDialog.visible = false;
    propertiesDialog.visible = false;
    exitSearch();
    if (remoteInterlinkActive.value) {
      void enterRemoteWorkspace();
    } else {
      void loadDirectory('');
    }
  }
);

// A deep link may load before the device catalog, or the device may reconnect.
// Refresh only when listing becomes available; status polling must not rebuild
// a tree that is already usable.
watch(listBlockedReason, (reason, previous) => {
  if (remoteInterlinkActive.value && previous && !reason && enteringDirectory !== directoryAbort) {
    void tree.loadDirectory('', { force: true });
  }
});

onBeforeUnmount(() => {
  window.removeEventListener('keydown', handleWindowKeydown);
  workspaceRefreshStop?.();
  workspaceRefreshStop = null;
  directoryRefresh.dispose();
  uploadQueue.dispose();
  cancelDownloadAutoClear();
  downloadQueue.dispose();
  clearSearchTimer();
  searchSerial += 1;
  searchAbort?.abort();
  searchAbort = null;
  previewAbort?.abort();
  previewAbort = null;
  directoryAbort.controller.abort();
  releasePreviewUrl();
});
</script>
