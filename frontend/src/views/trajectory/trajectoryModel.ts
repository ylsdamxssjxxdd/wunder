/**
 * 线程轨迹的数据模型：把线程日志快照折叠成 轮次 → 步骤组 → 记录，
 * 并给出时间线投影、请求编号、折叠与虚拟行布局。
 */

import { chatPerf } from '@/utils/chatPerf'
import { timelineWarp, type IdleWarp } from './trajectoryAxis'

// W4-L: guarded clock for the heavy-history metrics. `performance` is missing in
// some non-browser hosts, and the recorder is inert while capture is off.
const perfNowMs = (): number =>
  typeof performance !== 'undefined' ? performance.now() : Date.now()

export type TrajKind = 'system' | 'user' | 'context' | 'compacted' | 'message' | 'tool' | 'subtool'

export interface TrajUsage {
  input?: number
  cacheRead?: number
  cacheWrite?: number
  output?: number
  think?: number
  reportedTotal?: number
}

export interface TrajMetrics {
  timingRecorded: boolean
  stepStartTime: number | null
  firstTokenTime: number | null
  completedTime: number | null
  usageProvided: boolean
  outputTokens: number | null
}

export interface TrajFailure {
  status: string
  code?: string
  message?: string
  retryable?: boolean
  retryAfterMs?: number
  recoveryAction?: string
  sourceStage?: string
}

export interface TrajRetry {
  attempt?: number
  maxAttempts?: number
  delaySeconds?: number
  reason?: string
  message?: string
  willRetry: boolean
}

export interface TrajCell {
  index: number
  recordId: string
  kind: TrajKind
  text: string
  previewMarkdown?: string
  inputDetail?: string
  outputDetail?: string
  thinkingDetail?: string
  schemaDetail?: string
  result?: string
  resultPreviewMarkdown?: string
  callId?: string
  toolName?: string
  isError?: boolean
  status?: string
  failure?: TrajFailure
  retry?: TrajRetry
  toolCallOnly?: boolean
  timeSeconds: number | null
  startedAt: number | null
  metrics?: TrajMetrics
  usage?: TrajUsage
}

export interface TrajGroupModel {
  title: string
  cells: TrajCell[]
  step?: number
  compaction?: boolean
  requestNumber?: number
}

export interface TrajTurnModel {
  turn: number | null
  groups: TrajGroupModel[]
}

export interface TrajRequestNumber {
  identity: string
  number: number
  turn: number | null
  step: number
  groupTitle: string
  status: 'complete' | 'running' | 'error'
  startedAt: number | null
  completedAt: number | null
  usage?: TrajUsage
  cumulativeUsage: TrajUsage
  assistantIndex: number
  failure?: TrajFailure
  retry?: TrajRetry
}

export type TimelineMode = 'sequence' | 'duration' | 'time' | 'actual'

export interface TimelineSpan {
  start: number
  end: number
  index: number
  isError: boolean
  kind: TrajKind
  label: string
  lane: number
  ttftFraction: number | null
}

export interface TimelineTurnBoundary {
  turn: number
  time: number
}

export interface TimelineModel {
  start: number
  end: number
  spans: TimelineSpan[]
  turnBoundaries: TimelineTurnBoundary[]
  /** 空闲压缩映射；仅在时长轴发生折叠时存在，刻度标签用它的 unmap 反解。 */
  warp?: IdleWarp
}

export interface TableRecord {
  turn: number | null
  section: number
  group: string
  groupStart: boolean
  turnStart: boolean
  turnEnd: boolean
  cell: TrajCell
  collapsedSummary?: string
  collapsedSummaryKind?: 'turn' | 'assistant'
}

export interface VirtualRow {
  record: TableRecord
  height: number
  key: string
}

export type Translate = (key: string, params?: Record<string, string | number>) => string

/* ------------------------------------------------------------------ */
/* 常量                                                                */
/* ------------------------------------------------------------------ */

const REQUEST_SEPARATOR = '\u0000'
const TEXT_PREVIEW_SOURCE_LIMIT = 2048
const TEXT_PREVIEW_LIMIT = 512
const USER_TURN_KEYS = ['user_turn_index', 'user_round', 'turn_index', 'turn'] as const
const STARTED_KEYS = ['started_at', 'start_time', 'started_time', 'created_at'] as const
const COMPLETED_KEYS = ['completed_at', 'end_time', 'finished_at', 'finished_time'] as const
const CONTEXT_RAW_KINDS = new Set([
  'queue', 'plan', 'approval', 'terminal', 'context', 'note', 'status', 'context_message',
])

/* ------------------------------------------------------------------ */
/* 格式化                                                              */
/* ------------------------------------------------------------------ */

/** 整数毫秒 + 千分位，如「11,049 毫秒」。 */
export function formatDurationMillis(milliseconds: number | null, t: Translate): string {
  if (milliseconds === null || !Number.isFinite(milliseconds)) return t('trajectory.unavailable')
  return t('trajectory.durationMillis', { value: Math.round(milliseconds).toLocaleString('en-US') })
}

export function formatElapsedSeconds(seconds: number | null, t: Translate): string {
  if (seconds === null || !Number.isFinite(seconds)) return t('trajectory.unavailable')
  return formatDurationMillis(seconds * 1000, t)
}

function pad2(value: number): string {
  return String(value).padStart(2, '0')
}

function pad3(value: number): string {
  return String(value).padStart(3, '0')
}

/** YYYY-MM-DD HH:mm:ss.SSS（本地时区）。 */
export function formatStartedAt(ms: number | null): string {
  if (ms === null || !Number.isFinite(ms)) return ''
  const date = new Date(ms)
  if (Number.isNaN(date.getTime())) return ''
  return `${date.getFullYear()}-${pad2(date.getMonth() + 1)}-${pad2(date.getDate())} `
    + `${pad2(date.getHours())}:${pad2(date.getMinutes())}:${pad2(date.getSeconds())}.`
    + `${pad3(date.getMilliseconds())}`
}

/** HH:mm:ss.SSS（本地时区）。 */
export function formatClock(ms: number | null): string {
  if (ms === null || !Number.isFinite(ms)) return ''
  const date = new Date(ms)
  if (Number.isNaN(date.getTime())) return ''
  return `${pad2(date.getHours())}:${pad2(date.getMinutes())}:${pad2(date.getSeconds())}.${pad3(date.getMilliseconds())}`
}

