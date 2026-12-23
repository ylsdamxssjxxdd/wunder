//! Single-agent navigation: thread ordering comes straight from storage
//! (recency), so the module keeps stable agent ids, the pet projection and
//! the sidebar tree projection (workspaces with their threads).
use crate::{MainWindow, SidebarMetrics, SidebarRow, WorkspaceCard};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    sync::Arc,
};
use wunder_desktop::NativeDesktop;

pub(crate) fn agent_key(id: Option<&str>) -> &str {
    match id.map(str::trim) {
        None | Some("" | "default" | "__default__") => "__default__",
        Some(id) => id,
    }
}

pub(crate) fn project(app: &MainWindow) {
    crate::companion_pet::sync(app);
}

thread_local! {
    /// Workspaces whose thread tree is open. Groups are independent: several
    /// workspaces can stay open at once, and the selected one is only the
    /// landing workspace for the next task.
    static EXPANDED: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
    /// Dragged workspace order, persisted through the native workspace façade.
    static WORKSPACE_ORDER: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    /// Manual thread display order (session ids), same semantics as above.
    static THREAD_ORDER: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    /// Multi-select checked threads (session ids), the desktop twin of the
    /// web tree's selection set. Only meaningful while the tree is in
    /// selection mode; every projection re-derives each row's `checked` from
    /// it so status refreshes and reorders never drop a tick.
    static THREAD_SELECTION: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
    /// Threads whose archive the user just asked for. The row leaves the tree
    /// at once (the transaction still runs on a worker) and stays hidden until
    /// the catalogue stops listing the thread, so the click has a visible
    /// effect on a slow disk and a second click cannot start a second archive.
    /// The entry retires itself when the thread disappears from the catalogue,
    /// or when the archive reports an error.
    static ARCHIVING: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
    /// Settled marks the user has already looked at: session id -> the settle
    /// time that was on screen when the thread was opened. A row is "seen"
    /// while its settle time is not newer than the recorded one, so a fresh
    /// completion after that visit shows up again. Keyed by time rather than a
    /// bare flag because a thread can settle many times.
    ///
    /// The key is the settle time, never "now": a thread whose settle time is
    /// still unknown when it is opened (the catalogue has no `ended_at` and the
    /// history read has not landed yet) records an unknown visit instead, so
    /// the mark that lands a moment later still counts as the one the user was
    /// looking at.
    static SEEN_SETTLES: RefCell<HashMap<String, f64>> = RefCell::new(HashMap::new());
    /// Last selected local workspace id, remembered while the cloud device is
    /// active so switching back lands on the same workspace instead of index 0.
    static LAST_LOCAL_WORKSPACE: RefCell<Option<String>> = const { RefCell::new(None) };
    /// Monotonic guard for asynchronous workspace catalogue reads. A stale
    /// SQLite result must never replace a newer catalogue result.
    static WORKSPACE_REFRESH_GENERATION: Cell<u64> = const { Cell::new(0) };
    /// A workspace created or opened before the catalogue read that contains
    /// it has landed. The refresh commit consumes it, so focus still happens
    /// even when the caller only held the id (the new row is not in the model
    /// yet).
    static PENDING_WORKSPACE_FOCUS: RefCell<Option<String>> = const { RefCell::new(None) };
    /// A thread just restored from the archive. The catalogue read that brings
    /// it back is asynchronous, so the reveal waits for the commit that lists
    /// it instead of failing against the old table.
    static PENDING_THREAD_REVEAL: RefCell<Option<String>> = const { RefCell::new(None) };
}

fn next_workspace_refresh_generation() -> u64 {
    WORKSPACE_REFRESH_GENERATION.with(|slot| {
        let next = slot.get().wrapping_add(1);
        slot.set(next);
        next
    })
}

fn workspace_refresh_is_current(request: u64) -> bool {
    WORKSPACE_REFRESH_GENERATION.with(|slot| slot.get() == request)
}

fn selected_workspace_id(app: &MainWindow) -> Option<String> {
    usize::try_from(app.get_selected_workspace())
        .ok()
        .and_then(|index| app.get_workspaces().row_data(index))
        .map(|card| card.workspace_id.to_string())
}

fn refreshed_workspace_selection(
    selected_id: Option<&str>,
    workspace_ids: &[String],
    cloud_target: bool,
) -> i32 {
    selected_id
        .and_then(|id| {
            workspace_ids
                .iter()
                .position(|candidate| candidate.as_str() == id)
        })
        .map(|index| index as i32)
        .unwrap_or_else(|| {
            if cloud_target || workspace_ids.is_empty() {
                -1
            } else {
                0
            }
        })
}

/// Rank of `id` in a manual order list: unknown ids come first (stable), the
/// ordered tail follows its stored sequence. Deletion gaps are harmless.
fn order_rank(order: &[String], id: &str) -> usize {
    order
        .iter()
        .position(|known| known.as_str() == id)
        .map_or(0, |position| position + 1)
}

/// A tree row reduced to what a drop needs: its kind, the workspace a thread
/// belongs to, and the id the manual order lists carry.
#[derive(Clone, Debug)]
struct RowSpec {
    kind: i32,
    bucket: String,
    id: String,
}

fn row_spec(row: SidebarRow) -> RowSpec {
    RowSpec {
        kind: row.kind,
        bucket: if row.kind == 1 {
            row.workspace_id.to_string()
        } else {
            String::new()
        },
        id: match row.kind {
            0 => row.workspace_id.to_string(),
            1 => row.thread_id.to_string(),
            2 => "cloud".to_string(),
            _ => String::new(),
        },
    }
}

/// Rows that may take one another's place: every workspace header forms one
/// group, while threads only ever reorder inside their own workspace.
fn group_key(row: &RowSpec) -> (i32, &str) {
    (
        if row.kind == 0 || row.kind == 2 {
            0
        } else {
            row.kind
        },
        if row.kind == 1 {
            row.bucket.as_str()
        } else {
            ""
        },
    )
}

/// A workspace header drags only against another header. Its child threads are
/// intentionally excluded: visual hierarchy must not turn a drag from the
/// cloud row into a thread move target.
fn is_workspace_header(row: &RowSpec) -> bool {
    row.kind == 0 || row.kind == 2
}

fn row_height(kind: i32, thread_px: f32, group_px: f32) -> f32 {
    // 云端线程行（kind 3）与本地线程同高；只有组头吃 group_px。
    // Slint 侧委托的高度分支与此必须一字不差，否则组跨度整体漂移。
    if kind == 1 || kind == 3 {
        thread_px
    } else {
        group_px
    }
}

/// The row the pointer sits in, plus whether the drop lands after it. `dy` is
/// measured from the top of the dragged row's cell and the tree stacks rows
/// without gaps, so accumulating each row's own height is the whole geometry.
fn row_slot(
    rows: &[RowSpec],
    from: usize,
    dy: f32,
    thread_px: f32,
    group_px: f32,
) -> (usize, bool) {
    let mut top = 0f32;
    if dy >= 0.0 {
        for (index, row) in rows.iter().enumerate().skip(from) {
            let height = row_height(row.kind, thread_px, group_px);
            if dy < top + height {
                return (index, dy >= top + height / 2.0);
            }
            top += height;
        }
        return (rows.len() - 1, true);
    }
    for index in (0..from).rev() {
        let height = row_height(rows[index].kind, thread_px, group_px);
        top -= height;
        if dy >= top {
            return (index, dy >= top + height / 2.0);
        }
    }
    (0, false)
}

/// Where a released drag lands, counted inside the dragged row's own group.
struct DragPlan {
    /// Tree indexes of the group, in display order.
    members: Vec<usize>,
    from_pos: usize,
    to_pos: usize,
}

fn plan_drag(
    rows: &[RowSpec],
    from: usize,
    dy: f32,
    thread_px: f32,
    group_px: f32,
) -> Option<DragPlan> {
    let key = group_key(&rows[from]);
    let members: Vec<usize> = (0..rows.len())
        .filter(|&index| {
            if is_workspace_header(&rows[from]) {
                is_workspace_header(&rows[index])
            } else {
                group_key(&rows[index]) == key
            }
        })
        .collect();
    let from_pos = members.iter().position(|&index| index == from)?;
    // The slot the pointer opened, as "insert before this tree row". A slot
    // outside the group resolves to its ends, which is where the seam stops.
    let (slot, after) = row_slot(rows, from, dy, thread_px, group_px);
    let insert_before = slot + usize::from(after);
    let found = members
        .iter()
        .position(|&index| index >= insert_before)
        .unwrap_or(members.len());
    Some(DragPlan {
        members,
        from_pos,
        to_pos: if found > from_pos { found - 1 } else { found },
    })
}

/// Move one entry to another position of the same list: remove, then insert, so
/// a long drag lands several places away instead of only trading slots with its
/// neighbour.
fn reposition(ids: &mut Vec<String>, from_pos: usize, to_pos: usize) {
    if from_pos >= ids.len() {
        return;
    }
    let moved = ids.remove(from_pos);
    let target = to_pos.min(ids.len());
    ids.insert(target, moved);
}

/// Re-sequence one group inside a manual order list, leaving every other entry
/// where it is. Ids the list has never seen join its tail first, so a row
/// created after the last drag can still be dropped anywhere in its group.
fn reorder_in_order(order: &mut Vec<String>, next: &[String]) -> bool {
    for id in next {
        if !order.iter().any(|known| known == id) {
            order.push(id.clone());
        }
    }
    let slots: Vec<usize> = order
        .iter()
        .enumerate()
        .filter(|(_, id)| next.iter().any(|wanted| wanted.as_str() == id.as_str()))
        .map(|(index, _)| index)
        .collect();
    if slots.len() != next.len() {
        return false;
    }
    for (slot, id) in slots.into_iter().zip(next) {
        order[slot] = id.clone();
    }
    true
}

