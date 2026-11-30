import { normalizeChatDurationSeconds, normalizeChatTimestampMs } from './chatTiming';
import { tokenUsageDetails } from './tokenUsageDetails';
import { continuesRecoveryOnModelRequest, isChatRetryEventType, isModelRecoveryReason } from '@/realtime/chat/chatRetryState';
import { resolveAssistantFailureNotice } from './assistantFailureNotice';
import {
  hasAssistantPendingQuestion,
  hasAssistantWaitingForCurrentOutput,
  isAssistantMessageRunning,
  normalizeAssistantMessageRuntimeState
} from './assistantMessageRuntime';
import { isCompactionRunningFromWorkflowItems } from './chatCompactionWorkflow';
import { shouldDisplayTransientRetry } from './retryVisibility';
import { hasActiveSubagentItems } from './subagentRuntime';
import { readQueueSchedulingState } from './queueScheduling';
import { formatCompactCount } from './compactNumber';

export type MessageStatsEntry = {
  key: string;
  label: string;
  value: string;
  kind?: 'status' | 'metric';
  tone?: 'running' | 'warning' | 'success' | 'error' | 'muted';
  live?: boolean;
  iconClass?: string;
  hint?: string;
};

type TranslateFn = (key: string, params?: Record<string, unknown>) => string;
type WorkflowItemLike = Record<string, any>;
type MessageLike = Record<string, any>;

/**
 * 耗时一律取整到秒：运行中的秒表逐秒推进，带小数的数字每 0.1 秒跳一次反而看不清。
 * 单位按量级取最大可用单位（秒 / 分 / 时）。
 */
export const formatDurationSeconds = (seconds: number): string => {
  const total = Math.max(0, Math.round(seconds));
  const minutes = Math.floor(total / 60);
  const hours = Math.floor(minutes / 60);
  const secondsPart = total % 60;
  if (hours > 0) return `${hours}h ${minutes % 60}m ${secondsPart}s`;
  if (minutes > 0) return `${minutes}m ${secondsPart}s`;
  return `${secondsPart}s`;
};

const formatDuration = (seconds: unknown): string => {
  if (seconds === null || seconds === undefined || Number.isNaN(Number(seconds))) return '-';
  const value = Number(seconds);
  if (!Number.isFinite(value) || value < 0) return '-';
  return formatDurationSeconds(value);
};

const formatCount = (value: unknown): string => {
  if (value === null || value === undefined) return '--';
  const parsed = Number.parseInt(String(value), 10);
  if (!Number.isFinite(parsed) || parsed < 0) return '--';
  return formatCompactCount(parsed);
};

const formatSpeed = (value: unknown): string => {
  if (value === null || value === undefined) return '-';
  const parsed = Number(value);
  if (!Number.isFinite(parsed) || parsed <= 0) return '-';
  // 速度单位统一用 t/s：气泡底部越短越好读。
  return `${parsed.toFixed(1)} t/s`;
};

const formatCompactElapsed = (milliseconds: number): string => {
  if (!Number.isFinite(milliseconds) || milliseconds <= 0) return '';
  const totalSeconds = Math.max(1, Math.round(milliseconds / 1000));
  if (totalSeconds < 60) return `${totalSeconds}s`;
  const minutes = Math.floor(totalSeconds / 60);
  const seconds = totalSeconds % 60;
  if (minutes < 60) {
    return seconds > 0 ? `${minutes}m ${seconds}s` : `${minutes}m`;
  }
  const hours = Math.floor(minutes / 60);
  const restMinutes = minutes % 60;
  return restMinutes > 0 ? `${hours}h ${restMinutes}m` : `${hours}h`;
};

/**
 * `wait_ahead` is the user-facing rank: queued turns ahead plus the execution
 * slots they wait behind. `queue_ahead` alone is 0 for the first capacity
 * waiter, which used to make "queued · 0 ahead" lie about a full server;
 * `active_ahead` is the older frame's occupied-slot count. The rank kind wins
 * over the source: a hydrated item carries `queue_ahead` while only its detail
 * still has `wait_ahead`.
 */
const QUEUE_AHEAD_KEYS = [
  ['wait_ahead', 'waitAhead', 'active_wait_ahead', 'activeWaitAhead'],
  ['active_ahead', 'activeAhead'],
  ['queue_ahead', 'queueAhead'],
] as const;

const pickQueueAhead = (
  sources: Array<Record<string, any> | null | undefined>
): number | null => {
  for (const keys of QUEUE_AHEAD_KEYS) {
    for (const source of sources) {
      if (!source) continue;
      for (const key of keys) {
        const parsed = Number.parseInt(String(source[key] ?? ''), 10);
        if (Number.isFinite(parsed) && parsed >= 0) {
          return parsed;
        }
      }
    }
  }
  return null;
};

const resolveQueueAheadCount = (item: WorkflowItemLike | null | undefined): number | null => {
  if (!item) return null;
  const eventType = normalizeWorkflowEventType(item.eventType ?? item.event);
  if (eventType === 'queue_start') return null;
  const detail =
    typeof item.detail === 'string'
      ? (() => {
          try {
            return JSON.parse(item.detail);
          } catch {
            return null;
          }
        })()
      : item.detail && typeof item.detail === 'object'
        ? item.detail
        : null;
  return pickQueueAhead([item, detail, detail?.data]);
};

