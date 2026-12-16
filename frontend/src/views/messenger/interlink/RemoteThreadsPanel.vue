<template>
  <!-- The interlink layer owns data only; MessengerView supplies the normal chat shell. -->
  <section class="messenger-message-panel remote-thread-panel" aria-live="polite">
    <div v-if="props.accessError" class="messenger-chat-empty" role="alert">{{ props.accessError }}</div>
    <div v-else-if="historyLoading && !messages.length" class="messenger-chat-empty">{{ text('正在加载线程…', 'Loading thread…') }}</div>
    <div v-else-if="historyError" class="remote-thread-status" role="alert">
      {{ historyError }}
      <button type="button" :disabled="historyLoading" @click="loadHistory">{{ text('重试', 'Retry') }}</button>
    </div>
    <div v-else-if="!messages.length && !slots.length" class="messenger-chat-empty-state remote-thread-empty">
      <div class="messenger-chat-empty-icon"><i class="fa-regular fa-comments" aria-hidden="true"></i></div>
      <div class="messenger-chat-empty-title">{{ text('还没有消息，发送第一条消息开始工作。', 'No messages yet. Send the first message to start.') }}</div>
    </div>
    <template v-else-if="!slots.length">
      <p v-for="message in messages" :key="message.id" class="remote-thread-user-content" :data-role="message.role">{{ message.content }}</p>
    </template>
    <MessengerTurnRow
      v-for="slot in slots"
      :key="slot.key"
      :controller="props.controller"
      :turn="slot"
      :default-process-open="isLatestProcessTurn(slot.key, latestProcessTurnKey)"
    />
    <p v-if="waitingApproval || status" class="remote-thread-status" role="status">
      {{ waitingApproval ? t('interlink.operation.waitApproval') : status }}
    </p>
  </section>
</template>

<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, ref, shallowRef, watch } from 'vue';
import { useI18n } from '@/i18n';
import { resolveAccessToken } from '@/api/requestAuth';
import { resolveApiBase } from '@/config/runtime';
import { interlinkCommandError, runInterlinkCommand } from './interlinkCommandRunner';
import { remoteThreadModel, remoteHistoryItems, remotePresets, type RemoteThreadItem } from './remoteThreadModel';
import MessengerTurnRow from '@/views/messenger/sections/MessengerTurnRow.vue';
import type { MessengerControllerContext } from '@/views/messenger/controller/messengerControllerContext';
import { buildChatThreadTurnSlots } from '@/realtime/chat/chatThreadProjection';
import { isLatestProcessTurn, resolveLatestProcessTurnKey } from '@/components/chat/timelineProcessDefault';

type RemoteThreadAttachment = {
  name?: unknown;
  content?: unknown;
  mime_type?: unknown;
  public_path?: unknown;
};

const props = withDefaults(defineProps<{ target: string; workspaceId: string; openThreadId?: string; accessError?: string; controller: MessengerControllerContext }>(), { openThreadId: '', accessError: '' });
const { language: locale, t } = useI18n();
const text = (zh: string, en: string) => locale.value.startsWith('zh') ? zh : en;
const selected = ref('');
const historyLoading = ref(false);
const historyError = ref('');
const sending = ref(false);
const stopping = ref(false);
const presetQuestions = shallowRef<string[] | null>(null);
const waitingApproval = ref(false);
const messages = shallowRef<RemoteThreadItem[]>([]);
let activeModel: ReturnType<typeof remoteThreadModel> | null = null;
const renderVersion = ref(0);
const running = computed(() => {
  void renderVersion.value;
  return activeModel?.running() ?? false;
});
// Only execution (or a just-admitted turn) owns Stop. A history read does not.
const awaitingTurn = ref('');
const busy = computed(() => running.value || Boolean(awaitingTurn.value) || stopping.value);
const blocked = computed(() => Boolean(props.accessError) || stopping.value ||
  (!busy.value && (historyLoading.value || sending.value || Boolean(historyError.value))));