/** 有界的纯文本预览：去掉 markdown 标记并截断。 */
export function markdownPreviewText(text: string): string {
  const bounded = text.length > TEXT_PREVIEW_SOURCE_LIMIT
    ? `${text.slice(0, TEXT_PREVIEW_SOURCE_LIMIT)}…`
    : text
  const plain = bounded
    .replace(/```[^\n]*\n?([\s\S]*?)```/g, (match: string): string => {
      const body = match.replace(/^```[^\n]*\n?/, '').replace(/```\s*$/, '')
      return body.trim()
    })
    .replace(/`([^`\n]+)`/g, '$1')
    .replace(/!\[([^\]]*)\]\([^)]*\)/g, '$1')
    .replace(/\[([^\]]+)\]\(([^)]*)\)/g, '$1')
    .replace(/^#{1,6}\s+/gm, '')
    .replace(/^\s{0,3}>\s?/gm, '')
    .replace(/^(\s*)[-*+]\s+(?:\[[ xX]\]\s+)?/gm, '$1')
    .replace(/^\s*\d+\.\s+/gm, '')
    .replace(/(\*\*\*|\*\*|__|~~)/g, '')
    .replace(/<[^>]+>/g, '')
  return plain.length > TEXT_PREVIEW_LIMIT ? `${plain.slice(0, TEXT_PREVIEW_LIMIT)}…` : plain
}

/** 惰性字段：首次读取时才计算并缓存，把昂贵的 markdown 预览推迟到展示期。 */
function defineLazy<T>(target: object, key: string, compute: () => T): void {
  let ready = false
  let cached: T | undefined
  Object.defineProperty(target, key, {
    configurable: true,
    enumerable: true,
    get(): T {
      if (!ready) {
        cached = compute()
        ready = true
      }
      return cached as T
    },
  })
}

/* ------------------------------------------------------------------ */
/* 快照字段读取                                                        */
/* ------------------------------------------------------------------ */

type RawRecord = Record<string, unknown>

/** One durable trajectory record; item_index is its keyset ordinal. */
export interface TrajectoryPageRow extends RawRecord {
  item_id: string
  root_turn_id: string
  turn_id: string
  user_round: number
  item_index: number
  created_seq: number
  kind: string
  status: string
  summary: string
  started_at: number
  completed_at?: number | null
  model_round: number
  tool_name?: string | null
  stats?: unknown
  subagent?: unknown
  diagnostics?: unknown
  /** Bounded call/answer previews that ride the row; the body stays lazy. */
  args_preview?: string | null
  result_preview?: string | null
  detail?: unknown
}

interface TrajectoryRecordPage {
  trajectory: TrajectoryPageRow[]
  next_before?: number | null
  next_after?: number | null
  has_more?: boolean
  has_newer?: boolean
}

/** Merge one requested page only; never drain the whole thread in the client. */
export function mergeTrajectoryPage(
  current: readonly TrajectoryPageRow[],
  page: TrajectoryRecordPage,
  direction: 'older' | 'newer' | null,
  capacity: number,
  edges: { before: number | null; after: number | null; hasOlder: boolean; hasNewer: boolean },
): { rows: TrajectoryPageRow[]; before: number | null; after: number | null; hasOlder: boolean; hasNewer: boolean; evicted: boolean } {
  const merged = new Map((direction ? current : []).map(row => [row.item_id, row]))
  for (const row of page.trajectory) merged.set(row.item_id, row)
  const ordered = [...merged.values()].sort((left, right) => left.item_index - right.item_index)
  const limit = Math.max(1, Math.floor(capacity))
  const evicted = ordered.length > limit
  const rows = direction === 'older' ? ordered.slice(0, limit) : ordered.slice(-limit)
  const cursor = (value: unknown, fallback: number | null): number | null =>
    typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : fallback
  // Explicit server cursors use ordinals. created_seq is a version and must
  // never become before/after: PostgreSQL starts it at ordinal + 1.
  const before = direction === 'newer'
    ? evicted ? rows[0]?.item_index ?? null : edges.before
    : cursor(page.next_before, rows[0]?.item_index ?? null)
  const after = direction === 'older'
    ? evicted ? rows.at(-1)?.item_index ?? null : edges.after
    : cursor(page.next_after, rows.at(-1)?.item_index ?? null)
  return { rows, before, after, evicted,
    hasOlder: direction === 'newer' ? edges.hasOlder || evicted : Boolean(page.has_more),
    hasNewer: direction === 'older' ? edges.hasNewer || evicted : Boolean(page.has_newer) }
}

/** Rebuild ordinary turn groups without a separate round-summary mode. */
export function trajectoryPageTurns(rows: readonly TrajectoryPageRow[]): unknown[] {
  const turns = new Map<string, RawRecord & { items: RawRecord[] }>()
  for (const row of rows) {
    const root = row.root_turn_id || row.turn_id
    let turn = turns.get(root)
    if (!turn) {
      turn = { turn_id: root, user_turn_index: row.user_round, items: [] }
      turns.set(root, turn)
    }
    const isSubagent = row.kind === 'subagent_run' || row.kind === 'subagent'
    turn.items.push({ item_id: row.item_id, turn_id: row.turn_id,
      item_index: row.item_index, created_seq: row.created_seq,
      kind: row.kind, status: row.status,
      created_time: row.started_at, updated_time: row.completed_at,
      payload: { content: row.summary, tool: row.tool_name, label: row.tool_name,
        ...(isSubagent ? {} : { task: row.summary }),
        // The row owns bounded previews so the ledger can show what a tool was
        // called with and what it returned without hydrating every body.
        ...(row.args_preview ? { args: row.args_preview } : {}),
        ...(row.result_preview ? { result: row.result_preview } : {}),
        model_round: row.model_round, message_stats: row.stats,
        runtime: row.subagent, diagnostics: row.diagnostics } })
  }
  return [...turns.values()]
}

function isRecord(value: unknown): value is RawRecord {
  return value !== null && typeof value === 'object' && !Array.isArray(value)
}

function payloadOf(item: RawRecord): RawRecord {
  if (!isRecord(item.payload)) return item
  let body = item.payload
  let payload = { ...item, ...body }
  // Canonical envelopes carry identities; an arbitrary tool result named
  // payload is data and must not be recursively flattened.
  for (let depth = 0; depth < 2 && typeof body.item_id === 'string' && isRecord(body.payload); depth++) {
    body = body.payload
    payload = { ...payload, ...body }
  }
  return payload
}

function metaOf(payload: RawRecord): RawRecord {
  return isRecord(payload.meta) ? payload.meta : {}
}

function isCompactionMarkerPayload(payload: RawRecord): boolean {
  const meta = metaOf(payload)
  const type = String(meta.type ?? payload.type ?? '').trim().toLowerCase()
  return meta.manual_compaction === true || payload.manual_compaction_marker === true
    || payload.manualCompactionMarker === true || type === 'manual_compaction_marker'
    || (typeof meta.compaction_id === 'string'
      && (type === 'system_message' || Array.isArray(meta.replacement_history)))
}

function rawKindOf(item: RawRecord, payload: RawRecord): string {
  if (typeof payload.kind === 'string' && payload.kind) return payload.kind
  if (typeof item.kind === 'string' && item.kind) return item.kind
  const eventType = payload.event_type
  if (typeof eventType === 'string' && eventType) return eventType
  const metaType = metaOf(payload).type
  return typeof metaType === 'string' ? metaType : ''
}

/** 时间字段统一为毫秒时间戳；秒级数值按 1e11 阈值启发式放大。 */
function timestampMs(value: unknown): number | null {
  if (typeof value === 'number' && Number.isFinite(value)) {
    return Math.abs(value) < 1e11 ? value * 1000 : value
  }
  if (typeof value === 'string' && value) {
    const parsed = Date.parse(value)
    if (!Number.isNaN(parsed)) return parsed
  }
  return null
}

function firstTime(source: RawRecord, keys: readonly string[]): number | null {
  for (const key of keys) {
    const ms = timestampMs(source[key])
    if (ms !== null) return ms
  }
  return null
}

function rowTime(source: RawRecord, edge: 'created' | 'updated'): number | null {
  const milliseconds = source[edge === 'created' ? 'created_at_ms' : 'updated_at_ms']
  if (typeof milliseconds === 'number' && Number.isFinite(milliseconds)) return milliseconds
  return firstTime(source, [edge === 'created' ? 'created_time' : 'updated_time'])
}

function contentToText(value: unknown): string {
  if (typeof value === 'string') return value
  if (Array.isArray(value)) {
    return value.map((block): string => {
      if (typeof block === 'string') return block
      if (isRecord(block)) {
        const text = block.text ?? block.content ?? block.thinking
        return typeof text === 'string' ? text : ''
      }
      return ''
    }).filter(part => part.length > 0).join('\n')
  }
  if (isRecord(value)) {
    const text = value.text ?? value.content
    if (typeof text === 'string') return text
    return JSON.stringify(value, null, 2)
  }
  return value === null || value === undefined ? '' : String(value)
}

/** 历史数据兜底：上下文类条目没有 content 时从结构化字段取可读文本。 */
function contextFallbackText(payload: RawRecord): string {
  // 故意不含 status/stop_reason：「completed」「model_response」这类生命周期
  // 值对时间线没有信息量，宁可显示无内容也不制造噪音。
  for (const key of [
    'summary', 'message', 'reason', 'stage', 'description', 'code',
  ]) {
    const value = payload[key]
    if (typeof value === 'string' && value.trim()) return value
  }
  return ''
}

function summarizeToolResult(payload: RawRecord): string {
  // Command tools answer with `results[].stdout/stderr` (or one record), not a
  // text field. Without this the ledger row printed the tool name and nothing
  // else, and the result tab was empty although the command had run.
  const command = commandOutput(payload)
  if (command) return command
  const data = payload.data
  if (typeof data === 'string') return data
  if (isRecord(data)) {
    const nested = data.result ?? data.output ?? data.content ?? data.text
    if (typeof nested === 'string') return nested
    if (typeof data.summary === 'string') return data.summary
  }
  const fallback = payload.result ?? payload.output ?? payload.content
  return contentToText(fallback)
}

function commandOutput(payload: RawRecord): string {
  const data = payload.data
  if (!isRecord(data)) return ''
  const list = Array.isArray(data.results) && data.results.length > 0 ? data.results : [data]
  const parts: string[] = []
  for (const entry of list) {
    if (!isRecord(entry)) continue
    const stdout = typeof entry.stdout === 'string' ? entry.stdout : ''
    const stderr = typeof entry.stderr === 'string' ? entry.stderr : ''
    const exit = typeof entry.returncode === 'number' ? entry.returncode
      : typeof entry.exit_code === 'number' ? entry.exit_code : null
    if (!stdout.trim() && !stderr.trim() && exit === null) continue
    const lines: string[] = []
    const command = typeof entry.command === 'string' && entry.command.trim() ? entry.command
      : typeof entry.cmd === 'string' && entry.cmd.trim() ? entry.cmd : ''
    if (command) lines.push(`$ ${command}`)
    for (const body of [stdout, stderr]) {
      if (body.trim()) lines.push(body.replace(/\s+$/, ''))
    }
    if (exit !== null && exit !== 0) lines.push(`(exit ${exit})`)
    if (lines.length > 0) parts.push(lines.join('\n'))
  }
  return parts.join('\n\n').trim()
}

function firstNonEmptyText(...values: unknown[]): string {
  for (const value of values) {
    const text = contentToText(value).trim()
    if (text) return text
  }
  return ''
}

function finiteNonNegative(value: unknown): number | null {
  const number = typeof value === 'number' ? value
    : typeof value === 'string' && value.trim() ? Number(value) : NaN
  return Number.isFinite(number) && number >= 0 ? number : null
}

function assistantRecordedDurationSeconds(payload: RawRecord): number | null {
  const meta = metaOf(payload)
  // interaction_duration_s is elapsed time since the USER turn began. It is
  // cumulative across requests and tools, not this assistant's own duration.
  for (const stats of [payload.message_stats, payload.messageStats, meta.message_stats, meta.messageStats, payload.stats]) {
    if (!isRecord(stats)) continue
    for (const key of ['model_duration_s', 'request_duration_s', 'duration_s', 'durationSeconds']) {
      const value = finiteNonNegative(stats[key])
      if (value !== null) return value
    }
  }
  const prefill = finiteNonNegative(payload.prefill_duration_s)
  const decode = finiteNonNegative(payload.decode_duration_s)
  if (prefill !== null || decode !== null) return (prefill ?? 0) + (decode ?? 0)
  const timing = isRecord(payload.stream_timing) ? payload.stream_timing : {}
  const prefillMs = finiteNonNegative(timing.prefill_ms)
  const decodeMs = finiteNonNegative(timing.decode_ms)
  return prefillMs !== null || decodeMs !== null ? ((prefillMs ?? 0) + (decodeMs ?? 0)) / 1000 : null
}

function recordedDurationSeconds(payload: RawRecord, kind: TrajKind): number | null {
  if (kind === 'message') {
    const value = assistantRecordedDurationSeconds(payload)
    if (value !== null) return value
  }
  for (const source of [payload, metaOf(payload)]) {
    for (const key of ['duration_ms', 'durationMs']) {
      const value = finiteNonNegative(source[key])
      if (value !== null) return value / 1000
    }
    for (const key of ['duration_s', 'elapsed_s']) {
      const value = finiteNonNegative(source[key])
      if (value !== null) return value
    }
  }
  return null
}

function spanDurationSeconds(start: number | null, end: number | null, explicit: boolean, recorded: number | null): number | null {
  if (explicit && start !== null && end !== null) return end >= start ? (end - start) / 1000 : null
  if (recorded !== null) return recorded
  // Equal canonical commit timestamps do not measure execution duration.
  return start !== null && end !== null && end > start ? (end - start) / 1000 : null
}

function eventPayloadOf(payload: RawRecord): RawRecord {
  return isRecord(payload.data) ? { ...payload, ...payload.data } : payload
}

// Canonical TokenUsage fields come first; the remaining names are the
// historical provider/snapshot aliases that must keep working.
const USAGE_INPUT_KEYS = ['input_tokens', 'prompt_tokens', 'inputTokens', 'promptTokens', 'input', 'prompt'] as const
const USAGE_CACHE_READ_KEYS = [
  'cache_read_tokens', 'cached_input_tokens', 'cache_read_input_tokens',
  'cached_tokens', 'cacheReadTokens', 'cacheReadInputTokens',
] as const
const USAGE_CACHE_WRITE_KEYS = [
  'cache_write_tokens', 'cache_creation_input_tokens', 'cacheWriteTokens', 'cacheCreationInputTokens',
] as const
const USAGE_OUTPUT_KEYS = ['output_tokens', 'completion_tokens', 'outputTokens', 'completionTokens', 'output', 'completion'] as const
const USAGE_THINK_KEYS = ['reasoning_tokens', 'reasoningTokens', 'reasoning'] as const

function numericValue(value: unknown): number | undefined {
  if (typeof value === 'number' && Number.isFinite(value) && value >= 0) return value
  if (typeof value === 'string' && value.trim()) {
    const parsed = Number(value)
    if (Number.isFinite(parsed) && parsed >= 0) return parsed
  }
  return undefined
}

function numericUsage(source: RawRecord, keys: readonly string[]): number | undefined {
  for (const key of keys) {
    const value = numericValue(source[key])
    if (value !== undefined) return value
  }
  return undefined
}

/** Read every present field from exactly one object; never fill holes elsewhere. */
function usageFrom(source: RawRecord): TrajUsage | undefined {
  const usage: TrajUsage = {}
  const reportedTotal = numericUsage(source, ['total_tokens', 'totalTokens'])
  const input = numericUsage(source, USAGE_INPUT_KEYS)
  const cacheRead = numericUsage(source, USAGE_CACHE_READ_KEYS)
  const cacheWrite = numericUsage(source, USAGE_CACHE_WRITE_KEYS)
  const output = numericUsage(source, USAGE_OUTPUT_KEYS)
  const think = numericUsage(source, USAGE_THINK_KEYS)
  if (reportedTotal !== undefined) usage.reportedTotal = reportedTotal
  if (input !== undefined) usage.input = input
  if (cacheRead !== undefined) usage.cacheRead = cacheRead
  if (cacheWrite !== undefined) usage.cacheWrite = cacheWrite
  if (output !== undefined) usage.output = output
  if (think !== undefined) usage.think = think
  return Object.keys(usage).length ? usage : undefined
}

function messageStatsOf(source: RawRecord): RawRecord | undefined {
  return isRecord(source.message_stats) ? source.message_stats
    : isRecord(source.messageStats) ? source.messageStats : undefined
}

/** A flat stats object whose round made several requests is cumulative. */
function isCumulativeFlatUsage(source: RawRecord): boolean {
  const count = numericUsage(source, ['model_request_count', 'modelRequestCount'])
  return count !== undefined && count > 1
}

/**
 * A request owns one usage object. `usage` is that object (the usage of one
 * model request); `round_usage` is the aggregate of the whole user round.
 * Mixing input from the former with cache fields from the latter invents a
 * peak no request billed, so resolve one complete source instead of picking
 * fields across sources.
 *
 * Canonical TokenUsage omits zero cache buckets, so a step object may contain
 * only input/output. Those absent fields must stay absent rather than fall
 * back to a round aggregate.
 */
export function extractUsage(payload: RawRecord): TrajUsage | undefined {
  const stats = isRecord(payload.stats) ? payload.stats : undefined
  const data = isRecord(payload.data) ? payload.data : undefined
  const dataStats = data && isRecord(data.stats) ? data.stats : undefined
  const sources = [
    payload, messageStatsOf(payload), messageStatsOf(metaOf(payload)),
    stats, stats && messageStatsOf(stats), data, data && messageStatsOf(data),
    dataStats, dataStats && messageStatsOf(dataStats),
  ].filter(isRecord)
  for (const source of sources) {
    const usage = isRecord(source.usage) && usageFrom(source.usage)
    if (usage) return usage
  }
  for (const source of sources) {
    const usage = !isCumulativeFlatUsage(source) && usageFrom(source)
    if (usage) return usage
  }
  // Only older rows without evidence of multiple requests can use this fallback.
  if (sources.some(isCumulativeFlatUsage)) return undefined
  for (const source of sources) {
    for (const value of [source.round_usage, source.roundUsage]) {
      const usage = isRecord(value) && usageFrom(value)
      if (usage) return usage
    }
  }
  return undefined
}

function resolveKind(rawKind: string, payload: RawRecord): TrajKind {
  if (metaOf(payload).type === 'system_prompt') return 'system'
  if (rawKind === 'assistant_message' || rawKind === 'assistant') return 'message'
  // Mailbox deliveries are execution context, not a tool invocation. Keeping
  // them in the context lane makes handoffs visible in the same timeline as
  // the model input that consumed them.
  if (rawKind === 'subagent_message') return 'context'
  if (rawKind === 'subagent' || rawKind === 'subagent_run') return 'subtool'
  if (rawKind === 'tool_message' || rawKind === 'tool_call'
    || rawKind === 'tool_result' || rawKind === 'tool') return 'tool'
  if (rawKind === 'compaction' || rawKind === 'compacted' || rawKind === 'compaction_summary') {
    return 'compacted'
  }
  if (rawKind === 'user_message' || rawKind === 'user') return 'user'
  if (rawKind === 'system_message' || rawKind === 'system') return 'system'
  if (CONTEXT_RAW_KINDS.has(rawKind)) return 'context'
  return 'context'
}

function hasExplicitToolError(value: unknown): boolean {
  if (value === true) return true
  if (typeof value === 'string') return value.trim().length > 0
  return false
}

function isToolFailure(payload: RawRecord, status = ''): boolean {
  return hasExplicitToolError(payload.error ?? payload.is_error)
    || payload.ok === false
    || payload.success === false
    || status === 'failed'
    || status === 'error'
}

/** Normalize only bounded diagnostic fields, including imported old ledgers. */
function diagnosticText(value: unknown, limit = 2048): string | undefined {
  return typeof value === 'string' && value.trim() ? value.slice(0, limit) : undefined
}

function diagnosticNumber(value: unknown): number | undefined {
  return typeof value === 'number' && Number.isFinite(value) && value >= 0 ? value : undefined
}

function failedStatus(status: string): boolean {
  return ['failed', 'error', 'cancelled', 'interrupted', 'rejected'].includes(status)
}

export function trajectoryFailure(payload: RawRecord, status = ''): TrajFailure | undefined {
  const diagnostics = isRecord(payload.diagnostics) ? payload.diagnostics : {}
  const direct = payload.trajectory_failure ?? diagnostics.failure
  const error = isRecord(direct) ? direct : isRecord(payload.error) ? payload.error : {}
  const meta = isRecord(error.error_meta) ? error.error_meta : {}
  if (!isRecord(direct) && !failedStatus(status) && !hasExplicitToolError(payload.error ?? payload.is_error)
      && Object.keys(error).length === 0 && payload.ok !== false && payload.success !== false) return undefined
  return {
    status: diagnosticText(error.status, 48) ?? (failedStatus(status) ? status : 'failed'),
    code: diagnosticText(error.code ?? payload.code ?? payload.stop_reason, 128),
    message: diagnosticText(error.message ?? payload.error ?? payload.message),
    retryable: typeof (error.retryable ?? payload.retryable ?? meta.retryable) === 'boolean'
      ? Boolean(error.retryable ?? payload.retryable ?? meta.retryable) : undefined,
    retryAfterMs: diagnosticNumber(error.retry_after_ms ?? payload.retry_after_ms ?? meta.retry_after_ms),
    recoveryAction: diagnosticText(error.recovery_action ?? payload.recovery_action ?? meta.recovery_action, 128),
    sourceStage: diagnosticText(error.source_stage ?? payload.source_stage ?? meta.source_stage, 128),
  }
}

export function trajectoryRetry(payload: RawRecord): TrajRetry | undefined {
  const diagnostics = isRecord(payload.diagnostics) ? payload.diagnostics : {}
  const retry = payload.trajectory_retry ?? diagnostics.retry
  if (!isRecord(retry)) return undefined
  return {
    attempt: diagnosticNumber(retry.attempt),
    maxAttempts: diagnosticNumber(retry.max_attempts),
    delaySeconds: diagnosticNumber(retry.delay_s),
    reason: diagnosticText(retry.reason ?? retry.retry_reason, 128),
    message: diagnosticText(retry.message ?? retry.error),
    willRetry: retry.will_retry === true,
  }
}

/** Identical inspector fields for model failures, tool failures and recovery. */
export function trajectoryDiagnosticRows(cell: TrajCell, t: Translate): { label: string; value: string }[] {
  const rows: { label: string; value: string }[] = []
  const add = (key: string, value: string | undefined) => { if (value) rows.push({ label: t(`trajectory.${key}`), value }) }
  const failure = cell.failure
  if (failure) {
    add('errorCode', failure.code)
    add('errorMessage', failure.message)
    add('errorStage', failure.sourceStage)
    if (failure.retryable !== undefined) add('retryable', t(`trajectory.${failure.retryable ? 'yes' : 'no'}`))
    if (failure.retryAfterMs !== undefined) add('retryAfter', formatDurationMillis(failure.retryAfterMs, t))
    add('recoveryAction', failure.recoveryAction ? t(`trajectory.recovery.${failure.recoveryAction}`) : undefined)
  }
  const retry = cell.retry
  if (retry) {
    add('retryAttempts', retry.attempt === undefined ? undefined : `${retry.attempt}${retry.maxAttempts === undefined ? '' : ` / ${retry.maxAttempts}`}`)
    if (retry.delaySeconds !== undefined) add('retryDelay', formatDurationMillis(retry.delaySeconds * 1000, t))
    add('lastAttemptError', retry.message)
    add('retryReason', retry.reason)
  }
  return rows
}

function applyTrajectoryFailure(cell: TrajCell, failure: TrajFailure, endedAt: number | null): void {
  cell.failure = failure
  cell.isError = true
  cell.status = failure.status
  if (cell.retry) cell.retry = { ...cell.retry, willRetry: false }
  if (cell.metrics && cell.metrics.completedTime === null && endedAt !== null) {
    cell.metrics = { ...cell.metrics, completedTime: endedAt, timingRecorded: cell.startedAt !== null }
    if (cell.startedAt !== null) cell.timeSeconds = Math.max(0, (endedAt - cell.startedAt) / 1000)
  }
}

/* ------------------------------------------------------------------ */
/* 单元格构建                                                          */
/* ------------------------------------------------------------------ */

function buildCell(item: RawRecord, payload: RawRecord, kind: TrajKind, index: number): TrajCell {
  payload = eventPayloadOf(payload)
  const status = typeof payload.status === 'string' ? payload.status : ''
  const recordId = typeof item.item_id === 'string' ? item.item_id : String(index)
  const createdMs = rowTime(item, 'created') ?? rowTime(payload, 'created')
  const updatedMs = rowTime(item, 'updated') ?? rowTime(payload, 'updated')
  const explicitStart = firstTime(payload, STARTED_KEYS)
  const explicitEnd = firstTime(payload, COMPLETED_KEYS)
  let startedAt = explicitStart ?? createdMs
  const completedAt = ['running', 'queued', 'waiting_input', 'waiting_approval'].includes(status)
    ? null : explicitEnd ?? updatedMs
  const recordedDuration = recordedDurationSeconds(payload, kind)
  // Durable assistant rows are created when the model round is admitted, but
  // updated only after child/tool work and replay have settled.  That row
  // timestamp is bookkeeping, not the model span start.  When the runtime
  // recorded an explicit per-request duration, anchor the span at completion and
  // derive the start so delegated child work stays visibly separate.
  if (recordedDuration !== null
    && explicitStart === null
    && completedAt !== null) {
    startedAt = completedAt - recordedDuration * 1000
  }

  const cell: TrajCell = {
    index,
    recordId,
    kind,
    text: '',
    timeSeconds: null,
    startedAt,
    status,
    failure: ['message', 'tool', 'subtool', 'compacted'].includes(kind)
      || ['terminal', 'turn_terminal'].includes(rawKindOf(item, payload)) ? trajectoryFailure(payload, status) : undefined,
    retry: trajectoryRetry(payload),
  }
  const usage = extractUsage(payload)

  if (kind === 'message') {
    const contentText = contentToText(payload.content)
    // 流式壳写入 `reasoning`；会话写入器覆盖 payload 后字段名为
    // `reasoning_content`，两个来源都要读。
    const thinkingSources = [
      payload.reasoning, payload.reasoning_content, payload.thinking, payload.thought,
      payload.reasoningText, payload.thinking_content,
      isRecord(payload.meta) ? payload.meta.reasoning_content : undefined,
      isRecord(payload.meta) ? payload.meta.reasoning : undefined,
      isRecord(payload.meta) ? payload.meta.thinking : undefined,
    ]
    const thinkingText = thinkingSources.map(contentToText).find(value => value.trim()) ?? ''
    const toolCalls = payload.tool_calls
    if (!contentText.trim() && Array.isArray(toolCalls) && toolCalls.length > 0) {
      cell.text = ''
      cell.toolCallOnly = true
    } else {
      const source = contentText
      defineLazy(cell, 'text', () => markdownPreviewText(source))
      cell.previewMarkdown = source.trim() ? source : undefined
    }
    // Durable assistant rows often receive `updated_time` only after the
    // child/tool work and final replay are committed. Using that bookkeeping
    // timestamp makes the purple model span cover the whole child run. Prefer
    // an explicit per-request duration when assistant
    // start/end fields are absent; this is the same own-step duration DSH uses.
    cell.timeSeconds = spanDurationSeconds(startedAt, completedAt,
      explicitStart !== null && explicitEnd !== null, recordedDuration)
    // Assistant rows contain the model response.  The persisted row does not
    // carry the prompt that produced it, so exposing `content` as both input
    // and output makes the overview misleading.  Keep the response in the
    // output section and leave input absent until a real request payload is
    // available.
    cell.inputDetail = undefined
    cell.outputDetail = contentText.trim() ? contentText : undefined
    cell.thinkingDetail = thinkingText.trim() ? thinkingText : undefined
    cell.usage = usage
    const ttft = typeof payload.ttft_ms === 'number' && Number.isFinite(payload.ttft_ms)
      ? payload.ttft_ms
      : null
    cell.metrics = {
      timingRecorded: cell.timeSeconds !== null && startedAt !== null && completedAt !== null,
      stepStartTime: startedAt,
      firstTokenTime: ttft !== null && startedAt !== null ? startedAt + ttft : null,
      completedTime: completedAt,
      usageProvided: usage !== undefined,
      outputTokens: usage?.output ?? null,
    }
    cell.isError = cell.failure !== undefined || failedStatus(status)
  } else if (kind === 'tool' || kind === 'subtool') {
    const runtime = isRecord(payload.runtime) ? payload.runtime : undefined
    const runtimeState = runtime && isRecord(runtime.agent_state) ? runtime.agent_state : undefined
    const isSubagentRun = kind === 'subtool' && runtime !== undefined
    const subagentLabel = isSubagentRun
      ? firstNonEmptyText(
        payload.spawn_label, payload.label, runtime?.spawn_label, runtime?.label,
        runtimeState?.label, 'subagent_run',
      )
      : ''
    const subagentTask = isSubagentRun
      ? firstNonEmptyText(
        payload.task, payload.user_message, runtime?.user_message,
        runtime?.task, runtimeState?.user_message,
      )
      : ''
    const subagentSummary = isSubagentRun
      ? firstNonEmptyText(
        runtime?.summary, runtime?.latest_message, runtimeState?.message,
        runtimeState?.assistant_message, payload.summary, payload.message,
      )
      : ''
    if (isSubagentRun) {
      // DSH keeps delegated work as a distinct subtool span. Preserve the
      // child label, task and final report instead of rendering an empty
      // `subagent_run` placeholder beside the parent tool call.
      cell.text = subagentLabel
      cell.toolName = subagentLabel
      cell.inputDetail = subagentTask || undefined
      cell.outputDetail = subagentSummary || undefined
      cell.result = subagentSummary || undefined
      if (subagentSummary) defineLazy(cell, 'resultPreviewMarkdown', () => markdownPreviewText(subagentSummary))
      const runtimeStart = firstTime(runtime ?? {}, STARTED_KEYS)
      const runtimeEnd = firstTime(runtime ?? {}, COMPLETED_KEYS)
      if (runtimeStart !== null) cell.startedAt = runtimeStart
      if (runtimeStart !== null && runtimeEnd !== null) {
        cell.timeSeconds = Math.max(0, (runtimeEnd - runtimeStart) / 1000)
      }
      cell.isError = runtime?.failed === true || runtime?.status === 'failed' || status === 'failed'
      return cell
    }
    const name = typeof payload.tool === 'string' && payload.tool.trim()
      ? payload.tool
      : typeof payload.name === 'string' && payload.name.trim() ? payload.name : ''
    const args = payload.args
    const argsRaw = typeof args === 'string' ? args : isRecord(args) || Array.isArray(args)
      ? JSON.stringify(args, null, 2)
      : ''
    const resultRaw = summarizeToolResult(payload)
    cell.text = name
    cell.toolName = name || undefined
    cell.callId = typeof payload.tool_call_id === 'string' ? payload.tool_call_id : undefined
    cell.inputDetail = argsRaw.trim() ? argsRaw : undefined
    cell.outputDetail = resultRaw.trim() ? resultRaw : undefined
    cell.result = resultRaw.trim() ? resultRaw : undefined
    if (resultRaw.trim()) defineLazy(cell, 'resultPreviewMarkdown', () => markdownPreviewText(resultRaw))
    else cell.resultPreviewMarkdown = undefined
    const schema = payload.schema ?? payload.tool_schema
    if (typeof schema === 'string' && schema.trim()) cell.schemaDetail = schema
    else if (isRecord(schema)) cell.schemaDetail = JSON.stringify(schema, null, 2)
    cell.isError = isToolFailure(payload, status)
    cell.timeSeconds = spanDurationSeconds(startedAt, completedAt,
      explicitStart !== null && explicitEnd !== null, recordedDuration)
  } else if (kind === 'compacted') {
    const summaryText = contentToText(
      payload.summary_text ?? payload.summaryText ?? payload.summary_model_output ??
      payload.summaryModelOutput ?? payload.summary ??
      (payload.content === 'history' ? '' : payload.content)
    )
    const text = summaryText.trim() ? summaryText : ''
    cell.text = text
    cell.previewMarkdown = text.trim() ? text : undefined
    cell.outputDetail = text.trim() ? text : undefined
    cell.thinkingDetail = contentToText(
      payload.raw_output ?? payload.rawOutput ?? payload.summary_model_output ?? payload.summaryModelOutput
    ).trim() || undefined
    // A compaction row is a workflow result; its summary is output, not a
    // second copy of an input prompt.
    cell.inputDetail = undefined
    cell.timeSeconds = spanDurationSeconds(startedAt, completedAt,
      explicitStart !== null && explicitEnd !== null, recordedDuration)
  } else {
    let contentText = contentToText(payload.content)
    if (!contentText.trim()) contentText = contextFallbackText(payload)
    const source = contentText
    defineLazy(cell, 'text', () => markdownPreviewText(source))
    cell.previewMarkdown = source.trim() ? source : undefined
    cell.inputDetail = source.trim() ? source : undefined
    // 用户/上下文是瞬时事件（dsh 的输入通道即小刻度）：不用 updated_time
    // 兜底补时长，否则会被拉成覆盖整轮的长条，时间线输入通道因此总是塞满。
    cell.timeSeconds = startedAt !== null ? 0 : null
  }

  if (cell.failure) cell.isError = true
  return cell
}

/* ------------------------------------------------------------------ */
/* 布局折叠                                                            */
/* ------------------------------------------------------------------ */

/** 把快照的轮次列表折叠成轨迹布局。 */
export function buildTrajectoryLayout(rawTurns: unknown, t: Translate): TrajTurnModel[] {
  const turns: TrajTurnModel[] = []
  let index = 0

  for (const rawTurn of Array.isArray(rawTurns) ? rawTurns : []) {
    if (!isRecord(rawTurn)) continue
    let turnNo: number | null = null
    for (const key of USER_TURN_KEYS) {
      const value = rawTurn[key]
      if (typeof value === 'number' && Number.isFinite(value)) {
        turnNo = value
        break
      }
    }
    const items = Array.isArray(rawTurn.items) ? rawTurn.items : []

    const model: TrajTurnModel = { turn: turnNo, groups: [] }
    turns.push(model)

    const assistants = new Map<string, TrajCell>()
    const lastAssistants = new Map<string, TrajCell>()
    const pending: { item: RawRecord; payload: RawRecord; retry: boolean; scope: string }[] = []
    const unfinishedTools: { cell: TrajCell; scope: string }[] = []
    const scopeOf = (item: RawRecord, payload: RawRecord) => String(item.turn_id ?? payload.turn_id ?? rawTurn.turn_id ?? '')
    let compactionSeq = 0
    const messageGroup = (): TrajGroupModel => {
      const last = model.groups[model.groups.length - 1]
      if (last && !last.compaction && last.step === undefined) return last
      const group: TrajGroupModel = { title: t('trajectory.messages'), cells: [] }
      model.groups.push(group)
      return group
    }
    // step → 分组用 Map 索引，避免每步线性扫描 model.groups（原 O(k²)）。
    const stepGroups = new Map<number, TrajGroupModel>()
    const stepGroup = (step: number): TrajGroupModel => {
      const existing = stepGroups.get(step)
      if (existing) return existing
      const group: TrajGroupModel = { title: t('trajectory.stepLabel', { step }), cells: [], step }
      stepGroups.set(step, group)
      model.groups.push(group)
      return group
    }
    const pushCompaction = (cell: TrajCell): void => {
      compactionSeq += 1
      model.groups.push({
        title: t('trajectory.compaction', { seq: compactionSeq }),
        cells: [cell],
        compaction: true,
      })
    }

    const ordered = [...items].filter(isRecord).sort((left, right) =>
      Number(left.created_seq ?? 0) - Number(right.created_seq ?? 0)
      || Number(left.item_index ?? 0) - Number(right.item_index ?? 0))

    for (let i = 0; i < ordered.length; i += 1) {
      const item = ordered[i]
      const payload = payloadOf(item)
      const rawKind = rawKindOf(item, payload)
      if (rawKind === 'terminal' || rawKind === 'turn_terminal' || rawKind === 'llm_stream_retry') {
        if (rawKind === 'llm_stream_retry' || trajectoryFailure(payload, String(item.status ?? payload.status ?? ''))) {
          pending.push({ item, payload, retry: rawKind === 'llm_stream_retry', scope: scopeOf(item, payload) })
        }
        continue
      }
      if ((rawKind === 'assistant_message' || rawKind === 'system_message' || rawKind === 'system') && isCompactionMarkerPayload(payload)) continue
      // progress/workspace_update/model_usage 是传输态或统计
      // 通知，成功的轮次终止只是生命周期回执；后端已不再入账，这里跳过历史
      // 遗留数据（不占用记录索引）。
      if (
        rawKind === 'progress' || rawKind === 'workspace_update'
        || rawKind === 'model_usage'
        || rawKind === 'thread_turn_started' || rawKind === 'model_call'
      ) continue
      // 历史脏数据：队列瞬态（含 user_withdrew 等取消回执）、会话写入器重复
      // 落账的工具结果（tool_call 条目已合并参数与结果）、命令子会话生命周期、
      // 知识检索与 hook 通知 —— 对轨迹都没有可读价值，一律不占记录索引。
      if (
        rawKind === 'queue' || rawKind.startsWith('queue_')
        || rawKind === 'tool_message' || rawKind.startsWith('command_session')
        || rawKind === 'knowledge_request' || rawKind.startsWith('hook/')
      ) continue
      const kind = resolveKind(rawKind, payload)
      const cell = buildCell(item, payload, kind, index)
      index += 1

      // tool_call 与紧随其后的 tool_result 合并成一条记录。
      if (kind === 'tool' && rawKind === 'tool_call') {
        const callId = payload.tool_call_id
        for (let j = i + 1; j < ordered.length; j += 1) {
          const candidate = ordered[j]
          const candidatePayload = payloadOf(candidate)
          if (rawKindOf(candidate, candidatePayload) !== 'tool_result') continue
          if (callId !== undefined && candidatePayload.tool_call_id !== callId) continue
          const resultRaw = summarizeToolResult(candidatePayload)
          if (resultRaw.trim()) {
            cell.result = resultRaw
            cell.outputDetail = resultRaw
            defineLazy(cell, 'resultPreviewMarkdown', () => markdownPreviewText(resultRaw))
          }
          const candidateStatus = typeof candidate.status === 'string' ? candidate.status : ''
          cell.status = candidateStatus || 'completed'
          cell.failure = trajectoryFailure(candidatePayload, candidateStatus)
          if (isToolFailure(candidatePayload, candidateStatus)) cell.isError = true
          const candidateStart = firstTime(candidatePayload, STARTED_KEYS)
            ?? cell.startedAt ?? rowTime(candidate, 'created')
          const candidateEnd = firstTime(candidatePayload, COMPLETED_KEYS)
            ?? rowTime(candidate, 'updated')
          if (candidateStart !== null && candidateEnd !== null) {
            const duration = spanDurationSeconds(candidateStart, candidateEnd,
              firstTime(candidatePayload, STARTED_KEYS) !== null && firstTime(candidatePayload, COMPLETED_KEYS) !== null,
              recordedDurationSeconds(eventPayloadOf(candidatePayload), kind))
            if (duration !== null) {
              cell.timeSeconds = duration
              cell.startedAt = candidateEnd - duration * 1000
            }
          }
          ordered.splice(j, 1)
          break
        }
      }

      if (kind === 'message') {
        const scope = scopeOf(item, payload)
        assistants.set(`${scope}:${payload.model_round ?? 0}`, cell)
        lastAssistants.set(scope, cell)
        const step = payload.model_round
        if (typeof step === 'number' && Number.isFinite(step)) {
          stepGroup(step).cells.push(cell)
        } else {
          messageGroup().cells.push(cell)
        }
      } else if (kind === 'compacted') {
        pushCompaction(cell)
      } else if (kind === 'tool' || kind === 'subtool') {
        if (kind === 'tool' && !cell.result && !cell.failure?.message && !cell.failure?.code && (cell.status === 'running' || failedStatus(cell.status ?? ''))) {
          unfinishedTools.push({ cell, scope: scopeOf(item, payload) })
        }
        const step = payload.model_round
        if (typeof step === 'number' && Number.isFinite(step)) {
          stepGroup(step).cells.push(cell)
        } else {
          const last = model.groups[model.groups.length - 1]
          if (last && last.step !== undefined && !last.compaction) {
            last.cells.push(cell)
          } else {
            stepGroup(1).cells.push(cell)
          }
        }
      } else {
        messageGroup().cells.push(cell)
      }
    }
    for (const event of pending) {
      const { item, payload, scope } = event
      const target = assistants.get(`${scope}:${payload.model_round ?? 0}`)
        ?? (event.retry ? undefined : lastAssistants.get(scope))
      if (event.retry) {
        if (target) target.retry = trajectoryRetry({ trajectory_retry: payload })
        continue
      }
      const failure = trajectoryFailure(payload, String(item.status ?? payload.status ?? 'failed'))
      if (!failure) continue
      const endedAt = firstTime(payload, COMPLETED_KEYS) ?? firstTime(item, ['updated_time', 'created_time'])
      if (target) applyTrajectoryFailure(target, failure, endedAt)
      else {
        // Admission can fail before a model request exists. Keep that failure
        // visible instead of incorrectly attaching it to a different execution.
        const fallback = buildCell(item, payload, 'context', index++)
        if (!fallback.text) Object.defineProperty(fallback, 'text', { value: failure.message ?? failure.code ?? t('trajectory.stateFailed'), enumerable: true, configurable: true })
        applyTrajectoryFailure(fallback, failure, endedAt)
        messageGroup().cells.push(fallback)
      }
      for (const tool of unfinishedTools) {
        if (tool.scope !== scope) continue
        applyTrajectoryFailure(tool.cell, { status: 'interrupted', code: 'INTERRUPTED', message: t('trajectory.toolInterrupted') }, endedAt)
      }
    }
    for (const cell of assistants.values()) {
      if (cell.retry && cell.status !== 'running') cell.retry = { ...cell.retry, willRetry: false }
    }
  }

  return turns
}

/* ------------------------------------------------------------------ */
/* 请求编号                                                            */
/* ------------------------------------------------------------------ */

export function requestIdentity(turn: number | null, groupTitle: string): string {
  return `${turn ?? 'none'}${REQUEST_SEPARATOR}${groupTitle}`
}

function addUsage(target: TrajUsage, usage: TrajUsage | undefined): void {
  if (!usage) return
  for (const key of ['input', 'cacheRead', 'cacheWrite', 'output', 'think'] as const) {
    const value = usage[key]
    if (typeof value === 'number' && Number.isFinite(value)) {
      target[key] = (target[key] ?? 0) + value
    }
  }
}

/** 按会话顺序给「第 N 步」组编号并累计用量。 */
export function buildRequestNumbers(turns: readonly TrajTurnModel[]): TrajRequestNumber[] {
  const requests: TrajRequestNumber[] = []
  const cumulative: TrajUsage = {}
  for (const turn of turns) {
    for (const group of turn.groups) {
      if (group.compaction || group.step === undefined) continue
      const messageCell = group.cells.find(cell => cell.kind === 'message')
      if (!messageCell) continue
      addUsage(cumulative, messageCell.usage)
      const status: TrajRequestNumber['status'] = messageCell.isError
        ? 'error'
        : messageCell.status === 'running' || messageCell.metrics?.completedTime == null ? 'running' : 'complete'
      group.requestNumber = requests.length + 1
      requests.push({
        identity: requestIdentity(turn.turn, group.title),
        number: requests.length + 1,
        turn: turn.turn,
        step: group.step,
        groupTitle: group.title,
        status,
        startedAt: messageCell.startedAt,
        completedAt: messageCell.metrics?.completedTime ?? null,
        usage: messageCell.usage,
        cumulativeUsage: { ...cumulative },
        assistantIndex: messageCell.index,
        failure: messageCell.failure,
        retry: messageCell.retry,
      })
    }
  }
  return requests
}

/* ------------------------------------------------------------------ */
/* 逐步 token 直方图                                                    */
/* ------------------------------------------------------------------ */

export function cacheHitPercent(usage: TrajUsage): number | null {
  const count = (value: number | undefined): number =>
    typeof value === 'number' && Number.isFinite(value) && value > 0 ? value : 0
  const cacheRead = count(usage.cacheRead)
  const prompt = count(usage.input) + cacheRead + count(usage.cacheWrite)
  if (cacheRead <= 0 || prompt <= 0) return null
  return Math.round((cacheRead / prompt) * 100)
}

export interface StepUsageBar {
  requestNumber: number
  turn: number | null
  step: number
  assistantIndex: number
  startedAt: number | null
  completedAt: number | null
  reported: boolean
  input: number
  cacheRead: number
  cacheWrite: number
  output: number
  total: number
  delta: number | null
}

export interface StepUsageBars {
  bars: StepUsageBar[]
  max: number
  totalSum: number
  maxTotal: number
  totalGross: number
  reportedCount: number
}

/**
 * 把请求编号列表投影成逐步用量直方图：每一步（模型请求）一根柱。
 * 每根柱带两个可选值：total 为该步全部消耗（输入 + 缓存读 + 缓存写 + 输出），
 * delta 为相对上一步的新增占用 delta = max(0, 本步总量 − 上一步总量)。
 * 模型请求的输入包含累积上下文，直接画总量会单调递增、掩盖真正膨胀的
 * 步骤，因此新增占用视图取增量；压缩上下文后总量回落的步增量为 0。
 * 未上报用量的步以 reported=false 标出，由视图降级显示，不参与增量链。
 */
export function buildStepUsageBars(requests: readonly TrajRequestNumber[]): StepUsageBars {
  const bars: StepUsageBar[] = []
  let max = 0
  let totalSum = 0
  let maxTotal = 0
  let totalGross = 0
  let reportedCount = 0
  let previousTotal: number | null = null
  for (const request of requests) {
    const usage = request.usage
    const reported = usage != null && (usage.input != null || usage.output != null || usage.cacheRead != null || usage.cacheWrite != null)
    const pick = (key: keyof TrajUsage): number => {
      const value = reported ? usage?.[key] : undefined
      return typeof value === 'number' && Number.isFinite(value) && value >= 0 ? value : 0
    }
    const input = pick('input')
    const cacheRead = pick('cacheRead')
    const cacheWrite = pick('cacheWrite')
    const output = pick('output')
    const total = input + cacheRead + cacheWrite + output
    let delta: number | null = null
    if (reported) {
      reportedCount += 1
      delta = previousTotal === null ? total : Math.max(0, total - previousTotal)
      previousTotal = total
      totalSum += delta
      if (delta > max) max = delta
      totalGross += total
      if (total > maxTotal) maxTotal = total
    }
    bars.push({
      requestNumber: request.number,
      turn: request.turn,
      step: request.step,
      assistantIndex: request.assistantIndex,
      startedAt: request.startedAt,
      completedAt: request.completedAt,
      reported,
      input,
      cacheRead,
      cacheWrite,
      output,
      total,
      delta,
    })
  }
  return { bars, max, totalSum, maxTotal, totalGross, reportedCount }
}

/* ------------------------------------------------------------------ */
/* 时间线投影                                                          */
/* ------------------------------------------------------------------ */

function laneFor(kind: TrajKind): number {
  if (kind === 'tool' || kind === 'subtool') return 2
  if (kind === 'message' || kind === 'compacted') return 1
  return 0
}

function finite(value: number | null | undefined): value is number {
  return value !== null && value !== undefined && Number.isFinite(value)
}

function cellRange(cell: TrajCell): { start: number; end: number } | null {
  if (!finite(cell.startedAt)) return null
  const durationMs = finite(cell.timeSeconds) ? Math.max(0, cell.timeSeconds * 1000) : 0
  return { start: cell.startedAt, end: cell.startedAt + durationMs }
}

function ttftFractionFor(cell: TrajCell): number | null {
  const metrics = cell.metrics
  if (!metrics?.timingRecorded) return null
  const { stepStartTime, firstTokenTime, completedTime } = metrics
  if (!finite(stepStartTime) || !finite(firstTokenTime) || !finite(completedTime)) return null
  const total = completedTime - stepStartTime
  if (total <= 0) return null
  return Math.min(1, Math.max(0, (firstTokenTime - stepStartTime) / total))
}

function spanFor(cell: TrajCell, start: number, end: number): TimelineSpan {
  return {
    start,
    end,
    index: cell.index,
    isError: cell.isError === true,
    kind: cell.kind,
    label: cell.text,
    lane: laneFor(cell.kind),
    ttftFraction: ttftFractionFor(cell),
  }
}

/** 把每条记录投影到稳定的三通道时间线。 */
function deriveTimelineUninstrumented(
  turns: readonly TrajTurnModel[],
  mode: TimelineMode = 'sequence',
): TimelineModel | null {
  if (mode !== 'sequence') {
    // 时长轴始终表示真实经过时间；紧凑等宽视图由 sequence 模式承担。
    // 压缩空闲曾让同一线程在不同数据源下拥有两套坐标，已移除。
    return deriveTimedTimeline(turns, mode === 'duration' || mode === 'actual')
  }
  const spans: TimelineSpan[] = []
  const turnBoundaries: TimelineTurnBoundary[] = []
  for (const turn of turns) {
    const cells = turn.groups.flatMap(group => group.cells)
    if (cells.length === 0) continue
    if (turn.turn !== null) {
      turnBoundaries.push({ turn: turn.turn, time: spans.length })
    }
    spans.push(...cells.map((cell, offset): TimelineSpan =>
      spanFor(cell, spans.length + offset, spans.length + offset + 1)))
  }
  if (spans.length === 0) return null
  return { start: 0, end: spans.length, spans, turnBoundaries }
}

/**
 * W4-L instrumentation seam: trajectory layout is the cost of projecting the
 * ledger onto the timeline, so it is recorded once per call. Both the sequence
 * and the timed layout run inside the measured span.
 */
export function deriveTimeline(
  turns: readonly TrajTurnModel[],
  mode: TimelineMode = 'sequence',
): TimelineModel | null {
  const startedAt = perfNowMs()
  try {
    return deriveTimelineUninstrumented(turns, mode)
  } finally {
    chatPerf.recordTrajectoryLayout(perfNowMs() - startedAt)
  }
}

function deriveTimedTimeline(
  turns: readonly TrajTurnModel[],
  actualDuration: boolean,
): TimelineModel | null {
  const timedTurns = turns.flatMap((turn) => {
    const rawSpans = turn.groups.flatMap(group => group.cells.flatMap((cell): TimelineSpan[] => {
      const range = cellRange(cell)
      if (range === null) return []
      return [{ ...spanFor(cell, range.start, range.end) }]
    }))
    return rawSpans.length === 0 ? [] : [{ turn: turn.turn, rawSpans }]
  })
  const rawSpans = timedTurns.flatMap(turn => turn.rawSpans)
  if (rawSpans.length === 0) return null

  const spans: TimelineSpan[] = []
  const turnBoundaries: TimelineTurnBoundary[] = []
  // 用循环累加求 min/max，避免对大数组做 Math.min(...) / Math.max(...) 展开。
  let start = Infinity
  let end = -Infinity
  for (const turn of timedTurns) {
    let turnStart = Infinity
    for (const span of turn.rawSpans) {
      const projectedEnd = actualDuration ? span.end : span.start
      spans.push({ ...span, end: projectedEnd })
      if (span.start < turnStart) turnStart = span.start
      if (span.start < start) start = span.start
      if (projectedEnd > end) end = projectedEnd
    }
    if (turn.turn !== null) {
      turnBoundaries.push({ turn: turn.turn, time: turnStart })
    }
  }

  return { start, end, spans, turnBoundaries }
}

/** 选区覆盖的记录索引集合。 */
export function timelineFocusIndexes(
  turns: readonly TrajTurnModel[],
  range: { start: number; end: number },
  mode: TimelineMode = 'sequence',
): ReadonlySet<number> {
  const model = deriveTimeline(turns, mode)
  return new Set(
    model?.spans
      .filter(span => span.start <= range.end && span.end >= range.start)
      .map(span => span.index) ?? [],
  )
}

/* ------------------------------------------------------------------ */
/* 台账记录与折叠                                                      */
/* ------------------------------------------------------------------ */

/** 轮次列表 → 扁平台账记录。 */
export function flattenRecords(turns: readonly TrajTurnModel[]): TableRecord[] {
  const records: TableRecord[] = []
  for (const turn of turns) {
    const turnStart = records.length
    for (const group of turn.groups) {
      const groupStart = records.length
      for (const cell of group.cells) {
        records.push({
          turn: turn.turn,
          section: 0,
          group: group.title,
          groupStart: false,
          turnStart: false,
          turnEnd: false,
          cell,
        })
      }
      if (records.length > groupStart) records[groupStart].groupStart = true
    }
    // Group identities annotate rows; they must not reorder durable events.
    const ordered = records.slice(turnStart).sort((left, right) => left.cell.index - right.cell.index)
    for (let index = 0; index < ordered.length; index += 1) records[turnStart + index] = ordered[index]!
    if (records.length > turnStart) {
      records[turnStart].turnStart = true
      records[records.length - 1].turnEnd = true
    }
  }
  return records
}

function recordNeedle(record: TableRecord): string {
  return [
    record.cell.text,
    record.cell.toolName ?? '',
    record.cell.inputDetail ?? '',
    record.cell.outputDetail ?? '',
    record.cell.result ?? '',
    record.cell.failure?.code ?? '',
    record.cell.failure?.message ?? '',
    record.cell.retry?.message ?? '',
  ].join('\n').toLowerCase()
}

/** 搜索过滤：文本不匹配的记录整行隐藏。 */
export function filterRecords(
  records: readonly TableRecord[],
  query: string,
): readonly TableRecord[] {
  const needle = query.trim().toLowerCase()
  if (!needle) return records
  return records.filter(record => recordNeedle(record).includes(needle))
}

/** Bounded, linear fold facts, keyed by user turn and stable assistant record ID. */
export function buildFoldGroups(records: readonly TableRecord[]) {
  const turns = new Map<number, { first: number; hidden: number; steps: Set<string>; tools: number; turnEnd: boolean }>()
  const assistants = new Map<string, { end: number; count: number; names: string[] }>()
  const toolOwners = new Map<number, string>()
  const requestGroups = new Set<string>()
  let assistant: { key: string; turn: number | null } | null = null
  for (let index = 0; index < records.length; index += 1) {
    const record = records[index]!
    const tool = record.cell.kind === 'tool' || record.cell.kind === 'subtool'
    if (record.cell.kind === 'message') requestGroups.add(requestIdentity(record.turn, record.group))
    if (record.turn !== null) {
      let turn = turns.get(record.turn)
      if (record.cell.kind !== 'system') {
        if (!turn) {
          turn = { first: index, hidden: 0, steps: new Set(), tools: 0, turnEnd: record.turnEnd }
          turns.set(record.turn, turn)
        } else {
          turn.hidden += 1
          if (record.group) turn.steps.add(record.group)
          if (tool) turn.tools += 1
        }
      }
      if (turn) turn.turnEnd = record.turnEnd
    }
    if (tool && assistant && assistant.turn === record.turn) {
      let group = assistants.get(assistant.key)
      if (!group) {
        group = { end: index + 1, count: 0, names: [] }
        assistants.set(assistant.key, group)
      }
      group.end = index + 1
      group.count += 1
      const name = record.cell.toolName || record.cell.text.split(' · ')[0] || ''
      if (name && group.names.length < 8 && !group.names.includes(name)) group.names.push(name)
      toolOwners.set(record.cell.index, assistant.key)
    } else {
      assistant = record.cell.kind === 'message'
        ? { key: trajectoryRecordId(record.cell), turn: record.turn } : null
    }
  }
  for (const [turn, group] of turns) {
    for (const step of group.steps) {
      if (!requestGroups.has(requestIdentity(turn, step))) group.steps.delete(step)
    }
  }
  return { turns, assistants, toolOwners }
}

/** Preserve headers and first content; calls fold only the following tool rows. */
export function collapseTurnRecords(
  records: readonly TableRecord[],
  collapsedTurns: ReadonlySet<number | null>,
  collapsedAssistants: ReadonlySet<string>,
  t: Translate,
): readonly TableRecord[] {
  if (collapsedTurns.size === 0 && collapsedAssistants.size === 0) return records
  const groups = buildFoldGroups(records)
  const output: TableRecord[] = []
  for (let index = 0; index < records.length; index += 1) {
    const record = records[index]!
    const turn = record.turn === null ? undefined : groups.turns.get(record.turn)
    if (record.turn !== null && collapsedTurns.has(record.turn) && turn && turn.hidden > 0) {
      if (record.cell.kind === 'system') output.push(record)
      else if (turn.first === index) {
        output.push({ ...record, turnEnd: false })
        output.push({ ...record, groupStart: false, turnStart: false, turnEnd: turn.turnEnd,
          collapsedSummary: t('trajectory.summaryTurn', { steps: turn.steps.size, tools: turn.tools }),
          collapsedSummaryKind: 'turn' })
      }
      continue
    }
    const key = trajectoryRecordId(record.cell)
    const calls = record.cell.kind === 'message' && collapsedAssistants.has(key)
      ? groups.assistants.get(key) : undefined
    if (calls) {
      output.push({ ...record, turnEnd: false })
      const names = calls.names.length ? ` · ${calls.names.join(', ')}` : ''
      output.push({ ...record, groupStart: false, turnStart: false,
        turnEnd: records[calls.end - 1]!.turnEnd,
        collapsedSummary: t('trajectory.summaryAssistantTools', { count: calls.count }) + names,
        collapsedSummaryKind: 'assistant' })
      index = calls.end - 1
    } else output.push(record)
  }
  return output
}

const ROW_PX = 30
const ROW_SUMMARY_PX = 20

/** 固定行高的虚拟行布局（一条记录一行）。 */
export function groupVirtualRows(
  records: readonly TableRecord[],
): { rows: VirtualRow[] } {
  const rows: VirtualRow[] = []
  records.forEach((record, index) => {
    rows.push({
      record,
      height: record.collapsedSummary ? ROW_SUMMARY_PX : ROW_PX,
      key: `${record.turn ?? 'none'}-${record.group}-${record.cell.recordId}-${index}`,
    })
  })
  return { rows }
}

/** 台账记录的稳定标识。 */
export function trajectoryRecordId(cell: TrajCell): string {
  return cell.recordId || String(cell.index)
}
