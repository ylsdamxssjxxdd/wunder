//! Projection of the engine's recorded request composition onto the context
//! window card: legend rows, the contents list, the window map and its details.
//!
//! The card reads one recorded snapshot per thread. The engine records it at
//! the request gate and rescales it to the vendor's own count once that
//! arrives, so nothing here estimates tokens; this module only turns the
//! snapshot into the rows and rectangles the card draws.
//!
//! The compaction checkpoint is not a banner and has no column of its own: it
//! is the ordinary sixth part of the same treemap, so its area stays the share
//! of the prompt it really takes. A block big enough to hold a line shows the
//! summary excerpt inside itself; a small one keeps the plain name and value,
//! and a click opens the full text.
//!
//! A row's detail shows the row's own words and lists the tool calls it made as
//! collapsed `name #N` rows. Arguments are read one call at a time, by key, and
//! only while that row is open, so a long argument never rides into the shell
//! with the overview.
use crate::{
    ContextCallRow, ContextItemRow, ContextPartRow, ContextTile, ContextTipRow, MainWindow,
};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::cell::{Cell, RefCell};
use std::sync::Arc;
use wunder_desktop::context_map::{
    call_window, fmt_k, layout, listed_items, pct, CompactionMode, CompactionView, Record, Tip,
    COMPACTION_SLOT,
};
use wunder_desktop::native::NativeContextWindow;
use wunder_desktop::NativeDesktop;
use wunder_server::context_window::{ContextCallEntry, ContextItemDetail};

/// The map box before the shell has reported its size; the first layout request
/// replaces it with the real one.
const DEFAULT_W: f64 = 880.0;
const DEFAULT_H: f64 = 232.0;
/// One call of the open detail row: its identity, its label, and the argument
/// text once it has been read. `None` means "not read yet" — never "empty".
struct CallEntry {
    kind: &'static str,
    before: slint::SharedString,
    key: String,
    name: String,
    count: i64,
    matched: bool,
    text: Option<String>,
}

thread_local! {
    /// The snapshot the card was last filled from. Filter changes re-project
    /// the rows from it instead of re-reading the workspace on every click.
    static RECORD: RefCell<Option<Record>> = const { RefCell::new(None) };
    /// Hover cards, one per tile in the same order as the tiles model.
    static TIPS: RefCell<Vec<Tip>> = const { RefCell::new(Vec::new()) };
    /// The map box the tiles were solved for; the shell reports it when the
    /// card opens or the window resizes.
    static MAP: Cell<(f64, f64)> = const { Cell::new((DEFAULT_W, DEFAULT_H)) };
    /// The calls of the row the detail dialog shows, plus which one is open.
    static CALLS: RefCell<Vec<CallEntry>> = const { RefCell::new(Vec::new()) };
    static OPEN_CALL: Cell<i32> = const { Cell::new(-1) };
    /// How many pages of calls the list has been asked to show (1-based).
    static CALL_PAGE: Cell<usize> = const { Cell::new(1) };
}

