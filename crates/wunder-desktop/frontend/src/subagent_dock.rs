use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::{mpsc, Arc};
use std::time::Duration;

use slint::{ComponentHandle, Model, ModelRc, Timer, TimerMode, VecModel};
use wunder_desktop::{NativeDesktop, NativeSubagentCard};

use crate::{MainWindow, SubagentItem};

const TICK: Duration = Duration::from_millis(1000);
const PAGE: usize = 32;
const LIVE_BATCH: usize = 8;

type CardsResult = anyhow::Result<(Vec<NativeSubagentCard>, bool, Vec<NativeSubagentCard>)>;

/// Only the active parent's display rows are retained. The initial scan is
/// paged; subsequent polls update the head plus a bounded rotation of live
/// children, never all the completed history.
#[derive(Default)]
struct DockRows {
    model: Rc<VecModel<SubagentItem>>,
    positions: HashMap<String, usize>,
    live: Vec<String>,
    live_cursor: usize,
    next_offset: usize,
}

thread_local! {
    static TIMER: Timer = Timer::default();
    static BRIDGE: RefCell<Option<Rc<RefCell<Bridge>>>> = const { RefCell::new(None) };
}

struct Bridge {
    app: slint::Weak<MainWindow>,
    desktop: Arc<NativeDesktop>,
    rows: DockRows,
    session: String,
    pending: Option<mpsc::Receiver<CardsResult>>,
}

pub fn install(app: &MainWindow, desktop: Arc<NativeDesktop>) {
    let model = Rc::new(VecModel::<SubagentItem>::default());
    app.set_subagent_items(ModelRc::from(model.clone()));
    app.set_subagent_count(0);
    app.set_subagent_running_count(0);
    let bridge = Rc::new(RefCell::new(Bridge {
        app: app.as_weak(),
        desktop,
        rows: DockRows {
            model,
            ..Default::default()
        },
        session: String::new(),
        pending: None,
    }));
    BRIDGE.with(|slot| *slot.borrow_mut() = Some(bridge.clone()));

    let weak = Rc::downgrade(&bridge);
    TIMER.with(|timer| {
        timer.start(TimerMode::Repeated, TICK, move || {
            let Some(bridge) = weak.upgrade() else {
                return;
            };
            tick(&mut bridge.borrow_mut());
        });
    });
}

fn tick(bridge: &mut Bridge) {
    let Some(app) = bridge.app.upgrade() else {
        return;
    };
    if !app.window().is_visible() {
        return;
    }
    let session = if app.get_cloud_chat_active() {
        String::new()
    } else {
        app.get_active_session_id().trim().to_string()
    };
    if session != bridge.session {
        bridge.session = session;
        bridge.pending = None;
        bridge.rows.clear();
        app.set_subagent_count(0);
        app.set_subagent_running_count(0);
    }
    if let Some(pending) = &bridge.pending {
        match pending.try_recv() {
            Ok(Ok((cards, more, live))) => {
                bridge.pending = None;
                bridge
                    .rows
                    .apply_page(cards.iter().map(project).collect(), more);
                for card in &live {
                    bridge.rows.update(project(card));
                }
                let count = bridge.rows.model.row_count() as i32;
                let running = bridge.rows.live.len() as i32;
                if app.get_subagent_count() != count {
                    app.set_subagent_count(count);
                }
                if app.get_subagent_running_count() != running {
                    app.set_subagent_running_count(running);
                }
            }
            Ok(Err(_)) | Err(mpsc::TryRecvError::Disconnected) => {
                bridge.pending = None;
            }
            Err(mpsc::TryRecvError::Empty) => return,
        }
    }
    if bridge.pending.is_some() || bridge.session.is_empty() || app.get_cloud_chat_active() {
        return;
    }

    let (tx, rx) = mpsc::sync_channel(1);
    bridge.pending = Some(rx);
    let desktop = bridge.desktop.clone();
    let session = bridge.session.clone();
    let offset = bridge.rows.next_offset;
    let live_ids = bridge.rows.live_batch();
    std::thread::spawn(move || {
        let result = desktop
            .subagent_cards_page(&session, offset, PAGE)
            .map(|(cards, more)| {
                let live = live_ids
                    .into_iter()
                    .filter(|id| !cards.iter().any(|card| card.session_id == *id))
                    .filter_map(|id| desktop.subagent_card(&session, &id).ok().flatten())
                    .collect();
                (cards, more, live)
            });
        let _ = tx.send(result);
    });
}

