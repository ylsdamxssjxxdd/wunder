<template>
  <aside
    ref="sidebarEl"
    class="messenger-sidebar"
    data-testid="messenger-sidebar"
    :aria-label="t('messenger.sidebar.deviceGroup')"
  >
    <div ref="workspaceRegionEl" class="messenger-sidebar-workspace-region" :style="workspaceRegionStyle">
      <!-- 设备选择器：云端版自身是「云端」，互通设备（桌面版/命令行）各自成项。
           切换设备即切换下面显示的工作区集合，设备之间不再混在同一棵树里。 -->
      <div class="messenger-sidebar-device-bar">
        <button
          ref="deviceButtonEl"
          class="messenger-sidebar-device"
          type="button"
          data-testid="messenger-device-selector"
          :title="deviceSelectLabel"
          :aria-label="deviceSelectLabel"
          :aria-expanded="deviceMenuOpen"
          aria-haspopup="listbox"
          @click="toggleDeviceMenu"
          @keydown.esc.prevent="closeDeviceMenu"
        >
          <span class="messenger-sidebar-device-label">{{ selectedDevice.label }}</span>
          <i
            class="fa-solid fa-chevron-down messenger-sidebar-device-chevron"
            :class="{ 'is-open': deviceMenuOpen }"
            aria-hidden="true"
          ></i>
        </button>
      </div>

      <!-- 当前设备的云端工作区：云端只有一个工作区，行固定展开、不可点击，仅图标高亮。 -->
      <template v-if="!interlinkRemoteSelected">
        <div
          class="messenger-sidebar-workspace-row is-static"
          :aria-label="cloudWorkspaceName"
        >
          <i class="messenger-sidebar-workspace-icon fa-solid fa-cloud" aria-hidden="true"></i>
          <span class="messenger-sidebar-workspace-name" :title="cloudWorkspaceName">{{ cloudWorkspaceName }}</span>
          <span class="messenger-sidebar-workspace-meta">{{ workspaceMetaLabel }}</span>
          <!-- 唯一的「新建线程」入口（左栏顶部的「新任务」按钮已移除），所以常驻可见、不再悬停才出现。 -->
          <button
            class="messenger-sidebar-workspace-menu"
            type="button"
            :disabled="newTaskDisabled"
            :title="t('chat.newSession')"
            :aria-label="t('chat.newSession')"
            @click.stop="handleNewTask"
          >
            <i class="fa-solid fa-plus" aria-hidden="true"></i>
          </button>
        </div>

        <!-- 线程树常驻：唯一工作区无需收起。 -->
        <MessengerThreadTree
          :items="threads"
          :active-session-id="activeSessionId"
          :agent-id="agentIdForApi"
          @open="handleThreadOpen"
          @trajectory="emit('thread-trajectory', $event)"
          @rename="emit('rename-thread', $event)"
          @archive="emit('archive-thread', $event)"
          @archive-threads="emit('archive-threads', $event)"
        />
      </template>

      <!-- 当前设备的工作区行。行只属于一台设备，标签不再重复设备名；
           最小投影设备保留明确的默认本地工作区；具名目录各占一个条目。
           点击行把文件区切到对应目录（URL `?node=&ws=`），行顺序是云端版账号级偏好。 -->
      <template v-else>
        <template v-for="entry in visibleWorkspaceEntries" :key="entry.key">
          <div
            class="messenger-sidebar-workspace-row"
            :class="{
              'is-selected': isRowSelected(entry),
              'is-dragging': dragKey === entry.key,
              'is-drop-target': dropTargetKey === entry.key
            }"
            role="button"
            tabindex="0"
            draggable="true"
            :aria-label="t('interlink.workspace.rowAria', { name: workspaceRowLabel(entry) })"
            :aria-expanded="isSelectedLocalEntry(entry) && expandedWorkspaceKey === entry.key"
            @click="selectWorkspaceRow(entry)"
            @keydown.enter.self.prevent="selectWorkspaceRow(entry)"
            @keydown.space.self.prevent="selectWorkspaceRow(entry)"
            @dragstart="handleRowDragStart(entry, $event)"
            @dragend="handleRowDragEnd"
            @dragover.prevent="handleRowDragOver(entry)"
            @dragleave="handleRowDragLeave(entry)"
            @drop.prevent="handleRowDrop(entry)"
          >
            <i
              class="messenger-sidebar-workspace-icon"
              :class="isRowSelected(entry) ? 'fa-solid fa-folder' : 'fa-regular fa-folder'"
              aria-hidden="true"
            ></i>
            <span class="messenger-sidebar-workspace-name" :title="workspaceRowLabel(entry)">
              {{ workspaceRowLabel(entry) }}
            </span>
            <button
              class="messenger-sidebar-workspace-menu"
              type="button"
              :disabled="Boolean(newRemoteThreadKey || createBlocked)"
              :title="createBlocked || t('chat.newSession')"
              :aria-label="t('chat.newSession')"
              @click.stop="createRemoteThread(entry)"
            >
              <i v-if="newRemoteThreadKey === entry.key" class="fa-solid fa-spinner fa-spin" aria-hidden="true"></i>
              <i v-else class="fa-solid fa-plus" aria-hidden="true"></i>
            </button>
          </div>
          <button v-if="newRemoteThreadKey === entry.key && creatingNeedsApproval"
            class="interlink-create-cancel" type="button" @click="cancelThreadCreation">
            {{ t('interlink.operation.waitApproval') }} · {{ t('common.cancel') }}
          </button>
          <InterlinkThreadTree
            v-if="isSelectedLocalEntry(entry) && expandedWorkspaceKey === entry.key"
            :items="selectedRemoteThreads"
            :loading="remoteThreadsLoading"
            :error="readBlocked || remoteThreadsError || createBlocked"
            :has-more="remoteThreadsHasMore"
            :truncated="remoteThreadsTruncated"
            :active-id="remoteThreadToOpen"
            @open="openRemoteThread"
            @refresh="refreshRemoteThreads"
            @load-more="loadSelectedRemoteShadow(true)"
          />
        </template>
      </template>

      <Teleport to="body">
        <div
          v-if="deviceMenuOpen"
          ref="deviceMenuEl"
          class="messenger-sidebar-device-menu"
          :style="deviceMenuStyle"
          role="listbox"
          :aria-label="t('messenger.sidebar.deviceGroup')"
          data-testid="messenger-device-menu"
        >
          <button
            v-for="device in deviceOptions"
            :key="device.key"
            class="messenger-sidebar-device-option"
            :class="{ 'is-selected': isDeviceSelected(device) }"
            type="button"
            role="option"
            :aria-selected="isDeviceSelected(device)"
            :data-device-key="device.key"
            data-testid="messenger-device-option"
            @click="selectDevice(device)"
          >
            <i class="messenger-sidebar-device-option-icon" :class="device.icon" aria-hidden="true"></i>
            <span class="messenger-sidebar-device-option-name" :title="device.label">{{ device.label }}</span>
            <span class="messenger-sidebar-device-option-kind">{{ deviceKindLabel(device) }}</span>
            <span
              v-if="device.node"
              class="interlink-status-dot"
              :class="statusDotClass(device.node.status)"
              :title="t(statusLabelKey(device.node.status))"
              :aria-label="t(statusLabelKey(device.node.status))"
            ></span>
            <i
              v-if="isDeviceSelected(device)"
              class="fa-solid fa-check messenger-sidebar-device-option-check"
              aria-hidden="true"
            ></i>
          </button>
          <div v-if="deviceMenuHint" class="messenger-sidebar-device-empty">{{ deviceMenuHint }}</div>
        </div>
      </Teleport>
    </div>

    <div
      ref="splitterEl"
      class="messenger-sidebar-splitter"
      :class="{ 'is-dragging': isResizing }"
      role="separator"
      aria-orientation="horizontal"
      :aria-label="t('messenger.sidebar.resize')"
      tabindex="0"
      @pointerdown.prevent="startResize"
      @dblclick.prevent="resetResize"
      @keydown.up.prevent="nudgeResize(-24)"
      @keydown.down.prevent="nudgeResize(24)"
    ></div>

    <!-- Lower region: cloud working-directory interaction area (B2). -->
    <div class="messenger-sidebar-files-region" :style="filesRegionStyle">
      <WorkspaceFilesPanel :node="remoteInterlinkNode" :shadow-api="shadowApi" :workspace-id="selectedRemoteWorkspaceId" />
    </div>

    <div ref="footerEl" class="messenger-sidebar-footer">
      <button
        class="messenger-sidebar-settings"
        :class="{ 'is-active': settingsActive }"
        type="button"
        :title="t('messenger.sidebar.settings')"
        @click="emit('open-settings')"
      >
        <!-- 对齐桌面参考主页面：按钮上直接展示当前用户（头像 + 名称），点击呼出设置窗口。 -->
        <span class="messenger-sidebar-avatar" :style="currentUserAvatarStyle" aria-hidden="true">
          <img
            v-if="currentUserAvatarImageUrl"
            class="messenger-sidebar-avatar-image"
            :src="currentUserAvatarImageUrl"
            alt=""
          />
          <span v-else class="messenger-sidebar-avatar-text">{{ avatarLabel(currentUsername) }}</span>
        </span>
        <span class="messenger-sidebar-settings-name">{{ currentUsername || t('user.guest') }}</span>
      </button>
      <button
        class="messenger-sidebar-announcement"
        type="button"
        :title="t('messenger.sidebar.announcement')"
        :aria-label="t('messenger.sidebar.announcement')"
        @click="emit('open-announcement')"
      >
        <i class="fa-regular fa-bell" aria-hidden="true"></i>
        <span
          v-if="props.announcementUnread"
          class="messenger-sidebar-announcement-dot"
          aria-hidden="true"
        ></span>
      </button>
    </div>
  </aside>