pub fn install(app: &MainWindow, desktop: Arc<NativeDesktop>) {
    let load_desktop = Arc::clone(&desktop);
    let weak = app.as_weak();
    app.on_load_context_window(move || {
        let Some(app) = weak.upgrade() else { return };
        // 用户正看着某个块的详情：这一屏先不动。新数据留在引擎里，等这次查看
        // 结束（详情关闭时会再读一次），否则图例、图块和详情会一起重排，把
        // 正在读的那一行顶掉。
        if app.get_context_detail_open() {
            return;
        }
        let session = app.get_active_session_id().to_string();
        let native = if session.trim().is_empty() {
            NativeContextWindow::default()
        } else {
            load_desktop.context_window(&session).unwrap_or_default()
        };
        // The composer's own flag catches a manual compaction that the last
        // recorded request predates; without it the card would stay silent
        // about a thread the user just compressed.
        let record = Record::from_native_with(native, app.get_context_compacted());
        project(&app, &record);
        RECORD.with(|slot| *slot.borrow_mut() = Some(record));
    });

    // The map is laid out for its real size, like the reference does in CSS
    // pixels: reporting the size again re-solves the rectangles.
    let weak = app.as_weak();
    app.on_context_map_resized(move |width, height| {
        let Some(app) = weak.upgrade() else { return };
        let width = width as f64;
        let height = height as f64;
        if width < 120.0 || height < 60.0 {
            return;
        }
        let old = MAP.with(|size| size.get());
        if (old.0 - width).abs() < 0.5 && (old.1 - height).abs() < 0.5 {
            return;
        }
        MAP.with(|size| size.set((width, height)));
        let record = RECORD.with(|slot| slot.borrow().clone());
        if let Some(record) = record {
            project_tiles(&app, &record, width, height);
            close_tip(&app);
        }
    });

    let weak = app.as_weak();
    app.on_context_tile_hover(move |index| {
        let Some(app) = weak.upgrade() else { return };
        let tip = TIPS.with(|slot| slot.borrow().get(index.max(0) as usize).cloned());
        if let Some(tip) = tip {
            show_tip(&app, &tip);
        }
    });
    let weak = app.as_weak();
    app.on_context_tile_leave(move || {
        if let Some(app) = weak.upgrade() {
            close_tip(&app);
        }
    });

    let open_desktop = Arc::clone(&desktop);
    let weak = app.as_weak();
    app.on_context_tile_open(move |index| {
        let Some(app) = weak.upgrade() else { return };
        let tip = TIPS.with(|slot| slot.borrow().get(index.max(0) as usize).cloned());
        let Some(tip) = tip else { return };
        let record = RECORD.with(|slot| slot.borrow().clone());
        let Some(record) = record else { return };
        if tip.slot == COMPACTION_SLOT {
            // The block and its legend entry open the same detail: the summary
            // when one exists, the checkpoint's own rows otherwise.
            open_compaction(&app, &record, &open_desktop);
        } else if tip.kind == "item" {
            let session = app.get_active_session_id().to_string();
            open_item_detail(
                &app,
                &open_desktop,
                &record,
                &session,
                tip.slot,
                &tip.tag,
                &tip.name,
                tip.count,
            );
        } else if tip.kind == "part" {
            open_part_detail(&app, &record, tip.slot);
        }
        close_tip(&app);
    });

    let legend_desktop = Arc::clone(&desktop);
    let weak = app.as_weak();
    app.on_context_legend_open(move |slot| {
        let Some(app) = weak.upgrade() else { return };
        let record = RECORD.with(|cell| cell.borrow().clone());
        let Some(record) = record else { return };
        if slot == COMPACTION_SLOT {
            open_compaction(&app, &record, &legend_desktop);
        } else {
            open_part_detail(&app, &record, slot);
        }
    });

    // Empty state, no recorded request: the small link opens the same detail.
    let empty_desktop = Arc::clone(&desktop);
    let weak = app.as_weak();
    app.on_context_compaction_open(move || {
        let Some(app) = weak.upgrade() else { return };
        let record = RECORD.with(|cell| cell.borrow().clone());
        let Some(record) = record else { return };
        open_compaction(&app, &record, &empty_desktop);
    });

    let text_desktop = Arc::clone(&desktop);
    let weak = app.as_weak();
    app.on_context_detail_row_toggle(move |index, slot, tag, name, count| {
        let Some(app) = weak.upgrade() else { return };
        if app.get_context_detail_row_open() == index {
            app.set_context_detail_row_open(-1);
            app.set_context_detail_row_text("".into());
            // 收起这一行，它的调用列表和参数也一起丢掉。
            clear_calls(&app);
            return;
        }
        let session = app.get_active_session_id().to_string();
        // 这一行的正文与它发起的调用一次读出。从部位里展开一行也要能点开
        // 每次调用的参数，不能只剩一段没有调用的正文。
        let detail = text_desktop
            .context_item_detail(&session, slot, &tag, &name, count as i64)
            .unwrap_or_else(|| ContextItemDetail {
                text: text_desktop
                    .context_text(&session, slot, &tag, &name, count as i64)
                    .unwrap_or_default(),
                calls: Vec::new(),
            });
        app.set_context_detail_row_open(index);
        let (calls, tail) = detail.into_chronology();
        app.set_context_detail_row_text(tail.into());
        set_calls(&app, calls);
    });

    // One call at a time: opening reads its arguments, closing drops the text
    // the shell holds so a long argument never stays on screen.
    let call_desktop = Arc::clone(&desktop);
    let weak = app.as_weak();
    app.on_context_detail_call_toggle(move |index| {
        let Some(app) = weak.upgrade() else { return };
        let index = index.max(-1) as usize;
        let has_calls = CALLS.with(|slot| index < slot.borrow().len());
        if !has_calls {
            return;
        }
        let already = OPEN_CALL.with(|open| open.get()) == index as i32;
        if already {
            // 收起时连参数一起释放：一段长参数不该留在进程里。
            CALLS.with(|slot| {
                if let Some(entry) = slot.borrow_mut().get_mut(index) {
                    entry.text = None;
                }
            });
            OPEN_CALL.with(|open| open.set(-1));
            publish_calls(&app);
            return;
        }
        // 一次只留一份参数：换开另一条之前，先释放上一条读出来的正文。
        let key = CALLS.with(|slot| {
            let mut calls = slot.borrow_mut();
            for entry in calls.iter_mut() {
                entry.text = None;
            }
            calls[index].key.clone()
        });
        // Read the arguments only now, and only for this call. A released
        // cache yields no text, and the row says so instead of inventing one.
        let session = app.get_active_session_id().to_string();
        let text = call_desktop.context_call_text(&session, &key);
        CALLS.with(|slot| {
            if let Some(entry) = slot.borrow_mut().get_mut(index) {
                entry.text = Some(text.unwrap_or_default());
            }
        });
        OPEN_CALL.with(|open| open.set(index as i32));
        publish_calls(&app);
    });

    // 一页之外还有调用：取下一页，而不是把后面的调用丢掉。
    let weak = app.as_weak();
    app.on_context_detail_calls_more(move || {
        let Some(app) = weak.upgrade() else { return };
        CALL_PAGE.with(|page| page.set(page.get() + 1));
        publish_calls(&app);
    });

    let weak = app.as_weak();
    app.on_context_detail_dismissed(move || {
        if let Some(app) = weak.upgrade() {
            clear_detail(&app);
            app.set_context_detail_open(false);
            if app.get_context_window_open() {
                app.invoke_load_context_window();
            }
        }
    });
}

