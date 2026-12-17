// Thread streaming pipeline v2 — deterministic projection.
// Spec: docs/聊天流式管线根治方案.md §3.1 (I4: identity is rendering) and
// §3.4 (deterministic projection replaces coalesce/score).
//
// buildChatThreadRenderableMessages is a pure function of ChatThreadState:
// the same state always produces a deep-equal projection array. Ordering is
// defined, never guessed: turns by userRound and records by registration order
// (change_seq arrival). A user turn has exactly one user slot and one
// assistant slot; model rounds are sections inside that assistant bubble.
// No scoring, no string
// pattern matching, no localeCompare.
//
// W3-I projection memoization: buildChatThreadTurnSlots caches one slot per
// root turn, keyed by the state instance plus that turn's full input
// signature. A bump that touches only one turn therefore keeps every untouched
// slot's object identity, which lets chatRuntimeRenderAdapter's O(1) identity
// skip work on the v2 path (the adapter requires a defined `structureVersion`,
// so each rebuilt slot stamps a fresh one). The projection stays a pure
// function of the state: an unchanged state yields deep-equal slots.

import type {
  ChatThreadState,
  ThreadItemState,
  ThreadTurnState
} from './chatThreadTypes';
import { composeItemText } from './chatThreadState';
import type {
  ChatRuntimeMessageProjection,
  ChatRuntimeMessageStatus,
  ChatRuntimeTimelineActivity,
  ChatRuntimeTimelineBlock,
  ChatRuntimeWorkflowItemProjection
} from './chatRuntimeTypes';
import { chatPerf } from '@/utils/chatPerf';
import { resolveModelRoundMetrics } from '@/utils/modelRoundMetrics';
import { normalizeChatPlan } from './chatPlan';
import { extractChatInquiryPanel, presentChatInquiry, type ChatInquiryPanel } from './chatInquiry';

// W4-L: guarded clock for the heavy-history metrics. `performance` is missing in
// some non-browser hosts, and the recorder is inert while capture is off.
const perfNowMs = (): number =>
  typeof performance !== 'undefined' ? performance.now() : Date.now();

// Bubble ids are namespaced so they can never collide with legacy message ids.
const USER_BUBBLE_ID_PREFIX = 'tturn:';
const ASSISTANT_BUBBLE_ID_PREFIX = 'tturn:';

// Backend thread item kinds that render as workflow cards inside the
// assistant bubble of their user turn. Everything else (terminal,
// model_call, system_message, ...) is lifecycle bookkeeping, not a card.
// Queue entries remain available to the composer projection so queue metadata
// (position/ahead) survives replay, but they are explicitly non-tool records.
const WORKFLOW_ITEM_KINDS = new Set([
  'tool_call', 'tool_result', 'question_panel', 'approval', 'plan', 'compaction', 'compacted', 'compaction_summary', 'system_message', 'queue'
]);

// User-facing visibility. 'admin' is excluded per the v2 contract;
// 'model_internal' matches the legacy snapshot behaviour (never rendered).
const HIDDEN_ITEM_VISIBILITIES = new Set(['admin', 'model_internal']);

type WorkflowItemRecord = ChatRuntimeWorkflowItemProjection;

/** Fixed page schema: executions/items cannot add another assistant field. */
export interface ChatThreadTurnSlot {
  rootTurnId: string;
  key: string;
  user: ChatRuntimeMessageProjection;
  assistant: ChatRuntimeMessageProjection;
}

type ChatThreadSlotCacheEntry = {
  signature: string;
  slot: ChatThreadTurnSlot;
};

type ChatThreadSlotCache = {
  entries: Map<string, ChatThreadSlotCacheEntry>;
  /** Previous output array, returned verbatim when nothing changed. */
  slots: ChatThreadTurnSlot[];
};

// W3-I: one slot cache per state instance. The reducer mutates the state maps in
// place, so a per-turn input signature (not object identity) decides reuse. The
// WeakMap key keeps the cache bounded to live sessions.
const turnSlotCaches = new WeakMap<ChatThreadState, ChatThreadSlotCache>();
let slotStructureVersionClock = 0;

const resolveTurnSlotCache = (state: ChatThreadState): ChatThreadSlotCache => {
  let cache = turnSlotCaches.get(state);
  if (!cache) {
    cache = { entries: new Map(), slots: [] };
    turnSlotCaches.set(state, cache);
  }
  return cache;
};

const computeChatThreadTurnSlots = (
  state: ChatThreadState | null | undefined
): ChatThreadTurnSlot[] => {
  if (!state) return [];
  // Execution turns (goal continuations) retain their own item identities,
  // but belong to the initiating user's single assistant bubble.
  const roots = new Map<string, string>();
  for (const turn of state.turns.values()) roots.set(turn.turnId, turn.rootTurnId || turn.turnId);
  for (const item of state.items.values()) {
    if (typeof item.raw.root_turn_id === 'string' && item.raw.root_turn_id) {
      roots.set(item.turnId, item.raw.root_turn_id);
    }
  }
  const itemsByTurn = bucketVisibleItemsByTurn(state, roots);
  const executions = new Map<string, ThreadTurnState[]>();
  for (const turn of state.turns.values()) {
    const root = roots.get(turn.turnId) || turn.turnId;
    const group = executions.get(root) ?? [];
    group.push(turn);
    executions.set(root, group);
  }
  const cache = resolveTurnSlotCache(state);
  const activeTurnIds = new Set<string>();
  const slots: ChatThreadTurnSlot[] = [];
  const turns = [...state.turns.values()].sort(compareTurns);
  for (const turn of turns) {
    if (roots.get(turn.turnId) !== turn.turnId) continue;
    const items = itemsByTurn.get(turn.turnId) ?? [];
    const group = executions.get(turn.turnId) ?? [turn];
    // Map insertion follows durable acceptance order, including after reload.
    const latest = group[group.length - 1];
    const active = group.find(entry => entry.status && !['completed', 'failed', 'cancelled', 'interrupted', 'rejected', 'stopped'].includes(entry.status));
    const effectiveStatus = normalizeStatus((active ?? latest).status);
    const hasVisibleExecution = items.some(item =>
      item.kind !== 'queue' && item.kind !== 'user_message' && item.kind !== 'assistant_message'
    );
    const hasAssistantOutput = items.some(item =>
      item.kind === 'assistant_message' &&
      (composeItemText(state, item.itemId, 'content').trim() || composeItemText(state, item.itemId, 'reasoning').trim())
    );
    // A withdrawn queue root may reappear in a replayed durable frame. It has
    // no execution/output of its own and must not become a ghost chat row.
    const withdrawn = group.some(member => member.stopReason === 'user_withdrew_queued_turn');
    if (withdrawn || (!hasVisibleExecution && !hasAssistantOutput && effectiveStatus === 'cancelled')) {
      activeTurnIds.add(turn.turnId);
      continue;
    }
    // Only an accepted user input owns a page slot. Orphan execution data is
    // retained by the reducer until its root input arrives; never invent a row.
    if (turn.userContent === null) continue;
    activeTurnIds.add(turn.turnId);
    const signature = buildTurnSlotSignature(state, turn, group, items);
    const cached = cache.entries.get(turn.turnId);
    if (cached && cached.signature === signature) {
      slots.push(cached.slot);
      continue;
    }
    const slot = buildTurnSlot(state, { ...turn, status: (active ?? latest).status }, items);
    // The adapter's O(1) identity skip needs a defined `structureVersion`; stamp
    // one per rebuild so an untouched (reused) slot keeps its old version and a
    // changed slot is never skipped.
    const structureVersion = ++slotStructureVersionClock;
    slot.user.structureVersion = structureVersion;
    slot.assistant.structureVersion = structureVersion;
    cache.entries.set(turn.turnId, { signature, slot });
    slots.push(slot);
  }
  // Drop slots for turns that no longer own a page row.
  for (const turnId of [...cache.entries.keys()]) {
    if (!activeTurnIds.has(turnId)) cache.entries.delete(turnId);
  }
  if (slots.length === cache.slots.length && slots.every((slot, index) => slot === cache.slots[index])) {
    return cache.slots;
  }
  cache.slots = slots;
  return slots;
};

