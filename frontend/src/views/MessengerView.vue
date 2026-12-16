<template>
  <div
    ref="messengerRootRef"
    class="messenger-view"
    data-testid="messenger-view"
    :class="{
      'messenger-view--embedded-chat': isEmbeddedChatRoute,
      'messenger-view--drawer-open': sidebarDrawerOpen,
      'messenger-view--phone': isPhoneLayout,
      'messenger-view--action-blocked': isMessengerInteractionBlocked
    }"
    :style="sidebarWidthStyle"
  >
    <div class="messenger-shell" :inert="showChatSettingsView">
      <MessengerSidebar
        v-show="!isEmbeddedChatRoute && !sidebarCollapsed"
        :controller="controller"
        :announcement-unread="announcementUnread"
        @new-task="handleNewTask"
        @select-workspace="selectWorkspace"
        @open-thread="openThread"
        @open-local-thread="openLocalThread"
        @local-thread-access="localThreadAccessError = $event"
        @thread-trajectory="openSessionTrajectory"
        @rename-thread="renameTimelineSession"
        @archive-thread="archiveTimelineSession"
        @archive-threads="archiveTimelineSessions"
        @open-settings="openSettingsPage"
        @open-announcement="openSystemAnnouncement"
      />
      <!-- 桌面端侧栏拖宽线：悬停/拖拽显色，双击复位；窄视口抽屉模式不显示。 -->
      <div
        v-if="!isEmbeddedChatRoute && !isSidebarDrawer && !sidebarCollapsed"
        class="messenger-sidebar-resizer"
        :class="{ 'is-dragging': sidebarResizing }"
        role="separator"
        aria-orientation="vertical"
        :aria-label="t('messenger.sidebar.resizeWidth')"
        @pointerdown.prevent="startSidebarResize"
        @dblclick.prevent="resetSidebarWidth"
      >
        <button
          class="messenger-sidebar-collapse-btn"
          type="button"
          :title="t('messenger.sidebar.toggle')"
          :aria-label="t('messenger.sidebar.toggle')"
          @pointerdown.stop
          @click="collapseSidebar"
        >
          <i class="fa-solid fa-chevron-left" aria-hidden="true"></i>
        </button>
      </div>
      <div
        v-if="sidebarDrawerOpen"
        class="messenger-sidebar-backdrop"
        aria-hidden="true"
        @click="sidebarDrawerOpen = false"
      ></div>

      <section
        class="messenger-main"
        :class="{ 'is-split-drop-target': singleDropActive }"
        @dragover="handleSingleSplitDragOver"
        @dragleave="singleDropActive = false"
        @drop="handleSingleSplitDrop"
      >
        <!-- 手机浏览器：顶部条复用安卓版「左抽屉 / 中间标题 + 模型 / 右新建」的结构，
             替代桌面浮层入口，避免汉堡按钮压住消息和右上角回到顶部。 -->
        <header v-if="isPhoneLayout && !isEmbeddedChatRoute" class="messenger-mobile-head">
          <button
            class="messenger-mobile-head-btn"
            type="button"
            :title="t('messenger.sidebar.toggle')"
            :aria-label="t('messenger.sidebar.toggle')"
            @click="expandSidebar"
          >
            <i class="fa-solid fa-bars" aria-hidden="true"></i>
          </button>
          <!-- 大脑 + 模型作为一组居中：大脑紧贴模型左侧，左右两端仍是抽屉与新建。 -->
          <div class="messenger-mobile-head-center">
            <!-- 大脑是独立的上下文入口：点击直接打开上下文窗口卡片，不与模型胶囊共用热区。 -->
            <button
              class="messenger-mobile-head-context"
              type="button"
              :title="phoneContextEntryTitle"
              :aria-label="phoneContextEntryTitle"
              @click="contextCardOpen = true"
            >
              <ContextUsageIcon
                class="messenger-mobile-head-context-icon"
                :ratio="phoneContextUsage.ratio"
                :compacted="phoneContextUsage.compacted"
              />
            </button>
            <!-- 顶部标题区只保留模型（对齐安卓版）：点击呼出模型面板，线程标题不再占位。 -->
            <button
              class="messenger-mobile-head-model"
              type="button"
              :disabled="phoneModelChipDisabled"
              :title="phoneModelChipTitle"
              :aria-label="phoneModelChipTitle"
              :aria-expanded="phoneModelSheetOpen"
              @click="phoneModelSheetOpen = true"
            >
              <span class="messenger-mobile-head-model-label">{{ phoneHeaderModelLabel }}</span>
              <i class="fa-solid fa-chevron-down messenger-mobile-head-model-caret" aria-hidden="true"></i>
            </button>
          </div>
          <button
            class="messenger-mobile-head-btn"
            type="button"
            :disabled="phoneNewTaskDisabled"
            :title="t('chat.newSession')"
            :aria-label="t('chat.newSession')"
            @click="handleNewTask"
          >
            <i class="fa-solid fa-pen-to-square" aria-hidden="true"></i>
          </button>
        </header>
        <!-- 壳体不再有顶部条：窄视口抽屉入口 / 折叠后的展开入口与「回到顶部」都挂在主区浮层上。 -->
        <button
          v-if="!isPhoneLayout && ((isSidebarDrawer && !sidebarDrawerOpen) || sidebarCollapsed)"
          class="messenger-sidebar-open"
          type="button"
          :title="t('messenger.sidebar.toggle')"
          :aria-label="t('messenger.sidebar.toggle')"
          @click="expandSidebar"
        >
          <i class="fa-solid fa-bars" aria-hidden="true"></i>
        </button>
        <button
          v-if="showScrollTopButton"
          class="messenger-scroll-top-btn"
          type="button"
          :title="t('chat.toTop')"
          :aria-label="t('chat.toTop')"
          @click="jumpToMessageTop"
        >
          <i class="fa-solid fa-angles-up" aria-hidden="true"></i>
        </button>
        <MessengerChatSplitView
          v-if="splitCount !== 1 && !isPhoneLayout && !remoteSelected"
          v-model:count="splitCount"
          :controller="controller"
          :active-session-id="String(chatStore.activeSessionId || '')"
          :secondary-session-id="splitSecondaryId"
        />
        <template v-else>

        <!-- 刻度与滚动视口同排：`.messenger-chat-lane` 给刻度留出独立通道，
             刻度不再悬浮在滚动容器右缘的滚动条上。 -->
        <div class="messenger-chat-lane">
          <div
            ref="messageListRef"
            class="messenger-chat-body"
            data-testid="messenger-message-list"
            :class="{
              'is-messages': hasActiveThread || localThreadActive,
              'is-agent': chatComposerConversationKind === 'agent' || localThreadActive
            }"
            @scroll.passive="handleMessageListScroll"
            @click="handleMessageContentClick"
          >
            <div v-if="showPhoneEmptyState" class="messenger-phone-empty">
              <span class="messenger-phone-empty-icon" aria-hidden="true">
                <i class="fa-solid fa-comment-dots"></i>
              </span>
              <h2 class="messenger-phone-empty-title">{{ t('messenger.mobile.emptyTitle') }}</h2>
              <p class="messenger-phone-empty-subtitle">{{ t('messenger.mobile.emptySubtitle') }}</p>
              <button
                class="messenger-phone-empty-action"
                type="button"
                :disabled="phoneNewTaskDisabled"
                @click="handleNewTask"
              >
                {{ t('chat.newSession') }}
              </button>
            </div>
            <RemoteThreadsPanel
              v-if="localThreadActive"
              ref="remoteThreadPanelRef"
              :controller="controller"
              :target="localThreadTarget"
              :workspace-id="localThreadWorkspaceId"
              :open-thread-id="localThreadId"
              :access-error="localThreadAccessError"
            />
            <div v-else-if="remoteSelected" class="messenger-chat-empty-state">
              <span class="messenger-chat-empty-title">{{ t('interlink.workspace.chooseThread') }}</span>
            </div>
            <MessengerMessagePanel v-else-if="hasActiveThread" :controller="controller" />
          </div>

          <MessengerTurnRuler v-if="hasActiveThread && !remoteSelected" :controller="controller" />
        </div>

        <footer
          v-if="remoteSelected ? localThreadActive : showChatComposerFooter"
          ref="chatFooterRef"
          class="messenger-chat-footer"
          :class="{ 'is-threaded': hasActiveThread || localThreadActive }"
        >
          <button
            v-if="showScrollBottomButton"
            class="messenger-scroll-bottom-btn"
            type="button"
            :title="t('chat.toBottom')"
            :aria-label="t('chat.toBottom')"
            @click="jumpToMessageBottom"
          >
            <i class="fa-solid fa-angles-down" aria-hidden="true"></i>
          </button>
          <div v-if="localThreadActive" class="messenger-agent-composer messenger-composer-scope chat-shell">
            <ChatComposer
              :key="`${localThreadTarget}:${localThreadId}`"
              :loading="localThreadSending"
              :remote-blocked="remoteThreadPanelRef?.blocked ?? true"
              :preset-questions="remoteThreadPanelRef?.presetQuestions ?? []"
              :preset-hint="remotePresetHint"
              :send-key="messengerSendKey"
              :context-messages="localThreadMessages"
              approval-mode="full_auto"
              :approval-mode-editable="false"
              :voice-supported="false"
              :send-remote="sendLocalThreadMessage"
              @stop="stopLocalThreadMessage"
            />
          </div>
          <div v-else-if="chatComposerConversationKind === 'agent'" class="messenger-agent-composer messenger-composer-scope chat-shell">
            <ComposerStatusDock
              :session-id="String(chatStore.activeSessionId || '')"
              :loading="agentSessionLoading"
              :plan="activeAgentPlan"
            />
            <MessageGoalBar :session-id="String(chatStore.activeSessionId || '')" />
            <InquiryPanel
              v-if="activeAgentInquiryPanel"
              :panel="activeAgentInquiryPanel.panel"
              @update:selected="handleAgentInquirySelection"
              @submit="submitAgentInquirySelection"
            />
            <ToolApprovalComposer
              v-if="activeSessionApproval"
              :approval="activeSessionApproval"
              :busy="approvalResponding"
              @decide="handleSessionApprovalDecision"
            />
            <ChatComposer
              v-else
              ref="agentComposerViewRef"
              :class="{ 'messenger-agent-composer-lock': activeSessionGoalLocked }"
              :loading="agentSessionLoading"
              :send-key="messengerSendKey"
              :draft-key="agentComposerDraftKey"
              :inquiry-active="Boolean(activeAgentInquiryPanel)"
              :inquiry-selection="agentInquirySelection"
              :preset-questions="activeAgentPresetQuestions"
              :voice-supported="agentVoiceSupported"
              :voice-recording="agentVoiceRecording"
              :voice-duration-ms="agentVoiceDurationMs"
              :voice-transcribing="agentVoiceTranscribing"
              :approval-mode="composerApprovalMode"
              :approval-mode-editable="showAgentComposerApprovalSelector"
              :approval-mode-syncing="composerApprovalModeSyncing"
              :model-name="agentHeaderModelDisplayName"
              :apply-model="applyComposerModelSelection"
              :phone-layout="isPhoneLayout && !isEmbeddedChatRoute"
              :reasoning-effort="String(activeSessionRecord?.reasoning_effort || activeSessionRecord?.reasoningEffort || 'default')"
              :context-messages="agentRenderableContextMessages"
              :workspace-agent-id="activeAgentIdForApi"
              :workspace-container-id="currentContainerId"
              @send="sendAgentMessage"
              @stop="stopAgentMessage"
              @new-thread="startNewSession"
              @open-thread="openThread"
              @toggle-voice-record="toggleAgentVoiceRecord"
              @update:approval-mode="updateComposerApprovalMode"
            />
          </div>
        </footer>
        </template>
      </section>
    </div>

    <MessengerSettingsOverlay
      v-if="showChatSettingsView && !isEmbeddedChatRoute"
      :controller="controller"
      @close="closeSettingsPage"
      @open-agent-chat="enterSelectedAgentConversation"
    />

    <div
      v-if="isMessengerInteractionBlocked"
      class="messenger-action-blocker"
      role="status"
      aria-live="polite"
      aria-busy="true"
    >
      <div class="messenger-action-blocker-card">
        <span class="messenger-action-blocker-spinner" aria-hidden="true"></span>
        <div class="messenger-action-blocker-title">{{ messengerInteractionBlockingLabel }}</div>
        <div class="messenger-action-blocker-subtitle">{{ t('common.loading') }}</div>
      </div>
    </div>

    <MessengerDialogsHost
      v-model:agent-prompt-preview-visible="agentPromptPreviewVisible"
      :agent-prompt-preview-loading="agentPromptPreviewLoading"
      :active-agent-prompt-preview-html="activeAgentPromptPreviewHtml"
      :agent-prompt-preview-memory-mode="agentPromptPreviewMemoryMode"
      :agent-prompt-preview-tooling-mode="agentPromptPreviewToolingMode"
      :agent-prompt-preview-tooling-content="agentPromptPreviewToolingContent"
      :agent-prompt-preview-tooling-items="agentPromptPreviewToolingItems"
      :resource-preview-visible="resourcePreviewVisible"
      :resource-preview-loading="resourcePreviewLoading"
      :resource-preview-url="resourcePreviewUrl"
      :resource-preview-title="resourcePreviewTitle"
      :resource-preview-meta="resourcePreviewMeta"
      :resource-preview-hint="resourcePreviewHint"
      :resource-preview-content="resourcePreviewContent"
      :resource-preview-workspace-path="resourcePreviewWorkspacePath"
      :resource-preview-kind="resourcePreviewKind"
      :resource-preview-too-large="resourcePreviewTooLarge"
      :resource-preview-editable="resourcePreviewEditable"
      :resource-preview-saving="resourcePreviewSaving"
      :handle-resource-preview-download="handleResourcePreviewDownload"
      :handle-resource-preview-save="handleResourcePreviewSave"
      :close-resource-preview="closeResourcePreview"
      v-model:only-office-visible="onlyOfficeVisible"
      :only-office-path="onlyOfficePath"
      :only-office-user-id="onlyOfficeUserId"
      :only-office-sidebar-visible="false"
      :only-office-agent-id="onlyOfficeAgentId"
      :only-office-container-id="onlyOfficeContainerId"
      v-model:drawio-visible="drawioVisible"
      :drawio-path="drawioPath"
      :drawio-user-id="drawioUserId"
      :drawio-sidebar-visible="false"
      :drawio-agent-id="drawioAgentId"
      :drawio-container-id="drawioContainerId"
      :handle-workspace-editor-saved="handleWorkspaceEditorSaved"
      :handle-workspace-editor-fallback="handleWorkspaceEditorFallback"
    />

    <HoneycombWaitingOverlay
      :visible="Boolean(messengerPageWaitingState)"
      :title="messengerPageWaitingState?.title || t('messenger.waiting.title')"
      :target-name="messengerPageWaitingState?.targetName || ''"
      :phase-label="messengerPageWaitingState?.phaseLabel || ''"
      :summary-label="messengerPageWaitingState?.summaryLabel || ''"
      :progress="messengerPageWaitingState?.progress ?? 0"
    />
    <CompanionFloatingLayer
      v-if="showCompanionLayer"
      :acknowledged-done-agent-id="companionAcknowledgedDoneAgentId"
      :acknowledged-done-at="companionAcknowledgedDoneAt"
      :resolve-agent-runtime-state="resolveAgentRuntimeState"
      :open-agent-by-id="openAgentById"
    />
    <PhoneModelSheet
      v-if="isPhoneLayout && !isEmbeddedChatRoute && phoneModelSheetOpen"
      v-model:visible="phoneModelSheetOpen"
      :model-name="phoneHeaderModel"
      :apply-model="applyComposerModelSelection"
      :reasoning-effort="String(activeSessionRecord?.reasoning_effort || activeSessionRecord?.reasoningEffort || 'default')"
    />
    <ContextWindowCard
      v-if="isPhoneLayout && contextCardOpen"
      v-model:open="contextCardOpen"
      :session-id="String(chatStore.activeSessionId || '')"
      :observed="phoneContextUsage.ratio !== null"
      :compacted="phoneContextUsage.compacted"
    />
  </div>