/**
 * The rank is also written to the turn control record (`queued_input`), which
 * is what a reloaded thread, a second device or a row that arrives before the
 * placeholder bubble reads back. Without it those paths could only say
 * "queued" no matter what the live queue frame carried.
 */
export const resolveMessageQueueAhead = (
  message: Record<string, any> | null | undefined
): number | null => {
  if (!message) return null;
  return pickQueueAhead([
    message.queued_input ?? message.queuedInput,
    message.queue_wait ?? message.queueWait
  ]);
};

const normalizeSpeed = (speed: number): number | null => {
  if (!Number.isFinite(speed) || speed <= 0) return null;
  // 10k t/s 已经超过任何可解释的单流式解码速度；超过一律视为网关把整段
  // 响应缓冲后一次性下发造成的伪测量。
  if (speed > 10_000) return null;
  return speed;
};
const MIN_DECODE_MEASUREMENT_SECONDS = 0.02;

const parsePositiveInteger = (value: unknown): number | null => {
  const parsed = Number.parseInt(String(value ?? ''), 10);
  return Number.isFinite(parsed) && parsed > 0 ? parsed : null;
};

const isMeaningfulConsumedTokens = (value: number | null): value is number =>
  value !== null && Number.isFinite(value) && value > 1;

const resolveUsageConsumedTokens = (value: unknown): number | null => {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return null;
  const record = value as Record<string, any>;
  return (
    parsePositiveInteger(record.total ?? record.total_tokens ?? record.totalTokens) ??
    parsePositiveInteger(record.input ?? record.input_tokens ?? record.inputTokens)
  );
};

const resolveQuotaConsumedValue = (value: unknown): number | null => {
  if (!value || typeof value !== 'object' || Array.isArray(value)) {
    return parsePositiveInteger(value);
  }
  const record = value as Record<string, any>;
  return (
    parsePositiveInteger(
      record.request_consumed_tokens ??
        record.requestConsumedTokens ??
        record.consumed_tokens ??
        record.consumedTokens ??
        record.consumed ??
        record.used ??
        record.count
    ) ?? null
  );
};

const resolveExplicitConsumedTokens = (source: Record<string, any> | null | undefined): number | null => {
  if (!source || typeof source !== 'object') return null;
  return (
    parsePositiveInteger(
      source.request_consumed_tokens ??
        source.requestConsumedTokens ??
        source.consumed_tokens ??
        source.consumedTokens
    ) ??
    resolveQuotaConsumedValue(source.quotaConsumed ?? source.quota_consumed ?? source.quota)
  );
};

const resolveRoundConsumedTokens = (source: Record<string, any> | null | undefined): number | null => {
  if (!source || typeof source !== 'object') return null;
  const roundUsage =
    source.roundUsage ??
    source.round_usage ??
    source.round_usage_total ??
    source.billedUsage ??
    source.billed_usage;
  return (
    resolveQuotaConsumedValue(roundUsage) ??
    resolveUsageConsumedTokens(roundUsage) ??
    parsePositiveInteger(roundUsage)
  );
};

const resolvePartialConsumedTokens = (source: Record<string, any> | null | undefined): number | null => {
  if (!source || typeof source !== 'object') return null;
  return parsePositiveInteger(
    source.partialQuotaConsumed ??
      source.partial_quota_consumed ??
      source.partialConsumedTokens ??
      source.partial_consumed_tokens
  );
};

const resolveAssistantTurnConsumedTokens = (
  message: MessageLike,
  allMessages?: MessageLike[] | null
): number | null => {
  if (!Array.isArray(allMessages) || allMessages.length === 0) return null;
  const currentIndex = resolveMessageIndex(message, allMessages);
  if (currentIndex < 0) return null;
  let start = currentIndex;
  while (start > 0) {
    const previous = allMessages[start - 1];
    if (previous?.role === 'user') break;
    start -= 1;
  }
  let end = currentIndex + 1;
  while (end < allMessages.length) {
    const next = allMessages[end];
    if (next?.role === 'user') break;
    end += 1;
  }
  let total = 0;
  let found = false;
  for (let index = start; index < end; index += 1) {
    const candidate = allMessages[index];
    if (!candidate || candidate.role !== 'assistant' || candidate.isGreeting) continue;
    const consumed =
      resolveExplicitConsumedTokens(candidate?.stats as Record<string, any> | null | undefined) ??
      resolveExplicitConsumedTokens(candidate);
    if (!isMeaningfulConsumedTokens(consumed)) continue;
    total = Math.max(total, consumed);
    found = true;
  }
  return found ? total : null;
};

const resolveAssistantConsumedTokens = (
  message: MessageLike,
  allMessages?: MessageLike[] | null
): number | null => {
  const stats =
    message?.stats && typeof message.stats === 'object'
      ? (message.stats as Record<string, any>)
      : null;
  const aggregatedTurnConsumedTokens = resolveAssistantTurnConsumedTokens(message, allMessages);
  const directConsumedTokens =
    resolveExplicitConsumedTokens(stats) ?? resolveExplicitConsumedTokens(message);
  const fallbackConsumedTokens =
    resolveRoundConsumedTokens(stats) ??
    resolveRoundConsumedTokens(message) ??
    resolvePartialConsumedTokens(stats) ??
    resolvePartialConsumedTokens(message);
  const explicitConsumedTokens = aggregatedTurnConsumedTokens ?? directConsumedTokens;
  if (isMeaningfulConsumedTokens(explicitConsumedTokens)) {
    return explicitConsumedTokens;
  }
  if (isMeaningfulConsumedTokens(fallbackConsumedTokens)) {
    return fallbackConsumedTokens;
  }
  return null;
};

