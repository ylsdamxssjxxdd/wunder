<template>
  <div
    class="timeline-assistant messenger-markdown"
    :data-turn-id="String(message.__runtime_user_turn_id || message.user_turn_id || message.root_turn_id || '')"
  >
    <MessageTimelineTurnProcess
      v-if="!hasProjectionBlocks && (processCount > 0 || processReasoning.trim() !== '')"
      :session-id="activeSessionId"
      :turn-id="processTurnId"
      :count="processCount"
      :activity="processActivity"
      :process-items="message.process_items"
      :process-revision="processRevision"
      :refresh-revision="processRefreshRevision"
      :status="processStatus"
      :wait-ahead="resolveMessageQueueAhead(message)"
      :reasoning="processReasoning"
      :reasoning-item-id="processReasoningItemId"
      :reasoning-streaming="processReasoningStreaming"
      :live-tail="processLiveTail"
      :final-item-id="processFinalItemId"
      :duration-label="processDurationLabel"
      :default-open="Boolean(defaultProcessOpen)"
      @open-change="processOpen = $event"
    />
    <!-- 有工具的轮次：流式文本进过程区实时行，不外显为正文；过程区收起时外显保证输出可见；
         无工具轮次保持正文直播，活动尾部挂在持久前缀之后。 -->
    <!--
      时间线主体（形态对齐桌面端 `crates/wunder-desktop/frontend/src/timeline.rs`）：模型每轮的正式
      输出是一段独立打印，思考与工具调用按到达顺序折成可开合的批次夹在段与段之间。
      块的顺序由投影层按 `created_seq` 定好；块渲染由 MessageTimelineBlocks 与
      子智能体详情弹窗共用，旧式单段正文（问候语、无块旧行）回退到本组件渲染。
    -->
    <!-- A settled turn renders one body block: terminal answers read the whole
         durable body, so the row never swaps renderer mid-answer. -->
    <MessageTimelineBlocks
      v-if="hasProjectionBlocks"
      :blocks="timelineBlocks"
      :workflow-items="workflowItems"
      :session-id="activeSessionId"
      :identity-key="item.key"
      :streaming="bodyStreaming"
      :content-version="runtimeContentVersion"
      :body-text-transform="transformBodyText"
      :cache-key-prefix="`agent:${conversationKey}:c${currentContainerId}:`"
      :message="message"
      :runtime-message-id="runtimeMessageId"
      :runtime-user-turn-id="runtimeUserTurnId"
      :runtime-model-turn-id="runtimeModelTurnId"
      :content-truncated="message.content_truncated === true"
      :default-open="Boolean(defaultProcessOpen)"
      :resolve-workspace-path="resolveAgentMarkdownWorkspacePath"
      :throttle-ms="MARKDOWN_STREAM_THROTTLE_MS"
      @markdown-rendered="handleMessageMarkdownRendered(item.key, $event)"
      @history-hydrated="handleHistoryHydrated"
    >
      <template #body-tail="{ isLast }">
        <template v-if="isLast">
          <div v-if="hasUserImageAttachments(message)" class="message-user-image-grid">
            <button
              v-for="imageItem in resolveUserImageAttachments(message)"
              :key="imageItem.key"
              class="message-user-image-btn"
              type="button"
              :title="imageItem.name"
              :aria-label="imageItem.name"
              @click="openResourcePreview({ src: imageItem.src, title: imageItem.name, workspacePath: imageItem.workspacePath, meta: imageItem.workspacePath || imageItem.name, kind: 'image' })"
            >
              <img :src="imageItem.src" :alt="imageItem.name" class="message-user-image" loading="lazy" decoding="async" />
            </button>
          </div>
          <div v-if="hasUserAudioAttachments(message)" class="message-user-audio-grid">
            <div v-for="audioItem in resolveUserAudioAttachments(message)" :key="audioItem.key" class="message-user-audio-card">
              <span class="message-user-audio-name" :title="audioItem.name">{{ audioItem.name }}</span>
              <audio class="message-user-audio-player" :src="audioItem.src" controls preload="metadata"></audio>
            </div>
          </div>
        </template>
      </template>
    </MessageTimelineBlocks>
    <div
      v-else-if="hasBody || hasUserImageAttachments(message) || hasUserAudioAttachments(message)"
      class="timeline-body-block"
      :class="{ 'is-streaming': bodyStreaming }"
      data-turn-slot="body"
    >
      <template v-if="isGreeting">
          <div class="timeline-greeting">
            <!-- 与桌面版、安卓版同一枚 eva01 徽标：无底板，保留透明留白与完整轮廓。 -->
            <img
              class="timeline-greeting-mark"
              :src="greetingMarkUrl"
              :srcset="greetingMarkSrcset"
              alt=""
              aria-hidden="true"
              draggable="false"
            />
            <div class="timeline-greeting-text">{{ String(message.content || '') }}</div>
            <el-tooltip
              ref="agentAbilityTooltipRef"
              placement="bottom-end"
              trigger="hover"
              :show-after="120"
              :teleported="true"
              :popper-options="agentAbilityTooltipOptions"
              popper-class="messenger-ability-tooltip-popper"
              @show="handleAgentAbilityTooltipShow"
              @hide="handleAgentAbilityTooltipHide"
            >
              <template #content>
                <div class="ability-tooltip">
                  <div class="ability-header">
                    <span class="ability-title">{{ t('chat.ability.title') }}</span>
                    <span class="ability-sub">{{ t('chat.ability.subtitle') }}</span>
                  </div>
                  <div v-if="agentToolSummaryLoading && !hasAgentAbilitySummary" class="ability-muted">
                    {{ t('chat.ability.loading') }}
                  </div>
                  <div v-else-if="agentToolSummaryError" class="ability-error">
                    {{ agentToolSummaryError }}
                  </div>
                  <template v-else>
                    <div v-if="!hasAgentAbilitySummary" class="ability-muted">
                      {{ t('chat.ability.empty') }}
                    </div>
                    <div v-else class="ability-scroll">
                      <div
                        v-for="section in agentAbilitySections"
                        :key="section.key"
                        class="ability-section"
                      >
                        <div class="ability-section-title">
                          <span>{{ section.title }}</span>
                          <span class="ability-count">{{ section.items.length }}</span>
                        </div>
                        <div v-if="section.items.length" class="ability-item-list">
                          <AbilityTooltipListItem
                            v-for="ability in section.items"
                            :key="`${section.key}-${ability.name}`"
                            :name="ability.name"
                            :display-name="ability.displayName"
                            :description="ability.description"
                            :kind="section.kind"
                            :group="section.key"
                            :source="section.key"
                            :chip="section.title"
                            :empty-text="t('chat.ability.noDesc')"
                          />
                        </div>
                        <div v-else class="ability-empty">{{ section.emptyText }}</div>
                      </div>
                    </div>
                  </template>
                </div>
              </template>
              <button
                class="timeline-greeting-preview"
                type="button"
                :title="t('chat.promptPreview')"
                :aria-label="t('chat.promptPreview')"
                :disabled="agentPromptPreviewLoading"
                @click.stop="controller.openAgentPromptPreview?.()"
              >
                <i class="fa-solid fa-eye" aria-hidden="true"></i>
              </button>
            </el-tooltip>
          </div>
        </template>
        <MessageMarkdownBody
          v-else
          :cache-key="`agent:${conversationKey}:${legacyBodyId()}:c${currentContainerId}`"
          :content="displayContent"
          :message="message"
          :runtime-message-id="runtimeMessageId"
          :runtime-user-turn-id="runtimeUserTurnId"
          :runtime-model-turn-id="runtimeModelTurnId"
          :session-id="activeSessionId"
          :item-id="legacyBodyId()"
          :content-truncated="message.content_truncated === true"
          :assistant-display="true"
          :explicit-content="true"
          :streaming="bodyStreaming"
          :throttle-ms="MARKDOWN_STREAM_THROTTLE_MS"
          :resolve-workspace-path="resolveAgentMarkdownWorkspacePath"
          @rendered="handleMessageMarkdownRendered(item.key, $event)"
          @history-message-hydrated="handleHistoryHydrated"
        />
        <div v-if="hasUserImageAttachments(message)" class="message-user-image-grid">
          <button
            v-for="imageItem in resolveUserImageAttachments(message)"
            :key="imageItem.key"
            class="message-user-image-btn"
            type="button"
            :title="imageItem.name"
            :aria-label="imageItem.name"
            @click="openResourcePreview({ src: imageItem.src, title: imageItem.name, workspacePath: imageItem.workspacePath, meta: imageItem.workspacePath || imageItem.name, kind: 'image' })"
          >
            <img :src="imageItem.src" :alt="imageItem.name" class="message-user-image" loading="lazy" decoding="async" />
          </button>
        </div>
        <div v-if="hasUserAudioAttachments(message)" class="message-user-audio-grid">
          <div v-for="audioItem in resolveUserAudioAttachments(message)" :key="audioItem.key" class="message-user-audio-card">
            <span class="message-user-audio-name" :title="audioItem.name">{{ audioItem.name }}</span>
            <audio class="message-user-audio-player" :src="audioItem.src" controls preload="metadata"></audio>
          </div>
        </div>
      </div>

    <!--
      轮次统计行（§7.3 A，桌面端 BodyBlock 的 `height: 22px` 尾部行）：
      左侧是图标 12px + 数值 11px muted 的统计，右侧是 22×22 的分叉与复制按钮
      （不再显示保存 / 点赞 / 踩一下 / 播放语音）。
      它刻意留在正文块**之外**：正文为空（排队 / 刚起流）时状态药丸仍要可见，
      这是云端运行时的既有契约。
    -->
    <div v-if="!isGreeting" class="timeline-body-footer">
      <MessageStats :message="statsMessage" />
      <span class="timeline-body-footer-gap" aria-hidden="true"></span>
      <button
        v-if="canForkAgentMessage(message)"
        class="timeline-body-action"
        type="button"
        :disabled="Boolean(controller.agentMessageForkingKey?.value)"
        :title="t('chat.message.fork')"
        :aria-label="t('chat.message.fork')"
        @click="forkAgentMessage(message, activeSessionId)"
      >
        <i
          :class="isAgentMessageForking(message) ? 'fa-solid fa-spinner fa-spin' : 'fa-solid fa-code-fork'"
          aria-hidden="true"
        ></i>
      </button>
      <button
        class="timeline-body-action"
        type="button"
        :title="t('chat.message.copy')"
        :aria-label="t('chat.message.copy')"
        @click="copyMessageContent(message)"
      >
        <i class="fa-solid fa-clone" aria-hidden="true"></i>
      </button>
      <button
        v-if="shouldShowAgentResumeButton(message)"
        class="messenger-message-footer-copy timeline-body-icon-action"
        type="button"
        :title="t('chat.message.resume')"
        :aria-label="t('chat.message.resume')"
        @click="resumeAgentMessage(message)"
      >
        <i class="fa-solid fa-rotate-right" aria-hidden="true"></i>
      </button>
    </div>

  </div>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, ref, triggerRef, watch } from 'vue';

