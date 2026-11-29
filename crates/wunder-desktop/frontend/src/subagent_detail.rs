//! Subagent detail dialog: the child thread rendered by the same timeline
//! projection the main chat uses. Opening a dock row resolves the child's own
//! turns through `load_chat_turns`, projects them with `project_history`, and
//! hands the rows to the dialog's `TimelineView` — one rendering path, no
//! parallel one. While the dialog is open a bounded timer refreshes the rows
//! and the header card, so a streaming child keeps the live tail moving.
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;
use wunder_desktop::{NativeChatTurn, NativeDesktop};

/// Refresh cadence while the dialog is open. The reload is paged and bounded,
/// so the cadence only decides latency, never the cost shape.
const REFRESH_INTERVAL: Duration = Duration::from_millis(1500);
/// One header line of task text; longer briefs elide instead of overflowing.
const TASK_MAX_CHARS: usize = 220;

struct State {
    /// The child thread the dialog shows.
    child: String,
    /// The parent thread the dock row belongs to; the header and interrupt
    /// resolve through it.
    parent: String,
    model: Rc<VecModel<crate::TimelineRow>>,
    generation: u64,
    snapshot: Option<Arc<Vec<NativeChatTurn>>>,
    cursor: Option<i64>,
    clock: slint::Timer,
}

pub fn install(app: &crate::MainWindow, api: Arc<NativeDesktop>) {
    let state = Rc::new(RefCell::new(State {
        child: String::new(),
        parent: String::new(),
        model: Rc::new(VecModel::default()),
        generation: 0,
        snapshot: None,
        cursor: None,
        clock: slint::Timer::default(),
    }));
    app.set_subagent_rows(ModelRc::from(state.borrow().model.clone()));
    let weak = app.as_weak();

    // A dock row opens the dialog on the child thread it carries.
    let (open_weak, open_state, open_api) = (weak.clone(), state.clone(), api.clone());
    app.on_dock_open_subagent(move |child| {
        let child = child.trim().to_string();
        if child.is_empty() {
            return;
        }
        let Some(app) = open_weak.upgrade() else {
            return;
        };
        let parent = app.get_active_session_id().to_string();
        app.set_process_child_session(child.as_str().into());
        {
            let mut current = open_state.borrow_mut();
            current.clock.stop();
            current.generation = current.generation.wrapping_add(1);
            current.snapshot = None;
            current.cursor = None;
            current.child = child.clone();
            current.parent = parent.clone();
            current.model.clear();
        }
        app.set_subagent_title("".into());
        app.set_subagent_model("".into());
        app.set_subagent_task("".into());
        app.set_subagent_metrics("".into());
        app.set_subagent_status_kind(crate::timeline::STATUS_RUNNING);
        app.set_subagent_running(true);
        app.set_subagent_stoppable(false);
        app.set_subagent_loading(true);
        app.set_subagent_failed(false);
        app.set_subagent_open(true);
        // The refresh clock applies every snapshot; one immediate pass keeps
        // the header from waiting a full interval.
        let mut tick = refresh_tick(open_weak.clone(), open_state.clone(), open_api.clone());
        tick();
        open_state
            .borrow_mut()
            .clock
            .start(slint::TimerMode::Repeated, REFRESH_INTERVAL, tick);
    });

    // Interrupt from the dock or dialog header. Both act on the active parent
    // thread; the dock and dialog refresh their own projections afterwards.
    let stop_api = api.clone();
    let stop = move |app: &crate::MainWindow, child: String| {
        let parent = app.get_active_session_id().trim().to_string();
        if child.is_empty() || parent.is_empty() {
            return;
        }
        let backend = stop_api.clone();
        let weak = app.as_weak();
        std::thread::spawn(move || {
            if let Err(error) = backend.subagent_control(&parent, "interrupt", &child) {
                let _ = weak.upgrade_in_event_loop(move |app| {
                    app.set_status(format!("中断子智能体失败：{error}").into());
                });
            }
        });
    };
    let (dock_weak, dock_stop) = (weak.clone(), stop.clone());
    app.on_dock_stop_subagent(move |child| {
        let Some(app) = dock_weak.upgrade() else {
            return;
        };
        dock_stop(&app, child.trim().to_string());
    });
    let (head_weak, head_stop, head_state) = (weak.clone(), stop.clone(), state.clone());
    app.on_subagent_interrupt(move || {
        let Some(app) = head_weak.upgrade() else {
            return;
        };
        let child = head_state.borrow().child.clone();
        head_stop(&app, child);
    });

    let close_weak = weak.clone();
    let close_state = state.clone();
    app.on_subagent_close(move || {
        let Some(app) = close_weak.upgrade() else {
            return;
        };
        app.set_subagent_open(false);
        let mut current = close_state.borrow_mut();
        current.clock.stop();
        current.generation = current.generation.wrapping_add(1);
        current.snapshot = None;
        current.cursor = None;
        current.model.clear();
    });

    // Fold toggles patch the dialog's own model in place, the same rule the
    // main timeline's reducer applies to its rows.
    let model = state.borrow().model.clone();
    app.on_subagent_toggle(move |payload| {
        if payload < 0 {
            crate::chat_process::toggle_entry(model.as_ref(), payload);
            return;
        }
        let Ok(payload) = usize::try_from(payload) else {
            return;
        };
        let Some(row) = model.row_data(payload) else {
            return;
        };
        if row.kind == crate::timeline::KIND_PROCESS {
            let open = !row.open;
            for index in 0..model.row_count() {
                let Some(mut target) = model.row_data(index) else {
                    continue;
                };
                if target.process_idx != row.process_idx {
                    continue;
                }
                if target.kind == crate::timeline::KIND_PROCESS {
                    target.open = open;
                }
                target.process_open = open;
                model.set_row_data(index, target);
            }
            return;
        }
        if row.kind == crate::timeline::KIND_GROUP {
            let open = !row.open;
            let group = row.group_idx;
            for index in 0..model.row_count() {
                let Some(mut target) = model.row_data(index) else {
                    continue;
                };
                if target.group_idx != group {
                    continue;
                }
                if target.kind == crate::timeline::KIND_GROUP {
                    target.open = open;
                }
                target.group_open = open;
                model.set_row_data(index, target);
            }
            return;
        }
        let mut row = row;
        row.open = !row.open;
        crate::timeline_text::sync_process_child(&model, &row);
        model.set_row_data(payload, row);
    });

    let open_weak = weak.clone();
    app.on_subagent_open_resource(move |resource| {
        let Some(app) = open_weak.upgrade() else {
            return;
        };
        let resource = resource.to_string();
        if resource.is_empty() {
            return;
        }
        app.invoke_open_file_native(resource.into());
    });
}