export const sumConversationConsumedTokens = (messages: MessageLike[] | null | undefined): number => {
  if (!Array.isArray(messages) || messages.length === 0) {
    return 0;
  }
  let userTurnIndex = 0;
  const turnConsumed = new Map<number, number>();
  messages.forEach((message) => {
    if (!message || message.isGreeting) {
      return;
    }
    if (message.role === 'user') {
      userTurnIndex += 1;
      return;
    }
    if (message.role !== 'assistant') {
      return;
    }
    const consumed = resolveAssistantConsumedTokens(message);
    if (consumed === null || consumed <= 0) {
      return;
    }
    const previous = turnConsumed.get(userTurnIndex) ?? 0;
    if (consumed > previous) {
      turnConsumed.set(userTurnIndex, consumed);
    }
  });
  let total = 0;
  turnConsumed.forEach((value) => {
    total += value;
  });
  return total;
};

const normalizeDurationSeconds = (value: unknown): number | null => {
  return normalizeChatDurationSeconds(value);
};

const resolveDurationSeconds = (stats: Record<string, any>): number | null => {
  const interaction = normalizeDurationSeconds(
    stats?.interaction_duration_s ??
      stats?.interactionDurationS ??
      stats?.interactionDuration ??
      stats?.duration_s ??
      stats?.elapsed_s
  );
  if (interaction !== null) return interaction;
  // Persisted history stores turn aggregates, while live events often carry
  // per-model-round values. Prefer aggregates so a page reload keeps duration.
  const prefill = normalizeDurationSeconds(
    stats?.prefill_duration_total_s ?? stats?.prefill_duration_s
  );
  const decode = normalizeDurationSeconds(
    stats?.decode_duration_total_s ?? stats?.decode_duration_s
  );
  if (prefill === null && decode === null) return null;
  return (prefill ?? 0) + (decode ?? 0);
};

/** 过程条右侧的总耗时：只取本轮 interaction duration，无值时返回空串。 */
/** 本轮总耗时的数值口径；无统计时返回 null。 */
export const resolveAssistantTurnSeconds = (
  message: Record<string, any> | null | undefined
): number | null => {
  if (!message || message.role !== 'assistant' || message.isGreeting) return null;
  const stats = message.stats && typeof message.stats === 'object' ? message.stats : null;
  if (!stats) return null;
  const seconds = resolveDurationSeconds(stats);
  if (seconds === null || !Number.isFinite(seconds) || seconds <= 0) return null;
  return seconds;
};

export const resolveAssistantTurnDurationLabel = (
  message: Record<string, any> | null | undefined
): string => {
  const seconds = resolveAssistantTurnSeconds(message);
  return seconds === null ? '' : formatDurationSeconds(seconds);
};