</template>

<script setup lang="ts">
defineOptions({
  name: 'MessengerView'
});

import { useMessengerViewController } from '@/views/messenger/useMessengerViewController';
import { useInterlinkNodeTarget } from '@/views/messenger/interlink/interlinkNodeTarget';
import { onUpdated as trackShellUpdate } from 'vue';
import { chatPerf } from '@/utils/chatPerf';
import { computed as vueComputed, onMounted, ref as vueRef, watch as vueWatch } from 'vue';
import { defineRecoverableAsyncComponent } from '@/utils/asyncComponentRecovery';
import {
  ContextWindowCard,
  MessengerMessagePanel,
  MessengerSettingsOverlay,
  MessengerTurnRuler,
  PhoneModelSheet,
  RemoteThreadsPanel
} from '@/views/messenger/lazyPanels';
import { useSystemAnnouncementStore } from '@/stores/systemAnnouncement';
import { mzConfirm } from '@/utils/mzDialog';
import MessengerChatSplitView from '@/views/messenger/sections/MessengerChatSplitView.vue';
import { CHAT_THREAD_DRAG_TYPE, type ChatSplitCount } from '@/views/messenger/chatSplitLayout';
import MessengerSidebar from '@/views/messenger/sections/MessengerSidebar.vue';
import MessageGoalBar from '@/components/chat/MessageGoalBar.vue';
import ComposerStatusDock from '@/components/chat/ComposerStatusDock.vue';
import ContextUsageIcon from '@/components/chat/ContextUsageIcon.vue';
import { useSessionContextUsage } from '@/views/messenger/sessionContextUsage';
import { readChatLiveContextUsage } from '@/realtime/chat/chatLiveContextUsage';
import type { RemoteThreadItem } from '@/views/messenger/interlink/remoteThreadModel';