/**
 * W4-L instrumentation seam: the projection is the main-thread cost of turning
 * thread state into renderable slots, so its wall time is recorded once per
 * call. Keeping the wrapper outside the memoized body keeps the cache identity
 * semantics untouched.
 */
export const buildChatThreadTurnSlots = (
  state: ChatThreadState | null | undefined
): ChatThreadTurnSlot[] => {
  const startedAt = perfNowMs();
  try {
    return computeChatThreadTurnSlots(state);
  } finally {
    chatPerf.recordThreadProjection(perfNowMs() - startedAt);
  }
};

/**
 * W3-I input signature: every field buildTurnSlot reads for one root turn. When
 * this string is unchanged the slot is reused verbatim, so a bump confined to
 * one turn leaves its siblings' object identity intact.
 */
const buildTurnSlotSignature = (
  state: ChatThreadState,
  turn: ThreadTurnState,
  group: ThreadTurnState[],
  items: ThreadItemState[]
): string => {
  const parts: string[] = [];
  for (const member of group) {
    parts.push([
      member.turnId,
      member.rootTurnId ?? '',
      member.userRound ?? '',
      member.status ?? '',
      member.clientMessageId ?? '',
      member.userContent ?? ''
    ].join('\u0001'));
  }
  // buildUserBubble reads the turn's user item directly, even when the item is
  // hidden from the visible bucket, so always include it.
  const userItem = state.items.get(`${turn.turnId}:user`);
  if (userItem) parts.push(describeTurnSignatureItem(state, userItem));
  for (const item of items) parts.push(describeTurnSignatureItem(state, item));
  return parts.join('\u0002');
};

const describeTurnSignatureItem = (state: ChatThreadState, item: ThreadItemState): string => {
  const head = [
    item.itemId,
    item.turnId,
    item.modelRound,
    item.kind,
    item.status,
    item.revision,
    item.role ?? '',
    item.visibility ?? '',
    item.order,
    String(item.raw?.created_seq ?? ''),
    String(item.raw?.root_turn_id ?? '')
  ].join('\u0001');
  // Assistant text can change through a tail without a revision bump. This
  // applies to both the canonical per-round item and an explicitly addressed
  // history copy: the latter may win round de-duplication when it contains the
  // fuller durable text, so it must invalidate the cached slot as well.
  if (item.kind === 'assistant_message' &&
      (item.itemId === textItemId(item.turnId, item.modelRound) || hasExplicitModelRound(item))) {
    return [head, composeItemText(state, item.itemId, 'content'), composeItemText(state, item.itemId, 'reasoning')].join('\u0001');
  }
  return head;
};

/** Compatibility view for non-page consumers; the page consumes slots directly. */
export const buildChatThreadRenderableMessages = (
  state: ChatThreadState | null | undefined
): ChatRuntimeMessageProjection[] => buildChatThreadTurnSlots(state).flatMap(slot => [slot.user, slot.assistant]);

// ---------------------------------------------------------------------------
// Turn assembly
// ---------------------------------------------------------------------------

const buildTurnSlot = (
  state: ChatThreadState,
  turn: ThreadTurnState,
  items: ThreadItemState[]
): ChatThreadTurnSlot => {
  const textItems: ThreadItemState[] = [];
  const legacyTextItems: ThreadItemState[] = [];
  const addressedHistoryItems: ThreadItemState[] = [];
  const workflows: ThreadItemState[] = [];
  for (const item of items) {
    // EventEmitter owns visible output with this stable identity. A history
    // snapshot may carry a second random assistant id; it is usable only when
    // it also carries the explicit model round needed to bind it to the stable
    // item. Otherwise it is a legacy copy of the same thought and must stay out
    // of the normal chat timeline (the expanded process endpoint owns it).
    if (item.kind === 'assistant_message' && !isCompactionSummaryAssistantItem(item)) {
      if (isStableTextItemIdentity(item)) textItems.push(item);
      else if (hasExplicitModelRound(item)) addressedHistoryItems.push(item);
      else legacyTextItems.push(item);
    } else if (WORKFLOW_ITEM_KINDS.has(item.kind) &&
      (item.kind !== 'system_message' || isCompactionSystemItem(item))) {
      workflows.push(item);
    }
  }
  // A replay can briefly contain two assistant objects for the same execution
  // round (for example the durable row and a live hand-off row).  They have
  // different storage ids but one visible identity: (turn_id, model_round).
  // Collapse that identity before building either the bubble text or timeline;
  // otherwise the normal chat area renders two identical thinking entries.
  // Keep old installs renderable when a turn contains no canonical text item
  // at all. As soon as one stable/round-addressable item exists, unaddressable
  // snapshot copies are excluded so one thought cannot be painted twice.
  // A random history row with an old/default model_round is metadata only. It
  // may participate in the visible projection when it addresses an existing
  // canonical round (the live/durable hand-off), but it must not resurrect an
  // earlier answer as a new thinking row. If no canonical rows exist, an
  // explicitly addressed history row is the only renderable fallback.
  const canonicalRounds = new Set(textItems.map(item => item.modelRound));
  const matchedHistoryItems = addressedHistoryItems.filter(item => canonicalRounds.has(item.modelRound));
  const canonicalTextItems = dedupeTextItems(
    state,
    textItems.length ? [...textItems, ...matchedHistoryItems] :
      (addressedHistoryItems.length ? addressedHistoryItems : legacyTextItems)
  );
  return {
    rootTurnId: turn.turnId,
    key: turn.clientMessageId ? `turn:client:${turn.clientMessageId}` : `turn:${turn.turnId}`,
    user: buildUserBubble(turn, state),
    assistant: buildAssistantBubble(state, turn, items, canonicalTextItems, workflows)
  };
};

/**
 * Event and history delivery can use two ids for the same canonical text
 * record while a live item is handed over to the durable row.  The `:text-N`
 * namespace is the protocol identity; random append_chat snapshot ids are
 * deliberately excluded here.
 */