const resolveTokenSpeed = (stats: Record<string, any>): number | null => {
  // A bubble represents one user round.  When several model requests happen
  // in that round (for example tool/reasoning continuations), the durable
  // aggregate is the only speed that describes the whole bubble: total
  // measured output tokens divided by total measured decode time.  Prefer it
  // whenever at least one decode round was measured.
  const aggregateRounds = Number(
    stats?.avg_model_round_speed_rounds ?? stats?.avgModelRoundSpeedRounds
  );
  const aggregateSpeed = normalizeSpeed(Number(
    stats?.avg_model_round_speed_tps ??
      stats?.avg_model_round_decode_speed_tps ??
      stats?.avgModelRoundSpeedTps ??
      stats?.avgModelRoundDecodeSpeedTps
  ));
  const aggregateDuration = normalizeDurationSeconds(
    stats?.decode_duration_total_s ??
      stats?.decodeDurationTotalS ??
      stats?.decode_duration_s ??
      stats?.visible_decode_duration_s
  );
  if (
    aggregateSpeed !== null &&
    Number.isFinite(aggregateRounds) &&
    aggregateRounds > 0 &&
    aggregateDuration !== null &&
    aggregateDuration >= MIN_DECODE_MEASUREMENT_SECONDS
  ) {
    return aggregateSpeed;
  }

  // Tool/reasoning rounds often have no visible prose. A false visible-body
  // flag only rules out a body-derived estimate; it must not hide the durable
  // decode timing recorded for the round itself.
  const visibleMeasured = stats?.visible_decode_measured ?? stats?.visibleDecodeMeasured;
  const visibleSpeed = normalizeSpeed(Number(
    stats?.visible_decode_speed_tps ?? stats?.visibleDecodeSpeedTps
  ));
  const visibleDuration = normalizeDurationSeconds(
    stats?.visible_decode_duration_s ?? stats?.visibleDecodeDurationS
  );
  if (
    visibleSpeed !== null &&
    visibleMeasured !== false &&
    visibleDuration !== null &&
    visibleDuration >= MIN_DECODE_MEASUREMENT_SECONDS
  ) {
    return visibleSpeed;
  }
  const decodeSpeed = normalizeSpeed(Number(
    stats?.decode_speed_tps ?? stats?.decodeSpeedTps
  ));
  const decodeDuration = normalizeDurationSeconds(
    stats?.decode_duration_s ?? stats?.decodeDurationS
  );
  if (
    decodeSpeed !== null &&
    decodeDuration !== null &&
    decodeDuration >= MIN_DECODE_MEASUREMENT_SECONDS
  ) {
    return decodeSpeed;
  }
  // `decode_output_tokens` may include reasoning/tool output. It is safe as a
  // fallback only when stream timing confirms visible body characters.
  const timing = stats?.stream_timing && typeof stats.stream_timing === 'object'
    ? stats.stream_timing
    : null;
  // A persisted visible metric is authoritative. When the provider could not
  // measure the final visible response, do not combine its token count with a
  // legacy duration from an earlier tool/model round.
  const hasVisibleTokenMetric = Object.prototype.hasOwnProperty.call(stats || {}, 'visible_decode_tokens') ||
    Object.prototype.hasOwnProperty.call(stats || {}, 'visibleDecodeTokens') ||
    Object.prototype.hasOwnProperty.call(stats || {}, 'visible_decode_duration_s') ||
    Object.prototype.hasOwnProperty.call(stats || {}, 'visibleDecodeDurationS');
  const visibleChars = Number(timing?.content_delta_chars ?? timing?.contentDeltaChars);
  const reasoningChars = Number(timing?.reasoning_delta_chars ?? timing?.reasoningDeltaChars);
  const tokens = Number(
    (visibleMeasured === false
      ? stats?.decode_output_tokens ?? stats?.decodeOutputTokens ?? stats?.decode_tokens ?? stats?.decodeTokens
      : stats?.visible_decode_tokens ?? stats?.visibleDecodeTokens) ??
      ((Number.isFinite(visibleChars) && visibleChars > 0 &&
        (!Number.isFinite(reasoningChars) || reasoningChars <= 0)) ||
        (!Number.isFinite(visibleChars) && !Number.isFinite(reasoningChars))
        ? stats?.decode_output_tokens ?? stats?.decodeOutputTokens ??
          stats?.decode_tokens ?? stats?.decodeTokens
        : undefined)
  );
  const durationSeconds = Number(
    (visibleMeasured === false ? undefined : stats?.visible_decode_duration_s ?? stats?.visibleDecodeDurationS) ??
      (hasVisibleTokenMetric && visibleMeasured !== false ? undefined : stats?.decode_duration_s ?? stats?.decodeDurationS)
  );
  const timingMs = Number(timing?.content_decode_ms ?? timing?.decode_ms);
  const durationMs = Number.isFinite(durationSeconds) && durationSeconds > 0
    ? durationSeconds * 1000
    : timingMs;
  if (Number.isFinite(tokens) && tokens > 0 && Number.isFinite(durationMs) && durationMs > 0) {
    if (durationMs < MIN_DECODE_MEASUREMENT_SECONDS * 1000) return null;
    return normalizeSpeed(tokens / (durationMs / 1000));
  }
  return null;
};

const resolveCreditsConsumed = (source: Record<string, any> | null | undefined): number | null => {
  if (!source || typeof source !== 'object') return null;
  // The bubble's quota metric is the admitted model-request count.  The
  // account debit field is intentionally allowed to be zero for exempt or
  // internal requests, so it must not hide a persisted request total.
  const requestCandidates = [
    source.model_request_count,
    source.modelRequestCount,
    source.turn_request_count,
    source.turnRequestCount
  ]
    .map((value) => Number(value))
    .filter((value) => Number.isFinite(value) && value >= 0);
  if (requestCandidates.length > 0) {
    return Math.trunc(Math.max(...requestCandidates));
  }
  const accountValue = source.account_credits_consumed ?? source.accountCreditsConsumed;
  if (accountValue !== undefined && accountValue !== null && accountValue !== '') {
    const parsed = Number(accountValue);
    return Number.isFinite(parsed) && parsed >= 0 ? Math.trunc(parsed) : null;
  }
  const explicitCandidates = [
    source.creditsConsumed,
    source.credits_consumed,
    source.turn_quota_used,
    source.turnQuotaUsed,
    source.consumed,
    source.count
  ]
    .map((value) => Number(value))
    .filter((value) => Number.isFinite(value) && value >= 0);
  if (explicitCandidates.length > 0 && Math.max(...explicitCandidates) > 0) {
    return Math.trunc(Math.max(...explicitCandidates));
  }
  const legacyUsage = Number(
    source.quotaConsumed ?? source.quota_consumed ?? source.request_consumed_tokens
  );
  if (requestCandidates.length > 0 && Math.max(...requestCandidates) > 0 &&
      Number.isFinite(legacyUsage) && legacyUsage > 0) {
    return Math.trunc(Math.max(...requestCandidates));
  }
  return explicitCandidates.length > 0 ? Math.trunc(Math.max(...explicitCandidates)) : null;
};

const resolveAssistantCreditsConsumed = (
  message: MessageLike,
  allMessages?: MessageLike[] | null
): number | null => {
  const direct = resolveCreditsConsumed(message?.stats) ?? resolveCreditsConsumed(message);
  if (!Array.isArray(allMessages)) return direct;
  const index = resolveMessageIndex(message, allMessages);
  if (index < 0) return direct;
  let result = direct;
  for (let cursor = index; cursor >= 0 && allMessages[cursor]?.role !== 'user'; cursor -= 1) {
    const value = resolveCreditsConsumed(allMessages[cursor]?.stats) ?? resolveCreditsConsumed(allMessages[cursor]);
    if (value !== null) result = result === null ? value : Math.max(result, value);
  }
  return result;
};