const controller = useMessengerViewController();
trackShellUpdate(() => chatPerf.count('chat_shell_render'));
const CompanionFloatingLayer = defineRecoverableAsyncComponent(
  () => import('@/components/companions/CompanionFloatingLayer.vue')
);
const companionLayerReady = vueRef(false);
// The trajectory route is kept alive while navigating from chat. Its
// Teleport-to-body layer must be disabled there, otherwise the cached chat
// instance and the layout host can both render the same desktop companion.
const showCompanionLayer = vueComputed(() => {
  const path = String(controller.route?.path || '');
  const isTrajectoryRoute = /\/(?:app|demo)\/trajectory(?:\/|$)/.test(path);
  return !isEmbeddedChatRoute.value && !isTrajectoryRoute && companionLayerReady.value;
});
const scheduleCompanionLayerLoad = () => {
  if (companionLayerReady.value || typeof window === 'undefined') return;
  const load = () => {
    companionLayerReady.value = true;
  };
  if (typeof window.requestIdleCallback === 'function') {
    window.requestIdleCallback(load, { timeout: 1800 });
    return;
  }
  window.setTimeout(load, 240);
};
scheduleCompanionLayerLoad();
const companionAcknowledgedDoneAgentId = vueRef('');
const companionAcknowledgedDoneAt = vueRef(0);