fn project(card: &NativeSubagentCard) -> SubagentItem {
    let status_kind = if card.failed || matches!(card.status.as_str(), "failed" | "error") {
        crate::timeline::STATUS_FAILED
    } else if card.is_running() {
        crate::timeline::STATUS_RUNNING
    } else {
        crate::timeline::STATUS_DONE
    };
    let message = if card.latest_message.trim().is_empty() {
        card.error_message.as_str()
    } else {
        card.latest_message.as_str()
    };
    let mut summary: String = message
        .lines()
        .next()
        .unwrap_or_default()
        .trim()
        .chars()
        .take(160)
        .collect();
    if summary.is_empty() && status_kind == crate::timeline::STATUS_RUNNING {
        summary = "正在执行…".into();
    }
    SubagentItem {
        id: card.session_id.as_str().into(),
        title: card.title.as_str().into(),
        summary: summary.into(),
        status_kind,
        stoppable: card.can_terminate && status_kind == crate::timeline::STATUS_RUNNING,
        duration: duration_text(card, now_epoch_seconds()).as_str().into(),
        credits: format_compact_count(card.credits).as_str().into(),
        context: context_text(card).as_str().into(),
    }
}

fn now_epoch_seconds() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs_f64())
        .unwrap_or(0.0)
}

/// 运行时长：在跑的按开始时间实时推算；已结束优先用运行记录自己的 elapsed_s。
fn duration_seconds(card: &NativeSubagentCard, now_s: f64) -> f64 {
    if card.is_running() && card.started_at > 0.0 {
        return (now_s - card.started_at).max(0.0);
    }
    if card.elapsed_s > 0.0 {
        return card.elapsed_s;
    }
    if card.started_at > 0.0 && card.finished_at >= card.started_at {
        return card.finished_at - card.started_at;
    }
    0.0
}

/// 与云端 `formatDurationSeconds` 同形：`1m 5s` / `2h 3m 4s`。
fn format_elapsed(seconds: f64) -> String {
    let total = seconds.max(0.0).round() as u64;
    let hours = total / 3600;
    let minutes = (total % 3600) / 60;
    let secs = total % 60;
    if hours > 0 {
        format!("{}h {}m {}s", hours, minutes, secs)
    } else if minutes > 0 {
        format!("{}m {}s", minutes, secs)
    } else {
        format!("{}s", secs)
    }
}

fn duration_text(card: &NativeSubagentCard, now_s: f64) -> String {
    let seconds = duration_seconds(card, now_s);
    if seconds < 0.5 {
        "--".into()
    } else {
        format_elapsed(seconds)
    }
}

/// 与云端 `formatCompactCount` 同形：`7` / `1.2k` / `3m`。
pub(crate) fn format_compact_count(value: i64) -> String {
    let count = value.max(0);
    if count < 1_000 {
        return count.to_string();
    }
    let (divisor, unit) = if count >= 1_000_000 {
        (1_000_000.0, "m")
    } else {
        (1_000.0, "k")
    };
    let compact = count as f64 / divisor;
    let digits = if compact >= 100.0 { 0 } else { 1 };
    let mut text = format!("{:.*}", digits, compact);
    if text.ends_with(".0") {
        text.truncate(text.len() - 2);
    }
    format!("{}{}", text, unit)
}

