import { defineStore } from 'pinia';

import {
  archiveSession as archiveSessionApi,
  cancelMessageStream,
  compactSession as compactSessionApi,
  controlSessionSubagents as controlSessionSubagentsApi,
  createSession,
  deleteSession as deleteSessionApi,
  getSession,
  getSessionGoal,
  getSessionEvents,
  getSessionHistoryPage,
  getSessionSubagents,
  listSessions,
  openChatSocket,
  renameSession as renameSessionApi,
  restoreSession as restoreSessionApi,
  setSessionGoal as setSessionGoalApi,
  submitMessageFeedback as submitMessageFeedbackApi,
  updateSessionTools as updateSessionToolsApi
} from '@/api/chat';
import { t } from '@/i18n';
import { formatStructuredErrorText } from '@/utils/streamError';
import { resolveCompactionProgressTitle } from '@/utils/chatCompactionUi';
import {
  buildChatRequestTextInputOverflowError,
  resolveChatRequestTextInputOverflow
} from '@/utils/chatRequestInputLimit';
import {
  hasActiveSubagentsAfterLatestUser,
  hasRunningAssistantMessage,
  hasStreamingAssistantMessage,
  isSessionBusyFromSignals,
  isThreadRuntimeBusy,
  isThreadRuntimeWaiting,
  normalizeThreadRuntimeStatus
} from '@/utils/chatSessionRuntime';
import {
  isSubagentItemActive,
  normalizeSubagentRuntimeFlag,
  isSubagentStatusFailed,
  isSubagentStatusSuccessful,
  normalizeSubagentRuntimeStatus
} from '@/utils/subagentRuntime';
import { normalizeChatDurationSeconds, normalizeChatTimestampMs } from '@/utils/chatTiming';
import {
  mergeSessionsByIdPreservingRuntimeFields
} from '@/stores/chatSessionMerge';
import {
  estimateChatTextTokens,
  estimateRequestContextTokens,
  resolveRequestContextPreviewTokens
} from '@/utils/chatContextEstimate';
import { resolveWorkflowDurationMs } from '@/utils/toolWorkflowTiming';
import { summarizeTurnDecodeSpeed } from '@/utils/turnDecodeSpeed';
import {
  normalizeMessageFeedback,
  normalizeMessageFeedbackVote
} from '@/utils/messageFeedback';
import { createWsMultiplexer } from '@/utils/ws';
import { isDemoMode, loadDemoChatState, saveDemoChatState } from '@/utils/demo';
import { emitSubagentPoolChanged } from '@/utils/subagentPoolEvents';
import { emitAgentRuntimeRefresh, emitWorkspaceRefresh } from '@/utils/workspaceEvents';
import { chatPerf } from '@/utils/chatPerf';
import { chatDebugLog, isChatDebugEnabled } from '@/utils/chatDebug';
import { resolveAccessToken } from '@/api/requestAuth';
import {
  createChatRuntimeProjection,
  applyChatRuntimeEvent
} from '@/realtime/chat/chatRuntimeReducer';
import {
  selectLegacyMessageStatus,
  selectVisibleMessageProjections,
  selectSessionBusy,
  selectSessionBusyReason,
  selectSessionRuntimeStatus
} from '@/realtime/chat/chatRuntimeSelectors';
import type { ChatRuntimeProjection } from '@/realtime/chat/chatRuntimeTypes';
import {
  clearTrailingPendingAssistantMessages,
  clearSupersededPendingAssistantMessages,
  findPendingAssistantMessage,
  isPendingAssistantMessage,
  stopPendingAssistantMessage
} from './chatPendingMessage';
import {
  captureChatSnapshotScheduleContext,
  resolveChatSnapshotScheduleSource
} from './chatSnapshotScheduler';
import { resolveInteractiveControllerRecoveryReason } from './chatInteractiveRuntimeRecovery';
import {
  normalizeStreamLifecyclePhase,
  shouldForcePreserveWatcherForActiveSession,
  shouldApplyForegroundDetailHydration,
  shouldKeepForegroundInteractiveRuntime,
  shouldKeepForegroundLiveMessagesDuringRunningGap,
  shouldKeepForegroundLiveMessages,
  shouldRestartWatchAfterInteractiveStream
} from './chatWatchLifecycle';
import { isCompactionSummaryEvent } from '@/utils/chatCompactionWorkflow';
import {
  dedupeTerminalCompactionMarkersInPlace,
  isCompactionMarkerAssistantMessage,
  isSupersededRunningManualCompactionMarker,
  mergeCompactionMarkersIntoMessages,
  shouldPreserveTerminalCompactionMarkerState
} from './chatCompactionMarker';
import {
  replaceMessageArrayKeepingReference,
  resolveRealtimeMessageArrayReference
} from './chatMessageArraySync';
import { useCommandSessionStore } from './commandSessions';
import { hasRetainedMessageConversationContext as hasRetainedConversationContext } from '@/views/messenger/messageConversationRetention';