/// Swap a group's new sequence into the manual order list it lives in.
fn commit_order(cell: &RefCell<Vec<String>>, next: &[String]) -> bool {
    let mut order = cell.borrow().clone();
    if !reorder_in_order(&mut order, next) {
        return false;
    }
    *cell.borrow_mut() = order;
    true
}

/// Hard cap on sidebar tree rows. The conversation list itself is bounded at
/// 100 entries, so this only guards against pathological projections.
const MAX_TREE_ROWS: usize = 300;

/// A thread may be archived whenever no engine work is pending and no other
/// instance owns it. A running, queued or user-parked thread must be stopped
/// first: archiving used to settle that work itself, so the click silently
/// killed a live turn. The native façade rejects the same case, which keeps a
/// stale row or a non-UI caller from bypassing this gate.
fn thread_archivable(status: &str, locked: bool) -> bool {
    !locked && !crate::runtime_phase::Phase::of(status).live()
}

/// Finish an archive from the reader's point of view.
///
/// Archiving keeps the window state otherwise: the transcript, draft, dock and
/// active highlight all still point at the hidden thread, so the user keeps
/// reading a thread that is no longer in the sidebar. When the archived set
/// contains the open thread, leave it first and then land on the newest
/// remaining thread; with nothing left the window stays on the welcome screen.
fn finish_archive(app: &MainWindow, archived: &[String]) {
    let active = app.get_active_session_id().to_string();
    let left_active = !active.is_empty() && archived.iter().any(|id| id == &active);
    // Resolved by id, never by a position: the catalogue is re-read in the
    // background right after an archive, and a position captured before that
    // read lands on a different thread — which then focuses and expands its own
    // workspace, the "click archived one thread and another group opened"
    // symptom.
    let next = if left_active {
        app.get_conversations()
            .iter()
            .find(|row| !row.locked && !archived.iter().any(|id| row.id == id.as_str()))
            .map(|row| row.id.to_string())
    } else {
        None
    };
    if left_active {
        crate::native_chat::close_visible_thread(app, &active);
    }
    // Refresh before selecting: the next thread's open marks `session-loading`,
    // which makes an ordinary catalogue refresh a no-op.
    app.invoke_refresh_chat();
    crate::navigation_ui::project_sidebar(app, None);
    if let Some(id) = next {
        select_thread(app, id.as_str());
    }
}

/// Resolve a thread id against the catalogue *now* and open it.
///
/// Rows carry ids, but every jump used to carry the index captured when the
/// tree was projected. A catalogue read landing in between moved that index
/// onto the next thread, so an action aimed at one thread opened another one —
/// and opening a thread focuses (and therefore expands) its workspace.
pub(crate) fn select_thread(app: &MainWindow, session_id: &str) -> bool {
    let session_id = session_id.trim();
    if session_id.is_empty() {
        return false;
    }
    let Some(index) = app
        .get_conversations()
        .iter()
        .position(|row| row.id == session_id)
    else {
        return false;
    };
    app.invoke_select_conversation(index as i32);
    true
}

/// Reveal a just-restored thread: select it as soon as the catalogue lists it
/// again. Restoring flips a durable status, but the row only reaches this
/// window on the next list read, so a miss is queued for that commit instead of
/// being dropped (which made a successful restore look like nothing happened).
pub(crate) fn request_thread_reveal(app: &MainWindow, session_id: &str) {
    let session_id = session_id.trim();
    if session_id.is_empty() {
        return;
    }
    if select_thread(app, session_id) {
        PENDING_THREAD_REVEAL.with(|slot| *slot.borrow_mut() = None);
        return;
    }
    PENDING_THREAD_REVEAL.with(|slot| *slot.borrow_mut() = Some(session_id.to_string()));
}

/// Consume a queued reveal after a catalogue commit. Returns whether the row
/// was found; a miss keeps the request for the next commit.
pub(crate) fn reveal_pending_thread(app: &MainWindow) -> bool {
    let Some(session_id) = PENDING_THREAD_REVEAL.with(|slot| slot.borrow().clone()) else {
        return false;
    };
    if !select_thread(app, &session_id) {
        return false;
    }
    PENDING_THREAD_REVEAL.with(|slot| *slot.borrow_mut() = None);
    true
}

/// Position of a workspace card in the current catalogue model. Rows carry the
/// stable workspace id; the numeric payload they also carry is an index into
/// the card model at projection time and must not be trusted for actions.
pub(crate) fn workspace_index_of(app: &MainWindow, workspace_id: &str) -> Option<usize> {
    app.get_workspaces()
        .iter()
        .position(|card| card.workspace_id.as_str() == workspace_id)
}

/// Drop the row the user just asked to archive. The archive itself is a
/// background transaction, so without this the tree keeps showing a thread
/// that is already gone and the click reads as "nothing happened".
fn hide_archiving(app: &MainWindow, ids: &[String]) {
    ARCHIVING.with(|slot| {
        let mut archiving = slot.borrow_mut();
        for id in ids {
            if !id.trim().is_empty() {
                archiving.insert(id.trim().to_string());
            }
        }
    });
    project_sidebar(app, None);
}

/// The archive transaction failed: the thread is still there, so put its row
/// back instead of leaving the tree one entry short.
fn restore_archiving(app: &MainWindow, ids: &[String]) {
    ARCHIVING.with(|slot| {
        let mut archiving = slot.borrow_mut();
        for id in ids {
            archiving.remove(id.trim());
        }
    });
    project_sidebar(app, None);
}

/// Rebuild the sidebar from the workspace facade plus the bounded conversation
/// list. `desktop` is only needed on the first call and after workspace CRUD;
/// row rebuilds reuse the existing cards so selection changes cost no I/O.
/// It is an `Arc` because the refresh owns a background worker; accepting a
/// borrowed facade here would let that reference escape into the worker.
pub(crate) fn project_sidebar(app: &MainWindow, desktop: Option<Arc<NativeDesktop>>) {
    if let Some(desktop) = desktop {
        // Workspace counting opens SQLite too. Rendering a refreshed session
        // catalogue must not make the Slint event loop wait for that I/O.
        let request = next_workspace_refresh_generation();
        let focus_api = desktop.clone();
        let weak = app.as_weak();
        std::thread::spawn(move || {
            let result = desktop.list_workspaces();
            let _ = weak.upgrade_in_event_loop(move |app| {
                if !workspace_refresh_is_current(request) {
                    return;
                }
                match result {
                    Ok(list) => {
                        // Resolve the selected id at commit time. A user can
                        // click another workspace while the HDD is reading;
                        // the request-start index is no longer authoritative.
                        let selected_id = selected_workspace_id(&app);
                        let cards: Vec<WorkspaceCard> = list
                            .iter()
                            .map(|w| WorkspaceCard {
                                workspace_id: w.workspace_id.as_str().into(),
                                name: w.name.as_str().into(),
                                icon: w.icon.as_str().into(),
                                color: w.color.as_str().into(),
                                root_path: w.root_path.as_str().into(),
                                thread_count: w.thread_count as i32,
                                expanded: true,
                                selected: false,
                            })
                            .collect();
                        app.set_workspaces(ModelRc::new(VecModel::from(cards)));
                        let workspace_ids: Vec<String> = app
                            .get_workspaces()
                            .iter()
                            .map(|card| card.workspace_id.to_string())
                            .collect();
                        app.set_selected_workspace(refreshed_workspace_selection(
                            selected_id.as_deref(),
                            &workspace_ids,
                            crate::workspace_files::is_cloud_target(),
                        ));
                        rebuild_rows(&app);
                        // A create/open queued while this read was in flight
                        // only knew the workspace id; now that the fresh cards
                        // are in the model, land the focus.
                        if let Some(id) =
                            PENDING_WORKSPACE_FOCUS.with(|slot| slot.borrow_mut().take())
                        {
                            focus_workspace_card(&app, focus_api, &id);
                        }
                    }
                    Err(error) => app.set_status(format!("无法读取工作区：{error}").into()),
                }
            });
        });
        // Retain the current sidebar projection until the background refresh
        // returns. Rebuilding here is pure model work and gives clicks an
        // immediate visual response without blocking for SQLite.
        rebuild_rows(app);
        return;
    }
    // A direct UI projection (workspace click, archive completion, target
    // switch) is newer than every outstanding catalogue read. Invalidate the
    // worker before applying the new rows so a slow HDD response cannot jump
    // the selection back afterwards.
    next_workspace_refresh_generation();
    rebuild_rows(app);
}