const hasAssistantVisibleOutput = (message: Record<string, any>): boolean =>
  Boolean(String(message?.content || '').trim()) || Boolean(String(message?.reasoning || '').trim());

const normalizeWorkflowEventType = (value: unknown): string => String(value || '').trim().toLowerCase();
const normalizeWorkflowStatus = (value: unknown): string => String(value || '').trim().toLowerCase();

const isAssistantExplicitlyQueued = (message: Record<string, any> | null | undefined): boolean => {
  if (!message || message.role !== 'assistant' || hasAssistantVisibleOutput(message)) return false;
  const status = normalizeWorkflowStatus(
    message.runtime_status ??
      message.runtimeStatus ??
      message.status ??
      message.state
  );
  return status === 'queued';
};

const ACTIVE_WORKFLOW_STATUSES = new Set(['loading', 'pending', 'running', 'streaming']);

const isToolWorkflowItem = (item: WorkflowItemLike): boolean => {
  if (!item || typeof item !== 'object') return false;
  if (item?.isTool) return true;
  const eventType = normalizeWorkflowEventType(item?.eventType ?? item?.event);
  if (!eventType) return false;
  return (
    eventType.startsWith('tool_') ||
    eventType.startsWith('subagent_') ||
    eventType.startsWith('team_') ||
    eventType.startsWith('command_session_')
  );
};

const isModelOutputWorkflowItem = (item: WorkflowItemLike): boolean => {
  if (!item || typeof item !== 'object') return false;
  if (item?.isModelOutput) return true;
  return normalizeWorkflowEventType(item?.eventType ?? item?.event) === 'llm_output';
};

const buildRetryStatusValue = (
  message: Record<string, any>,
  retryItem: WorkflowItemLike | null,
  t: TranslateFn,
  nowMs = Date.now()
): string => {
  const reason = message?.retry_reason ?? retryItem?.retryReason;
  const parts = [t(
    reason === 'empty_final_answer_reroute' ? 'messenger.messageStatus.emptyOutputRetrying'
      : isModelRecoveryReason(reason) ? 'messenger.messageStatus.toolCallRetrying'
        : 'messenger.messageStatus.retrying'
  )];
  const attempt = parsePositiveInteger(retryItem?.attempt ?? message?.retry_attempt ?? message?.retryAttempt);
  const maxAttempts = parsePositiveInteger(
    retryItem?.maxAttempts ?? message?.retry_max_attempts ?? message?.retryMaxAttempts
  );
  if (attempt && maxAttempts) {
    parts.push(t('messenger.messageStatus.retryAttemptCompact', { attempt, maxAttempts }));
  } else if (attempt) {
    parts.push(t('messenger.messageStatus.retryAttemptCompactSingle', { attempt }));
  }
  const retryNextAttemptAtMs = Number(
    message?.retry_next_attempt_at_ms ?? message?.retryNextAttemptAtMs
  );
  const retryDelaySeconds = Number(
    retryItem?.delayS ?? message?.retry_delay_s ?? message?.retryDelayS
  );
  const retryDelayMs =
    Number.isFinite(retryNextAttemptAtMs) && retryNextAttemptAtMs > nowMs
      ? retryNextAttemptAtMs - nowMs
      : !(Number.isFinite(retryNextAttemptAtMs) && retryNextAttemptAtMs > 0) &&
          Number.isFinite(retryDelaySeconds) && retryDelaySeconds > 0
        ? retryDelaySeconds * 1000
        : 0;
  const retryDelayLabel = retryDelayMs > 0 ? formatCompactElapsed(retryDelayMs) : '';
  if (retryDelayLabel) {
    parts.push(t('messenger.messageStatus.retryDelayCompact', { delay: retryDelayLabel }));
    return parts.join(' · ');
  }
  const retryStartedAtMs = Number(
    message?.retry_started_at_ms ??
      message?.retryStartedAtMs ??
      message?.waiting_updated_at_ms ??
      message?.waitingUpdatedAtMs ??
      message?.stats?.interaction_start_ms
  );
  if (Number.isFinite(retryStartedAtMs) && retryStartedAtMs > 0) {
    const elapsedLabel = formatCompactElapsed(nowMs - retryStartedAtMs);
    if (elapsedLabel) {
      parts.push(t('messenger.messageStatus.retryElapsedCompact', { time: elapsedLabel }));
    }
  }
  return parts.join(' · ');
};

const findLastWorkflowItem = (
  items: WorkflowItemLike[],
  predicate: (item: WorkflowItemLike, index: number) => boolean
): { item: WorkflowItemLike | null; index: number } => {
  for (let index = items.length - 1; index >= 0; index -= 1) {
    const item = items[index];
    if (!item || typeof item !== 'object') continue;
    if (predicate(item, index)) {
      return { item, index };
    }
  }
  return { item: null, index: -1 };
};

