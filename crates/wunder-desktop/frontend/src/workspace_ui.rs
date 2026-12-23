//! Workspace dialog controller (§6): create/edit plus the delete confirmation.
//!
//! Dialog state lives in the WorkspaceDialogState global; the native folder
//! picker, path validation and workspace CRUD run on background threads and
//! land through the event loop, so the UI thread never blocks on IO.

use crate::{MainWindow, WorkspaceCard, WorkspaceDialogState};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::cell::Cell;
use std::sync::Arc;
use wunder_desktop::{
    NativeDesktop, NativeSession, NativeWorkspace, WorkspaceEdit, WORKSPACE_COLORS, WORKSPACE_ICONS,
};

/// The dialog enforces the same 1–40 glyph bound before submit (§6.1).
const MAX_NAME_CHARS: usize = 40;

enum WorkspaceSave {
    Created {
        workspace: NativeWorkspace,
        thread: Result<NativeSession, String>,
    },
    Updated(String),
}

thread_local! {
    static DIALOG_GENERATION: Cell<u64> = const { Cell::new(0) };
    static PICKING_FOLDER: Cell<bool> = const { Cell::new(false) };
}

fn invalidate_dialog() -> u64 {
    DIALOG_GENERATION.with(|slot| {
        let next = slot.get().wrapping_add(1);
        slot.set(next);
        next
    })
}

fn current_dialog(request: u64) -> bool {
    DIALOG_GENERATION.with(|slot| slot.get() == request)
}

fn clamp_name(raw: &str) -> String {
    let name = raw.trim();
    if name.chars().count() > MAX_NAME_CHARS {
        name.chars().take(MAX_NAME_CHARS).collect()
    } else {
        name.to_string()
    }
}

fn choice(allowed: &[&str], index: i32, fallback: &str) -> String {
    allowed
        .get(usize::try_from(index).unwrap_or(usize::MAX))
        .copied()
        .unwrap_or(fallback)
        .to_string()
}

/// Human-readable validation outcome; empty means the folder is usable.
fn validation_error(report: &wunder_desktop::WorkspacePathReport) -> String {
    if !report.exists {
        return "文件夹不存在或不可访问".into();
    }
    if !report.is_directory {
        return "所选路径不是文件夹".into();
    }
    if !report.readable {
        return "文件夹不可读".into();
    }
    if !report.writable {
        return "文件夹不可写".into();
    }
    if let Some(name) = &report.occupied_by {
        return format!("该文件夹已被工作区「{name}」占用");
    }
    if let Some(name) = &report.nested_in {
        return format!("该文件夹位于工作区「{name}」内部");
    }
    if let Some(name) = &report.contains {
        return format!("该文件夹包含工作区「{name}」的文件夹");
    }
    String::new()
}

/// Kick off an async path validation; only the report for the still-selected
/// folder is applied, so stale results cannot overwrite newer input.
fn spawn_validation(
    api: Arc<NativeDesktop>,
    weak: slint::Weak<MainWindow>,
    path: String,
    workspace_id: String,
    request: u64,
) {
    std::thread::spawn(move || {
        let outcome = match api.validate_workspace_edit_path(&path, &workspace_id) {
            Ok(report) => validation_error(&report),
            Err(error) => format!("无法校验该文件夹：{error}"),
        };
        let _ = slint::invoke_from_event_loop(move || {
            let Some(app) = weak.upgrade() else { return };
            let state = app.global::<WorkspaceDialogState>();
            if current_dialog(request)
                && state.get_open()
                && state.get_folder_path().as_str() == path
            {
                state.set_validating(false);
                state.set_validate_error(outcome.into());
            }
        });
    });
}

/// Open the dialog in create mode with factory defaults.
pub(crate) fn open_create(app: &MainWindow) {
    let state = app.global::<WorkspaceDialogState>();
    if state.get_busy() {
        return;
    }
    invalidate_dialog();
    state.set_edit_mode(false);
    state.set_workspace_id("".into());
    state.set_folder_path("".into());
    state.set_name_draft("".into());
    state.set_icon_index(0);
    state.set_color_index(2);
    state.set_validating(false);
    state.set_validate_error("".into());
    state.set_open(true);
}