</template>

<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue';
import MessengerThreadTree from './MessengerThreadTree.vue';
import InterlinkThreadTree from '@/views/messenger/interlink/InterlinkThreadTree.vue';
import { WorkspaceFilesPanel } from '@/views/messenger/lazyPanels';
import { useInterlinkNodes } from '@/views/messenger/interlink/useInterlinkNodes';
import { useInterlinkShadow } from '@/views/messenger/interlink/useInterlinkShadow';
import { useInterlinkNodeTarget } from '@/views/messenger/interlink/interlinkNodeTarget';
import {
  fetchInterlinkWorkspaceOrder,
  interlinkDeviceTarget,
  saveInterlinkWorkspaceOrder
} from '@/api/interlink';
import type { InterlinkNode, InterlinkShadowThread } from '@/api/interlink';
import {
  DISABLED_REASON_KEY,
  INTERLINK_NODE_MAX_RENDERED,
  interlinkWorkspaceRows,
  isDeviceNode,
  nodeTypeIcon,
  nodeTypeLabelKey,
  resolveDisabledReason,
  statusDotClass,
  statusLabelKey,
  type InterlinkWorkspaceRow
} from '@/views/messenger/interlink/interlinkNodeModel';
import { interlinkCommandError, runInterlinkCommand } from '@/views/messenger/interlink/interlinkCommandRunner';
import {
  applyWorkspaceOrder,
  moveWorkspaceRow
} from '@/views/messenger/interlink/interlinkWorkspaceOrder';
import type { MessengerControllerContext } from '../controller/messengerControllerContext';
import { buildTaskList } from '@/views/messenger/taskList';