import MessageMarkdownBody from '@/components/chat/MessageMarkdownBody.vue';
import MessageStats from '@/components/chat/MessageStats.vue';
import { resolveMessageQueueAhead } from '@/utils/messageStats';
import MessageTimelineBlocks from '@/components/chat/MessageTimelineBlocks.vue';
import MessageTimelineTurnProcess from '@/components/chat/MessageTimelineTurnProcess.vue';
import { resolveRuntimeMessageContentSource, resolveRuntimeMessageContentSubscriptionIds } from '@/components/chat/messageRuntimeContent';
import { createToolWorkflowRenderBatcher } from '@/components/chat/toolWorkflowRenderBatcher';
import type { ChatRuntimeTimelineBlock } from '@/realtime/chat/chatRuntimeTypes';
import type { WorkflowItem } from '@/components/chat/toolWorkflowRunModel';
import type { MessengerControllerContext } from '../controller/messengerControllerContext';
import { buildAssistantDisplayContent } from '@/utils/assistantFailureNotice';
import { useTurnDurationLabel } from '@/components/chat/useTurnDurationLabel';

/**
 * 助手轮次的时间线条目区（方案 §7.3 / §7.4，形态对齐桌面端
 * `crates/wunder-desktop/frontend/ui/timeline.slint` 的 `BodyBlock` / `FoldEntry` / `GroupBar`）。
 *
 * 结构：工作过程折叠条（34px，默认收起，罩住最后一段正文之前的全部中间
 * 内容）→ 正文块（**全宽、无气泡**，左右内边距 24px、上下 6px，hover 底 `hover`
 * 45%）与工具批次（折叠条 + 每条目 20px 沟槽：1px 连接线 + 6px 节点圆点）按到达
 * 顺序交错铺开 → 轮次统计行（高 22px、间距 12px、图标 12px + 数值 11px muted，
 * 右侧为分叉与复制）。子智能体统一由输入区的状态入口展示。
 *
 * 性能：
 * - 工具投影走 `createToolWorkflowRenderBatcher` 按帧合并（33ms），
 *   不在每个 token 上重新折叠条目；
 * - 条目窗口有界（`TIMELINE_ENTRY_RENDER_LIMIT`），超出部分按页展开；
 * - 过程区收起时折叠体整体不渲染；展开状态按 key 记录且条数有界。
 */