const isStableTextItemIdentity = (item: ThreadItemState): boolean =>
  item.itemId === textItemId(item.turnId, item.modelRound);

const hasExplicitModelRound = (item: ThreadItemState): boolean => {
  const value = item.raw?.model_round;
  if (typeof value === 'number') return Number.isFinite(value);
  if (typeof value === 'string' && value.trim()) return Number.isFinite(Number(value));
  return false;
};

/** Collapse duplicate text objects without merging separate model rounds. */
const dedupeTextItems = (
  state: ChatThreadState,
  items: ThreadItemState[]
): ThreadItemState[] => {
  const byIdentity = new Map<string, ThreadItemState>();
  for (const item of items) {
    const identity = `${item.turnId}\u0000${item.modelRound}`;
    const current = byIdentity.get(identity);
    if (!current) {
      byIdentity.set(identity, item);
      continue;
    }
    const currentText = composeItemText(state, current.itemId, 'reasoning').length +
      composeItemText(state, current.itemId, 'content').length;
    const candidateText = composeItemText(state, item.itemId, 'reasoning').length +
      composeItemText(state, item.itemId, 'content').length;
    const currentStable = current.itemId === textItemId(current.turnId, current.modelRound);
    const candidateStable = item.itemId === textItemId(item.turnId, item.modelRound);
    if (candidateText > currentText || (candidateText === currentText && candidateStable && !currentStable)) {
      byIdentity.set(identity, item);
    }
  }
  // Preserve active status when the durable hand-off won on text length.  The
  // timeline then updates in place instead of creating a second thinking row.
  const grouped = new Map<string, ThreadItemState[]>();
  for (const item of items) {
    const identity = `${item.turnId}\u0000${item.modelRound}`;
    const group = grouped.get(identity) ?? [];
    group.push(item);
    grouped.set(identity, group);
  }
  for (const [identity, group] of grouped) {
    const selected = byIdentity.get(identity);
    if (!selected || !group.some(item => isActiveItemStatus(item.status)) || isActiveItemStatus(selected.status)) continue;
    byIdentity.set(identity, { ...selected, status: group.find(item => isActiveItemStatus(item.status))!.status });
  }
  return [...byIdentity.values()].sort((left, right) =>
    itemSeq(left) - itemSeq(right) || (left.itemId < right.itemId ? -1 : left.itemId > right.itemId ? 1 : 0)
  );
};

const bucketVisibleItemsByTurn = (
  state: ChatThreadState,
  roots: Map<string, string>
): Map<string, ThreadItemState[]> => {
  const byTurn = new Map<string, ThreadItemState[]>();
  for (const item of state.items.values()) {
    if (item.visibility !== null && HIDDEN_ITEM_VISIBILITIES.has(item.visibility)) continue;
    const root = roots.get(item.turnId) || item.turnId;
    const bucket = byTurn.get(root);
    if (bucket) bucket.push(item);
    else byTurn.set(root, [item]);
  }
  return byTurn;
};

const compareTurns = (left: ThreadTurnState, right: ThreadTurnState): number => {
  if (left.userRound === null && right.userRound !== null) return 1;
  if (left.userRound !== null && right.userRound === null) return -1;
  if (left.userRound !== null && right.userRound !== null && left.userRound !== right.userRound) {
    return left.userRound - right.userRound;
  }
  // Stable lexicographic fallback on UTF-16 code units (never localeCompare).
  return left.turnId < right.turnId ? -1 : left.turnId > right.turnId ? 1 : 0;
};

const textItemId = (turnId: string, round: number): string => `${turnId}:text-${round}`;

// ---------------------------------------------------------------------------
// Bubbles
// ---------------------------------------------------------------------------

const buildUserBubble = (
  turn: ThreadTurnState,
  state: ChatThreadState
): ChatRuntimeMessageProjection => {
  const userItem = state.items.get(`${turn.turnId}:user`) ?? null;
  const seq = userItem?.order ?? 0;
  return {
    id: `${USER_BUBBLE_ID_PREFIX}${turn.turnId}:user`,
    role: 'user',
    content: turn.userContent ?? '',
    reasoning: '',
    status: 'final',
    createdAt: String(userItem?.raw.timestamp ?? ''),
    display: { ...(userItem?.raw.attachments ? { attachments: userItem.raw.attachments } : {}), user_round: turn.userRound },
    createdSeq: seq,
    updatedSeq: seq,
    userTurnId: turn.turnId,
    modelTurnId: '',
    final: true,
    failed: false,
    cancelled: false,
    raw: {
      client_message_id: turn.clientMessageId,
      turn_id: turn.turnId,
      item_id: `${turn.turnId}:user`,
      kind: 'user_message',
      revision: userItem?.revision ?? 0,
      content: turn.userContent ?? ''
    }
  };
};

const DURABLE_SUBAGENT_TERMINAL_STATUSES = new Set([
  'aborted',
  'archived',
  'canceled',
  'cancelled',
  'closed',
  'complete',
  'completed',
  'done',
  'error',
  'failed',
  'finished',
  'idle',
  'not_found',
  'success',
  'succeeded',
  'timeout'
]);

const durableSubagentRuntime = (
  item: ThreadItemState
): Record<string, unknown> | null => {
  if (item.kind !== 'subagent_run') return null;
  const runtime = item.raw?.runtime;
  return isPlainRecord(runtime) ? runtime : null;
};

const durableSubagentKey = (
  item: ThreadItemState,
  runtime: Record<string, unknown>
): string => firstText(
  runtime.run_id,
  runtime.runId,
  runtime.session_id,
  runtime.sessionId,
  runtime.dispatch_id,
  runtime.dispatchId,
  runtime.key,
  item.itemId
);

const durableSubagentTerminal = (
  runtime: Record<string, unknown>
): boolean => {
  if (runtime.terminal === true || runtime.failed === true) return true;
  return DURABLE_SUBAGENT_TERMINAL_STATUSES.has(normalizeStatus(runtime.status));
};

const durableSubagentSequence = (item: ThreadItemState): number => {
  const created = Number(item.raw?.created_seq ?? item.raw?.createdSeq);
  return Math.max(Number.isFinite(created) && created > 0 ? created : 0, item.order);
};

/**
 * One run can publish many immutable observations (start, progress, finish).
 * Collapse them onto the newest one; a settled child stays settled even when a
 * delayed progress frame lands afterwards.
 */
