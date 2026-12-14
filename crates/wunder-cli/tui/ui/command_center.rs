use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};
use ratatui::Frame;
use unicode_width::UnicodeWidthStr;

use crate::tui::app::{CommandCenterRow, CommandCenterView};
use crate::tui::theme;

pub(crate) fn draw(
    frame: &mut Frame,
    area: Rect,
    view: CommandCenterView,
    is_zh: bool,
    docked: bool,
) -> Vec<(String, Rect)> {
    frame.render_widget(Clear, area);
    if area.width < 32 || area.height < 8 {
        let text = if is_zh {
            "终端过窄，请扩大窗口以打开任务中心"
        } else {
            "Terminal too small for the thread center"
        };
        frame.render_widget(Paragraph::new(text).wrap(Wrap { trim: false }), area);
        return Vec::new();
    }
    let sections = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(if docked { 5 } else { 4 }),
            Constraint::Min(4),
            Constraint::Length(2),
        ])
        .split(area);
    draw_header(frame, sections[0], &view, is_zh, docked);
    let rows = if view.help {
        draw_help(frame, sections[1], is_zh);
        Vec::new()
    } else if !docked && sections[1].width >= 90 {
        let columns = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([
                Constraint::Percentage(58),
                Constraint::Length(1),
                Constraint::Percentage(42),
            ])
            .split(sections[1]);
        let rows = draw_rows(frame, columns[0], &view, is_zh, false);
        draw_divider(frame, columns[1]);
        draw_details(frame, columns[2], &view, is_zh);
        rows
    } else {
        draw_rows(frame, sections[1], &view, is_zh, docked)
    };
    draw_footer(frame, sections[2], &view, is_zh, docked);
    rows
}

pub(crate) fn draw_divider(frame: &mut Frame, area: Rect) {
    if area.is_empty() {
        return;
    }
    let lines = (0..area.height)
        .map(|_| Line::from(Span::styled("│", theme::secondary_text())))
        .collect::<Vec<_>>();
    frame.render_widget(Paragraph::new(lines), area);
}

fn draw_header(frame: &mut Frame, area: Rect, view: &CommandCenterView, is_zh: bool, docked: bool) {
    let title = if is_zh { "任务中心" } else { "Threads" };
    let tabs = view
        .filter_counts
        .iter()
        .map(|(name, count)| {
            if name == &view.filter {
                format!("[{name} {count}]")
            } else {
                format!("{name} {count}")
            }
        })
        .collect::<Vec<_>>();
    let mut title_spans = vec![Span::styled(
        title,
        Style::default().add_modifier(ratatui::style::Modifier::BOLD),
    )];
    if !docked {
        title_spans.push(Span::styled(
            format!(
                "  {}: {}",
                if is_zh { "筛选" } else { "Filter" },
                view.filter
            ),
            theme::secondary_text(),
        ));
    }
    title_spans.push(Span::styled(
        format!("  {}: {}", if is_zh { "分组" } else { "Group" }, view.group),
        theme::secondary_text(),
    ));
    let mut lines = vec![Line::from(title_spans)];
    if docked {
        lines.extend(
            wrap_tab_labels(&tabs, area.width)
                .into_iter()
                .map(|row| Line::from(Span::styled(row, theme::secondary_text()))),
        );
    } else {
        lines.push(Line::from(Span::styled(
            tabs.join(" "),
            theme::secondary_text(),
        )));
    }
    lines.push(Line::from(Span::styled(
        truncate(&view.tunnel.line(is_zh), area.width as usize),
        tunnel_tone(view.tunnel.phase, view.tunnel.dropped_frames),
    )));
    lines.push(Line::from(Span::styled(
        "─".repeat(area.width as usize),
        theme::secondary_text(),
    )));
    frame.render_widget(Paragraph::new(lines), area);
}

