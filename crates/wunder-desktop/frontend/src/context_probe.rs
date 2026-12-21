//! `--context-probe <dir>`: paint the context window card from one fixed
//! record on the real renderer, so the treemap, the compaction block inside it
//! and the row detail with its call rows can be looked at as pictures instead
//! of inferred from the bindings.
//!
//! The probe goes through `context_window::preview`, which is the same
//! projection the native open uses: the card gets the record, the map reports
//! its own box and the rectangles are re-solved for it. No runtime is started.
//!
//! Environment:
//! - `WUNDER_CONTEXT_PROBE_SIZE=WxH` wide window size (default 1200x820)

use crate::{ContextCallRow, ContextItemRow, MainWindow};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;
use wunder_desktop::context_map::{
    CompactionBlock, CompactionMode, ItemRecord, PartRecord, Record,
};

/// The text the fixture keeps in process memory, shown as the row's own body.
const DETAIL_TEXT: &str = "把两套排期方案整理成对比表：标出依赖、风险和切换成本，再给一个建议。";

/// Which layer a shot opens above the card.
#[derive(Clone, Copy, PartialEq)]
enum Layer {
    /// The map alone.
    Map,
    /// A row's own detail: its text, then its calls.
    Item,
    /// A continuation row without tool calls.
    Resumed,
    /// A turn whose content is entirely carried by its folded calls.
    CallsOnly,
    /// A part's list with one row expanded: that row's calls sit under it.
    PartRow,
}

/// One rendered state: a window size, whether the request carried a
/// compaction, which layer is open, and how many calls that row made.
struct Shot {
    name: &'static str,
    width: f32,
    height: f32,
    compacted: bool,
    layer: Layer,
    calls: usize,
}

