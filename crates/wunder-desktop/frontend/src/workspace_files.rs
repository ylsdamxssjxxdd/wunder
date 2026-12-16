//! Sidebar working-directory region: one bounded, lazy file tree. Every
//! cloud round trip runs on a background thread through the synchronous
//! interlink façade and lands via `upgrade_in_event_loop`. The tree shares the
//! web left-rail's semantics: lazy directories, 200-entry pages with a
//! load-more tail, dirs-first natural order, click-to-select and double-click
//! to open with the OS default application.
//! A locally bound workspace folder mirrors the same tree from the disk with
//! the same menu (minus the cloud-only download/archive/clear trio) and
//! executes its writes directly through the `workspace_local_*` façade.
//!
//! Two interaction rules keep the region responsive while a turn is running:
//! a listing never takes the tree away (rows, menus and drops stay live, and a
//! drop is queued rather than swallowed), and a user write refreshes only the
//! directories it touched (`RefreshScope::Dirs`) instead of every open branch.
//! An Explorer drop lands in the directory under the pointer — the hovered
//! folder, the parent of a hovered file, or the root for blank space — so a
//! folder clicked earlier never captures a later drag-in.
use crate::{MainWindow, WorkspaceFileRow};
use anyhow::Result;
use slint::{ComponentHandle, Model, ModelRc, Timer, TimerMode, VecModel};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use wunder_desktop::native::{CloudOpOutcome, NativeInterlinkEntry, NativeInterlinkListing};
use wunder_desktop::NativeDesktop;

/// Expanded directories reloaded by one refresh; a bound keeps the fan-out
/// finite even if a user expands a wide tree before hitting refresh.
const REFRESH_DIR_CAP: usize = 12;
const MAX_REQUESTS: u32 = 4;
const MAX_CACHED_DIRS: usize = 64;
const MAX_DIRECTORY_ENTRIES: usize = 2000;
const MAX_CACHED_ENTRIES: usize = 8000;
/// Trailing refresh after an execution ends, so late artifact writes land in
/// the same settled view the user is looking at.
const COMPLETION_SETTLE_MS: u64 = 1500;

/// Context-menu action codes shared with the .slint side (aligned with the
/// web left-rail menu: open/preview, download, rename, delete, reference,
/// new dir, new file, download-as-zip, clear, reveal; refresh is wired inside
/// the panel header itself).
const MENU_OPEN: i32 = 0;
const MENU_DOWNLOAD: i32 = 1;
const MENU_RENAME: i32 = 2;
const MENU_DELETE: i32 = 3;
const MENU_REFERENCE: i32 = 4;
const MENU_NEW_DIR: i32 = 5;
const MENU_NEW_FILE: i32 = 6;
/// 打包下载 / 下载当前目录: zip one cloud directory (blank area = the root).
const MENU_ARCHIVE: i32 = 7;
/// 清空: drop everything under the shown root (blank area only).
const MENU_CLEAR: i32 = 8;
/// 打开文件所在位置 / 打开目录所在位置: hand the row's host path to the file
/// manager (local workspace only — cloud rows have no host directory).
const MENU_REVEAL: i32 = 10;

/// Drag-in uploads: one drop stages at most this many text files, each
/// bounded by the interlink inline cap (1 MiB, binary rejected).
const MAX_DROP_FILES: usize = 20;
const MAX_DROP_BYTES: u64 = 1024 * 1024;
/// Multi-select fan-out cap: batch download / delete never walk more rows.
const MAX_SELECTED: usize = 200;
/// Search head debounce, matching the web file area.
const SEARCH_DEBOUNCE: Duration = Duration::from_millis(250);

/// Kind of the parked prompt: which cloud write the dialog confirms.
#[derive(Clone, Copy, PartialEq)]
enum PromptKind {
    Rename,
    Delete,
    NewDir,
    NewFile,
    Clear,
    /// One confirmation for the whole multi-select fan-out; the paths live in
    /// [`BATCH_PATHS`] because the prompt payload only carries one path.
    BatchDelete,
}

/// One parked prompt: the entry it acts on plus, once the cloud parks the
/// command for approval, the command id awaiting the desktop's decision.
struct PromptOp {
    kind: PromptKind,
    path: String,
    command_id: Option<String>,
    generation: u64,
    target: Target,
}

#[derive(Default)]
struct DirState {
    entries: Vec<NativeInterlinkEntry>,
    total: u64,
    /// At least one page arrived: expansion is pure projection until the
    /// user asks for more.
    loaded: bool,
    expanded: bool,
    loading: bool,
}

/// One internal move drag: the dragged rows with their kinds (the cloud move
/// needs to know whether a path is a directory to reject nested targets).
#[derive(Clone)]
struct DragMove {
    items: Vec<(String, i32)>,
}

struct Panel {
    model: Rc<VecModel<WorkspaceFileRow>>,
    /// Page cache keyed by directory path; the root lives under `""`.
    dirs: HashMap<String, DirState>,
    in_flight: u32,
    /// Refresh parked while the panel was busy; merged so a burst of writes
    /// costs one listing pass instead of one per write.
    pending: Option<RefreshScope>,
}

/// Which directories a refresh has to re-list. `All` is the explicit refresh
/// and the post-execution settle (the agent may have written anywhere);
/// `Dirs` is a user write, which can only have changed the directory it ran
/// in — re-listing up to 12 open branches for one rename is pure latency.
#[derive(Clone, Debug, PartialEq)]
enum RefreshScope {
    All,
    Dirs(Vec<String>),
}

/// Fold a new request into the parked one: `All` dominates, directory sets
/// union.
fn merge_scope(pending: Option<RefreshScope>, scope: RefreshScope) -> RefreshScope {
    match (pending, scope) {
        (Some(RefreshScope::All), _) | (_, RefreshScope::All) => RefreshScope::All,
        (Some(RefreshScope::Dirs(mut have)), RefreshScope::Dirs(extra)) => {
            for path in extra {
                if !have.contains(&path) {
                    have.push(path);
                }
            }
            RefreshScope::Dirs(have)
        }
        (None, scope) => scope,
    }
}

fn defer_refresh(panel: &mut Panel, scope: RefreshScope) {
    let pending = panel.pending.take();
    panel.pending = Some(merge_scope(pending, scope));
}

thread_local! {
    static PANEL: RefCell<Option<Panel>> = const { RefCell::new(None) };
    /// One-shot boot guard: the first connected tick loads the root;
    /// disconnecting re-arms it so signing back in reloads.
    static BOOTED: Cell<bool> = const { Cell::new(false) };
    static BUSY: Cell<u32> = const { Cell::new(0) };
    static GENERATION: Cell<u64> = const { Cell::new(0) };
    /// The prompt currently on screen, if any; drives both dialog stages.
    static PROMPT: RefCell<Option<PromptOp>> = const { RefCell::new(None) };
    /// One OS drag at a time, from the pointer crossing the drag threshold to
    /// the shell gesture settling; the cloud branch also spans the staging
    /// round trip that has to happen before the gesture can start.
    static DRAG_OUT: Cell<bool> = const { Cell::new(false) };
/// Multi-select working set, in pick order; the row flags project it.
static SELECTED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
/// Paths parked for the batch-delete confirmation.
static BATCH_PATHS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
/// The anchor row of modifier picking: Shift extends a range from here, plain
/// clicks and picks move it. Stored as a path so a refresh in between cannot
/// leave the anchor pointing at the wrong row.
static ANCHOR: RefCell<String> = const { RefCell::new(String::new()) };
/// The batch an internal move drag carries: (path, row kind) pairs captured
/// when the gesture crossed the threshold.
static DRAG_MOVE: RefCell<Option<DragMove>> = const { RefCell::new(None) };
/// The interlink façade, parked once at install so pointer-driven gestures
/// (the drag leaving the window) can reach it without extra plumbing.
static DESKTOP: RefCell<Option<Arc<NativeDesktop>>> = const { RefCell::new(None) };
    /// When the last completion settle was issued; repeated terminal reports
    /// from one settlement fold into it instead of listing the tree again.
    static COMPLETION_REFRESH_AT: Cell<Option<Instant>> = const { Cell::new(None) };
    /// Search debounce timer plus the serial of the latest issued query;
    /// stale results only land when their serial still matches.
    static SEARCH_TIMER: RefCell<Timer> = RefCell::new(Timer::default());
    static SEARCH_SERIAL: Cell<u64> = const { Cell::new(0) };
}

/// The export chooser runs on its own thread, so the workbench stays
/// interactive while it is open; one chooser at a time is enough.
static DOWNLOAD_PICKING: AtomicBool = AtomicBool::new(false);

/// Which workspace the file panel mirrors: the cloud account workspace
/// (default) or one locally bound workspace folder, keyed by its root path.
/// Switching targets resets the page cache so no stale row leaks across.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Target {
    Cloud,
    Local(String),
}

thread_local! {
    static TARGET: RefCell<Target> = const { RefCell::new(Target::Cloud) };
}

fn current_target() -> Target {
    TARGET.with(|slot| slot.borrow().clone())
}

fn generation() -> u64 {
    GENERATION.with(Cell::get)
}
fn is_current(request: u64) -> bool {
    request == generation()
}

/// True while the panel mirrors the cloud account workspace.
pub(crate) fn is_cloud_target() -> bool {
    matches!(current_target(), Target::Cloud)
}

/// Point the working-directory region at the cloud workspace or a local
/// workspace folder, then reload it. Called from the sidebar row so the panel
/// always follows the picked source; a no-op when the target is unchanged.
pub(crate) fn set_target(app: &MainWindow, api: Arc<NativeDesktop>, target: Target) {
    let switched = TARGET.with(|slot| {
        let mut current = slot.borrow_mut();
        if *current == target {
            false
        } else {
            *current = target;
            true
        }
    });
    if !switched {
        return;
    }
    reflect_target(app);
    match current_target() {
        Target::Cloud => refresh(app, api),
        Target::Local(_) => load_dir(&app.as_weak(), api, String::new(), 0),
    }
}

/// Completion refreshes fan in here: the live pump, the durable observer and
/// the thread-status projection all report the same settlement, and one
/// settle per settlement is enough.
const COMPLETION_COALESCE: Duration = Duration::from_millis(500);

/// Coalesced refresh after an execution writes files; no per-token scans.
pub(crate) fn execution_finished(app: &MainWindow, api: Arc<NativeDesktop>) {
    let due = COMPLETION_REFRESH_AT.with(|slot| {
        let now = Instant::now();
        match slot.get() {
            Some(last) if now.duration_since(last) < COMPLETION_COALESCE => false,
            _ => {
                slot.set(Some(now));
                true
            }
        }
    });
    if !due {
        return;
    }
    settle(app, api.clone());
    // Final artifacts can land just after the terminal frame. One trailing
    // settle per completed execution guarantees the panel ends on the
    // committed directory state, for local and cloud workspaces alike.
    let weak = app.as_weak();
    slint::Timer::single_shot(
        std::time::Duration::from_millis(COMPLETION_SETTLE_MS),
        move || {
            if let Some(app) = weak.upgrade() {
                settle(&app, api);
            }
        },
    );
}

/// A turn reported its settled phase. Every completion path (foreground
/// stream, durable observer, background work ending, an opened finished
/// thread) passes through the thread-status projection, so refreshing here
/// guarantees the working directory shows the committed artifacts after the
/// agent finishes even when no live stream was pumped by this window.
pub(crate) fn note_execution_finished(app: &MainWindow) {
    let Some(api) = DESKTOP.with(|slot| slot.borrow().clone()) else {
        return;
    };
    execution_finished(app, api);
}

/// Push the target's chrome: the local flag swaps cloud-only actions out, the
/// offline hint (a local folder needs no tunnel) and a cleared usage line.
fn reflect_target(app: &MainWindow) {
    let cloud = is_cloud_target();
    app.set_selected_workspace(match current_target() {
        Target::Cloud => -1,
        Target::Local(root) => app
            .get_workspaces()
            .iter()
            .position(|card| card.root_path == root)
            .map_or(-1, |index| index as i32),
    });
    app.set_ws_file_local(!cloud);
    app.set_ws_file_error("".into());
    if !cloud {
        app.set_ws_file_offline(false);
    }
    exit_search(app);
    SELECTED.with(|slot| slot.borrow_mut().clear());
    BATCH_PATHS.with(|slot| slot.borrow_mut().clear());
    ANCHOR.with(|slot| *slot.borrow_mut() = String::new());
    DRAG_MOVE.with(|slot| *slot.borrow_mut() = None);
    app.set_ws_file_selected_count(0);
    app.set_ws_file_dragging(false);
    app.set_ws_file_drop_path("".into());
    app.set_ws_file_drop_root(false);
    // Drop the cached pages so the next listing starts from a clean root.
    GENERATION.with(|slot| slot.set(slot.get().wrapping_add(1)));
    with_panel(|panel| {
        panel.dirs.clear();
        panel.model.set_vec(Vec::new());
        panel.in_flight = 0;
        panel.pending = None;
    });
    // An empty listing pins nothing; the panel derives the chain from rows.
    app.set_ws_file_active_path("".into());
    app.set_ws_file_active_index(-1);
    app.set_ws_file_busy(false);
    app.set_ws_file_loading(true);
    app.set_ws_prompt_open(false);
    app.set_ws_prompt_busy(false);
    PROMPT.with(|slot| *slot.borrow_mut() = None);
    BOOTED.with(|slot| slot.set(true));
    crate::navigation_ui::project_sidebar(app, None);
}

/// List one directory under the active target: the cloud workspace over the
/// interlink tunnel, or a workspace folder straight off the local disk.
fn list_dir(
    api: &Arc<NativeDesktop>,
    target: &Target,
    path: &str,
    offset: u64,
) -> Result<NativeInterlinkListing> {
    match target {
        Target::Cloud => api.interlink_cloud_listing(path, offset),
        Target::Local(root) => api.workspace_local_listing(root, path, offset),
    }
}

/// The error prefix for a failed root read, matching the active target.
fn read_error() -> &'static str {
    if is_cloud_target() {
        "无法读取云端工作目录"
    } else {
        "无法读取工作区目录"
    }
}