fn wrap_tab_labels(labels: &[String], width: u16) -> Vec<String> {
    let mut rows = vec![String::new()];
    for label in labels {
        let current = rows.last_mut().expect("one tab row");
        let gap = usize::from(!current.is_empty());
        if !current.is_empty()
            && UnicodeWidthStr::width(current.as_str())
                + gap
                + UnicodeWidthStr::width(label.as_str())
                > usize::from(width)
        {
            rows.push(label.clone());
        } else {
            if !current.is_empty() {
                current.push(' ');
            }
            current.push_str(label);
        }
    }
    rows
}

/// Congestion is the one condition that must not read as a healthy link.
fn tunnel_tone(phase: crate::interlink_tunnel::TunnelPhase, dropped_frames: u64) -> Style {
    if dropped_frames > 0 || matches!(phase, crate::interlink_tunnel::TunnelPhase::Reconnecting) {
        return theme::warning_text();
    }
    theme::secondary_text()
}

enum TaskDisplayRow {
    Group { label: String, count: usize },
    Task(usize),
    ShowMore,
}

impl TaskDisplayRow {
    fn height(&self, compact: bool) -> usize {
        match self {
            Self::Task(_) if compact => 2,
            _ => 1,
        }
    }
}

fn display_rows(view: &CommandCenterView) -> Vec<TaskDisplayRow> {
    let mut counts = std::collections::HashMap::new();
    for row in &view.rows {
        *counts.entry(row.group.as_str()).or_insert(0usize) += 1;
    }
    let mut entries = Vec::new();
    let mut previous_group = None;
    for (index, row) in view.rows.iter().enumerate() {
        if previous_group != Some(row.group.as_str()) {
            let count = counts.get(row.group.as_str()).copied().unwrap_or(0);
            entries.push(TaskDisplayRow::Group {
                label: row.group.clone(),
                count,
            });
            previous_group = Some(row.group.as_str());
        }
        entries.push(TaskDisplayRow::Task(index));
    }
    if view.show_more {
        entries.push(TaskDisplayRow::ShowMore);
    }
    entries
}

fn display_page(
    entries: &[TaskDisplayRow],
    selected: usize,
    capacity: usize,
    compact: bool,
) -> (usize, usize) {
    if entries.is_empty() || capacity == 0 {
        return (0, 0);
    }
    let selected = selected.min(entries.len() - 1);
    let mut start = selected;
    let mut end = selected + 1;
    let mut used = entries[selected].height(compact).min(capacity);
    while start > 0 {
        let height = entries[start - 1].height(compact);
        if used + height > capacity {
            break;
        }
        start -= 1;
        used += height;
    }
    while end < entries.len() {
        let height = entries[end].height(compact);
        if used + height > capacity {
            break;
        }
        used += height;
        end += 1;
    }
    (start, end)
}