const t = controller.t;
const chatStore = controller.chatStore;

// ------------------------------------------------------------- shell state

const hasActiveThread = vueComputed(() => Boolean(String(chatStore.activeSessionId || '')));
const splitCount = vueRef<ChatSplitCount>(1);
const splitSecondaryId = vueRef('');
const singleDropActive = vueRef(false);
const hasThreadDrag = (event: DragEvent): boolean =>
  Array.from(event.dataTransfer?.types || []).includes(CHAT_THREAD_DRAG_TYPE);
const handleSingleSplitDragOver = (event: DragEvent) => {
  if (isPhoneLayout.value || splitCount.value !== 1 || !hasThreadDrag(event) || localThreadActive.value) return;
  event.preventDefault();
  singleDropActive.value = true;
  if (event.dataTransfer) event.dataTransfer.dropEffect = 'move';
};
const handleSingleSplitDrop = (event: DragEvent) => {
  singleDropActive.value = false;
  if (isPhoneLayout.value || splitCount.value !== 1) return;
  const id = String(event.dataTransfer?.getData(CHAT_THREAD_DRAG_TYPE) || '').trim();
  if (!id) return;
  event.preventDefault();
  splitSecondaryId.value = id;
  splitCount.value = 2;
};
const localThreadTarget = vueRef('');
const localThreadWorkspaceId = vueRef('');
const localThreadId = vueRef('');
const localThreadAccessError = vueRef('');
const { target: deviceTarget, workspaceId: deviceWorkspace, isRemote: remoteSelected, backToCloud: backToCloudWorkspace } = useInterlinkNodeTarget();
const localThreadActive = vueComputed(() =>
  remoteSelected.value && localThreadTarget.value === deviceTarget.value && Boolean(localThreadId.value)
);
vueWatch([deviceTarget, deviceWorkspace], () => {
  localThreadTarget.value = '';
  localThreadWorkspaceId.value = '';
  localThreadId.value = '';
});
const remoteThreadPanelRef = vueRef<{
  messages?: RemoteThreadItem[];
  busy?: boolean;
  blocked?: boolean;
  historyLoading?: boolean;
  presetQuestions?: string[] | null;
  sendMessage?: (content: string, attachments?: unknown[]) => Promise<boolean>;
  stopMessage?: () => Promise<void>;
} | null>(null);
const localThreadSending = vueComputed(() => Boolean(remoteThreadPanelRef.value?.busy));
const remotePresetHint = vueComputed(() => {
  const panel = remoteThreadPanelRef.value;
  if (!panel || panel.historyLoading) return t('common.loading');
  return panel.presetQuestions == null ? t('interlink.operation.presetsUnavailable') : '';
});
const localThreadMessages = vueComputed(() => remoteThreadPanelRef.value?.messages || []);
const sendLocalThreadMessage = async (content: string, attachments: unknown[]) =>
  await remoteThreadPanelRef.value?.sendMessage?.(content, attachments) ?? false;