const slots = computed(() => {
  void renderVersion.value;
  if (!activeModel) return [];
  return buildChatThreadTurnSlots(activeModel.state()).map((slot, index) => ({
    key: slot.key,
    rootTurnId: slot.rootTurnId,
    user: { key: `${slot.key}:user`, sourceIndex: index * 2, message: normalizeProjectionMessage(slot.user) },
    assistant: { key: `${slot.key}:assistant`, sourceIndex: index * 2 + 1, message: normalizeProjectionMessage(slot.assistant) }
  }));
});

// 远端线程预览沿用主时间线的默认展开口径：最新一条带工作过程的轮次铺开。
// 同主时间线：用 watch + shallowRef 而不是 computed，避免逐字帧让整列行失效。
const latestProcessTurnKey = shallowRef('');
watch(
  () => slots.value,
  (list) => {
    const next = resolveLatestProcessTurnKey(list);
    if (next !== latestProcessTurnKey.value) latestProcessTurnKey.value = next;
  },
  { immediate: true }
);

const normalizeProjectionMessage = (message: Record<string, unknown>): Record<string, any> => {
  // MessengerAgentBubble consumes the legacy runtime field names while the
  // v2 projection uses camelCase. Preserve both so the native renderer can be
  // reused without a second local-only template.
  const raw = (message.raw && typeof message.raw === 'object') ? message.raw as Record<string, unknown> : {};
  return {
    ...raw,
    ...message,
    role: message.role,
    content: String(message.content || ''),
    reasoning: String(message.reasoning || ''),
    status: String(message.status || ''),
    workflowItems: message.workflowItems || [],
    timeline: message.timeline || [],
    user_turn_id: message.userTurnId || raw.user_turn_id || '',
    model_turn_id: message.modelTurnId || raw.model_turn_id || '',
    root_turn_id: raw.root_turn_id || message.userTurnId || '',
    item_id: raw.item_id || message.id || ''
  };
};
const status = ref('');
let commandAbort: AbortController | null = null;
let historyAbort: AbortController | null = null;
let socket: WebSocket | null = null;
let generation = 0;
let historyRequest = 0;
let reconnect: ReturnType<typeof setTimeout> | null = null;
let reconcile: ReturnType<typeof setTimeout> | null = null;
let render: ReturnType<typeof setTimeout> | null = null;
let retries = 0;