fn draw_rows(
    frame: &mut Frame,
    area: Rect,
    view: &CommandCenterView,
    is_zh: bool,
    compact: bool,
) -> Vec<(String, Rect)> {
    let header = if view.searching {
        format!(
            "{} › {}",
            if is_zh { "搜索" } else { "Search" },
            view.search
        )
    } else if view.rows.is_empty() && !view.show_more {
        if is_zh {
            "没有匹配的任务".to_string()
        } else {
            "No matching tasks".to_string()
        }
    } else if compact || is_zh {
        "任务".to_string()
    } else {
        "Tasks                         Workspace        Status     Updated".to_string()
    };
    let entries = display_rows(view);
    let selected = if view.show_more_selected {
        entries.len().saturating_sub(1)
    } else {
        entries
            .iter()
            .position(|entry| {
                matches!(entry, TaskDisplayRow::Task(index) if view.rows.get(*index).is_some_and(|row| {
                    view.selected_session_id.as_deref() == Some(row.session_id.as_str())
                }))
            })
            .unwrap_or(0)
    };
    let capacity = usize::from(area.height.saturating_sub(1));
    let (start, end) = display_page(&entries, selected, capacity, compact);
    let mut lines = vec![Line::from(Span::styled(header, theme::secondary_text()))];
    let mut hits = Vec::new();
    for entry in &entries[start..end] {
        match entry {
            TaskDisplayRow::Group { label, count } => {
                let count = count.to_string();
                let budget = usize::from(area.width).saturating_sub(count.width() + 2);
                let label = if view.group_is_directory {
                    crate::path_display::format_directory_display(
                        std::path::Path::new(label),
                        None,
                        Some(budget),
                    )
                } else {
                    truncate(label, budget)
                };
                lines.push(Line::from(Span::styled(
                    format!("{label}  {count}"),
                    theme::secondary_text(),
                )));
            }
            TaskDisplayRow::Task(index) => {
                let row = &view.rows[*index];
                let selected = view.selected_session_id.as_deref() == Some(row.session_id.as_str());
                if compact {
                    lines.extend(compact_row_lines(row, selected, view.focused, area.width));
                } else {
                    lines.push(row_line(row, selected, area.width, is_zh));
                }
                let height = entry.height(compact) as u16;
                let row = lines.len() - usize::from(height);
                let row_area = Rect::new(area.x, area.y + row as u16, area.width, height);
                if selected {
                    frame.render_widget(
                        Block::default().style(theme::task_selection(view.focused)),
                        row_area,
                    );
                }
                hits.push((view.rows[*index].session_id.clone(), row_area));
            }
            TaskDisplayRow::ShowMore => {
                let selected = view.show_more_selected;
                let style = if selected {
                    theme::task_selection(view.focused)
                } else {
                    Style::default()
                };
                let marker = if selected { "›" } else { " " };
                let label = if view.search.trim().is_empty() {
                    if is_zh {
                        "显示更多"
                    } else {
                        "Show more"
                    }
                } else if is_zh {
                    "显示更多匹配"
                } else {
                    "Show more matches"
                };
                lines.push(Line::from(Span::styled(
                    truncate(&format!("{marker}   {label}"), usize::from(area.width)),
                    style,
                )));
                let row_area = Rect::new(area.x, area.y + (lines.len() - 1) as u16, area.width, 1);
                if selected {
                    frame.render_widget(Block::default().style(style), row_area);
                }
                hits.push((String::new(), row_area));
            }
        }
    }
    frame.render_widget(
        Paragraph::new(lines).block(Block::default().borders(Borders::NONE)),
        area,
    );
    hits
}

fn compact_row_lines(
    row: &CommandCenterRow,
    selected: bool,
    focused: bool,
    width: u16,
) -> [Line<'static>; 2] {
    let prefix = if selected { "›" } else { " " };
    let child = if row.parent.is_some() { "↳ " } else { "" };
    let unread = if row.unread_events > 0 {
        format!("[{}] ", row.unread_events.min(999))
    } else {
        String::new()
    };
    let replay = if row.needs_replay { " ↻" } else { "" };
    let selected_style = theme::task_selection(focused);
    let title_style = if selected {
        selected_style
    } else {
        Style::default()
    };
    let marker_style = if selected {
        selected_style
    } else {
        theme::task_status(row.status_code)
    };
    let lead = format!("{prefix} ");
    let marker = format!("{} ", row.marker);
    let title_budget = usize::from(width).saturating_sub(lead.width() + marker.width());
    let title = truncate(
        &format!("{unread}{child}{}{replay}", row.title),
        title_budget,
    );
    let workspace = row.workspace.as_deref().unwrap_or("-");
    let details = truncate(
        &format!("  {} · {workspace}", row.status),
        usize::from(width),
    );
    let detail_style = if selected {
        selected_style
    } else {
        theme::secondary_text()
    };
    [
        Line::from(vec![
            Span::styled(lead, title_style),
            Span::styled(marker, marker_style),
            Span::styled(title, title_style),
        ]),
        Line::from(Span::styled(details, detail_style)),
    ]
}

