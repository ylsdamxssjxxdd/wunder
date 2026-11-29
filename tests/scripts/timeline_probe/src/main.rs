slint::include_modules!();

use slint::{Model, ModelRc, Timer, TimerMode, VecModel};
use i_slint_core::input::TouchPhase;
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

#[derive(Clone)]
struct Frame {
    frame: u32,
    phase: &'static str,
    // Raw observations from the real layout.  The visible position is
    // rows-column.y + rows-scroll.content-y, never content-y alone.
    rows_column_y: f32,
    scroll_content_y: f32,
    visible_y: f32,
    content_height: f32,
    visible_height: f32,
    tail_y: f32,
    tail_gap: f32,
    max_scroll_distance: f32,
    public_scroll_y: f32,
    scroll_y_delta: f32,
    following: bool,
    back_to_latest: bool,
    follow_pending: i32,
    gesture_frames: i32,
    pane_height: f32,
    rows: usize,
}

fn body_row(i: usize) -> TimelineRow {
    TimelineRow {
        kind: 1,
        id: format!("row-{i:04}").into(),
        visible: true,
        text: format!(
            "ROW {i:04}\n这是用于回归测试的正文第二行，保持固定行高。\n第三行用于让每个条目稳定占据三行。"
        )
        .into(),
        group_idx: -1,
        process_idx: -1,
        ..Default::default()
    }
}

fn register_fonts() -> Result<(), Box<dyn std::error::Error>> {
    use slint::fontique_012::fontique;
    let mut collection = slint::fontique_012::shared_collection();
    let mut families = Vec::new();
    for name in ["MiSans-Regular.ttf", "DejaVuSans.ttf", "NotoEmoji-Regular.ttf"] {
        let data = std::fs::read(format!("assets/fonts/{name}"))?;
        let registered =
            collection.register_fonts(fontique::Blob::new(std::sync::Arc::new(data)), None);
        families.extend(registered.iter().map(|(family, _)| *family));
    }
    if families.is_empty() {
        return Err("no bundled font registered".into());
    }
    for generic in [
        fontique::GenericFamily::SansSerif,
        fontique::GenericFamily::SystemUi,
        fontique::GenericFamily::UiSansSerif,
        fontique::GenericFamily::Monospace,
    ] {
        collection.set_generic_families(generic, families.iter().copied());
    }
    Ok(())
}

fn save_png(path: &PathBuf, buffer: &slint::SharedPixelBuffer<slint::Rgba8Pixel>) -> std::io::Result<()> {
    let file = std::fs::File::create(path)?;
    let mut encoder = png::Encoder::new(file, buffer.width(), buffer.height());
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(buffer.as_bytes())?;
    Ok(())
}