/// Open the dialog pre-filled from the workspace row the menu ran on (§6.4).
pub(crate) fn open_edit(app: &MainWindow, workspace_index: usize) {
    let Some(card) = app.get_workspaces().row_data(workspace_index) else {
        return;
    };
    let state = app.global::<WorkspaceDialogState>();
    if state.get_busy() {
        return;
    }
    invalidate_dialog();
    state.set_edit_mode(true);
    state.set_workspace_id(card.workspace_id.to_string().into());
    state.set_folder_path(card.root_path.to_string().into());
    state.set_name_draft(card.name.to_string().into());
    let icon = card.icon.to_string();
    state.set_icon_index(
        WORKSPACE_ICONS
            .iter()
            .position(|key| *key == icon)
            .unwrap_or(0) as i32,
    );
    let color = card.color.to_string();
    state.set_color_index(
        WORKSPACE_COLORS
            .iter()
            .position(|key| *key == color)
            .unwrap_or(2) as i32,
    );
    state.set_validating(false);
    state.set_validate_error("".into());
    state.set_open(true);
}

/// Open the delete confirmation for the row the menu ran on (§6.4).
pub(crate) fn open_delete(app: &MainWindow, workspace_index: usize) {
    let Some(card) = app.get_workspaces().row_data(workspace_index) else {
        return;
    };
    let state = app.global::<WorkspaceDialogState>();
    if state.get_busy() {
        return;
    }
    state.set_workspace_id(card.workspace_id.to_string().into());
    state.set_delete_name(card.name.to_string().into());
    state.set_delete_mode(0);
    state.set_delete_open(true);
}