fn clamp_utf8_offset(text: &str, offset: i32) -> usize {
    let mut offset = (offset.max(0) as usize).min(text.len());
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

fn reference_insertion(
    draft: &str,
    reference: &str,
    anchor_offset: i32,
    cursor_offset: i32,
) -> (String, i32) {
    let anchor = clamp_utf8_offset(draft, anchor_offset);
    let cursor = clamp_utf8_offset(draft, cursor_offset);
    let start = anchor.min(cursor);
    let end = anchor.max(cursor);
    let separator = if start == 0 || draft[..start].ends_with(char::is_whitespace) {
        ""
    } else {
        "\n"
    };
    let insertion = format!("{separator}@\"{reference}\" ");
    let caret = start + insertion.len();
    let mut next = String::with_capacity(draft.len() - (end - start) + insertion.len());
    next.push_str(&draft[..start]);
    next.push_str(&insertion);
    next.push_str(&draft[end..]);
    (next, caret as i32)
}

fn insert_chat_reference(
    app: &MainWindow,
    reference: &str,
    anchor_offset: i32,
    cursor_offset: i32,
) -> i32 {
    let (draft, caret) = reference_insertion(
        app.get_draft().as_str(),
        reference,
        anchor_offset,
        cursor_offset,
    );
    app.set_draft(draft.into());
    caret
}

pub(crate) fn insert_chat_reference_at_cursor(app: &MainWindow, reference: &str) -> i32 {
    insert_chat_reference(
        app,
        reference,
        app.get_draft_anchor_offset(),
        app.get_draft_cursor_offset(),
    )
}

fn with_panel<R>(run: impl FnOnce(&mut Panel) -> R) -> Option<R> {
    PANEL.with(|slot| {
        let mut slot = slot.borrow_mut();
        let panel = slot.get_or_insert_with(|| Panel {
            model: Rc::new(VecModel::default()),
            dirs: HashMap::new(),
            in_flight: 0,
            pending: None,
        });
        Some(run(panel))
    })
}

/// Drop the page cache of one directory and everything below it (rename and
/// delete leave the old path behind; a refresh would fail to re-list it).
fn drop_dir_cache(path: &str) {
    if path.is_empty() {
        return;
    }
    let prefix = format!("{path}/");
    with_panel(|panel| {
        panel
            .dirs
            .retain(|key, _| key != path && !key.starts_with(&prefix));
    });
}

/// The model must be bound before the first poll tick can push rows into it,
/// so this runs before `native_interlink::install` starts its timer.
pub fn install(app: &MainWindow, api: Arc<NativeDesktop>) {
    let model = with_panel(|panel| panel.model.clone()).expect("panel model");
    app.set_ws_file_rows(ModelRc::from(model));
    let search_api = api.clone();
    let select_api = api.clone();
    DESKTOP.with(|slot| *slot.borrow_mut() = Some(api.clone()));

    // Row click: a directory expands or collapses (lazy load on first open),
    // the load-more tail pages its directory, a file becomes selected.
    let weak = app.as_weak();
    let toggle_api = api.clone();
    app.on_ws_file_toggle(move |index| {
        let Some(app) = weak.upgrade() else {
            return;
        };
        // 普通点击结束多选：选中集只由 Ctrl/Shift 维护。
        if SELECTED.with(|slot| !slot.borrow().is_empty()) {
            SELECTED.with(|slot| slot.borrow_mut().clear());
            sync_selection(&app);
        }
        let Some(row) = app.get_ws_file_rows().row_data(index as usize) else {
            return;
        };
        let path = row.path.to_string();
        app.set_ws_file_active_path(row.path.clone());
        app.set_ws_file_active_index(index);
        // 普通点击也推进锚点：Shift 区间从最近一次激活的行起算。
        ANCHOR.with(|slot| *slot.borrow_mut() = path.clone());
        if search_active(&app) {
            // Flat search results: a directory leaves the result view and
            // reveals itself in the tree, files only take the highlight.
            if row.kind == 1 {
                exit_search(&app);
                reveal_dir(&app, toggle_api.clone(), &path);
            }
            return;
        }
        match row.kind {
            0 => {}
            1 => toggle_dir(&app, toggle_api.clone(), path),
            _ => load_more(&app, toggle_api.clone(), path),
        }
    });

    let weak = app.as_weak();
    let key_api = api.clone();
    app.on_ws_file_key(move |key| {
        let Some(app) = weak.upgrade() else {
            return;
        };
        if key == 9 {
            settle(&app, key_api.clone());
            return;
        }
        let rows = app.get_ws_file_rows();
        let count = rows.row_count();
        if count == 0 {
            return;
        }
        let active = usize::try_from(app.get_ws_file_active_index())
            .ok()
            .filter(|&index| index < count);
        let index = match key {
            0 => active.unwrap_or(1).saturating_sub(1),
            1 => active.map_or(0, |i| (i + 1).min(count - 1)),
            4 => 0,
            5 => count - 1,
            _ => active.unwrap_or(0),
        };
        let Some(row) = rows.row_data(index) else {
            return;
        };
        app.set_ws_file_active_path(row.path.clone());
        app.set_ws_file_active_index(index as i32);
        match key {
            2 if row.kind == 1 && row.expanded => {
                toggle_dir(&app, key_api.clone(), row.path.to_string())
            }
            2 => {
                let parent = parent_cloud_dir(&row.path);
                if let Some(i) = rows
                    .iter()
                    .position(|candidate| candidate.path == parent && candidate.kind == 1)
                {
                    app.set_ws_file_active_path(parent.into());
                    app.set_ws_file_active_index(i as i32);
                }
            }
            3 if row.kind == 1 && !row.expanded => {
                toggle_dir(&app, key_api.clone(), row.path.to_string())
            }
            6 => app.invoke_ws_file_menu(index as i32, MENU_OPEN),
            7 if row.kind != 2 => app.invoke_ws_file_menu(index as i32, MENU_RENAME),
            8 if row.kind != 2 => app.invoke_ws_file_menu(index as i32, MENU_DELETE),
            _ => {}
        }
    });

    // Refresh: root and every expanded directory in one bounded background
    // pass; while the search head holds results it re-runs the query instead.
    let refresh_api = api.clone();
    let weak = app.as_weak();
    app.on_ws_file_refresh(move || {
        let Some(app) = weak.upgrade() else {
            return;
        };
        settle(&app, refresh_api.clone());
    });

    // ---- head toolbar: search / multi-select ----
    install_search(app, search_api);
    install_selection(app, select_api);

    // Context menu (aligned with the web left-rail). `index` is -1 for the
    // blank-area entries (new entries use the selected directory); actions and
    // the destructive confirm dialog ride the shared prompt. Local folders
    // run the same menu minus the cloud-only download/archive/clear trio —
    // their writes execute straight off the disk in the prompt flow.
    let weak = app.as_weak();
    let menu_api = api.clone();
    app.on_ws_file_menu(move |index, action| {
        let Some(app) = weak.upgrade() else {
            return;
        };
        let row = (index >= 0)
            .then(|| app.get_ws_file_rows().row_data(index as usize))
            .flatten();
        // 面板在刷新时也要能打开写操作菜单：一次后台列目录不该把整块区域
        // 变成「点了没反应」。重命名/删除/新建只要求没有第二个对话框在等。
        if app.get_ws_prompt_open()
            && matches!(
                action,
                MENU_RENAME | MENU_DELETE | MENU_NEW_DIR | MENU_NEW_FILE | MENU_CLEAR
            )
        {
            return;
        }
        match action {
            MENU_OPEN => {
                if let Some(row) = row {
                    match row.kind {
                        0 => open_file(
                            &app,
                            menu_api.clone(),
                            row.path.to_string(),
                            row.name.to_string(),
                        ),
                        1 => {
                            // A directory found by search leaves the result
                            // view and reveals itself, like a row click.
                            if search_active(&app) {
                                exit_search(&app);
                                reveal_dir(&app, menu_api.clone(), row.path.as_str());
                            } else {
                                toggle_dir(&app, menu_api.clone(), row.path.to_string());
                            }
                        }
                        _ => load_more(&app, menu_api.clone(), row.path.to_string()),
                    }
                }
            }
            MENU_DOWNLOAD => {
                if !is_cloud_target() {
                    return;
                }
                if let Some(row) = row.filter(|row| row.kind == 0) {
                    download_file(
                        &app,
                        menu_api.clone(),
                        row.path.to_string(),
                        row.name.to_string(),
                    );
                }
            }
            MENU_RENAME => {
                if let Some(row) = row {
                    open_prompt(
                        &app,
                        PromptKind::Rename,
                        row.path.to_string(),
                        row.name.to_string(),
                    );
                }
            }
            MENU_DELETE => {
                if let Some(row) = row {
                    open_prompt(
                        &app,
                        PromptKind::Delete,
                        row.path.to_string(),
                        row.name.to_string(),
                    );
                }
            }
            MENU_REFERENCE => {
                if let Some(row) = row {
                    // 引用到聊天：在当前光标处插入路径，并恢复输入焦点。
                    let reference = match current_target() {
                        Target::Local(root) => std::path::Path::new(&root)
                            .join(row.path.as_str())
                            .to_string_lossy()
                            .into_owned(),
                        Target::Cloud => row.path.to_string(),
                    };
                    let caret = insert_chat_reference_at_cursor(&app, &reference);
                    app.invoke_set_draft_caret(caret);
                }
            }
            MENU_NEW_DIR => {
                let dir = row
                    .as_ref()
                    .map(|row| target_dir(&row.path, row.kind))
                    .unwrap_or_else(|| active_directory(&app));
                open_prompt(&app, PromptKind::NewDir, dir, String::new());
            }
            MENU_NEW_FILE => {
                let dir = row
                    .as_ref()
                    .map(|row| target_dir(&row.path, row.kind))
                    .unwrap_or_else(|| active_directory(&app));
                open_prompt(&app, PromptKind::NewFile, dir, String::new());
            }
            MENU_ARCHIVE => {
                // 打包下载：目录行打整棵子树，空白区打当前根（云端专属）。
                if !is_cloud_target() {
                    return;
                }
                let (path, name) = match row.as_ref() {
                    Some(row) if row.kind == 1 => (row.path.to_string(), row.name.to_string()),
                    _ => (String::new(), "workspace".to_string()),
                };
                archive_dir(&app, menu_api.clone(), path, name);
            }
            MENU_CLEAR => {
                // 清空只作用于云端工作目录根（对齐云端版空白区菜单，云端专属）。
                if !is_cloud_target() {
                    return;
                }
                if row.is_none() {
                    open_prompt(&app, PromptKind::Clear, String::new(), String::new());
                }
            }
            MENU_REVEAL => {
                // 与「打开本地工作区」同族：文件管理器是系统能力，放在工作线程
                // 上跑，失败只落状态条，不弹层。
                if let (Some(row), Target::Local(root)) = (row, current_target()) {
                    let api = menu_api.clone();
                    let weak = app.as_weak();
                    let path = row.path.to_string();
                    std::thread::spawn(move || {
                        let result = api.reveal_workspace_resource(&root, &path);
                        let _ = weak.upgrade_in_event_loop(move |app| {
                            if let Err(error) = result {
                                app.set_status(format!("打开失败：{error}").into());
                            }
                        });
                    });
                }
            }
            9 => {
                if let Target::Local(root) = current_target() {
                    let api = menu_api.clone();
                    let weak = app.as_weak();
                    std::thread::spawn(move || {
                        let result = api.open_workspace_resource(&root, "");
                        let _ = weak.upgrade_in_event_loop(move |app| {
                            if let Err(error) = result {
                                app.set_status(format!("打开失败：{error}").into());
                            }
                        });
                    });
                }
            }
            _ => {}
        }
    });

    // Modifier picking rides the same working set as the toolbar multi-select:
    // Ctrl/⌘ toggles one row, Shift extends a range from the anchor.
    let weak = app.as_weak();
    app.on_ws_file_pick(move |index, ctrl, shift| {
        let Some(app) = weak.upgrade() else {
            return;
        };
        pick_row(&app, index, ctrl, shift);
    });

    // Internal move drag: the row that owns the gesture reports begin (at the
    // drag threshold), hover (row index under the pointer) and drop (last
    // hover index, -3 on cancel). See `begin_drag_move` / `drag_hover` /
    // `commit_drag_drop` for the state machine.
    let weak = app.as_weak();
    app.on_ws_file_drag_begin(move |index| {
        let Some(app) = weak.upgrade() else {
            return;
        };
        begin_drag_move(&app, index);
    });
    let weak = app.as_weak();
    app.on_ws_file_drag_hover(move |index| {
        let Some(app) = weak.upgrade() else {
            return;
        };
        drag_hover(&app, index);
    });
    let weak = app.as_weak();
    let drop_api = api.clone();
    app.on_ws_file_drag_drop(move |index| {
        let Some(app) = weak.upgrade() else {
            return;
        };
        commit_drag_drop(&app, drop_api.clone(), index);
    });

    // Drag-in: Explorer drops land in the directory under the pointer — the
    // hovered folder itself, the parent of a hovered file, or the root for the
    // blank area (index -1). Nothing is refused just because a refresh is in
    // flight: the drop waits its turn like any other request.
    let weak = app.as_weak();
    let drop_api = api.clone();
    app.on_ws_file_drop(move |event, index| {
        let Some(app) = weak.upgrade() else {
            return;
        };
        if is_cloud_target() && app.get_ws_file_offline() {
            return;
        }
        let paths: Vec<PathBuf> = match event.data.file_paths() {
            Ok(iter) => iter
                .map(std::path::Path::to_path_buf)
                .take(MAX_DROP_FILES)
                .collect(),
            Err(_) => Vec::new(),
        };
        if paths.is_empty() {
            return;
        }
        let Some(directory) = drop_directory(&app, index) else {
            return;
        };
        start_transfer(&app, drop_api.clone(), directory, paths);
    });

    // Blank click / focus loss: drop the row highlight so the tree stops
    // claiming the folder the user last clicked.
    let weak = app.as_weak();
    app.on_ws_file_clear_active(move || {
        let Some(app) = weak.upgrade() else {
            return;
        };
        clear_active(&app);
    });

    // Files dropped on the composer become ordinary editable path references;
    // this covers both workspace drag-out and files arriving from Explorer.
    let weak = app.as_weak();
    app.on_composer_file_drop(move |event| {
        let Some(app) = weak.upgrade() else {
            return 0;
        };
        let Ok(paths) = event.data.file_paths() else {
            return 0;
        };
        let mut anchor = app.get_draft_anchor_offset();
        let mut cursor = app.get_draft_cursor_offset();
        let mut caret = cursor;
        for path in paths.take(MAX_DROP_FILES) {
            caret = insert_chat_reference(&app, &path.to_string_lossy(), anchor, cursor);
            anchor = caret;
            cursor = caret;
        }
        // External drag sources keep the OS keyboard focus unless the target
        // explicitly takes it. Restore the window before Slint places the caret.
        crate::native_window::restore_and_focus(app.window());
        app.window().request_redraw();
        caret
    });

    // Prompt dialog: one callback serves both stages (issue the cloud write,
    // then confirm the parked command) plus the destructive delete.
    let weak = app.as_weak();
    let prompt_api = api.clone();
    app.on_ws_prompt_accepted(move |value| {
        let Some(app) = weak.upgrade() else {
            return;
        };
        let Some(op) = PROMPT.with(|slot| slot.borrow_mut().take()) else {
            close_prompt(&app);
            return;
        };
        if app.get_ws_prompt_busy() {
            PROMPT.with(|slot| *slot.borrow_mut() = Some(op));
            return;
        }
        if !is_current(op.generation) || op.target != current_target() {
            return;
        }
        let value = value.trim().to_string();
        if op.command_id.is_none()
            && matches!(
                op.kind,
                PromptKind::Rename | PromptKind::NewDir | PromptKind::NewFile
            )
            && !valid_name(&value)
        {
            PROMPT.with(|slot| *slot.borrow_mut() = Some(op));
            app.set_ws_prompt_body(
                "请输入有效名称，不能包含路径分隔符或特殊字符（最多 120 字）".into(),
            );
            return;
        }
        if op.kind == PromptKind::Clear {
            clear_root(&app, prompt_api.clone());
            close_prompt(&app);
            return;
        }
        if op.kind == PromptKind::BatchDelete {
            close_prompt(&app);
            PROMPT.with(|slot| *slot.borrow_mut() = None);
            let paths = BATCH_PATHS.with(|slot| std::mem::take(&mut *slot.borrow_mut()));
            batch_delete(&app, prompt_api.clone(), paths);
            return;
        }
        let request = op.generation;
        let target = op.target.clone();
        if begin_busy(&app).is_none() {
            PROMPT.with(|slot| *slot.borrow_mut() = Some(op));
            app.set_ws_prompt_body("操作正在处理中，请稍后重试".into());
            return;
        }
        // A local workspace folder writes straight off the disk: no parked
        // command, no approval stage — validate, run, refresh.
        if let Target::Local(root) = &target {
            app.set_ws_prompt_busy(true);
            let kind = op.kind;
            let path = op.path.clone();
            // 本地写入只可能改动它所在的那个目录：重命名/删除列父目录（被改
            // 名的目录缓存已经丢掉），新建列写入的目标目录。
            let refresh_dir = match kind {
                PromptKind::Rename | PromptKind::Delete => parent_cloud_dir(&path),
                _ => path.clone(),
            };
            let weak = app.as_weak();
            let local_api = prompt_api.clone();
            let refresh_api = prompt_api.clone();
            let root = root.clone();
            std::thread::spawn(move || {
                let result = match kind {
                    PromptKind::Rename => local_api.workspace_local_rename(&root, &path, &value),
                    PromptKind::Delete => local_api.workspace_local_delete(&root, &path),
                    PromptKind::NewDir => {
                        local_api.workspace_local_mkdir(&root, &join_cloud(&path, &value))
                    }
                    PromptKind::NewFile => {
                        local_api.workspace_local_write(&root, &join_cloud(&path, &value))
                    }
                    PromptKind::Clear | PromptKind::BatchDelete => unreachable!(),
                };
                let _ = weak.upgrade_in_event_loop(move |app| {
                    end_busy(&app, refresh_api.clone(), request);
                    if !is_current(request) {
                        return;
                    }
                    match result {
                        Ok(()) => {
                            // A renamed or removed directory leaves stale page
                            // cache entries behind; drop them before the refresh
                            // re-lists the expanded set.
                            match kind {
                                PromptKind::Rename | PromptKind::Delete => drop_dir_cache(&path),
                                _ => {}
                            }
                            close_prompt(&app);
                            PROMPT.with(|slot| *slot.borrow_mut() = None);
                            app.set_status(done_message(kind, &value).into());
                            settle_dirs(&app, refresh_api, vec![refresh_dir]);
                        }
                        Err(error) => {
                            app.set_ws_prompt_busy(false);
                            PROMPT.with(|slot| {
                                *slot.borrow_mut() = Some(PromptOp {
                                    kind,
                                    path,
                                    command_id: None,
                                    generation: request,
                                    target,
                                })
                            });
                            app.set_ws_prompt_body(format!("操作失败：{error}").into());
                        }
                    }
                });
            });
            return;
        }
        // Stage two: the cloud parked the command; this accept confirms it.
        if let Some(command_id) = op.command_id.clone() {
            app.set_ws_prompt_busy(true);
            let weak = app.as_weak();
            let confirm_api = prompt_api.clone();
            let refresh_api = prompt_api.clone();
            std::thread::spawn(move || {
                let result = confirm_api.interlink_cloud_confirm(&command_id);
                let _ = weak.upgrade_in_event_loop(move |app| {
                    end_busy(&app, refresh_api.clone(), request);
                    if !is_current(request) {
                        return;
                    }
                    app.set_ws_prompt_busy(false);
                    match result {
                        Ok(CloudOpOutcome::Done(_)) => {
                            if matches!(op.kind, PromptKind::Rename | PromptKind::Delete) {
                                drop_dir_cache(&op.path);
                            }
                            close_prompt(&app);
                            PROMPT.with(|slot| *slot.borrow_mut() = None);
                            app.set_status("云端已执行".into());
                            settle(&app, refresh_api);
                        }
                        Ok(CloudOpOutcome::NeedsApproval { command_id }) => {
                            // 确认路径不应停泊（等待终态）；保守恢复现场。
                            PROMPT.with(|slot| {
                                *slot.borrow_mut() = Some(PromptOp {
                                    kind: op.kind,
                                    path: op.path,
                                    command_id: Some(command_id),
                                    generation: request,
                                    target,
                                })
                            });
                            app.set_ws_prompt_body("云端命令仍在等待确认，请稍后重试。".into());
                        }
                        Ok(CloudOpOutcome::Failed(reason)) => {
                            PROMPT.with(|slot| *slot.borrow_mut() = Some(op));
                            app.set_ws_prompt_body(reason.into());
                        }
                        Err(error) => {
                            PROMPT.with(|slot| *slot.borrow_mut() = Some(op));
                            app.set_ws_prompt_body(format!("确认失败：{error}").into());
                        }
                    }
                });
            });
            return;
        }
        // Stage one: validate, then issue the cloud write command.
        app.set_ws_prompt_busy(true);
        let kind = op.kind;
        let path = op.path.clone();
        let weak = app.as_weak();
        let issue_api = prompt_api.clone();
        let refresh_api = prompt_api.clone();
        std::thread::spawn(move || {
            let result = match kind {
                PromptKind::Rename => issue_api.interlink_cloud_rename(&path, &value),
                PromptKind::Delete => issue_api.interlink_cloud_delete(&path),
                PromptKind::NewDir => issue_api.interlink_cloud_mkdir(&join_cloud(&path, &value)),
                PromptKind::NewFile => {
                    issue_api.interlink_cloud_write(&join_cloud(&path, &value), "")
                }
                PromptKind::Clear | PromptKind::BatchDelete => unreachable!(),
            };
            let _ = weak.upgrade_in_event_loop(move |app| {
                end_busy(&app, refresh_api.clone(), request);
                if !is_current(request) {
                    return;
                }
                match result {
                    Ok(CloudOpOutcome::NeedsApproval { command_id }) => {
                        // 云端停泊了命令：切换为确认阶段，用户确认后才执行。
                        PROMPT.with(|slot| {
                            *slot.borrow_mut() = Some(PromptOp {
                                kind,
                                path,
                                command_id: Some(command_id),
                                generation: request,
                                target,
                            })
                        });
                        app.set_ws_prompt_busy(false);
                        app.set_ws_prompt_body("云端要求确认后才会执行此操作。".into());
                        app.set_ws_prompt_input(false);
                        app.set_ws_prompt_confirm("确认执行".into());
                        app.set_ws_prompt_danger(true);
                    }
                    Ok(CloudOpOutcome::Done(_)) => {
                        // Same stale-cache rule as the local path: the renamed or
                        // removed directory must not be re-listed on refresh.
                        if matches!(kind, PromptKind::Rename | PromptKind::Delete) {
                            drop_dir_cache(&path);
                        }
                        close_prompt(&app);
                        PROMPT.with(|slot| *slot.borrow_mut() = None);
                        app.set_status(done_message(kind, &value).into());
                        settle(&app, refresh_api);
                    }
                    Ok(CloudOpOutcome::Failed(reason)) => {
                        app.set_ws_prompt_busy(false);
                        PROMPT.with(|slot| {
                            *slot.borrow_mut() = Some(PromptOp {
                                kind,
                                path,
                                command_id: None,
                                generation: request,
                                target,
                            })
                        });
                        app.set_ws_prompt_body(reason.into());
                    }
                    Err(error) => {
                        app.set_ws_prompt_busy(false);
                        PROMPT.with(|slot| {
                            *slot.borrow_mut() = Some(PromptOp {
                                kind,
                                path,
                                command_id: None,
                                generation: request,
                                target,
                            })
                        });
                        app.set_ws_prompt_body(format!("操作失败：{error}").into());
                    }
                }
            });
        });
    });

    let weak = app.as_weak();
    app.on_ws_prompt_canceled(move || {
        if let Some(app) = weak.upgrade() {
            if app.get_ws_prompt_busy() {
                return;
            }
            close_prompt(&app);
        }
        PROMPT.with(|slot| *slot.borrow_mut() = None);
    });
}

// ---------------------------------------------------------------- transfer

/// One bounded copy/upload fan-out into one directory — the drop gesture and
/// the skill file area's upload tile share it. The file work runs on a worker;
/// the panel settles and reports once it lands.
fn start_transfer(
    app: &MainWindow,
    api: Arc<NativeDesktop>,
    directory: String,
    paths: Vec<PathBuf>,
) {
    let Some(request) = begin_busy(app) else {
        app.set_status("操作正在处理中，请稍后重试".into());
        return;
    };
    let local = !is_cloud_target();
    let count = paths.len();
    app.set_status(
        if local {
            format!("正在复制 {count} 个文件…")
        } else {
            format!("正在上传 {count} 个文件…")
        }
        .into(),
    );
    let weak = app.as_weak();
    let target = current_target();
    let refresh_dir = directory.clone();
    std::thread::spawn(move || {
        let (done, failed) = match &target {
            Target::Local(root) => copy_files(&api, root, &directory, &paths),
            Target::Cloud => upload_files(&api, &directory, &paths),
        };
        let _ = weak.upgrade_in_event_loop(move |app| {
            end_busy(&app, api.clone(), request);
            if !is_current(request) {
                return;
            }
            settle_dirs(&app, api, vec![refresh_dir]);
            let mut message = format!(
                "已{verb} {done}/{count} 个文件",
                verb = if local { "复制" } else { "上传" }
            );
            if !failed.is_empty() {
                message.push_str(&format!("；失败：{}", failed.join("；")));
            }
            app.set_status(message.into());
        });
    });
}

/// The display name of a directory path for the archive flow; the root
/// archives as "workspace".
fn file_tail_name(path: &str) -> String {
    path.rsplit_once('/')
        .map(|(_, tail)| tail.to_string())
        .filter(|tail| !tail.is_empty())
        .unwrap_or_else(|| "workspace".to_string())
}

// ----------------------------------------------------------------- search

/// The head search: edits are debounced, each run carries a serial so a late
/// listing never replaces a newer result, and the flat result rows replace
/// the tree until the field closes.
fn install_search(app: &MainWindow, api: Arc<NativeDesktop>) {
    let weak = app.as_weak();
    let debounce_api = api.clone();
    app.on_ws_file_search_edit(move |text| {
        let Some(app) = weak.upgrade() else {
            return;
        };
        if text.trim().is_empty() {
            // An emptied field returns to the tree without waiting out the
            // debounce.
            SEARCH_TIMER.with(|timer| timer.borrow().stop());
            SEARCH_SERIAL.with(|slot| slot.set(slot.get().wrapping_add(1)));
            app.set_ws_file_search_busy(false);
            app.set_ws_file_search_active(false);
            app.set_ws_file_error("".into());
            rebuild(&app);
            return;
        }
        let weak = weak.clone();
        let api = debounce_api.clone();
        SEARCH_TIMER.with(|timer| {
            timer
                .borrow()
                .start(TimerMode::SingleShot, SEARCH_DEBOUNCE, move || {
                    if let Some(app) = weak.upgrade() {
                        let query = app.get_ws_file_search_query().to_string();
                        run_search(&app.as_weak(), api.clone(), query);
                    }
                });
        });
    });

    let weak = app.as_weak();
    let accept_api = api.clone();
    app.on_ws_file_search_accept(move |text| {
        let Some(app) = weak.upgrade() else {
            return;
        };
        SEARCH_TIMER.with(|timer| timer.borrow().stop());
        run_search(&app.as_weak(), accept_api.clone(), text.to_string());
    });

    let weak = app.as_weak();
    app.on_ws_file_search_cancel(move || {
        if let Some(app) = weak.upgrade() {
            exit_search(&app);
        }
    });
}

/// True while flat search results replaced the tree: an open field with a
/// non-empty query.
fn search_active(app: &MainWindow) -> bool {
    app.get_ws_file_search_open() && !app.get_ws_file_search_query().trim().is_empty()
}

/// Close the search head and restore the cached tree rows.
fn exit_search(app: &MainWindow) {
    SEARCH_TIMER.with(|timer| timer.borrow().stop());
    SEARCH_SERIAL.with(|slot| slot.set(slot.get().wrapping_add(1)));
    app.set_ws_file_search_query("".into());
    app.set_ws_file_search_open(false);
    app.set_ws_file_search_busy(false);
    app.set_ws_file_search_active(false);
    app.set_ws_file_error("".into());
    rebuild(app);
}

/// Run one bounded filename search on a worker thread; results land as flat
/// rows (depth 0, no page tails) unless a newer query superseded them.
fn run_search(weak: &slint::Weak<MainWindow>, api: Arc<NativeDesktop>, query: String) {
    let trimmed = query.trim().to_string();
    if trimmed.is_empty() {
        if let Some(app) = weak.upgrade() {
            exit_search(&app);
        }
        return;
    }
    let Some(app) = weak.upgrade() else {
        return;
    };
    let serial = SEARCH_SERIAL.with(|slot| {
        slot.set(slot.get().wrapping_add(1));
        slot.get()
    });
    app.set_ws_file_search_busy(true);
    app.set_ws_file_search_active(true);
    let weak = weak.clone();
    let target = current_target();
    std::thread::spawn(move || {
        let result = match &target {
            Target::Local(root) => api.workspace_local_search(root, &trimmed),
            Target::Cloud => api.interlink_cloud_search(&trimmed),
        };
        let _ = weak.upgrade_in_event_loop(move |app| {
            if SEARCH_SERIAL.with(Cell::get) != serial {
                return;
            }
            app.set_ws_file_search_busy(false);
            match result {
                Ok(listing) if listing_status(&listing) == "succeeded" => {
                    app.set_ws_file_search_active(true);
                    app.set_ws_file_error("".into());
                    // Flat results pin nothing; the panel derives that itself.
                    let mut search = search_rows(listing.entries);
                    stamp_subtree_ends(&mut search);
                    with_panel(|panel| panel.model.set_vec(search));
                }
                outcome => {
                    let message = outcome
                        .ok()
                        .and_then(|listing| listing.error)
                        .unwrap_or_else(|| "目标未返回结果".to_string());
                    app.set_ws_file_search_active(true);
                    app.set_ws_file_error(format!("搜索失败：{message}").into());
                    with_panel(|panel| panel.model.set_vec(Vec::new()));
                }
            }
        });
    });
}

/// Flat projection of search results. Depth 0, no page tails; the selected
/// flags ride the shared working set so batch actions keep working across
/// search sessions.
fn search_rows(entries: Vec<NativeInterlinkEntry>) -> Vec<WorkspaceFileRow> {
    let selected: std::collections::HashSet<String> =
        SELECTED.with(|slot| slot.borrow().iter().cloned().collect());
    entries
        .into_iter()
        .map(|entry| {
            let is_dir = entry.kind == "dir" || entry.kind == "directory";
            WorkspaceFileRow {
                path: entry.path.as_str().into(),
                name: entry.name.as_str().into(),
                kind: if is_dir { 1 } else { 0 },
                size_text: if is_dir {
                    slint::SharedString::default()
                } else {
                    format_size(entry.size).as_str().into()
                },
                icon: if is_dir {
                    slint::Image::default()
                } else {
                    crate::file_icons::workspace_file_icon(&entry.name, &entry.kind)
                },
                depth: 0,
                expanded: false,
                loading: false,
                remaining: 0,
                selected: selected.contains(&entry.path),
                subtree_end: 0,
            }
        })
        .collect()
}

/// Reveal a path found by search: expand every cached ancestor and load the
/// ones the cache lost, so the tree shows it once the search head closes.
fn reveal_dir(app: &MainWindow, api: Arc<NativeDesktop>, path: &str) {
    let mut prefix = String::new();
    for segment in path.split('/') {
        if !prefix.is_empty() {
            prefix.push('/');
        }
        prefix.push_str(segment);
        let known = with_panel(|panel| {
            panel
                .dirs
                .get(&prefix)
                .map(|dir| (dir.loaded, dir.expanded, dir.loading))
        })
        .flatten();
        match known {
            Some((loaded, expanded, loading)) => {
                if !expanded && !loading {
                    with_panel(|panel| {
                        if let Some(dir) = panel.dirs.get_mut(&prefix) {
                            dir.expanded = true;
                        }
                    });
                }
                if !loaded && !loading {
                    load_dir(&app_weak(app), api.clone(), prefix.clone(), 0);
                }
            }
            None => load_dir(&app_weak(app), api.clone(), prefix.clone(), 0),
        }
    }
    rebuild(app);
}

// -------------------------------------------------------------- selection

/// Multi-select: the working set feeds the row highlight and the two batch
/// actions (download fan-out, delete under one shared confirmation) offered by
/// the row context menu.
fn install_selection(app: &MainWindow, api: Arc<NativeDesktop>) {
    let weak = app.as_weak();
    let action_api = api.clone();
    app.on_ws_file_selection_action(move |action| {
        let Some(app) = weak.upgrade() else {
            return;
        };
        match action {
            0 => {
                SELECTED.with(|slot| slot.borrow_mut().clear());
                sync_selection(&app);
            }
            1 => batch_download(&app, action_api.clone()),
            2 => {
                if app.get_ws_prompt_open() {
                    return;
                }
                let paths = SELECTED.with(|slot| slot.borrow().clone());
                if paths.is_empty() {
                    return;
                }
                BATCH_PATHS.with(|slot| *slot.borrow_mut() = paths);
                open_prompt(&app, PromptKind::BatchDelete, String::new(), String::new());
            }
            _ => {}
        }
    });
}

/// Project the working set into the visible rows and the head count. Rows are
/// patched in place, so checking one item does not rebuild the tree.
fn sync_selection(app: &MainWindow) {
    app.set_ws_file_selected_count(SELECTED.with(|slot| slot.borrow().len()) as i32);
    if search_active(app) {
        // Search rows carry no check tiles; the flags land on their next
        // projection.
        return;
    }
    let selected: std::collections::HashSet<String> =
        SELECTED.with(|slot| slot.borrow().iter().cloned().collect());
    let rows = app.get_ws_file_rows();
    for index in 0..rows.row_count() {
        let Some(mut row) = rows.row_data(index) else {
            continue;
        };
        let wanted = selected.contains(row.path.as_str());
        if row.selected != wanted {
            row.selected = wanted;
            rows.set_row_data(index, row);
        }
    }
}

/// Modifier picking on a row, matching the web left rail: Ctrl/⌘ toggles the
/// row in the working set, Shift extends a range from the anchor (with Ctrl
/// the range joins the existing set, without it the set becomes the range).
/// Load-more tails are never pickable.
fn pick_row(app: &MainWindow, index: i32, ctrl: bool, shift: bool) {
    let Some(row) = app.get_ws_file_rows().row_data(index as usize) else {
        return;
    };
    if row.kind == 2 {
        return;
    }
    let path = row.path.to_string();
    if shift {
        let anchor = ANCHOR.with(|slot| slot.borrow().clone());
        let flat: Vec<String> = app
            .get_ws_file_rows()
            .iter()
            .filter(|row| row.kind != 2)
            .map(|row| row.path.to_string())
            .collect();
        let from = flat.iter().position(|item| item == &anchor);
        let to = flat.iter().position(|item| item == &path);
        if let (Some(from), Some(to)) = (from, to) {
            let (from, to) = if from <= to { (from, to) } else { (to, from) };
            let range = &flat[from..=to];
            if range.len() > MAX_SELECTED {
                app.set_status(format!("一次最多选择 {MAX_SELECTED} 项").into());
                return;
            }
            SELECTED.with(|slot| {
                let mut list = slot.borrow_mut();
                if ctrl {
                    for item in range {
                        if !list.contains(item) {
                            list.push(item.clone());
                        }
                    }
                } else {
                    *list = range.to_vec();
                }
            });
            sync_selection(app);
            ANCHOR.with(|slot| *slot.borrow_mut() = path);
            return;
        }
        // 锚点行已不在视野里（刷新或收起后）：Shift 退化为单选起点。
    }
    if ctrl {
        let picked = SELECTED.with(|slot| {
            let mut list = slot.borrow_mut();
            if let Some(position) = list.iter().position(|item| item == &path) {
                list.remove(position);
                true
            } else if list.len() >= MAX_SELECTED {
                false
            } else {
                list.push(path.clone());
                true
            }
        });
        if !picked {
            app.set_status(format!("一次最多选择 {MAX_SELECTED} 项").into());
        }
    } else {
        SELECTED.with(|slot| *slot.borrow_mut() = vec![path.clone()]);
    }
    sync_selection(app);
    ANCHOR.with(|slot| *slot.borrow_mut() = path);
}

// --------------------------------------------------------------- move drag

/// Begin the internal move drag at a row: the batch is the whole working set
/// when the row belongs to it, otherwise just this row.
fn begin_drag_move(app: &MainWindow, index: i32) {
    if DRAG_OUT.get() {
        return;
    }
    let Some(row) = app.get_ws_file_rows().row_data(index as usize) else {
        return;
    };
    if row.kind == 2 {
        return;
    }
    let path = row.path.to_string();
    let items = if SELECTED.with(|slot| slot.borrow().iter().any(|item| item == &path)) {
        let kinds: std::collections::HashMap<String, i32> = app
            .get_ws_file_rows()
            .iter()
            .map(|row| (row.path.to_string(), row.kind))
            .collect();
        SELECTED.with(|slot| {
            slot.borrow()
                .iter()
                .map(|selected| {
                    let kind = kinds.get(selected).copied().unwrap_or(0);
                    (selected.clone(), kind)
                })
                .collect()
        })
    } else {
        vec![(path, row.kind)]
    };
    if items.is_empty() {
        return;
    }
    DRAG_MOVE.with(|slot| *slot.borrow_mut() = Some(DragMove { items }));
    app.set_ws_file_dragging(true);
    app.set_ws_file_drop_path("".into());
    app.set_ws_file_drop_root(false);
}

/// The directory a hovered row resolves to: a directory row is the target, a
/// file row is its parent (the container the pointer is really over), the
/// load-more tail is nothing. `-1` (blank space) is the root.
fn resolve_drop_dir(app: &MainWindow, index: i32) -> Option<String> {
    match index {
        -1 => Some(String::new()),
        index if index >= 0 => {
            let row = app.get_ws_file_rows().row_data(index as usize)?;
            match row.kind {
                1 => Some(row.path.to_string()),
                0 => Some(parent_cloud_dir(&row.path)),
                _ => None,
            }
        }
        _ => None,
    }
}

/// The directory an Explorer drop lands in: the hovered directory itself, the
/// parent of a hovered file, the folder a load-more tail belongs to, or the
/// root for the blank area (`-1`). The landing row comes from the pointer, so
/// a folder clicked earlier never captures a later drag-in.
fn drop_directory(app: &MainWindow, index: i32) -> Option<String> {
    match index {
        -1 => Some(String::new()),
        index if index >= 0 => match app.get_ws_file_rows().row_data(index as usize) {
            Some(row) => Some(match row.kind {
                1 => row.path.to_string(),
                0 => parent_cloud_dir(&row.path),
                _ => row.path.to_string(),
            }),
            // 行在拖放之间被刷新掉了：退回根目录，别让用户拖进来的文件凭空消失。
            None => Some(String::new()),
        },
        _ => None,
    }
}

/// Drop the row highlight on a blank click or when the panel loses focus, so
/// the tree stops presenting the last-clicked folder as the place writes go.
fn clear_active(app: &MainWindow) {
    if app.get_ws_file_active_path().is_empty() && app.get_ws_file_active_index() < 0 {
        return;
    }
    app.set_ws_file_active_path("".into());
    app.set_ws_file_active_index(-1);
}

/// Whether one dragged path can move into the target directory: not itself,
/// not its own subtree, and not already living there.
fn movable_to(path: &str, target_dir: &str) -> bool {
    if path == target_dir || (!target_dir.is_empty() && is_descendant(target_dir, path)) {
        return false;
    }
    parent_cloud_dir(path) != target_dir
}

fn clear_drag_state(app: &MainWindow) {
    DRAG_MOVE.with(|slot| *slot.borrow_mut() = None);
    app.set_ws_file_dragging(false);
    app.set_ws_file_drop_path("".into());
    app.set_ws_file_drop_root(false);
}

/// Hover projection: light up the resolved target only when at least one
/// dragged path would actually change directory, like the web tree does.
fn drag_hover(app: &MainWindow, index: i32) {
    let Some(items) = DRAG_MOVE.with(|slot| slot.borrow().as_ref().map(|drag| drag.items.clone()))
    else {
        return;
    };
    let Some(dir) = resolve_drop_dir(app, index) else {
        app.set_ws_file_drop_path("".into());
        app.set_ws_file_drop_root(false);
        return;
    };
    let movable = items.iter().any(|(path, _)| movable_to(path, &dir));
    app.set_ws_file_drop_path(if movable && !dir.is_empty() {
        dir.as_str().into()
    } else {
        "".into()
    });
    app.set_ws_file_drop_root(movable && dir.is_empty());
}

/// Release over a target: resolve the directory fresh from the current rows
/// (a listing may have landed mid-drag and shifted the indices), keep only
/// the paths that really change directory, and run the move.
fn commit_drag_drop(app: &MainWindow, api: Arc<NativeDesktop>, index: i32) {
    let drag = DRAG_MOVE.with(|slot| slot.borrow_mut().take());
    clear_drag_state(app);
    let Some(drag) = drag else {
        return;
    };
    if index <= -2 {
        return;
    }
    let Some(target) = resolve_drop_dir(app, index) else {
        return;
    };
    let items: Vec<(String, i32)> = drag
        .items
        .into_iter()
        .filter(|(path, _)| movable_to(path, &target))
        .collect();
    if items.is_empty() {
        return;
    }
    perform_move(app, api, items, target);
}

/// Run one bounded move fan-out into `target_dir` (empty = the root). Local
/// entries rename straight off the disk; cloud entries ride `workspace.move`
/// with parked approvals auto-confirmed — the drop gesture is the user's own
/// decision, matching the drag-in uploads and the batch delete.
fn perform_move(
    app: &MainWindow,
    api: Arc<NativeDesktop>,
    items: Vec<(String, i32)>,
    target_dir: String,
) {
    let Some(request) = begin_busy(app) else {
        app.set_status("操作正在处理中，请稍后重试".into());
        return;
    };
    let total = items.len();
    app.set_status(format!("正在移动 {total} 项…").into());
    let weak = app.as_weak();
    let target = current_target();
    // 源目录与目标目录都要重列；被搬走的目录连同子树缓存失效。
    let mut refresh_dirs = vec![target_dir.clone()];
    for (path, _) in &items {
        let parent = parent_cloud_dir(path);
        if !refresh_dirs.contains(&parent) {
            refresh_dirs.push(parent);
        }
    }
    std::thread::spawn(move || {
        let mut done = 0usize;
        let mut failed: Vec<String> = Vec::new();
        let mut moved: Vec<String> = Vec::new();
        for (path, kind) in &items {
            let mut outcome = match &target {
                Target::Local(root) => api
                    .workspace_local_move(root, path, &target_dir)
                    .map(|_| CloudOpOutcome::Done(path.clone())),
                Target::Cloud => api.interlink_cloud_move(path, *kind == 1, &target_dir),
            };
            if let Ok(CloudOpOutcome::NeedsApproval { command_id }) = &outcome {
                outcome = api.interlink_cloud_confirm(command_id);
            }
            match outcome {
                Ok(CloudOpOutcome::Done(_)) => {
                    done += 1;
                    moved.push(path.clone());
                    // 目录搬走后它和子树的页面缓存都属于旧路径。
                    if *kind == 1 {
                        drop_dir_cache(path);
                    }
                }
                Ok(CloudOpOutcome::NeedsApproval { .. }) => {
                    failed.push(format!("{path}（云端命令仍待确认）"))
                }
                Ok(CloudOpOutcome::Failed(reason)) => failed.push(format!("{path}（{reason}）")),
                Err(error) => failed.push(format!("{path}（{error}）")),
            }
        }
        let _ = weak.upgrade_in_event_loop(move |app| {
            end_busy(&app, api.clone(), request);
            if !is_current(request) {
                return;
            }
            if !moved.is_empty() {
                SELECTED.with(|slot| {
                    slot.borrow_mut().retain(|item| !moved.contains(item));
                });
                sync_selection(&app);
            }
            let mut message = format!("已移动 {done}/{total} 项");
            if !failed.is_empty() {
                message.push_str(&format!("；失败：{}", failed.join("；")));
            }
            app.set_status(message.into());
            settle_dirs(&app, api, refresh_dirs);
        });
    });
}

/// The internal drag left the window (Windows only, reported by the pointer
/// chase): convert it into an OS copy drag when exactly one file is being
/// carried — the native file-manager idiom. Batches and directories have no
/// OS carrier here (batch export lives in the multi-select download), so the
/// gesture just ends.
pub(crate) fn drag_left_window(app: &MainWindow) {
    let Some(drag) = DRAG_MOVE.with(|slot| slot.borrow_mut().take()) else {
        return;
    };
    clear_drag_state(app);
    let Some(api) = DESKTOP.with(|slot| slot.borrow().clone()) else {
        return;
    };
    if drag.items.len() != 1 || drag.items[0].1 != 0 {
        app.set_status("拖出窗口仅支持单个文件；整批移动请在目录内拖放".into());
        return;
    }
    let path = drag.items[0].0.clone();
    let name = path
        .rsplit_once('/')
        .map(|(_, tail)| tail)
        .unwrap_or(&path)
        .to_string();
    match current_target() {
        // A local workspace folder resolves to a path with a couple of stat
        // calls; the modal OLE gesture must run on this thread (see
        // `begin_os_drag`).
        Target::Local(root) => match api.workspace_local_resolve(&root, &path) {
            Ok(local) => begin_os_drag(app, &local, &name),
            Err(error) => app.set_status(format!("无法拖出 {name}：{error}").into()),
        },
        // Cloud files have to be staged first — a network pull that must not
        // stall the UI thread. The gesture is picked up afterwards if the
        // button is still held; otherwise the copy is already on disk and the
        // user is told so instead of a ghost drop at the cursor.
        Target::Cloud => {
            DRAG_OUT.set(true);
            let weak = app.as_weak();
            std::thread::spawn(move || {
                let staged = api.interlink_cloud_stage(&path);
                let _ = weak.upgrade_in_event_loop(move |app| match staged {
                    Ok(local) if crate::os_drag::pointer_button_held() => {
                        begin_os_drag(&app, &local, &name);
                    }
                    Ok(_) => {
                        DRAG_OUT.set(false);
                        app.set_status(
                            format!("{name} 已拉取到本地临时缓存，按住再拖一次即可移出").into(),
                        );
                    }
                    Err(error) => {
                        DRAG_OUT.set(false);
                        app.set_status(format!("无法拖出 {name}：{error}").into());
                    }
                });
            });
        }
    }
}

/// Batch download: every selected entry lands in one user-picked folder.
/// Local entries are copied out; cloud files stream down with non-colliding
/// names and cloud directories stream as zip archives. The cloud branch keeps
/// its target snapshot so the worker never falls back to a thread-local
/// default (which previously misread a local export as a cloud one).
fn batch_download(app: &MainWindow, api: Arc<NativeDesktop>) {
    let selected: std::collections::HashSet<String> =
        SELECTED.with(|slot| slot.borrow().iter().cloned().collect());
    let targets: Vec<(String, i32)> = app
        .get_ws_file_rows()
        .iter()
        .filter(|row| row.kind != 2 && selected.contains(row.path.as_str()))
        .map(|row| (row.path.to_string(), row.kind))
        .collect();
    if targets.is_empty() {
        return;
    }
    if DOWNLOAD_PICKING.swap(true, Ordering::AcqRel) {
        return;
    }
    let cloud = is_cloud_target();
    let root = match current_target() {
        Target::Local(root) => root,
        Target::Cloud => String::new(),
    };
    let title = if cloud {
        "选择保存位置"
    } else {
        "选择导出位置"
    };
    let weak = app.as_weak();
    crate::file_dialog::pick_directory_async(&app.window(), title, move |picked| {
        DOWNLOAD_PICKING.store(false, Ordering::Release);
        let Some(app) = weak.upgrade() else { return };
        if let Some(destination) = picked {
            run_batch_download(&app, api, targets, root, cloud, destination);
        }
    });
}

fn run_batch_download(
    app: &MainWindow,
    api: Arc<NativeDesktop>,
    targets: Vec<(String, i32)>,
    root: String,
    cloud: bool,
    destination: String,
) {
    let Some(request) = begin_busy(app) else {
        app.set_status("操作正在处理中，请稍后重试".into());
        return;
    };
    app.set_status(format!("正在下载 {} 项…", targets.len()).into());
    let weak = app.as_weak();
    std::thread::spawn(move || {
        let mut done = 0usize;
        let mut failed: Vec<String> = Vec::new();
        for (path, kind) in &targets {
            let outcome = if cloud {
                match kind {
                    1 => api
                        .interlink_cloud_archive_to(path, &file_tail_name(path), &destination)
                        .map(|_| ()),
                    _ => api.interlink_cloud_download(path, &destination).map(|_| ()),
                }
            } else {
                api.workspace_local_export(&root, path, &destination)
                    .map(|_| ())
            };
            match outcome {
                Ok(()) => done += 1,
                Err(error) => failed.push(format!("{path}（{error}）")),
            }
        }
        let reveal = if cloud && done > 0 {
            api.open_workspace_resource(&destination, "")
                .map_err(|error| error.to_string())
        } else {
            Ok(())
        };
        let total = targets.len();
        let _ = weak.upgrade_in_event_loop(move |app| {
            end_busy(&app, api.clone(), request);
            if !is_current(request) {
                return;
            }
            let mut message = format!("已下载 {done}/{total} 项到 {destination}");
            if !failed.is_empty() {
                message.push_str(&format!("；失败：{}", failed.join("；")));
            }
            if let Err(error) = reveal {
                message.push_str(&format!("；无法打开保存位置：{error}"));
            }
            app.set_status(message.into());
        });
    });
}

/// Batch delete: one shared confirmation, then a bounded fan-out. The cloud
/// parks each delete for approval — the confirmed dialog is the user's
/// decision, so parked commands auto-confirm like the drag-in uploads.
fn batch_delete(app: &MainWindow, api: Arc<NativeDesktop>, paths: Vec<String>) {
    if paths.is_empty() {
        return;
    }
    let Some(request) = begin_busy(app) else {
        app.set_status("操作正在处理中，请稍后重试".into());
        return;
    };
    app.set_status(format!("正在删除 {} 项…", paths.len()).into());
    let weak = app.as_weak();
    let target = current_target();
    // 删除只会改动每一行所在的目录。
    let mut refresh_dirs: Vec<String> = Vec::new();
    for path in &paths {
        let parent = parent_cloud_dir(path);
        if !refresh_dirs.contains(&parent) {
            refresh_dirs.push(parent);
        }
    }
    std::thread::spawn(move || {
        let mut done = 0usize;
        let mut failed: Vec<String> = Vec::new();
        for path in &paths {
            let mut outcome = match &target {
                Target::Local(root) => api
                    .workspace_local_delete(root, path)
                    .map(|_| CloudOpOutcome::Done(path.clone())),
                Target::Cloud => api.interlink_cloud_delete(path),
            };
            if let Ok(CloudOpOutcome::NeedsApproval { command_id }) = &outcome {
                outcome = api.interlink_cloud_confirm(command_id);
            }
            match outcome {
                Ok(CloudOpOutcome::Done(_)) => {
                    done += 1;
                    drop_dir_cache(path);
                }
                Ok(CloudOpOutcome::NeedsApproval { .. }) => {
                    failed.push(format!("{path}（云端命令仍待确认）"))
                }
                Ok(CloudOpOutcome::Failed(reason)) => failed.push(format!("{path}（{reason}）")),
                Err(error) => failed.push(format!("{path}（{error}）")),
            }
        }
        let total = paths.len();
        let _ = weak.upgrade_in_event_loop(move |app| {
            end_busy(&app, api.clone(), request);
            if !is_current(request) {
                return;
            }
            SELECTED.with(|slot| slot.borrow_mut().clear());
            app.set_ws_file_selected_count(0);
            let mut message = format!("已删除 {done}/{total} 项");
            if !failed.is_empty() {
                message.push_str(&format!("；失败：{}", failed.join("；")));
            }
            app.set_status(message.into());
            settle_dirs(&app, api, refresh_dirs);
        });
    });
}

/// Post-mutation settle: re-run the active search, otherwise refresh the
/// tree. Every write path funnels here so a result view never goes stale.
fn settle(app: &MainWindow, api: Arc<NativeDesktop>) {
    if search_active(app) {
        let query = app.get_ws_file_search_query().to_string();
        run_search(&app.as_weak(), api, query);
        return;
    }
    refresh(app, api);
}

/// Post-write settle scoped to the directories the write touched. A rename,
/// delete, new entry, move or drop changes exactly the directories it names;
/// re-listing every open branch for those was the whole cost of the operation.
fn settle_dirs(app: &MainWindow, api: Arc<NativeDesktop>, dirs: Vec<String>) {
    if search_active(app) {
        let query = app.get_ws_file_search_query().to_string();
        run_search(&app.as_weak(), api, query);
        return;
    }
    let mut unique: Vec<String> = Vec::new();
    for path in dirs {
        if !unique.contains(&path) {
            unique.push(path);
        }
    }
    refresh_scope(app, api, RefreshScope::Dirs(unique));
}

/// Open the shared prompt dialog for one workspace write (cloud or local);
/// destructive deletes hide the input and flip the dialog into its danger
/// styling.
fn open_prompt(app: &MainWindow, kind: PromptKind, path: String, name: String) {
    let local = !is_cloud_target();
    let root_word = if local {
        "工作目录"
    } else {
        "云端工作目录"
    };
    let (title, body, confirm, danger, input, seed) = match kind {
        PromptKind::Rename => (
            "重命名",
            format!("重命名「{name}」为："),
            "确认重命名",
            false,
            true,
            name,
        ),
        PromptKind::Delete => (
            "删除",
            if local {
                format!("删除「{name}」？本地文件删除后不可恢复。")
            } else {
                format!("删除「{name}」？云端文件不可恢复。")
            },
            "删除",
            true,
            false,
            String::new(),
        ),
        PromptKind::NewDir => (
            "新建目录",
            if path.is_empty() {
                format!("在{root_word}根下新建目录，名称：")
            } else {
                format!("在 {path} 下新建目录，名称：")
            },
            "新建",
            false,
            true,
            String::new(),
        ),
        PromptKind::NewFile => (
            "新建文件",
            if path.is_empty() {
                format!("在{root_word}根下新建空文件，名称：")
            } else {
                format!("在 {path} 下新建空文件，名称：")
            },
            "新建",
            false,
            true,
            String::new(),
        ),
        PromptKind::Clear => (
            "清空工作目录",
            "清空云端工作目录中的全部文件和子目录？此操作不可恢复。".into(),
            "确认清空",
            true,
            false,
            String::new(),
        ),
        PromptKind::BatchDelete => {
            let count = BATCH_PATHS.with(|slot| slot.borrow().len());
            (
                "删除",
                format!("删除选中的 {count} 项？本地或云端文件删除后不可恢复。"),
                "删除",
                true,
                false,
                String::new(),
            )
        }
    };
    PROMPT.with(|slot| {
        *slot.borrow_mut() = Some(PromptOp {
            kind,
            path,
            command_id: None,
            generation: generation(),
            target: current_target(),
        })
    });
    app.set_ws_prompt_open(true);
    app.set_ws_prompt_title(title.into());
    app.set_ws_prompt_body(body.into());
    app.set_ws_prompt_input(input);
    app.set_ws_prompt_value(seed.into());
    app.set_ws_prompt_confirm(confirm.into());
    app.set_ws_prompt_danger(danger);
    app.set_ws_prompt_busy(false);
}

/// Start the shell copy drag for one local file. Blocks inside OLE's modal
/// loop until the user releases, which is why it runs here and not on the
/// pointer-move worker: `DoDragDrop` only installs its pointer tracking on the
/// calling thread's input queue, and a worker thread owns no window to receive
/// mouse messages through — the gesture then neither follows the pointer nor
/// reports the release. On this thread the loop pumps the window messages the
/// shell drag needs and leaves the UI responsive for its whole duration.
fn begin_os_drag(app: &MainWindow, local: &std::path::Path, name: &str) {
    DRAG_OUT.set(true);
    let outcome = crate::os_drag::drag_file(local);
    DRAG_OUT.set(false);
    // OLE's loop consumes the button release that ends the gesture, so the row
    // it started from would stay pressed (and its hover band lit) until the
    // next click. Hand the input path a release to settle it; the row's own
    // drag guard keeps it from being read as a click.
    release_pointer(app);
    if let Err(error) = outcome {
        app.set_status(format!("无法拖出 {name}：{error}").into());
    }
}

/// Settle the pointer state after a gesture the shell took over, at a position
/// no item contains so nothing is activated by it.
fn release_pointer(app: &MainWindow) {
    app.window()
        .dispatch_event(slint::platform::WindowEvent::PointerReleased {
            position: slint::LogicalPosition { x: -1.0, y: -1.0 },
            button: slint::platform::PointerEventButton::Left,
        });
}

/// Dismiss the shared prompt. Native context-menu releases are settled by
/// Winit's WM_EXITMENULOOP handler, before the menu action reaches this flow.
fn close_prompt(app: &MainWindow) {
    app.set_ws_prompt_open(false);
}

/// Drop-in uploads: read each staged file as text (binary and oversized
/// files are rejected with a clear reason), write it to the selected directory, and
/// auto-confirm parked commands — the drag-in gesture is the user's own
/// approval for this write.
fn upload_files(
    api: &Arc<NativeDesktop>,
    directory: &str,
    paths: &[PathBuf],
) -> (usize, Vec<String>) {
    let mut done = 0usize;
    let mut failed = Vec::new();
    for path in paths {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string_lossy().into_owned());
        match upload_one(api, directory, path) {
            Ok(()) => done += 1,
            Err(error) => failed.push(format!("{name}（{error}）")),
        }
    }
    (done, failed)
}