import { HISTORY_PAGE_LIMIT } from './chatRuntimeControls';
import { SESSION_SUBAGENTS_CACHE_TTL_MS, cacheSessionMessages, getSessionMessages, notifySessionSnapshot, resolveChatHttpStatus, resolveSessionKey, sessionSubagentsCache, sessionSubagentsInFlight, sessionSubagentsTrailingInFlight, touchSessionUpdatedAt } from './chatRuntimeState';
import { attachSubagentsToMessages } from './chatStats';

export const chatSubagentFeedbackActions = {
    /**
     * One bounded page of a parent's children, newest first. The dock uses this
     * for its initial load and scroll-more; periodic progress refreshes only
     * ask for page 0, so they never walk the whole history.
     */
    async fetchSessionSubagentsPage(sessionId, offset = 0, limit = 50) {
      const targetSessionId = resolveSessionKey(sessionId || this.activeSessionId);
      if (!targetSessionId) return { items: [], hasMore: false, nextOffset: null };
      const safeOffset = Math.max(0, Math.trunc(Number(offset) || 0));
      const safeLimit = Math.min(200, Math.max(1, Math.trunc(Number(limit) || 50)));
      const { data } = await getSessionSubagents(targetSessionId, {
        paged: true,
        offset: safeOffset,
        limit: safeLimit
      });
      const page = data?.data ?? {};
      const items = Array.isArray(page.items) ? page.items : [];
      const hasMore = page.has_more === true;
      const next = Number(page.next_offset);
      return {
        items,
        hasMore,
        nextOffset: hasMore
          ? (Number.isFinite(next) ? next : safeOffset + safeLimit)
          : null
      };
    },
    async refreshSessionSubagents(sessionId, options: { force?: boolean } = {}) {
      const targetSessionId = resolveSessionKey(sessionId || this.activeSessionId);
      if (!targetSessionId) return [];
      const force = options.force === true;
      if (!force) {
        const cached = sessionSubagentsCache.get(targetSessionId);
        if (cached && Number.isFinite(cached.cachedAt) && Date.now() - cached.cachedAt <= SESSION_SUBAGENTS_CACHE_TTL_MS) {
          const targetMessages =
            resolveSessionKey(this.activeSessionId) === targetSessionId
              ? this.messages
              : getSessionMessages(targetSessionId) || [];
          if (Array.isArray(targetMessages) && targetMessages.length > 0) {
            attachSubagentsToMessages(targetMessages, cached.items);
            cacheSessionMessages(targetSessionId, targetMessages);
          }
          return cached.items;
        }
      }
      const inFlight = sessionSubagentsInFlight.get(targetSessionId);
      if (inFlight) {
        if (!force) return inFlight;
        const existingTrailing = sessionSubagentsTrailingInFlight.get(targetSessionId);
        if (existingTrailing) return existingTrailing;
        const trailing = inFlight
          .catch(() => [])
          .then(() => this.refreshSessionSubagents(targetSessionId, { force: true }))
          .finally(() => {
            if (sessionSubagentsTrailingInFlight.get(targetSessionId) === trailing) {
              sessionSubagentsTrailingInFlight.delete(targetSessionId);
            }
          });
        sessionSubagentsTrailingInFlight.set(targetSessionId, trailing);
        return trailing;
      }
      const request = getSessionSubagents(targetSessionId)
        .then(({ data }) => {
          const items = Array.isArray(data?.data?.items) ? data.data.items : [];
          sessionSubagentsCache.set(targetSessionId, {
            cachedAt: Date.now(),
            items
          });
          const targetMessages =
            resolveSessionKey(this.activeSessionId) === targetSessionId
              ? this.messages
              : getSessionMessages(targetSessionId) || [];
          if (Array.isArray(targetMessages) && targetMessages.length > 0) {
            attachSubagentsToMessages(targetMessages, items);
            cacheSessionMessages(targetSessionId, targetMessages);
            touchSessionUpdatedAt(this, targetSessionId, Date.now());
            notifySessionSnapshot(this, targetSessionId, targetMessages, true);
          }
          return items;
        })
        .finally(() => {
          if (sessionSubagentsInFlight.get(targetSessionId) === request) {
            sessionSubagentsInFlight.delete(targetSessionId);
          }
        });
      sessionSubagentsInFlight.set(targetSessionId, request);
      return request;
    },
    async controlSubagent(sessionId, subagent, action = 'terminate') {
      const targetSessionId = resolveSessionKey(sessionId || this.activeSessionId);
      if (!targetSessionId) return null;
      const pickSessionId = (value) => {
        if (typeof value === 'string' || typeof value === 'number') {
          return String(value).trim();
        }
        if (!value || typeof value !== 'object') return '';
        const record = value as Record<string, unknown>;
        const detail =
          record.detail && typeof record.detail === 'object'
            ? (record.detail as Record<string, unknown>)
            : {};
        const candidates = [
          record.session_id,
          record.sessionId,
          detail.session_id,
          detail.sessionId
        ];
        for (const candidate of candidates) {
          const text = String(candidate ?? '').trim();
          if (text) return text;
        }
        return '';
      };
      const sessionIdList = Array.isArray(subagent) ? subagent : [subagent];
      const sessionIds = Array.from(new Set(
        sessionIdList.map(pickSessionId).filter(Boolean)
      ));
      if (sessionIds.length === 0) return null;
      const { data } = await controlSessionSubagentsApi(targetSessionId, {
        action,
        session_ids: sessionIds
      });
      await this.refreshSessionSubagents(targetSessionId, { force: true });
      // The dock keeps its own paged rows; refresh them immediately instead of
      // waiting for the next 3s reconcile tick, otherwise the interrupted row
      // keeps its old "运行中" state and the click looks ignored.
      emitSubagentPoolChanged(targetSessionId);
      return data?.data || null;
    },
    async submitMessageFeedback(sessionId, itemId, vote) {
      const targetSessionId = resolveSessionKey(sessionId || this.activeSessionId);
      if (!targetSessionId) return null;
      const targetItemId = String(itemId ?? '').trim();
      if (!targetItemId) return null;
      const normalizedVote = normalizeMessageFeedbackVote(vote);
      if (!normalizedVote) return null;

      const activeSessionId = resolveSessionKey(this.activeSessionId);
      const targetMessages =
        activeSessionId === targetSessionId
          ? this.messages
          : getSessionMessages(targetSessionId) || [];
      const existing = Array.isArray(targetMessages)
        ? targetMessages.find(
            (message) =>
              message?.role === 'assistant' &&
              String(message?.item_id || '').trim() === targetItemId
          )
        : null;
      const existingFeedback = normalizeMessageFeedback(existing?.feedback);
      if (existingFeedback?.vote) {
        return existingFeedback;
      }

      let feedback = null;
      try {
        const { data } = await submitMessageFeedbackApi(targetSessionId, targetItemId, {
          vote: normalizedVote
        });
        feedback =
          normalizeMessageFeedback(data?.data?.feedback) ||
          normalizeMessageFeedback({ vote: normalizedVote, locked: true });
      } catch (error) {
        throw error;
      }
      if (!feedback) return null;

      const updated = Array.isArray(targetMessages)
        ? targetMessages.some((message) => {
            if (String(message?.item_id || '').trim() !== targetItemId) return false;
            message.feedback = { ...feedback, locked: true };
            return true;
          })
        : false;
      if (!updated) {
        return feedback;
      }
      touchSessionUpdatedAt(this, targetSessionId, Date.now());
      notifySessionSnapshot(this, targetSessionId, targetMessages, true);
      return feedback;
    },
    dismissPendingInquiryPanel() {
      for (let i = this.messages.length - 1; i >= 0; i -= 1) {
        const message = this.messages[i];
        if (message?.role !== 'assistant') continue;
        if (message?.questionPanel?.status !== 'pending') continue;
        this.resolveInquiryPanel(message, { status: 'dismissed' });
      }
    },
};
