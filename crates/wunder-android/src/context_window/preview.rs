use super::{
    format_k, no_tip, part_detail_rows, part_rows, percent, summary, tiles, DEFAULT_MAP_BOX,
};
use crate::{ContextCallRow, CtxTip, MobileWindow};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::rc::Rc;
use wunder_desktop::context_map::{ItemRecord, PartRecord, Record};

/// 预览里展开一次调用时显示的参数样本（不是任何真实线程的内容）。
const SAMPLE_CALL_ARGS: &str = "{\n  \"path\": \"notes/schedule.md\",\n  \"limit\": 2\n}";

pub fn open(ui: &MobileWindow, page: &str) {
    let mut sample_record = sample(page == "context-empty" || page == "context-empty-compacted");
    if page == "context-empty-compacted" {
        // 刚手动压缩、还没有新的请求快照：只有空态里那一行小链接。
        sample_record.compaction = Some(wunder_desktop::context_map::CompactionBlock {
            mode: wunder_desktop::context_map::CompactionMode::Thread,
            ..Default::default()
        });
    }
    let record = Rc::new(sample_record);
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
    let band = wunder_desktop::context_map::CompactionView::of(&record);
    ui.set_context_window_compaction_visible(band.visible);
    ui.set_context_window_compaction_source_preview(band.source_preview.into());
    ui.set_context_window_compaction_before_text(band.before_text.into());
    ui.set_context_window_compaction_after_text(band.after_text.into());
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
            // 预览走与手机同一条路径：只有带真摘要的块才打开全文。
            let Some(block) = sample.compaction.clone().filter(|block| block.openable) else {
                return;
            };
            ui.set_context_detail_kind("compaction".into());
            ui.set_context_detail_slot(wunder_desktop::context_map::COMPACTION_SLOT);
            ui.set_context_detail_value(format_k(block.part_tokens).into());
            ui.set_context_detail_pct(percent(block.part_tokens, sample.tokens).into());
            ui.set_context_detail_rows(ModelRc::default());
            ui.set_context_detail_text(
                "已确认本周五上线，回归测试还剩两项待完成；发布窗口不晚于 18:00。".into(),
            );
            ui.set_context_detail_row_open(-1);
            ui.set_context_detail_open(true);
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
                // 收起这一行：它的调用列表和参数也一起丢掉。
                ui.set_context_detail_calls(ModelRc::default());
                ui.set_context_detail_calls_hidden(0);
            } else {
                ui.set_context_detail_row_open(row);
                ui.set_context_detail_row_text("先看这两份排期，再决定发布窗口。".into());
                // 从部位里展开一行，这一行自己的调用同样列在下面。
                ui.set_context_detail_calls(ModelRc::new(VecModel::from(sample_calls())));
                ui.set_context_detail_calls_hidden(0);
            }
        }
    });
    // 预览里的调用行：与手机同一条路径，展开才出现该次调用的参数。
    let weak = ui.as_weak();
    ui.on_context_detail_call_toggle(move |index| {
        if let Some(ui) = weak.upgrade() {
            let model = ui.get_context_detail_calls();
            let open = model
                .row_data(index.max(0) as usize)
                .map(|row| row.open)
                .unwrap_or(false);
            let rows: Vec<ContextCallRow> = (0..model.row_count())
                .filter_map(|i| model.row_data(i))
                .enumerate()
                .map(|(i, row)| ContextCallRow {
                    open: !open && i == index as usize,
                    text: if !open && i == index as usize {
                        SAMPLE_CALL_ARGS.into()
                    } else {
                        "".into()
                    },
                    ..row
                })
                .collect();
            ui.set_context_detail_calls(ModelRc::new(VecModel::from(rows)));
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
        "context-item-detail" => show_item(ui, &record, 5, &record.part(5).unwrap().items[0]),
        // 折叠的工具调用：默认只有「工具名 #N」。
        "context-calls" => show_item(ui, &record, 5, &record.part(5).unwrap().items[0]),
        // 展开其中一条：参数只在这一行出现。
        "context-call-open" => {
            show_item(ui, &record, 5, &record.part(5).unwrap().items[0]);
            ui.invoke_context_detail_call_toggle(1);
        }
        // 部位里展开一行：这一行自己的调用也列在下面，能继续点开参数。
        "context-part-row" => {
            show_part(ui, &record, 5);
            ui.invoke_context_detail_row_toggle(0, 5, "turn".into(), "".into(), 6);
        }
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
    // 会话行：正文 + 两个折叠的调用（一个有结果、一个没有），点开才出现参数。
    let (text, calls): (&str, Vec<ContextCallRow>) = match item.tag.as_str() {
        "turn" | "reply" | "resumed" => (
            "先看这两份排期，再决定发布窗口。",
            sample_calls(),
        ),
        _ => ("正文只保留在当前进程内，重启或释放后不可查看。", Vec::new()),
    };
    ui.set_context_detail_text(text.into());
    ui.set_context_detail_calls(ModelRc::new(VecModel::from(calls)));
    ui.set_context_detail_open(true);
}

/// 预览里的调用行：一个有对应结果、一个没有，默认都折叠。
fn sample_calls() -> Vec<ContextCallRow> {
    vec![
        ContextCallRow {
            kind: "call".into(),
            before: "".into(),
            key: "call-1".into(),
            name: "sample_reader".into(),
            count: 1,
            matched: true,
            open: false,
            text: "".into(),
        },
        ContextCallRow {
            kind: "call".into(),
            before: "".into(),
            key: "call-2".into(),
            name: "sample_filter".into(),
            count: 2,
            matched: false,
            open: false,
            text: "".into(),
        },
    ]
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
        // 压缩检查点就是第六个部位：按 token 占比占一块真实面积。
        part(
            6,
            vec![
                item("summary", "", 1, 2_100),
                item("continuation", "", 1, 300),
            ],
        ),
    ];
    record.tokens = record.parts.iter().map(|part| part.tokens).sum();
    // 预览里的压缩块：来源、摘要节选、token 走向各租一行，正文只在点开时
    // 才出现。数值是布局样本，不是任何真实线程的数据。
    record.compaction = Some(wunder_desktop::context_map::CompactionBlock {
        mode: wunder_desktop::context_map::CompactionMode::Summary,
        before: 96_400,
        after: 7_300,
        users: 9,
        assistants: 11,
        tools: 23,
        preview: "已决定先做排期对比，再按结论统一发布窗口；回归测试与灰度名单仍待确认。"
            .into(),
        source_preview: "对比两种排期方案 · 统一发布窗口".into(),
        part_tokens: 2_400,
        used: record.tokens,
        from_snapshot: false,
        openable: true,
    });
    record
}

#[cfg(test)]
mod tests;