fn rebuild_rows(app: &MainWindow) {
    let cards_model = app.get_workspaces();
    // The device selector shows exactly one device tree. Cloud is a device of
    // its own with a single pinned workspace row; a signed-out cloud target
    // cannot host a tree, so it falls back to the local device.
    let cloud_available = app.get_cloud_logged_in();
    let cloud_active = cloud_available && crate::workspace_files::is_cloud_target();
    let cloud = cloud_active.then(|| cloud_row(app));
    let selected = if crate::workspace_files::is_cloud_target() {
        None
    } else {
        usize::try_from(app.get_selected_workspace())
            .ok()
            .filter(|&index| index < cards_model.row_count())
    };
    if let Some(card) = selected.and_then(|index| cards_model.row_data(index)) {
        LAST_LOCAL_WORKSPACE.with(|slot| *slot.borrow_mut() = Some(card.workspace_id.to_string()));
    }
    let conversations = app.get_conversations();
    let active = app.get_active_session_id().to_string();
    // Multi-select bookkeeping: drop ticks for conversations that no longer
    // exist, then re-derive every row's `checked` from the surviving set.
    let existing: HashSet<String> = conversations
        .iter()
        .map(|conv| conv.id.to_string())
        .collect();
    THREAD_SELECTION.with(|slot| {
        slot.borrow_mut().retain(|id| existing.contains(id));
    });
    // An archive request hides its row before the transaction returns. The
    // entry lives exactly as long as the catalogue still lists the thread, so
    // a successful archive (or a failed one, which drops it explicitly) needs
    // no extra bookkeeping.
    ARCHIVING.with(|slot| {
        slot.borrow_mut().retain(|id| existing.contains(id));
    });
    let archiving = ARCHIVING.with(|slot| slot.borrow().clone());
    let selection_mode = app.get_sidebar_selection_mode();
    let mut rows: Vec<SidebarRow> = Vec::with_capacity(cards_model.row_count() * 4 + 1);
    let cloud_threads = app.get_cloud_thread_rows();
    // Persisted manual order; un-ordered ids keep their facade position. The
    // order list still carries both devices so switching back keeps the local
    // ordering, but only the active device's rows are emitted.
    let cards: Vec<(usize, WorkspaceCard)> = cards_model.iter().enumerate().collect();
    let mut ordered_keys = Vec::with_capacity(cards.len() + 1);
    let cloud_expanded = EXPANDED.with(|slot| slot.borrow().contains("cloud"));
    if cloud_available {
        ordered_keys.push("cloud".to_string());
    }
    ordered_keys.extend(cards.iter().map(|(_, card)| card.workspace_id.to_string()));
    WORKSPACE_ORDER.with(|slot| {
        let order = slot.borrow();
        ordered_keys.sort_by_key(|key| order_rank(&order, key));
    });
    EXPANDED.with(|slot| {
        let expanded = slot.borrow();
        for key in ordered_keys {
            if key == "cloud" {
                if !cloud_active {
                    continue;
                }
                let Some(mut cloud) = cloud.clone() else {
                    continue;
                };
                cloud.thread_count = cloud_threads.row_count() as i32;
                cloud.expanded = cloud_expanded;
                rows.push(cloud);
                if cloud_expanded {
                    for (index, thread) in cloud_threads
                        .iter()
                        .take(MAX_TREE_ROWS.saturating_sub(rows.len()))
                        .enumerate()
                    {
                        rows.push(SidebarRow {
                            kind: 3,
                            workspace_id: "".into(),
                            name: "".into(),
                            icon: "".into(),
                            color: "".into(),
                            thread_count: 0,
                            expanded: false,
                            selected: false,
                            thread_id: thread.id.clone(),
                            title: thread.title.clone(),
                            status: thread.status.clone(),
                            phase: crate::runtime_phase::Phase::of(thread.status.as_str()).code(),
                            ended_at: 0.0,
                            visited: false,
                            active: app.get_cloud_chat_active()
                                && app.get_cloud_active_thread_id() == thread.id,
                            payload: index as i32,
                            origin: "cloud".into(),
                            // Cloud rows carry the session lifecycle
                            // (`active`/`archived`), not a local runtime phase,
                            // so their gate stays "not archived".
                            archivable: !thread.status.eq_ignore_ascii_case("archived"),
                            locked: false,
                            checked: false,
                            path: "".into(),
                            hint: "".into(),
                            group_top: 0.0,
                            group_end: 0.0,
                        });
                    }
                }
                continue;
            }
            if cloud_active {
                continue;
            }
            let Some((wi, card)) = cards
                .iter()
                .find(|(_, card)| card.workspace_id.as_str() == key)
                .cloned()
            else {
                continue;
            };
            // Each workspace owns its disclosure: any number of groups can be
            // open at once, and the selected one is only the landing workspace
            // for the next task, not the single group allowed to show threads.
            let expanded = expanded.contains(card.workspace_id.as_str());
            rows.push(SidebarRow {
                kind: 0,
                workspace_id: card.workspace_id.clone(),
                name: card.name.clone(),
                icon: card.icon.clone(),
                color: card.color.clone(),
                thread_count: card.thread_count,
                expanded,
                selected: selected == Some(wi),
                thread_id: "".into(),
                title: "".into(),
                status: "".into(),
                phase: -1,
                ended_at: 0.0,
                visited: false,
                active: false,
                payload: wi as i32,
                origin: "".into(),
                archivable: false,
                locked: false,
                checked: false,
                path: card.root_path.clone(),
                hint: "".into(),
                group_top: 0.0,
                group_end: 0.0,
            });
            if !expanded {
                continue;
            }
            let mut matches: Vec<usize> = (0..conversations.row_count())
                .filter(|&ci| {
                    conversations.row_data(ci).is_some_and(|conv| {
                        conv.workspace_id.as_str() == card.workspace_id.as_str()
                    })
                })
                .collect();
            THREAD_ORDER.with(|slot| {
                let order = slot.borrow();
                matches.sort_by_key(|&ci| {
                    let id = conversations
                        .row_data(ci)
                        .map(|conv| conv.id.to_string())
                        .unwrap_or_default();
                    order_rank(&order, id.as_str())
                });
            });
            for ci in matches {
                if rows.len() >= MAX_TREE_ROWS {
                    break;
                }
                let Some(conv) = conversations.row_data(ci) else {
                    continue;
                };
                let id = conv.id.to_string();
                if archiving.contains(&id) {
                    // The archive is in flight; the row is already gone for the
                    // reader. Its `thread_count` above still counts it, which is
                    // why the empty-tree hint below uses the emitted rows.
                    continue;
                }
                let archivable = thread_archivable(conv.runtime_status.as_str(), conv.locked);
                let checked = selection_mode
                    && THREAD_SELECTION.with(|slot| slot.borrow().contains(id.as_str()));
                rows.push(SidebarRow {
                    kind: 1,
                    workspace_id: card.workspace_id.clone(),
                    name: "".into(),
                    icon: "".into(),
                    color: "".into(),
                    thread_count: 0,
                    expanded: false,
                    selected: false,
                    thread_id: conv.id.clone(),
                    title: conv.title.clone(),
                    status: conv.runtime_status.clone(),
                    phase: conv.runtime_phase,
                    ended_at: conv.runtime_ended_at,
                    active: conv.id == active,
                    visited: seen_settle(&id, conv.runtime_ended_at),
                    payload: ci as i32,
                    origin: conv.origin.clone(),
                    archivable,
                    locked: conv.locked,
                    checked,
                    path: "".into(),
                    hint: conv.time.clone(),
                    group_top: 0.0,
                    group_end: 0.0,
                });
            }
        }
    });
    let archivable_count = rows
        .iter()
        .filter(|row| row.kind == 1 && row.archivable)
        .count() as i32;
    stamp_group_spans(app, &mut rows);
    commit_sidebar_rows(app, rows);
    app.set_sidebar_archivable_count(archivable_count);
    app.set_sidebar_selected_count(THREAD_SELECTION.with(|slot| slot.borrow().len()) as i32);
}

/// Commit a rebuilt tree into the sidebar model without replacing it.
///
/// The tree's ListView virtualizes rows around a scroll anchor the runtime
/// keeps per model instance; assigning a fresh `ModelRc` discards that state
/// and the list visibly snaps — worst at the bottom of a long tree, which is
/// exactly where a thread click used to land. Diffing into the one persistent
/// `VecModel` keeps the anchor: an unchanged tree (a thread selection only
/// flips two rows) emits no notifications at all, and structural changes
/// reach the repeater as plain row insert/remove notifications.
fn commit_sidebar_rows(app: &MainWindow, rows: Vec<SidebarRow>) {
    let model = app.get_sidebar_rows();
    let Some(vecmodel) = model.as_any().downcast_ref::<VecModel<SidebarRow>>() else {
        // First projection (or a foreign model such as the demo's): take
        // ownership of the tree property.
        app.set_sidebar_rows(ModelRc::new(VecModel::from(rows)));
        return;
    };
    apply_row_diff(vecmodel, rows);
}

/// Diff `rows` into `model` with the least row notifications: trim the common
/// prefix and suffix, patch the changed rows of the overlapping middle, then
/// append or drop the tail difference. Callers rely on this keeping the model
/// instance itself, so the tree's scroll anchor survives every rebuild.
fn apply_row_diff(model: &VecModel<SidebarRow>, rows: Vec<SidebarRow>) {
    let old_count = model.row_count();
    let new_count = rows.len();
    let common = old_count.min(new_count);
    let mut start = 0;
    while start < common && model.row_data(start).is_some_and(|old| old == rows[start]) {
        start += 1;
    }
    let mut end_old = old_count;
    let mut end_new = new_count;
    while end_old > start
        && end_new > start
        && model
            .row_data(end_old - 1)
            .is_some_and(|old| old == rows[end_new - 1])
    {
        end_old -= 1;
        end_new -= 1;
    }
    for index in start..end_old.min(end_new) {
        if model.row_data(index).is_some_and(|old| old != rows[index]) {
            model.set_row_data(index, rows[index].clone());
        }
    }
    if end_new > end_old {
        for (offset, row) in rows[end_old..end_new].iter().enumerate() {
            model.insert(end_old + offset, row.clone());
        }
    } else if end_old > end_new {
        for _ in end_new..end_old {
            model.remove(end_new);
        }
    }
}