const props = defineProps<{ controller: MessengerControllerContext; announcementUnread?: boolean }>();
const emit = defineEmits<{
  'new-task': [];
  'select-workspace': [];
  'open-thread': [id: string];
  'open-local-thread': [payload: { target: string; workspaceId: string; threadId: string }];
  'local-thread-access': [reason: string];
  'thread-trajectory': [id: string];
  'rename-thread': [id: string];
  'archive-thread': [id: string];
  'archive-threads': [ids: string[]];
  'open-settings': [];
  'open-announcement': [];
}>();

const t = props.controller.t;
const chatStore = props.controller.chatStore;
const activeSessionId = computed(() => String(chatStore.activeSessionId || ''));
const agentIdForApi = props.controller.activeAgentIdForApi;
const newTaskDisabled = computed(
  () => Boolean(props.controller.creatingAgentSession?.value) || Boolean(props.controller.isMessengerInteractionBlocked?.value)
);
const settingsActive = computed(() => Boolean(props.controller.showChatSettingsView?.value));

// 设置按钮头像：复用与站点头部同一份用户头像投影，不新造接口。
const avatarLabel = props.controller.avatarLabel;
const currentUsername = props.controller.currentUsername;
const currentUserAvatarImageUrl = props.controller.currentUserAvatarImageUrl;
const currentUserAvatarStyle = props.controller.currentUserAvatarStyle;

// ---------------------------------------------------------------- workspace

const WORKSPACE_SPLIT_STORAGE_KEY = 'messenger:sidebar:split';
const MIN_SPLIT = 0.3;
const MAX_SPLIT = 0.8;
const DEFAULT_SPLIT = 0.6;

const cloudWorkspaceName = computed(() => t('messenger.workspace.defaultName'));

// 搜索栏已移除（对齐桌面）：线程树恢复为不过滤。
// 注意：`controller.keywordInput` 仍是 sessionHub 搜索（中间栏 sections 过滤）的唯一输入源，
// 其 store 字段、debounce watcher 与 controller 内过滤逻辑保留未删，等主智能体决定是否重新挂载入口。
const threads = computed(() =>
  buildTaskList(chatStore.sessions || [], String(agentIdForApi?.value || ''), t('chat.newSession'))
);
const workspaceMetaLabel = computed(() => {
  const total = threads.value.length;
  if (!total) return t('messenger.status.idle');
  return t('messenger.sidebar.threadCount', { count: total });
});

// ------------------------------------------------- 设备与本地工作区（§6.3）

const interlink = useInterlinkNodes({
  active: computed(() => !settingsActive.value),
  pageSize: INTERLINK_NODE_MAX_RENDERED
});
const {
  target: interlinkTarget,
  deviceId: interlinkDeviceId,
  workspaceId: interlinkWorkspaceId,
  isRemote: interlinkRemoteSelected,
  writeTarget: writeInterlinkTarget,
  backToCloud: backToCloudWorkspace
} = useInterlinkNodeTarget();

/** 节点 → 工作区行的映射是纯函数；上限在模型里统一收敛，不一次铺开。 */
const workspaceRows = computed(() =>
  interlinkWorkspaceRows(interlink.deviceNodes.value.filter((node) => node.node_id === interlinkDeviceId.value))
);

/** 设备已经在顶部标明，行内只显示工作区自身的名字。 */
const workspaceRowLabel = (row: InterlinkWorkspaceRow): string =>
  row.name || t('interlink.workspace.localDefault');

// ------------------------------------------------------------ 设备选择器

type DeviceOption = {
  key: string;
  kind: 'cloud' | 'device';
  label: string;
  icon: string;
  node?: InterlinkNode;
};

const CLOUD_ENTRY_KEY = 'cloud';

/** 云端版自身是云端；互通设备（桌面版/命令行）按节点目录各成一项。 */
const deviceOptions = computed<DeviceOption[]>(() => {
  const options: DeviceOption[] = [
    { key: CLOUD_ENTRY_KEY, kind: 'cloud', label: t('messenger.sidebar.deviceCloud'), icon: 'fa-solid fa-cloud' }
  ];
  const seen = new Set<string>();
  for (const node of interlink.nodes.value || []) {
    if (!isDeviceNode(node)) continue;
    const id = String(node.node_id || '').trim();
    if (!id || seen.has(id)) continue;
    seen.add(id);
    options.push({
      key: id,
      kind: 'device',
      label: String(node.label || id).trim(),
      icon: nodeTypeIcon(node.node_type),
      node
    });
  }
  return options;
});