const collectDurableSubagents = (
  items: ThreadItemState[]
): ChatRuntimeMessageProjection['subagents'] => {
  const selected = new Map<string, { item: ThreadItemState; runtime: Record<string, unknown> }>();
  for (const item of items) {
    const runtime = durableSubagentRuntime(item);
    if (!runtime) continue;
    const key = durableSubagentKey(item, runtime);
    const previous = selected.get(key);
    if (previous) {
      const previousTerminal = durableSubagentTerminal(previous.runtime);
      const nextTerminal = durableSubagentTerminal(runtime);
      if (previousTerminal && !nextTerminal) continue;
      const previousSeq = durableSubagentSequence(previous.item);
      const nextSeq = durableSubagentSequence(item);
      if (nextTerminal === previousTerminal && nextSeq < previousSeq) continue;
      if (nextSeq === previousSeq && item.revision < previous.item.revision) continue;
    }
    selected.set(key, { item, runtime });
  }
  return [...selected.entries()].map(([key, { item, runtime }]) => ({
    ...runtime,
    key,
    updatedSeq: item.revision,
    durable: true,
    detail: runtime,
    canTerminate: runtime.can_terminate === true,
    updated_at: typeof runtime.updated_time === 'number'
      ? new Date(runtime.updated_time * 1000).toISOString()
      : ''
  }));
};

const buildAssistantBubble = (
  state: ChatThreadState,
  turn: ThreadTurnState,
  turnItems: ThreadItemState[],
  textItems: ThreadItemState[],
  workflows: ThreadItemState[]
): ChatRuntimeMessageProjection => {
  const turnId = turn.turnId;
  const executionOrder = new Map<string, number>();
  for (const item of turnItems) {
    const order = Number(item.raw.created_seq) || item.order;
    executionOrder.set(item.turnId, Math.min(executionOrder.get(item.turnId) ?? order, order));
  }
  const compareExecutions = (a: ThreadItemState, b: ThreadItemState): number =>
    a.turnId === b.turnId ? 0 : (executionOrder.get(a.turnId) ?? 0) - (executionOrder.get(b.turnId) ?? 0);
  const orderedTextItems = textItems.slice().sort((a, b) => compareExecutions(a, b) || compareModelItems(a, b));
  const latestTextItem = orderedTextItems[orderedTextItems.length - 1] ?? null;
  // `append_chat` still records an immutable conversation-history snapshot
  // after a model round. It has no stable thread item id, so it is never a
  // bubble source. Its terminal message_stats are nevertheless authoritative
  // presentation metadata for the matching stable output item.
  const stats = resolveTurnAssistantStats(turnItems, orderedTextItems);
  const modelTurnId = `${turnId}:assistant`;
  // A user turn has one reply body. Earlier model rounds are execution
  // commentary, retained in ThreadLog rather than concatenated into the answer.
  // Do not fall back to an earlier round when the new reply has no text yet.
  const content = latestTextItem && !hasToolCalls(latestTextItem)
    ? composeItemText(state, latestTextItem.itemId, 'content')
    : '';
  const reasoning = composeTurnText(state, orderedTextItems, 'reasoning');
  // A tool lifecycle frame can arrive before it has a tool name.  Keep that
  // incomplete row out of both the compact process timeline and the shared
  // workflow renderer; either a companion assistant `tool_calls` entry or a
  // later revision will make it renderable without a fabricated label.
  // The question panel is durable workflow metadata used to reconstruct the
  // composer control. It must stay in `workflows` for resolveQuestionPanel,
  // but it is not a process/tool card: rendering it in the timeline makes the
  // inquiry appear inside the tool list and leaves the composer empty.
  // Question panels are an interaction surface owned by the composer.  Some
  // writers persist them as a dedicated `question_panel` item, while older
  // writers use a normal tool item whose function/event name is
  // `question_panel`. Keep those records available to resolveQuestionPanel,
  // but never expose them as a regular process/tool card: doing so duplicates
  // the panel in the tool list and leaves the actionable control ambiguous.
  // A plan is a durable turn item, not part of an assistant text payload. 计划面板
  // 每次发布都提交一条完整快照，同一轮因此会有多条 plan 条目：气泡只显示最新
  // 一条，历史快照留给轨迹视图，避免出现一串「计划更新」卡片。
  // The latest execution/creation identity wins independently of arrival order.
  const planItem = workflows.filter(item => item.kind === 'plan').sort((a, b) =>
    compareExecutions(a, b) || itemSeq(a) - itemSeq(b) || compareWorkflowItems(a, b)
  ).at(-1);
  const renderableWorkflows = workflows.filter((item) =>
    !isQuestionPanelWorkflowItem(item) &&
    (item.kind !== 'plan' || item === planItem) &&
    hasRenderableWorkflowIdentity(item, textItems)
  );
  const records = renderableWorkflows
    .slice()
    .sort((a, b) => compareExecutions(a, b) || compareWorkflowItems(a, b))
    .map((item) => buildWorkflowRecord(item, modelTurnId, textItems));
  const timeline = buildTurnTimeline(state, orderedTextItems, renderableWorkflows);
  const createdSeq = orderedTextItems[0]?.order ?? (workflows.length > 0 ? minItemOrder(workflows) : 0);
  const updatedSeq = Math.max(
    latestTextItem?.order ?? 0,
    workflows.length > 0 ? maxItemOrder(workflows) : 0
  );
  const resolved = resolveBubbleStatus(turn, orderedTextItems, workflows);
  const message: ChatRuntimeMessageProjection = {
    id: `${ASSISTANT_BUBBLE_ID_PREFIX}${turnId}:assistant`,
    role: 'assistant',
    content,
    reasoning,
    status: resolved.status,
    createdAt: '',
    createdSeq,
    updatedSeq,
    userTurnId: turnId,
    modelTurnId,
    final: resolved.final,
    failed: resolved.failed,
    cancelled: resolved.cancelled,
    workflowItems: records,
    timeline,
    subagents: collectDurableSubagents(turnItems),
    raw: buildAssistantBubbleRaw(turn, latestTextItem)
  };
  if (turn.userRound !== null || stats) {
    message.display = {
      ...(turn.userRound !== null ? { user_round: turn.userRound } : {}),
      ...(stats ? { stats } : {})
    };
  }
  // A plan is a durable turn item, not part of an assistant text payload.
  const plan = planItem ? normalizeChatPlan(planItem.raw) : null;
  if (plan && planItem) {
    message.display = { ...(message.display ?? {}), plan: {
      ...plan, item_id: planItem.itemId, revision: planItem.revision, created_seq: itemSeq(planItem)
    } };
  }
  // The question tool result is a workflow item, not an assistant text row.
  // In a live stream the assistant message that issued the call has no `meta`
  // yet (the durable hand-off is appended after the tool result), so looking
  // only at `latestTextItem.raw.meta.panel` makes the panel appear as a normal
  // tool entry while the composer remains empty. Resolve the bounded panel
  // from both the assistant metadata and the matching workflow payload.
  const panel = resolveQuestionPanel(turn, latestTextItem, workflows);
  const questionPanel = presentChatInquiry(panel, turn.status);
  if (questionPanel) message.display = { ...(message.display ?? {}), questionPanel };
  if (resolved.cancelled) {
    // Cancellation settles this existing bubble. Its visible partial answer,
    // tool history and performance record remain attached to the same turn.
    message.display = {
      ...(message.display ?? {}),
      stopped: true,
      stop_reason: 'user_stop'
    };
  }
  if (resolved.failed) {
    const failure = [...turnItems].reverse().find(item => item.kind === 'terminal' || item.kind === 'error');
    if (failure) {
      const error = failure.raw.error;
      const detail = typeof error === 'string' ? error : isPlainRecord(error) ? firstText(error.message, error.code) : '';
      message.display = { ...(message.display ?? {}), failureDetail: detail || firstText(failure.raw.message, failure.raw.code) };
    }
  }
  return message;
};

