export type EmbeddedLaunchRequest = {
  launchId: string;
  initialMessage: string;
  externalMessage: boolean;
};

type LaunchController = {
  activeAgentId: { value: string };
  selectedAgentId: { value: string };
  normalizeAgentId: (value: unknown) => string;
  openOrReuseFreshAgentSession: (agentId: string, options: { reuseScope: 'none' }) => Promise<string>;
  openAgentSession: (sessionId: string, agentId: string, options: { skipHydration: true }) => Promise<void>;
  sendAgentMessage: (payload: { content: string }) => Promise<void>;
};

type PendingMessage = {
  promise: Promise<string>;
  resolve: (message: string) => void;
  timer: ReturnType<typeof setTimeout>;
};

const pendingMessages = new Map<string, PendingMessage>();
const earlyMessages = new Map<string, string>();
const completedLaunchIds: string[] = [];

const queryText = (value: unknown): string => {
  const first = Array.isArray(value) ? value[0] : value;
  return String(first || '').trim();
};

const queryFlag = (value: unknown): boolean => ['1', 'true', 'yes'].includes(queryText(value).toLowerCase());

export const readEmbeddedLaunch = (query: Record<string, unknown>): EmbeddedLaunchRequest | null => {
  const initialMessage = queryText(query.initial_message);
  const launchId = queryText(query.launch_id);
  const externalMessage = queryFlag(query.external_context) && Boolean(launchId);
  if (!queryFlag(query.new_session) && !initialMessage && !externalMessage) return null;
  return { launchId, initialMessage, externalMessage };
};

export const withoutEmbeddedLaunchQuery = (query: Record<string, unknown>): Record<string, unknown> => {
  const next = { ...query };
  delete next.new_session;
  delete next.initial_message;
  delete next.launch_id;
  delete next.external_context;
  return next;
};

export const receiveEmbeddedLaunchMessage = (payload: unknown): boolean => {
  const data = payload && typeof payload === 'object' ? payload as Record<string, unknown> : {};
  if (data.type !== 'wunder:embedded-launch') return false;
  const launchId = String(data.launchId || '').trim();
  const message = String(data.message || '').trim();
  if (!launchId || !message || message.length > 50_000 || completedLaunchIds.includes(launchId)) return false;
  completedLaunchIds.push(launchId);
  if (completedLaunchIds.length > 8) completedLaunchIds.shift();
  const pending = pendingMessages.get(launchId);
  if (pending) {
    pendingMessages.delete(launchId);
    clearTimeout(pending.timer);
    pending.resolve(message);
    return true;
  }
  earlyMessages.set(launchId, message);
  if (earlyMessages.size > 4) {
    const oldest = earlyMessages.keys().next().value;
    if (oldest) earlyMessages.delete(oldest);
  }
  return true;
};

export const installEmbeddedLaunchMessageListener = (): (() => void) => {
  if (typeof window === 'undefined') return () => undefined;
  const listener = (event: MessageEvent) => {
    if (event.source !== window.parent) return;
    receiveEmbeddedLaunchMessage(event.data);
  };
  window.addEventListener('message', listener);
  return () => window.removeEventListener('message', listener);
};

const waitForEmbeddedLaunchMessage = (launchId: string): Promise<string> => {
  const early = earlyMessages.get(launchId);
  if (early) {
    earlyMessages.delete(launchId);
    return Promise.resolve(early);
  }
  const pending = pendingMessages.get(launchId);
  if (pending) return pending.promise;
  let resolvePromise = (_message: string) => undefined;
  const promise = new Promise<string>((resolve) => {
    resolvePromise = resolve;
  });
  const timer = setTimeout(() => {
    pendingMessages.delete(launchId);
    resolvePromise('');
  }, 15_000);
  pendingMessages.set(launchId, { promise, resolve: resolvePromise, timer });
  return promise;
};

export const runEmbeddedLaunch = async (
  ctx: LaunchController,
  request: EmbeddedLaunchRequest
): Promise<void> => {
  const initialMessage = request.externalMessage
    ? await waitForEmbeddedLaunchMessage(request.launchId)
    : request.initialMessage;
  if (request.externalMessage && !initialMessage) throw new Error('Embedded launch context was not received');
  const targetAgent = ctx.normalizeAgentId(ctx.activeAgentId.value || ctx.selectedAgentId.value);
  const sessionId = await ctx.openOrReuseFreshAgentSession(targetAgent, { reuseScope: 'none' });
  if (!sessionId) throw new Error('Unable to create a new chat session');
  await ctx.openAgentSession(sessionId, targetAgent, { skipHydration: true });
  if (initialMessage) {
    await ctx.sendAgentMessage({ content: initialMessage });
  }
};