const hasAssistantActivitySignals = (message: Record<string, any> | null | undefined): boolean => {
  if (!message || message.role !== 'assistant' || message.isGreeting) return false;
  return Boolean(
    hasAssistantPendingQuestion(message) ||
      hasAssistantWaitingForCurrentOutput(message) ||
      isAssistantMessageRunning(message) ||
      message?.resume_available ||
      message?.slow_client ||
      parsePositiveInteger(message?.retry_attempt ?? message?.retryAttempt) ||
      parsePositiveInteger(message?.retry_max_attempts ?? message?.retryMaxAttempts) ||
      Number.isFinite(Number(message?.retry_started_at_ms ?? message?.retryStartedAtMs)) ||
      Number.isFinite(Number(message?.retry_next_attempt_at_ms ?? message?.retryNextAttemptAtMs)) ||
      normalizeWorkflowStatus(message?.retry_state ?? message?.retryState) === 'retrying' ||
      (Array.isArray(message?.workflowItems) && message.workflowItems.length > 0) ||
      hasActiveSubagentItems(message?.subagents) ||
      (Array.isArray(message?.subagents) && message.subagents.length > 0) ||
      (message?.stats && typeof message.stats === 'object')
  );
};

const hasAssistantUnfinishedWaitingWindow = (
  message: Record<string, any> | null | undefined
): boolean => {
  if (!message || message.role !== 'assistant' || message.isGreeting) return false;
  if (hasAssistantPendingQuestion(message) || hasAssistantVisibleOutput(message)) return false;

  const stats = message.stats && typeof message.stats === 'object'
    ? (message.stats as Record<string, any>)
    : null;
  const waitingUpdatedAtMs = normalizeChatTimestampMs(
    message.waiting_updated_at_ms ??
      message.waitingUpdatedAtMs ??
      stats?.interaction_start_ms ??
      stats?.interactionStartMs
  );
  if (waitingUpdatedAtMs === null || waitingUpdatedAtMs <= 0) return false;

  const waitingFirstOutputAtMs = normalizeChatTimestampMs(
    message.waiting_phase_first_output_at_ms ??
      message.waitingPhaseFirstOutputAtMs ??
      message.waiting_first_output_at_ms ??
      message.waitingFirstOutputAtMs
  );
  if (waitingFirstOutputAtMs !== null && waitingFirstOutputAtMs > 0) return false;

  const interactionEndMs = normalizeChatTimestampMs(
    stats?.interaction_end_ms ??
      stats?.interactionEndMs ??
      stats?.interaction_end ??
      stats?.ended_at
  );
  if (!isAssistantMessageRunning(message) && interactionEndMs !== null && interactionEndMs >= waitingUpdatedAtMs) {
    return false;
  }

  const explicitState = normalizeAssistantMessageRuntimeState(message.state, false);
  return explicitState !== 'done' && explicitState !== 'error' && explicitState !== 'pending';
};

const resolveMessageIndex = (message: MessageLike, allMessages: MessageLike[]): number => {
  const directIndex = allMessages.lastIndexOf(message);
  if (directIndex >= 0) return directIndex;
  const role = String(message?.role || '');
  const createdAt = String(message?.created_at || '');
  const streamEventId = String(message?.stream_event_id || '');
  const streamRound = String(message?.stream_round || '');
  for (let index = allMessages.length - 1; index >= 0; index -= 1) {
    const item = allMessages[index];
    if (!item || typeof item !== 'object') continue;
    if (
      String(item?.role || '') === role &&
      String(item?.created_at || '') === createdAt &&
      String(item?.stream_event_id || '') === streamEventId &&
      String(item?.stream_round || '') === streamRound
    ) {
      return index;
    }
  }
  return -1;
};

const resolveAssistantUserRound = (
  message: MessageLike,
  allMessages?: MessageLike[] | null
): number | null => {
  if (Array.isArray(allMessages) && allMessages.length > 0) {
    const currentIndex = resolveMessageIndex(message, allMessages);
    if (currentIndex >= 0) {
      let userRound = 0;
      for (let index = 0; index <= currentIndex; index += 1) {
        if (allMessages[index]?.role === 'user') {
          userRound += 1;
        }
      }
      if (userRound > 0) {
        return userRound;
      }
    }
  }
  return parsePositiveInteger(
    message?.user_round ??
      message?.userRound ??
      message?.__runtime_user_round ??
      message?.stream_round ??
      message?.streamRound
  );
};

const buildStatusEntry = (
  value: string,
  tone: NonNullable<MessageStatsEntry['tone']>,
  live = false,
  iconClass = 'fa-solid fa-circle-info'
): MessageStatsEntry => ({
  key: 'status',
  label: '',
  value,
  kind: 'status',
  tone,
  live,
  iconClass
});

const buildMetricEntry = (
  key: string,
  label: string,
  value: string,
  iconClass: string
): MessageStatsEntry => ({
  key,
  label,
  value,
  kind: 'metric',
  iconClass
});