/// Drop-in for a local workspace folder: copy each dropped OS file into the
/// folder as-is (no text-only or size caps — the copy never leaves the disk).
fn copy_files(
    api: &Arc<NativeDesktop>,
    root: &str,
    directory: &str,
    paths: &[PathBuf],
) -> (usize, Vec<String>) {
    let mut done = 0usize;
    let mut failed = Vec::new();
    for path in paths {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string_lossy().into_owned());
        match api.workspace_local_upload_to(root, directory, path) {
            Ok(_) => done += 1,
            Err(error) => failed.push(format!("{name}（{error}）")),
        }
    }
    (done, failed)
}

fn upload_one(api: &Arc<NativeDesktop>, directory: &str, path: &PathBuf) -> Result<(), String> {
    let meta = std::fs::metadata(path).map_err(|error| format!("读取失败：{error}"))?;
    if meta.is_dir() {
        return Err("目录不支持直接上传".to_string());
    }
    if meta.len() > MAX_DROP_BYTES {
        return Err(format!("超出单文件上限 {} KiB", MAX_DROP_BYTES / 1024));
    }
    let content =
        std::fs::read_to_string(path).map_err(|_| "仅支持文本文件（UTF-8）".to_string())?;
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .ok_or("无效的文件名")?;
    let outcome = match api.interlink_cloud_write(&join_cloud(directory, &name), &content) {
        Ok(outcome) => outcome,
        Err(error) => return Err(error.to_string()),
    };
    let outcome = match outcome {
        CloudOpOutcome::NeedsApproval { command_id } => api
            .interlink_cloud_confirm(&command_id)
            .unwrap_or(CloudOpOutcome::Failed("确认云端命令失败".to_string())),
        decided => decided,
    };
    match outcome {
        CloudOpOutcome::Done(_) => Ok(()),
        CloudOpOutcome::NeedsApproval { .. } => Err("云端命令仍待确认".to_string()),
        CloudOpOutcome::Failed(reason) => Err(reason),
    }
}