const stopLocalThreadMessage = async () => {
  await remoteThreadPanelRef.value?.stopMessage?.();
};
const isSidebarDrawer = vueComputed(() => Number(controller.viewportWidth?.value || 0) <= 1023);
const sidebarDrawerOpen = vueRef(false);
const closeDrawerOnNarrow = () => {
  if (isSidebarDrawer.value) sidebarDrawerOpen.value = false;
};

// Phone browsers (<= 720px) follow the Android layout: one full-width chat pane,
// a compact top bar, and a near-full-width drawer. Tablets keep the desktop shell.
const PHONE_LAYOUT_MAX_WIDTH = 720;
const isPhoneLayout = vueComputed(() => {
  const width = Number(controller.viewportWidth?.value || 0);
  return width > 0 && width <= PHONE_LAYOUT_MAX_WIDTH;
});
const showPhoneEmptyState = vueComputed(
  () => isPhoneLayout.value && !hasActiveThread.value && !remoteSelected.value
);
const phoneHeaderModel = vueComputed(() => {
  if (localThreadActive.value) return '';
  const activeModel = String(controller.agentHeaderModelDisplayName?.value || '').trim();
  if (activeModel) return activeModel;
  // 空状态没有线程时读智能体配置，选完模型顶部能立刻回显。
  const agent = (controller.activeAgent?.value || null) as Record<string, unknown> | null;
  return String(agent?.configured_model_name || agent?.model_name || '').trim();
});
const phoneHeaderModelLabel = vueComputed(() => {
  if (localThreadActive.value) return 'wunder';
  return phoneHeaderModel.value || t('chat.composer.modelSheetTitle');
});
// 本地/互联线程有自己的模型，顶部胶囊只服务智能体会话。
const phoneModelChipDisabled = vueComputed(() => localThreadActive.value);
const phoneModelChipTitle = vueComputed(
  () => `${t('chat.composer.modelSelect')}: ${phoneHeaderModelLabel.value}`
);
const phoneModelSheetOpen = vueRef(false);
const contextCardOpen = vueRef(false);
// 顶部大脑与模型胶囊共用同一份 sessionContextUsage 投影（ratio/compacted 供大脑与卡片使用）。
const phoneContextUsage = useSessionContextUsage({
  scope: () => `${String(chatStore.activeSessionId || '')}:${phoneHeaderModel.value}`,
  messages: () =>
    Array.isArray(agentRenderableContextMessages.value) ? agentRenderableContextMessages.value : [],
  session: () => (activeSessionRecord.value || null) as Record<string, unknown> | null,
  loading: () => Boolean(agentSessionLoading.value),
  modelName: () => phoneHeaderModel.value,
  observedUsedTokens: () =>
    readChatLiveContextUsage(String(chatStore.activeSessionId || ''))?.used ?? null,
  observedTotalTokens: () =>
    readChatLiveContextUsage(String(chatStore.activeSessionId || ''))?.total ?? null
});
const phoneContextEntryTitle = vueComputed(
  () => `${t('chat.contextWindow.usage')} ${phoneContextUsage.value.percentText}`
);
const phoneNewTaskDisabled = vueComputed(
  () =>
    Boolean(controller.creatingAgentSession?.value) ||
    Boolean(controller.isMessengerInteractionBlocked?.value)
);