const props = defineProps<{
  controller: MessengerControllerContext;
  item: { key: string; sourceIndex: number; message: Record<string, any> };
  sessionId?: string;
  /**
   * 本轮是否是「最近的工作过程」：是则过程区首次渲染即展开（对齐桌面端
   * 时间线的默认展开口径，见 `components/chat/timelineProcessDefault.ts`）。
   */
  defaultProcessOpen?: boolean;
}>();

const controller = props.controller;
const translate = controller.t;
const t = (key: string, params?: Record<string, unknown>): string => String(translate(key, params) ?? key);
// 问候语左侧的 eva01 头部图标与桌面版、安卓版同源。按设备像素密度直接从
// 512px 原图生成平滑素材，避免低分辨率网格和二次缩放损失细节。
const greetingMarkBase = (import.meta.env.BASE_URL || '/').replace(/\/+$/, '/');
const greetingMarkUrl = `${greetingMarkBase}eva01-mark.png`;
const greetingMarkSrcset = `${greetingMarkUrl} 1x, ${greetingMarkBase}eva01-mark@2x.png 2x, ${greetingMarkBase}eva01-mark@3x.png 3x`;
const chatStore = controller.chatStore;
const message = computed<Record<string, any>>(() => props.item.message);

const activeSessionId = computed(() => String(props.sessionId || chatStore.activeSessionId || '').trim());
const conversationKey = computed(() => String(controller.sessionHub?.activeConversationKey || ''));
const runtimeMessageId = computed(() => String(message.value.__runtime_message_id || message.value.message_id || ''));
const runtimeUserTurnId = computed(() =>
  String(message.value.__runtime_user_turn_id || message.value.user_turn_id || message.value.userTurnId || '')
);
const runtimeModelTurnId = computed(() =>
  String(message.value.__runtime_model_turn_id || message.value.model_turn_id || message.value.modelTurnId || '')
);
// 工作过程按用户轮次展开：服务端按根轮聚合条目，必须传根轮 ID——
// 流式期间行上的 turn_id 是执行轮（模型轮）ID，用它查不到条目，过程区会是空的。
const processTurnId = computed(() =>
  String(message.value.root_turn_id || message.value.turn_id || message.value.__runtime_user_turn_id || message.value.user_turn_id || '')
);

