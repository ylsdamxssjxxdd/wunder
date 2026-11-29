//! 子智能体线程名：创建时由主模型给名，持久化在子会话标题上；没有给名、
//! 或旧行仍带着占位标题时，用任务首句回退，保证列表与详情一眼可辨。
//!
//! 这里只做纯文本处理，不读写存储：派生发生在创建（写标题）与投影（读卡片）
//! 两处，规则必须一致。

/// 早期派生子智能体时写入的占位标题。它们不是名字，投影时必须被任务首句替换。
const GENERIC_TITLES: &[&str] = &[
    "新会话",
    "新建会话",
    "未命名",
    "子智能体",
    "子智能体任务",
    "子智能体线程",
    "subagent",
    "sub-agent",
    "subagent task",
    "new chat",
    "new session",
    "untitled",
];

/// 模型显式给出的名字保留长度（卡片预览另有 128 字符上限）。
const NAME_MAX_CHARS: usize = 64;
/// 任务首句派生的标题更短：它是线索，不是完整任务。
const DERIVED_MAX_CHARS: usize = 48;

/// 既没有名字也派生不出任务时的最终回退。
pub(crate) const FALLBACK_TITLE: &str = "子智能体任务";

pub(crate) fn is_generic(title: &str) -> bool {
    let cleaned = title.trim();
    if cleaned.is_empty() {
        return true;
    }
    GENERIC_TITLES
        .iter()
        .any(|generic| cleaned.eq_ignore_ascii_case(generic))
}

fn clamp(value: &str, max_chars: usize) -> String {
    let mut text = String::new();
    for (index, ch) in value.chars().enumerate() {
        if index >= max_chars {
            text.push('…');
            break;
        }
        text.push(ch);
    }
    text
}

/// 把模型传来的名字规范为可持久化的标题；占位词与空串视为“没有给名”。
pub(crate) fn normalize_name(provided: Option<&str>) -> Option<String> {
    let cleaned = provided.map(str::trim).filter(|value| !value.is_empty())?;
    if is_generic(cleaned) {
        return None;
    }
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    Some(clamp(&collapsed, NAME_MAX_CHARS))
}

/// 任务首句：首个真正的正文行，去掉列表/标题标记与 "Task:" 这类结构标签，
/// 压缩空白后截断。派生子智能体的交办文本常以 `Task:` / `任务：` 开头、
/// 后面跟着「引用背景」，把标签当名字会让所有子线程都叫同一个词。
pub(crate) fn derive_from_task(task: &str) -> Option<String> {
    for raw in task.lines() {
        let line = strip_marker(raw.trim());
        if line.is_empty() {
            continue;
        }
        let collapsed = collapse_whitespace(line);
        if collapsed.is_empty() || collapsed.chars().all(|ch| !ch.is_alphanumeric()) {
            continue;
        }
        let (head, rest) = split_label(&collapsed);
        if is_section_label(head) {
            continue;
        }
        if is_content_label(head) {
            if rest.is_empty() {
                continue;
            }
            return Some(clamp(&collapse_whitespace(rest), DERIVED_MAX_CHARS));
        }
        return Some(clamp(&collapsed, DERIVED_MAX_CHARS));
    }
    None
}

fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 把 `Task: 正文` 拆成标签与剩余文本；没有冒号时标签就是整行。
fn split_label(line: &str) -> (&str, &str) {
    let Some(index) = line.find([':', '：']) else {
        return (line.trim_end_matches([':', '：']).trim(), "");
    };
    let head = line[..index].trim();
    let marker_len = line[index..]
        .chars()
        .next()
        .map(char::len_utf8)
        .unwrap_or(1);
    (head, line[index + marker_len..].trim())
}

fn label_key(head: &str) -> String {
    head.trim_end_matches([':', '：'])
        .trim()
        .to_lowercase()
}

/// 带内容的标签：标签后的文字可以当标题。
fn is_content_label(head: &str) -> bool {
    const LABELS: &[&str] = &[
        "task",
        "brief",
        "request",
        "prompt",
        "goal",
        "objective",
        "instruction",
        "instructions",
        "任务",
        "任务描述",
        "目标",
        "需求",
        "交办",
        "要求",
    ];
    let key = label_key(head);
    LABELS.iter().any(|label| key == *label)
}

/// 分区标签：整行都是结构，不该成为标题，也不该取后面的文字。
fn is_section_label(head: &str) -> bool {
    const LABELS: &[&str] = &[
        "background",
        "context",
        "constraints",
        "deliverable",
        "deliverables",
        "notes",
        "reference",
        "references",
        "quoted background",
        "背景",
        "上下文",
        "约束",
        "交付",
        "产物",
        "产出",
        "备注",
        "说明",
        "引用背景",
        "引用的背景",
    ];
    let key = label_key(head);
    LABELS.iter().any(|label| key == *label)
}