// 桌面端侧栏宽度拖拽与折叠：宽度通过覆盖 --mz-sidebar-width 生效，状态持久化在 localStorage。
const SIDEBAR_WIDTH_STORAGE_KEY = 'messenger:sidebar:width';
const SIDEBAR_COLLAPSED_STORAGE_KEY = 'messenger:sidebar:collapsed';
const SIDEBAR_WIDTH_MIN = 200;
const SIDEBAR_WIDTH_MAX = 360;
const SIDEBAR_WIDTH_DEFAULT = 240;

const readStoredSidebarWidth = () => {
  if (typeof window === 'undefined') return SIDEBAR_WIDTH_DEFAULT;
  const raw = Number(window.localStorage.getItem(SIDEBAR_WIDTH_STORAGE_KEY));
  if (!Number.isFinite(raw) || raw <= 0) return SIDEBAR_WIDTH_DEFAULT;
  return Math.min(SIDEBAR_WIDTH_MAX, Math.max(SIDEBAR_WIDTH_MIN, raw));
};

const readStoredSidebarCollapsed = () => {
  if (typeof window === 'undefined') return false;
  return window.localStorage.getItem(SIDEBAR_COLLAPSED_STORAGE_KEY) === '1';
};

const sidebarWidth = vueRef(readStoredSidebarWidth());
const sidebarCollapsed = vueRef(readStoredSidebarCollapsed());
const sidebarResizing = vueRef(false);

const sidebarWidthStyle = vueComputed(() => ({
  '--mz-sidebar-width': `${sidebarWidth.value}px`
}));

let sidebarResizePointerId = -1;
const stopSidebarResize = (event: PointerEvent) => {
  if (event.pointerId !== sidebarResizePointerId) return;
  sidebarResizePointerId = -1;
  sidebarResizing.value = false;
  window.removeEventListener('pointermove', onSidebarResizeMove);
  window.removeEventListener('pointerup', stopSidebarResize);
  window.removeEventListener('pointercancel', stopSidebarResize);
};

const onSidebarResizeMove = (event: PointerEvent) => {
  if (event.pointerId !== sidebarResizePointerId) return;
  const rootEl = messengerRootRef.value;
  if (!rootEl) return;
  const left = rootEl.getBoundingClientRect().left;
  sidebarWidth.value = Math.min(
    SIDEBAR_WIDTH_MAX,
    Math.max(SIDEBAR_WIDTH_MIN, Math.round(event.clientX - left))
  );
};

const startSidebarResize = (event: PointerEvent) => {
  if (isSidebarDrawer.value || sidebarCollapsed.value) return;
  sidebarResizePointerId = event.pointerId;
  sidebarResizing.value = true;
  window.addEventListener('pointermove', onSidebarResizeMove);
  window.addEventListener('pointerup', stopSidebarResize);
  window.addEventListener('pointercancel', stopSidebarResize);
  onSidebarResizeMove(event);
};

const persistSidebarWidth = () => {
  if (typeof window === 'undefined') return;
  window.localStorage.setItem(SIDEBAR_WIDTH_STORAGE_KEY, String(sidebarWidth.value));
};

const resetSidebarWidth = () => {
  sidebarWidth.value = SIDEBAR_WIDTH_DEFAULT;
  persistSidebarWidth();
};

const collapseSidebar = () => {
  sidebarCollapsed.value = true;
  if (typeof window !== 'undefined') {
    window.localStorage.setItem(SIDEBAR_COLLAPSED_STORAGE_KEY, '1');
  }
};

