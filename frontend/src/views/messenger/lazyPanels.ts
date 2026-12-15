import { defineRecoverableAsyncComponent } from '@/utils/asyncComponentRecovery';

const lazy = <T extends object>(loader: () => Promise<T>) =>
  defineRecoverableAsyncComponent(loader);

export const AgentCronPanel = lazy(() => import('@/components/messenger/AgentCronPanel.vue'));
export const ArchivedThreadManager = lazy(
  () => import('@/components/messenger/ArchivedThreadManager.vue')
);
export const AgentSettingsPanel = lazy(
  () => import('@/components/messenger/AgentSettingsPanel.vue')
);
export const MessengerSettingsPanel = lazy(
  () => import('@/components/messenger/MessengerSettingsPanel.vue')
);
export const UserChannelSettingsPanel = lazy(
  () => import('@/components/channels/UserChannelSettingsPanel.vue')
);
export const AgentMemoryPanel = lazy(() => import('@/components/messenger/memory/AgentMemoryPanel.vue'));

let agentSettingsPanelsPreloadPromise: Promise<unknown> | null = null;
let secondaryAgentSettingsPanelsScheduled = false;
let messengerSettingsPanelPreloadPromise: Promise<unknown> | null = null;

const scheduleIdleImport = (runner: () => void, timeout = 1200): void => {
  if (typeof window === 'undefined') {
    runner();
    return;
  }
  if (typeof window.requestIdleCallback === 'function') {
    window.requestIdleCallback(runner, { timeout });
    return;
  }
  window.setTimeout(runner, 48);
};

const scheduleSecondaryAgentSettingsPanelsPreload = (): void => {
  if (secondaryAgentSettingsPanelsScheduled || typeof window === 'undefined') {
    return;
  }
  secondaryAgentSettingsPanelsScheduled = true;
  scheduleIdleImport(() => {
    void Promise.allSettled([
      import('@/components/messenger/AgentCronPanel.vue'),
      import('@/components/channels/UserChannelSettingsPanel.vue'),
      import('@/components/messenger/memory/AgentMemoryPanel.vue'),
      import('@/components/messenger/ArchivedThreadManager.vue')
    ]);
  });
};

export const preloadAgentSettingsPanels = () => {
  if (!agentSettingsPanelsPreloadPromise) {
    agentSettingsPanelsPreloadPromise = import('@/components/messenger/AgentSettingsPanel.vue');
    scheduleSecondaryAgentSettingsPanelsPreload();
  }
  return agentSettingsPanelsPreloadPromise;
};

export const preloadMessengerSettingsPanels = () => {
  if (!messengerSettingsPanelPreloadPromise) {
    messengerSettingsPanelPreloadPromise = import('@/components/messenger/MessengerSettingsPanel.vue');
  }
  return messengerSettingsPanelPreloadPromise;
};

// Chat-first-screen extras that only mount on demand (settings, phone sheets,
// remote threads, workspace files, context card) stay out of the shell chunk.
export const MessengerMessagePanel = lazy(
  () => import('@/views/messenger/sections/MessengerMessagePanel.vue')
);
export const MessengerTurnRuler = lazy(
  () => import('@/views/messenger/sections/MessengerTurnRuler.vue')
);
export const MessengerSettingsOverlay = lazy(
  () => import('@/views/messenger/sections/MessengerSettingsOverlay.vue')
);
export const PhoneModelSheet = lazy(
  () => import('@/views/messenger/sections/PhoneModelSheet.vue')
);
export const RemoteThreadsPanel = lazy(
  () => import('@/views/messenger/interlink/RemoteThreadsPanel.vue')
);
export const ContextWindowCard = lazy(
  () => import('@/components/chat/ContextWindowCard.vue')
);
export const WorkspaceFilesPanel = lazy(
  () => import('@/views/messenger/workspace/WorkspaceFilesPanel.vue')
);
