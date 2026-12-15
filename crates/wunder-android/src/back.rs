//! 手机返回键和手势共用的单步路由。按 mobile.slint 从最后绘制的浮层向下检查。
use crate::{engine::Shared, MobileWindow};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Handle one Back press from the Android host. Every overlay is a level of
/// its own: Back closes the topmost one and only the chat root offers the
/// double-Back exit. Returns false when the activity should finish.
///
/// Platform-neutral on purpose: the phone calls it from the UI tick, the
/// preview build exercises it in `settings_picker_takes_back_before_the_page_behind_it`.
pub(crate) fn handle_back(
    ui: &MobileWindow,
    shared: &Arc<Mutex<Shared>>,
    last_back: &mut Option<Instant>,
) -> bool {
    // 首装部署引导：等待安装和安装中返回键不离开页面；其余状态（已就绪的
    // 收尾停留、失败、设备不支持）一律放行，否则引导页会把返回键永久吃掉——
    // 它只在 missing/installing 时自动打开，状态一变就不会自己关掉当前帧。
    if ui.get_env_setup_open() {
        if !matches!(
            ui.get_settings_ubuntu_state().as_str(),
            "missing" | "installing"
        ) {
            ui.invoke_env_setup_dismiss();
        }
        *last_back = None;
        return true;
    }
    if dismiss_layer(ui) {
        *last_back = None;
        return true;
    }
    let now = Instant::now();
    if last_back.is_some_and(|last| now.duration_since(last) <= Duration::from_secs(2)) {
        return false;
    }
    *last_back = Some(now);
    if let Ok(mut state) = shared.lock() {
        state.notify("再按一次退出");
        state.touch();
    }
    true
}

fn dismiss_layer(ui: &MobileWindow) -> bool {
    if ui.get_trajectory_open() {
        if ui.get_trajectory_expanded() >= 0 {
            ui.set_trajectory_expanded(-1);
        } else {
            ui.set_trajectory_open(false);
        }
    } else if ui.get_context_window_open() {
        if ui.get_context_detail_open() {
            ui.invoke_context_detail_dismissed();
        } else {
            ui.invoke_close_context_window();
        }
    } else if ui.get_workspace_clear_open() {
        ui.set_workspace_clear_open(false);
    } else if ui.get_file_delete_open() {
        ui.set_file_delete_open(false);
    } else if ui.get_file_rename_open() {
        ui.set_file_rename_open(false);
    } else if ui.get_file_move_open() {
        ui.set_file_move_open(false);
    } else if ui.get_file_sheet_open() {
        ui.set_file_sheet_open(false);
    } else if ui.get_workspace_open() {
        if !ui.get_workspace_path().is_empty() {
            ui.invoke_open_workspace(ui.get_workspace_parent_path());
        } else {
            ui.set_workspace_open(false);
        }
    } else if ui.get_workspaces_open() {
        if ui.get_workspace_overlay() > 0 {
            ui.set_workspace_overlay(0);
        } else {
            ui.set_workspaces_open(false);
        }
    } else if ui.get_rename_open() {
        ui.set_rename_open(false);
    } else if ui.get_prompt_preview_open() {
        ui.set_prompt_preview_open(false);
    } else if ui.get_model_sheet_open() {
        ui.set_model_sheet_open(false);
    } else if ui.get_thread_sheet_open() {
        ui.set_thread_sheet_open(false);
    } else if ui.get_plus_sheet_open() {
        if ui.get_plus_sheet_page() > 0 {
            ui.set_plus_sheet_page(0);
        } else {
            ui.set_plus_sheet_open(false);
        }
    } else if ui.get_settings_approval_open() || ui.get_chat_approval_open() {
        // 审批必须明确选择，返回不能替用户作决定或操作被覆盖的页面。
        return true;
    } else if ui.get_workspace_sheet_open() {
        if ui.get_workspace_delete_armed() {
            ui.set_workspace_delete_armed(false);
        } else {
            ui.set_workspace_sheet_open(false);
        }
    } else if ui.get_device_sheet_open() {
        ui.set_device_sheet_open(false);
    } else if ui.get_settings_open() {
        settings_back(ui);
    } else if ui.get_drawer_open() {
        if ui.get_thread_selection_mode() {
            ui.set_thread_selection_mode(false);
            ui.invoke_clear_session_selection();
        } else if ui.get_settings_chat_target() == 0 && !ui.get_workspace_path().is_empty() {
            // 工作目录已经移到抽屉，不再只有独立的工作区页面。
            ui.invoke_open_workspace(ui.get_workspace_parent_path());
        } else {
            ui.set_drawer_open(false);
        }
    } else if ui.get_activity_plan_expanded() {
        ui.set_activity_plan_expanded(false);
    } else {
        return false;
    }
    true
}