fn show_tip(app: &MainWindow, tip: &Tip) {
    app.set_context_tip_open(true);
    app.set_context_tip_kind(tip.kind.as_str().into());
    app.set_context_tip_slot(tip.slot);
    app.set_context_tip_tag(tip.tag.as_str().into());
    app.set_context_tip_name(tip.name.as_str().into());
    app.set_context_tip_count(tip.count.min(i32::MAX as i64) as i32);
    app.set_context_tip_value(tip.value.as_str().into());
    app.set_context_tip_pct(tip.pct.as_str().into());
    app.set_context_tip_rows(ModelRc::new(VecModel::from(
        tip.rows
            .iter()
            .map(|row| ContextTipRow {
                tag: row.tag.as_str().into(),
                name: row.name.as_str().into(),
                count: row.count.min(i32::MAX as i64) as i32,
                value: row.value.as_str().into(),
                on: false,
            })
            .collect::<Vec<_>>(),
    )));
    app.set_context_tip_more(tip.more);
}

fn close_tip(app: &MainWindow) {
    app.set_context_tip_open(false);
}

/// A thread switch: the card closes and its last projection is dropped, so the
/// next open reflects the new thread rather than the previous one.
pub fn reset(app: &MainWindow) {
    RECORD.with(|slot| *slot.borrow_mut() = None);
    TIPS.with(|slot| slot.borrow_mut().clear());
    app.set_context_window_open(false);
    app.set_context_has_data(false);
    app.set_context_used_tokens(0);
    app.set_context_capacity_tokens(0);
    app.set_context_used_text("—".into());
    app.set_context_capacity_text("—".into());
    app.set_context_free_text("—".into());
    app.set_context_measured(false);
    app.set_context_turns(0);
    app.set_context_model_label("".into());
    clear_compaction(app);
    app.set_context_parts(ModelRc::new(VecModel::from(Vec::<ContextPartRow>::new())));
    app.set_context_tiles(ModelRc::new(VecModel::from(Vec::<ContextTile>::new())));
    close_tip(app);
    clear_detail(app);
    app.set_context_detail_open(false);
}