/// Directory a new entry lands in: a directory row is its own target, a
/// file row resolves to its parent. Blank-area actions use the active entry.
fn target_dir(path: &str, kind: i32) -> String {
    if kind == 1 {
        path.to_string()
    } else {
        parent_cloud_dir(path)
    }
}

fn active_directory(app: &MainWindow) -> String {
    let path = app.get_ws_file_active_path();
    app.get_ws_file_rows()
        .iter()
        .find(|row| row.path == path && row.kind != 2)
        .map(|row| target_dir(&row.path, row.kind))
        .unwrap_or_default()
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && name.chars().count() <= 120
        && !name.chars().any(|c| {
            c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        })
        && !name.ends_with('.')
}

fn parent_cloud_dir(path: &str) -> String {
    match path.rfind('/') {
        Some(index) => path[..index].to_string(),
        None => String::new(),
    }
}

fn join_cloud(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_string()
    } else {
        format!("{dir}/{name}")
    }
}

fn done_message(kind: PromptKind, value: &str) -> String {
    match kind {
        PromptKind::Rename => format!("已重命名为 {value}"),
        PromptKind::Delete => "已删除".to_string(),
        PromptKind::NewDir => format!("已新建目录 {value}"),
        PromptKind::NewFile => format!("已新建文件 {value}"),
        PromptKind::Clear => "已清空工作目录".into(),
        PromptKind::BatchDelete => "已删除选中项".into(),
    }
}

