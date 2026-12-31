export type EmbeddedLaunchAttachment = {
  type: string;
  name: string;
  content: string;
  mime_type?: string;
  preview_url?: string;
};

export type EmbeddedLaunchRequest = {
  launchId: string;
  initialMessage: string;
  externalMessage: boolean;
  attachOnly: boolean;
};

type EmbeddedLaunchContext = {
  message: string;
  attachments: EmbeddedLaunchAttachment[];
};

type LaunchController = {
  activeAgentId: { value: string };
  selectedAgentId: { value: string };
  normalizeAgentId: (value: unknown) => string;
  openOrReuseFreshAgentSession: (agentId: string, options: { reuseScope: 'none' }) => Promise<string>;
  openAgentSession: (sessionId: string, agentId: string, options: { skipHydration: true }) => Promise<void>;
  sendAgentMessage: (payload: { content: string }) => Promise<void>;
  applyLaunchAttachments?: (attachments: EmbeddedLaunchAttachment[]) => Promise<void>;
};

type PendingMessage = {
  promise: Promise<EmbeddedLaunchContext>;
  resolve: (context: EmbeddedLaunchContext) => void;
  timer: ReturnType<typeof setTimeout>;
};

const MAX_MESSAGE_CHARS = 200_000;
const MAX_ATTACHMENTS = 8;
const MAX_ATTACHMENT_CHARS = 4_000_000;

const pendingMessages = new Map<string, PendingMessage>();
const earlyMessages = new Map<string, EmbeddedLaunchContext>();
const completedLaunchIds: string[] = [];

const queryText = (value: unknown): string => {
  const first = Array.isArray(value) ? value[0] : value;
  return String(first || '').trim();
};

const queryFlag = (value: unknown): boolean => ['1', 'true', 'yes'].includes(queryText(value).toLowerCase());

const normalizeAttachments = (value: unknown): EmbeddedLaunchAttachment[] => {
  if (!Array.isArray(value)) return [];
  const normalized: EmbeddedLaunchAttachment[] = [];
  for (const item of value) {
    const source = item && typeof item === 'object' ? item as Record<string, unknown> : {};
    const name = String(source.name || '').trim();
    const content = String(source.content || '');
    if (!name || !content || content.length > MAX_ATTACHMENT_CHARS) continue;
    const mimeType = String(source.mime_type ?? source.mimeType ?? '').trim();
    const rawType = String(source.type || '').trim();
    const type = rawType || (mimeType.toLowerCase().startsWith('image/') ? 'image' : 'file');
    const previewUrl = String(source.preview_url ?? source.previewUrl ?? '').trim();
    const attachment: EmbeddedLaunchAttachment = { type, name, content };
    if (mimeType) attachment.mime_type = mimeType;
    if (previewUrl) attachment.preview_url = previewUrl;
    normalized.push(attachment);
    if (normalized.length >= MAX_ATTACHMENTS) break;
  }
  return normalized;
};

export const readEmbeddedLaunch = (query: Record<string, unknown>): EmbeddedLaunchRequest | null => {
  const initialMessage = queryText(query.initial_message);
  const launchId = queryText(query.launch_id);
  const attachOnly = queryFlag(query.attach_only);
  const externalMessage = (queryFlag(query.external_context) && Boolean(launchId)) || (attachOnly && Boolean(launchId));
  if (!queryFlag(query.new_session) && !initialMessage && !externalMessage) return null;
  return { launchId, initialMessage, externalMessage, attachOnly };
};

export const withoutEmbeddedLaunchQuery = (query: Record<string, unknown>): Record<string, unknown> => {
  const next = { ...query };
  delete next.new_session;
  delete next.initial_message;
  delete next.launch_id;
  delete next.external_context;
  delete next.attach_only;
  return next;
};

export const receiveEmbeddedLaunchMessage = (payload: unknown): boolean => {
  const data = payload && typeof payload === 'object' ? payload as Record<string, unknown> : {};
  if (data.type !== 'wunder:embedded-launch') return false;
  const launchId = String(data.launchId || '').trim();
  const message = String(data.message || '').trim();
  const attachments = normalizeAttachments(data.attachments);
  if (!launchId || (!message && attachments.length === 0)) return false;
  if (message.length > MAX_MESSAGE_CHARS) return false;
  if (completedLaunchIds.includes(launchId)) return false;
  completedLaunchIds.push(launchId);
  if (completedLaunchIds.length > 8) completedLaunchIds.shift();
  const context: EmbeddedLaunchContext = {
    message,
    attachments
  };
  const pending = pendingMessages.get(launchId);
  if (pending) {
    pendingMessages.delete(launchId);
    clearTimeout(pending.timer);
    pending.resolve(context);
    return true;
  }
  earlyMessages.set(launchId, context);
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

const waitForEmbeddedLaunchMessage = (launchId: string): Promise<EmbeddedLaunchContext> => {
  const early = earlyMessages.get(launchId);
  if (early) {
    earlyMessages.delete(launchId);
    return Promise.resolve(early);
  }
  const pending = pendingMessages.get(launchId);
  if (pending) return pending.promise;
  let resolvePromise = (_context: EmbeddedLaunchContext) => undefined;
  const promise = new Promise<EmbeddedLaunchContext>((resolve) => {
    resolvePromise = resolve;
  });
  const timer = setTimeout(() => {
    pendingMessages.delete(launchId);
    resolvePromise({ message: '', attachments: [] });
  }, 15_000);
  pendingMessages.set(launchId, { promise, resolve: resolvePromise, timer });
  return promise;
};

const fallbackContextAttachment = (message: string): EmbeddedLaunchAttachment => ({
  type: 'file',
  name: '值守研判上下文.md',
  content: message,
  mime_type: 'text/markdown'
});

export const runEmbeddedLaunch = async (
  ctx: LaunchController,
  request: EmbeddedLaunchRequest
): Promise<void> => {
  const waitingForParent = request.externalMessage || request.attachOnly;
  const context = waitingForParent
    ? await waitForEmbeddedLaunchMessage(request.launchId)
    : { message: request.initialMessage, attachments: [] as EmbeddedLaunchAttachment[] };
  if (waitingForParent && !context.message && context.attachments.length === 0) {
    throw new Error('Embedded launch context was not received');
  }
  const attachments = context.attachments.length > 0
    ? context.attachments
    : context.message
      ? [fallbackContextAttachment(context.message)]
      : [];
  const targetAgent = ctx.normalizeAgentId(ctx.activeAgentId.value || ctx.selectedAgentId.value);
  const sessionId = await ctx.openOrReuseFreshAgentSession(targetAgent, { reuseScope: 'none' });
  if (!sessionId) throw new Error('Unable to create a new chat session');
  await ctx.openAgentSession(sessionId, targetAgent, { skipHydration: true });
  const attachOnly = request.attachOnly || (!context.message && attachments.length > 0);
  if (attachOnly) {
    if (attachments.length === 0) throw new Error('Embedded launch attachments were not received');
    if (!ctx.applyLaunchAttachments) throw new Error('Composer does not support launch attachments');
    await ctx.applyLaunchAttachments(attachments);
    return;
  }
  if (context.message) {
    await ctx.sendAgentMessage({ content: context.message });
  }
};
