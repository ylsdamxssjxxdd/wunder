import { emptyChatThreadState } from '@/realtime/chat/chatThreadTypes';
import { toChatThreadFrame } from '@/realtime/chat/chatThreadRuntime';
import { applyChatThreadFrame, applyChatThreadSnapshot, composeItemText, type ChatThreadSnapshot } from '@/realtime/chat/chatThreadState';
import type { ChatThreadState, ThreadItemTailFrame } from '@/realtime/chat/chatThreadTypes';
import { normalizeAgentPresetQuestions } from '@/utils/agentPresetQuestions';

export type RemoteThreadItem = { id: string; role: 'user' | 'assistant'; content: string };
const COMPLETE_TURNS = new Set(['completed', 'failed', 'cancelled', 'canceled', 'aborted', 'interrupted', 'rejected', 'stopped']);
const LIVE_TURNS = new Set([
  'accepted', 'admitted', 'queued', 'running', 'streaming', 'executing', 'cancelling',
  'waiting', 'waiting_input', 'waiting_user_input', 'waiting_approval', 'needs_input'
]);

// Use the device's durable turns, not the lifetime of the REST command. An
// assistant message can finish while the turn is still using tools.
function hasLiveTurn(state: ChatThreadState): boolean {
  for (const turn of state.turns.values()) {
    if (LIVE_TURNS.has(turn.status || '')) return true;
  }
  // Live text can arrive before the durable turn upsert. Never let a stale
  // partial message resurrect a turn that already has a terminal status.
  for (const item of state.items.values()) {
    if (item.kind === 'assistant_message' && item.status === 'running' &&
        item.visibility === 'user' && !state.turns.get(item.turnId)?.status) return true;
  }
  return false;
}

export function remotePresets(result: Record<string, unknown> | null): string[] | null {
  const questions = result?.preset_questions;
  return Array.isArray(questions)
    ? normalizeAgentPresetQuestions(questions.filter(item => typeof item === 'string'))
    : null;
}

function applyRemoteTail(state: ChatThreadState, frame: ThreadItemTailFrame): boolean {
  if (frame.field !== 'content' && frame.field !== 'reasoning') return false;
  const match = /^(.*):text-(\d+)$/.exec(frame.item_id);
  if (!match || COMPLETE_TURNS.has(state.turns.get(match[1])?.status || '')) return false;
  const current = state.items.get(frame.item_id);
  if (current && (current.visibility !== 'user' || current.status === 'completed')) return false;
  if (!applyChatThreadFrame(state, frame, Date.now()).changed) return false;
  if (!current) {
    state.items.set(frame.item_id, {
      itemId: frame.item_id, turnId: match[1], modelRound: Number(match[2]),
      kind: 'assistant_message', role: 'assistant', status: 'running', visibility: 'user',
      revision: -1, content: '', reasoning: '', order: state.items.size, raw: {}
    });
  }
  return true;
}

function visibleItems(state: ReturnType<typeof emptyChatThreadState>): RemoteThreadItem[] {
  return [...state.items.values()]
    .filter(row => row.visibility !== 'admin' && row.visibility !== 'model_internal' && ['user_message', 'assistant_message'].includes(row.kind))
    .sort((a, b) => a.order - b.order)
    .slice(-100)
    .map(row => ({
      id: row.itemId,
      role: row.role === 'user' || row.kind === 'user_message' ? 'user' : 'assistant',
      content: composeItemText(state, row.itemId, 'content')
    }));
}

/** Device frames reuse the chat reducer, including sparse cursors and replay deduplication. */
export function remoteThreadModel(thread: string) {
  const state = emptyChatThreadState(thread);
  let overflow = false;
  return {
    state(): ChatThreadState { return state; },
    running(): boolean { return hasLiveTurn(state); },
    hasSubmission(commandId: string): boolean {
      if (!commandId) return false;
      for (const turn of state.turns.values()) {
        if (turn.clientMessageId === `remote:${commandId}` && turn.status) return true;
      }
      return false;
    },
    needsSnapshot(): boolean { return overflow || state.items.size > 256; },
    replace(snapshot: unknown): boolean {
      if (!snapshot || typeof snapshot !== 'object') return false;
      const result = applyChatThreadSnapshot(state, snapshot as ChatThreadSnapshot, Date.now());
      if (result.changed) overflow = false;
      return result.changed;
    },
    apply(frame: Record<string, any>): boolean {
      const envelope = frame;
      if (envelope.thread_id !== thread) return false;
      const payload = envelope.payload || {};
      if (frame.type === 'snapshot' || envelope.snapshot === true) {
        return this.replace(payload);
      } else if (payload.overflow) {
        overflow = true;
        return true;
      } else if (payload.event === 'thread_change' || payload.event === 'thread_item_tail') {
        const normalized = toChatThreadFrame(payload.event, payload);
        if (normalized?.event === 'thread_item_tail') return applyRemoteTail(state, normalized);
        if (normalized?.event === 'thread_change') {
          return applyChatThreadFrame(state, normalized, Date.now()).changed;
        }
      }
      // A fresh bounded snapshot recovers overflow and bounds long-running subscriptions.
      return state.items.size > 256;
    },
    text(): string {
      return visibleItems(state)
        .map(row => `${row.role === 'user' ? '›' : '◆'} ${row.content}`)
        .join('\n\n').slice(-100_000);
    },
    items(): RemoteThreadItem[] { return visibleItems(state); }
  };
}

export function remoteHistoryItems(items: unknown): RemoteThreadItem[] {
  return (Array.isArray(items) ? items : []).slice(-100).map((value, index) => {
    const row = value && typeof value === 'object' ? value as Record<string, unknown> : {};
    const role = String(row.role || '').toLowerCase();
    if ((role !== 'user' && role !== 'assistant') || row.visibility === 'admin' || row.visibility === 'model_internal') return null;
    return { id: String(row.item_id || row.id || `${role}:${index}`), role, content: typeof row.content === 'string' ? row.content : '' };
  }).filter((row): row is RemoteThreadItem => Boolean(row?.content.trim()));
}