/**
 * The visible assistant text has one stable identity per (turn, model round).
 * Conversation-history rows use random ids, so treating them as messages
 * creates duplicate bubbles. We retain only their aggregate stats, tied to the
 * newest stable round, and merge them with the stable item's live diagnostics.
 */
const resolveTurnAssistantStats = (
  items: ThreadItemState[],
  stableTextItems: ThreadItemState[]
): Record<string, unknown> | null => {
  const latestStable = stableTextItems[stableTextItems.length - 1];
  if (!latestStable) return null;
  const direct = extractItemStats(latestStable.raw);
  let persisted: Record<string, unknown> | null = null;
  let fallbackPersisted: Record<string, unknown> | null = null;
  for (const item of items) {
    if (item === latestStable || item.kind !== 'assistant_message' || item.role !== 'assistant') continue;
    if (item.turnId !== latestStable.turnId) continue;
    const stats = extractPersistedMessageStats(item.raw);
    if (!stats) continue;
    // append_chat history rows from tool/child-agent rounds can omit
    // model_round even though they carry the authoritative terminal timing.
    // Keep that row as a fallback for generation speed, but prefer an exact
    // stable-round match when available.
    if (item.modelRound === latestStable.modelRound) persisted = stats;
    if (hasGenerationSpeed(stats)) fallbackPersisted = stats;
  }
  persisted = persisted ?? fallbackPersisted;
  if (!direct && !persisted) return null;
  return { ...(direct ?? {}), ...(persisted ?? {}) };
};

const hasGenerationSpeed = (stats: Record<string, unknown>): boolean =>
  ['visible_decode_speed_tps', 'decode_speed_tps', 'avg_model_round_speed_tps',
    'avg_model_round_decode_speed_tps'].some((key) => {
      if (stats[key] === null || stats[key] === undefined || stats[key] === '') return false;
      const value = Number(stats[key]);
      return Number.isFinite(value) && value >= 0;
    });

const extractPersistedMessageStats = (payload: Record<string, unknown>): Record<string, unknown> | null => {
  const meta = isPlainRecord(payload.meta) ? payload.meta : null;
  return isPlainRecord(meta?.message_stats) ? meta.message_stats :
    isPlainRecord(payload.message_stats) ? payload.message_stats : null;
};

const extractItemStats = (payload: Record<string, unknown>): Record<string, unknown> | null => {
  const nested = isPlainRecord(payload.stats) ? payload.stats : null;
  const persisted = extractPersistedMessageStats(payload);
  // `llm_output` owns these per-round values. Copy only known diagnostics so
  // content and lifecycle data cannot leak into the presentation stats object.
  const directKeys = [
    'usage', 'round_usage', 'decode_output_tokens', 'decode_tokens',
    'decode_duration_s', 'decode_duration_total_s', 'decode_speed_tps',
    'prefill_duration_s', 'prefill_duration_total_s', 'prefill_speed_tps',
    'interaction_duration_s', 'duration_s', 'stream_timing', 'ttft_ms',
    'visible_decode_tokens', 'visible_decode_duration_s',
    'visible_decode_speed_tps', 'visible_decode_measured',
    'avg_model_round_speed_tps', 'avg_model_round_decode_speed_tps',
    'avg_model_round_speed_rounds', 'model_request_count',
    'account_credits_consumed', 'context_occupancy_tokens',
    'prefill_tokens', 'tool_calls', 'toolCalls'
  ];
  const direct = Object.fromEntries(
    directKeys
      .filter((key) => payload[key] !== undefined)
      .map((key) => [key, payload[key]])
  );
  return nested || persisted || Object.keys(direct).length > 0
    ? { ...direct, ...(nested ?? {}), ...(persisted ?? {}) }
    : null;
};

const buildAssistantBubbleRaw = (
  turn: ThreadTurnState,
  textItem: ThreadItemState | null
): Record<string, unknown> => {
  const base: Record<string, unknown> = {
    client_message_id: turn.clientMessageId,
    turn_id: turn.turnId,
    model_round: textItem?.modelRound ?? 0
  };
  if (!textItem) return base;
  return {
    ...textItem.raw,
    ...base,
    item_id: textItem.itemId,
    turn_id: turn.turnId,
    model_round: textItem.modelRound,
    kind: textItem.kind,
    revision: textItem.revision
  };
};

/**
 * 时间线块（形态对齐桌面端 `crates/wunder-desktop/frontend/src/timeline.rs`）：一个用户轮次里的
 * 每段正式输出是独立的一块，思考与工具调用按到达顺序折成批次夹在它们之间。
 *
 * 排序只认 `created_seq`（回落到登记序号），因此快照重放与实时流得到同一序列。
 * 一次工具调用的 call/output/result 三条记录只占一个条目位。`body` 块会结束当前
 * 批次，所以每条批次栏后面跟着的正是该批次换来的那段输出——与桌面端
 * 「批次栏 → 正文 → 批次栏 → 正文」的读序一致。
 */
type TimelineEvent = {
  seq: number;
  /** 同序号时的稳定次序：思考 → 正文 → 工具。 */
  rank: number;
  itemId: string;
  kind: 'reasoning' | 'body' | 'tool';
  text: string;
  round: number;
  /** 仅思考行：该条目自身是否仍在流式输出（整轮 active 不代表思考未结束）。 */
  streaming?: boolean;
  /** 仅思考行：该轮请求的上下文占用与思考耗时，与同轮工具行同两列。 */
  metrics?: { tokens: number | null; durationMs: number | null };
};

const itemSeq = (item: ThreadItemState): number => Number(item.raw?.created_seq) || item.order;

const toolCallKey = (item: ThreadItemState): string =>
  firstText(item.raw?.tool_call_id, item.raw?.call_id, item.raw?.toolCallId, item.raw?.callId) || item.itemId;