fn context_text(card: &NativeSubagentCard) -> String {
    if card.context_tokens <= 0 && card.max_context <= 0 {
        return "--".into();
    }
    if card.max_context > 0 {
        let percent = (card.context_tokens.max(0) as f64 / card.max_context as f64 * 100.0).round();
        return format!("{}%", percent as i64);
    }
    format_compact_count(card.context_tokens)
}

impl DockRows {
    fn clear(&mut self) {
        self.model.clear();
        self.positions.clear();
        self.live.clear();
        self.next_offset = 0;
        self.live_cursor = 0;
    }

    fn track(&mut self, row: &SubagentItem) {
        let was_live = self.live.iter().position(|id| id == row.id.as_str());
        match (row.status_kind == crate::timeline::STATUS_RUNNING, was_live) {
            (true, None) => self.live.push(row.id.to_string()),
            (false, Some(i)) => {
                self.live.swap_remove(i);
            }
            _ => (),
        }
    }

    fn live_batch(&mut self) -> Vec<String> {
        if self.live.is_empty() {
            return Vec::new();
        }
        let n = LIVE_BATCH.min(self.live.len());
        let batch = (0..n)
            .map(|i| self.live[(self.live_cursor + i) % self.live.len()].clone())
            .collect();
        self.live_cursor = (self.live_cursor + n) % self.live.len();
        batch
    }

    fn update(&mut self, row: SubagentItem) {
        let Some(&i) = self.positions.get(row.id.as_str()) else {
            return;
        };
        if self.model.row_data(i).as_ref() != Some(&row) {
            self.track(&row);
            self.model.set_row_data(i, row);
        }
    }

    fn apply_page(&mut self, rows: Vec<SubagentItem>, more: bool) {
        let head = self.next_offset == 0;
        // The last overlap anchors the refreshed head. If a burst of new
        // spawns covered the entire head, rebuild the index page by page.
        let boundary = rows
            .iter()
            .filter_map(|r| self.positions.get(r.id.as_str()))
            .max()
            .copied();
        let gap = head && self.model.row_count() > 0 && boundary.is_none();
        if gap {
            self.clear();
        } else if head {
            let prefix = if !more {
                self.model.row_count()
            } else {
                boundary.map_or(0, |i| i + 1)
            };
            let ids: HashSet<_> = rows.iter().map(|r| r.id.as_str()).collect();
            if (0..prefix).any(|i| {
                self.model
                    .row_data(i)
                    .is_some_and(|r| !ids.contains(r.id.as_str()))
            }) {
                for i in (0..prefix).rev() {
                    if self
                        .model
                        .row_data(i)
                        .is_some_and(|r| !ids.contains(r.id.as_str()))
                    {
                        let old = self.model.remove(i);
                        self.live.retain(|id| id != old.id.as_str());
                    }
                }
                self.reindex();
            }
        }
        let first_page = self.model.row_count() == 0;
        let mut inserted = false;
        for (i, row) in rows.into_iter().enumerate() {
            if self.positions.contains_key(row.id.as_str()) {
                if inserted {
                    self.reindex();
                    inserted = false;
                }
                self.update(row);
            } else {
                self.track(&row);
                if head && i < self.model.row_count() {
                    self.model.insert(i, row);
                    inserted = true;
                } else {
                    self.positions
                        .insert(row.id.to_string(), self.model.row_count());
                    self.model.push(row);
                }
            }
        }
        if inserted {
            self.reindex();
        }
        self.next_offset = if more && (!head || first_page || gap) {
            self.next_offset + PAGE
        } else {
            0
        };
    }