/// One refresh pass: reload the header card and the child's turns off the UI
/// thread, then apply whichever arrived. Runs on the clock while the dialog is
/// open and once right after opening.
fn refresh_tick(
    weak: slint::Weak<crate::MainWindow>,
    state: Rc<RefCell<State>>,
    api: Arc<NativeDesktop>,
) -> impl FnMut() + 'static {
    let busy = Rc::new(Cell::new(false));
    move || {
        let Some(app) = weak.upgrade() else { return };
        if !app.get_subagent_open() || busy.replace(true) {
            return;
        }
        let current = state.borrow();
        let (child, parent, generation, previous, cursor) = (
            current.child.clone(),
            current.parent.clone(),
            current.generation,
            current.snapshot.clone(),
            current.cursor,
        );
        drop(current);
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let backend = api.clone();
        std::thread::spawn(move || {
            let card = backend.subagent_card(&parent, &child).ok().flatten();
            let turns = backend.load_changed_chat_turns(&child, cursor).map(|page| {
                page.map(|(cursor, turns)| {
                    let changed = (previous.as_deref() != Some(&turns)).then(|| Arc::new(turns));
                    (cursor, changed)
                })
            });
            let _ = tx.send((card, turns));
        });
        let (weak, state, busy) = (weak.clone(), state.clone(), busy.clone());
        poll(move || {
            let Some(app) = weak.upgrade() else {
                return true;
            };
            if !app.get_subagent_open() || state.borrow().generation != generation {
                return true;
            }
            let result = match rx.try_recv() {
                Ok(result) => Some(result),
                Err(std::sync::mpsc::TryRecvError::Empty) => return false,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => None,
            };
            busy.set(false);
            app.set_subagent_loading(false);
            let Some((card, turns)) = result else {
                app.set_subagent_failed(true);
                return true;
            };
            if let Some(card) = card {
                apply_card(&app, &card);
            }
            app.set_subagent_failed(turns.is_err());
            if let Ok(Some((cursor, turns))) = turns {
                let mut current = state.borrow_mut();
                current.cursor = Some(cursor);
                let Some(turns) = turns else { return true };
                let rows = crate::native_chat::project_history(&turns);
                reconcile(&current.model, rows);
                if let Some(turn) = turns.iter().find(|turn| !turn.user.text.is_empty()) {
                    app.set_subagent_task(single_line_task(&turn.user.text).into());
                }
                current.snapshot = Some(turns);
            }
            true
        });
    }
}