/// Record each row's owning group's content-space span (header cell top
/// through the row after the group's last child). The tree pins the expanded
/// workspace header over its scrolling threads by reading the span off the
/// row itself, so the Slint side never re-derives the mixed row pitches and
/// a metrics change cannot desynchronise the overlay from the real rows.
fn stamp_group_spans(app: &MainWindow, rows: &mut [SidebarRow]) {
    let (thread_px, group_px) = {
        let metrics = app.global::<SidebarMetrics>();
        (metrics.get_thread_height(), metrics.get_group_height())
    };
    let mut spans: Vec<(f32, f32)> = Vec::with_capacity(rows.len());
    let mut cursor_y = 0.0f32;
    // (header row index, its top y) while the group's rows are still arriving.
    let mut open: Option<(usize, f32)> = None;
    for (index, row) in rows.iter().enumerate() {
        let height = row_height(row.kind, thread_px, group_px);
        if row.kind == 0 || row.kind == 2 {
            if let Some((header, _)) = open.take() {
                for span in &mut spans[header..index] {
                    span.1 = cursor_y;
                }
            }
            open = Some((index, cursor_y));
            spans.push((cursor_y, cursor_y));
        } else {
            let top = open.as_ref().map_or(0.0, |(_, top)| *top);
            spans.push((top, cursor_y + height));
        }
        cursor_y += height;
    }
    if let Some((header, _)) = open.take() {
        for span in &mut spans[header..] {
            span.1 = cursor_y;
        }
    }
    for (row, (top, end)) in rows.iter_mut().zip(spans) {
        row.group_top = top;
        row.group_end = end;
    }
}

/// Point update for one local thread's runtime status. The tree rows are a
/// snapshot of the conversation list, so a live transition (running, waiting,
/// done) must be patched into the matching row here; waiting for the next
/// catalogue rebuild is what left entries stale until a thread switch.
/// `settled_at` is the moment the turn ended: `None` means it ended here and
/// now (a live transition), while `Some` carries the time storage recorded, so
/// a thread read back from history keeps the mark it already had instead of
/// being re-stamped as a fresh completion.
pub(crate) fn update_thread_status(
    app: &MainWindow,
    session: &str,
    status: &str,
    phase: crate::runtime_phase::Phase,
    settled_at: Option<f32>,
) {
    let ended_at = if phase.terminal() {
        settled_at.unwrap_or_else(|| crate::native_chat::settled_now() as f32)
    } else {
        0.0
    };
    let locked = app
        .get_conversations()
        .iter()
        .find(|conv| conv.id == session)
        .is_some_and(|conv| conv.locked);
    patch_thread_status(
        &app.get_sidebar_rows(),
        session,
        status,
        phase,
        ended_at,
        locked,
    );
}

fn patch_thread_status(
    rows: &ModelRc<SidebarRow>,
    session: &str,
    status: &str,
    phase: crate::runtime_phase::Phase,
    ended_at: f32,
    locked: bool,
) -> bool {
    let Some(index) = rows
        .iter()
        .position(|row| row.kind == 1 && row.thread_id.as_str() == session)
    else {
        return false;
    };
    let Some(mut row) = rows.row_data(index) else {
        return false;
    };
    let visited = seen_settle(session, ended_at);
    // The archive gate rides the same patch: a thread that just became live
    // (including a finished turn with background work) must disable the action
    // now, not at the next full tree projection.
    let archivable = thread_archivable(status, locked);
    if row.status.as_str() == status
        && row.phase == phase.code()
        && row.ended_at == ended_at
        && row.visited == visited
        && row.archivable == archivable
        && row.locked == locked
    {
        return false;
    }
    row.status = status.into();
    row.phase = phase.code();
    row.ended_at = ended_at;
    row.visited = visited;
    row.archivable = archivable;
    row.locked = locked;
    rows.set_row_data(index, row);
    true
}

/// The settle time recorded for a thread opened while it had no known mark.
/// It is not a real time and never stays one: the first mark the thread shows
/// after that visit is the one the user was looking at, so it is retired and
/// becomes the pinned time. A later completion is news again. It is not `0.0`
/// because `0.0` already means "this row carries no mark".
const UNKNOWN_SETTLE: f64 = -1.0;

/// Whether the settle mark on a row has already been looked at. A row counts
/// as seen while its settle time is not newer than the one recorded when the
/// thread was last opened, so a later completion is news again.
///
/// An unknown visit is spent here, on the first mark it is asked about: the
/// thread was opened while it had no mark, so whatever shows up next is what
/// the user was sitting in front of. Without consuming it the visit would
/// suppress every later completion of that thread for the rest of the run.
fn seen_settle(session: &str, ended_at: f32) -> bool {
    if ended_at <= 0.0 {
        return false;
    }
    SEEN_SETTLES.with(|slot| {
        let mut seen = slot.borrow_mut();
        let Some(seen) = seen.get_mut(session) else {
            return false;
        };
        if *seen == UNKNOWN_SETTLE {
            *seen = ended_at as f64;
            return true;
        }
        ended_at as f64 <= *seen
    })
}

/// Record that the user is looking at `session` now: whatever settle mark it
/// carries at this moment stops being news, and the sidebar row is updated in
/// place so the mark disappears without waiting for the next catalogue read.
///
/// A thread opened before its mark is known still records the visit. Skipping
/// it left the thread unvisited, so the completion that landed a moment later
/// (the history read, a poll) presented as a brand-new green check the user had
/// just been looking at.
pub(crate) fn mark_settle_seen(app: &MainWindow, session: &str) {
    if session.is_empty() {
        return;
    }
    let ended_at = app
        .get_conversations()
        .iter()
        .find(|conv| conv.id == session)
        .map(|conv| conv.runtime_ended_at)
        .unwrap_or(0.0);
    SEEN_SETTLES.with(|slot| {
        let mut seen = slot.borrow_mut();
        let entry = seen.entry(session.to_string()).or_insert(UNKNOWN_SETTLE);
        // A known mark supersedes an unknown one; an unknown visit never
        // rewrites a mark already recorded.
        if ended_at > 0.0 && ended_at as f64 > *entry {
            *entry = ended_at as f64;
        }
    });
    let rows = app.get_sidebar_rows();
    if let Some(index) = rows
        .iter()
        .position(|row| row.kind == 1 && row.thread_id.as_str() == session)
    {
        if let Some(mut row) = rows.row_data(index) {
            if !row.visited {
                row.visited = true;
                rows.set_row_data(index, row);
            }
        }
    }
}

/// The pinned "cloud workspace" row: a sentinel (kind 2) whose click points
/// the working-directory panel back at the cloud account workspace.
fn cloud_row(app: &MainWindow) -> SidebarRow {
    let zh = app.global::<crate::I18n>().get_zh();
    SidebarRow {
        kind: 2,
        workspace_id: "".into(),
        name: if zh {
            "云端工作区".into()
        } else {
            "Cloud workspace".into()
        },
        icon: "cloud".into(),
        color: "".into(),
        thread_count: 0,
        expanded: true,
        selected: crate::workspace_files::is_cloud_target(),
        thread_id: "".into(),
        title: "".into(),
        status: "".into(),
        phase: -1,
        ended_at: 0.0,
        visited: false,
        active: false,
        payload: -1,
        origin: "".into(),
        archivable: false,
        locked: false,
        checked: false,
        path: "".into(),
        hint: "".into(),
        group_top: 0.0,
        group_end: 0.0,
    }
}

/// Resolve the local workspace a device switch should land on: the last local
/// selection (by id, so catalogue refreshes cannot shift it), else the first.
fn selected_local_workspace_index(app: &MainWindow) -> Option<usize> {
    let cards = app.get_workspaces();
    let last = LAST_LOCAL_WORKSPACE.with(|slot| slot.borrow().clone());
    if let Some(id) = last {
        if let Some(index) = cards
            .iter()
            .position(|card| card.workspace_id == id.as_str())
        {
            return Some(index);
        }
    }
    (cards.row_count() > 0).then_some(0)
}

/// Reveal a workspace's thread tree. Groups are independent: opening one
/// never folds another, so several workspaces can stay open at once.
fn expand_workspace(workspace_id: &str) {
    EXPANDED.with(|slot| {
        slot.borrow_mut().insert(workspace_id.to_string());
    });
}

/// Flip one workspace's tree disclosure. Only this group changes; the other
/// open workspaces keep their threads on screen.
fn toggle_workspace(workspace_id: &str) {
    EXPANDED.with(|slot| {
        let mut expanded = slot.borrow_mut();
        if !expanded.remove(workspace_id) {
            expanded.insert(workspace_id.to_string());
        }
    });
}

fn is_expanded(workspace_id: &str) -> bool {
    EXPANDED.with(|slot| slot.borrow().contains(workspace_id))
}

/// Enter the cloud device: pin the cloud workspace row, drop the local
/// selection and point the working-directory panel at the cloud root.
fn activate_cloud_device(app: &MainWindow, api: Arc<NativeDesktop>) {
    expand_workspace("cloud");
    app.set_selected_workspace(-1);
    let was_cloud = app.get_cloud_chat_active();
    if !was_cloud {
        crate::cloud_threads::leave(app);
    }
    THREAD_SELECTION.with(|slot| slot.borrow_mut().clear());
    app.set_sidebar_selection_mode(false);
    crate::workspace_files::set_target(app, api, crate::workspace_files::Target::Cloud);
    project_sidebar(app, None);
    if !was_cloud {
        app.invoke_cloud_open_threads();
    }
}

/// Click on the pinned cloud header: fold its thread tree when it is already
/// open, otherwise load and reveal it. Folding keeps the working-directory
/// panel on the cloud root, exactly like folding a local workspace.
fn toggle_cloud_workspace(app: &MainWindow, api: Arc<NativeDesktop>) {
    if is_expanded("cloud") {
        toggle_workspace("cloud");
        // 收起只折叠树：多选勾选属于被隐藏的行，一并退出选择态。
        THREAD_SELECTION.with(|slot| slot.borrow_mut().clear());
        app.set_sidebar_selection_mode(false);
        project_sidebar(app, None);
        return;
    }
    activate_cloud_device(app, api);
}