/// Tunnel tick from the interlink poll: project the offline state and boot
/// the tree once the tunnel comes up (re-armed after a disconnect).
pub fn tunnel_tick(app: &MainWindow, api: &Arc<NativeDesktop>, connected: bool) {
    // A local folder is served straight from disk and never rides the tunnel,
    // so the offline hint and the boot guard belong to the cloud target only.
    if !is_cloud_target() {
        app.set_ws_file_offline(false);
        return;
    }
    app.set_ws_file_offline(!connected);
    if !connected {
        BOOTED.with(|slot| slot.set(false));
        return;
    }
    let booted = BOOTED.with(|slot| {
        if slot.get() {
            true
        } else {
            slot.set(true);
            false
        }
    });
    if !booted {
        refresh(app, api.clone());
    }
}

/// Open one cloud file: stream it into the app-owned temp cache (refreshing
/// that copy, never a local workspace file) and hand it to the OS. Feedback
/// rides the status bar, matching the other shell actions.
fn open_file(app: &MainWindow, api: Arc<NativeDesktop>, path: String, name: String) {
    let target = current_target();
    let Some(request) = begin_busy(app) else {
        return;
    };
    app.set_status(format!("正在打开 {name}…").into());
    let weak = app.as_weak();
    std::thread::spawn(move || {
        let result = match target {
            Target::Local(root) => api.open_workspace_resource(&root, &path),
            Target::Cloud => api.interlink_cloud_open(&path).map(|_| ()),
        };
        let _ = weak.upgrade_in_event_loop(move |app| {
            end_busy(&app, api, request);
            if !is_current(request) {
                return;
            }
            match result {
                Ok(()) => app.set_status(format!("已打开 {name}").into()),
                Err(error) => app.set_status(format!("打开失败：{error}").into()),
            };
        });
    });
}