/// Bind dialog callbacks; call once after the window is created.
pub fn install(app: &MainWindow, desktop: Arc<NativeDesktop>) {
    let state = app.global::<WorkspaceDialogState>();
    let weak = app.as_weak();
    let api = desktop.clone();
    state.on_pick_folder(move || {
        let Some(app) = weak.upgrade() else { return };
        let state = app.global::<WorkspaceDialogState>();
        if state.get_busy() || PICKING_FOLDER.with(Cell::get) {
            return;
        }
        PICKING_FOLDER.with(|slot| slot.set(true));
        let request = DIALOG_GENERATION.with(Cell::get);
        let weak = weak.clone();
        let api = api.clone();
        // The native chooser is modal; it owns the window and reports back on
        // the event loop instead of blocking this callback.
        crate::file_dialog::pick_directory_async(
            &app.window(),
            "选择工作区文件夹",
            move |picked| {
                let Some(app) = weak.upgrade() else { return };
                PICKING_FOLDER.with(|slot| slot.set(false));
                let state = app.global::<WorkspaceDialogState>();
                if !current_dialog(request) || !state.get_open() {
                    return;
                }
                let Some(picked) = picked else { return };
                state.set_folder_path(picked.clone().into());
                state.set_validate_error("".into());
                // New workspaces default the name to the folder's own (§6.1).
                if !state.get_edit_mode() {
                    let base = std::path::Path::new(&picked)
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    state.set_name_draft(clamp_name(&base).into());
                }
                state.set_validating(true);
                let id = if state.get_edit_mode() {
                    state.get_workspace_id().to_string()
                } else {
                    String::new()
                };
                spawn_validation(api, app.as_weak(), picked, id, invalidate_dialog());
            },
        );
    });
    let weak = app.as_weak();
    state.on_clear_folder(move || {
        let Some(app) = weak.upgrade() else { return };
        let state = app.global::<WorkspaceDialogState>();
        if state.get_busy() {
            return;
        }
        invalidate_dialog();
        state.set_folder_path("".into());
        state.set_validate_error("".into());
        state.set_validating(false);
    });
    let weak = app.as_weak();
    let api = desktop.clone();
    state.on_accept(move || {
        let Some(app) = weak.upgrade() else { return };
        let state = app.global::<WorkspaceDialogState>();
        if state.get_busy() || state.get_validating() || !state.get_validate_error().is_empty() {
            return;
        }
        let name = clamp_name(&state.get_name_draft());
        if name.is_empty() {
            state.set_validate_error("请填写工作区名称".into());
            return;
        }
        let folder = state.get_folder_path().to_string();
        if folder.is_empty() {
            return;
        }
        let edit_mode = state.get_edit_mode();
        let workspace_id = state.get_workspace_id().to_string();
        // Create asks for folder + name only; the engine draws a random icon and
        // color from the same tables, and the edit dialog can still change them.
        let (icon, color) = if edit_mode {
            (
                choice(WORKSPACE_ICONS, state.get_icon_index(), "folder"),
                choice(WORKSPACE_COLORS, state.get_color_index(), "blue"),
            )
        } else {
            (String::new(), String::new())
        };
        state.set_busy(true);
        let weak = weak.clone();
        let api = api.clone();
        std::thread::spawn(move || {
            let result = if edit_mode {
                api.update_workspace(&WorkspaceEdit {
                    workspace_id,
                    name: name.clone(),
                    root_path: folder,
                    icon,
                    color,
                })
                .map(|workspace| WorkspaceSave::Updated(workspace.workspace_id))
                .map_err(|error| error.to_string())
            } else {
                match api.create_workspace(&name, &folder, &icon, &color) {
                    Ok(mut workspace) => {
                        let thread = api
                            .create_session(Some(workspace.workspace_id.as_str()))
                            .map_err(|error| error.to_string());
                        if thread.is_ok() {
                            workspace.thread_count = 1;
                        }
                        Ok(WorkspaceSave::Created { workspace, thread })
                    }
                    Err(error) => Err(error.to_string()),
                }
            };
            let api_refresh = api.clone();
            let _ = slint::invoke_from_event_loop(move || {
                let Some(app) = weak.upgrade() else { return };
                let state = app.global::<WorkspaceDialogState>();
                state.set_busy(false);
                match result {
                    Ok(saved) => {
                        state.set_open(false);
                        invalidate_dialog();
                        match saved {
                            WorkspaceSave::Created { workspace, thread } => {
                                let id = workspace.workspace_id.clone();
                                let mut cards = app.get_workspaces().iter().collect::<Vec<_>>();
                                let index = cards
                                    .iter()
                                    .position(|card| card.workspace_id == id.as_str())
                                    .unwrap_or(cards.len());
                                let card = WorkspaceCard {
                                    workspace_id: workspace.workspace_id.as_str().into(),
                                    name: workspace.name.as_str().into(),
                                    icon: workspace.icon.as_str().into(),
                                    color: workspace.color.as_str().into(),
                                    root_path: workspace.root_path.as_str().into(),
                                    thread_count: workspace.thread_count as i32,
                                    expanded: true,
                                    selected: false,
                                };
                                if index == cards.len() {
                                    cards.push(card);
                                } else {
                                    cards[index] = card;
                                }
                                app.set_workspaces(ModelRc::new(VecModel::from(cards)));
                                crate::navigation_ui::activate_local_workspace(
                                    &app,
                                    api_refresh,
                                    index,
                                );
                                match thread {
                                    Ok(session) => {
                                        crate::native_chat::open_created_session(&app, session)
                                    }
                                    Err(error) => app.set_status(
                                        format!("工作区已创建，但无法新建线程：{error}").into(),
                                    ),
                                }
                            }
                            WorkspaceSave::Updated(id) => {
                                let focus = usize::try_from(app.get_selected_workspace())
                                    .ok()
                                    .and_then(|index| app.get_workspaces().row_data(index))
                                    .is_some_and(|card| card.workspace_id == id);
                                crate::navigation_ui::project_sidebar(
                                    &app,
                                    Some(api_refresh.clone()),
                                );
                                if focus {
                                    crate::navigation_ui::focus_workspace_of(
                                        &app,
                                        api_refresh,
                                        Some(&id),
                                    );
                                }
                            }
                        }
                    }
                    Err(error) => state.set_validate_error(error.into()),
                }
            });
        });
    });
    let weak = app.as_weak();
    state.on_canceled(move || {
        if let Some(app) = weak.upgrade() {
            if app.global::<WorkspaceDialogState>().get_busy() {
                return;
            }
            invalidate_dialog();
            app.global::<WorkspaceDialogState>().set_open(false);
        }
    });
    let weak = app.as_weak();
    let api = desktop.clone();
    state.on_reveal_folder(move || {
        let Some(app) = weak.upgrade() else { return };
        let folder = app
            .global::<WorkspaceDialogState>()
            .get_folder_path()
            .to_string();
        if folder.is_empty() {
            return;
        }
        let weak = weak.clone();
        let api = api.clone();
        // Off-thread like every other facade call; errors land on status.
        std::thread::spawn(move || {
            let result = api.open_workspace_resource(&folder, "");
            let _ = weak.upgrade_in_event_loop(move |app| {
                if let Err(error) = result {
                    app.set_status(format!("无法打开文件夹：{error}").into());
                }
            });
        });
    });
    let weak = app.as_weak();
    state.on_request_delete(move || {
        let Some(app) = weak.upgrade() else { return };
        let state = app.global::<WorkspaceDialogState>();
        if state.get_busy() {
            return;
        }
        state.set_delete_name(state.get_name_draft());
        state.set_delete_mode(0);
        state.set_delete_open(true);
    });
    let weak = app.as_weak();
    let api = desktop.clone();
    state.on_delete_confirmed(move || {
        let Some(app) = weak.upgrade() else { return };
        let state = app.global::<WorkspaceDialogState>();
        if state.get_busy() {
            return;
        }
        let workspace_id = state.get_workspace_id().to_string();
        if workspace_id.is_empty() {
            return;
        }
        let delete_threads = state.get_delete_mode() == 1;
        state.set_busy(true);
        state.set_delete_open(false);
        let api = api.clone();
        let weak = weak.clone();
        std::thread::spawn(move || {
            let result = api.delete_workspace(&workspace_id, delete_threads);
            let _ = weak.upgrade_in_event_loop(move |app| {
                let state = app.global::<WorkspaceDialogState>();
                state.set_busy(false);
                match result {
                    Ok(_) => {
                        state.set_open(false);
                        invalidate_dialog();
                        // Drop the deleted row from the projection right away.
                        // The old flow waited for an asynchronous catalogue
                        // read, and any focus/target switch started in between
                        // invalidated that read, leaving a workspace on screen
                        // that no longer existed in SQLite.
                        let selected = usize::try_from(app.get_selected_workspace()).ok();
                        let deleted_index = app
                            .get_workspaces()
                            .iter()
                            .position(|card| card.workspace_id == workspace_id);
                        let deleted_selected = selected
                            .and_then(|index| deleted_index.map(|d| index == d))
                            == Some(true);
                        let mut cards = Vec::new();
                        for card in app.get_workspaces().iter() {
                            if card.workspace_id != workspace_id {
                                cards.push(card);
                            }
                        }
                        let remaining = cards.len();
                        let next_selected = if deleted_selected {
                            if remaining == 0 {
                                -1
                            } else {
                                deleted_index.unwrap_or(0).min(remaining - 1) as i32
                            }
                        } else if let (Some(index), Some(deleted)) = (selected, deleted_index) {
                            if index > deleted {
                                (index - 1) as i32
                            } else {
                                index as i32
                            }
                        } else {
                            app.get_selected_workspace()
                        };
                        app.set_workspaces(ModelRc::new(VecModel::from(cards)));
                        app.set_selected_workspace(next_selected);
                        crate::navigation_ui::project_sidebar(&app, None);
                        if deleted_selected {
                            if next_selected >= 0 {
                                if let Some(card) =
                                    app.get_workspaces().row_data(next_selected as usize)
                                {
                                    crate::navigation_ui::focus_workspace_of(
                                        &app,
                                        api.clone(),
                                        Some(card.workspace_id.as_str()),
                                    );
                                }
                            } else {
                                crate::workspace_files::set_target(
                                    &app,
                                    api.clone(),
                                    crate::workspace_files::Target::Cloud,
                                );
                            }
                            app.set_active_session_id("".into());
                        }
                        // Refresh the catalogue counts last: focus already
                        // applied its direct projection, so this read can land
                        // without being superseded.
                        crate::navigation_ui::project_sidebar(&app, Some(api.clone()));
                        app.invoke_refresh_chat();
                    }
                    Err(error) => app.set_status(format!("无法删除工作区：{error}").into()),
                }
            });
        });
    });
    let weak = app.as_weak();
    state.on_delete_canceled(move || {
        if let Some(app) = weak.upgrade() {
            app.global::<WorkspaceDialogState>().set_delete_open(false);
        }
    });
    let weak = app.as_weak();
    app.on_new_workspace(move || {
        let Some(app) = weak.upgrade() else { return };
        open_create(&app);
    });
}