const expandSidebar = () => {
  sidebarCollapsed.value = false;
  if (typeof window !== 'undefined') {
    window.localStorage.setItem(SIDEBAR_COLLAPSED_STORAGE_KEY, '0');
  }
  // 窄视口下同一颗按钮承担「打开抽屉」：折叠态与抽屉态共用展开入口。
  if (isSidebarDrawer.value) {
    sidebarDrawerOpen.value = true;
  }
};

const openThread = (sessionId: string) => {
  closeDrawerOnNarrow();
  localThreadTarget.value = '';
  localThreadWorkspaceId.value = '';
  localThreadId.value = '';
  // 侧栏线程都是云端线程：打开线程＝工作目录跟随切回云端（§6.3 线程驱动切换）。
  backToCloudWorkspace();
  void controller.openSessionById?.(sessionId);
};

const openLocalThread = (payload: { target: string; workspaceId: string; threadId: string }) => {
  if (!remoteSelected.value || payload.target !== deviceTarget.value ||
      (deviceWorkspace.value && payload.workspaceId !== deviceWorkspace.value)) return;
  closeDrawerOnNarrow();
  localThreadTarget.value = String(payload.target || '');
  localThreadWorkspaceId.value = String(payload.workspaceId || '');
  localThreadId.value = String(payload.threadId || '');
};

const selectWorkspace = () => {
  closeDrawerOnNarrow();
  localThreadTarget.value = '';
  localThreadWorkspaceId.value = '';
  localThreadId.value = '';
  controller.openAgentDraftSession?.(controller.activeAgentId?.value || '');
};

const openSettingsPage = () => {
  closeDrawerOnNarrow();
  controller.openSettingsPage?.();
};

const closeSettingsPage = () => {
  controller.switchSection?.('messages');
};

// ------------------------------------------------------- system announcement

const systemAnnouncementStore = useSystemAnnouncementStore();
const announcementUnread = vueComputed(() => systemAnnouncementStore.unread);
let announcementDialogOpen = false;

const showSystemAnnouncement = async () => {
  if (announcementDialogOpen) return;
  const announcement = systemAnnouncementStore.record;
  const content = String(announcement?.content || '').trim();
  announcementDialogOpen = true;
  try {
    const acknowledged = await mzConfirm({
      title: String(announcement?.title || '').trim() || t('announcement.defaultTitle'),
      message: content || t('announcement.empty'),
      alertOnly: true,
      confirmText: t('announcement.dismiss')
    });
    if (acknowledged && content) {
      systemAnnouncementStore.dismiss();
    }
  } finally {
    announcementDialogOpen = false;
  }
};

const openSystemAnnouncement = async () => {
  closeDrawerOnNarrow();
  await systemAnnouncementStore.load(true);
  await showSystemAnnouncement();
};

onMounted(async () => {
  await systemAnnouncementStore.load();
  if (!systemAnnouncementStore.unread) return;
  const userId = String(controller.currentUserId?.value || '').trim();
  if (systemAnnouncementStore.promptedForUserId === userId) return;
  systemAnnouncementStore.promptedForUserId = userId;
  await showSystemAnnouncement();
});

// -------------------------------------------------------------- controller