/// Best-effort reveal of one saved file in its folder (Windows selects the
/// item; Linux/macOS open the parent folder). Never opens the file itself.
fn reveal_saved_path(api: &NativeDesktop, saved_path: &str) -> std::result::Result<(), String> {
    let path = std::path::Path::new(saved_path);
    let parent = path
        .parent()
        .ok_or_else(|| "无法定位保存位置".to_string())?;
    let name = path
        .file_name()
        .and_then(|value| value.to_str())
        .ok_or_else(|| "无法定位保存位置".to_string())?;
    api.reveal_workspace_resource(&parent.to_string_lossy(), name)
        .map_err(|error| error.to_string())
}

/// Download one cloud file: pick a visible destination folder, stream the
/// file there without overwriting an existing name, show the saved path and
/// reveal it in the system file manager (never auto-open the file).
fn download_file(app: &MainWindow, api: Arc<NativeDesktop>, path: String, name: String) {
    if DOWNLOAD_PICKING.swap(true, Ordering::AcqRel) {
        return;
    }
    let weak = app.as_weak();
    crate::file_dialog::pick_directory_async(&app.window(), "选择保存位置", move |picked| {
        DOWNLOAD_PICKING.store(false, Ordering::Release);
        let Some(app) = weak.upgrade() else { return };
        let Some(destination) = picked else { return };
        run_cloud_download(&app, api, path, name, destination);
    });
}

fn run_cloud_download(
    app: &MainWindow,
    api: Arc<NativeDesktop>,
    path: String,
    name: String,
    destination: String,
) {
    let Some(request) = begin_busy(app) else {
        app.set_status("操作正在处理中，请稍后重试".into());
        return;
    };
    app.set_status(format!("正在下载 {name}…").into());
    let weak = app.as_weak();
    std::thread::spawn(move || {
        let result = api.interlink_cloud_download(&path, &destination);
        let reveal = match &result {
            Ok(pulled) => reveal_saved_path(&api, &pulled.local_path),
            Err(_) => Ok(()),
        };
        let _ = weak.upgrade_in_event_loop(move |app| {
            end_busy(&app, api, request);
            if !is_current(request) {
                return;
            }
            match result {
                Ok(pulled) => {
                    let mut message = format!("已下载 {name} 到 {}", pulled.local_path);
                    if let Err(error) = reveal {
                        message.push_str(&format!("（无法打开所在文件夹：{error}）"));
                    }
                    app.set_status(message.into());
                }
                Err(error) => app.set_status(format!("下载失败：{error}").into()),
            }
        });
    });
}

/// 打包下载：先把云端目录（空白区为当前根）zip 流式保存到用户选择的文件夹，
/// 不覆盖已有文件、不自动打开压缩包，完成后定位到所在文件夹。
fn archive_dir(app: &MainWindow, api: Arc<NativeDesktop>, path: String, name: String) {
    if DOWNLOAD_PICKING.swap(true, Ordering::AcqRel) {
        return;
    }
    let weak = app.as_weak();
    crate::file_dialog::pick_directory_async(
        &app.window(),
        "选择打包保存位置",
        move |picked| {
            DOWNLOAD_PICKING.store(false, Ordering::Release);
            let Some(app) = weak.upgrade() else { return };
            let Some(destination) = picked else { return };
            run_cloud_archive(&app, api, path, name, destination);
        },
    );
}

fn run_cloud_archive(
    app: &MainWindow,
    api: Arc<NativeDesktop>,
    path: String,
    name: String,
    destination: String,
) {
    let Some(request) = begin_busy(app) else {
        app.set_status("操作正在处理中，请稍后重试".into());
        return;
    };
    app.set_status(format!("正在打包 {name}…").into());
    let weak = app.as_weak();
    std::thread::spawn(move || {
        let result = api.interlink_cloud_archive_to(&path, &name, &destination);
        let reveal = match &result {
            Ok(pulled) => reveal_saved_path(&api, &pulled.local_path),
            Err(_) => Ok(()),
        };
        let _ = weak.upgrade_in_event_loop(move |app| {
            end_busy(&app, api, request);
            if !is_current(request) {
                return;
            }
            match result {
                Ok(pulled) => {
                    let mut message = format!(
                        "已打包下载 {}（{}）到 {}",
                        name,
                        format_size(pulled.bytes),
                        pulled.local_path
                    );
                    if let Err(error) = reveal {
                        message.push_str(&format!("（无法打开所在文件夹：{error}）"));
                    }
                    app.set_status(message.into());
                }
                Err(error) => app.set_status(format!("打包失败：{error}").into()),
            }
        });
    });
}

/// 清空工作目录根，随后整面板刷新（对齐云端版空白区菜单）。
fn clear_root(app: &MainWindow, api: Arc<NativeDesktop>) {
    let Some(request) = begin_busy(app) else {
        return;
    };
    app.set_status("正在清空工作目录…".into());
    let weak = app.as_weak();
    std::thread::spawn(move || {
        let result = api.interlink_cloud_clear();
        let _ = weak.upgrade_in_event_loop(move |app| {
            end_busy(&app, api.clone(), request);
            if !is_current(request) {
                return;
            }
            match result {
                Ok(()) => {
                    with_panel(|panel| panel.dirs.clear());
                    app.set_status("已清空工作目录".into());
                    settle(&app, api);
                }
                Err(error) => app.set_status(format!("清空失败：{error}").into()),
            }
        });
    });
}

/// Expand or collapse one directory. Collapsing keeps the page cache, so
/// re-opening is instant and costs no round trip.
fn toggle_dir(app: &MainWindow, api: Arc<NativeDesktop>, path: String) {
    let known = with_panel(|panel| {
        let Some(dir) = panel.dirs.get_mut(&path) else {
            return None;
        };
        dir.expanded = !dir.expanded;
        Some((dir.expanded, dir.loaded, dir.loading))
    })
    .flatten();
    let Some((expanded, loaded, loading)) = known else {
        // Never seen: the first open is always a fetch.
        load_dir(&app_weak(app), api, path, 0);
        return;
    };
    if loading {
        rebuild(app);
        return;
    }
    if !expanded {
        rebuild(app);
        return;
    }
    if loaded {
        rebuild(app);
        return;
    }
    load_dir(&app_weak(app), api, path, 0);
}

/// Page one directory further from its load-more tail.
fn load_more(app: &MainWindow, api: Arc<NativeDesktop>, path: String) {
    if with_panel(|panel| {
        panel
            .dirs
            .get(&path)
            .is_some_and(|dir| dir.loading || dir.entries.len() >= MAX_DIRECTORY_ENTRIES)
    })
    .unwrap_or(true)
    {
        return;
    }
    let loaded = with_panel(|panel| {
        panel
            .dirs
            .get(&path)
            .map(|dir| dir.entries.len() as u64)
            .unwrap_or(0)
    })
    .unwrap_or(0);
    load_dir(&app_weak(app), api, path, loaded);
}

fn app_weak(app: &MainWindow) -> slint::Weak<MainWindow> {
    app.as_weak()
}

/// Fetch one directory page on a background thread. The directory row shows a
/// loading tag while in flight; the root failure surfaces as the panel's
/// error block, child failures ride the status bar.
fn load_dir(weak: &slint::Weak<MainWindow>, api: Arc<NativeDesktop>, path: String, offset: u64) {
    let Some(app) = weak.upgrade() else {
        return;
    };
    if with_panel(|panel| panel.dirs.get(&path).is_some_and(|dir| dir.loading)).unwrap_or(false) {
        return;
    }
    if !make_cache_room(&path) {
        if path.is_empty() {
            app.set_ws_file_loading(false);
        }
        app.set_status("已达到目录浏览缓存上限，请收起部分目录后刷新".into());
        return;
    }
    let Some(request) = begin_busy(&app) else {
        with_panel(|panel| {
            if panel.dirs.len() < MAX_CACHED_DIRS {
                panel.dirs.entry(path).or_default().expanded = true;
            }
        });
        with_panel(|panel| defer_refresh(panel, RefreshScope::All));
        return;
    };
    with_panel(|panel| {
        let dir = panel.dirs.entry(path.clone()).or_default();
        dir.loading = true;
        dir.expanded = true;
    });
    if path.is_empty() {
        app.set_ws_file_loading(true);
    }
    rebuild(&app);
    let weak = weak.clone();
    let target = current_target();
    std::thread::spawn(move || {
        let result = list_dir(&api, &target, &path, offset);
        let _ = weak.upgrade_in_event_loop(move |app| {
            if is_current(request) {
                apply_request_listing(&app, request, path, offset, result);
            }
            end_busy(&app, api, request);
        });
    });
}

/// Refresh everything the tree currently shows: the root page and the expanded
/// directories (bounded), all sequentially on one background thread so the
/// panel flips states once.
fn refresh(app: &MainWindow, api: Arc<NativeDesktop>) {
    refresh_scope(app, api, RefreshScope::All);
}

/// Refresh one scope. A user write only re-lists the directories it could have
/// changed, so renaming one file never walks every open branch; the busy window
/// — during which the tree reads as frozen — shrinks to a single listing.
fn refresh_scope(app: &MainWindow, api: Arc<NativeDesktop>, scope: RefreshScope) {
    if app.get_ws_file_busy() {
        with_panel(|panel| defer_refresh(panel, scope));
        return;
    }
    let expanded: Vec<(String, usize)> = with_panel(|panel| match &scope {
        RefreshScope::All => {
            let mut expanded: Vec<_> = panel
                .dirs
                .iter()
                .filter(|(path, dir)| dir.expanded || path.is_empty())
                .map(|(path, dir)| (path.clone(), dir.entries.len()))
                .collect();
            if !expanded.iter().any(|(path, _)| path.is_empty()) {
                expanded.push((String::new(), 0));
            }
            expanded.sort_by(|a, b| {
                a.0.matches('/')
                    .count()
                    .cmp(&b.0.matches('/').count())
                    .then_with(|| a.0.cmp(&b.0))
            });
            expanded.truncate(REFRESH_DIR_CAP);
            expanded
        }
        RefreshScope::Dirs(dirs) => {
            // Parents first, so a child page lands after the listing that
            // decided it still exists. Unknown branches are skipped: they were
            // never opened or were just invalidated by a rename/delete.
            let mut wanted: Vec<(String, usize)> = Vec::new();
            for path in dirs {
                if wanted.iter().any(|(known, _)| known == path) {
                    continue;
                }
                let loaded = match panel.dirs.get(path) {
                    Some(dir) => dir.entries.len(),
                    None if path.is_empty() => 0,
                    None => continue,
                };
                wanted.push((path.clone(), loaded));
            }
            wanted.sort_by(|a, b| {
                a.0.matches('/')
                    .count()
                    .cmp(&b.0.matches('/').count())
                    .then_with(|| a.0.cmp(&b.0))
            });
            wanted.truncate(REFRESH_DIR_CAP);
            wanted
        }
    })
    .unwrap_or_default();
    if expanded.is_empty() {
        // A scoped refresh whose directories all vanished (renamed away,
        // collapsed) has nothing to list and must not hold the panel busy.
        return;
    }
    let Some(request) = begin_busy(app) else {
        with_panel(|panel| defer_refresh(panel, scope));
        return;
    };
    // Reserve the refreshed directories so a simultaneous load-more cannot
    // append a page that the older refresh snapshot would then overwrite.
    with_panel(|panel| {
        for (path, _) in &expanded {
            panel.dirs.entry(path.clone()).or_default().loading = true;
        }
    });
    app.set_ws_file_loading(app.get_ws_file_rows().row_count() == 0);
    rebuild(app);
    let weak = app.as_weak();
    let target = current_target();
    std::thread::spawn(move || {
        let mut listings = Vec::new();
        for (path, loaded) in expanded {
            // Keep already paged rows through refresh instead of jumping back
            // to the first 200 items while the user is browsing further down.
            let mut listing = list_dir(&api, &target, &path, 0);
            if let Ok(first) = &mut listing {
                while first.status == "succeeded"
                    && first.entries.len() < loaded.min(MAX_DIRECTORY_ENTRIES)
                    && (first.entries.len() as u64) < first.total
                {
                    let offset = first.entries.len() as u64;
                    match list_dir(&api, &target, &path, offset) {
                        Ok(next) if next.status == "succeeded" && !next.entries.is_empty() => {
                            first.entries.extend(next.entries);
                            first.total = next.total;
                        }
                        _ => break,
                    }
                }
            }
            listings.push((path, listing));
        }
        let _ = weak.upgrade_in_event_loop(move |app| {
            if !is_current(request) {
                end_busy(&app, api, request);
                return;
            }
            for (path, listing) in listings {
                if path.is_empty()
                    || with_panel(|panel| panel.dirs.contains_key(&path)).unwrap_or(false)
                {
                    apply_listing_state(&app, path, 0, listing);
                }
            }
            rebuild(&app);
            end_busy(&app, api, request);
        });
    });
}