    fn reindex(&mut self) {
        self.positions = self
            .model
            .iter()
            .enumerate()
            .map(|(i, r)| (r.id.to_string(), i))
            .collect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(n: usize) -> SubagentItem {
        project(&NativeSubagentCard {
            session_id: format!("fixture-{n}"),
            title: format!("任务 {n}"),
            terminal: n != 0,
            ..Default::default()
        })
    }

    #[test]
    fn every_page_remains_accessible_after_head_refresh_and_live_settlement() {
        let mut rows = DockRows::default();
        rows.apply_page((3..PAGE + 3).rev().map(fixture).collect(), true);
        assert_eq!(rows.next_offset, PAGE);
        rows.apply_page((0..3).rev().map(fixture).collect(), false);
        assert_eq!(rows.next_offset, 0);
        rows.apply_page((4..PAGE + 4).rev().map(fixture).collect(), true);
        assert_eq!(rows.model.row_count(), PAGE + 4);
        assert_eq!(
            rows.model.row_data(0).unwrap().id,
            format!("fixture-{}", PAGE + 3).as_str()
        );
        assert_eq!(rows.model.row_data(PAGE + 3).unwrap().id, "fixture-0");
        assert_eq!(rows.live_batch(), ["fixture-0"]);
        let mut settled = fixture(0);
        settled.status_kind = crate::timeline::STATUS_DONE;
        rows.update(settled);
        assert!(rows.live_batch().is_empty());
        assert_eq!(
            rows.next_offset, 0,
            "head polls must not rescan settled history"
        );
    }

    #[test]
    fn nonoverlapping_head_burst_backfills_gap_without_duplicates() {
        let mut rows = DockRows::default();
        rows.apply_page(vec![fixture(0)], false);
        rows.apply_page((2..PAGE + 2).rev().map(fixture).collect(), true);
        assert_eq!(rows.next_offset, PAGE);
        rows.apply_page(vec![fixture(1), fixture(0)], false);
        assert_eq!(rows.positions.len(), PAGE + 2);
        assert_eq!(rows.model.row_count(), PAGE + 2);
    }

    #[test]
    fn running_card_is_stoppable_and_summarized() {
        let card = NativeSubagentCard {
            session_id: "child".into(),
            title: "Child".into(),
            latest_message: "working\nmore".into(),
            can_terminate: true,
            ..Default::default()
        };
        let item = project(&card);
        assert_eq!(item.id, "child");
        assert_eq!(item.summary, "working");
        assert_eq!(item.status_kind, crate::timeline::STATUS_RUNNING);
        assert!(item.stoppable);
    }

    #[test]
    fn running_card_reports_live_duration_and_stats() {
        let card = NativeSubagentCard {
            session_id: "child".into(),
            terminal: false,
            status: "running".into(),
            started_at: now_epoch_seconds() - 125.0,
            credits: 7,
            context_tokens: 2_048,
            max_context: 8_192,
            ..Default::default()
        };
        let item = project(&card);
        assert!(
            item.duration.as_str().starts_with("2m 5"),
            "{}",
            item.duration
        );
        assert_eq!(item.credits.as_str(), "7");
        assert_eq!(item.context.as_str(), "25%");
    }

    #[test]
    fn finished_card_prefers_recorded_elapsed() {
        let card = NativeSubagentCard {
            session_id: "child".into(),
            terminal: true,
            status: "success".into(),
            started_at: 1_000.0,
            finished_at: 1_030.0,
            elapsed_s: 42.0,
            ..Default::default()
        };
        assert_eq!(duration_text(&card, 9_999.0), "42s");
        // 没有时间戳时退回 --，不显示 0s。
        let bare = NativeSubagentCard {
            session_id: "child".into(),
            ..Default::default()
        };
        assert_eq!(duration_text(&bare, 9_999.0), "--");
    }

    #[test]
    fn terminal_card_cannot_be_stopped() {
        let card = NativeSubagentCard {
            session_id: "child".into(),
            terminal: true,
            can_terminate: true,
            ..Default::default()
        };
        let item = project(&card);
        assert_eq!(item.status_kind, crate::timeline::STATUS_DONE);
        assert!(!item.stoppable);
    }
}
