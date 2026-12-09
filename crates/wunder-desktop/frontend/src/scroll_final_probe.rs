use crate::MainWindow;
use slint::ComponentHandle;
use std::{cell::RefCell, path::PathBuf, rc::Rc};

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

    let mut timeline = crate::timeline::Timeline::new();
    timeline.set_history(crate::demo::near_limit_rows(4, 8, false));
    timeline.begin_turn("final-scroll-fixture", "Fixture input");
    timeline.set_turn_status("正在生成…", 1);
    timeline.start_body_item("final-scroll-answer", 1);
    let section = "这是一段用于检查最终回复布局的稳定文本，包含足够的字数来触发自动换行。\n\n- 第一项：流式阶段使用纯文本。\n- 第二项：收尾阶段解析 Markdown。\n\n";
    let mut answer = section.repeat(12);
    answer.push_str("```rust\n");
    for index in 0..40 {
        answer.push_str(&format!("let fixture_{index} = \"line {index}\";\n"));
    }
    answer.push_str("```\n\n最终段落。\n");
    timeline.append_body(&answer)?;
    timeline.flush();
    app.set_timeline(timeline.model());
    app.set_follow_output(true);
    app.set_stream_updates(app.get_stream_updates().wrapping_add(1));
    app.window().take_snapshot()?;

    let timeline = Rc::new(RefCell::new(timeline));
    let samples = Rc::new(RefCell::new(Vec::<Sample>::new()));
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
            if frame == 16 {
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
            if frame == 80 {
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
                "frame={} y={:.1} tail={:.1} gap={:.1} follow={}",
                sample.frame,
                sample.scroll_y,
                sample.tail_y,
                sample.scroll_y - sample.tail_y,
                sample.follow
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    let mut failure = None;
    for sample in samples.iter().filter(|sample| sample.frame >= 16) {
        if !sample.follow {
            failure = Some(format!("frame {} disabled follow-output", sample.frame));
            break;
        }
        if (sample.scroll_y - sample.tail_y).abs() > 1.0 {
            failure = Some(format!(
                "frame {} left the tail: y={:.1}, tail={:.1}",
                sample.frame, sample.scroll_y, sample.tail_y
            ));
            break;
        }
    }
    report.push_str(&format!(
        "\n{}",
        failure.clone().unwrap_or_else(|| "PASS".into())
    ));
    std::fs::write(directory.join("scroll-final.txt"), report)?;
    if let Some(failure) = failure {
        return Err(failure.into());
    }
    println!(
        "PASS: final scroll probe wrote {}",
        directory.join("scroll-final.txt").display()
    );
    Ok(())
}
