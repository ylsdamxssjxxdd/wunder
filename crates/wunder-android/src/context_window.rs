//! 上下文窗口卡片的壳层投影（wunder 安卓版）。
//!
//! 引擎在请求发出前记下提示词构成，供应商回报真实 input 后再把各部位缩放到
//! 实测总数。本模块只把这份快照转成手机卡片要画的部位行、条目行与树图方块；
//! 不在壳层估算、重算或回填任何 token。口径与桌面版
//! `crates/wunder-desktop/frontend/src/context_window.rs` 一致。

use crate::{ContextTile, CtxItemRow, CtxPartRow, CtxTip, MobileWindow};
use slint::{Model, ModelRc};
pub use wunder_desktop::context_map::{fmt_k as format_k, pct as percent};
use wunder_desktop::context_map::{layout, listed_items, Record};

pub const DEFAULT_MAP_BOX: (f64, f64) = (336.0, 520.0);

/// 摘要行文案。`used_text` / `capacity_text` 在没有数据时返回「—」，不拿
/// tokens 当分母。
pub fn summary(record: &Record) -> Summary {
    let has_data = record.has_data();
    let window = record.window.max(0);
    let used = if has_data { record.tokens } else { 0 };
    let free = if window > 0 {
        (window - used).max(0)
    } else {
        0
    };
    Summary {
        used_text: if has_data {
            format_k(used)
        } else {
            "—".into()
        },
        capacity_text: if window > 0 {
            format_k(window)
        } else {
            "—".into()
        },
        free_text: if window > 0 {
            format_k(free)
        } else {
            "—".into()
        },
        pct_text: if window > 0 {
            percent(used, window)
        } else {
            "—".into()
        },
        model_label: record.model_label(),
        turns_text: if record.turns > 0 {
            record.turns.to_string()
        } else {
            String::new()
        },
    }
}

#[derive(Clone, Debug, Default)]
pub struct Summary {
    pub used_text: String,
    pub capacity_text: String,
    pub free_text: String,
    pub pct_text: String,
    pub model_label: String,
    pub turns_text: String,
}

pub fn part_rows(record: &Record) -> Vec<CtxPartRow> {
    record
        .parts
        .iter()
        .filter(|part| part.tokens > 0)
        .map(|part| CtxPartRow {
            slot: part.slot,
            tokens: part.tokens.min(i32::MAX as i64) as i32,
            tokens_text: format_k(part.tokens).into(),
            pct_text: percent(part.tokens, record.tokens).into(),
        })
        .collect()
}

/// 某部位详情里列出的条目（按请求顺序）。
pub fn part_detail_rows(record: &Record, slot: i32) -> Vec<CtxItemRow> {
    let Some(part) = record.part(slot) else {
        return Vec::new();
    };
    let listed = listed_items(part);
    let most = listed
        .iter()
        .map(|item| item.tokens)
        .max()
        .unwrap_or(1)
        .max(1);
    listed
        .iter()
        .enumerate()
        .map(|(rank, item)| CtxItemRow {
            slot: part.slot,
            tag: item.tag.as_str().into(),
            name: item.name.as_str().into(),
            count: item.count.clamp(0, i32::MAX as i64) as i32,
            tokens_text: format_k(item.tokens).into(),
            ratio: (item.tokens as f32 / most as f32).clamp(0.0, 1.0),
            item: rank.min(i32::MAX as usize) as i32,
        })
        .collect()
}

/// 按详情入参在缓存里找到条目，返回它的 token 数（用于详情读数）。
pub fn find_item(record: &Record, slot: i32, tag: &str, name: &str, count: i64) -> Option<i64> {
    let part = record.part(slot)?;
    part.items
        .iter()
        .find(|item| item.tag == tag && item.name == name && item.count == count)
        .map(|item| item.tokens)
}

pub fn tiles(record: &Record, width: f64, height: f64) -> Vec<ContextTile> {
    layout(record, width, height, false)
        .tiles
        .into_iter()
        .map(|tile| ContextTile {
            x: tile.x,
            y: tile.y,
            w: tile.w,
            h: tile.h,
            slot: tile.slot,
            kind: tile.kind.as_str().into(),
            count: tile.count.clamp(0, i32::MAX as i64) as i32,
            tokens_text: tile.display_value(record).into(),
            tag: tile.tag.into(),
            name: tile.name.into(),
            item: tile.item,
            show_name: tile.show_name,
            show_value: tile.show_value,
            note: tile.note.into(),
        })
        .collect()
}