fn row_line(row: &CommandCenterRow, selected: bool, width: u16, _is_zh: bool) -> Line<'static> {
    let prefix = if selected { "›" } else { " " };
    let child = row.parent.as_ref().map(|_| "↳ ").unwrap_or("");
    let workspace = row.workspace.clone().unwrap_or_else(|| "-".to_string());
    // The row is title · workspace · status · updated; the workspace column is
    // what makes a list of tasks from several folders readable.
    let fixed = 12 + 16 + 14 + 4;
    let title_budget = usize::from(width).saturating_sub(fixed);
    let unread = if row.unread_events > 0 {
        format!(" [{}]", row.unread_events.min(999))
    } else {
        String::new()
    };
    let replay = if row.needs_replay { " ↻" } else { "" };
    let title = truncate(
        &format!("{child}{}{}{}", row.title, unread, replay),
        title_budget.max(12),
    );
    let title_cell = pad_cell(title.as_str(), title_budget.max(12));
    let workspace_name = truncate(&workspace, 14);
    let workspace_cell = pad_cell(workspace_name.as_str(), 16);
    let status = truncate(row.status.as_str(), 10);
    let stamp = truncate(row.updated_at.as_str(), 14);
    let base = if selected {
        theme::task_selection(true)
    } else {
        Style::default()
    };
    let marker_style = if selected {
        base
    } else {
        theme::task_status(row.status_code)
    };
    let leading = || {
        vec![
            Span::styled(format!("{prefix} "), base),
            Span::styled(format!("{} ", row.marker), marker_style),
            Span::styled(title_cell.clone(), base),
        ]
    };

    // The workspace carries the same colour the desktop gives that folder, in
    // one leading dot. A narrow terminal sheds the right-hand columns first, so
    // the decorated form is only used when it actually fits.
    if let Some(color) = row.workspace_color.as_deref().and_then(workspace_color) {
        let mut spans = leading();
        spans.extend([
            Span::styled("● ", base.fg(color)),
            Span::styled(pad_cell(workspace_name.as_str(), 14), base),
            Span::styled(format!("{status} {stamp}"), base),
        ]);
        let decorated = Line::from(spans);
        if decorated.width() <= usize::from(width) {
            return decorated;
        }
    }

    let mut spans = leading();
    spans.extend([
        Span::styled(workspace_cell, base),
        Span::styled(status, base),
        Span::styled(format!(" {stamp}"), base),
    ]);
    let line = Line::from(spans);
    if line.width() <= usize::from(width) {
        line
    } else {
        Line::from(Span::styled(
            truncate(&line.to_string(), usize::from(width)),
            base,
        ))
    }
}

/// Workspace colours travel as names (the desktop writes `blue`, `green`, …).
/// An unknown name simply means "no dot" rather than a guessed colour.
fn workspace_color(name: &str) -> Option<Color> {
    match name.trim().to_ascii_lowercase().as_str() {
        "blue" => Some(Color::Blue),
        "cyan" => Some(Color::Cyan),
        "green" => Some(Color::Green),
        "yellow" => Some(Color::Yellow),
        "orange" => Some(Color::LightRed),
        "red" => Some(Color::Red),
        "purple" | "violet" => Some(Color::Magenta),
        "gray" | "grey" => Some(Color::DarkGray),
        _ => None,
    }
}

/// Pad a cell to a fixed column width so the workspace/status columns line up.
fn pad_cell(value: &str, width: usize) -> String {
    let used = UnicodeWidthStr::width(value);
    if used >= width {
        return value.to_string();
    }
    format!("{value}{}", " ".repeat(width - used))
}