/// `--context-probe` only: project a fixed record onto the card through the
/// same shape the native open uses, without a runtime behind it. The map is
/// re-solved from the box it really reports, exactly as it is when a thread is
/// opened for real.
pub fn preview(app: &MainWindow, record: Record) {
    RECORD.with(|slot| *slot.borrow_mut() = Some(record.clone()));
    let weak = app.as_weak();
    app.on_context_map_resized(move |width, height| {
        let Some(app) = weak.upgrade() else { return };
        let width = width as f64;
        let height = height as f64;
        if width < 120.0 || height < 60.0 {
            return;
        }
        let old = MAP.with(|size| size.get());
        if (old.0 - width).abs() < 0.5 && (old.1 - height).abs() < 0.5 {
            return;
        }
        MAP.with(|size| size.set((width, height)));
        let record = RECORD.with(|slot| slot.borrow().clone());
        if let Some(record) = record {
            project_tiles(&app, &record, width, height);
            close_tip(&app);
        }
    });
    clear_detail(app);
    app.set_context_detail_open(false);
    project(app, &record);
    app.set_context_window_open(true);
}

fn project(app: &MainWindow, record: &Record) {
    let has_data = record.has_data();
    let window = record.window.max(0);
    let used = if has_data { record.tokens } else { 0 };
    let free = if window > 0 {
        (window - used).max(0)
    } else {
        0
    };
    let capacity_text = if window > 0 {
        fmt_k(window)
    } else {
        "—".into()
    };
    let used_text = if !has_data {
        "—".into()
    } else if record.measured {
        fmt_k(used)
    } else {
        format!("≈{}", fmt_k(used))
    };
    let free_text = if window > 0 {
        fmt_k(free)
    } else {
        "—".into()
    };

    app.set_context_has_data(has_data);
    app.set_context_used_tokens(used.min(i32::MAX as i64) as i32);
    app.set_context_capacity_tokens(window.min(i32::MAX as i64) as i32);
    app.set_context_used_text(used_text.into());
    app.set_context_capacity_text(capacity_text.into());
    app.set_context_free_text(free_text.into());
    app.set_context_measured(record.measured);
    app.set_context_turns(record.turns.min(i32::MAX as i64) as i32);
    app.set_context_model_label(record.model_label().into());
    project_compaction(app, record);
    app.set_context_parts(ModelRc::new(VecModel::from(part_rows(record))));
    let (width, height) = MAP.with(|size| size.get());
    project_tiles(app, record, width, height);
    close_tip(app);
}

/// What the compaction detail needs: from which work it was folded, and how far
/// the prompt fell. The block itself is part six of the treemap and carries its
/// own excerpt, so nothing here sizes anything.
fn project_compaction(app: &MainWindow, record: &Record) {
    let view = CompactionView::of(record);
    app.set_context_compaction_visible(view.visible);
    app.set_context_compaction_source_preview(view.source_preview.into());
    app.set_context_compaction_before_text(view.before_text.into());
    app.set_context_compaction_after_text(view.after_text.into());
}

fn clear_compaction(app: &MainWindow) {
    app.set_context_compaction_visible(false);
    app.set_context_compaction_source_preview("".into());
    app.set_context_compaction_before_text("".into());
    app.set_context_compaction_after_text("".into());
}

fn part_rows(record: &Record) -> Vec<ContextPartRow> {
    record
        .parts
        .iter()
        .map(|part| ContextPartRow {
            slot: part.slot,
            tokens: part.tokens.min(i32::MAX as i64) as i32,
            tokens_text: fmt_k(part.tokens).into(),
        })
        .collect()
}

fn project_tiles(app: &MainWindow, record: &Record, width: f64, height: f64) {
    let layout = layout(record, width, height, true);
    let tiles = layout
        .tiles
        .into_iter()
        .map(|tile| ContextTile {
            x: tile.x,
            y: tile.y,
            w: tile.w,
            h: tile.h,
            slot: tile.slot,
            kind: tile.kind.as_str().into(),
            tokens_text: tile.display_value(record).into(),
            tag: tile.tag.into(),
            name: tile.name.into(),
            count: tile.count.clamp(0, i32::MAX as i64) as i32,
            item: tile.item,
            show_name: tile.show_name,
            show_value: tile.show_value,
            note: tile.note.into(),
        })
        .collect::<Vec<_>>();
    app.set_context_tiles(ModelRc::new(VecModel::from(tiles)));
    TIPS.with(|slot| *slot.borrow_mut() = layout.tips);
}