/**
 * 有工具的轮次在流式期间的正文门禁：模型每轮的中间输出都会先顶到答案位
 * （服务端在该轮提交 tool_calls 时才清掉），若照常外显，用户会看到
 * 「一开头的输出被当成最终回复」，工具一提交正文又消失——来回抖动。
 * 规则：已经出现过工具（workflow_count>0）且仍在流式时，正文区不渲染，
 * 流式文本经 live-tail 进过程区实时行；轮次完成（streaming=false）后正文恢复。
 * 无工具的普通轮次不受影响，保持流式正文直播。
 */
const liveInProcess = computed(() => false);
// 过程区展开状态（子组件上报）：决定 liveInProcess 时活动尾部是否需要外显。
const processOpen = ref(false);

const resolveAgentMessageKey = controller.resolveAgentMessageKey;
const resolveAgentMarkdownWorkspacePath = controller.resolveAgentMarkdownWorkspacePath;
const handleMessageMarkdownRendered = controller.handleMessageMarkdownRendered;
const MARKDOWN_STREAM_THROTTLE_MS = controller.MARKDOWN_STREAM_THROTTLE_MS;
const currentContainerId = controller.currentContainerId;
const openResourcePreview = controller.openResourcePreview;
const copyMessageContent = controller.copyMessageContent;
const canForkAgentMessage = controller.canForkAgentMessage;
const forkAgentMessage = controller.forkAgentMessage;
const isAgentMessageForking = controller.isAgentMessageForking;
const hasUserImageAttachments = controller.hasUserImageAttachments;
const hasUserAudioAttachments = controller.hasUserAudioAttachments;
const resolveUserImageAttachments = controller.resolveUserImageAttachments;
const resolveUserAudioAttachments = controller.resolveUserAudioAttachments;
const shouldShowAgentResumeButton = controller.shouldShowAgentResumeButton;
const resumeAgentMessage = controller.resumeAgentMessage;
// 问候语（greeting）与既有气泡共用同一套「能力预览」浮层绑定。
const AbilityTooltipListItem = controller.AbilityTooltipListItem;
const agentAbilityTooltipRef = ref<unknown>(null);
const agentAbilityTooltipOptions = controller.agentAbilityTooltipOptions;
const agentAbilitySections = controller.agentAbilitySections;
const agentToolSummaryError = controller.agentToolSummaryError;
const agentToolSummaryLoading = controller.agentToolSummaryLoading;
const hasAgentAbilitySummary = controller.hasAgentAbilitySummary;
const agentPromptPreviewLoading = controller.agentPromptPreviewLoading;
const handleAgentAbilityTooltipShow = controller.handleAgentAbilityTooltipShow;
const handleAgentAbilityTooltipHide = controller.handleAgentAbilityTooltipHide;
const isGreeting = computed(() => Boolean(controller.isGreetingMessage?.(message.value)));

// -------------------------------------------------------------- 正文块