fn draw_details(frame: &mut Frame, area: Rect, view: &CommandCenterView, is_zh: bool) {
    let selected = view
        .selected_session_id
        .as_deref()
        .and_then(|id| view.rows.iter().find(|row| row.session_id == id));
    let Some(row) = selected else {
        frame.render_widget(
            Paragraph::new(if is_zh {
                "没有可查看的线程"
            } else {
                "No task selected"
            })
            .wrap(Wrap { trim: false }),
            area,
        );
        return;
    };
    let mut lines = vec![
        Line::from(Span::styled(
            if is_zh {
                "线程详情"
            } else {
                "Task details"
            },
            Style::default().add_modifier(ratatui::style::Modifier::BOLD),
        )),
        Line::default(),
        Line::from(row.title.clone()),
    ];
    let mut headline = vec![
        Span::styled("● ", theme::accent_text()),
        Span::raw(row.status.clone()),
    ];
    if let Some(reason) = row.pending_reason.as_deref() {
        headline.push(Span::styled(
            format!(" · {reason}"),
            theme::secondary_text(),
        ));
    }
    lines.push(Line::from(headline));
    // Round, tools and context come from the catalog row, not from this UI's
    // own counters, so a background thread reports the same numbers as the list.
    lines.push(Line::from(Span::styled(
        format!(
            "{} {} · {} {} · {} {}",
            if is_zh { "轮次" } else { "rounds" },
            row.user_round,
            if is_zh { "工具" } else { "tools" },
            row.tool_calls,
            if is_zh { "上下文" } else { "context" },
            format_tokens(row.context_tokens),
        ),
        theme::secondary_text(),
    )));
    if let Some(activity) = row.last_activity.as_deref() {
        lines.push(Line::from(vec![
            Span::styled(
                if is_zh {
                    "最近活动: "
                } else {
                    "last activity: "
                },
                theme::secondary_text(),
            ),
            Span::raw(activity.to_string()),
        ]));
    }
    lines.push(Line::default());
    for (label, value) in [
        (
            if is_zh { "工作区" } else { "Workspace" },
            row.workspace.clone().unwrap_or_else(|| "-".to_string()),
        ),
        (
            if is_zh {
                "工作区 ID"
            } else {
                "Workspace id"
            },
            row.workspace_id.clone().unwrap_or_else(|| "-".to_string()),
        ),
        (
            if is_zh { "父线程" } else { "Parent" },
            row.parent.clone().unwrap_or_else(|| "-".to_string()),
        ),
        (
            if is_zh { "派生来源" } else { "Spawned by" },
            row.spawn_label.clone().unwrap_or_else(|| "-".to_string()),
        ),
        (
            if is_zh { "子线程" } else { "Child threads" },
            row.child_threads.to_string(),
        ),
    ] {
        lines.push(Line::from(vec![
            Span::styled(format!("{label}: "), theme::secondary_text()),
            Span::raw(value),
        ]));
    }
    lines.push(Line::default());
    lines.push(Line::from(Span::styled(
        format!(
            "{} {} · {} {} · {} {}",
            if is_zh { "游标" } else { "cursor" },
            row.change_seq,
            if is_zh { "未折叠" } else { "unfolded" },
            row.durable_unread,
            if is_zh { "未读事件" } else { "unread" },
            row.unread_events,
        ),
        theme::secondary_text(),
    )));
    lines.push(Line::from(Span::styled(
        format!(
            "{} {} · {} {} · {} {}",
            if is_zh { "待审批" } else { "approvals" },
            row.pending_approvals,
            if is_zh { "待呈现" } else { "queued" },
            row.pending_events,
            if is_zh { "事件流" } else { "stream" },
            if row.stream_active { "●" } else { "○" },
        ),
        theme::secondary_text(),
    )));
    if row.needs_replay {
        lines.push(Line::from(Span::styled(
            if is_zh {
                "↻ 正在补齐事件"
            } else {
                "↻ Replay pending"
            },
            theme::secondary_text(),
        )));
    }
    lines.push(Line::from(Span::styled(
        row.session_id.clone(),
        theme::secondary_text(),
    )));
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), area);
}

/// Compact token count for the detail block; the terminal is narrow.
fn format_tokens(tokens: i64) -> String {
    if tokens >= 1_000_000 {
        format!("{}M", tokens as f64 / 1_000_000.0)
    } else if tokens >= 1_000 {
        format!("{:.1}k", tokens as f64 / 1_000.0)
    } else {
        tokens.to_string()
    }
}