const resolveAssistantStatusEntry = (
  message: Record<string, any>,
  t: TranslateFn,
  allMessages?: MessageLike[] | null,
  nowMs = Date.now()
): MessageStatsEntry | null => {
  if (!hasAssistantActivitySignals(message)) return null;

  // Stopping a turn preserves its partial answer and completed tool history.
  // It is a user action, not an execution failure, so expose a terminal
  // stopped state on that same bubble before generic error classification.
  if (message.cancelled === true || ['cancelled', 'canceled', 'aborted'].includes(
    normalizeWorkflowStatus(message.runtime_status ?? message.runtimeStatus ?? message.status)
  )) {
    return buildStatusEntry(t('messenger.messageStatus.stopped'), 'muted', false, 'fa-solid fa-stop');
  }

  if (message.failed === true || message.state === 'error' || resolveAssistantFailureNotice(message, t)) {
    return buildStatusEntry(t('messenger.messageStatus.error'), 'error', false, 'fa-solid fa-triangle-exclamation');
  }

  if (hasAssistantPendingQuestion(message)) {
    return buildStatusEntry(t('messenger.messageStatus.waitingInput'), 'warning', true, 'fa-solid fa-circle-question');
  }

  const workflowItems = Array.isArray(message?.workflowItems)
    ? (message.workflowItems as WorkflowItemLike[])
    : [];
  const latestRetry = findLastWorkflowItem(
    workflowItems,
    (item) => isChatRetryEventType(item?.eventType ?? item?.event)
  );
  const latestQueue = findLastWorkflowItem(
    workflowItems,
    (item) => {
      const eventType = normalizeWorkflowEventType(item?.eventType ?? item?.event);
      return (
        eventType === 'queued' ||
        eventType === 'queue_enter' ||
        eventType === 'queue_update' ||
        eventType === 'queue_start'
      );
    }
  );
  const latestRequest = findLastWorkflowItem(
    workflowItems,
    (item) => normalizeWorkflowEventType(item?.eventType ?? item?.event) === 'llm_request'
  );
  const latestOutput = findLastWorkflowItem(
    workflowItems,
    (item) => {
      const eventType = normalizeWorkflowEventType(item?.eventType ?? item?.event);
      return eventType === 'llm_output' || eventType === 'llm_output_delta';
    }
  );
  const latestActiveTool = findLastWorkflowItem(
    workflowItems,
    (item) => {
      const status = normalizeWorkflowStatus(item?.status);
      if (!ACTIVE_WORKFLOW_STATUSES.has(status)) return false;
      return isToolWorkflowItem(item);
    }
  );
  const latestActiveModelOutput = findLastWorkflowItem(
    workflowItems,
    (item) => {
      const status = normalizeWorkflowStatus(item?.status);
      if (!ACTIVE_WORKFLOW_STATUSES.has(status)) return false;
      return isModelOutputWorkflowItem(item);
    }
  );
  const hasPersistedRetryState = Boolean(
    parsePositiveInteger(message?.retry_attempt ?? message?.retryAttempt) ||
      parsePositiveInteger(message?.retry_max_attempts ?? message?.retryMaxAttempts) ||
      Number.isFinite(Number(message?.retry_started_at_ms ?? message?.retryStartedAtMs)) ||
      Number.isFinite(Number(message?.retry_next_attempt_at_ms ?? message?.retryNextAttemptAtMs)) ||
      normalizeWorkflowStatus(message?.retry_state ?? message?.retryState) === 'retrying'
  );
  const retryReason = message?.retry_reason ?? latestRetry.item?.retryReason;
  const shouldShowRetryState = isModelRecoveryReason(retryReason) || shouldDisplayTransientRetry(
    {
      retry_attempt: message?.retry_attempt ?? message?.retryAttempt ?? latestRetry.item?.attempt,
      retry_started_at_ms: message?.retry_started_at_ms ?? message?.retryStartedAtMs
    },
    nowMs
  );
  if (message?.resume_available && !isAssistantMessageRunning(message)) {
    return buildStatusEntry(t('messenger.messageStatus.resumable'), 'warning', false, 'fa-solid fa-rotate-right');
  }
  if (
    isAssistantMessageRunning(message) &&
    shouldShowRetryState &&
    (hasPersistedRetryState || ACTIVE_WORKFLOW_STATUSES.has(normalizeWorkflowStatus(latestRetry.item?.status))) &&
    (
      (latestRetry.index >= 0 &&
        latestRetry.index >= latestOutput.index &&
        (latestRetry.index >= latestRequest.index ||
          continuesRecoveryOnModelRequest(message?.retry_reason)))
      || (
        hasPersistedRetryState &&
        latestOutput.index < 0 &&
        latestActiveTool.index < 0 &&
        latestRequest.index < latestRetry.index
      )
    )
  ) {
    return buildStatusEntry(
      message?.retry_state === 'exhausted'
        ? t('messenger.messageStatus.retryExhausted')
        : buildRetryStatusValue(message, latestRetry.item, t, nowMs),
      'warning',
      true,
      'fa-solid fa-plug-circle-bolt'
    );
  }
  if (message?.slow_client && !hasAssistantVisibleOutput(message)) {
    return buildStatusEntry(
      buildRetryStatusValue(message, latestRetry.item, t, nowMs),
      'warning',
      true,
      'fa-solid fa-plug-circle-bolt'
    );
  }
  if (isAssistantExplicitlyQueued(message)) {
    const scheduling = readQueueSchedulingState(latestQueue.item?.detail);
    if (scheduling === 'pausing' || scheduling === 'suspended') {
      return buildStatusEntry(t(scheduling === 'pausing' ? 'chat.waiting.queuePausingTitle' : 'chat.waiting.queueSuspendedTitle'), 'muted', true, 'fa-solid fa-clock');
    }
    const queueAhead = resolveQueueAheadCount(latestQueue.item) ?? resolveMessageQueueAhead(message);
    const queuedLabel =
      queueAhead !== null
        ? t('messenger.messageStatus.queuedAhead', { count: queueAhead })
        : t('messenger.messageStatus.queued');
    return buildStatusEntry(queuedLabel, 'muted', true, 'fa-solid fa-clock');
  }
  if (latestQueue.index >= 0 && latestQueue.index >= latestRequest.index && latestQueue.index >= latestOutput.index && latestQueue.item?.eventType !== 'queue_start') {
    const queueAhead = resolveQueueAheadCount(latestQueue.item) ?? resolveMessageQueueAhead(message);
    const queuedLabel =
      queueAhead !== null
        ? t('messenger.messageStatus.queuedAhead', { count: queueAhead })
        : t('messenger.messageStatus.queued');
    return buildStatusEntry(queuedLabel, 'muted', true, 'fa-solid fa-clock');
  }
  if (isCompactionRunningFromWorkflowItems(message?.workflowItems)) {
    return buildStatusEntry(t('messenger.messageStatus.compacting'), 'warning', true, 'fa-solid fa-compress');
  }
  if (hasActiveSubagentItems(message?.subagents)) {
    return buildStatusEntry(t('messenger.messageStatus.subagentRunning'), 'running', true, 'fa-solid fa-diagram-project');
  }
  if (latestActiveTool.index >= 0 && latestActiveTool.index >= latestOutput.index) {
    return buildStatusEntry(t('messenger.messageStatus.toolRunning'), 'running', true, 'fa-solid fa-screwdriver-wrench');
  }
  if (hasAssistantWaitingForCurrentOutput(message)) {
    return buildStatusEntry(t('messenger.messageStatus.requesting'), 'running', true, 'fa-solid fa-paper-plane');
  }
  if (isAssistantMessageRunning(message)) {
    if (latestActiveModelOutput.index >= 0 || message?.reasoningStreaming) {
      return buildStatusEntry(t('messenger.messageStatus.modelOutputting'), 'running', true, 'fa-solid fa-comment-dots');
    }
    if (hasAssistantVisibleOutput(message) || latestOutput.index >= 0) {
      return buildStatusEntry(t('messenger.messageStatus.modelOutputting'), 'running', true, 'fa-solid fa-comment-dots');
    }
    if (latestRequest.index >= 0 || hasAssistantUnfinishedWaitingWindow(message)) {
      return buildStatusEntry(t('messenger.messageStatus.requesting'), 'running', true, 'fa-solid fa-paper-plane');
    }
    return buildStatusEntry(t('messenger.messageStatus.requesting'), 'running', true, 'fa-solid fa-paper-plane');
  }
  const userRound = resolveAssistantUserRound(message, allMessages);
  return buildStatusEntry(
    userRound ? t('chat.stats.userRoundStatus', { round: userRound }) : t('messenger.messageStatus.done'),
    'success',
    false,
    'fa-solid fa-hashtag'
  );
};