/**
 * 正文门禁必须订阅**内容时钟**（同 `MessageMarkdownBody`）。
 *
 * 渲染层按消息 id 复用同一个行对象并**原地**写入流式/终态文本
 * （`materializeChatRuntimeMessageWithCache` → `syncMaterializedMessage`），
 * 对象身份不变、也不是响应式代理；若这里只依赖行对象，`displayContent`
 * 会在首帧（内容还是空串）算完后永久缓存，助手正文就再也不进 DOM——
 * 表现为「实时回复不显示、刷新后正常」。结构时钟 + 该消息的内容时钟
 * 一起作为依赖，才能只让真正变化的行重新计算。
 */
const runtimeContentVersion = computed(() => {
  const sessionId = String(chatStore.activeSessionId || '').trim();
  const structureVersion = chatStore.runtimeProjectionVersionBySession?.[sessionId] || 0;
  const messageIds = resolveRuntimeMessageContentSubscriptionIds({
    projection: chatStore.runtimeProjection,
    sessionId,
    runtimeMessageId: runtimeMessageId.value,
    runtimeUserTurnId: runtimeUserTurnId.value,
    runtimeModelTurnId: runtimeModelTurnId.value,
    message: message.value
  });
  // The durable reducer bumps its clocks under the turn-level assistant row id
  // (`tturn:<root>:assistant`), while the projection can key its own message ids
  // differently. Read both: a thread whose ids never matched kept the thought
  // frozen until an unrelated content delta landed, which is exactly the
  // "stalls mid-sentence, then dumps everything" report — and why some threads
  // looked fine and others did not.
  const clockIds = new Set(messageIds);
  const rootTurnId = String(message.value.root_turn_id || message.value.turn_id || '').trim();
  if (rootTurnId) clockIds.add(`tturn:${rootTurnId}:assistant`);
  let messageScopedVersion = 0;
  let reasoningVersion = 0;
  for (const messageId of clockIds) {
    messageScopedVersion += Number(chatStore.runtimeProjectionContentVersionByMessage?.[messageId] || 0);
    reasoningVersion += Number(chatStore.runtimeProjectionReasoningVersionByMessage?.[messageId] || 0);
  }
  return `${structureVersion}:${messageScopedVersion}:${reasoningVersion}`;
});

/**
 * Clock-bound projections for the fold.
 *
 * The row object is reused in place and is not reactive, so a value read straight
 * off it in the template only refreshes when some *other* rendered value happens
 * to change. A computed that returns the same primitive does not invalidate the
 * render either — which is why a thought-only tick left the fold on a stale
 * `reasoning` prop until the next content delta dumped everything at once.
 * Reading the clock inside each projection makes that value itself the signal.
 */
const clocked = <T>(read: () => T) =>
  computed<T>(() => {
    void runtimeContentVersion.value;
    return read();
  });
const processCount = clocked(() => Number(message.value.process_count ?? message.value.workflow_count ?? 0) || 0);
const processActivity = clocked(() => message.value.process_activity ?? null);
const processRevision = clocked(() => message.value.process_revision);
const processRefreshRevision = clocked(() => message.value.process_refresh_revision);
const processStatus = clocked(() => String(message.value.status || ''));
const processReasoning = clocked(() => String(message.value.reasoning || ''));
const processReasoningItemId = clocked(() => String(message.value.reasoning_item_id || ''));
const processReasoningStreaming = clocked(() => Boolean(message.value.reasoningStreaming));
const processFinalItemId = clocked(() => String(message.value.item_id || message.value.assistant_item_id || ''));

/** 预览与连续正文分离：流式期间保留已读前缀，终态等待全文补齐。 */
/**
 * A turn that called tools prints intermediate prose between calls. That prose
 * belongs to the work-process panel; the reply bubble must only show the
 * durable answer. Without this gate the live tail (which is per model round)
 * leaked planning text into the final reply area.
 */
const hasWorkflowTools = computed(() => Number(message.value.workflow_count || 0) > 0);
const bodyStreaming = computed(() =>
  Boolean(message.value.streaming || message.value.stream_incomplete || message.value.workflowStreaming || message.value.reasoningStreaming)
);
/**
 * 流式尾巴只属于「还在生成」的轮次。轮次落定后正文区已经渲染了同一段文字，
 * 过程区若继续挂着 live-tail，同一份回答就会在折叠面板里再出现一次，并带着
 * 那条闪烁光标（`.timeline-live-print::after`）。因此这里以流式时钟为准：
 * 一旦流结束，live-tail 立即交还给正文区，唯一渲染正文的地方。
 *
 * 内容时钟（`runtimeContentVersion`）必须订阅：线程视图行按 id 复用并原地改写，
 * 只依赖行对象会让这个计算属性停在首帧。
 */
