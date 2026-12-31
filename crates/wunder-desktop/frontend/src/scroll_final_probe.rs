use crate::MainWindow;
use slint::ComponentHandle;
use std::{cell::RefCell, path::PathBuf, rc::Rc};

const STREAM_START: u32 = 16;
const STREAM_END: u32 = 115;
const FINISH: u32 = 130;
const HANDOFF: u32 = 140;
const LAST_FRAME: u32 = 160;

#[derive(Clone, Copy)]
struct Sample {
    frame: u32,
    scroll_y: f32,
    tail_y: f32,
    follow: bool,
}

pub fn run(app: &MainWindow, directory: PathBuf) -> Result<(), Box<dyn std::error::Error>> {
    std::fs::create_dir_all(&directory)?;
    crate::demo::install(app);
    app.window()
        .set_size(slint::LogicalSize::new(1200.0, 800.0));
    crate::show_main_window(app)?;

    let history_rows = crate::demo::near_limit_rows(4, 8, false);
    let mut timeline = crate::timeline::Timeline::new();
    timeline.set_history(history_rows.clone());
    timeline.begin_turn("final-scroll-fixture", "Fixture input");
    timeline.set_turn_status("正在思考…", 1);
    timeline.append_reasoning_item(
        "final-scroll-thought",
        "先完成工具步骤，再持续输出最终回复。",
    )?;
    timeline.flush();
    timeline.set_turn_status("正在生成…", 1);
    timeline.start_body_item("final-scroll-answer", 1);
    timeline.append_body("最终回复开始。\n")?;
    timeline.flush();
    app.set_timeline(timeline.model());
    app.set_follow_output(true);
    app.set_stream_updates(app.get_stream_updates().wrapping_add(1));
    app.window().take_snapshot()?;

    let timeline = Rc::new(RefCell::new(timeline));
    let samples = Rc::new(RefCell::new(Vec::<Sample>::new()));
    let history_rows_cb = history_rows;
    let timer = Rc::new(slint::Timer::default());
    let timer_weak = Rc::downgrade(&timer);
    let weak = app.as_weak();
    let frames = Rc::new(RefCell::new(0u32));
    let frames_cb = frames.clone();
    let timeline_cb = timeline.clone();
    let samples_cb = samples.clone();
    let directory_cb = directory.clone();
    timer.start(
        slint::TimerMode::Repeated,
        std::time::Duration::from_millis(16),
        move || {
            let Some(app) = weak.upgrade() else {
                let _ = slint::quit_event_loop();
                return;
            };
            *frames_cb.borrow_mut() += 1;
            let frame = *frames_cb.borrow();
            samples_cb.borrow_mut().push(Sample {
                frame,
                scroll_y: app.get_scroll_y(),
                tail_y: -app.get_max_scroll_distance(),
                follow: app.get_follow_output(),
            });
            if frame == 12 {
                let _ = crate::smoke::snapshot(&app, &directory_cb.join("final-scroll-before.png"));
            }
            if (STREAM_START..=STREAM_END).contains(&frame) {
                let mut timeline = timeline_cb.borrow_mut();
                let index = frame - STREAM_START;
                let delta = if index % 10 == 0 {
                    format!(
                        "\n第 {} 段\n\n- 流式追加会改变正文高度\n- 视口必须继续跟随最新内容\n",
                        index / 10 + 1
                    )
                } else if index == 50 {
                    "\n```rust\nfn fixture() { println!(\"streaming\"); }\n```\n\n".to_string()
                } else {
                    format!("最终回复第 {index} 行，持续输出新的内容并触发布局更新。\n")
                };
                if let Err(error) = timeline.append_body(&delta) {
                    eprintln!("final stream append failed: {error}");
                    let _ = slint::quit_event_loop();
                    return;
                }
                timeline.flush();
                app.set_stream_updates(app.get_stream_updates().wrapping_add(1));
            }
            if frame == HANDOFF {
                // A settled turn is handed over to the durable snapshot under
                // different row ids. This is the step that used to rebuild the
                // whole model while the viewport was following its tail.
                let mut durable = history_rows_cb.clone();
                let user_index = durable.len();
                durable.push(crate::demo::fixture_row(
                    crate::timeline::KIND_USER,
                    user_index,
                    "Fixture input",
                ));
                let answer = timeline_cb.borrow().last_answer();
                durable.push(crate::demo::fixture_row(
                    crate::timeline::KIND_BODY,
                    user_index + 1,
                    &answer,
                ));
                let mut borrow = timeline_cb.borrow_mut();
                borrow.publish_history(durable);
                crate::native_chat::publish_timeline_passive(&app, &borrow);
            }
            if frame == FINISH {
                let mut timeline = timeline_cb.borrow_mut();
                timeline.set_turn_stats(vec![
                    crate::TurnStatMetric {
                        key: "hashtag".into(),
                        value: "1".into(),
                    },
                    crate::TurnStatMetric {
                        key: "stopwatch".into(),
                        value: "2.0s".into(),
                    },
                    crate::TurnStatMetric {
                        key: "gauge-high".into(),
                        value: "40.0 t/s".into(),
                    },
                    crate::TurnStatMetric {
                        key: "coins".into(),
                        value: "1.0k".into(),
                    },
                ]);
                timeline.set_turn_status("任务完成", 1);
                timeline.finish(crate::timeline::Settle::Done);
                app.set_busy(false);
                app.set_stream_updates(app.get_stream_updates().wrapping_add(1));
            }
            if frame == LAST_FRAME {
                let _ = crate::smoke::snapshot(&app, &directory_cb.join("final-scroll-after.png"));
                if let Some(timer) = timer_weak.upgrade() {
                    timer.stop();
                }
                let _ = slint::quit_event_loop();
            }
        },
    );
    app.run()?;

    let samples = samples.borrow();
    let mut report = samples
        .iter()
        .filter(|sample| sample.frame >= 10)
        .map(|sample| {
            format!(
                "frame={} y={:.1} tail={:.1} gap={:.1} follow={} phase={}",
                sample.frame,
                sample.scroll_y,
                sample.tail_y,
                sample.scroll_y - sample.tail_y,
                sample.follow,
                if sample.frame < STREAM_START {
                    "before"
                } else if sample.frame <= STREAM_END {
                    "streaming"
                } else if sample.frame < FINISH {
                    "draining"
                } else {
                    "settled"
                }
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    let failure = samples
        .iter()
        .filter(|sample| sample.frame >= STREAM_START)
        .find_map(|sample| {
            if !sample.follow {
                Some(format!("frame {} disabled follow-output", sample.frame))
            } else if (sample.scroll_y - sample.tail_y).abs() > 1.0 {
                Some(format!(
                    "frame {} left the tail: y={:.1}, tail={:.1}",
                    sample.frame, sample.scroll_y, sample.tail_y
                ))
            } else if sample.scroll_y > -100.0 || sample.tail_y > -100.0 {
                // A model reset briefly removes the transcript rows: the
                // viewport and its tail both collapse to zero for a frame,
                // which the gap check alone cannot see.
                Some(format!(
                    "frame {} collapsed to the top: y={:.1}, tail={:.1}",
                    sample.frame, sample.scroll_y, sample.tail_y
                ))
            } else {
                None
            }
        });
    report.push_str(&format!(
        "\n{}",
        failure.clone().unwrap_or_else(|| "PASS".into())
    ));
    std::fs::write(directory.join("scroll-final.txt"), report)?;
    if let Some(failure) = failure {
        return Err(failure.into());
    }
    println!(
        "PASS: final stream and settle probe wrote {}",
        directory.join("scroll-final.txt").display()
    );
    Ok(())
}