export const buildAssistantMessageStatsEntries = (
  message: Record<string, any> | null | undefined,
  t: TranslateFn,
  allMessages?: MessageLike[] | null,
  nowMs = Date.now()
): MessageStatsEntry[] => {
  if (!message || message.role !== 'assistant' || message.isGreeting) {
    return [];
  }
  const statusEntry = resolveAssistantStatusEntry(message, t, allMessages, nowMs);
  const stats = (message.stats || null) as Record<string, any> | null;
  if (!stats) return statusEntry ? [statusEntry] : [];
  if (
    isAssistantMessageRunning(message) ||
    hasAssistantWaitingForCurrentOutput(message) ||
    hasActiveSubagentItems(message?.subagents)
  ) {
    return statusEntry ? [statusEntry] : [];
  }
  const durationSeconds = resolveDurationSeconds(stats);
  const speed = resolveTokenSpeed(stats);
  const effectiveQuotaConsumedTokens = resolveAssistantConsumedTokens(message, allMessages);
  const effectiveCreditsConsumed = resolveAssistantCreditsConsumed(message, allMessages);
  const hasQuota =
    Number.isFinite(Number(effectiveQuotaConsumedTokens)) && Number(effectiveQuotaConsumedTokens) > 0;
  const hasDuration = Number.isFinite(Number(durationSeconds)) && Number(durationSeconds) > 0;
  const hasSpeed = Number.isFinite(Number(speed)) && Number(speed) > 0;
  const hasCredits = effectiveCreditsConsumed !== null;
  if (!hasQuota && !hasDuration && !hasSpeed && !hasCredits) {
    return statusEntry ? [statusEntry] : [];
  }
  const entries: MessageStatsEntry[] = [];
  if (statusEntry) {
    entries.push(statusEntry);
  }
  // 气泡底部只保留耗时、速度、额度与积分：上下文占用与工具次数让行更短。
  entries.push(
    buildMetricEntry('duration', t('chat.stats.duration'), formatDuration(durationSeconds), 'fa-solid fa-stopwatch'),
    buildMetricEntry('speed', t('chat.stats.speed'), formatSpeed(speed), 'fa-solid fa-gauge-high'),
    buildMetricEntry(
      'quota',
      t('chat.stats.quota'),
      formatCount(effectiveQuotaConsumedTokens),
      'fa-solid fa-bolt'
    ),
    buildMetricEntry(
      'credits',
      t('messenger.tasks.quota'),
      formatCount(effectiveCreditsConsumed),
      'fa-solid fa-coins'
    )
  );
  for (const entry of entries) {
    if (entry.key === 'quota') entry.hint = tokenUsageDetails(stats, t);
    if (entry.key === 'credits') entry.hint = t('messenger.tasks.quota');
    if (entry.key === 'speed') entry.hint = t('chat.stats.speedHint');
  }
  return entries;
};