const buildTurnTimeline = (
  state: ChatThreadState,
  textItems: ThreadItemState[],
  workflows: ThreadItemState[]
): ChatRuntimeTimelineBlock[] => {
  const events: TimelineEvent[] = [];
  for (const item of dedupeTextItems(state, textItems)) {
    const seq = itemSeq(item);
    const reasoning = composeItemText(state, item.itemId, 'reasoning');
    if (reasoning.trim()) {
      events.push({
        seq,
        rank: 0,
        itemId: item.itemId,
        kind: 'reasoning',
        text: reasoning,
        round: item.modelRound,
        streaming: isActiveItemStatus(item.status),
        metrics: resolveModelRoundMetrics(item.raw) ?? undefined
      });
    }
    const content = composeItemText(state, item.itemId, 'content');
    if (content.trim()) {
      events.push({ seq, rank: 1, itemId: item.itemId, kind: 'body', text: content, round: item.modelRound });
    }
  }
  const seenCalls = new Set<string>();
  for (const item of workflows) {
    const callKey = toolCallKey(item);
    if (seenCalls.has(callKey)) continue;
    seenCalls.add(callKey);
    events.push({ seq: itemSeq(item), rank: 2, itemId: item.itemId, kind: 'tool', text: '', round: item.modelRound });
  }
  events.sort((left, right) =>
    left.seq - right.seq ||
    left.rank - right.rank ||
    (left.itemId < right.itemId ? -1 : left.itemId > right.itemId ? 1 : 0)
  );
  const blocks: ChatRuntimeTimelineBlock[] = [];
  let open: ChatRuntimeTimelineActivity | null = null;
  for (const event of events) {
    if (event.kind === 'body') {
      open = null;
      blocks.push({ kind: 'body', id: event.itemId, seq: event.seq, round: event.round, text: event.text });
      continue;
    }
    if (!open) {
      open = { kind: 'activity', id: `act:${event.itemId}`, seq: event.seq, rows: [] };
      blocks.push(open);
    }
    open.rows.push(event.kind === 'reasoning'
      ? {
          type: 'reasoning',
          itemId: event.itemId,
          text: event.text,
          streaming: event.streaming,
          metrics: event.metrics,
          round: event.round > 0 ? event.round : undefined
        }
      : { type: 'tool', itemId: event.itemId });
  }
  return blocks;
};

type ResolvedBubbleStatus = {
  status: ChatRuntimeMessageStatus;
  final: boolean;
  failed: boolean;
  cancelled: boolean;
};

// Turn status is the authority for terminal flags (plan §3.4); inside a live
// turn the bubble mirrors the legacy semantics: tools running -> tooling,
// text streaming -> streaming, settled text -> final.
const resolveBubbleStatus = (
  turn: ThreadTurnState,
  textItems: ThreadItemState[],
  workflows: ThreadItemState[]
): ResolvedBubbleStatus => {
  const turnStatus = normalizeStatus(turn.status);
  if (turnStatus === 'completed') return { status: 'final', final: true, failed: false, cancelled: false };
  if (turnStatus === 'failed' || turnStatus === 'rejected') return { status: 'failed', final: false, failed: true, cancelled: false };
  if (['cancelled', 'interrupted', 'stopped'].includes(turnStatus)) return { status: 'cancelled', final: false, failed: false, cancelled: true };
  if (textItems.some((item) => item.status === 'failed')) return { status: 'failed', final: false, failed: true, cancelled: false };
  if (textItems.some((item) => item.status === 'cancelled')) return { status: 'cancelled', final: false, failed: false, cancelled: true };
  if (turnStatus === 'queued') return { status: 'queued', final: false, failed: false, cancelled: false };
  if (turnStatus === 'waiting' || turnStatus === 'waiting_input' || turnStatus === 'waiting_user_input' || turnStatus === 'waiting_approval') {
    return { status: 'queued', final: false, failed: false, cancelled: false };
  }
  if (workflows.some((item) => item.kind !== 'queue' && isActiveItemStatus(item.status))) {
    return { status: 'tooling', final: false, failed: false, cancelled: false };
  }
  if (textItems.some((item) => isActiveItemStatus(item.status))) {
    return { status: 'streaming', final: false, failed: false, cancelled: false };
  }
  // Model output and tools settle independently inside a user turn. Only
  // the durable turn terminal above may mark the assistant bubble complete.
  return { status: 'streaming', final: false, failed: false, cancelled: false };
};

// ---------------------------------------------------------------------------
// Workflow records (MessageToolWorkflow-compatible)
// ---------------------------------------------------------------------------

const workflowRecordCache = new WeakMap<ThreadItemState, { revision: number; modelTurnId: string; record: WorkflowItemRecord }>();

/**
 * A durable tool result is sometimes committed before the companion tool row
 * has been fully decorated.  The preceding assistant model message already
 * contains the OpenAI-compatible `tool_calls` array, so use the matching call
 * id to retain its real function identity instead of projecting a fabricated
 * “unknown tool” card during that short (or replayed) interval.
 */
const resolveToolCallIdentity = (
  item: ThreadItemState,
  assistantItems: ThreadItemState[]
): { name: string; arguments: unknown; functionName: string } => {
  const rawPayload = item.raw ?? {};
  const nestedPayload = isPlainRecord(rawPayload.data) ? rawPayload.data : null;
  // Some durable tool rows keep the event body under `payload.data` (the
  // shape used by the stream envelope). Flatten that one bounded layer before
  // resolving identity so replay does not degrade into an unnamed tool card.
  const payload = nestedPayload ? { ...rawPayload, ...nestedPayload } : rawPayload;
  const directName = firstText(payload.tool, payload.tool_name, payload.name, payload.toolName);
  const directFunctionName = firstText(
    payload.tool_function_name,
    payload.toolFunctionName,
    payload.function_name,
    payload.functionName,
    isPlainRecord(payload.function) ? payload.function.name : ''
  );
  const directArgs = payload.args ?? payload.arguments ?? payload.input ??
    (isPlainRecord(payload.function) ? payload.function.arguments : undefined);
  if (directName || directFunctionName) {
    return { name: directName || directFunctionName, arguments: directArgs, functionName: directFunctionName };
  }
  const callId = firstText(payload.tool_call_id, payload.toolCallId, payload.call_id, payload.callId);
  if (!callId) return { name: '', arguments: directArgs, functionName: '' };
  for (let index = assistantItems.length - 1; index >= 0; index -= 1) {
    const calls = assistantItems[index].raw?.tool_calls;
    if (!Array.isArray(calls)) continue;
    const matchingCall = calls.find((entry) =>
      isPlainRecord(entry) && firstText(entry.id, entry.tool_call_id, entry.toolCallId, entry.call_id, entry.callId) === callId
    );
    if (!isPlainRecord(matchingCall)) continue;
    const functionPayload = isPlainRecord(matchingCall.function) ? matchingCall.function : matchingCall;
    const functionName = firstText(functionPayload.name, matchingCall.name, matchingCall.tool_name, matchingCall.toolName);
    if (functionName) {
      return {
        name: functionName,
        arguments: directArgs ?? functionPayload.arguments ?? matchingCall.arguments,
        functionName
      };
    }
  }
  return { name: '', arguments: directArgs, functionName: '' };
};

/** Resolve a panel from the assistant item or its question tool result. */
const resolveQuestionPanel = (
  turn: ThreadTurnState,
  latestTextItem: ThreadItemState | null,
  workflows: ThreadItemState[]
): ChatInquiryPanel | null => {
  const candidates: ThreadItemState[] = [];
  if (latestTextItem) candidates.push(latestTextItem);
  candidates.push(...workflows.slice().sort((left, right) =>
    itemSeq(right) - itemSeq(left) || (right.itemId < left.itemId ? -1 : right.itemId > left.itemId ? 1 : 0)
  ));
  for (const item of candidates) {
    const panel = extractChatInquiryPanel(item.raw);
    if (panel) return panel;
  }
  // A waiting turn can be reconstructed from a compact turn payload in older
  // snapshots even when its assistant/tool item is not in the visible page.
  return extractChatInquiryPanel(turn as unknown as Record<string, unknown>);
};