const processLiveTail = computed(() => {
  void runtimeContentVersion.value;
  if (!hasWorkflowTools.value) return '';
  if (!bodyStreaming.value) return '';
  // 正文区正在打印同一段回答（responding）时，过程区不再重复打印：一段文字只有
  // 一个家——中间过程（思考/工具/整理阶段）在过程区，回答正文在正文区。
  const phase = String(message.value.process_activity?.kind || '');
  if (phase !== 'thinking' && phase !== 'tool' && phase !== 'processing') return '';
  return String(message.value.__thread_live || '');
});
const resolveThreadBodyText = (): string => {
  const preview = String(message.value.content || '');
  // 连续实时文本优先：durable 行只带被截断的头/尾窗口（2 KB），正文不能停在
  // 那一段上等终态正文——那正是「开头一部分卡住、结束时一股脑出来」。
  const live = String(message.value.__thread_live || '');
  const continuous = live.length > preview.length ? live : preview;
  if (hasWorkflowTools.value) {
    // A turn that called tools prints prose between calls, so its reply text may
    // still turn out to be intermediate work. Two rules keep both halves right:
    //  · while the model is writing (`responding`) it streams in the reply area,
    //    so the reader sees the answer grow instead of popping in at the end;
    //  · once the phase is thinking / tool / processing, that text is work in
    //    progress: it belongs to the process panel only, and the reply area
    //    yields (it used to keep printing the intermediate round here).
    if (!bodyStreaming.value) return continuous;
    const phase = String(message.value.process_activity?.kind || '');
    if (phase === 'thinking' || phase === 'tool' || phase === 'processing') return '';
    return continuous;
  }
  // A missed window keeps its readable prefix while the body reader heals the
  // gap. Never concatenate a disconnected rolling tail into that prefix.
  // A settled row renders the durable answer. Its buffer survives only when it
  // still holds more text than a capped preview (see `settleLiveStream`), so an
  // empty buffer — the normal case — must not reach for a stale tail.
  if (!message.value.streaming && !live) return preview;
  return continuous;
};
const displayContent = computed(() => {
  void runtimeContentVersion.value;
  const body = message.value.__thread_view
    ? resolveThreadBodyText()
    : String(message.value.content || '');
  return String(controller.buildAssistantDisplayContent?.(message.value, translate, body) || '');
});
const hasBody = computed(() => Boolean(controller.hasMessageContent?.(displayContent.value)));
// 过程条右侧的本轮耗时：运行中逐秒推进，结束后落回权威统计值。
const processDurationLabel = useTurnDurationLabel(message, bodyStreaming);

/**
 * 统计行保留「每次行发布换一个浅拷贝」的既有口径：`MessageStats` 的计算属性
 * 以行对象身份作为失效信号，原地改写不会让它失效。这里刻意**不**再订阅内容
 * 时钟——那会把统计重算压到每个投影帧上，属于性能退化。
 * 线程视图行的行对象随 merge 换新（失效信号仍成立），但它没有投影侧的
 * `workflowStreaming`/`stream_incomplete` 标志，状态条会把它当成非运行行，
 * 「请求中/模型输出中」状态气泡因此消失；这里把 streaming 映射到判活字段。
 */
const statsMessage = computed(() => {
  const m = props.item.message;
  if (!m?.__thread_view) return { ...m };
  const streaming = Boolean(m.streaming);
  return { ...m, streaming, workflowStreaming: streaming };
});

const handleHistoryHydrated = (detail: Record<string, unknown>): void => {
  Object.assign(message.value, detail, {
    content_truncated: false,
    reasoning_truncated: false,
    workflowItems_truncated: false,
    subagents_truncated: false
  });
};

// ------------------------------------------------------- 工具/思考条目

// 只在真的存在工具事件时才驱动重建时钟：纯文本流式轮次不进入这条热路径。
const hasToolProjection = computed(() => {
  const items = Array.isArray(message.value.workflowItems) ? message.value.workflowItems : [];
  return items.length > 0 || Boolean(message.value.workflowStreaming);
});

const workflowItems = ref<WorkflowItem[]>([]);
/**
 * 实时投影里的这一行。渲染层按 id 复用行对象并原地改写，因此**行对象本身**不
 * 一定是最新值；正文、时间线、工具条目都必须走这张解析表取投影，否则流式增量
 * 只落到投影、DOM 停在首帧（表现为「实时不更新、刷新后正常」）。
 */
const resolveProjectedMessage = () => {
  if(message.value.__thread_view)return null;
  const sessionId = activeSessionId.value;
  if (!sessionId) return null;
  return resolveRuntimeMessageContentSource({
    projection: chatStore.runtimeProjection,
    sessionId,
    runtimeMessageId: runtimeMessageId.value,
    runtimeUserTurnId: runtimeUserTurnId.value,
    runtimeModelTurnId: runtimeModelTurnId.value,
    message: message.value
  });
};

