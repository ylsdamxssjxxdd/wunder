use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Line;
use ratatui::text::Span;
use ratatui::widgets::Paragraph;
use ratatui::widgets::Wrap;
use ratatui::Frame;

use super::centered_picker;
use crate::tui::theme;

/// 快捷键与警告面板：与选择视图同一套居中对话框几何与 Panel 表面。
pub(crate) fn draw_shortcuts_modal(
    frame: &mut Frame,
    area: Rect,
    lines: Vec<String>,
    _is_zh: bool,
) {
    if area.width < 20 || area.height < 8 {
        return;
    }
    let width = centered_picker::dialog_width(area);
    let content_width = width.saturating_sub(4).max(1) as usize;
    let rows: usize = lines
        .iter()
        .map(|line| {
            if line.trim().is_empty() {
                1
            } else {
                textwrap::wrap(line.as_str(), content_width).len().max(1)
            }
        })
        .sum();
    let height = (rows as u16).saturating_add(2).max(6);
    let dialog = centered_picker::centered_surface_rect(area, width, height);
    let content = centered_picker::paint_panel(frame, dialog);
    frame.render_widget(
        Paragraph::new(to_modal_lines(lines)).wrap(Wrap { trim: false }),
        content,
    );
}

fn to_modal_lines(lines: Vec<String>) -> Vec<Line<'static>> {
    lines.into_iter().map(style_modal_line).collect()
}

fn style_modal_line(line: String) -> Line<'static> {
    let trimmed = line.trim_start();
    if line.trim().is_empty() {
        return Line::from(Span::raw(String::new()));
    }
    if let Some(rendered) = style_modal_option_line(line.as_str()) {
        return rendered;
    }
    if let Some(rendered) = style_modal_preview_line(line.as_str()) {
        return rendered;
    }
    if let Some(rendered) = style_modal_labeled_line(line.as_str()) {
        return rendered;
    }
    if trimmed.starts_with('>') || trimmed.starts_with('›') {
        return Line::from(Span::styled(line, theme::modal_selected()));
    }
    if trimmed.ends_with('?') || trimmed.ends_with('？') {
        return Line::from(Span::styled(line, theme::accent_text()));
    }
    if is_modal_section_heading(trimmed) {
        return Line::from(Span::styled(line, theme::accent_text()));
    }
    Line::from(Span::styled(line, theme::secondary_text()))
}

fn style_modal_option_line(line: &str) -> Option<Line<'static>> {
    let parsed = parse_modal_option_line(line)?;
    let option_style = if parsed.selected {
        theme::accent_text().add_modifier(ratatui::style::Modifier::REVERSED)
    } else {
        theme::accent_text()
    };
    let body_style = if parsed.selected {
        theme::modal_selected()
    } else {
        theme::secondary_text()
    };
    let mut spans = vec![Span::styled(
        parsed.leading.to_string(),
        theme::secondary_text(),
    )];
    if parsed.selected {
        spans.push(Span::styled("› ".to_string(), theme::modal_selected()));
    }
    spans.push(Span::styled(parsed.option.to_string(), option_style));
    spans.push(Span::styled(" ".to_string(), body_style));
    spans.push(Span::styled(parsed.body.to_string(), body_style));
    if let Some(tag) = parsed.recommended_tag {
        spans.push(Span::styled(" ".to_string(), body_style));
        let tag_style = if parsed.selected {
            theme::brand_text().add_modifier(ratatui::style::Modifier::REVERSED)
        } else {
            theme::brand_text()
        };
        spans.push(Span::styled(tag.to_string(), tag_style));
    }
    Some(Line::from(spans))
}

struct ParsedModalOptionLine<'a> {
    leading: &'a str,
    selected: bool,
    option: &'a str,
    body: &'a str,
    recommended_tag: Option<&'a str>,
}