/// A workspace with no live thread has nothing to disclose. Both the card's
/// counter (DB count of active sessions) and the loaded thread catalogue must
/// agree it is empty: the counter alone is a snapshot, and a stale `0` would
/// spawn a thread on every click after the first one created a row.
fn workspace_is_empty(thread_count: i32, has_thread_rows: bool) -> bool {
    thread_count <= 0 && !has_thread_rows
}

/// Click on a local workspace header: fold its thread tree if it is already
/// open, otherwise open it and make it the current workspace. Folding only
/// closes the tree — the working-directory panel and the selected workspace
/// stay where they are — and it never folds another open workspace.
///
/// An empty workspace has no tree to reveal, so the same click lands in the
/// workspace *and* starts its first thread: revealing an empty group and then
/// asking the user to find the row's plus made the entry look dead.
fn toggle_local_workspace(app: &MainWindow, api: Arc<NativeDesktop>, workspace: usize) {
    let Some(card) = app.get_workspaces().row_data(workspace) else {
        return;
    };
    let id = card.workspace_id.to_string();
    if is_expanded(id.as_str()) {
        toggle_workspace(id.as_str());
        // 收起只折叠树：多选勾选属于被隐藏的行，一并退出选择态。
        THREAD_SELECTION.with(|slot| slot.borrow_mut().clear());
        app.set_sidebar_selection_mode(false);
        project_sidebar(app, None);
        return;
    }
    let has_thread_rows = app
        .get_conversations()
        .iter()
        .any(|conv| conv.workspace_id.as_str() == id.as_str());
    let empty = workspace_is_empty(card.thread_count, has_thread_rows);
    activate_local_workspace(app, api, workspace);
    if empty {
        // `new-thread` runs in the workspace this click just selected, and it
        // reuses an untouched draft instead of stacking empty sessions.
        app.invoke_new_thread();
    }
}

/// Enter a local workspace: mirror its folder in the working-directory panel,
/// reveal its thread tree (other open workspaces stay open) and leave the
/// cloud conversation view.
pub(crate) fn activate_local_workspace(
    app: &MainWindow,
    api: Arc<NativeDesktop>,
    workspace: usize,
) {
    let Some(card) = app.get_workspaces().row_data(workspace) else {
        return;
    };
    let id = card.workspace_id.to_string();
    let was_cloud = app.get_cloud_chat_active();
    expand_workspace(id.as_str());
    THREAD_SELECTION.with(|slot| slot.borrow_mut().clear());
    app.set_sidebar_selection_mode(false);
    crate::cloud_threads::leave(app);
    if was_cloud {
        crate::native_chat::prepare_external_timeline(app);
        app.set_selected_model_key("".into());
        app.set_reasoning_effort("default".into());
        crate::entity_state::restore_agent(app, app.get_active_agent_id().as_str());
    }
    app.set_selected_workspace(workspace as i32);
    LAST_LOCAL_WORKSPACE.with(|slot| *slot.borrow_mut() = Some(id));
    let root = card.root_path.to_string();
    if !root.is_empty() {
        crate::workspace_files::set_target(app, api, crate::workspace_files::Target::Local(root));
    }
    project_sidebar(app, None);
}

/// Highlight the workspace an opened thread belongs to, so a later new-task
/// lands in the same workspace, and point the working-directory panel at that
/// workspace's folder: the panel mirrors the directory of whatever thread is
/// focused, not a fixed default.
pub(crate) fn focus_workspace_of(
    app: &MainWindow,
    api: Arc<NativeDesktop>,
    workspace_id: Option<&str>,
) {
    let Some(workspace_id) = workspace_id else {
        return;
    };
    if focus_workspace_card(app, api, workspace_id) {
        PENDING_WORKSPACE_FOCUS.with(|slot| slot.borrow_mut().take());
        return;
    }
    // The row is not in the model yet (a create or a thread opened right after
    // a catalogue read). Defer it to the next refresh commit instead of
    // silently doing nothing.
    PENDING_WORKSPACE_FOCUS.with(|slot| *slot.borrow_mut() = Some(workspace_id.to_string()));
}

fn focus_workspace_card(app: &MainWindow, api: Arc<NativeDesktop>, workspace_id: &str) -> bool {
    for (index, card) in app.get_workspaces().iter().enumerate() {
        if card.workspace_id.as_str() == workspace_id {
            app.set_selected_workspace(index as i32);
            // The focused thread's workspace must show its threads, so the
            // focus implicitly expands the workspace.
            expand_workspace(workspace_id);
            let root = card.root_path.to_string();
            if !root.is_empty() {
                crate::workspace_files::set_target(
                    app,
                    api,
                    crate::workspace_files::Target::Local(root),
                );
            }
            project_sidebar(app, None);
            return true;
        }
    }
    false
}