fn sample(compacted: bool) -> Record {
    let item = |tag: &str, name: &str, count: i64, tokens: i64| ItemRecord {
        tag: tag.into(),
        name: name.into(),
        count,
        tokens,
    };
    let part = |slot: i32, items: Vec<ItemRecord>| PartRecord {
        slot,
        tokens: items.iter().map(|item| item.tokens).sum(),
        items,
    };
    let mut record = Record {
        window: 128_000,
        provider: "local".into(),
        model: "sample-32k".into(),
        measured: true,
        turns: 6,
        ..Default::default()
    };
    record.parts = vec![
        part(
            1,
            vec![item("prompt", "", 1, 6_200), item("reminder", "", 1, 480)],
        ),
        part(
            2,
            vec![
                item("tool", "sample_reader", 1, 8_200),
                item("tool", "sample_writer", 1, 6_400),
                item("tool", "sample_filter", 1, 2_300),
                item("tool", "sample_sort", 1, 1_500),
            ],
        ),
        part(3, vec![item("image", "", 2, 2_600)]),
        part(
            4,
            vec![
                item("result", "sample_reader", 2, 13_400),
                item("result", "execute_command", 2, 8_700),
            ],
        ),
        part(
            5,
            vec![item("turn", "", 5, 8_900), item("turn", "", 6, 10_800)],
        ),
    ];
    if compacted {
        // 压缩检查点就是第六个部位：按 token 占比占一块真实面积。没有压缩
        // 的请求里就没有这一块，地图也不该凭空多出一格。
        record.parts.push(part(
            6,
            vec![
                item("summary", "", 1, 2_100),
                item("continuation", "", 1, 300),
            ],
        ));
        record.tokens = record.parts.iter().map(|part| part.tokens).sum();
        record.compaction = Some(CompactionBlock {
            mode: CompactionMode::Summary,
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
    }
    record.tokens = record.parts.iter().map(|part| part.tokens).sum();
    record
}

/// The calls of the open row in request order: a tool call, the engine's
/// receipt, the model's thinking, then one call nothing answered. Only the
/// first row starts expanded, so the shot also shows the folded default.
fn call_rows(count: usize) -> Vec<ContextCallRow> {
    let names = ["sample_reader", "execute_command", "sample_writer"];
    (0..count)
        .map(|index| {
            let open = index == 0;
            ContextCallRow {
                kind: (match index {
                    1 => "tool_response",
                    2 => "thinking",
                    _ => "call",
                })
                .into(),
                before: (if index == 0 { DETAIL_TEXT } else { "" }).into(),
                key: format!("call-{}", index + 1).into(),
                name: names[index % names.len()].into(),
                count: (index + 1) as i32,
                matched: index != 3,
                open,
                text: if open {
                    "{\n  \"command\": \"sample-tool --check\",\n  \"cwd\": \"/work/demo\"\n}"
                        .into()
                } else {
                    "".into()
                },
            }
        })
        .collect()
}

fn apply(app: &MainWindow, shot: &Shot) {
    let record = sample(shot.compacted);
    let calls = call_rows(shot.calls);
    crate::context_window::preview(app, record.clone());
    if shot.layer == Layer::Map {
        return;
    }
    // The list is paged exactly as the shell pages it: the first page on
    // screen, the rest behind one "N more calls" line.
    let (shown, hidden) = wunder_desktop::context_map::call_window(calls.len(), 1);
    app.set_context_detail_calls(ModelRc::new(VecModel::from(calls[..shown].to_vec())));
    app.set_context_detail_calls_hidden(hidden.min(i32::MAX as usize) as i32);
    app.set_context_detail_open(true);
    if shot.layer == Layer::Item || shot.layer == Layer::Resumed || shot.layer == Layer::CallsOnly {
        let resumed = shot.layer == Layer::Resumed;
        app.set_context_detail_rows(ModelRc::new(VecModel::from(Vec::<ContextItemRow>::new())));
        app.set_context_detail_kind("item".into());
        app.set_context_detail_slot(if resumed { 6 } else { 5 });
        app.set_context_detail_tag(if resumed { "resumed" } else { "turn" }.into());
        app.set_context_detail_name("".into());
        app.set_context_detail_count(if resumed { 1 } else { 6 });
        app.set_context_detail_value(if resumed { "300" } else { "10.8K" }.into());
        app.set_context_detail_pct(if resumed { "1%" } else { "31%" }.into());
        app.set_context_detail_text(
            if shot.layer == Layer::CallsOnly {
                ""
            } else if shot.calls == 0 {
                DETAIL_TEXT
            } else {
                "已整理完成。"
            }
            .into(),
        );
        app.set_context_detail_row_open(-1);
        app.set_context_detail_row_text("".into());
        return;
    }
    // 部位：把「第 6 轮」这一行原位展开，展开处就是它自己的调用列表。
    let part = record
        .parts
        .iter()
        .find(|part| part.slot == 5)
        .expect("fixture keeps a chat part");
    let listed = wunder_desktop::context_map::listed_items(part);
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
            tokens_text: wunder_desktop::context_map::fmt_k(item.tokens).into(),
            ratio: (item.tokens as f32 / most as f32).clamp(0.0, 1.0),
            item: rank as i32,
        })
        .collect();
    let open_row = rows.iter().position(|row| row.count == 6).unwrap_or(0) as i32;
    app.set_context_detail_rows(ModelRc::new(VecModel::from(rows)));
    app.set_context_detail_kind("part".into());
    app.set_context_detail_slot(5);
    app.set_context_detail_tag("".into());
    app.set_context_detail_name("".into());
    app.set_context_detail_count(0);
    app.set_context_detail_value(wunder_desktop::context_map::fmt_k(part.tokens).into());
    app.set_context_detail_pct(wunder_desktop::context_map::pct(part.tokens, record.tokens).into());
    app.set_context_detail_text("".into());
    app.set_context_detail_row_open(open_row);
    app.set_context_detail_row_text("已整理完成。".into());
}

