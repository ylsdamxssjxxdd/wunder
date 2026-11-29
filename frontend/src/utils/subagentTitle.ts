/**
 * Subagent display names shared by the live projection and the normalized
 * message payload. Mirrors the runtime rule: a model-provided name wins, a
 * legacy placeholder is ignored, then the task's first line is used. Keeping
 * one implementation means the dock row and the detail header cannot disagree.
 */

const GENERIC_TITLES = [
  '新会话',
  '新建会话',
  '未命名',
  '子智能体',
  '子智能体任务',
  '子智能体线程',
  'subagent',
  'sub-agent',
  'subagent task',
  'task',
  '任务',
  'new chat',
  'new session',
  'untitled'
];

const NAME_MAX_CHARS = 64;
const DERIVED_MAX_CHARS = 48;
export const SUBAGENT_FALLBACK_TITLE = '子智能体任务';

const collapse = (value: string): string => value.split(/\s+/).filter(Boolean).join(' ');
const clamp = (value: string, maxChars: number): string => {
  const chars = Array.from(value);
  return chars.length > maxChars ? `${chars.slice(0, maxChars).join('')}…` : value;
};

export const isGenericSubagentTitle = (value: unknown): boolean => {
  const text = String(value || '').trim();
  if (!text) return true;
  return GENERIC_TITLES.some((generic) => text.toLowerCase() === generic.toLowerCase());
};

/**
 * Old child briefs were wrapped as `Task:\n正文` (or `任务：正文`). The wrapper
 * is not part of the task and must not become the row title.
 */
export const stripSubagentTaskWrapper = (value: unknown): string => {
  const lines = String(value || '').replace(/\r/g, '').split('\n');
  let start = 0;
  while (start < lines.length && !lines[start].trim()) start += 1;
  while (start < lines.length) {
    const match = lines[start].match(/^(?:task|任务)\s*[:：]\s*/i);
    if (!match) break;
    const remainder = lines[start].slice(match[0].length).trim();
    if (remainder) {
      lines[start] = remainder;
      break;
    }
    start += 1;
    while (start < lines.length && !lines[start].trim()) start += 1;
  }
  return lines.slice(start).join('\n').trim();
};

const stripMarker = (line: string): string => {
  const withoutHeading = line.replace(/^#+\s*/, '');
  const withoutBullet = withoutHeading.replace(/^[-*+•]\s+/, '');
  // `1. ` / `1) ` / `1、` are list markers only when followed by whitespace,
  // so a year such as "2024年..." is left intact.
  return withoutBullet.replace(/^\d{1,3}[.)、](?=\s)\s*/, '');
};

/** A model-provided name, or null when it is empty or a legacy placeholder. */
export const normalizeSubagentName = (value: unknown): string | null => {
  const text = stripSubagentTaskWrapper(value);
  if (!text || isGenericSubagentTitle(text)) return null;
  const collapsed = collapse(text);
  return collapsed ? clamp(collapsed, NAME_MAX_CHARS) : null;
};

/** The first meaningful task line, without markdown/list decorations. */
export const deriveSubagentTaskTitle = (value: unknown): string | null => {
  const text = stripSubagentTaskWrapper(value);
  const line = text.split('\n').map((entry) => entry.trim()).find(Boolean);
  if (!line) return null;
  const collapsed = collapse(stripMarker(line));
  return collapsed ? clamp(collapsed, DERIVED_MAX_CHARS) : null;
};

/**
 * Card title: an explicit spawner name, then a non-placeholder child title,
 * then the task brief. A raw session id is never returned here.
 */
export const resolveSubagentDisplayTitle = (
  explicit: unknown,
  title: unknown,
  task: unknown
): string => normalizeSubagentName(explicit)
  || normalizeSubagentName(title)
  || deriveSubagentTaskTitle(task)
  || SUBAGENT_FALLBACK_TITLE;
