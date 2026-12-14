pub(crate) mod centered_picker;
mod command_center;
pub(crate) mod composer;
pub(crate) mod layout;
mod modals;
mod popup;
mod transcript;

use super::app::TuiApp;
use ratatui::layout::Rect;
use ratatui::Frame;

pub fn draw(frame: &mut Frame, app: &mut TuiApp) {
    let is_zh = app.is_zh_language();
    if app.context_panel_open() {
        context_panel::draw(frame, app);
        return;
    }
    if app.trajectory_view_open() {
        trajectory::draw(frame, frame.area(), app, is_zh);
        draw_blocking_choice(frame, app);
        return;
    }
    if app.command_center_open() {
        let dock = layout::command_center_layout(frame.area(), app.command_center_focused());
        if let Some(area) = dock.tasks {
            if let Some(view) = app.command_center_view() {
                let rows = command_center::draw(frame, area, view, is_zh, dock.chat.is_some());
                app.set_command_center_mouse_regions(area, rows);
            }
        } else {
            app.set_command_center_mouse_regions(Rect::default(), Vec::new());
        }
        if let Some(area) = dock.divider {
            command_center::draw_divider(frame, area);
        }
        if let Some(area) = dock.chat {
            draw_conversation(frame, app, area, is_zh, !app.command_center_focused());
        }
        draw_overlays(frame, app, is_zh);
        return;
    }
    if app.transcript_view_open() {
        transcript::draw_view(frame, frame.area(), app, is_zh);
        return;
    }
    draw_conversation(frame, app, frame.area(), is_zh, true);
    draw_overlays(frame, app, is_zh);
}

fn draw_conversation(
    frame: &mut Frame,
    app: &mut TuiApp,
    area: Rect,
    is_zh: bool,
    interactive: bool,
) {
    let popup_view = app.popup_view();
    let activity_visible = app.activity_visible();
    let popup_len = if interactive {
        popup_view.lines.len()
    } else {
        0
    };
    let layout = layout::build_layout(
        area,
        popup_len,
        activity_visible,
        app.composer_height(area.width, area.height),
    );

    transcript::draw(frame, layout.transcript, layout.transcript, app, is_zh);

    if let Some(popup_area) = layout.popup.filter(|_| interactive) {
        popup::draw(
            frame,
            popup_area,
            app.popup_title(),
            popup_view.lines.as_slice(),
            popup_view.selected_index,
        );
    }

    if activity_visible {
        composer::draw_activity(frame, layout.activity, app);
    }

    composer::draw_gap(frame, layout.gap, app, is_zh);
    app.set_mouse_regions(layout.transcript, layout.input);
    composer::draw_input(frame, layout.input, app, is_zh);
}

fn draw_overlays(frame: &mut Frame, app: &mut TuiApp, is_zh: bool) {
    draw_blocking_choice(frame, app);

    if app.shortcuts_visible() {
        modals::draw_shortcuts_modal(frame, frame.area(), app.shortcuts_lines(), is_zh);
    }

    if let Some(lines) = app.warning_panel_lines(is_zh) {
        modals::draw_shortcuts_modal(frame, frame.area(), lines, is_zh);
    }
}

/// 审批、提问与线程恢复是打断了当前回合的三种选择，都以 codex 的
/// 居中选择面板浮在整个视口中央；同一时刻至多一个在等待回答。
fn draw_blocking_choice(frame: &mut Frame, app: &mut TuiApp) {
    if let Some(spec) = app.resume_picker_spec() {
        centered_picker::draw(frame, frame.area(), &spec);
    } else if let Some(spec) = app.approval_modal_spec() {
        centered_picker::draw(frame, frame.area(), &spec);
    } else if let Some(spec) = app.remote_approval_modal_spec() {
        centered_picker::draw(frame, frame.area(), &spec);
    } else if let Some(spec) = app.inquiry_modal_spec() {
        centered_picker::draw(frame, frame.area(), &spec);
    }
}

mod trajectory {
    pub(super) use crate::tui::app::trajectory::draw;
}

mod context_panel {
    pub(super) use crate::tui::app::context_panel::draw;
}