const selectedDevice = computed<DeviceOption>(() => {
  if (!interlinkRemoteSelected.value) return deviceOptions.value[0];
  const deviceId = interlinkDeviceId.value;
  return deviceOptions.value.find((device) => device.kind === 'device' && device.key === deviceId) || {
    key: deviceId || 'device',
    kind: 'device',
    label: deviceId || t('interlink.nodeType.unknown'),
    icon: 'fa-solid fa-display'
  };
});

const deviceKindLabel = (device: DeviceOption): string =>
  device.kind === 'cloud'
    ? t('messenger.sidebar.deviceHostCloud')
    : t(nodeTypeLabelKey(device.node?.node_type));

const deviceSelectLabel = computed(
  () => `${t('messenger.sidebar.deviceSelect')}: ${selectedDevice.value.label}`
);

const isDeviceSelected = (device: DeviceOption): boolean =>
  device.kind === 'cloud'
    ? !interlinkRemoteSelected.value
    : interlinkRemoteSelected.value && interlinkDeviceId.value === device.key;

const deviceMenuHint = computed(() => {
  if (deviceOptions.value.length > 1) return '';
  return interlink.loading.value
    ? t('messenger.sidebar.deviceLoading')
    : t('messenger.sidebar.deviceEmpty');
});

const deviceButtonEl = ref<HTMLButtonElement | null>(null);
const deviceMenuEl = ref<HTMLElement | null>(null);
const deviceMenuOpen = ref(false);
const deviceMenuStyle = ref<Record<string, string>>({});

const positionDeviceMenu = (): void => {
  const rect = deviceButtonEl.value?.getBoundingClientRect();
  if (!rect) return;
  const width = Math.max(210, rect.width);
  deviceMenuStyle.value = {
    top: `${rect.bottom + 4}px`,
    left: `${Math.max(8, Math.min(rect.left, window.innerWidth - width - 8))}px`,
    width: `${width}px`
  };
};

const closeDeviceMenu = (): void => {
  deviceMenuOpen.value = false;
};

const toggleDeviceMenu = (): void => {
  if (deviceMenuOpen.value) {
    closeDeviceMenu();
    return;
  }
  if (Date.now() - interlink.lastLoadedAt.value > 2000) void interlink.load('poll');
  positionDeviceMenu();
  deviceMenuOpen.value = true;
};

const selectDevice = async (device: DeviceOption): Promise<void> => {
  closeDeviceMenu();
  if (device.kind === 'cloud') {
    if (!interlinkRemoteSelected.value) return;
    await backToCloudWorkspace();
    if (interlinkRemoteSelected.value) return;
    expandedWorkspaceKey.value = CLOUD_ENTRY_KEY;
    emit('select-workspace');
  } else if (!interlinkRemoteSelected.value || interlinkDeviceId.value !== device.key) {
    await writeInterlinkTarget(interlinkDeviceTarget(device.key), '');
  }
  await nextTick();
  deviceButtonEl.value?.focus();
};

const handleOutsideDeviceMenu = (event: Event): void => {
  if (!deviceMenuOpen.value) return;
  const path = event.composedPath();
  if (deviceButtonEl.value && path.includes(deviceButtonEl.value)) return;
  if (deviceMenuEl.value && path.includes(deviceMenuEl.value)) return;
  closeDeviceMenu();
};

const handleDeviceMenuKeydown = (event: KeyboardEvent): void => {
  if (event.key === 'Escape') closeDeviceMenu();
};

watch(interlinkTarget, closeDeviceMenu);

// One disclosure, matching the desktop workspace tree. Selection remains in
// the route; collapsing never clears it or opens another conversation.
const expandedWorkspaceKey = ref(CLOUD_ENTRY_KEY);

// ------------------------------------- 工作区条目排序（当前设备，云端偏好，§6.3）

/** 行顺序仍是账号级偏好；过滤只决定展示哪台设备的行，不重写其它设备的顺序。 */
const workspaceOrder = ref<string[]>([]);
const orderedWorkspaceRows = computed(() =>
  applyWorkspaceOrder(workspaceRows.value, workspaceOrder.value)
);
const visibleWorkspaceEntries = computed<InterlinkWorkspaceRow[]>(() =>
  interlinkRemoteSelected.value
    ? orderedWorkspaceRows.value.filter(
        (row) => interlinkDeviceTarget(row.deviceId) === interlinkTarget.value
      )
    : []
);
const dragKey = ref('');
const dropTargetKey = ref('');
let orderSaveTimer: number | null = null;