const batchWorkflowItems = () => {
  const projected = resolveProjectedMessage();
  const projectedItems = Array.isArray(projected?.workflowItems) ? (projected.workflowItems as WorkflowItem[]) : null;
  const messageItems = Array.isArray(message.value.workflowItems) ? (message.value.workflowItems as WorkflowItem[]) : [];
  // 投影短暂为空时不要抹掉已实体化的结构快照。
  const source = projectedItems && (projectedItems.length > 0 || messageItems.length === 0)
    ? projectedItems
    : messageItems;
  workflowItems.value = source;
  triggerRef(workflowItems);
};
const workflowBatcher = createToolWorkflowRenderBatcher(batchWorkflowItems, { intervalMs: 33 });

watch(
  () => {
    if (!hasToolProjection.value) return 'idle';
    const sessionId = activeSessionId.value;
    const messageId = runtimeMessageId.value;
    const contentVersion = messageId
      ? Number(chatStore.runtimeProjectionContentVersionByMessage?.[messageId] || 0)
      : 0;
    const sessionVersion = sessionId
      ? Number(chatStore.runtimeProjectionVersionBySession?.[sessionId] || 0)
      : 0;
    return [
      sessionId,
      messageId,
      contentVersion,
      sessionVersion,
      Array.isArray(message.value.workflowItems) ? message.value.workflowItems.length : 0,
      controller.buildMessageWorkflowRenderVersion?.(message.value) || 0
    ].join('\u0001');
  },
  (signature, previousSignature) => {
    if (signature === 'idle') return;
    const identity = (value: unknown) => String(value || '').split('\u0001').slice(0, 3).join('\u0001');
    // 会话/消息身份切换与终态立即刷新，高频 output delta 交给按帧合并。
    workflowBatcher.request(identity(signature) !== identity(previousSignature));
  },
  { immediate: true }
);

onBeforeUnmount(() => workflowBatcher.dispose());

// ------------------------------------------------- 时间线块（正文/批次交错）

const timelineBlocks = computed<ChatRuntimeTimelineBlock[]>(() => {
  // 与正文门禁同一张内容时钟：块列表随投影原地换引用，不订阅就收不到新段。
  void runtimeContentVersion.value;
  // 块里的正文是投影层组合好的最新文本，行对象上的副本可能落后一帧。
  const blocks = resolveProjectedMessage()?.timeline ?? message.value.timeline;
  return Array.isArray(blocks) ? (blocks as ChatRuntimeTimelineBlock[]) : [];
});

/** 有投影块列表时交给共享的 MessageTimelineBlocks 渲染（与子智能体详情共用）。 */
const hasProjectionBlocks = computed(() => timelineBlocks.value.length > 0);

/** 最后一段正文套失败提示（与旧单段形态同源）；块内文本其余保持投影原样。 */
const transformBodyText = (text: string, isLast: boolean): string =>
  isLast ? buildAssistantDisplayContent(message.value, translate, text) : text;

const legacyBodyId = (): string =>
  String(resolveAgentMessageKey?.(message.value, props.item.sourceIndex) || props.item.key);

watch(
  () => props.item.key,
  (key, previousKey) => {
    if (!key || key === previousKey) return;
    // 虚拟列表会复用行组件：轮次身份变化时立即刷新工具投影批次；
    // 批次/条目的展开状态由 MessageTimelineBlocks 随 identityKey 自行复位。
    batchWorkflowItems();
  },
  { immediate: true }
);
</script>

<style scoped>
.timeline-live-tail{display:block;box-sizing:border-box;margin:0;padding:6px 24px;max-height:160px;overflow:auto;white-space:pre-wrap;overflow-wrap:anywhere;}
.timeline-assistant {
  display: flex;
  flex-direction: column;
  gap: 0;
  width: 100%;
  min-width: 0;
}

/* 回退分支（问候语、无投影块的旧行）自己就是正文块，度量与
   MessageTimelineBlocks 的 `.timeline-body-block` 保持一致：全宽、无气泡、
   左右 24px、上下 6px、hover 底 45% 透明。少了这一段，问候语会贴到
   视口左缘（§7 让视口左右内边距归 0，缩进全靠每一行自承担）。 */
