use super::{
    format_k, no_tip, part_detail_rows, part_rows, percent, summary, tiles, DEFAULT_MAP_BOX,
};
use crate::{CtxTip, MobileWindow};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::rc::Rc;
use wunder_desktop::context_map::{ItemRecord, PartRecord, Record};

pub fn open(ui: &MobileWindow, page: &str) {
    let record = Rc::new(sample(page == "context-empty"));
    let fields = summary(&record);
    ui.set_context_tip(no_tip());
    ui.set_context_window_has_data(record.has_data());
    ui.set_context_window_measured(record.measured);
    ui.set_context_window_used_text(fields.used_text.into());
    ui.set_context_window_capacity_text(fields.capacity_text.into());
    ui.set_context_window_free_text(fields.free_text.into());
    ui.set_context_window_pct_text(fields.pct_text.into());
    ui.set_context_window_model_label(fields.model_label.into());
    ui.set_context_window_turns_text(fields.turns_text.into());
    ui.set_context_window_has_compaction(record.has_data() && record.compaction().is_some());
    ui.set_context_window_compaction_summary(
        record.has_data() && record.compaction_summary().is_some(),
    );
    ui.set_context_window_parts(ModelRc::new(VecModel::from(part_rows(&record))));
    ui.set_context_window_tiles(ModelRc::new(VecModel::from(tiles(
        &record,
        DEFAULT_MAP_BOX.0,
        DEFAULT_MAP_BOX.1,
    ))));

    let weak = ui.as_weak();
    let sample = Rc::clone(&record);
    let tip_fixture = page == "context-tip";
    ui.on_context_map_resized(move |width, height| {
        if width > 0.0 && height > 0.0 {
            if let Some(ui) = weak.upgrade() {
                ui.set_context_window_tiles(ModelRc::new(VecModel::from(tiles(
                    &sample,
                    width.into(),
                    height.into(),
                ))));
                if tip_fixture {
                    show_tip(&ui, width, height);
                }
            }
        }
    });
    // 按住提示：与手机同一条路径（宿主解析命中），预览里也能点。
    let weak = ui.as_weak();
    ui.on_context_map_touch(move |fx, fy, phase| {
        if let Some(ui) = weak.upgrade() {
            super::touch(&ui, fx, fy, phase);
        }
    });
    let weak = ui.as_weak();
    let sample = Rc::clone(&record);
    ui.on_context_compaction_open(move || {
        if let Some(ui) = weak.upgrade() {
            if let Some(item) = sample.compaction_summary() {
                show_item(
                    &ui,
                    &sample,
                    wunder_desktop::context_map::COMPACTION_SLOT,
                    item,
                );
            } else {
                show_part(&ui, &sample, wunder_desktop::context_map::COMPACTION_SLOT);
            }
        }
    });
    let weak = ui.as_weak();
    let sample = Rc::clone(&record);
    ui.on_context_legend_open(move |slot| {
        if let Some(ui) = weak.upgrade() {
            show_part(&ui, &sample, slot);
        }
    });
    let weak = ui.as_weak();
    let sample = Rc::clone(&record);
    ui.on_context_tile_open(move |slot, tag, name, count| {
        if let Some(ui) = weak.upgrade() {
            if let Some(item) = sample.part(slot).and_then(|part| {
                part.items.iter().find(|item| {
                    item.tag == tag.as_str()
                        && item.name == name.as_str()
                        && item.count == i64::from(count)
                })
            }) {
                show_item(&ui, &sample, slot, item);
            }
        }
    });
    let weak = ui.as_weak();
    ui.on_context_detail_row_toggle(move |row, _, _, _, _| {
        if let Some(ui) = weak.upgrade() {
            if ui.get_context_detail_row_open() == row {
                ui.set_context_detail_row_open(-1);
                ui.set_context_detail_row_text("".into());
            } else {
                ui.set_context_detail_row_open(row);
                ui.set_context_detail_row_text(r#"{ "sample": true }"#.into());
            }
        }
    });
    let weak = ui.as_weak();
    ui.on_context_detail_dismissed(move || {
        if let Some(ui) = weak.upgrade() {
            ui.set_context_detail_open(false);
        }
    });
    let weak = ui.as_weak();
    ui.on_close_context_window(move || {
        if let Some(ui) = weak.upgrade() {
            ui.set_context_detail_open(false);
            ui.set_context_window_open(false);
        }
    });
    ui.set_context_window_open(true);
    match page {
        "context-part-detail" => show_part(ui, &record, 2),
        "context-item-detail" => show_item(ui, &record, 2, &record.part(2).unwrap().items[0]),
        _ => {}
    }
}

/// `context-tip` 预览：把一张按住提示放在最小的带名字条目块上，评审卡片
/// 的排版、跟手位置与高亮。
fn show_tip(ui: &MobileWindow, width: f32, height: f32) {
    let tiles = ui.get_context_window_tiles();
    let mut named: Option<(usize, crate::ContextTile)> = None;
    let mut any: Option<(usize, crate::ContextTile)> = None;
    for index in 0..tiles.row_count() {
        let Some(tile) = tiles.row_data(index) else {
            continue;
        };
        if tile.kind.as_str() == "free" || tile.w <= 0.0 || tile.h <= 0.0 {
            continue;
        }
        let area = tile.w * tile.h;
        let smaller = |best: &Option<(usize, crate::ContextTile)>| match best {
            None => true,
            Some((_, best)) => area < best.w * best.h,
        };
        if smaller(&any) {
            any = Some((index, tile.clone()));
        }
        if tile.kind.as_str() == "item" && !tile.name.is_empty() && smaller(&named) {
            named = Some((index, tile));
        }
    }
    let Some((index, tile)) = named.or(any) else {
        return;
    };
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
    ui.set_context_tip_x((tile.x + tile.w / 2.0) * width);
    ui.set_context_tip_y((tile.y + tile.h / 2.0) * height);
}

fn show_part(ui: &MobileWindow, record: &Record, slot: i32) {
    let Some(part) = record.part(slot) else {
        return;
    };
    ui.set_context_detail_kind("part".into());
    ui.set_context_detail_slot(slot);
    ui.set_context_detail_value(format_k(part.tokens).into());
    ui.set_context_detail_pct(percent(part.tokens, record.tokens).into());
    ui.set_context_detail_rows(ModelRc::new(VecModel::from(part_detail_rows(record, slot))));
    ui.set_context_detail_row_open(-1);
    ui.set_context_detail_open(true);
}

fn show_item(ui: &MobileWindow, record: &Record, slot: i32, item: &ItemRecord) {
    ui.set_context_detail_kind("item".into());
    ui.set_context_detail_slot(slot);
    ui.set_context_detail_tag(item.tag.as_str().into());
    ui.set_context_detail_name(item.name.as_str().into());
    ui.set_context_detail_count(item.count as i32);
    ui.set_context_detail_value(format_k(item.tokens).into());
    ui.set_context_detail_pct(percent(item.tokens, record.tokens).into());
    ui.set_context_detail_rows(ModelRc::default());
    ui.set_context_detail_text(r#"{ "sample": true }"#.into());
    ui.set_context_detail_open(true);
}

fn sample(empty: bool) -> Record {
    let mut record = Record {
        window: 128_000,
        model: "Demo model".into(),
        ..Default::default()
    };
    if empty {
        return record;
    }
    let item = |tag: &str, name: &str, count, tokens| ItemRecord {
        tag: tag.into(),
        name: name.into(),
        count,
        tokens,
    };
    let part = |slot, items: Vec<ItemRecord>| PartRecord {
        slot,
        tokens: items.iter().map(|item| item.tokens).sum(),
        items,
    };
    record.measured = true;
    record.turns = 6;
    record.parts = vec![
        part(
            1,
            vec![item("prompt", "", 1, 2_100), item("reminder", "", 1, 220)],
        ),
        part(
            2,
            vec![
                item("tool", "sample_reader", 1, 2_800),
                item("tool", "sample_writer", 1, 900),
                item("tool", "sample_filter", 1, 100),
                item("tool", "sample_sort", 1, 90),
            ],
        ),
        part(3, vec![item("image", "", 1, 450)]),
        part(4, vec![item("result", "sample_reader", 2, 1_800)]),
        part(
            5,
            vec![item("turn", "", 5, 1_700), item("turn", "", 6, 2_100)],
        ),
    ];
    record.tokens = record.parts.iter().map(|part| part.tokens).sum();
    record
}

#[cfg(test)]
mod tests;