const QUESTION_PANEL_WORKFLOW_NAMES = new Set([
  'question panel',
  'ask panel',
  '问询面板'
]);

/**
 * Question-panel results are carried by different durable item kinds across
 * protocol versions.  Detect the tool-name/event aliases before building the
 * generic workflow record so the same item cannot render as a tool card and a
 * composer control at once.
 */
const isQuestionPanelWorkflowItem = (item: ThreadItemState): boolean => {
  if (item.kind === 'question_panel') return true;
  const visit = (value: unknown, depth: number): boolean => {
    if (!isPlainRecord(value) || depth > 3) return false;
    for (const key of [
      'tool', 'tool_name', 'toolName', 'tool_function_name', 'toolFunctionName',
      'function_name', 'functionName', 'name', 'event_type', 'eventType',
      'source_event_type', 'sourceEventType', 'event', 'action'
    ]) {
      const normalized = normalizeStatus(value[key]).replace(/[-_]+/g, ' ');
      if (QUESTION_PANEL_WORKFLOW_NAMES.has(normalized)) {
        return true;
      }
    }
    return ['data', 'payload', 'result', 'meta'].some((key) => visit(value[key], depth + 1));
  };
  return visit(item.raw, 0);
};

export const buildWorkflowRecord = (
  item: ThreadItemState,
  modelTurnId: string,
  assistantItems: ThreadItemState[] = []
): WorkflowItemRecord => {
  const cached = workflowRecordCache.get(item);
  if (cached?.revision === item.revision && cached.modelTurnId === modelTurnId &&
      (firstText(cached.record.toolName, cached.record.tool, cached.record.toolFunctionName) || item.kind !== 'tool_call')) {
    return cached.record;
  }
  const rawPayload = item.raw ?? {};
  const payload = isPlainRecord(rawPayload.data)
    ? { ...rawPayload, ...rawPayload.data }
    : isPlainRecord(rawPayload.payload)
      ? { ...rawPayload, ...rawPayload.payload }
      : rawPayload;
  const eventType = resolveWorkflowEventType(item);
  // Compaction is a workflow activity, not a model tool call. Its payload
  // need not contain a tool name; never infer its identity from a generic title.
  const toolCallIdentity = item.kind === 'tool_call'
    ? resolveToolCallIdentity(item, assistantItems)
    : { name: '', arguments: undefined, functionName: '' };
  const isCompaction = ['compaction', 'compacted', 'compaction_summary'].includes(item.kind) ||
    isCompactionSystemItem(item);
  const toolName = isCompaction
    ? 'context_compaction'
    : toolCallIdentity.name || firstText(payload.tool, payload.tool_name, payload.name, payload.toolName);
  const record: WorkflowItemRecord = {
    ...payload,
    // The compaction row stores the durable summary in summary_text; its
    // content field is only a short reason marker such as "history".
    ...(isCompaction ? {
      summary_text: firstText(payload.summary_text, payload.summaryText,
        payload.summary_model_output, payload.summaryModelOutput,
        // Auto compaction persists the injected summary as the system row's
        // content.  Do not apply this fallback to workflow compaction rows:
        // their content can only be a short marker such as "history".
        isCompactionSystemItem(item) ? payload.content : ''),
      detail: stringifyWorkflowDetail(payload)
    } : {}),
    ...(payload.request_usage ? { usage: payload.request_usage } : {}),
    id: item.itemId,
    eventType,
    status: mapWorkflowStatus(item.status),
    isTool: item.kind !== 'queue',
    title: firstText(payload.title, deriveWorkflowTitle(eventType, toolName)),
    detail: isCompaction
      ? stringifyWorkflowDetail(payload)
      : resolveWorkflowDetail(payload),
    modelTurnId,
    model_turn_id: modelTurnId,
    updatedSeq: item.revision
  };
  const args = toolCallIdentity.arguments ?? payload.args ?? payload.arguments ?? payload.input;
  if (args !== undefined) {
    record.toolCallRawDetail = stringifyWorkflowDetail({ tool: toolName, arguments: args });
  }
  if (eventType === 'tool_result') record.toolResultRawDetail = stringifyWorkflowDetail(payload);
  if (toolName) {
    record.toolName = toolName;
    record.tool = toolName;
  }
  const toolCallId = firstText(payload.tool_call_id, payload.toolCallId, payload.call_id, payload.callId);
  if (toolCallId) record.toolCallId = toolCallId;
  copyWorkflowAliases(record, payload, 'tool_display_name', 'toolDisplayName', 'display_name', 'displayName', 'toolDisplayName', 'tool_display_name', 'displayName', 'display_name');
  copyWorkflowAliases(record, payload, 'tool_runtime_name', 'toolRuntimeName', 'runtime_name', 'runtimeName', 'toolRuntimeName', 'tool_runtime_name', 'runtimeName', 'runtime_name');
  copyWorkflowAliases(record, payload, 'tool_function_name', 'toolFunctionName', 'function_name', 'functionName', 'toolFunctionName', 'tool_function_name', 'functionName', 'function_name');
  if (toolCallIdentity.functionName && !firstText(record.toolFunctionName, record.tool_function_name)) {
    record.toolFunctionName = toolCallIdentity.functionName;
    record.tool_function_name = toolCallIdentity.functionName;
  }
  copyWorkflowAliases(record, payload, 'command_session_id', 'commandSessionId', 'command_session_id', 'commandSessionId');
  workflowRecordCache.set(item, { revision: item.revision, modelTurnId, record });
  return record;
};

const copyWorkflowAliases = (
  record: WorkflowItemRecord,
  payload: Record<string, unknown>,
  ...keys: string[]
): void => {
  const camelKeys = keys.slice(0, keys.length / 2);
  const outputKeys = keys.slice(keys.length / 2);
  const value = firstText(...camelKeys.map((key) => payload[key]));
  if (!value) return;
  outputKeys.forEach((key) => {
    record[key] = value;
  });
};

const resolveWorkflowEventType = (item: ThreadItemState): string => {
  const rawType = normalizeStatus(firstText(item.raw?.event_type, item.raw?.eventType));
  if (item.kind === 'tool_call') {
    if (rawType === 'tool_call' || rawType === 'tool_result' ||
      rawType === 'tool_call_delta' || rawType === 'tool_output_delta') {
      return rawType;
    }
    return isActiveItemStatus(item.status) ? 'tool_call' : 'tool_result';
  }
  if (item.kind === 'approval') {
    if (rawType === 'approval_request' || rawType === 'approval_result' || rawType === 'approval_resolved') {
      return rawType === 'approval_request' ? 'approval_request' : 'approval_result';
    }
    return isActiveItemStatus(item.status) ? 'approval_request' : 'approval_result';
  }
  if (item.kind === 'plan') return rawType || 'plan_update';
  if (item.kind === 'queue') return rawType || (item.status === 'queued' ? 'queue_update' : 'queue_start');
  return rawType || 'compaction';
};