onMounted(() => {
  // 排序是偏好：加载失败就按自然顺序展示，不阻塞侧栏。
  void fetchInterlinkWorkspaceOrder()
    .then((keys) => {
      workspaceOrder.value = keys;
    })
    .catch(() => undefined);
  // 菜单是 Teleport 出去的浮层；捕获阶段判断点击是否落在按钮/菜单之外。
  document.addEventListener('pointerdown', handleOutsideDeviceMenu, true);
  document.addEventListener('click', handleOutsideDeviceMenu, true);
  document.addEventListener('keydown', handleDeviceMenuKeydown, true);
  window.addEventListener('resize', closeDeviceMenu);
  window.addEventListener('blur', closeDeviceMenu);
  window.addEventListener('scroll', closeDeviceMenu, true);
});

const handleRowDragStart = (entry: { key: string }, event: DragEvent): void => {
  dragKey.value = entry.key;
  dropTargetKey.value = '';
  if (event.dataTransfer) {
    event.dataTransfer.effectAllowed = 'move';
    // Firefox 需要 setData 才会真正进入拖拽。
    try {
      event.dataTransfer.setData('text/plain', entry.key);
    } catch {
      // 老内核不支持时不影响本地状态驱动的拖拽。
    }
  }
};

const handleRowDragOver = (entry: { key: string }): void => {
  if (dragKey.value && entry.key !== dragKey.value) dropTargetKey.value = entry.key;
};

const handleRowDragLeave = (entry: { key: string }): void => {
  if (dropTargetKey.value === entry.key) dropTargetKey.value = '';
};

const handleRowDragEnd = (): void => {
  dragKey.value = '';
  dropTargetKey.value = '';
};

const handleRowDrop = (entry: { key: string }): void => {
  const dragged = dragKey.value;
  handleRowDragEnd();
  if (!dragged || dragged === entry.key) return;
  // Move inside the account-wide key list so other devices keep their order.
  const next = moveWorkspaceRow(
    orderedWorkspaceRows.value.map((item) => item.key),
    dragged,
    entry.key
  );
  if (!next) return;
  const prefix = `${interlinkTarget.value}@`;
  workspaceOrder.value = [...next, ...workspaceOrder.value.filter((key) => !key.startsWith(prefix))];
  scheduleOrderSave();
};

/** 合并保存：连拖多次只落一次库；失败不打断使用（本会话顺序已生效）。 */
const scheduleOrderSave = (): void => {
  if (orderSaveTimer) window.clearTimeout(orderSaveTimer);
  orderSaveTimer = window.setTimeout(() => {
    orderSaveTimer = null;
    void saveInterlinkWorkspaceOrder(workspaceOrder.value).catch(() => undefined);
  }, 600);
};

const isRowSelected = (row: InterlinkWorkspaceRow): boolean => {
  if (!interlinkRemoteSelected.value) return false;
  if (interlinkTarget.value !== interlinkDeviceTarget(row.deviceId)) return false;
  const ws = interlinkWorkspaceId.value;
  if (!ws) {
    // 缺省 ws＝该设备的默认目录。优先匹配真实的空 id 行；兼容旧投影
    // 没有默认项时才回退到首行，避免多个本地工作区时高亮错位。
    const rows = workspaceRows.value.filter(
      (item) => interlinkDeviceTarget(item.deviceId) === interlinkTarget.value
    );
    const defaultRow = rows.find((item) => !item.workspaceId) || rows[0];
    return defaultRow?.key === row.key;
  }
  return ws === row.workspaceId;
};

/** The selected local workspace owns its own thread directory, mirroring the
 * cloud workspace/tree shape.  The directory comes from the bounded shadow;
 * full conversation data remains on-demand in the existing control dialog. */
const remoteInterlinkNode = computed(() => {
  const deviceId = interlinkDeviceId.value;
  return deviceId ? interlink.nodes.value.find((item) => item.node_id === deviceId) || null : null;
});
const blockedMessage = (kind: string) => {
  const node = remoteInterlinkNode.value;
  const reason = resolveDisabledReason(node, kind);
  if (!reason || !interlinkRemoteSelected.value) return '';
  if (node?.node_type === 'cli') {
    if (reason === 'offline') return t('interlink.reason.cliOffline');
    if (reason === 'capability' && node.meta?.sharing === 'minimal') return t('interlink.reason.cliSummary');
  }
  return t(reason === 'capability' && node?.meta?.sharing === 'minimal'
    ? 'interlink.reason.summaryOnly' : DISABLED_REASON_KEY[reason]);
};
const readBlocked = computed(() => blockedMessage('threads.get'));
const createBlocked = computed(() => readBlocked.value || blockedMessage('thread.create'));
watch(readBlocked, reason => emit('local-thread-access', reason), { immediate: true });
const shadowApi = useInterlinkShadow();
const remoteShadow = shadowApi.shadow;
const remoteThreadsLoading = ref(false);
const remoteThreadsError = ref('');
const remoteThreadToOpen = ref('');
const newRemoteThreadKey = ref('');
const creatingNeedsApproval = ref(false);
let creation: AbortController | null = null;
const cancelThreadCreation = () => {
  creation?.abort();
  creation = null;
  newRemoteThreadKey.value = '';
  creatingNeedsApproval.value = false;
};
let remoteShadowSerial = 0;
let remoteThreadsAbort: AbortController | null = null;