fn main() {
    register_fonts().expect("register bundled fonts");

    let scenario = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "post-send-clamp".into());
    let out = std::env::args()
        .nth(2)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("timeline-probe.json"));
    let shot_dir = out.with_extension("shots");
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).ok();
    }
    std::fs::create_dir_all(&shot_dir).ok();

    let probe = Probe::new().unwrap();
    let model = Rc::new(VecModel::from(
        (0..30).map(body_row).collect::<Vec<_>>(),
    ));
    probe.set_rows(ModelRc::from(model.clone()));
    probe.set_pane_height(560.0);
    probe.show().unwrap();

    let frames: Rc<RefCell<Vec<Frame>>> = Rc::new(RefCell::new(Vec::new()));
    let frame_no: Rc<RefCell<u32>> = Rc::new(RefCell::new(0));
    let phase: Rc<RefCell<&'static str>> = Rc::new(RefCell::new("settle"));
    let shot_taken: Rc<RefCell<u32>> = Rc::new(RefCell::new(0));

    let weak = probe.as_weak();
    let model_tick = model.clone();
    let scenario_tick = scenario.clone();
    let scenario_shot = scenario.clone();
    let tick = Timer::default();
    tick.start(TimerMode::Repeated, Duration::from_millis(16), {
        let frames = frames.clone();
        let frame_no = frame_no.clone();
        let phase = phase.clone();
        let shot_taken = shot_taken.clone();
        let shot_dir = shot_dir.clone();
        move || {
            let Some(probe) = weak.upgrade() else { return };
            let mut n = frame_no.borrow_mut();
            let f = *n;
            *n += 1;

            let rows_column_y = probe.get_column_y();
            let scroll_content_y = probe.get_raw_content_y();
            let content_height = probe.get_content_height();
            let visible_height = probe.get_visible_height();
            let visible_y = rows_column_y + scroll_content_y;
            let tail_y = (visible_height - content_height).min(0.0);
            let public_scroll_y = probe.get_public_scroll_y();

            let frame = Frame {
                frame: f,
                phase: phase.borrow().clone(),
                rows_column_y,
                scroll_content_y,
                visible_y,
                content_height,
                visible_height,
                tail_y,
                tail_gap: visible_y - tail_y,
                max_scroll_distance: -tail_y,
                public_scroll_y,
                scroll_y_delta: public_scroll_y - visible_y,
                following: probe.get_view_following(),
                back_to_latest: probe.get_view_back_to_latest(),
                follow_pending: probe.get_follow_pending(),
                gesture_frames: probe.get_gesture_frames(),
                pane_height: probe.get_pane_height(),
                rows: probe.get_rows().row_count(),
            };
            frames.borrow_mut().push(frame);

            // A real raster snapshot at a few representative frames.
            let marks: &[u32] = match scenario_tick.as_str() {
                "post-send-clamp" => &[24, 48, 76, 90],
                "return-clamp" => &[24, 52, 80, 94],
                "stream-follow" => &[14, 22, 30, 40],
                "row-grow-follow" => &[13, 22, 30, 40],
                "detached-stream" => &[28, 58, 66],
                "viewport-follow" => &[14, 26, 37, 50],
                "restore-tail" => &[18, 36, 60],
                "phase-less-return" => &[30, 50, 60],
                "restore-edge" => &[30, 62, 80],
                "touch-detach-return" => &[30, 60, 90],
                "detached-clamp-restore" => &[22, 30, 42, 54, 66],
                "restore-y-follow-switch" => &[22, 34, 50, 64, 84],
                _ => &[30],
            };
            if marks.contains(&f) && *shot_taken.borrow() < marks.len() as u32 {
                *shot_taken.borrow_mut() += 1;
                if let Ok(buffer) = probe.window().take_snapshot() {
                    let path = shot_dir.join(format!("{scenario_shot}-{f:03}.png"));
                    if let Err(error) = save_png(&path, &buffer) {
                        eprintln!("snapshot {}: {error}", path.display());
                    }
                }
            }
            // --- scenario script ------------------------------------------------
            match scenario_tick.as_str() {
                "post-send-clamp" => match f {
                    20 => {
                        *phase.borrow_mut() = "wheel-up-40";
                        wheel(&probe, 40.0);
                    }
                    46 => {
                        *phase.borrow_mut() = "composer-collapse-viewport-grows";
                        probe.set_pane_height(640.0);
                    }
                    62 => {
                        *phase.borrow_mut() = "send-row-growth";
                    }
                    64..=71 => {
                        model_tick.push(body_row(30 + (f - 64) as usize));
                        let rev = probe.get_stream_revision();
                        probe.set_stream_revision(rev + 1);
                    }
                    84 => {
                        *phase.borrow_mut() = "settled";
                    }
                    94 => {
                        slint::quit_event_loop().unwrap();
                    }
                    _ => {}
                },
                "return-clamp" => match f {
                    20 => {
                        *phase.borrow_mut() = "wheel-up-40";
                        wheel(&probe, 40.0);
                    }
                    32 => {
                        *phase.borrow_mut() = "leave-save-offset";
                        // Native layer saves the viewport and the next open asks
                        // the view to restore it.
                        let saved = probe.get_raw_content_y();
                        probe.set_scroll_restore_y(saved);
                        let rev = probe.get_scroll_restore_revision();
                        probe.set_scroll_restore_revision(rev + 1);
                    }
                    50 => {
                        *phase.borrow_mut() = "return-keyboard-closes";
                        probe.set_pane_height(640.0);
                    }
                    66..=73 => {
                        *phase.borrow_mut() = "return-stream-growth";
                        model_tick.push(body_row(30 + (f - 66) as usize));
                        let rev = probe.get_stream_revision();
                        probe.set_stream_revision(rev + 1);
                    }
                    88 => {
                        *phase.borrow_mut() = "settled";
                    }
                    98 => {
                        slint::quit_event_loop().unwrap();
                    }
                    _ => {}
                },
                "stream-follow" => match f {
                    12..=19 => {
                        *phase.borrow_mut() = "tail-stream-growth";
                        model_tick.push(body_row(30 + (f - 12) as usize));
                        let rev = probe.get_stream_revision();
                        probe.set_stream_revision(rev + 1);
                    }
                    30 => {
                        *phase.borrow_mut() = "settled";
                    }
                    45 => {
                        slint::quit_event_loop().unwrap();
                    }
                    _ => {}
                },
                "row-grow-follow" => match f {
                    12..=19 => {
                        *phase.borrow_mut() = "tail-row-height-growth";
                        let step = (f - 11) as usize;
                        let mut row = body_row(29);
                        let mut text = String::from("ROW 0029\n这是正在流式增长的同一行。\n");
                        for line in 0..step {
                            text.push_str(&format!("新增的第 {line} 行流式内容，用于改变该行高度。\n"));
                        }
                        row.text = text.into();
                        model_tick.set_row_data(29, row);
                        let rev = probe.get_stream_revision();
                        probe.set_stream_revision(rev + 1);
                    }
                    30 => {
                        *phase.borrow_mut() = "settled";
                    }
                    45 => {
                        slint::quit_event_loop().unwrap();
                    }
                    _ => {}
                },
                "detached-stream" => match f {
                    20 => {
                        *phase.borrow_mut() = "wheel-up-200";
                        wheel(&probe, 200.0);
                    }
                    36..=43 => {
                        *phase.borrow_mut() = "detached-stream-growth";
                        model_tick.push(body_row(30 + (f - 36) as usize));
                        let rev = probe.get_stream_revision();
                        probe.set_stream_revision(rev + 1);
                    }
                    60 => {
                        *phase.borrow_mut() = "settled";
                    }
                    70 => {
                        slint::quit_event_loop().unwrap();
                    }
                    _ => {}
                },
                "viewport-follow" => match f {
                    12 => {
                        *phase.borrow_mut() = "composer-grows";
                        probe.set_pane_height(520.0);
                    }
                    24 => {
                        *phase.borrow_mut() = "composer-collapses";
                        probe.set_pane_height(640.0);
                    }
                    36 => {
                        *phase.borrow_mut() = "keyboard-opens";
                        probe.set_pane_height(480.0);
                    }
                    48 => {
                        *phase.borrow_mut() = "keyboard-closes";
                        probe.set_pane_height(560.0);
                    }
                    60 => {
                        *phase.borrow_mut() = "settled";
                    }
                    70 => {
                        slint::quit_event_loop().unwrap();
                    }
                    _ => {}
                },
                "restore-tail" => match f {
                    16 => {
                        *phase.borrow_mut() = "restore-tail";
                        probe.set_scroll_restore_tail(true);
                        let rev = probe.get_scroll_restore_revision();
                        probe.set_scroll_restore_revision(rev + 1);
                    }
                    34..=41 => {
                        *phase.borrow_mut() = "restored-tail-growth";
                        model_tick.push(body_row(30 + (f - 34) as usize));
                        let rev = probe.get_stream_revision();
                        probe.set_stream_revision(rev + 1);
                    }
                    55 => {
                        *phase.borrow_mut() = "settled";
                    }
                    65 => {
                        slint::quit_event_loop().unwrap();
                    }
                    _ => {}
                },
                "phase-less-return" => match f {
                    20 => {
                        *phase.borrow_mut() = "wheel-up-40";
                        wheel(&probe, 40.0);
                    }
                    40 => {
                        *phase.borrow_mut() = "phase-less-wheel-down-to-tail";
                        wheel(&probe, -40.0);
                    }
                    55 => {
                        *phase.borrow_mut() = "settled";
                    }
                    65 => {
                        slint::quit_event_loop().unwrap();
                    }
                    _ => {}
                },
                "restore-edge" => match f {
                    20 => {
                        *phase.borrow_mut() = "wheel-up-40";
                        wheel(&probe, 40.0);
                    }
                    40 => {
                        *phase.borrow_mut() = "restore-exact-tail-without-tail-flag";
                        let tail = (probe.get_visible_height() - probe.get_content_height()).min(0.0);
                        probe.set_scroll_restore_y(tail);
                        probe.set_scroll_restore_tail(false);
                        let rev = probe.get_scroll_restore_revision();
                        probe.set_scroll_restore_revision(rev + 1);
                    }
                    60..=67 => {
                        *phase.borrow_mut() = "restored-edge-growth";
                        model_tick.push(body_row(30 + (f - 60) as usize));
                        let rev = probe.get_stream_revision();
                        probe.set_stream_revision(rev + 1);
                    }
                    82 => {
                        *phase.borrow_mut() = "settled";
                    }
                    92 => {
                        slint::quit_event_loop().unwrap();
                    }
                    _ => {}
                },
                "touch-detach-return" => match f {
                    20 => {
                        *phase.borrow_mut() = "touch-press";
                        touch(&probe, 12.0, 300.0, TouchPhase::Started);
                    }
                    22 => {
                        *phase.borrow_mut() = "touch-drag-history";
                        touch(&probe, 12.0, 350.0, TouchPhase::Moved);
                    }
                    24 => { touch(&probe, 12.0, 400.0, TouchPhase::Moved); }
                    26 => { touch(&probe, 12.0, 450.0, TouchPhase::Moved); }
                    28 => { touch(&probe, 12.0, 500.0, TouchPhase::Moved); }
                    40 => {
                        *phase.borrow_mut() = "touch-release-history";
                        touch(&probe, 12.0, 500.0, TouchPhase::Ended);
                    }
                    56 => {
                        *phase.borrow_mut() = "touch-return-press";
                        touch(&probe, 12.0, 500.0, TouchPhase::Started);
                    }
                    58 => {
                        *phase.borrow_mut() = "touch-return-drag";
                        touch(&probe, 12.0, 450.0, TouchPhase::Moved);
                    }
                    60 => { touch(&probe, 12.0, 400.0, TouchPhase::Moved); }
                    62 => { touch(&probe, 12.0, 350.0, TouchPhase::Moved); }
                    64 => { touch(&probe, 12.0, 300.0, TouchPhase::Moved); }
                    76 => {
                        *phase.borrow_mut() = "touch-return-release";
                        touch(&probe, 12.0, 300.0, TouchPhase::Ended);
                    }
                    90 => {
                        *phase.borrow_mut() = "settled";
                    }
                    100 => {
                        slint::quit_event_loop().unwrap();
                    }
                    _ => {}
                },
                // Detached reader, geometry temporarily hides the reading
                // position: content shrinks, then the viewport grows.  The
                // viewport may clamp to the nearest legal offset, but the
                // reading position must survive and the viewport must return
                // to it exactly when the geometry comes back — without ever
                // re-arming follow-output.
                "detached-clamp-restore" => match f {
                    14 => {
                        *phase.borrow_mut() = "wheel-up-200";
                        wheel(&probe, 200.0);
                    }
                    20 => {
                        *phase.borrow_mut() = "reading-anchor";
                    }
                    24 => {
                        *phase.borrow_mut() = "content-shrinks";
                        while model_tick.row_count() > 12 {
                            let last = model_tick.row_count() - 1;
                            model_tick.remove(last);
                        }
                    }
                    36 => {
                        *phase.borrow_mut() = "content-regrows";
                        for i in 0..18 {
                            model_tick.push(body_row(30 + i));
                        }
                    }
                    48 => {
                        *phase.borrow_mut() = "viewport-grows";
                        probe.set_pane_height(1200.0);
                    }
                    60 => {
                        *phase.borrow_mut() = "viewport-restored";
                        probe.set_pane_height(560.0);
                    }
                    72 => {
                        *phase.borrow_mut() = "settled";
                    }
                    84 => {
                        slint::quit_event_loop().unwrap();
                    }
                    _ => {}
                },
                // Explicit restore switch: y without follow, then the tail
                // with follow, then y again.  Each request is a revision bump;
                // the value alone is not the trigger.
                "restore-y-follow-switch" => match f {
                    14 => {
                        *phase.borrow_mut() = "restore-y-detached";
                        probe.set_scroll_restore_y(-900.0);
                        probe.set_scroll_restore_tail(false);
                        let rev = probe.get_scroll_restore_revision();
                        probe.set_scroll_restore_revision(rev + 1);
                    }
                    28 => {
                        *phase.borrow_mut() = "restore-tail-follow";
                        probe.set_scroll_restore_tail(true);
                        let rev = probe.get_scroll_restore_revision();
                        probe.set_scroll_restore_revision(rev + 1);
                    }
                    42..=45 => {
                        *phase.borrow_mut() = "follow-growth";
                        model_tick.push(body_row(30 + (f - 42) as usize));
                        let rev = probe.get_stream_revision();
                        probe.set_stream_revision(rev + 1);
                    }
                    58 => {
                        *phase.borrow_mut() = "restore-y-again";
                        probe.set_scroll_restore_y(-700.0);
                        probe.set_scroll_restore_tail(false);
                        let rev = probe.get_scroll_restore_revision();
                        probe.set_scroll_restore_revision(rev + 1);
                    }
                    72..=75 => {
                        *phase.borrow_mut() = "detached-growth";
                        model_tick.push(body_row(40 + (f - 72) as usize));
                        let rev = probe.get_stream_revision();
                        probe.set_stream_revision(rev + 1);
                    }
                    88 => {
                        *phase.borrow_mut() = "settled";
                    }
                    98 => {
                        slint::quit_event_loop().unwrap();
                    }
                    _ => {}
                },
                other => panic!("unknown scenario {other}"),
            }

        }
    });

    slint::run_event_loop().unwrap();
    tick.stop();

    let frames = frames.borrow();
    let failed = match scenario.as_str() {
        "post-send-clamp" | "return-clamp" => {
            // Before the fix the clamp re-armed following; the subsequent rows
            // dragged the viewport to the new tail. After the fix the reader
            // stays where the restore/clamp left them and only the tail gap
            // grows.
            let after_clamp: Vec<&Frame> = frames.iter().filter(|f| f.frame >= 50).collect();
            let rearmed = after_clamp.iter().any(|f| f.following);
            let moved_to_tail = after_clamp
                .last()
                .map(|last| last.tail_gap < 8.0 && last.scroll_content_y < -1750.0)
                .unwrap_or(false);
            rearmed || moved_to_tail
        }
        _ => false,
    };
    let json = serde_json::json!({
        "scenario": scenario,
        "slint_version": "1.19.1",
        "mobile": true,
        "rows_count": probe.get_rows().row_count(),
        "frames": frames.iter().map(|f| serde_json::json!({
            "frame": f.frame,
            "phase": f.phase,
            "rows_column_y": f.rows_column_y,
            "scroll_content_y": f.scroll_content_y,
            "visible_y": f.visible_y,
            "content_height": f.content_height,
            "visible_height": f.visible_height,
            "tail_y": f.tail_y,
            "tail_gap": f.tail_gap,
            "max_scroll_distance": f.max_scroll_distance,
            "public_scroll_y": f.public_scroll_y,
            "scroll_y_delta": f.scroll_y_delta,
            "following": f.following,
            "back_to_latest": f.back_to_latest,
            "follow_pending": f.follow_pending,
            "gesture_frames": f.gesture_frames,
            "pane_height": f.pane_height,
            "rows": f.rows,
        })).collect::<Vec<_>>(),
        "regression": failed,
        "shots": shot_dir.to_string_lossy(),
    });
    std::fs::write(&out, serde_json::to_vec_pretty(&json).unwrap()).unwrap();
    println!(
        "{} frames={} regression={} out={}",
        scenario,
        frames.len(),
        failed,
        out.display()
    );
}

fn wheel(probe: &Probe, delta_y: f32) {
    let position = slint::LogicalPosition::new(180.0, 280.0);
    probe
        .window()
        .dispatch_event(slint::platform::WindowEvent::PointerMoved { position });
    probe
        .window()
        .dispatch_event(slint::platform::WindowEvent::PointerScrolled {
            position,
            delta_x: 0.0,
            delta_y,
        });
}

fn touch(probe: &Probe, x: f32, y: f32, phase: i_slint_core::input::TouchPhase) {
    let event = slint::platform::InternalEvent::Touch {
        id: 0,
        position: i_slint_core::graphics::euclid::point2(x, y),
        phase,
        event_time: None,
        history: Default::default(),
    };
    probe
        .window()
        .dispatch_event(slint::platform::WindowEvent::internal(event));
}