fn apply_request_listing(
    app: &MainWindow,
    request: u64,
    path: String,
    offset: u64,
    result: Result<NativeInterlinkListing>,
) -> bool {
    if !is_current(request) {
        return false;
    }
    apply_listing(app, path, offset, result);
    true
}

/// Apply one directory page: replace or append, then reproject the tree.
fn apply_listing(
    app: &MainWindow,
    path: String,
    offset: u64,
    result: Result<NativeInterlinkListing>,
) {
    apply_listing_state(app, path, offset, result);
    rebuild(app);
}

fn apply_listing_state(
    app: &MainWindow,
    path: String,
    offset: u64,
    result: Result<NativeInterlinkListing>,
) {
    if path.is_empty() {
        app.set_ws_file_loading(false);
    }
    let result = match result {
        Ok(listing) => listing,
        Err(error) => {
            if path.is_empty() {
                app.set_ws_file_error(format!("{}：{error}", read_error()).into());
            } else {
                app.set_status(format!("目录加载失败：{error}").into());
            }
            with_panel(|panel| {
                if let Some(dir) = panel.dirs.get_mut(&path) {
                    dir.loading = false;
                    if dir.entries.is_empty() {
                        dir.expanded = false;
                    }
                }
            });
            return;
        }
    };
    match listing_status(&result) {
        "succeeded" => {
            with_panel(|panel| {
                // 页面在途时目录被改名/删除：缓存已作废，这页属于旧路径，
                // 落到缓存里只会把旧名字（和旧子树）又画回来。
                if !path.is_empty() && !panel.dirs.contains_key(&path) {
                    return;
                }
                let budget = MAX_CACHED_ENTRIES.saturating_sub(
                    panel
                        .dirs
                        .iter()
                        .filter(|(key, _)| *key != &path)
                        .map(|(_, dir)| dir.entries.len())
                        .sum::<usize>(),
                );
                let dir = panel.dirs.entry(path.clone()).or_default();
                dir.loading = false;
                if offset > 0 && offset != dir.entries.len() as u64 {
                    return;
                }
                if path.is_empty() {
                    dir.expanded = true;
                }
                dir.loaded = true;
                if offset == 0 {
                    dir.entries = result.entries.clone();
                } else {
                    dir.entries.extend(result.entries.clone());
                }
                dir.total = result.total;
                dir.entries.truncate(MAX_DIRECTORY_ENTRIES.min(budget));
                let surviving: std::collections::HashSet<_> = dir
                    .entries
                    .iter()
                    .filter(|entry| matches!(entry.kind.as_str(), "dir" | "directory"))
                    .map(|entry| entry.path.clone())
                    .collect();
                // Remove cached descendants of folders deleted outside the UI.
                panel.dirs.retain(|key, _| {
                    key == &path
                        || !is_descendant(key, &path)
                        || surviving
                            .iter()
                            .any(|child| key == child || is_descendant(key, child))
                });
            });
            if path.is_empty() {
                app.set_ws_file_error(String::new().into());
            }
        }
        "pending" => {
            with_panel(|panel| {
                if let Some(dir) = panel.dirs.get_mut(&path) {
                    dir.loading = false;
                    dir.expanded = false;
                }
            });
            if path.is_empty() {
                app.set_ws_file_error("等待云端审批".into());
            } else {
                app.set_status("云端要求先批准该次读取".into());
            }
        }
        _ => {
            let message = result
                .error
                .clone()
                .unwrap_or_else(|| "云端未返回原因".to_string());
            with_panel(|panel| {
                if let Some(dir) = panel.dirs.get_mut(&path) {
                    dir.loading = false;
                    if dir.entries.is_empty() {
                        dir.expanded = false;
                    }
                }
            });
            if path.is_empty() {
                app.set_ws_file_error(format!("{}：{message}", read_error()).into());
            } else {
                app.set_status(format!("目录加载失败：{message}").into());
            }
        }
    }
}

/// Rebuild the flat visible rows from the page cache: expanded directories
/// inline their children (recursively), each paged directory ends with the
/// load-more tail when entries remain.
/// Stamp the first row after each row's own subtree onto the rows themselves,
/// so the panel's sticky chain reads the geometry straight from the row it is
/// already rendering — per scroll frame it evaluates one binding, not a
/// controller walk. The load-more tail (kind 2) belongs to the folder above it
/// and counts one level deeper, exactly as the sticky slot test treats it.
fn stamp_subtree_ends(rows: &mut [WorkspaceFileRow]) {
    let count = rows.len() as i32;
    let mut ends = vec![count; rows.len()];
    let mut open: Vec<(i32, usize)> = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        let depth = row.depth + i32::from(row.kind == 2);
        while open
            .last()
            .is_some_and(|(open_depth, _)| *open_depth >= depth)
        {
            let (_, started) = open.pop().expect("checked above");
            ends[started] = index as i32;
        }
        if row.kind == 1 {
            open.push((row.depth, index));
        }
    }
    for (row, end) in rows.iter_mut().zip(ends) {
        row.subtree_end = end;
    }
}

fn rebuild(app: &MainWindow) {
    if search_active(app) {
        return;
    }
    let selected: std::collections::HashSet<String> =
        SELECTED.with(|slot| slot.borrow().iter().cloned().collect());
    with_panel(|panel| {
        let mut rows: Vec<WorkspaceFileRow> = Vec::new();
        walk(panel, &mut rows, "", 0, &selected);
        stamp_subtree_ends(&mut rows);
        let count = panel.model.row_count();
        let new_count = rows.len();
        for (index, row) in rows.into_iter().enumerate() {
            if index < count {
                if panel.model.row_data(index).as_ref() != Some(&row) {
                    panel.model.set_row_data(index, row);
                }
            } else {
                panel.model.push(row);
            }
        }
        while panel.model.row_count() > new_count {
            panel.model.remove(panel.model.row_count() - 1);
        }
    });
    let mut active = app.get_ws_file_active_path().to_string();
    let rows = app.get_ws_file_rows();
    let index = loop {
        if let Some(index) = rows
            .iter()
            .position(|row| row.path == active && row.kind != 2)
        {
            break Some(index);
        }
        if active.is_empty() {
            break None;
        }
        active = parent_cloud_dir(&active);
    };
    if index.is_some() {
        app.set_ws_file_active_path(active.into());
    }
    app.set_ws_file_active_index(index.map_or(-1, |index| index as i32));
    if index.is_none() {
        app.set_ws_file_active_path("".into());
    }
}

fn is_descendant(path: &str, parent: &str) -> bool {
    if parent.is_empty() {
        !path.is_empty()
    } else {
        path.strip_prefix(parent)
            .is_some_and(|rest| rest.starts_with('/'))
    }
}

/// Only collapsed branches are evicted; a visible expansion never disappears
/// just because another folder was opened. All cache growth has a hard bound.
fn make_cache_room(path: &str) -> bool {
    with_panel(|panel| {
        while (!panel.dirs.contains_key(path) && panel.dirs.len() >= MAX_CACHED_DIRS)
            || panel
                .dirs
                .values()
                .map(|dir| dir.entries.len())
                .sum::<usize>()
                >= MAX_CACHED_ENTRIES
        {
            let victim = panel
                .dirs
                .iter()
                .filter(|(key, dir)| {
                    !key.is_empty() && key.as_str() != path && !dir.expanded && !dir.loading
                })
                .map(|(key, _)| key.clone())
                .min();
            let Some(victim) = victim else {
                return false;
            };
            panel
                .dirs
                .retain(|key, _| key != &victim && !is_descendant(key, &victim));
        }
        true
    })
    .unwrap_or(false)
}

fn walk(
    panel: &Panel,
    rows: &mut Vec<WorkspaceFileRow>,
    key: &str,
    depth: usize,
    selected: &std::collections::HashSet<String>,
) {
    let Some(dir) = panel.dirs.get(key) else {
        return;
    };
    for entry in &dir.entries {
        if entry.kind == "dir" || entry.kind == "directory" {
            let child = panel.dirs.get(&entry.path);
            rows.push(WorkspaceFileRow {
                path: entry.path.as_str().into(),
                name: entry.name.as_str().into(),
                kind: 1,
                size_text: slint::SharedString::default(),
                icon: slint::Image::default(),
                depth: depth as i32,
                expanded: child.is_some_and(|child| child.expanded),
                loading: child.is_some_and(|child| child.loading),
                remaining: 0,
                selected: selected.contains(&entry.path),
                subtree_end: 0,
            });
            if child.is_some_and(|child| child.expanded) {
                walk(panel, rows, &entry.path, depth + 1, selected);
            }
        } else {
            rows.push(WorkspaceFileRow {
                path: entry.path.as_str().into(),
                name: entry.name.as_str().into(),
                kind: 0,
                size_text: format_size(entry.size).as_str().into(),
                icon: crate::file_icons::workspace_file_icon(&entry.name, &entry.kind),
                depth: depth as i32,
                expanded: false,
                loading: false,
                remaining: 0,
                selected: selected.contains(&entry.path),
                subtree_end: 0,
            });
        }
    }
    let loaded = dir.entries.len() as u64;
    if dir.total > loaded {
        let capped = loaded >= MAX_DIRECTORY_ENTRIES as u64
            || panel
                .dirs
                .values()
                .map(|dir| dir.entries.len())
                .sum::<usize>()
                >= MAX_CACHED_ENTRIES;
        rows.push(WorkspaceFileRow {
            path: key.to_string().as_str().into(),
            name: if capped {
                "已达浏览上限，请收起目录后刷新".to_string()
            } else {
                format!("加载更多（剩余 {} 项）", dir.total - loaded)
            }
            .as_str()
            .into(),
            kind: 2,
            size_text: slint::SharedString::default(),
            icon: slint::Image::default(),
            depth: depth as i32,
            expanded: false,
            loading: dir.loading || capped,
            remaining: if capped {
                -1
            } else {
                (dir.total - loaded).min(i32::MAX as u64) as i32
            },
            selected: false,
            subtree_end: 0,
        });
    }
}

fn listing_status(listing: &NativeInterlinkListing) -> &str {
    match listing.status.as_str() {
        "succeeded" | "pending" => listing.status.as_str(),
        _ => "failed",
    }
}

/// The bounded human size the tree rows share.
fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * KB;
    const GB: f64 = MB * KB;
    let value = bytes as f64;
    if value >= GB {
        format!("{:.1} GB", value / GB)
    } else if value >= MB {
        format!("{:.1} MB", value / MB)
    } else if value >= KB {
        format!("{:.0} KB", value / KB)
    } else if bytes > 0 {
        format!("{bytes} B")
    } else {
        String::new()
    }
}

fn begin_busy(app: &MainWindow) -> Option<u64> {
    if BUSY.with(Cell::get) >= MAX_REQUESTS {
        return None;
    }
    BUSY.with(|slot| slot.set(slot.get() + 1));
    with_panel(|panel| panel.in_flight += 1);
    app.set_ws_file_busy(true);
    Some(generation())
}