/// Sidebar interactions and the workspace entry points on the window.
pub fn install(app: &MainWindow, desktop: Arc<NativeDesktop>) {
    let weak = app.as_weak();
    let layout_api = desktop.clone();
    std::thread::spawn(move || {
        let ratio = layout_api.sidebar_split_ratio().unwrap_or(0.6);
        let collapsed = layout_api.sidebar_collapsed().unwrap_or(false);
        let navigation = layout_api.navigation_order().unwrap_or_default();
        let order = navigation.threads;
        let workspace_order = navigation.workspaces;
        let _ = weak.upgrade_in_event_loop(move |app| {
            app.set_sidebar_split_ratio(ratio);
            app.set_sidebar_collapsed(collapsed);
            THREAD_ORDER.with(|slot| *slot.borrow_mut() = order);
            WORKSPACE_ORDER.with(|slot| *slot.borrow_mut() = workspace_order);
            project_sidebar(&app, None);
        });
    });
    // Coalesce quick keyboard nudges and drags; one worker owns each save.
    let layout_timer = std::rc::Rc::new(slint::Timer::default());
    let weak = app.as_weak();
    let layout_api = desktop.clone();
    app.on_sidebar_layout_changed(move || {
        let weak = weak.clone();
        let api = layout_api.clone();
        layout_timer.start(
            slint::TimerMode::SingleShot,
            std::time::Duration::from_millis(400),
            move || {
                let Some(app) = weak.upgrade() else {
                    return;
                };
                let ratio = app.get_sidebar_split_ratio();
                let collapsed = app.get_sidebar_collapsed();
                let api = api.clone();
                std::thread::spawn(move || {
                    let _ = api.save_sidebar_split_ratio(ratio);
                    let _ = api.save_sidebar_collapsed(collapsed);
                });
            },
        );
    });
    let api = desktop.clone();
    let weak = app.as_weak();
    app.on_select_row(move |index| {
        let Some(app) = weak.upgrade() else { return };
        let Some(row) = app.get_sidebar_rows().row_data(index as usize) else {
            return;
        };
        if row.kind == 2 {
            // Cloud workspace row: toggles its own thread tree without
            // leaving the cloud device.
            toggle_cloud_workspace(&app, api.clone());
        } else if row.kind == 0 {
            // A workspace header is also its tree disclosure: it opens the
            // group and folds it again on the next click, leaving the other
            // open workspaces untouched. Do not open its first thread: on
            // Win7/HDD that would start a lease and history read while the
            // user is only trying to reveal the tree. Resolve by id: the
            // numeric payload is a card-model position from projection time,
            // and a catalogue read in between can move it onto another group.
            if let Some(workspace) = workspace_index_of(&app, row.workspace_id.as_str()) {
                toggle_local_workspace(&app, api.clone(), workspace);
            }
        } else if row.kind == 3 {
            app.set_cloud_thread_index(row.payload + 1);
            app.set_cloud_chat_active(true);
            // The selected marker is projected from the thread index, so
            // rebuild immediately instead of waiting for the next catalog
            // refresh. This keeps the tree and the content panel convergent.
            crate::navigation_ui::project_sidebar(&app, None);
            app.invoke_cloud_select_thread(row.payload + 1);
        } else {
            // Same rule for threads: the row names the thread, the click
            // resolves it. Opening whatever sits at the old position is how a
            // click used to land on another workspace's thread.
            select_thread(&app, row.thread_id.as_str());
        }
    });
    let weak = app.as_weak();
    let device_api = desktop.clone();
    app.on_select_device(move |device| {
        let Some(app) = weak.upgrade() else { return };
        match device {
            1 if app.get_cloud_logged_in() => {
                if crate::workspace_files::is_cloud_target() {
                    return;
                }
                activate_cloud_device(&app, device_api.clone());
            }
            0 => {
                if !crate::workspace_files::is_cloud_target() {
                    return;
                }
                if let Some(workspace) = selected_local_workspace_index(&app) {
                    activate_local_workspace(&app, device_api.clone(), workspace);
                }
            }
            _ => {}
        }
    });
    let weak = app.as_weak();
    // Drag reorder: the grabbed row reports how far the pointer travelled, the
    // tree pitch says which row that lands on, and the row takes that slot in
    // its own group. Threads cannot leave their workspace; the cloud header
    // shares the local-workspace group and persists as the `cloud` sentinel.
    let order_api = desktop.clone();
    app.on_move_row(move |index, travel| {
        let Some(app) = weak.upgrade() else { return };
        let rows_model = app.get_sidebar_rows();
        let count = rows_model.row_count();
        let Some(from) = usize::try_from(index).ok().filter(|&i| i < count) else {
            return;
        };
        let specs: Vec<RowSpec> = (0..count)
            .filter_map(|i| rows_model.row_data(i).map(row_spec))
            .collect();
        if specs.len() != count
            || !matches!(specs[from].kind, 0 | 1 | 2)
            || specs[from].id.is_empty()
        {
            return;
        }
        let metrics = app.global::<SidebarMetrics>();
        let thread_px = metrics.get_thread_height();
        let group_px = metrics.get_group_height();
        let Some(plan) = plan_drag(&specs, from, travel as f32, thread_px, group_px) else {
            return;
        };
        if plan.from_pos == plan.to_pos {
            return;
        }
        let mut next: Vec<String> = plan.members.iter().map(|&i| specs[i].id.clone()).collect();
        reposition(&mut next, plan.from_pos, plan.to_pos);
        let applied = if specs[from].kind == 1 {
            THREAD_ORDER.with(|cell| commit_order(cell, &next))
        } else {
            WORKSPACE_ORDER.with(|cell| commit_order(cell, &next))
        };
        if applied {
            crate::navigation_ui::project_sidebar(&app, None);
            if specs[from].kind == 0 || specs[from].kind == 2 {
                let api = order_api.clone();
                let weak = app.as_weak();
                std::thread::spawn(move || {
                    let result = api.save_workspace_order(&next);
                    let _ = weak.upgrade_in_event_loop(move |app| {
                        if let Err(error) = result {
                            app.set_status(format!("无法保存工作区顺序：{error}").into());
                        }
                    });
                });
            } else {
                let ids: Vec<String> = THREAD_ORDER.with(|slot| {
                    slot.borrow()
                        .iter()
                        .filter(|id| {
                            app.get_conversations()
                                .iter()
                                .any(|row| row.id == id.as_str())
                        })
                        .take(100)
                        .cloned()
                        .collect()
                });
                THREAD_ORDER.with(|slot| *slot.borrow_mut() = ids.clone());
                let api = order_api.clone();
                let weak = app.as_weak();
                std::thread::spawn(move || {
                    let result = api.save_thread_order(&ids);
                    let _ = weak.upgrade_in_event_loop(move |app| {
                        if let Err(error) = result {
                            app.set_status(format!("无法保存线程顺序：{error}").into());
                        }
                    });
                });
            }
        }
    });
    let weak = app.as_weak();
    let api = desktop.clone();
    // 0 = new thread, 1 = edit, 2 = reveal in file manager, 3 = delete.
    app.on_workspace_menu(move |workspace, action| {
        let Some(app) = weak.upgrade() else { return };
        let Some(card) = app.get_workspaces().row_data(workspace as usize) else {
            return;
        };
        match action {
            0 => {
                crate::cloud_threads::leave(&app);
                focus_workspace_of(&app, api.clone(), Some(card.workspace_id.as_str()));
                app.invoke_new_thread();
            }
            1 => crate::workspace_ui::open_edit(&app, workspace as usize),
            2 => {
                let root = card.root_path.to_string();
                let api = api.clone();
                let weak = weak.clone();
                std::thread::spawn(move || {
                    let result = api.open_workspace_resource(&root, "");
                    let _ = weak.upgrade_in_event_loop(move |app| {
                        if let Err(error) = result {
                            app.set_status(format!("无法打开文件夹：{error}").into());
                        }
                    });
                });
            }
            3 => crate::workspace_ui::open_delete(&app, workspace as usize),
            _ => {}
        }
    });
    let weak = app.as_weak();
    let api = desktop.clone();
    app.on_rename_thread(move |index, title| {
        let Some(app) = weak.upgrade() else { return };
        let Some(row) = app.get_conversations().row_data(index as usize) else {
            return;
        };
        let id = row.id.to_string();
        let api = api.clone();
        let weak = weak.clone();
        std::thread::spawn(move || {
            let result = api.rename_session(&id, &title);
            let _ = weak.upgrade_in_event_loop(move |app| {
                if let Err(error) = result {
                    app.set_status(format!("无法重命名会话：{error}").into());
                }
                app.invoke_refresh_chat();
            });
        });
    });
    let weak = app.as_weak();
    let api = desktop.clone();
    app.on_force_terminate_thread(move |id| {
        let Some(_app) = weak.upgrade() else { return };
        let id = id.trim().to_string();
        if id.is_empty() {
            return;
        }
        let api = api.clone();
        let weak = weak.clone();
        std::thread::spawn(move || {
            let result = api.force_terminate_session(&id);
            let _ = weak.upgrade_in_event_loop(move |app| {
                if let Err(error) = result {
                    crate::feedback::failure(&app, format!("无法强制终止线程：{error}"));
                    return;
                }
                let conversations = app.get_conversations();
                for (index, row) in conversations.iter().enumerate() {
                    if row.id != id {
                        continue;
                    }
                    let mut row = row;
                    row.locked = false;
                    row.runtime_status = "cancelled".into();
                    row.runtime_phase = crate::runtime_phase::Phase::Stopped.code();
                    row.runtime_ended_at = crate::native_chat::settled_now() as f32;
                    conversations.set_row_data(index, row);
                    break;
                }
                rebuild_rows(&app);
                app.invoke_refresh_chat();
                crate::feedback::success(
                    &app,
                    "工作线程已强制终止，可重新打开",
                    "Thread stopped; it can be reopened",
                );
            });
        });
    });
    let weak = app.as_weak();
    let api = desktop.clone();
    app.on_archive_thread(move |index| {
        let Some(app) = weak.upgrade() else {
            return;
        };
        let id = index.trim().to_string();
        if id.is_empty() {
            return;
        }
        // The row leaves the tree immediately; the transaction runs on a
        // worker. Waiting for the background write and the catalogue re-read
        // before redrawing made the click look ignored on a slow disk.
        hide_archiving(&app, std::slice::from_ref(&id));
        let api = api.clone();
        let weak = weak.clone();
        std::thread::spawn(move || {
            let result = api.archive_session(&id);
            let _ = weak.upgrade_in_event_loop(move |app| {
                if let Err(error) = result {
                    // Archiving was refused (still running, owned elsewhere):
                    // the thread is still there, so its row comes back and the
                    // toast says why instead of the row vanishing silently.
                    restore_archiving(&app, std::slice::from_ref(&id));
                    crate::feedback::failure(&app, format!("无法归档会话：{error}"));
                    return;
                }
                // A tick on the archived thread must not survive into the
                // selection set.
                THREAD_SELECTION.with(|slot| {
                    slot.borrow_mut().remove(id.as_str());
                });
                // Decide from the state that exists *now*, rather than from
                // the click-time snapshot. The user may have opened another
                // thread while the archive transaction was on disk.
                finish_archive(&app, std::slice::from_ref(&id));
                // The row disappearing is the state change; the toast names it,
                // because a thread can also vanish from an automatic refresh.
                crate::feedback::success(&app, "工作线程已归档", "Thread archived");
            });
        });
    });
    // Multi-select (web alignment): the tree reports intent, this module owns
    // the checked set, the mode flag and the counts. Toggles re-project so a
    // concurrent status refresh can never resurrect a stale box.
    let weak = app.as_weak();
    app.on_sidebar_begin_selection(move || {
        let Some(app) = weak.upgrade() else { return };
        app.set_sidebar_selection_mode(true);
        crate::navigation_ui::project_sidebar(&app, None);
    });
    let weak = app.as_weak();
    app.on_sidebar_exit_selection(move || {
        let Some(app) = weak.upgrade() else { return };
        THREAD_SELECTION.with(|slot| slot.borrow_mut().clear());
        app.set_sidebar_selection_mode(false);
        app.set_sidebar_selected_count(0);
        crate::navigation_ui::project_sidebar(&app, None);
    });
    let weak = app.as_weak();
    app.on_sidebar_toggle_selection(move |index| {
        let Some(app) = weak.upgrade() else { return };
        let Some(conv) = app.get_conversations().row_data(index as usize) else {
            return;
        };
        let id = conv.id.to_string();
        let count = THREAD_SELECTION.with(|slot| {
            let mut selection = slot.borrow_mut();
            if !selection.remove(id.as_str()) {
                selection.insert(id);
            }
            selection.len() as i32
        });
        app.set_sidebar_selected_count(count);
        crate::navigation_ui::project_sidebar(&app, None);
    });
    let weak = app.as_weak();
    app.on_sidebar_select_all(move || {
        let Some(app) = weak.upgrade() else { return };
        // Only rows the archive gate allows take part, as on the web.
        let archivable: Vec<String> = app
            .get_sidebar_rows()
            .iter()
            .filter(|row| row.kind == 1 && row.archivable)
            .map(|row| row.thread_id.to_string())
            .collect();
        let all_selected = !archivable.is_empty()
            && THREAD_SELECTION.with(|slot| {
                let selection = slot.borrow();
                archivable.iter().all(|id| selection.contains(id))
            });
        let count = THREAD_SELECTION.with(|slot| {
            let mut selection = slot.borrow_mut();
            if all_selected {
                for id in &archivable {
                    selection.remove(id);
                }
            } else {
                for id in &archivable {
                    selection.insert(id.clone());
                }
            }
            selection.len() as i32
        });
        app.set_sidebar_selected_count(count);
        crate::navigation_ui::project_sidebar(&app, None);
    });
    let weak = app.as_weak();
    let api = desktop.clone();
    app.on_sidebar_archive_selected(move || {
        let Some(app) = weak.upgrade() else {
            return;
        };
        let ids: Vec<String> =
            THREAD_SELECTION.with(|slot| slot.borrow().iter().cloned().collect());
        if ids.is_empty() {
            return;
        }
        // Same immediate effect as the single-row action: the checked rows
        // leave the tree while the transactions run.
        hide_archiving(&app, &ids);
        let api = api.clone();
        let weak = weak.clone();
        std::thread::spawn(move || {
            let mut archived = 0usize;
            let mut failed_ids: Vec<String> = Vec::new();
            let mut archived_ids = HashSet::new();
            let mut first_error: Option<String> = None;
            for id in &ids {
                match api.archive_session(id) {
                    Ok(()) => {
                        archived += 1;
                        archived_ids.insert(id.clone());
                    }
                    Err(error) => {
                        failed_ids.push(id.clone());
                        if first_error.is_none() {
                            first_error = Some(format!("{error}"));
                        }
                    }
                }
            }
            let _ = weak.upgrade_in_event_loop(move |app| {
                THREAD_SELECTION.with(|slot| slot.borrow_mut().clear());
                app.set_sidebar_selection_mode(false);
                app.set_sidebar_selected_count(0);
                if !failed_ids.is_empty() {
                    restore_archiving(&app, &failed_ids);
                }
                if let Some(error) = first_error {
                    crate::feedback::failure(
                        &app,
                        format!("已归档 {archived} 个线程，其余失败：{error}"),
                    );
                } else {
                    crate::feedback::success(
                        &app,
                        &format!("已归档 {archived} 个线程"),
                        &format!("{archived} threads archived"),
                    );
                }
                // A newer user selection wins over the old multi-select
                // batch. Only clear the session that was actually archived.
                let archived_ids: Vec<String> = archived_ids.into_iter().collect();
                finish_archive(&app, &archived_ids);
            });
        });
    });
    let weak = app.as_weak();
    let api = desktop.clone();
    app.on_open_workspace_folder(move |root| {
        let api = api.clone();
        let weak = weak.clone();
        std::thread::spawn(move || {
            let result = api.open_workspace_resource(root.as_str(), "");
            let _ = weak.upgrade_in_event_loop(move |app| {
                if let Err(error) = result {
                    app.set_status(format!("无法打开文件夹：{error}").into());
                }
            });
        });
    });
    // §8.2: the composer's more-menu opens the active workspace folder. It
    // reuses the same facade call and off-thread shape as the sidebar action.
    let weak = app.as_weak();
    let api = desktop.clone();
    app.on_open_active_workspace(move || {
        let Some(app) = weak.upgrade() else { return };
        let root = app.get_active_workspace_root().to_string();
        if root.is_empty() {
            return;
        }
        let api = api.clone();
        let weak = weak.clone();
        std::thread::spawn(move || {
            let result = api.open_workspace_resource(root.as_str(), "");
            let _ = weak.upgrade_in_event_loop(move |app| {
                if let Err(error) = result {
                    app.set_status(format!("无法打开文件夹：{error}").into());
                }
            });
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn thread_row(id: &str, status: &str) -> SidebarRow {
        SidebarRow {
            kind: 1,
            workspace_id: "w1".into(),
            name: "".into(),
            icon: "".into(),
            color: "".into(),
            thread_count: 0,
            expanded: false,
            selected: false,
            thread_id: id.into(),
            title: id.into(),
            status: status.into(),
            phase: crate::runtime_phase::Phase::of(status).code(),
            ended_at: 0.0,
            visited: false,
            active: false,
            payload: 0,
            origin: "".into(),
            archivable: true,
            locked: false,
            checked: false,
            path: "".into(),
            hint: "".into(),
            group_top: 0.0,
            group_end: 0.0,
        }
    }

    /// A settle mark is news only until it has been looked at. Opening the
    /// thread retires the mark on screen, and a later completion of the same
    /// thread is news again — that is what keeps the green check from either
    /// vanishing immediately or sticking forever.
    #[test]
    fn a_settle_mark_retires_once_seen_and_returns_on_the_next_settle() {
        let id = "fixture-thread";
        assert!(!seen_settle(id, 1_800_000_000.0), "nothing seen yet");

        SEEN_SETTLES.with(|slot| {
            let mut seen = slot.borrow_mut();
            seen.insert(id.to_string(), 1_800_000_000.0);
        });
        assert!(
            seen_settle(id, 1_800_000_000.0),
            "the same mark is old news"
        );
        assert!(
            !seen_settle(id, 1_800_000_100.0),
            "a newer settle is a new completion"
        );
        assert!(!seen_settle(id, 0.0), "a live row carries no mark");
        assert!(!seen_settle("another-thread", 1_800_000_000.0));
        SEEN_SETTLES.with(|slot| slot.borrow_mut().remove(id));
    }

    /// A thread opened before its settle time is known still counts as looked
    /// at: the mark that lands a moment later (history read, poll) must not
    /// flash a green check the user is already staring at. That visit is spent
    /// on the first mark, so the next completion is news again.
    #[test]
    fn opening_a_thread_before_its_mark_is_known_still_retires_that_mark() {
        let id = "fixture-early-visit";
        SEEN_SETTLES.with(|slot| {
            slot.borrow_mut().insert(id.to_string(), UNKNOWN_SETTLE);
        });
        assert!(
            seen_settle(id, 1_800_000_000.0),
            "a mark landing after the visit is not news"
        );
        assert!(
            !seen_settle(id, 1_800_000_100.0),
            "a later settle is news again"
        );
        SEEN_SETTLES.with(|slot| slot.borrow_mut().remove(id));
    }

    /// The status patch must re-derive `visited` from the settle time it
    /// writes, otherwise a fresh completion would inherit the previous visit
    /// and never show up.
    #[test]
    fn patching_a_fresh_settle_clears_the_seen_state() {
        let id = "fixture-patch";
        SEEN_SETTLES.with(|slot| {
            slot.borrow_mut().insert(id.to_string(), 1_800_000_000.0);
        });
        let rows = ModelRc::new(VecModel::from(vec![thread_row(id, "请求中")]));
        let done = crate::runtime_phase::Phase::of("任务完成");
        assert!(patch_thread_status(
            &rows,
            id,
            "任务完成",
            done,
            1_800_000_500.0,
            false
        ));
        let row = rows.row_data(0).unwrap();
        assert!(!row.visited, "a newer settle is unseen");
        assert!(patch_thread_status(&rows, id, "任务完成", done, 1_800_000_500.0, false) == false);
        SEEN_SETTLES.with(|slot| slot.borrow_mut().remove(id));
    }

    /// A live thread cannot be archived, whoever asks: the façade rejects it
    /// too. Settled and idle threads stay archivable, and another instance's
    /// lease always wins.
    #[test]
    fn only_settled_threads_without_a_foreign_lease_are_archivable() {
        for live in [
            "请求中",
            "正在生成…",
            "正在排队",
            "等待用户输入",
            "running",
            "queued",
        ] {
            assert!(!thread_archivable(live, false), "{live} still owes work");
        }
        for settled in ["", "idle", "任务完成", "已停止", "执行失败"] {
            assert!(thread_archivable(settled, false), "{settled} is settled");
        }
        assert!(!thread_archivable("", true));
    }

    /// The sidebar tree snapshots the conversation list, so a live status
    /// transition is patched into the one matching tree row: the marker moves
    /// immediately instead of waiting for the next catalogue rebuild.
    #[test]
    fn status_patch_rewrites_only_the_matching_thread_row() {
        let rows = ModelRc::new(VecModel::from(vec![
            thread_row("a", "idle"),
            thread_row("b", "任务完成"),
            SidebarRow {
                kind: 3,
                ..thread_row("a", "idle")
            },
        ]));
        let running = crate::runtime_phase::Phase::Running;
        assert!(patch_thread_status(
            &rows,
            "a",
            "正在生成…",
            running,
            0.0,
            false
        ));
        assert_eq!(rows.row_data(0).unwrap().status, "正在生成…");
        assert_eq!(rows.row_data(0).unwrap().phase, running.code());
        assert_eq!(rows.row_data(1).unwrap().status, "任务完成");
        // Cloud rows carry their own status pipeline and stay untouched.
        assert_eq!(rows.row_data(2).unwrap().status, "idle");
        // A repeated or unknown update changes nothing and reports so.
        assert!(!patch_thread_status(
            &rows,
            "a",
            "正在生成…",
            running,
            0.0,
            false
        ));
        assert!(!patch_thread_status(
            &rows,
            "gone",
            "正在生成…",
            running,
            0.0,
            false
        ));
        // A settle stamps the row with when it happened, so the view can keep
        // the mark until the user has seen it.
        let done = crate::runtime_phase::Phase::Done;
        assert!(patch_thread_status(
            &rows,
            "a",
            "任务完成",
            done,
            1_800_000_000.0,
            false
        ));
        assert_eq!(rows.row_data(0).unwrap().phase, done.code());
        assert_eq!(rows.row_data(0).unwrap().ended_at, 1_800_000_000.0);
        assert!(!patch_thread_status(
            &rows,
            "a",
            "任务完成",
            done,
            1_800_000_000.0,
            false
        ));
    }

    /// The archive affordance follows the patched status, not the last full
    /// tree projection: a finished turn that still owns background work reads
    /// as running and must disable archiving until that work ends.
    #[test]
    fn a_background_running_thread_disables_archiving_until_it_settles() {
        let id = "fixture-background-patch";
        let rows = ModelRc::new(VecModel::from(vec![thread_row(id, "任务完成")]));
        assert!(rows.row_data(0).unwrap().archivable);
        let running = crate::runtime_phase::Phase::Running;
        assert!(patch_thread_status(
            &rows,
            id,
            "后台运行中",
            running,
            0.0,
            false
        ));
        assert!(!rows.row_data(0).unwrap().archivable);
        let done = crate::runtime_phase::Phase::Done;
        assert!(patch_thread_status(
            &rows,
            id,
            "任务完成",
            done,
            1_800_000_600.0,
            false
        ));
        assert!(rows.row_data(0).unwrap().archivable);
        // Another instance's lease still wins over a settled row.
        assert!(patch_thread_status(
            &rows,
            id,
            "任务完成",
            done,
            1_800_000_700.0,
            true
        ));
        assert!(!rows.row_data(0).unwrap().archivable);
        SEEN_SETTLES.with(|slot| slot.borrow_mut().remove(id));
    }

    /// The diff commit lands the rebuilt tree in the model instance itself:
    /// every projection must converge to exactly `rows`, because the tree's
    /// scroll anchor only survives while the model is never replaced.
    #[test]
    fn row_diff_converges_to_the_projected_tree() {
        let mut current = vec![thread_row("a", "idle"), thread_row("b", "idle")];
        let model = VecModel::from(current.clone());
        // An identical rebuild changes nothing observable.
        apply_row_diff(&model, current.clone());
        assert_eq!(model.row_count(), 2);
        assert_eq!(model.row_data(1), Some(thread_row("b", "idle")));
        // A selection flips rows in place.
        current[1].active = true;
        apply_row_diff(&model, current.clone());
        assert!(model.row_data(1).unwrap().active);
        // Expanding a workspace inserts a run of rows after its header.
        current.insert(1, thread_row("c", "idle"));
        current.push(thread_row("d", "idle"));
        apply_row_diff(&model, current.clone());
        assert_eq!(model.row_count(), 4);
        assert_eq!(model.row_data(1), Some(thread_row("c", "idle")));
        assert_eq!(model.row_data(3), Some(thread_row("d", "idle")));
        // Collapsing drops the middle run and shrinks the tail.
        current.remove(1);
        current.truncate(3);
        apply_row_diff(&model, current.clone());
        assert_eq!(model.row_count(), 3);
        let ids: Vec<String> = (0..model.row_count())
            .map(|i| model.row_data(i).unwrap().thread_id.into())
            .collect();
        assert_eq!(ids, ["a", "b", "d"]);
        // A full swap (device switch) still converges.
        let swapped = vec![
            thread_row("x", "idle"),
            thread_row("y", "idle"),
            thread_row("z", "idle"),
        ];
        apply_row_diff(&model, swapped.clone());
        let ids: Vec<String> = (0..model.row_count())
            .map(|i| model.row_data(i).unwrap().thread_id.into())
            .collect();
        assert_eq!(ids, ["x", "y", "z"]);
    }

    #[test]
    fn refreshed_workspace_selection_keeps_the_stable_id() {
        let ids = ["workspace-a", "workspace-b", "workspace-c"].map(str::to_string);
        assert_eq!(
            refreshed_workspace_selection(Some("workspace-b"), &ids, false),
            1
        );
    }

    #[test]
    fn refreshed_workspace_selection_never_maps_an_invalid_choice_to_the_tail() {
        let ids = ["workspace-a", "workspace-b", "workspace-c"].map(str::to_string);
        assert_eq!(refreshed_workspace_selection(Some("gone"), &ids, false), 0);
        assert_eq!(refreshed_workspace_selection(None, &ids, true), -1);
        assert_eq!(refreshed_workspace_selection(None, &[], false), -1);
    }

    /// Each workspace header owns its disclosure: opening one leaves the
    /// others open, and a second click folds only that group. Entering or
    /// focusing a workspace reveals it without folding anything else.
    #[test]
    fn workspace_headers_toggle_independently() {
        let expanded = |id: &str| EXPANDED.with(|slot| slot.borrow().contains(id));
        EXPANDED.with(|slot| slot.borrow_mut().clear());
        toggle_workspace("workspace-a");
        assert!(expanded("workspace-a"));
        toggle_workspace("workspace-b");
        assert!(expanded("workspace-a"));
        assert!(expanded("workspace-b"));
        toggle_workspace("workspace-a");
        assert!(!expanded("workspace-a"));
        assert!(expanded("workspace-b"));
        expand_workspace("workspace-a");
        assert!(expanded("workspace-a"));
        toggle_workspace("cloud");
        assert!(expanded("cloud"));
        assert!(expanded("workspace-a"));
        assert!(expanded("workspace-b"));
        EXPANDED.with(|slot| slot.borrow_mut().clear());
    }

    #[test]
    fn agent_key_normalizes_legacy_ids() {
        assert_eq!(agent_key(Some("default")), agent_key(None));
        assert_eq!(agent_key(Some("__default__")), "__default__");
        assert_eq!(agent_key(Some("custom")), "custom");
    }

    fn header(id: &str) -> RowSpec {
        RowSpec {
            kind: 0,
            bucket: String::new(),
            id: id.to_string(),
        }
    }

    fn cloud_header() -> RowSpec {
        RowSpec {
            kind: 2,
            bucket: String::new(),
            id: "cloud".to_string(),
        }
    }

    fn thread(id: &str, workspace: &str) -> RowSpec {
        RowSpec {
            kind: 1,
            bucket: workspace.to_string(),
            id: id.to_string(),
        }
    }

    /// The group's sequence after a drag that travelled `dy` px from the top of
    /// the grabbed row's cell, or the untouched sequence when it lands back on
    /// its own slot.
    fn dragged(rows: &[RowSpec], from: usize, dy: f32) -> String {
        let plan = plan_drag(rows, from, dy, 28.0, 34.0).expect("the row is in a group");
        let mut ids: Vec<String> = plan.members.iter().map(|&i| rows[i].id.clone()).collect();
        reposition(&mut ids, plan.from_pos, plan.to_pos);
        ids.join(">")
    }

    fn tree() -> Vec<RowSpec> {
        vec![
            header("w1"),
            thread("a", "w1"),
            thread("b", "w1"),
            thread("c", "w1"),
            header("w2"),
            thread("d", "w2"),
        ]
    }

    #[test]
    fn drag_crosses_several_rows_at_once() {
        let rows = tree();
        // One row down: 42px is the lower half of `b`.
        assert_eq!(dragged(&rows, 1, 42.0), "b>a>c");
        // Two rows down: 80px is the lower half of `c`.
        assert_eq!(dragged(&rows, 1, 80.0), "b>c>a");
        // Two rows up from the bottom of the group.
        assert_eq!(dragged(&rows, 3, -56.0), "c>a>b");
    }

    #[test]
    fn drag_inside_the_own_cell_changes_nothing() {
        let rows = tree();
        assert_eq!(dragged(&rows, 1, 8.0), "a>b>c");
        assert_eq!(dragged(&rows, 1, 20.0), "a>b>c");
    }

    #[test]
    fn thread_drag_clamps_at_the_workspace_bounds() {
        let rows = tree();
        // Far below the group: still the last thread of w1, never past the w2
        // header and never into w2's own threads.
        assert_eq!(dragged(&rows, 1, 4000.0), "b>c>a");
        // Far above it: the w1 header keeps its place in front.
        assert_eq!(dragged(&rows, 3, -4000.0), "c>a>b");
    }

    #[test]
    fn workspace_drag_walks_over_the_thread_rows_it_hovers() {
        let rows = tree();
        // 120px is the upper half of the w2 header: w1 stays in front.
        assert_eq!(dragged(&rows, 0, 120.0), "w1>w2");
        // 140px is its lower half: the two headers trade places.
        assert_eq!(dragged(&rows, 0, 140.0), "w2>w1");
    }

    #[test]
    fn cloud_header_reorders_with_local_workspace_headers() {
        let rows = vec![
            cloud_header(),
            header("w1"),
            thread("a", "w1"),
            header("w2"),
        ];
        assert_eq!(dragged(&rows, 0, 60.0), "w1>cloud>w2");
        assert_eq!(dragged(&rows, 3, -4000.0), "w2>cloud>w1");
    }

    #[test]
    fn slot_walk_uses_each_rows_own_pitch() {
        let rows = tree();
        // Below the threads the header still costs its own 34px, so 115px is
        // inside it; a uniform 28px pitch would read the same pointer as `d`.
        assert_eq!(row_slot(&rows, 1, 115.0, 28.0, 34.0), (4, true));
        // The midline of that header above the first thread sits at 17px, not
        // at 14px.
        assert_eq!(row_slot(&rows, 1, -15.0, 28.0, 34.0), (0, true));
        assert_eq!(row_slot(&rows, 1, -20.0, 28.0, 34.0), (0, false));
        // Between threads it is the 28px pitch that decides the half.
        assert_eq!(row_slot(&rows, 3, -27.0, 28.0, 34.0), (2, false));
        assert_eq!(row_slot(&rows, 3, -13.0, 28.0, 34.0), (2, true));
        // Past the last row the drop stays on the tail.
        assert_eq!(row_slot(&rows, 4, 4000.0, 28.0, 34.0), (5, true));
    }

    #[test]
    fn group_order_rewrites_only_the_group() {
        let mut order = vec!["a", "other", "b", "c"]
            .iter()
            .map(|id| id.to_string())
            .collect::<Vec<String>>();
        let next = ["c", "a", "b"]
            .iter()
            .map(|id| id.to_string())
            .collect::<Vec<String>>();
        assert!(reorder_in_order(&mut order, &next));
        assert_eq!(order, vec!["c", "other", "a", "b"]);

        // An id the manual list has never seen joins the tail and still lands
        // where the drag put it.
        let mut order = vec!["a".to_string(), "b".to_string()];
        let next = ["b", "a", "new"]
            .iter()
            .map(|id| id.to_string())
            .collect::<Vec<String>>();
        assert!(reorder_in_order(&mut order, &next));
        assert_eq!(order, vec!["b", "a", "new"]);

        // A list that cannot host the whole sequence is left alone.
        let mut order = vec!["a".to_string(), "a".to_string()];
        let next = ["a".to_string(), "b".to_string()];
        assert!(!reorder_in_order(&mut order, &next));
        assert_eq!(order, vec!["a", "a", "b"]);
    }

    /// Clicking an empty workspace starts its first thread; a workspace that
    /// still owns a thread only discloses its tree, and a counter snapshot the
    /// catalogue already contradicts never counts as empty.
    #[test]
    fn only_a_workspace_without_threads_autostarts_one() {
        assert!(workspace_is_empty(0, false));
        assert!(
            !workspace_is_empty(3, false),
            "the counter says it has threads"
        );
        assert!(
            !workspace_is_empty(0, true),
            "a visible row contradicts the counter"
        );
    }
}