.timeline-body-block {
  position: relative;
  width: 100%;
  min-width: 0;
  padding: 6px 24px;
  color: var(--mz-text, #1f2329);
  font-size: calc(14px * var(--messenger-font-scale, 1));
  line-height: 1.7;
  transition: background-color 0.12s ease;
}

.timeline-body-block:hover {
  background: var(--mz-timeline-hover, rgba(246, 245, 243, 0.45));
}

/* 轮次统计行：高 22px、间距 12px、图标 12px + 数值 11px muted（见 MessageStats 的
   `.messenger-message-stats`），右侧为「分叉 / 复制」图标按钮 22×22 圆角 6。 */
.timeline-body-footer {
  display: flex;
  align-items: center;
  gap: 12px;
  box-sizing: border-box;
  width: 100%;
  min-width: 0;
  height: 22px;
  padding: 0 24px;
}

.timeline-body-footer-gap {
  flex: 1 1 auto;
  min-width: 0;
}

.timeline-body-footer :deep(.messenger-message-stats) {
  flex: 0 1 auto;
  min-width: 0;
  margin: 0;
  gap: 0 12px;
  flex-wrap: nowrap;
  overflow: hidden;
  font-size: 11px;
  color: var(--mz-text-muted, #8a8f99);
}

.timeline-body-footer :deep(.messenger-message-stat) {
  min-width: 0;
  gap: 5px;
  white-space: nowrap;
}

.timeline-body-footer :deep(.messenger-message-stat-icon) {
  width: 12px;
  min-width: 12px;
  font-size: 11px;
}

.timeline-body-footer :deep(.messenger-message-stat-value) {
  color: var(--mz-text-muted, #8a8f99);
}

.timeline-body-footer :deep(.messenger-message-stat.is-status) {
  padding: 0 8px;
  line-height: 18px;
  color: var(--mz-text-muted, #8a8f99);
}

.timeline-body-footer :deep(.messenger-message-stat.is-status .messenger-message-stat-value) {
  color: currentColor;
}

/* 轮次操作：仅图标 22×22（去掉文字标签），hover 才显形。 */
.timeline-body-action {
  flex: 0 0 auto;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  box-sizing: border-box;
  width: 22px;
  height: 22px;
  padding: 0;
  border: 0;
  border-radius: 6px;
  background: transparent;
  color: var(--mz-text-muted, #8a8f99);
  font-size: 11px;
  line-height: 1;
  cursor: pointer;
  opacity: 0;
  transition: opacity 0.16s ease, background-color 0.16s ease;
}

.timeline-assistant:hover .timeline-body-action,
.timeline-body-footer:focus-within .timeline-body-action {
  opacity: 1;
}

.timeline-body-action:hover:not(:disabled) {
  background: var(--mz-timeline-hover, #f6f5f3);
  color: var(--mz-text-secondary, #3d3d3d);
}

.timeline-body-action:disabled {
  cursor: wait;
}

.timeline-body-footer :deep(.messenger-message-footer-copy.timeline-body-icon-action) {
  width: 22px;
  height: 22px;
  border: 0;
  border-radius: 6px;
  background: transparent;
  color: var(--mz-text-muted, #8a8f99);
}

.timeline-body-footer :deep(.messenger-message-footer-copy.timeline-body-icon-action:hover) {
  background: var(--mz-timeline-hover, #f6f5f3);
  color: var(--mz-text-secondary, #3d3d3d);
}

/* 问候语：桌面端 BodyBlock 的等价物——全宽文本、无气泡、无头像。 */
.timeline-greeting {
  display: flex;
  align-items: flex-start;
  gap: 10px;
}

/* 图标与首行文字中线对齐：一行文字是 14px × 1.7 行高，40px 的图标高出部分
   用负外边距上溢，换行时仍停在首行（与桌面版 ChatGreeting 同口径）。 */
.timeline-greeting-mark {
  flex: 0 0 auto;
  width: 40px;
  height: 40px;
  margin-top: calc((1.7 * 14px * var(--messenger-font-scale, 1) - 40px) / 2);
  object-fit: contain;
  /* 使用浏览器默认平滑插值；高分屏由 srcset 提供对应密度的独立重采样素材。 */
  image-rendering: auto;
  pointer-events: none;
  user-select: none;
}

.timeline-greeting-text {
  flex: 1 1 auto;
  min-width: 0;
  color: var(--mz-text, #1f2329);
  font-size: calc(14px * var(--messenger-font-scale, 1));
  line-height: 1.7;
}

.timeline-greeting-preview {
  flex: 0 0 auto;
  width: 22px;
  height: 22px;
  padding: 0;
  border: 0;
  border-radius: 6px;
  background: transparent;
  color: var(--mz-text-muted, #8a8f99);
  font-size: 11px;
  cursor: pointer;
}

.timeline-greeting-preview:hover {
  background: var(--mz-timeline-hover, #f6f5f3);
  color: var(--mz-text-secondary, #3d3d3d);
}

</style>