fn draw_footer(frame: &mut Frame, area: Rect, view: &CommandCenterView, is_zh: bool, docked: bool) {
    let text = if view.searching {
        if is_zh {
            "输入搜索词  Enter 完成  Esc 清除"
        } else {
            "Type to search  Enter done  Esc clear"
        }
    } else if view.force_terminate_pending && docked && is_zh {
        "再次按 x 确认强制终止；其他键取消"
    } else if view.force_terminate_pending && docked {
        "Press x again to force stop; any other key cancels"
    } else if view.force_terminate_pending {
        if is_zh {
            "再次按 x 确认强制终止选中线程  按其他键取消"
        } else {
            "Press x again to force-stop the selected thread  Any other key cancels"
        }
    } else if docked && is_zh {
        "↑↓  Enter 打开  → 聊天  Esc 退出"
    } else if docked {
        "↑↓  Enter open  → chat  Esc exit"
    } else if is_zh {
        "↑↓ 选择  Enter 打开  → 聊天  Esc 退出  ? 帮助"
    } else {
        "↑↓ select  Enter open  → chat  Esc exit  ? help"
    };
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(text, theme::secondary_text())))
            .wrap(Wrap { trim: false }),
        area,
    );
}

fn draw_help(frame: &mut Frame, area: Rect, is_zh: bool) {
    let text = if is_zh {
        "任务中心\n\n宽终端左侧显示任务，右侧保持当前会话；窄终端按焦点切换两区。\n\n↑↓ / PageUp PageDown：选择任务\nEnter：打开选中任务并聚焦聊天，任务区保持显示\n→ / l：聚焦右侧聊天并保留任务区\nEsc：退出任务中心并恢复完整聊天\n←：从空白输入框重新聚焦任务区\nTab / Shift+Tab：切换状态筛选\ng：循环父子谱系、状态、工作目录分组\n/：搜索标题、工作区或会话\nt：查看选中线程轨迹\nx：强制终止选中线程（再按一次 x 确认，其他键取消）\nr：刷新任务目录\nq：关闭任务中心\n\n按 Esc 或 ? 返回"
    } else {
        "Threads\n\nWide terminals keep tasks on the left and the current chat on the right; narrow terminals switch between them by focus.\n\n↑↓ / PageUp PageDown: select a task\nEnter: open the selected task and focus chat; keep the task dock visible\n→ / l: focus chat and keep the task dock\nEsc: close the task center and restore the full chat\n←: focus tasks again from an empty composer\nTab / Shift+Tab: change the status filter\ng: cycle parent/status/directory grouping\n/: search title, workspace, or session\nt: inspect selected trajectory\nx: force-stop the selected thread (press x again to confirm; any other key cancels)\nr: refresh the task directory\nq: close the task center\n\nPress Esc or ? to return"
    };
    frame.render_widget(Paragraph::new(text).wrap(Wrap { trim: false }), area);
}