#[cfg(not(target_os = "android"))]
mod preview;
#[cfg(not(target_os = "android"))]
pub use preview::open as open_preview;

/// 收起提示时用的空值。
pub fn no_tip() -> CtxTip {
    CtxTip {
        open: false,
        index: -1,
        kind: "".into(),
        slot: 0,
        tag: "".into(),
        name: "".into(),
        count: 0,
        value: "".into(),
    }
}

/// 手指落在哪个方块上。坐标是相对整张图的比例（0..1）。
///
/// 倒序取最后一个命中的：方块按「部位 → 其中的条目」顺序排，条目块压在
/// 部位块之上，所以后出现的块才是手指真正指到的那一块。
pub fn tile_at(tiles: &ModelRc<ContextTile>, fx: f32, fy: f32) -> Option<(usize, ContextTile)> {
    for index in (0..tiles.row_count()).rev() {
        let Some(tile) = tiles.row_data(index) else {
            continue;
        };
        if tile.w <= 0.0 || tile.h <= 0.0 {
            continue;
        }
        if fx >= tile.x && fx <= tile.x + tile.w && fy >= tile.y && fy <= tile.y + tile.h {
            return Some((index, tile));
        }
    }
    None
}

/// 脑图触摸层的一个阶段：0 浏览（按住 / 拖动），1 收起，2 轻点。
///
/// 命中解析放在这里而不是 Slint：方块数量可变，Slint 的函数没有循环；逐个
/// 方块挂 TouchArea 又会在按下时被第一个方块抓走指针，手指跨块移动就收不到
/// 事件了。整张图共用一个触摸层 + 宿主解析，才能按住滑过去一块块看。
pub fn touch(ui: &MobileWindow, fx: f32, fy: f32, phase: i32) {
    if phase == 1 {
        ui.set_context_tip(no_tip());
        return;
    }
    let tiles = ui.get_context_window_tiles();
    let Some((index, tile)) = tile_at(&tiles, fx, fy) else {
        ui.set_context_tip(no_tip());
        return;
    };
    if phase == 2 {
        // 轻点沿用原来的入口：条目看条目详情，部位看这一类的清单，空白块
        // 不响应。
        match tile.kind.as_str() {
            "item" => ui.invoke_context_tile_open(
                tile.slot,
                tile.tag.clone(),
                tile.name.clone(),
                tile.count,
            ),
            // 部位块与「其余 N 项」的收口块都看这一类的清单。
            "part" | "more" => ui.invoke_context_legend_open(tile.slot),
            _ => {}
        }
        ui.set_context_tip(no_tip());
        return;
    }
    ui.set_context_tip(CtxTip {
        open: true,
        index: index as i32,
        kind: tile.kind.clone(),
        slot: tile.slot,
        tag: tile.tag.clone(),
        name: tile.name.clone(),
        count: tile.count,
        value: tile.tokens_text.clone(),
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint::VecModel;
    use std::rc::Rc;

    fn tile(kind: &str, x: f32, y: f32, w: f32, h: f32) -> ContextTile {
        ContextTile {
            kind: kind.into(),
            x,
            y,
            w,
            h,
            ..Default::default()
        }
    }

    #[test]
    fn hit_test_prefers_the_item_drawn_over_its_part() {
        let model = ModelRc::new(VecModel::from(vec![
            tile("part", 0.0, 0.0, 1.0, 0.4),
            tile("item", 0.0, 0.0, 0.5, 0.2),
        ]));
        // 落在条目块里：报条目，不是它所在的部位块。
        assert_eq!(tile_at(&model, 0.25, 0.1).map(|(i, _)| i), Some(1));
        // 落在部位块剩下的一侧：报部位。
        assert_eq!(tile_at(&model, 0.75, 0.3).map(|(i, _)| i), Some(0));
        // 空白区不算命中。
        assert!(tile_at(&model, 0.5, 0.9).is_none());
    }
}