fn strip_marker(line: &str) -> &str {
    let without_heading = line.trim_start_matches('#').trim_start();
    let without_bullet = without_heading
        .strip_prefix("- ")
        .or_else(|| without_heading.strip_prefix("* "))
        .or_else(|| without_heading.strip_prefix("+ "))
        .or_else(|| without_heading.strip_prefix("• "))
        .unwrap_or(without_heading);
    strip_ordinal_marker(without_bullet.trim_start())
}

/// `1. ` / `1) ` / `1、` 这类编号只在后面跟空白或直接结尾时才算列表标记，
/// 避免把“2024年发票整理”开头的年份当成编号吃掉。
fn strip_ordinal_marker(line: &str) -> &str {
    let digits = line.chars().take_while(char::is_ascii_digit).count();
    if digits == 0 || digits > 3 {
        return line;
    }
    let rest = &line[digits..];
    let mut chars = rest.chars();
    let Some(marker) = chars.next() else {
        return line;
    };
    if !matches!(marker, '.' | ')' | '、') {
        return line;
    }
    let after = chars.as_str();
    if after.is_empty() {
        return line;
    }
    if after.starts_with(char::is_whitespace) {
        after.trim_start()
    } else {
        line
    }
}

/// 创建时的标题：模型给的名字优先，否则任务首句，最后兜底占位。
pub(crate) fn resolve(provided: Option<&str>, task: &str) -> String {
    normalize_name(provided)
        .or_else(|| derive_from_task(task))
        .unwrap_or_else(|| FALLBACK_TITLE.to_string())
}

/// 投影时的标题：卡片上的显式名字 → 旧行的占位标题可覆盖 → 任务/任务预览。
pub(crate) fn display(explicit: Option<&str>, title: Option<&str>, task: Option<&str>) -> String {
    normalize_name(explicit)
        .or_else(|| {
            title
                .map(str::trim)
                .filter(|value| !is_generic(value))
                .map(|value| clamp(value, NAME_MAX_CHARS))
        })
        .or_else(|| task.and_then(derive_from_task))
        .unwrap_or_else(|| FALLBACK_TITLE.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_name_survives_and_placeholder_does_not() {
        assert_eq!(
            resolve(Some("  发票整理  "), "统计目录").as_str(),
            "发票整理"
        );
        assert_eq!(resolve(Some("新会话"), "统计目录").as_str(), "统计目录");
        assert_eq!(resolve(Some("Subagent"), "统计目录").as_str(), "统计目录");
    }

    #[test]
    fn task_headline_drops_markdown_markers() {
        assert_eq!(
            resolve(None, "# 季度报表\n整理 2025 年发票并按月归档").as_str(),
            "季度报表"
        );
        assert_eq!(
            resolve(None, "1. 检查目录\n2. 统计数量").as_str(),
            "检查目录"
        );
        assert_eq!(resolve(None, "- 生成周报").as_str(), "生成周报");
        // 年份不是编号。
        assert_eq!(resolve(None, "2024年发票整理").as_str(), "2024年发票整理");
    }

    #[test]
    fn derived_title_is_bounded_and_never_empty() {
        let long = "任务".repeat(80);
        let title = resolve(None, &long);
        assert!(title.chars().count() <= DERIVED_MAX_CHARS + 1);
        assert!(title.ends_with('…'));
        assert_eq!(resolve(None, "   ").as_str(), FALLBACK_TITLE);
    }

    #[test]
    fn structural_task_prefixes_are_not_titles() {
        // 派生/交办文本常以 Task: 开头，后面才是任务；标签本身不是名字。
        assert_eq!(
            resolve(
                None,
                "Task:\n整理 2025 年发票\n\nQuoted background: 上一轮讨论过的目录"
            )
            .as_str(),
            "整理 2025 年发票"
        );
        assert_eq!(
            resolve(None, "Task: 整理 2025 年发票").as_str(),
            "整理 2025 年发票"
        );
        assert_eq!(resolve(None, "Task").as_str(), FALLBACK_TITLE);
        assert_eq!(resolve(None, "任务：\n# 统计目录").as_str(), "统计目录");
        // 分区标题整行跳过，继续找任务行。
        assert_eq!(
            resolve(None, "背景：上一轮讨论\n任务：统计目录").as_str(),
            "统计目录"
        );
        assert_eq!(
            resolve(None, "Quoted background:\n整理发票").as_str(),
            "整理发票"
        );
    }

    #[test]
    fn projection_replaces_legacy_placeholder_with_task_preview() {
        assert_eq!(
            display(None, Some("新会话"), Some("统计目录")).as_str(),
            "统计目录"
        );
        assert_eq!(
            display(Some("周报"), Some("新会话"), Some("统计目录")).as_str(),
            "周报"
        );
        assert_eq!(display(None, Some(""), None).as_str(), FALLBACK_TITLE);
    }
}