/// The checkpoint's detail. A confirmed summary opens its whole text; a
/// continuation-only checkpoint has no summary text, so it opens the
/// checkpoint's own rows instead of an empty page. A thread that was compacted
/// before any request was recorded lands here with neither, and the dialog says
/// exactly that.
fn open_compaction(app: &MainWindow, record: &Record, desktop: &NativeDesktop) {
    let Some(block) = record.compaction.as_ref() else {
        return;
    };
    let session = app.get_active_session_id().to_string();
    if block.mode != CompactionMode::Summary || !block.openable {
        // Nothing to read: the checkpoint rows are the honest view when the
        // request carries them.
        if record.part(COMPACTION_SLOT).is_some() {
            open_part_detail(app, record, COMPACTION_SLOT);
        } else {
            open_compaction_detail(app, record, "", "");
        }
        return;
    }
    let snapshot_text = || {
        record.compaction_summary().and_then(|item| {
            desktop.context_text(&session, COMPACTION_SLOT, &item.tag, &item.name, item.count)
        })
    };
    let text = if block.from_snapshot {
        snapshot_text()
    } else {
        desktop
            .compaction_summary_text(&session)
            .or_else(snapshot_text)
    };
    open_compaction_detail(
        app,
        record,
        &block.source_preview,
        &text.unwrap_or_default(),
    );
}

fn open_compaction_detail(app: &MainWindow, record: &Record, source: &str, text: &str) {
    let tokens = record
        .compaction
        .as_ref()
        .map(|block| block.part_tokens)
        .unwrap_or_default();
    clear_detail(app);
    app.set_context_detail_kind("compaction".into());
    app.set_context_detail_slot(COMPACTION_SLOT);
    app.set_context_detail_tag("".into());
    app.set_context_detail_name("".into());
    app.set_context_detail_count(0);
    app.set_context_detail_value(fmt_k(tokens).into());
    app.set_context_detail_pct(pct(tokens, record.tokens).into());
    app.set_context_detail_text(text.into());
    app.set_context_compaction_source_preview(source.into());
    app.set_context_detail_rows(ModelRc::new(VecModel::from(Vec::<ContextItemRow>::new())));
    app.set_context_detail_open(true);
}

fn open_part_detail(app: &MainWindow, record: &Record, slot: i32) {
    let Some(part) = record.parts.iter().find(|part| part.slot == slot) else {
        return;
    };
    let listed = listed_items(part);
    let most = listed
        .iter()
        .map(|item| item.tokens)
        .max()
        .unwrap_or(1)
        .max(1);
    let rows: Vec<ContextItemRow> = listed
        .iter()
        .enumerate()
        .map(|(rank, item)| ContextItemRow {
            slot: part.slot,
            tag: item.tag.as_str().into(),
            name: item.name.as_str().into(),
            count: item.count.min(i32::MAX as i64) as i32,
            tokens_text: fmt_k(item.tokens).into(),
            ratio: (item.tokens as f32 / most as f32).clamp(0.0, 1.0),
            item: rank.min(i32::MAX as usize) as i32,
        })
        .collect();
    clear_detail(app);
    app.set_context_detail_kind("part".into());
    app.set_context_detail_slot(part.slot);
    app.set_context_detail_tag("".into());
    app.set_context_detail_name("".into());
    app.set_context_detail_count(0);
    app.set_context_detail_value(fmt_k(part.tokens).into());
    app.set_context_detail_pct(pct(part.tokens, record.tokens).into());
    app.set_context_detail_rows(ModelRc::new(VecModel::from(rows)));
    app.set_context_detail_open(true);
}