fn settings_back(ui: &MobileWindow) {
    let page = ui.get_settings_page();
    if ui.get_settings_confirm_open() {
        ui.set_settings_confirm_open(false);
    } else if ui.get_settings_picker() >= 0 {
        ui.set_settings_picker(-1);
    } else if page == 5 && !ui.get_settings_archive_confirm().is_empty() {
        ui.set_settings_archive_confirm("".into());
    } else if page == 5 && ui.get_settings_archive_sheet() >= 0 {
        ui.set_settings_archive_sheet(-1);
    } else if page == 7 && ui.get_settings_new_file_open() {
        ui.set_settings_new_file_open(false);
    } else if page == 7 && ui.get_settings_tool_file_open() {
        ui.invoke_close_tool_file();
    } else if page == 7 && ui.get_settings_tool_editor_kind() > 0 {
        ui.invoke_close_tool_editor();
    } else if page == 9 && ui.get_settings_cron_runs_open() {
        ui.invoke_close_cron_runs();
    } else if page == 9 && ui.get_settings_cron_editor_open() {
        ui.invoke_close_cron_editor();
    } else if page == 10 && ui.get_settings_memory_editor_open() {
        ui.invoke_close_memory_editor();
    } else if page == 14 && ui.get_settings_channel_logs_open() {
        ui.invoke_close_channel_logs();
    } else if page == 14 && ui.get_settings_channel_qr_open() {
        ui.invoke_cancel_channel_qr();
    } else if page == 14 && ui.get_settings_channel_editor_open() {
        ui.invoke_close_channel_editor();
    } else if page == 16 && ui.get_settings_help_topic_open() {
        ui.invoke_settings_help_back();
    } else if page == 16 {
        ui.set_settings_page(6);
    } else if page == 2 {
        if ui.get_editor_open() {
            ui.invoke_close_model_editor();
        } else {
            ui.set_settings_page(1);
        }
    } else if page != 0 {
        if page == 8 {
            ui.invoke_save_agent_text(
                ui.get_settings_agent_description(),
                ui.get_settings_agent_prompt(),
            );
        }
        ui.set_settings_page(0);
    } else {
        ui.invoke_close_settings();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires a Slint display and fonts; run with xvfb-run"]
    fn back_walks_visible_layers_before_drawer_and_exit() {
        let ui = crate::build_preview();
        let shared = Arc::new(Mutex::new(Shared::default()));
        let mut last = None;
        let mut back = || handle_back(&ui, &shared, &mut last);
        ui.set_workspace_path("".into());
        ui.set_drawer_open(true);
        ui.set_workspace_sheet_open(true);
        ui.set_workspace_delete_armed(true);
        assert!(back());
        assert!(!ui.get_workspace_delete_armed());
        assert!(ui.get_workspace_sheet_open());
        assert!(back());
        assert!(!ui.get_workspace_sheet_open());
        ui.set_workspace_clear_open(true);
        assert!(back());
        assert!(!ui.get_workspace_clear_open());
        assert!(ui.get_drawer_open());
        ui.invoke_open_settings(7);
        ui.set_settings_new_file_open(true);
        assert!(back());
        assert!(!ui.get_settings_new_file_open());
        assert_eq!(ui.get_settings_page(), 7);
        ui.set_settings_confirm_open(true);
        assert!(back());
        assert!(!ui.get_settings_confirm_open());
        assert_eq!(ui.get_settings_page(), 7);
        assert!(back());
        assert_eq!(ui.get_settings_page(), 0);
        assert!(back());
        assert!(!ui.get_settings_open());
        assert!(ui.get_drawer_open());
        assert!(back());
        assert!(!ui.get_drawer_open());
        assert!(back());
        assert!(!back());
    }
}