fn parse_modal_option_line(line: &str) -> Option<ParsedModalOptionLine<'_>> {
    let trimmed = line.trim_start();
    let leading = &line[..line.len().saturating_sub(trimmed.len())];
    let (selected, option_src) = if let Some(rest) = trimmed.strip_prefix('>') {
        (true, rest.trim_start())
    } else if let Some(rest) = trimmed.strip_prefix('›') {
        (true, rest.trim_start())
    } else {
        (false, trimmed)
    };
    let digits = option_src
        .chars()
        .take_while(|ch| ch.is_ascii_digit())
        .count();
    if digits == 0 {
        return None;
    }
    let delimiter = option_src[digits..].chars().next()?;
    if delimiter != ')' && delimiter != '.' {
        return None;
    }
    let delimiter_width = delimiter.len_utf8();
    let option = &option_src[..digits + delimiter_width];
    let rest = option_src[digits + delimiter_width..].trim_start();
    let (body, recommended_tag) = split_recommended_tag(rest);
    Some(ParsedModalOptionLine {
        leading,
        selected,
        option,
        body,
        recommended_tag,
    })
}

fn split_recommended_tag(text: &str) -> (&str, Option<&str>) {
    if let Some(body) = text.strip_suffix(" (recommended)") {
        return (body, Some("(recommended)"));
    }
    if let Some(body) = text.strip_suffix("（推荐）") {
        return (body, Some("（推荐）"));
    }
    (text, None)
}

fn style_modal_preview_line(line: &str) -> Option<Line<'static>> {
    let trimmed = line.trim_start();
    if trimmed.is_empty() {
        return None;
    }
    let leading = line.len().saturating_sub(trimmed.len());
    let prefix = &line[..leading];

    if let Some(rest) = trimmed.strip_prefix("diff ") {
        return Some(Line::from(vec![
            Span::styled(prefix.to_string(), theme::secondary_text()),
            Span::styled("diff".to_string(), theme::accent_text()),
            Span::raw(" "),
            Span::styled(rest.to_string(), theme::secondary_text()),
        ]));
    }

    if let Some(rest) = trimmed.strip_prefix("@@") {
        let body = rest.trim_start();
        let mut spans = vec![
            Span::styled(prefix.to_string(), theme::secondary_text()),
            Span::styled("@@".to_string(), theme::accent_text()),
        ];
        if !body.is_empty() {
            spans.push(Span::raw(" "));
            spans.push(Span::styled(body.to_string(), theme::secondary_text()));
        }
        return Some(Line::from(spans));
    }

    // A file-status letter only marks a patch row when it stands on its own
    // ("A  src/new.rs"). A shortcut that merely starts with the same letter
    // ("Alt + Enter") must keep its text intact instead of gaining a space.
    let marker = match trimmed.chars().next()? {
        marker @ ('A' | 'M' | 'D' | 'R') => match trimmed.chars().nth(1) {
            None => marker,
            Some(next) if next.is_whitespace() => marker,
            Some(_) => return None,
        },
        marker @ ('\u{2026}' | '+' | '-') => marker,
        _ => return None,
    };
    let rest = trimmed.get(marker.len_utf8()..)?.trim_start();
    let (prefix_style, marker_style, rest_style) = match marker {
        'A' => (
            theme::secondary_text(),
            theme::success_text().add_modifier(ratatui::style::Modifier::BOLD),
            theme::secondary_text(),
        ),
        'D' => (
            theme::secondary_text(),
            theme::danger_text(),
            theme::secondary_text(),
        ),
        'R' => (
            theme::secondary_text(),
            theme::brand_text().add_modifier(ratatui::style::Modifier::BOLD),
            theme::secondary_text(),
        ),
        'M' => (
            theme::secondary_text(),
            Style::default()
                .fg(ratatui::style::Color::Yellow)
                .add_modifier(ratatui::style::Modifier::BOLD),
            theme::secondary_text(),
        ),
        '+' => (
            theme::diff_added_prefix(),
            theme::diff_added_marker(),
            theme::diff_added_text(),
        ),
        '-' => (
            theme::diff_deleted_prefix(),
            theme::diff_deleted_marker(),
            theme::diff_deleted_text(),
        ),
        _ => (
            theme::secondary_text(),
            theme::secondary_text(),
            theme::secondary_text(),
        ),
    };
    Some(Line::from(vec![
        Span::styled(prefix.to_string(), prefix_style),
        Span::styled(marker.to_string(), marker_style),
        Span::styled(" ", prefix_style),
        Span::styled(rest.to_string(), rest_style),
    ]))
}
fn style_modal_labeled_line(line: &str) -> Option<Line<'static>> {
    let (label, value, delimiter) = split_modal_label(line)?;
    let label_style = if is_modal_primary_label(label.trim()) {
        theme::accent_text()
    } else {
        theme::secondary_text()
    };
    let value_style = if label.trim() == "tool" || label.trim() == "工具" {
        Style::default().add_modifier(ratatui::style::Modifier::BOLD)
    } else {
        theme::secondary_text()
    };
    Some(Line::from(vec![
        Span::styled(format!("{label}{delimiter}"), label_style),
        Span::styled(value.to_string(), value_style),
    ]))
}