const activeAgentIdForApi = controller.activeAgentIdForApi;
const activeAgentInquiryPanel = controller.activeAgentInquiryPanel;
const activeAgentPlan = controller.activeAgentPlan;
const activeAgentPresetQuestions = controller.activeAgentPresetQuestions;
const activeAgentPromptPreviewHtml = controller.activeAgentPromptPreviewHtml;
const activeSessionApproval = controller.activeSessionApproval;
const activeSessionGoalLocked = controller.activeSessionGoalLocked;
const activeSessionRecord = controller.activeSessionRecord;
const agentComposerDraftKey = controller.agentComposerDraftKey;
const agentComposerViewRef = controller.agentComposerViewRef;
const agentHeaderModelDisplayName = controller.agentHeaderModelDisplayName;
const agentInquirySelection = controller.agentInquirySelection;
const agentPromptPreviewLoading = controller.agentPromptPreviewLoading;
const agentPromptPreviewMemoryMode = controller.agentPromptPreviewMemoryMode;
const agentPromptPreviewToolingContent = controller.agentPromptPreviewToolingContent;
const agentPromptPreviewToolingItems = controller.agentPromptPreviewToolingItems;
const agentPromptPreviewToolingMode = controller.agentPromptPreviewToolingMode;
const agentPromptPreviewVisible = controller.agentPromptPreviewVisible;
const agentRenderableContextMessages = controller.agentRenderableContextMessages;
const agentRenderableMessages = controller.agentRenderableMessages;
const agentSessionLoading = controller.agentSessionLoading;
const approvalResponding = controller.approvalResponding;
const applyComposerModelSelection = controller.applyComposerModelSelection;
const archiveTimelineSession = controller.archiveTimelineSession;
const archiveTimelineSessions = controller.archiveTimelineSessions;
const chatFooterRef = controller.chatFooterRef;
const chatComposerConversationKind = controller.chatComposerConversationKind;
const closeResourcePreview = controller.closeResourcePreview;
const composerApprovalMode = controller.composerApprovalMode;
const composerApprovalModeSyncing = controller.composerApprovalModeSyncing;
const currentContainerId = controller.currentContainerId;
const drawioAgentId = controller.drawioAgentId;
const drawioContainerId = controller.drawioContainerId;
const drawioPath = controller.drawioPath;
const drawioUserId = controller.drawioUserId;
const drawioVisible = controller.drawioVisible;
const enterSelectedAgentConversation = controller.enterSelectedAgentConversation;
const handleAgentInquirySelection = controller.handleAgentInquirySelection;
const submitAgentInquirySelection = controller.submitAgentInquirySelection;
const handleMessageContentClick = controller.handleMessageContentClick;
const handleMessageListScroll = controller.handleMessageListScroll;
const handleResourcePreviewDownload = controller.handleResourcePreviewDownload;
const handleSessionApprovalDecision = controller.handleSessionApprovalDecision;
const handleWorkspaceEditorFallback = controller.handleWorkspaceEditorFallback;
const handleWorkspaceEditorSaved = controller.handleWorkspaceEditorSaved;
const isEmbeddedChatRoute = controller.isEmbeddedChatRoute;
const isMessengerInteractionBlocked = controller.isMessengerInteractionBlocked;
const jumpToMessageBottom = controller.jumpToMessageBottom;
const jumpToMessageTop = controller.jumpToMessageTop;
const messageListRef = controller.messageListRef;
const messengerInteractionBlockingLabel = controller.messengerInteractionBlockingLabel;
const messengerPageWaitingState = controller.messengerPageWaitingState;
const messengerRootRef = controller.messengerRootRef;
const messengerSendKey = controller.messengerSendKey;
const onlyOfficeAgentId = controller.onlyOfficeAgentId;
const onlyOfficeContainerId = controller.onlyOfficeContainerId;
const onlyOfficePath = controller.onlyOfficePath;
const onlyOfficeUserId = controller.onlyOfficeUserId;
const onlyOfficeVisible = controller.onlyOfficeVisible;
const openAgentById = controller.openAgentById;
const openSessionTrajectory = controller.openSessionTrajectory;
const renameTimelineSession = controller.renameTimelineSession;
const resolveAgentRuntimeState = controller.resolveAgentRuntimeState;
const resourcePreviewContent = controller.resourcePreviewContent;
const resourcePreviewHint = controller.resourcePreviewHint;
const resourcePreviewKind = controller.resourcePreviewKind;
const resourcePreviewLoading = controller.resourcePreviewLoading;
const resourcePreviewMeta = controller.resourcePreviewMeta;
const resourcePreviewTitle = controller.resourcePreviewTitle;
const resourcePreviewUrl = controller.resourcePreviewUrl;
const resourcePreviewVisible = controller.resourcePreviewVisible;
const resourcePreviewWorkspacePath = controller.resourcePreviewWorkspacePath;
const resourcePreviewTooLarge = controller.resourcePreviewTooLarge;
const resourcePreviewEditable = controller.resourcePreviewEditable;
const resourcePreviewSaving = controller.resourcePreviewSaving;
const handleResourcePreviewSave = controller.handleResourcePreviewSave;
const sendAgentMessage = controller.sendAgentMessage;
const showAgentComposerApprovalSelector = controller.showAgentComposerApprovalSelector;
const showChatComposerFooter = controller.showChatComposerFooter;
const showChatSettingsView = controller.showChatSettingsView;
const showScrollBottomButton = controller.showScrollBottomButton;
const showScrollTopButton = controller.showScrollTopButton;
const startNewSession = controller.startNewSession;
const handleNewTask = () => {
  if (remoteSelected.value) {
    expandSidebar();
    return;
  }
  closeDrawerOnNarrow();
  startNewSession();
};
const stopAgentMessage = controller.stopAgentMessage;
const toggleAgentVoiceRecord = controller.toggleAgentVoiceRecord;
const updateComposerApprovalMode = controller.updateComposerApprovalMode;
const agentVoiceDurationMs = controller.agentVoiceDurationMs;
const agentVoiceRecording = controller.agentVoiceRecording;
const agentVoiceSupported = controller.agentVoiceSupported;
const agentVoiceTranscribing = controller.agentVoiceTranscribing;
const ChatComposer = controller.ChatComposer;
const InquiryPanel = controller.InquiryPanel;
const MessengerDialogsHost = controller.MessengerDialogsHost;
const HoneycombWaitingOverlay = controller.HoneycombWaitingOverlay;
const ToolApprovalComposer = controller.ToolApprovalComposer;
</script>