/// Keep the scroll column and its nested block models alive across snapshots.
/// Replace changed slots, append new rows, and only remove a surplus tail.
/// A VecModel reset briefly tears down every delegate (and its scroll anchor).
fn reconcile(model: &VecModel<crate::TimelineRow>, mut rows: Vec<crate::TimelineRow>) {
    let overlap = model.row_count().min(rows.len());
    for (index, row) in rows.iter_mut().take(overlap).enumerate() {
        let Some(old) = model.row_data(index) else {
            continue;
        };
        if old.id != row.id || old.kind != row.kind {
            continue;
        }
        if old.text == row.text && old.status_kind == row.status_kind {
            // Durable user rows can still acquire an attachment without changing text.
            if row.kind != crate::timeline::KIND_USER
                || old
                    .blocks
                    .iter()
                    .map(|b| (b.image_source, b.resource_name, b.plain))
                    .eq(row
                        .blocks
                        .iter()
                        .map(|b| (b.image_source, b.resource_name, b.plain)))
            {
                row.blocks = old.blocks;
            }
            row.reasoning_blocks = old.reasoning_blocks;
        }
        if old.detail == row.detail {
            row.sections = old.sections;
            row.patch = old.patch;
        }
        if old.stats.iter().eq(row.stats.iter()) {
            row.stats = old.stats;
        }
        if row.foldable && row.kind == crate::timeline::KIND_BODY {
            row.open = old.open;
        }
    }
    crate::timeline_text::restore_folds(&mut rows, model);
    for (index, row) in rows.drain(..overlap).enumerate() {
        if model.row_data(index).as_ref() != Some(&row) {
            model.set_row_data(index, row);
        }
    }
    if !rows.is_empty() {
        model.extend(rows);
    } else {
        while model.row_count() > overlap {
            model.remove(model.row_count() - 1);
        }
    }
}

/// The header keeps the task on one line: the parent's brief is often
/// multi-line, and a wrapped block would paint over the rows beside it.
fn single_line_task(task: &str) -> String {
    let collapsed = task.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut short: String = collapsed.chars().take(TASK_MAX_CHARS).collect();
    if collapsed.chars().count() > TASK_MAX_CHARS {
        short.push('…');
    }
    short
}

/// Project one card onto the dialog header: identity, live status and the
/// bounded counter line.
fn apply_card(app: &crate::MainWindow, card: &wunder_desktop::NativeSubagentCard) {
    app.set_subagent_model(card.model.as_str().into());
    if !card.title.is_empty() {
        app.set_subagent_title(card.title.as_str().into());
    }
    let status_kind = if card.failed || matches!(card.status.as_str(), "failed" | "error") {
        crate::timeline::STATUS_FAILED
    } else if card.is_running() {
        crate::timeline::STATUS_RUNNING
    } else {
        crate::timeline::STATUS_DONE
    };
    app.set_subagent_status_kind(status_kind);
    app.set_subagent_running(status_kind == crate::timeline::STATUS_RUNNING);
    app.set_subagent_stoppable(
        card.can_terminate && status_kind == crate::timeline::STATUS_RUNNING,
    );
    let mut metrics = format!(
        "{} 次工具调用 · {} 次模型请求",
        card.tool_calls, card.model_requests
    );
    if card.context_tokens > 0 {
        metrics.push_str(&format!(" · 上下文 {} tok", card.context_tokens));
    }
    app.set_subagent_metrics(metrics.into());
}

/// Repeat a check on the UI thread until it reports done, the same cadence the
/// trajectory dialog loads its snapshot with.
fn poll(mut receive: impl FnMut() -> bool + 'static) {
    slint::Timer::single_shot(Duration::from_millis(33), move || {
        if !receive() {
            poll(receive);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_changed_tail_leaves_the_readers_open_history_and_blocks_in_place() {
        let answer = |id: &str, text: &str| crate::TimelineRow {
            kind: crate::timeline::KIND_BODY,
            id: id.into(),
            text: text.into(),
            blocks: ModelRc::new(VecModel::from(vec![crate::MdBlock::default()])),
            foldable: true,
            ..Default::default()
        };
        let mut history = answer("history", "unchanged");
        history.open = true;
        let blocks = history.blocks.clone();
        let model = VecModel::from(vec![history, answer("live", "one")]);
        reconcile(
            &model,
            vec![
                answer("history", "unchanged"),
                answer("live", "two"),
                answer("next", "three"),
            ],
        );
        assert_eq!(model.row_count(), 3);
        let first = model.row_data(0).unwrap();
        assert!(first.open);
        assert_eq!(first.blocks, blocks);
        assert_eq!(model.row_data(1).unwrap().text, "two");
        assert_eq!(model.row_data(2).unwrap().id, "next");
        reconcile(&model, vec![answer("history", "unchanged")]);
        assert_eq!(model.row_count(), 1);
        assert_eq!(model.row_data(0).unwrap().blocks, blocks);
    }

    #[test]
    fn task_line_collapses_whitespace_into_one_line() {
        assert_eq!(
            single_line_task("这是一个任务：\n1. 报告目录\n2. 统计数量"),
            "这是一个任务： 1. 报告目录 2. 统计数量"
        );
    }

    #[test]
    fn task_line_elides_instead_of_overflowing() {
        let long = "x".repeat(TASK_MAX_CHARS + 10);
        let short = single_line_task(&long);
        assert_eq!(short.chars().count(), TASK_MAX_CHARS + 1);
        assert!(short.ends_with('…'));
    }
}