const selectedLocalRow = computed(() => {
  if (!interlinkRemoteSelected.value) return null;
  const target = interlinkTarget.value;
  const workspace = interlinkWorkspaceId.value;
  if (!workspace) {
    const rows = workspaceRows.value.filter((row) => interlinkDeviceTarget(row.deviceId) === target);
    return rows.find((row) => !row.workspaceId) || rows[0] || null;
  }
  return workspaceRows.value.find((row) =>
    interlinkDeviceTarget(row.deviceId) === target && row.workspaceId === workspace
  ) || null;
});

watch(
  () => interlinkRemoteSelected.value ? selectedLocalRow.value?.key || '' : CLOUD_ENTRY_KEY,
  key => { expandedWorkspaceKey.value = key; },
  { immediate: true }
);

const selectedRemoteWorkspaceId = computed(() => selectedLocalRow.value?.workspaceId || '');
const remoteLiveThreads = ref<InterlinkShadowThread[] | null>(null);
const remoteThreadsTotal = ref(0);
const remoteThreadsHasMore = computed(() =>
  remoteLiveThreads.value !== null &&
  remoteLiveThreads.value.length < Math.min(200, remoteThreadsTotal.value) &&
  !resolveDisabledReason(remoteInterlinkNode.value, 'threads.list')
);
const remoteThreadsTruncated = computed(() =>
  remoteThreadsTotal.value > 200 && (remoteLiveThreads.value?.length || 0) >= 200
);
const selectedRemoteThreads = computed(() => {
  const workspaceId = selectedRemoteWorkspaceId.value;
  const source = remoteLiveThreads.value || remoteShadow.value?.threads || [];
  return source
    .filter((thread) => String(thread.workspace_id || '') === workspaceId)
    .slice(0, 200);
});

const isSelectedLocalEntry = (entry: InterlinkWorkspaceRow): boolean =>
  selectedLocalRow.value?.key === entry.key;

const normalizeRemoteThread = (value: unknown): InterlinkShadowThread | null => {
  const row = value && typeof value === 'object' ? value as Record<string, unknown> : null;
  const id = String(row?.local_thread_id || '').trim();
  if (!id) return null;
  return {
    local_thread_id: id,
    title: String(row?.title || ''),
    status: String(row?.status || ''),
    agent: String(row?.agent || ''),
    workspace_id: String(row?.workspace_id || ''),
    updated_at: String(row?.updated_at || ''),
    message_count: Number(row?.message_count) || 0,
    duration_ms: Number(row?.duration_ms) || 0
  };
};

const loadSelectedRemoteShadow = async (append = false): Promise<void> => {
  if (append && (remoteThreadsLoading.value || !remoteThreadsHasMore.value)) return;
  const serial = ++remoteShadowSerial;
  remoteThreadsAbort?.abort();
  remoteThreadsAbort = null;
  if (!append) {
    remoteLiveThreads.value = null;
    remoteThreadsTotal.value = 0;
  }
  remoteThreadsError.value = '';
  remoteThreadsLoading.value = false;
  const deviceId = interlinkDeviceId.value;
  if (!interlinkRemoteSelected.value || !deviceId) {
    shadowApi.reset();
    return;
  }
  const target = interlinkTarget.value;
  const workspaceId = interlinkWorkspaceId.value || selectedRemoteWorkspaceId.value;
  const controller = new AbortController();
  remoteThreadsAbort = controller;
  if (readBlocked.value) {
    shadowApi.reset();
    remoteThreadsAbort = null;
    return;
  }
  remoteThreadsLoading.value = true;
  if (!append) {
    await shadowApi.load(deviceId);
    if (serial !== remoteShadowSerial) return;
    remoteThreadsError.value = shadowApi.error.value;
  }

  // A full shadow gives an offline directory. When the device is reachable,
  // refresh the selected workspace through the L0 directory command as well:
  // default policy may expose query.basic while intentionally keeping the
  // shadow minimal, and the live list avoids waiting for the next projection.
  const node = remoteInterlinkNode.value;
  if (serial === remoteShadowSerial && !resolveDisabledReason(node, 'threads.list')) {
    const outcome = await runInterlinkCommand({
      to: target,
      kind: 'threads.list',
      signal: controller.signal,
      args: {
        limit: 100,
        offset: append ? remoteLiveThreads.value?.length || 0 : 0,
        workspace_id: workspaceId
      }
    });
    if (serial === remoteShadowSerial) {
      if (outcome.status === 'succeeded') {
        remoteThreadsError.value = '';
        const page = (Array.isArray(outcome.result?.threads) ? outcome.result.threads : [])
          .map(normalizeRemoteThread)
          .filter((thread): thread is InterlinkShadowThread => thread !== null);
        const merged = [...(append ? remoteLiveThreads.value || [] : []), ...page];
        remoteLiveThreads.value = [...new Map(merged.map(thread => [thread.local_thread_id, thread])).values()].slice(0, 200);
        remoteThreadsTotal.value = page.length
          ? Number(outcome.result?.total) || remoteLiveThreads.value.length
          : remoteLiveThreads.value.length;
      } else if (!selectedRemoteThreads.value.length) {
        remoteThreadsError.value = interlinkCommandError(outcome);
      }
    }
  }
  if (serial === remoteShadowSerial) {
    remoteThreadsLoading.value = false;
    remoteThreadsAbort = null;
  }
};