fn write_png(
    path: &std::path::Path,
    pixels: &slint::SharedPixelBuffer<slint::Rgba8Pixel>,
) -> std::io::Result<()> {
    let mut encoder = png::Encoder::new(
        std::fs::File::create(path)?,
        pixels.width(),
        pixels.height(),
    );
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()?
        .write_image_data(pixels.as_bytes())?;
    Ok(())
}

fn step(
    app: &MainWindow,
    shots: Rc<Vec<Shot>>,
    at: usize,
    directory: PathBuf,
    written: Rc<RefCell<Vec<PathBuf>>>,
) {
    if at >= shots.len() {
        let _ = slint::quit_event_loop();
        return;
    }
    let index = at;
    app.window()
        .set_size(slint::LogicalSize::new(shots[at].width, shots[at].height));
    apply(app, &shots[at]);
    let weak = app.as_weak();
    let shots_next = Rc::clone(&shots);
    let directory_next = directory.clone();
    let written_next = Rc::clone(&written);
    slint::Timer::single_shot(Duration::from_millis(400), move || {
        let Some(app) = weak.upgrade() else {
            let _ = slint::quit_event_loop();
            return;
        };
        if let Ok(pixels) = app.window().take_snapshot() {
            let path = directory_next.join(format!("{}.png", shots_next[index].name));
            if write_png(&path, &pixels).is_ok() {
                written_next.borrow_mut().push(path);
            }
        }
        step(&app, shots_next, index + 1, directory_next, written_next);
    });
}

pub fn run(app: &MainWindow, directory: PathBuf) -> Result<(), Box<dyn std::error::Error>> {
    std::fs::create_dir_all(&directory)?;
    crate::demo::install(app);
    let (width, height) = match std::env::var("WUNDER_CONTEXT_PROBE_SIZE") {
        Ok(value) => {
            let (width, height) = value
                .split_once('x')
                .ok_or("bad WUNDER_CONTEXT_PROBE_SIZE")?;
            (width.parse::<f32>()?, height.parse::<f32>()?)
        }
        Err(_) => (1200.0, 820.0),
    };
    let shots = Rc::new(vec![
        Shot {
            name: "context-wide-map",
            width,
            height,
            compacted: true,
            layer: Layer::Map,
            calls: 0,
        },
        Shot {
            name: "context-wide-uncompacted",
            width,
            height,
            compacted: false,
            layer: Layer::Map,
            calls: 0,
        },
        Shot {
            name: "context-wide-detail",
            width,
            height,
            compacted: true,
            layer: Layer::Item,
            calls: 3,
        },
        Shot {
            name: "context-wide-plain-text",
            width,
            height,
            compacted: true,
            layer: Layer::Item,
            calls: 0,
        },
        Shot {
            name: "context-wide-resumed",
            width,
            height,
            compacted: true,
            layer: Layer::Resumed,
            calls: 0,
        },
        Shot {
            name: "context-wide-calls-only",
            width,
            height,
            compacted: true,
            layer: Layer::CallsOnly,
            calls: 3,
        },
        Shot {
            name: "context-wide-calls-more",
            width,
            height,
            compacted: true,
            layer: Layer::Item,
            calls: 45,
        },
        Shot {
            name: "context-wide-part-row",
            width,
            height,
            compacted: true,
            layer: Layer::PartRow,
            calls: 4,
        },
        Shot {
            name: "context-narrow-detail",
            width: 760.0,
            height,
            compacted: true,
            layer: Layer::Item,
            calls: 3,
        },
    ]);
    crate::show_main_window(app)?;
    let written = Rc::new(RefCell::new(Vec::new()));
    step(app, Rc::clone(&shots), 0, directory, Rc::clone(&written));
    app.run()?;
    if written.borrow().is_empty() {
        return Err("context probe wrote nothing".into());
    }
    for path in written.borrow().iter() {
        println!("PASS: context probe wrote {}", path.display());
    }
    Ok(())
}