fn split_modal_label(line: &str) -> Option<(&str, &str, char)> {
    if let Some((label, value)) = line.split_once('：') {
        return Some((label, value, '：'));
    }
    if let Some((label, value)) = line.split_once(':') {
        return Some((label, value, ':'));
    }
    None
}

fn is_modal_primary_label(label: &str) -> bool {
    matches!(
        label,
        "工具"
            | "摘要"
            | "补丁预览"
            | "队列"
            | "问题"
            | "模式"
            | "tool"
            | "summary"
            | "Patch preview"
            | "queue"
            | "question"
            | "mode"
    )
}

fn is_modal_section_heading(line: &str) -> bool {
    line.starts_with("审批操作")
        || line.starts_with("审批选项")
        || line.starts_with("Approval actions")
        || line.starts_with("Approval options")
        || line == "Options:"
        || line == "选项："
        || line.starts_with("候选路由")
        || line == "Routes:"
        || line.starts_with("routes ")
        || line == "routes (Up/Down select, Enter send, or press number):"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn to_modal_lines_keeps_selected_marker() {
        let lines = to_modal_lines(vec!["> selected".to_string(), "plain".to_string()]);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].spans[0].content.as_ref(), "> selected");
        assert_eq!(lines[1].spans[0].content.as_ref(), "plain");
    }

    #[test]
    fn to_modal_lines_styles_patch_preview_marker() {
        let lines = to_modal_lines(vec!["  A src/main.rs".to_string()]);
        assert_eq!(lines[0].spans[1].content.as_ref(), "A");
        assert_eq!(lines[0].spans[3].content.as_ref(), "src/main.rs");
    }

    #[test]
    fn to_modal_lines_styles_real_diff_preview_rows() {
        let lines = to_modal_lines(vec![
            "  diff src/main.rs".to_string(),
            "  @@".to_string(),
            "  + new".to_string(),
            "  - old".to_string(),
        ]);
        assert_eq!(lines[0].spans[1].content.as_ref(), "diff");
        assert_eq!(lines[0].spans[3].content.as_ref(), "src/main.rs");
        assert_eq!(lines[1].spans[1].content.as_ref(), "@@");
        assert_eq!(lines[2].spans[1].content.as_ref(), "+");
        assert_eq!(lines[2].spans[3].content.as_ref(), "new");
        assert_eq!(lines[3].spans[1].content.as_ref(), "-");
        assert_eq!(lines[3].spans[3].content.as_ref(), "old");
    }

    #[test]
    fn a_shortcut_line_that_starts_with_a_letter_is_not_a_patch_row() {
        let lines = to_modal_lines(vec!["Alt + Enter / Ctrl + J 换行".to_string()]);
        let rendered = lines[0]
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect::<String>();
        assert_eq!(rendered, "Alt + Enter / Ctrl + J 换行");
    }

    #[test]
    fn to_modal_lines_styles_labeled_rows() {
        let lines = to_modal_lines(vec!["工具：read_file".to_string()]);
        assert_eq!(lines[0].spans[0].content.as_ref(), "工具：");
        assert_eq!(lines[0].spans[1].content.as_ref(), "read_file");
    }

    #[test]
    fn selected_option_line_keeps_structured_spans() {
        let lines = to_modal_lines(vec!["› 1. Route (recommended)".to_string()]);
        let rendered = lines[0]
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect::<String>();
        assert_eq!(rendered, "› 1. Route (recommended)");
        assert!(lines[0].spans.len() >= 5);
    }

    #[test]
    fn parse_modal_option_line_supports_chevron_marker() {
        let parsed = parse_modal_option_line("› 2. Proceed").expect("parsed option");
        assert!(parsed.selected);
        assert_eq!(parsed.option, "2.");
        assert_eq!(parsed.body, "Proceed");
    }
}