const closeWatch = () => {
  if (reconnect) clearTimeout(reconnect);
  reconnect = null;
  if (render) clearTimeout(render);
  render = null;
  const old = socket;
  socket = null;
  old?.close();
};
function clearAdmission() {
  if (reconcile) clearTimeout(reconcile);
  reconcile = null;
  awaitingTurn.value = '';
}
const stop = () => {
  generation += 1;
  historyRequest += 1;
  clearAdmission();
  stopping.value = false;
  presetQuestions.value = null;
  commandAbort?.abort();
  commandAbort = null;
  waitingApproval.value = false;
  historyAbort?.abort();
  historyAbort = null;
  closeWatch();
  historyLoading.value = false;
  sending.value = false;
};
const setMessages = (next: RemoteThreadItem[]) => {
  const el = document.querySelector<HTMLElement>('[data-testid="messenger-message-list"]');
  const follow = !el || el.scrollHeight - el.scrollTop - el.clientHeight < 120;
  messages.value = next;
  void nextTick(() => {
    if (follow && el) el.scrollTop = el.scrollHeight;
  });
};
async function command(kind: string, args: Record<string, unknown>) {
  const operation = new AbortController();
  commandAbort = operation;
  try {
    const outcome = await runInterlinkCommand({
      to: props.target, kind,
      args: { ...args, ...(props.workspaceId ? { workspace_id: props.workspaceId } : {}) },
      signal: operation.signal,
      onState: ({ record }) => {
        if (commandAbort === operation) waitingApproval.value = record?.approval_state === 'pending';
      }
    });
    if (outcome.status !== 'succeeded') throw new Error(interlinkCommandError(outcome));
    return outcome.submit?.command_id || '';
  } finally {
    if (commandAbort === operation) {
      commandAbort = null;
      waitingApproval.value = false;
    }
  }
}
async function loadHistory() {
  if (!selected.value || props.accessError) return;
  clearAdmission();
  closeWatch();
  historyError.value = '';
  status.value = '';
  historyAbort?.abort();
  const controller = new AbortController();
  historyAbort = controller;
  historyLoading.value = true;
  const current = generation;
  const request = ++historyRequest;
  try {
    const result = await runInterlinkCommand({
      to: props.target,
      kind: 'threads.get',
      args: { local_thread_id: selected.value, limit: 100, ...(props.workspaceId ? { workspace_id: props.workspaceId } : {}) },
      signal: controller.signal
    });
    if (current !== generation || request !== historyRequest) return;
    if (result.status !== 'succeeded') throw new Error(interlinkCommandError(result));
    presetQuestions.value = remotePresets(result.result);
    const snapshot = result.result?.snapshot;
    if (activeModel && snapshot) {
      activeModel.replace(snapshot);
      renderVersion.value += 1;
      const projected = activeModel.items();
      setMessages(projected.length ? projected : remoteHistoryItems(result.result?.items));
    } else {
      setMessages(remoteHistoryItems(result.result?.items));
    }
    status.value = '';
    await nextTick();
    if (current === generation && request === historyRequest) watchThread();
  } catch (error) {
    if (current === generation && request === historyRequest && !controller.signal.aborted) historyError.value = error instanceof Error ? error.message : String(error);
  } finally {
    if (current === generation && request === historyRequest) {
      historyLoading.value = false;
      historyAbort = null;
    }
  }
}
function watchThread() {
  closeWatch();
  const model = activeModel || remoteThreadModel(selected.value);
  activeModel = model;
  const base = new URL(resolveApiBase() || '/wunder', window.location.origin);
  const url = new URL(`${base.pathname.replace(/\/$/, '')}/interlink/remote_ws`, base.origin);
  url.protocol = base.protocol === 'https:' ? 'wss:' : 'ws:';
  url.searchParams.set('target', props.target);
  url.searchParams.set('thread', selected.value);
  const connection = new WebSocket(url, ['wunder-interlink-remote', `wunder-auth.${resolveAccessToken()}`]);
  socket = connection;
  connection.onopen = () => { if (socket === connection) status.value = ''; };
  connection.onmessage = event => {
    if (socket !== connection) return;
    try {
      const frame = JSON.parse(String(event.data));
      if (frame.type === 'close' || frame.type === 'error') { status.value = String(frame.reason || frame.code || ''); connection.close(); return; }
      retries = 0;
      if (!model.apply(frame)) return;
      if (model.needsSnapshot()) {
        closeWatch();
        activeModel = remoteThreadModel(selected.value);
        if (!historyLoading.value) void loadHistory();
        return;
      }
      if (!render) {
        render = setTimeout(() => {
          render = null;
          if (socket !== connection) return;
          renderVersion.value += 1;
          if (awaitingTurn.value && (model.running() || model.hasSubmission(awaitingTurn.value))) clearAdmission();
          setMessages(model.items());
        }, 33);
      }
    } catch { status.value = text('实时数据无效，请刷新线程', 'Invalid live data; refresh the thread'); }
  };
  connection.onclose = () => {
    if (socket !== connection) return;
    if (retries >= 4) {
      status.value = '';
      historyError.value = text('实时连接已中断，请检查设备连接后重试。', 'Live connection lost. Check the device and retry.');
      return;
    }
    status.value = text('连接中断，正在恢复…', 'Connection interrupted; reconnecting…');
    reconnect = setTimeout(() => {
      reconnect = null;
      if (socket === connection && selected.value && !props.accessError) watchThread();
    }, 1000 * 2 ** retries++);
  };
}
function remoteAttachments(value: unknown): Array<{ name?: string; content?: string; mime_type?: string; public_path?: string }> {
  if (!Array.isArray(value)) return [];
  return value.slice(0, 8).flatMap((entry) => {
    if (!entry || typeof entry !== 'object') return [];
    const source = entry as RemoteThreadAttachment;
    const name = String(source.name || '').trim().slice(0, 256);
    const content = String(source.content || '');
    const mimeType = String(source.mime_type || '').trim().slice(0, 128);
    const publicPath = String(source.public_path || '').trim();
    if (!name || (!content.trim() && !publicPath)) return [];
    const attachment: { name?: string; content?: string; mime_type?: string; public_path?: string } = { name };
    if (content) attachment.content = content;
    if (mimeType) attachment.mime_type = mimeType;
    if (publicPath) attachment.public_path = publicPath;
    return [attachment];
  });
}
async function sendMessage(content: string, attachments: unknown[] = []): Promise<boolean> {
  const normalized = String(content || '').trim();
  const remote = remoteAttachments(attachments);
  if (blocked.value || busy.value || !selected.value || (!normalized && !remote.length)) return false;
  sending.value = true;
  const current = generation;
  try {
    const id = await command('thread.message', { local_thread_id: selected.value, message: normalized, ...(remote.length ? { attachments: remote } : {}) });
    if (current !== generation || stopping.value) return false;
    status.value = '';
    // The receipt may precede the first turn event or follow the final one.
    // Bridge only the former gap and re-read once if the stream is silent.
    if (socket?.readyState !== WebSocket.OPEN) {
      await loadHistory();
    } else if (!activeModel?.running() && !activeModel?.hasSubmission(id)) {
      awaitingTurn.value = id;
      reconcile = setTimeout(() => {
        if (current === generation && awaitingTurn.value === id) void loadHistory();
      }, 1500);
    }
    return true;
  } catch (error) {
    if (current === generation && !stopping.value) status.value = error instanceof Error ? error.message : String(error);
    return false;
  } finally {
    if (current === generation) sending.value = false;
  }
}
async function stopMessage(): Promise<void> {
  const thread = selected.value;
  if (!thread || props.accessError || !busy.value || stopping.value) return;
  const current = generation;
  stopping.value = true;
  clearAdmission();
  commandAbort?.abort();
  try {
    await command('thread.cancel', { local_thread_id: thread });
    if (current !== generation) return;
    await loadHistory();
  } catch (error) {
    if (current === generation) status.value = error instanceof Error ? error.message : String(error);
  } finally {
    if (current === generation) stopping.value = false;
  }
}
defineExpose({ messages, busy, blocked, presetQuestions, historyLoading, sendMessage, stopMessage, reload: loadHistory });
watch([() => props.target, () => props.workspaceId, () => props.openThreadId, () => props.accessError], ([, , id]) => {
  stop();
  retries = 0;
  historyError.value = '';
  selected.value = String(id || '').trim();
  activeModel = selected.value ? remoteThreadModel(selected.value) : null;
  renderVersion.value += 1;
  messages.value = [];
  status.value = '';
  if (selected.value) void loadHistory();
}, { immediate: true });
onBeforeUnmount(stop);
</script>

<style scoped>
.remote-thread-panel { width: min(100%, var(--mz-chat-column-width, 900px)); margin-inline: auto; }
.remote-thread-message { margin: 0; }
.remote-thread-message .messenger-message-main { min-width: 0; }
.remote-thread-message .messenger-message-bubble { max-width: min(70%, 860px); }
.remote-thread-user-content { white-space: pre-wrap; overflow-wrap: anywhere; }
.remote-thread-empty { flex: 1 1 auto; min-height: 220px; }
.remote-thread-status { margin: 8px 24px; color: var(--mz-text-muted, #7b8494); font-size: 12px; }
</style>