fn truncate(value: &str, width: usize) -> String {
    if UnicodeWidthStr::width(value) <= width {
        return value.to_string();
    }
    let mut output = String::new();
    let mut used = 0;
    for ch in value.chars() {
        let size = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + size + 1 > width {
            break;
        }
        output.push(ch);
        used += size;
    }
    output.push('…');
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grouped_pages_keep_the_selected_row_and_show_more_reachable() {
        let entries = vec![
            TaskDisplayRow::Group {
                label: "/work/alpha".into(),
                count: 2,
            },
            TaskDisplayRow::Task(0),
            TaskDisplayRow::Task(1),
            TaskDisplayRow::ShowMore,
        ];
        assert_eq!(display_page(&entries, 1, 4, true), (0, 2));
        assert_eq!(display_page(&entries, 3, 4, true), (2, 4));
        assert_eq!(display_page(&entries, 3, 5, true), (1, 4));
    }

    #[test]
    fn narrow_rows_never_exceed_terminal_columns() {
        let row = CommandCenterRow {
            session_id: "thread-a".into(),
            title: "测试线程标题很长且带有宽字符".repeat(8),
            status: "Needs you".into(),
            status_code: wunder_server::ThreadStatus::NeedsYou,
            marker: '●',
            updated_at: "00:00".into(),
            workspace: Some("很长的中文工作区名字".into()),
            group: "/fixture".into(),
            workspace_color: Some("blue".into()),
            workspace_id: Some("ws_fixture".into()),
            parent: Some("parent".into()),
            spawn_label: None,
            unread_events: 42,
            needs_replay: true,
            pending_approvals: 2,
            pending_events: 4,
            stream_active: true,
            child_threads: 2,
            user_round: 4,
            tool_calls: 3,
            context_tokens: 12_800,
            last_activity: Some("读取了配置文件".into()),
            change_seq: 97,
            durable_unread: 3,
            pending_reason: Some("等待授权".into()),
        };
        for width in [32, 40, 60, 90] {
            assert!(row_line(&row, true, width, true).width() <= usize::from(width));
        }
        for width in [24, 36, 48] {
            let lines = compact_row_lines(&row, true, true, width);
            assert!(lines.iter().all(|line| line.width() <= usize::from(width)));
            assert!(lines[0].to_string().contains("[42]"));
            assert!(lines[1].to_string().contains("Needs you"));
            assert!(lines[0]
                .spans
                .iter()
                .all(|span| span.style == theme::task_selection(true)));
        }
        let unselected = compact_row_lines(&row, false, true, 36);
        assert_eq!(
            unselected[0].spans[1].style,
            theme::task_status(wunder_server::ThreadStatus::NeedsYou)
        );
    }

    #[test]
    fn the_workspace_column_lines_up_and_falls_back_to_a_dash() {
        let mut row = CommandCenterRow {
            session_id: "thread-b".into(),
            title: "task".into(),
            status: "Ready".into(),
            status_code: wunder_server::ThreadStatus::Ready,
            marker: '○',
            updated_at: "12:00".into(),
            workspace: Some("wunder".into()),
            group: "/fixture".into(),
            workspace_color: None,
            workspace_id: None,
            parent: None,
            spawn_label: None,
            unread_events: 0,
            needs_replay: false,
            pending_approvals: 0,
            pending_events: 0,
            stream_active: false,
            child_threads: 0,
            user_round: 0,
            tool_calls: 0,
            context_tokens: 0,
            last_activity: None,
            change_seq: 0,
            durable_unread: 0,
            pending_reason: None,
        };
        let named = row_line(&row, false, 80, false).to_string();
        assert!(named.contains("wunder"), "{named}");
        row.workspace = None;
        let unnamed = row_line(&row, false, 80, false).to_string();
        assert!(
            unnamed.contains(" - "),
            "an unknown workspace shows a dash: {unnamed}"
        );
    }

    #[test]
    fn docked_filter_tabs_wrap_without_losing_a_filter() {
        let labels = [
            "[All 2]",
            "Needs you 1",
            "Working 3",
            "Ready 4",
            "Inactive 5",
        ]
        .map(str::to_string);
        let rows = wrap_tab_labels(&labels, 36);
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert!(rows.iter().all(|row| row.width() <= 36));
        assert_eq!(rows.join(" "), labels.join(" "));
    }

    #[test]
    fn token_counts_stay_short_enough_for_the_detail_column() {
        assert_eq!(format_tokens(0), "0");
        assert_eq!(format_tokens(999), "999");
        assert_eq!(format_tokens(12_800), "12.8k");
        assert_eq!(format_tokens(2_400_000), "2.4M");
    }

    #[test]
    fn the_tunnel_header_line_stays_inside_the_header_width() {
        let busy = crate::interlink_tunnel::TunnelSummary {
            phase: crate::interlink_tunnel::TunnelPhase::Reconnecting,
            remote_pending_approvals: 3,
            dropped_frames: 12,
        };
        for width in [12usize, 20, 40] {
            let line = truncate(&busy.line(true), width);
            assert!(line.width() <= width, "{line} overflows {width}");
        }
        // Congestion must change the tone, not only the text.
        assert_eq!(
            tunnel_tone(crate::interlink_tunnel::TunnelPhase::Connected, 0),
            theme::secondary_text()
        );
        assert_ne!(
            tunnel_tone(crate::interlink_tunnel::TunnelPhase::Connected, 1),
            theme::secondary_text()
        );
    }
}