const mapWorkflowStatus = (status: string): 'loading' | 'completed' | 'failed' => {
  const normalized = normalizeStatus(status);
  if (isActiveItemStatus(normalized)) return 'loading';
  if (normalized === 'failed' || normalized === 'cancelled') return 'failed';
  return 'completed';
};

const deriveWorkflowTitle = (eventType: string, toolName: string): string => {
  if (eventType === 'approval_request') return toolName ? `Approval required: ${toolName}` : 'Approval required';
  if (eventType === 'approval_result') return toolName ? `Approval result: ${toolName}` : 'Approval result';
  if (eventType === 'tool_result') return toolName ? `Tool result: ${toolName}` : 'Tool result';
  return toolName ? `Tool call: ${toolName}` : 'Tool call';
};

const resolveWorkflowDetail = (payload: Record<string, unknown>): string => {
  if (typeof payload.detail === 'string' && payload.detail) return payload.detail;
  if (typeof payload.content === 'string' && payload.content) return payload.content;
  return stringifyWorkflowDetail(payload);
};

const stringifyWorkflowDetail = (value: unknown): string => {
  if (typeof value === 'string') return value;
  if (!isPlainRecord(value)) return String(value ?? '');
  try {
    return JSON.stringify(value, null, 2);
  } catch {
    return '';
  }
};

// ---------------------------------------------------------------------------
// Text composition
// ---------------------------------------------------------------------------

// Bubble text is composed by the state layer's composeItemText: durable blocks
// in offset order plus the uncovered tail suffix, falling back to the item
// payload when a field has neither. The projection adds no composition rules.

// ---------------------------------------------------------------------------
// Small shared helpers
// ---------------------------------------------------------------------------

const compareModelItems = (left: ThreadItemState, right: ThreadItemState): number =>
  left.modelRound !== right.modelRound ? left.modelRound - right.modelRound : left.order - right.order;

const compareWorkflowItems = (left: ThreadItemState, right: ThreadItemState): number => {
  const leftRound = explicitWorkflowRound(left);
  const rightRound = explicitWorkflowRound(right);
  if (leftRound === null && rightRound !== null) return 1;
  if (leftRound !== null && rightRound === null) return -1;
  if (leftRound !== null && rightRound !== null && leftRound !== rightRound) {
    return leftRound - rightRound;
  }
  // Durable identity, rather than arrival timing, makes a snapshot and its
  // replay produce the same workflow ordering.
  return left.itemId < right.itemId ? -1 : left.itemId > right.itemId ? 1 : 0;
};

const explicitWorkflowRound = (item: ThreadItemState): number | null => {
  const round = item.raw?.model_round;
  return typeof round === 'number' && Number.isFinite(round) ? round : null;
};

const composeTurnText = (
  state: ChatThreadState,
  items: ThreadItemState[],
  field: 'content' | 'reasoning'
): string => dedupeTextItems(state, items)
  .map((item) => composeItemText(state, item.itemId, field))
  .filter((text) => text.length > 0)
  .join('\n\n');

const hasToolCalls = (item: ThreadItemState): boolean =>
  Array.isArray(item.raw.tool_calls) && item.raw.tool_calls.length > 0;

/**
 * A completed manual compaction is persisted as an assistant-shaped marker so
 * older clients can recover its state.  Its content is the context summary,
 * not a reply for the user.  Keep it attached to the compaction workflow card
 * instead of leaking the summary into the normal assistant body.
 */
const isCompactionSummaryAssistantItem = (item: ThreadItemState): boolean => {
  if (item.kind !== 'assistant_message') return false;
  const rawSource = item.raw ?? {};
  const raw = isPlainRecord(rawSource.data)
    ? { ...rawSource, ...rawSource.data }
    : isPlainRecord(rawSource.payload)
      ? { ...rawSource, ...rawSource.payload }
      : rawSource;
  const meta = isPlainRecord(raw.meta) ? raw.meta : {};
  const type = normalizeStatus(firstText(meta.type, raw.type));
  return meta.manual_compaction === true ||
    type === 'manual_compaction_marker' ||
    raw.manual_compaction_marker === true ||
    raw.manualCompactionMarker === true;
};

/**
 * Auto compaction is persisted as a system replacement row, whereas manual
 * compaction uses an assistant compatibility marker.  Both forms describe
 * one workflow activity, never a user-visible assistant reply.  Recognise
 * the system form by its explicit durable marker rather than its summary
 * prose, so ordinary system rows remain hidden.
 */
const isCompactionSystemItem = (item: ThreadItemState): boolean => {
  if (item.kind !== 'system_message') return false;
  const rawSource = item.raw ?? {};
  const raw = isPlainRecord(rawSource.data)
    ? { ...rawSource, ...rawSource.data }
    : isPlainRecord(rawSource.payload)
      ? { ...rawSource, ...rawSource.payload }
      : rawSource;
  const meta = isPlainRecord(raw.meta) ? raw.meta : {};
  const type = normalizeStatus(firstText(meta.type, raw.type));
  const compactionId = firstText(meta.compaction_id, meta.compactionId, raw.compaction_id, raw.compactionId);
  return type === 'compaction_summary' || Boolean(compactionId);
};

/** Do not render a lifecycle-only tool row until its function identity is
 * available.  Rendering that transient row creates the misleading “unknown
 * tool” entry; the same item is projected again as soon as its name arrives. */
const hasRenderableWorkflowIdentity = (
  item: ThreadItemState,
  assistantItems: ThreadItemState[]
): boolean => {
  if (item.kind !== 'tool_call' || !isActiveItemStatus(item.status)) return true;
  const payload = item.raw ?? {};
  return Boolean(
    firstText(
      payload.tool,
      payload.tool_name,
      payload.name,
      payload.toolName,
      payload.tool_function_name,
      payload.toolFunctionName,
      payload.function_name,
      payload.functionName,
      isPlainRecord(payload.function) ? payload.function.name : ''
    ) || resolveToolCallIdentity(item, assistantItems).name
  );
};

const minItemOrder = (items: ThreadItemState[]): number =>
  items.reduce((min, item) => (item.order < min ? item.order : min), items[0]?.order ?? 0);

const maxItemOrder = (items: ThreadItemState[]): number =>
  items.reduce((max, item) => (item.order > max ? item.order : max), 0);

const isActiveItemStatus = (status: string): boolean => {
  const normalized = normalizeStatus(status);
  return normalized === 'running' || normalized === 'pending' || normalized === 'queued';
};

const normalizeStatus = (value: unknown): string =>
  String(value ?? '').trim().toLowerCase();

const firstText = (...values: unknown[]): string => {
  for (const value of values) {
    const text = String(value ?? '').trim();
    if (text) return text;
  }
  return '';
};

const isPlainRecord = (value: unknown): value is Record<string, unknown> =>
  Boolean(value && typeof value === 'object' && !Array.isArray(value));