const refreshRemoteThreads = async () => {
  const serial = remoteShadowSerial;
  await interlink.load('manual');
  if (serial === remoteShadowSerial) await loadSelectedRemoteShadow();
};
const openRemoteThread = async (threadId: string): Promise<void> => {
  if (!interlinkRemoteSelected.value || !interlinkTarget.value) return;
  remoteThreadToOpen.value = threadId;
  emit('open-local-thread', {
    target: interlinkTarget.value,
    workspaceId: selectedRemoteWorkspaceId.value,
    threadId
  });
};

/** Create a remote thread from the same workspace row affordance used by the
 * cloud/local trees.  Creation is independent from the first message so the
 * new thread is immediately visible and remains retryable after reconnect. */
const createRemoteThread = async (entry: InterlinkWorkspaceRow): Promise<void> => {
  if (newRemoteThreadKey.value) return;
  const blocked = resolveDisabledReason(entry.node, 'thread.create');
  if (blocked) {
    remoteThreadsError.value = t(DISABLED_REASON_KEY[blocked]);
    return;
  }
  const target = interlinkDeviceTarget(entry.deviceId);
  const workspaceId = entry.workspaceId;
  const controller = new AbortController();
  creation = controller;
  newRemoteThreadKey.value = entry.key;
  try {
    // The row button stops the click from toggling the tree, so explicitly
    // make this workspace the current target before opening its thread view.
    // Waiting for the route write prevents the directory watcher from
    // accepting a command result for the previous workspace.
    await writeInterlinkTarget(target, workspaceId);
    await nextTick();
    if (controller.signal.aborted || selectedLocalRow.value?.key !== entry.key) return;
    expandedWorkspaceKey.value = entry.key;
    const outcome = await runInterlinkCommand({
      to: target,
      kind: 'thread.create',
      args: { ...(workspaceId ? { workspace_id: workspaceId } : {}) },
      signal: controller.signal,
      onState: ({ record }) => {
        if (creation === controller) creatingNeedsApproval.value = record?.approval_state === 'pending';
      }
    });
    if (controller.signal.aborted || selectedLocalRow.value?.key !== entry.key) return;
    if (outcome.status !== 'succeeded') {
      throw new Error(interlinkCommandError(outcome));
    }
    const record = outcome.result && typeof outcome.result === 'object'
      ? outcome.result as Record<string, unknown>
      : {};
    const thread = normalizeRemoteThread({
      local_thread_id: record.local_thread_id,
      title: record.title || t('chat.newSession'),
      status: record.status || 'active',
      workspace_id: record.workspace_id || workspaceId
    });
    if (thread) {
      // A directory read started before creation can no longer replace this list.
      remoteShadowSerial++;
      remoteThreadsAbort?.abort();
      remoteThreadsAbort = null;
      remoteThreadsLoading.value = false;
      const current = remoteLiveThreads.value || remoteShadow.value?.threads || [];
      remoteLiveThreads.value = [thread, ...current.filter((item) => item.local_thread_id !== thread.local_thread_id)].slice(0, 200);
      remoteThreadsTotal.value = Math.max(remoteThreadsTotal.value, remoteLiveThreads.value.length);
      remoteThreadsError.value = '';
      await openRemoteThread(thread.local_thread_id);
    } else {
      await loadSelectedRemoteShadow();
    }
  } catch (error) {
    if (creation === controller) remoteThreadsError.value = String(error instanceof Error ? error.message : error || '');
  } finally {
    if (creation === controller) cancelThreadCreation();
  }
};

watch([interlinkTarget, interlinkWorkspaceId], () => {
  remoteThreadToOpen.value = '';
  if (creation && selectedLocalRow.value?.key !== newRemoteThreadKey.value) cancelThreadCreation();
});

watch(
  () => `${interlinkTarget.value}\n${interlinkWorkspaceId.value || selectedRemoteWorkspaceId.value}\n${readBlocked.value || resolveDisabledReason(remoteInterlinkNode.value, 'threads.list') || 'ready'}`,
  () => {
    void loadSelectedRemoteShadow();
  },
  { immediate: true }
);

// 目标自愈（§6.3）：URL 里残留的本地目标若对应不到任何工作区行（设备从未同步
// 投影、工作区已删除、设备被吊销等），一律回落云端——文件区绝不停留在一个
// 已不存在的本地目录上。等节点列表完成首次加载后再判，避免把有效深链误杀。
const targetHasRow = computed(() => {
  if (!interlinkRemoteSelected.value) return true;
  const target = interlinkTarget.value;
  const ws = interlinkWorkspaceId.value;
  return workspaceRows.value.some(
    (row) => interlinkDeviceTarget(row.deviceId) === target && (!ws || row.workspaceId === ws)
  );
});

watch(
  () => interlinkRemoteSelected.value && interlink.lastLoadedAt.value > 0 && !targetHasRow.value,
  (stale) => {
    if (stale) backToCloudWorkspace();
  },
  { immediate: true }
);

const selectWorkspaceRow = (row: InterlinkWorkspaceRow): void => {
  expandedWorkspaceKey.value = isRowSelected(row) && expandedWorkspaceKey.value === row.key ? '' : row.key;
  void writeInterlinkTarget(interlinkDeviceTarget(row.deviceId), row.workspaceId);
};