/// One row of the request: its own words, then the calls it made as collapsed
/// `name #N` rows. The calls arrive with their labels only; arguments are read
/// the moment a row is opened.
fn open_item_detail(
    app: &MainWindow,
    desktop: &NativeDesktop,
    record: &Record,
    session: &str,
    slot: i32,
    tag: &str,
    name: &str,
    count: i64,
) {
    let Some(part) = record.parts.iter().find(|part| part.slot == slot) else {
        return;
    };
    let Some(item) = listed_items(part)
        .into_iter()
        .find(|item| item.tag == tag && item.name == name && item.count == count)
    else {
        return;
    };
    // One read for the row: words and call labels together. When the engine
    // cannot describe it, the row keeps whatever text the request still holds
    // and lists no calls — never a call list assembled from an old text blob.
    let detail = desktop
        .context_item_detail(session, slot, tag, name, count)
        .unwrap_or_else(|| ContextItemDetail {
            text: desktop
                .context_text(session, slot, tag, name, count)
                .unwrap_or_default(),
            calls: Vec::new(),
        });
    clear_detail(app);
    app.set_context_detail_kind("item".into());
    app.set_context_detail_slot(part.slot);
    app.set_context_detail_tag(item.tag.as_str().into());
    app.set_context_detail_name(item.name.as_str().into());
    app.set_context_detail_count(item.count.min(i32::MAX as i64) as i32);
    app.set_context_detail_value(fmt_k(item.tokens).into());
    app.set_context_detail_pct(pct(item.tokens, record.tokens).into());
    let (calls, tail) = detail.into_chronology();
    app.set_context_detail_text(tail.into());
    set_calls(app, calls);
    app.set_context_detail_rows(ModelRc::new(VecModel::from(Vec::<ContextItemRow>::new())));
    app.set_context_detail_open(true);
}

/// Keep the call list for the open row and publish it collapsed: labels only,
/// so no argument text rides with the dialog until one row is opened.
fn set_calls(app: &MainWindow, calls: Vec<(String, ContextCallEntry)>) {
    // Labels only, every call kept: the list is paged when published, so a row
    // that made many calls never loses the later ones.
    let kept: Vec<CallEntry> = calls
        .into_iter()
        .map(|(before, call)| CallEntry {
            kind: call.kind.as_str(),
            before: before.into(),
            key: call.key,
            name: call.name,
            count: call.count,
            matched: call.matched,
            text: None,
        })
        .collect();
    CALLS.with(|slot| *slot.borrow_mut() = kept);
    OPEN_CALL.with(|open| open.set(-1));
    CALL_PAGE.with(|page| page.set(1));
    publish_calls(app);
}

/// Publish one page of the call rows: only the open row carries text, and the
/// rest stay behind the "N more calls" line instead of being dropped.
fn publish_calls(app: &MainWindow) {
    let open = OPEN_CALL.with(|cell| cell.get());
    let pages = CALL_PAGE.with(|page| page.get());
    let (rows, hidden) = CALLS.with(|slot| {
        let calls = slot.borrow();
        let (shown, hidden) = call_window(calls.len(), pages);
        let rows: Vec<ContextCallRow> = calls
            .iter()
            .take(shown)
            .enumerate()
            .map(|(index, call)| {
                let here = open == index as i32;
                ContextCallRow {
                    kind: call.kind.into(),
                    before: call.before.clone(),
                    key: call.key.as_str().into(),
                    name: call.name.as_str().into(),
                    count: call.count.clamp(0, i32::MAX as i64) as i32,
                    matched: call.matched,
                    open: here,
                    text: if here {
                        call.text.clone().unwrap_or_default()
                    } else {
                        String::new()
                    }
                    .into(),
                }
            })
            .collect();
        (rows, hidden)
    });
    app.set_context_detail_calls(ModelRc::new(VecModel::from(rows)));
    app.set_context_detail_calls_hidden(hidden.min(i32::MAX as usize) as i32);
}

/// Drop the shell's copy of the detail: text, part row, calls and the open
/// call. Called on open, close and thread switch so a stale expansion can never
/// reappear on another row.
fn clear_detail(app: &MainWindow) {
    app.set_context_detail_text("".into());
    app.set_context_detail_row_open(-1);
    app.set_context_detail_row_text("".into());
    clear_calls(app);
}

/// Drop the call list, the open call's text and the page count, so another row
/// starts collapsed at its first page.
fn clear_calls(app: &MainWindow) {
    CALLS.with(|slot| slot.borrow_mut().clear());
    OPEN_CALL.with(|open| open.set(-1));
    CALL_PAGE.with(|page| page.set(1));
    app.set_context_detail_calls(ModelRc::new(VecModel::from(Vec::<ContextCallRow>::new())));
    app.set_context_detail_calls_hidden(0);
}