fn end_busy(app: &MainWindow, api: Arc<NativeDesktop>, request: u64) {
    BUSY.with(|slot| slot.set(slot.get().saturating_sub(1)));
    let (busy, pending) = with_panel(|panel| {
        if is_current(request) {
            panel.in_flight = panel.in_flight.saturating_sub(1);
        }
        let busy = panel.in_flight > 0;
        // Parked refreshes resume only once nothing is in flight and the
        // request budget has room again; until then they stay merged.
        let pending = if !busy && BUSY.with(Cell::get) < MAX_REQUESTS {
            panel.pending.take()
        } else {
            None
        };
        (busy, pending)
    })
    .unwrap_or_default();
    app.set_ws_file_busy(busy);
    if let Some(scope) = pending {
        refresh_scope(app, api, scope);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, path: &str, kind: &str, size: u64) -> NativeInterlinkEntry {
        NativeInterlinkEntry {
            name: name.to_string(),
            path: path.to_string(),
            kind: kind.to_string(),
            size,
            updated_time: String::new(),
        }
    }

    /// The projection walks expanded directories inline, keeps collapsed ones
    /// as single rows and appends the load-more tail when entries remain.
    #[test]
    fn rows_walk_expanded_dirs_and_page_tails() {
        PANEL.with(|slot| {
            *slot.borrow_mut() = Some(Panel {
                model: Rc::new(VecModel::default()),
                dirs: HashMap::new(),
                in_flight: 0,
                pending: None,
            });
        });
        with_panel(|panel| {
            let root = panel.dirs.entry(String::new()).or_default();
            root.entries = vec![
                entry("notes", "notes", "dir", 0),
                entry("a.md", "a.md", "file", 2048),
            ];
            root.total = 3;
            let notes = panel.dirs.entry("notes".to_string()).or_default();
            notes.entries = vec![entry("b.md", "notes/b.md", "file", 4)];
            notes.total = 1;
            notes.expanded = true;
        });
        let mut rows = Vec::new();
        let selected = std::collections::HashSet::new();
        with_panel(|panel| walk(panel, &mut rows, "", 0, &selected));
        assert_eq!(rows.len(), 4);
        assert_eq!(
            (rows[0].kind, rows[0].name.as_str(), rows[0].expanded),
            (1, "notes", true)
        );
        assert_eq!((rows[1].kind, rows[1].depth), (0, 1));
        assert_eq!(rows[1].path.as_str(), "notes/b.md");
        assert_eq!((rows[2].kind, rows[2].size_text.as_str()), (0, "2 KB"));
        // Root kept its page tail: total 3 with 2 loaded.
        assert_eq!(rows[3].kind, 2);
        assert_eq!(rows[3].remaining, 1);
        assert!(rows[3].name.as_str().contains("剩余 1 项"));
        PANEL.with(|slot| *slot.borrow_mut() = None);
    }

    #[test]
    fn sizes_format_like_the_tree_rows() {
        assert_eq!(format_size(0), "");
        assert_eq!(format_size(850), "850 B");
        assert_eq!(format_size(2048), "2 KB");
        assert_eq!(format_size(3 * 1024 * 1024), "3.0 MB");
        assert_eq!(format_size(5 * 1024 * 1024 * 1024), "5.0 GB");
    }

    /// Search results project flat: dirs keep no size, files carry theirs,
    /// and the pick-order working set rides the rows as flags.
    #[test]
    fn search_rows_project_flat_with_selection_flags() {
        let rows = search_rows(vec![
            entry("notes", "notes", "dir", 0),
            entry("a.md", "notes/a.md", "file", 2048),
        ]);
        assert_eq!(rows.len(), 2);
        assert_eq!(
            (rows[0].kind, rows[0].depth, rows[0].expanded),
            (1, 0, false)
        );
        assert_eq!(rows[0].size_text.as_str(), "");
        assert_eq!((rows[1].kind, rows[1].size_text.as_str()), (0, "2 KB"));
        assert!(rows.iter().all(|row| !row.selected));
        SELECTED.with(|slot| *slot.borrow_mut() = vec!["notes/a.md".to_string()]);
        let rows = search_rows(vec![entry("a.md", "notes/a.md", "file", 2048)]);
        assert!(rows[0].selected);
        SELECTED.with(|slot| slot.borrow_mut().clear());
    }

    /// New entries land inside a directory row, beside a file row, and in
    /// the root for blank-area actions; cloud paths join without doubles.
    #[test]
    fn prompt_targets_resolve_like_the_web_menu() {
        assert_eq!(target_dir("notes", 1), "notes");
        assert_eq!(target_dir("notes/todo.md", 0), "notes");
        assert_eq!(target_dir("todo.md", 0), "");
        assert_eq!(join_cloud("", "a.md"), "a.md");
        assert_eq!(join_cloud("notes", "a.md"), "notes/a.md");
    }

    #[test]
    fn prompt_messages_name_the_finished_write() {
        assert_eq!(done_message(PromptKind::Rename, "b.md"), "已重命名为 b.md");
        assert_eq!(done_message(PromptKind::Delete, "x"), "已删除");
        assert_eq!(
            done_message(PromptKind::NewDir, "notes"),
            "已新建目录 notes"
        );
        assert_eq!(done_message(PromptKind::NewFile, "a.md"), "已新建文件 a.md");
    }

    #[test]
    fn stale_workspace_read_is_rejected_even_after_returning_to_the_same_target() {
        GENERATION.with(|slot| slot.set(40));
        let old = generation();
        GENERATION.with(|slot| slot.set(42));
        assert!(!is_current(old));
        assert!(is_current(generation()));
        GENERATION.with(|slot| slot.set(0));
    }

    #[test]
    fn directory_cache_evicts_collapsed_branches_and_keeps_visible_folders() {
        PANEL.with(|slot| *slot.borrow_mut() = None);
        with_panel(|panel| {
            panel.dirs.insert(String::new(), DirState::default());
            for index in 0..MAX_CACHED_DIRS - 1 {
                panel.dirs.insert(
                    format!("folder{index}"),
                    DirState {
                        expanded: index != 0,
                        ..Default::default()
                    },
                );
            }
        });
        assert!(make_cache_room("new"));
        with_panel(|panel| {
            assert!(!panel.dirs.contains_key("folder0"));
            assert!(panel.dirs.contains_key("folder1"));
            panel.dirs.insert(
                "new".into(),
                DirState {
                    expanded: true,
                    ..Default::default()
                },
            );
        });
        assert!(!make_cache_room("another"));
        PANEL.with(|slot| *slot.borrow_mut() = None);
    }

    #[test]
    fn entry_names_and_cache_path_boundaries_are_explicit() {
        for name in ["sample.txt", "folder2", "示例"] {
            assert!(valid_name(name));
        }
        for name in ["", ".", "..", "a/b", "a\\b", "a:b", "a?b", "sample."] {
            assert!(!valid_name(name));
        }
        assert!(is_descendant("notes/sub/sample.txt", "notes"));
        assert!(!is_descendant("notes-other/sample.txt", "notes"));
        assert!(!is_descendant("notes", "notes"));
    }

    #[test]
    fn listing_projection_preserves_collapse_selection_and_rejects_old_results() {
        let _ui = crate::test_support::lock();
        crate::register_bundled_font().expect("register fixture font");
        let app = MainWindow::new().unwrap();
        PANEL.with(|slot| *slot.borrow_mut() = None);
        let model = with_panel(|panel| panel.model.clone()).unwrap();
        app.set_ws_file_rows(ModelRc::from(model));
        let listing =
            |path: &str, entries: Vec<NativeInterlinkEntry>, total| NativeInterlinkListing {
                status: "succeeded".into(),
                path: path.into(),
                entries,
                total,
                error: None,
                command_id: None,
            };
        GENERATION.with(|slot| slot.set(12));
        apply_listing(
            &app,
            "".into(),
            0,
            Ok(listing("", vec![entry("notes", "notes", "dir", 0)], 1)),
        );
        with_panel(|panel| {
            panel.dirs.insert(
                "notes".into(),
                DirState {
                    loading: true,
                    expanded: false,
                    ..Default::default()
                },
            );
        });
        apply_listing(
            &app,
            "notes".into(),
            0,
            Ok(listing(
                "notes",
                vec![entry("sample.txt", "notes/sample.txt", "file", 1)],
                1,
            )),
        );
        assert_eq!(
            app.get_ws_file_rows().row_count(),
            1,
            "late response must not reopen a collapsed folder"
        );
        with_panel(|panel| panel.dirs.get_mut("notes").unwrap().expanded = true);
        app.set_ws_file_active_path("notes/sample.txt".into());
        rebuild(&app);
        assert_eq!(app.get_ws_file_active_index(), 1);
        let stale = listing("", vec![entry("stale.txt", "stale.txt", "file", 1)], 1);
        assert!(!apply_request_listing(&app, 10, "".into(), 0, Ok(stale)));
        assert_eq!(app.get_ws_file_rows().row_count(), 2);
        with_panel(|panel| panel.dirs.get_mut("notes").unwrap().expanded = false);
        rebuild(&app);
        assert_eq!(app.get_ws_file_active_path(), "notes");
        assert_eq!(app.get_ws_file_active_index(), 0);
        apply_listing(&app, "".into(), 0, Ok(listing("", Vec::new(), 0)));
        assert_eq!(app.get_ws_file_rows().row_count(), 0);
        assert_eq!(with_panel(|panel| panel.dirs.len()), Some(1));
        assert_eq!(app.get_ws_file_active_index(), -1);
        PANEL.with(|slot| *slot.borrow_mut() = None);
        GENERATION.with(|slot| slot.set(0));
    }

    fn sticky_row(kind: i32, depth: i32) -> WorkspaceFileRow {
        WorkspaceFileRow {
            path: "".into(),
            name: "".into(),
            kind,
            size_text: "".into(),
            icon: slint::Image::default(),
            depth,
            expanded: true,
            loading: false,
            remaining: -1,
            selected: false,
            subtree_end: 0,
        }
    }

    fn list_row(path: &str, kind: i32) -> WorkspaceFileRow {
        WorkspaceFileRow {
            path: path.into(),
            name: "".into(),
            kind,
            size_text: "".into(),
            icon: slint::Image::default(),
            depth: 0,
            expanded: false,
            loading: false,
            remaining: -1,
            selected: false,
            subtree_end: 0,
        }
    }

    /// Move target filtering: self, own subtree and already-there are all
    /// refused; files back to the root and nested dirs out to the root pass.
    #[test]
    fn move_targets_reject_self_nested_and_already_there() {
        assert!(movable_to("a.md", "notes"));
        assert!(movable_to("notes/a.md", ""));
        assert!(movable_to("x/notes", ""));
        assert!(!movable_to("notes", "notes"));
        assert!(!movable_to("notes", "notes/sub"));
        assert!(!movable_to("notes/a.md", "notes"));
        assert!(!movable_to("a.md", ""));
    }

    /// Modifier picking: Ctrl toggles rows in and out, Shift extends a range
    /// from the anchor, Ctrl+Shift unions the range into the working set.
    #[test]
    fn modifier_pick_ranges_and_toggles_follow_the_anchor() {
        let _ui = crate::test_support::lock();
        crate::register_bundled_font().expect("register fixture font");
        let app = MainWindow::new().unwrap();
        PANEL.with(|slot| *slot.borrow_mut() = None);
        let model = with_panel(|panel| panel.model.clone()).unwrap();
        app.set_ws_file_rows(ModelRc::from(model));
        with_panel(|panel| {
            panel.model.set_vec(vec![
                list_row("a.md", 0),
                list_row("notes", 1),
                list_row("notes/b.md", 0),
                list_row("d.md", 0),
            ]);
        });
        pick_row(&app, 0, true, false);
        pick_row(&app, 3, true, false);
        assert_eq!(app.get_ws_file_selected_count(), 2);
        // 锚点在 d.md：Shift 点首行 → 覆盖整段。
        pick_row(&app, 0, false, true);
        assert_eq!(app.get_ws_file_selected_count(), 4);
        assert!(app.get_ws_file_rows().row_data(2).unwrap().selected);
        // Ctrl 再点 notes：从集合里移除。
        pick_row(&app, 1, true, false);
        assert_eq!(app.get_ws_file_selected_count(), 3);
        // Ctrl+Shift 从锚点 notes 到 d.md：区间并入集合，notes 回来。
        pick_row(&app, 3, true, true);
        assert_eq!(app.get_ws_file_selected_count(), 4);
        assert!(SELECTED.with(|slot| slot.borrow().contains(&"notes".to_string())));
        SELECTED.with(|slot| slot.borrow_mut().clear());
        ANCHOR.with(|slot| *slot.borrow_mut() = String::new());
        PANEL.with(|slot| *slot.borrow_mut() = None);
    }

    /// The sticky chain's static geometry: every row carries the index just
    /// past its own subtree. Folders span their descendants and their paged
    /// tail (the tail counts one level deeper, so it never closes its own
    /// folder); files and tails carry the sentinel past-the-end index.
    #[test]
    fn subtree_ends_span_folders_tails_and_files() {
        let mut rows = vec![
            sticky_row(1, 0), // A
            sticky_row(0, 1), // a1
            sticky_row(1, 1), // B
            sticky_row(0, 2), // b1
            sticky_row(2, 1), // B 的加载更多尾巴
            sticky_row(0, 1), // a2，收掉 B
            sticky_row(1, 0), // D
            sticky_row(0, 1), // d1
        ];
        stamp_subtree_ends(&mut rows);
        assert_eq!(rows[0].subtree_end, 6, "A 覆盖到 D 出现前一行");
        assert_eq!(rows[2].subtree_end, 5, "B 含尾巴，到 a2 之前");
        for index in [1usize, 3, 4, 5, 6, 7] {
            assert_eq!(rows[index].subtree_end, rows.len() as i32, "第 {index} 行");
        }
    }

    /// Parked refreshes merge instead of stacking: an explicit refresh covers
    /// everything and directory requests union, so a burst of writes costs one
    /// listing pass per directory rather than one full pass per write.
    #[test]
    fn parked_refreshes_merge_scopes() {
        assert_eq!(
            merge_scope(None, RefreshScope::Dirs(vec!["a".into()])),
            RefreshScope::Dirs(vec!["a".into()])
        );
        assert_eq!(
            merge_scope(
                Some(RefreshScope::Dirs(vec!["a".into()])),
                RefreshScope::Dirs(vec!["a".into(), "b".into()])
            ),
            RefreshScope::Dirs(vec!["a".into(), "b".into()])
        );
        assert_eq!(
            merge_scope(
                Some(RefreshScope::Dirs(vec!["a".into()])),
                RefreshScope::All
            ),
            RefreshScope::All
        );
        assert_eq!(
            merge_scope(
                Some(RefreshScope::All),
                RefreshScope::Dirs(vec!["b".into()])
            ),
            RefreshScope::All
        );
    }

    #[test]
    fn references_insert_at_the_caret_and_place_the_caret_after_the_reference() {
        let (draft, caret) = reference_insertion("前后", "dir/资料.txt", 3, 3);
        assert_eq!(draft, "前\n@\"dir/资料.txt\" 后");
        assert_eq!(caret as usize, "前\n@\"dir/资料.txt\" ".len());
        assert_eq!(&draft[..caret as usize], "前\n@\"dir/资料.txt\" ");

        let (draft, caret) = reference_insertion("前 后", "note.md", 4, 4);
        assert_eq!(draft, "前 @\"note.md\" 后");
        assert_eq!(caret as usize, "前 @\"note.md\" ".len());
    }

    #[test]
    fn references_replace_the_selection_in_either_direction() {
        for (anchor, cursor) in [(4, 8), (8, 4)] {
            let (draft, caret) = reference_insertion("keepDROPtail", "note.md", anchor, cursor);
            assert_eq!(draft, "keep\n@\"note.md\" tail");
            assert_eq!(caret as usize, "keep\n@\"note.md\" ".len());
        }
    }

    #[test]
    fn reference_offsets_are_clamped_to_utf8_boundaries() {
        let (draft, caret) = reference_insertion("前后", "note.md", 3, 4);
        assert_eq!(draft, "前\n@\"note.md\" 后");
        assert_eq!(caret as usize, "前\n@\"note.md\" ".len());

        let (draft, caret) = reference_insertion("前后", "note.md", -1, -1);
        assert_eq!(draft, "@\"note.md\" 前后");
        assert_eq!(caret as usize, "@\"note.md\" ".len());
    }

    /// A drop lands where the pointer is: the hovered folder, the parent of a
    /// hovered file, or the root for the blank area — never the folder that
    /// merely happened to be clicked earlier.
    #[test]
    fn drop_targets_follow_the_hovered_row() {
        let _ui = crate::test_support::lock();
        crate::register_bundled_font().expect("register fixture font");
        let app = MainWindow::new().unwrap();
        PANEL.with(|slot| *slot.borrow_mut() = None);
        let model = with_panel(|panel| panel.model.clone()).unwrap();
        app.set_ws_file_rows(ModelRc::from(model));
        with_panel(|panel| {
            panel.model.set_vec(vec![
                list_row("notes", 1),
                list_row("notes/todo.md", 0),
                list_row("notes/sub", 1),
            ]);
        });
        assert_eq!(drop_directory(&app, 0).as_deref(), Some("notes"));
        assert_eq!(drop_directory(&app, 1).as_deref(), Some("notes"));
        assert_eq!(drop_directory(&app, 2).as_deref(), Some("notes/sub"));
        assert_eq!(drop_directory(&app, -1).as_deref(), Some(""));
        assert_eq!(drop_directory(&app, -3), None);
        // 落点行在两帧之间被刷新掉了：退回根目录，而不是丢掉这次拖入。
        assert_eq!(drop_directory(&app, 9).as_deref(), Some(""));

        app.set_ws_file_active_path("notes".into());
        app.set_ws_file_active_index(0);
        clear_active(&app);
        assert_eq!(app.get_ws_file_active_path().as_str(), "");
        assert_eq!(app.get_ws_file_active_index(), -1);
        PANEL.with(|slot| *slot.borrow_mut() = None);
    }
}