/** 线程是云端工作区的内容：打开线程（含新建）即把目录目标切回云端，
 * 文件区跟着回到云端工作目录——不会停在某个本地工作区的只读投影上。 */
const handleThreadOpen = async (id: string): Promise<void> => {
  await backToCloudWorkspace();
  expandedWorkspaceKey.value = CLOUD_ENTRY_KEY;
  emit('open-thread', id);
};

const handleNewTask = async (): Promise<void> => {
  await backToCloudWorkspace();
  expandedWorkspaceKey.value = CLOUD_ENTRY_KEY;
  emit('new-task');
};

// ------------------------------------------------------------------ resizer

const sidebarEl = ref<HTMLElement | null>(null);
const workspaceRegionEl = ref<HTMLElement | null>(null);
const splitterEl = ref<HTMLElement | null>(null);
const footerEl = ref<HTMLElement | null>(null);
const splitRatio = ref(DEFAULT_SPLIT);
const isResizing = ref(false);
/** 按下分隔条时，指针相对分隔条顶边的偏移：拖拽全程保持不变，
 *  否则分隔条顶边会直接吸到指针上，整条跳到指针下方。 */
let resizeGrabOffset = 0;

try {
  const stored = Number.parseFloat(String(localStorage.getItem(WORKSPACE_SPLIT_STORAGE_KEY) || ''));
  if (Number.isFinite(stored) && stored >= MIN_SPLIT && stored <= MAX_SPLIT) {
    splitRatio.value = stored;
  }
} catch {
  // Keep the default ratio when storage is unavailable.
}

const workspaceRegionStyle = computed(() => ({ flex: `${splitRatio.value} 1 0%` }));
const filesRegionStyle = computed(() => ({ flex: `${1 - splitRatio.value} 1 0%` }));

const persistSplit = () => {
  try {
    localStorage.setItem(WORKSPACE_SPLIT_STORAGE_KEY, splitRatio.value.toFixed(3));
  } catch {
    // Preference only.
  }
};

/** 可伸缩轨道高度＝侧栏高度减去固定的分隔条与页脚：分栏比例只作用于这段轨道，
 *  取整个侧栏高度会把固定的页脚也算进比例，按下瞬间分栏会整体跳一下。 */
const resizableTrackHeight = (): number => {
  const rect = sidebarEl.value?.getBoundingClientRect();
  if (!rect || rect.height <= 0) return 0;
  const splitterHeight = splitterEl.value?.offsetHeight ?? 0;
  const footerHeight = footerEl.value?.offsetHeight ?? 0;
  return Math.max(1, rect.height - splitterHeight - footerHeight);
};

const handleResizeMove = (event: PointerEvent) => {
  if (!isResizing.value) return;
  const rect = sidebarEl.value?.getBoundingClientRect();
  if (!rect || rect.height <= 0) return;
  const track = resizableTrackHeight();
  if (track <= 0) return;
  // 轨道内高度＝指针位置减去按下时记录的抓取偏移：分隔条跟着指针平移，
  // 而不是让顶边吸到指针上（那样整条会瞬间移到指针下方）。
  const pointerTrackY = event.clientY - rect.top - resizeGrabOffset;
  const next = Math.min(MAX_SPLIT, Math.max(MIN_SPLIT, pointerTrackY / track));
  splitRatio.value = next;
};

const stopResize = () => {
  if (!isResizing.value) return;
  isResizing.value = false;
  window.removeEventListener('pointermove', handleResizeMove);
  persistSplit();
};

const startResize = (event: PointerEvent) => {
  isResizing.value = true;
  // 记录抓取点：指针相对分隔条顶边（即可伸缩轨道底边）的偏移，拖拽全程保持，
  // 分隔条跟着指针平移而不产生跳变。
  const splitterRect = splitterEl.value?.getBoundingClientRect();
  resizeGrabOffset = splitterRect ? event.clientY - splitterRect.top : 0;
  (event.currentTarget as HTMLElement | null)?.focus?.();
  window.addEventListener('pointermove', handleResizeMove);
  window.addEventListener('pointerup', stopResize, { once: true });
};

const resetResize = () => {
  splitRatio.value = DEFAULT_SPLIT;
  persistSplit();
};

const nudgeResize = (delta: number) => {
  const track = resizableTrackHeight();
  if (track <= 0) return;
  splitRatio.value = Math.min(MAX_SPLIT, Math.max(MIN_SPLIT, splitRatio.value + delta / track));
  persistSplit();
};

onBeforeUnmount(() => {
  cancelThreadCreation();
  remoteShadowSerial += 1;
  remoteThreadsAbort?.abort();
  remoteThreadsAbort = null;
  window.removeEventListener('pointermove', handleResizeMove);
  window.removeEventListener('pointerup', stopResize);
  document.removeEventListener('pointerdown', handleOutsideDeviceMenu, true);
  document.removeEventListener('click', handleOutsideDeviceMenu, true);
  document.removeEventListener('keydown', handleDeviceMenuKeydown, true);
  window.removeEventListener('resize', closeDeviceMenu);
  window.removeEventListener('blur', closeDeviceMenu);
  window.removeEventListener('scroll', closeDeviceMenu, true);
  if (orderSaveTimer) window.clearTimeout(orderSaveTimer);
  orderSaveTimer = null;
});
</script>
