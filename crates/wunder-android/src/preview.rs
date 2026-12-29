//! Desktop layout preview for the phone shell.
//!
//! Runs the exact `ui/mobile.slint` component with representative data, but
//! without the engine, so the transcript, composer and drawer can be reviewed
//! on a workstation (`cargo run -p wunder-android --bin wunder-android-preview`).

use slint::ComponentHandle;

fn main() {
    let ui = wunder_android::build_preview();
    // `WUNDER_PREVIEW_TOAST=<text>` paints the in-app toast so its look can be
    // reviewed here; on the phone the engine raises it and hides it after 2.6s.
    if let Ok(text) = std::env::var("WUNDER_PREVIEW_TOAST") {
        ui.set_toast(text.into());
    }
    // `WUNDER_PREVIEW_DRAFT=<text>` seeds the input card (`\n` starts a new
    // line) so its growth with the draft can be reviewed; `WUNDER_PREVIEW_IME`
    // reserves a keyboard of that many pixels, which is the layout the phone
    // shows while typing.
    if let Ok(text) = std::env::var("WUNDER_PREVIEW_DRAFT") {
        ui.set_draft(text.replace("\\n", "\n").into());
    }
    if let Ok(value) = std::env::var("WUNDER_PREVIEW_IME") {
        if let Ok(px) = value.trim().parse::<f32>() {
            ui.set_ime_height(px);
        }
    }
    // `WUNDER_PREVIEW_SNAPSHOT=<file.ppm>` renders one frame and quits; the
    // phone window cannot be grabbed by the desktop screenshot tools.
    if let Ok(path) = std::env::var("WUNDER_PREVIEW_SNAPSHOT") {
        let weak = ui.as_weak();
        let timer = slint::Timer::default();
        timer.start(
            slint::TimerMode::SingleShot,
            std::time::Duration::from_millis(700),
            move || {
                if let Some(ui) = weak.upgrade() {
                    if let Ok(frame) = ui.window().take_snapshot() {
                        let _ = write_ppm(&path, frame.as_slice(), frame.width(), frame.height());
                    }
                }
                let _ = slint::quit_event_loop();
            },
        );
        std::mem::forget(timer);
    }
    // Optional first argument opens a page for layout review: `settings`,
    // `models`, `editor`, `editor-image`, `channels`, `channel-editor`,
    // `channel-editor-weixin`, `channel-qr`（含 `-expired` / `-failed`）, the
    // first-run setup page (`env-setup`, `env-setup-error`, `env-setup-ready`),
    // or `transcript`（溢出的长对话）. `settings-live` opens the sheet after the
    // event loop has started, matching the phone's dynamic path.
    //
    // Host text layout needs a font collection: point `WUNDER_PREVIEW_FONTS` at a
    // font directory (the phone registers `/system/fonts` instead).
    // `WUNDER_PREVIEW_SCROLL_PROBE=<dir>` runs the transcript viewport probe.
    // `WUNDER_PREVIEW_COMPOSER_PROBE=<dir>` drives committed and Android IME
    // composition input through the real composer and checks its live geometry.
    // `env-setup-live` additionally loops the injection animation so the liquid
    // can be watched without the engine. `env-setup-gif` runs one 4% → 100%
    // pass; with `WUNDER_PREVIEW_FRAMES=<dir>` every frame is written as PPM so
    // the effect can be shared as a GIF on machines that hide new windows.
    let page = std::env::args().nth(1);
    if let Some(dir) = std::env::var_os("WUNDER_PREVIEW_FRAMES") {
        let dir = dir.to_string_lossy().into_owned();
        let weak = ui.as_weak();
        let mut index = 0usize;
        let timer = slint::Timer::default();
        timer.start(
            slint::TimerMode::Repeated,
            std::time::Duration::from_millis(100),
            move || {
                if let Some(ui) = weak.upgrade() {
                    if let Ok(frame) = ui.window().take_snapshot() {
                        let path = format!("{dir}/frame-{index:03}.ppm");
                        let _ = write_ppm(&path, frame.as_slice(), frame.width(), frame.height());
                    }
                }
                index += 1;
                if index >= 120 {
                    let _ = slint::quit_event_loop();
                }
            },
        );
        std::mem::forget(timer);
    }
    if page.as_deref() == Some("env-setup-finish") {
        // 安装中 → 完成的收尾：验证气泡潮；相位要持续推进，气泡才会流动。
        wunder_android::open_preview_page(&ui, "env-setup");
        let weak = ui.as_weak();
        let started = std::time::Instant::now();
        let phase_timer = slint::Timer::default();
        phase_timer.start(
            slint::TimerMode::Repeated,
            std::time::Duration::from_millis(33),
            move || {
                if let Some(ui) = weak.upgrade() {
                    let ms = started.elapsed().as_millis() as u64;
                    ui.set_env_setup_phase(ms as f32 / 4000.0);
                }
            },
        );
        std::mem::forget(phase_timer);
        let weak = ui.as_weak();
        let timer = slint::Timer::default();
        timer.start(
            slint::TimerMode::SingleShot,
            std::time::Duration::from_millis(1400),
            move || {
                if let Some(ui) = weak.upgrade() {
                    ui.set_settings_ubuntu_state("installed".into());
                    ui.set_settings_ubuntu_version("Ubuntu 24.04.1 LTS".into());
                    ui.set_env_setup_progress(100);
                }
            },
        );
        std::mem::forget(timer);
    } else if page.as_deref() == Some("env-setup-live") || page.as_deref() == Some("env-setup-gif") {
        let one_pass = page.as_deref() == Some("env-setup-gif");
        wunder_android::open_preview_page(&ui, "env-setup");
        let weak = ui.as_weak();
        let started = std::time::Instant::now();
        let timer = slint::Timer::default();
        timer.start(
            slint::TimerMode::Repeated,
            std::time::Duration::from_millis(33),
            move || {
                if let Some(ui) = weak.upgrade() {
                    let ms = started.elapsed().as_millis() as u64;
                    ui.set_env_setup_phase(ms as f32 / 4000.0);
                    let progress = if one_pass {
                        // 4% → 100% in 10.5s, matching the 120-frame capture.
                        4 + (ms as i32 * 96 / 10_500).min(96)
                    } else {
                        // 20s rise, then hold full for 2.5s so the liquid is
                        // seen reaching the top before the loop resets.
                        let phase = ms % 22_500;
                        if phase < 20_000 {
                            4 + phase as i32 / 200
                        } else {
                            100
                        }
                    };
                    ui.set_env_setup_progress(progress.min(100));
                }
            },
        );
        std::mem::forget(timer);
    } else if let Some(page) = page.as_deref() {
        if page == "settings-live" {
            let weak = ui.as_weak();
            let timer = slint::Timer::default();
            timer.start(
                slint::TimerMode::SingleShot,
                std::time::Duration::from_millis(800),
                move || {
                    if let Some(ui) = weak.upgrade() {
                        ui.set_settings_page(0);
                        ui.set_settings_open(true);
                    }
                },
            );
            std::mem::forget(timer);
        } else {
            wunder_android::open_preview_page(&ui, page);
        }
    }
    // `WUNDER_PREVIEW_HELP=<index>` 直接翻开手册的第 N 篇（配合 `help` 页），
    // 用于核对正文底部、页尾这类只有滚动到底才看得见的部分；索引按当前语言
    // 手册的目录顺序。
    if let Ok(value) = std::env::var("WUNDER_PREVIEW_HELP") {
        if let Ok(index) = value.trim().parse::<i32>() {
            ui.invoke_settings_help_open(index);
        }
    }
    // A portrait phone body; the window manager may resize it, but the first
    // frame should read at the target aspect ratio. `WUNDER_PREVIEW_SIZE=WxH`
    // renders one long frame instead, so a whole list or document can be
    // reviewed in a single snapshot without a gesture.
    let mut size = slint::PhysicalSize::new(412, 915);
    if let Ok(value) = std::env::var("WUNDER_PREVIEW_SIZE") {
        if let Some((width, height)) = value
            .split_once('x')
            .and_then(|(w, h)| Some((w.trim().parse().ok()?, h.trim().parse().ok()?)))
        {
            size = slint::PhysicalSize::new(width, height);
        }
    }
    ui.window().set_size(size);
    // `run()` does not map the window on the desktop backend; without an
    // explicit show the process renders offscreen and the screen stays empty.
    ui.show().expect("show the mobile preview");
    if let Some(dir) = std::env::var_os("WUNDER_PREVIEW_COMPOSER_PROBE") {
        let failure = run_composer_probe(&ui, std::path::PathBuf::from(dir));
        if let Some(failure) = failure {
            eprintln!("FAIL: {failure}");
            std::process::exit(1);
        }
        return;
    }
    if let Some(dir) = std::env::var_os("WUNDER_PREVIEW_SCROLL_PROBE") {
        // Real state check for the transcript viewport: drive the same Slint
        // window with a long thread and record `scroll-y` every frame.
        let failure = run_transcript_probe(&ui, std::path::PathBuf::from(dir));
        if let Some(failure) = failure {
            eprintln!("FAIL: {failure}");
            std::process::exit(1);
        }
        return;
    }
    ui.run().expect("run the mobile preview");
}

/// Whether two transcript projections are the same list of rows.
fn probe_signature(row: &wunder_android::TimelineRow) -> u64 {
    use slint::Model as _;
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    row.id.hash(&mut hasher);
    row.text.hash(&mut hasher);
    row.blocks.row_count().hash(&mut hasher);
    row.summary.hash(&mut hasher);
    row.status_kind.hash(&mut hasher);
    row.open.hash(&mut hasher);
    hasher.finish()
}

/// `WUNDER_PREVIEW_SCROLL_PROBE=<dir>`: prove the transcript viewport survives
/// a repeated projection and only moves towards the tail while rows grow.
///
/// The phone shake after a send or a thread return was caused by the shell
/// replacing the whole row model (same rows included) and re-arming follow.
/// This probe measures the two behaviours on the real `TimelineView`:
/// `set_vec` on an identical list must leave `scroll-y` where it was once the
/// shell uses the in-place diff, and an append must move the viewport
/// downwards only.
fn run_transcript_probe(
    ui: &wunder_android::MobileWindow,
    dir: std::path::PathBuf,
) -> Option<String> {
    use slint::{Model, ModelRc, Timer, TimerMode, VecModel};
    use std::cell::RefCell;
    use std::rc::Rc;

    if std::fs::create_dir_all(&dir).is_err() {
        return Some(format!("cannot create {}", dir.display()));
    }
    let rows = wunder_android::preview_transcript_rows(26);
    let model = Rc::new(VecModel::from(rows.clone()));
    ui.set_rows(ModelRc::from(model.clone()));
    ui.set_follow_output(true);

    let visible = |rows: &[wunder_android::TimelineRow]| -> Vec<wunder_android::VisibleRow> {
        rows.iter()
            .map(|row| (row.id.to_string(), probe_signature(row), row.clone()))
            .collect()
    };

    let phase = Rc::new(RefCell::new(0u32));
    let frames = Rc::new(RefCell::new(0u32));
    let log = Rc::new(RefCell::new(Vec::<String>::new()));
    let failure = Rc::new(RefCell::new(Option::<String>::None));
    let previous = Rc::new(RefCell::new(Vec::<(String, u64)>::new()));
    let tail = Rc::new(RefCell::new(0.0f32));
    let last_y = Rc::new(RefCell::new(0.0f32));
    let worst = Rc::new(RefCell::new(0.0f32));
    // Two "threads" for the A→B→A pass, plus the bounded per-thread viewport
    // memory the shell drives. A is the transcript grown above.
    let rows_a = wunder_android::preview_transcript_rows(28);
    let rows_b = wunder_android::preview_transcript_rows_named("other", 20);
    let owner_a = (0i32, "probe-a".to_string());
    let owner_b = (0i32, "probe-b".to_string());
    let viewports = Rc::new(RefCell::new(wunder_android::TranscriptViewports::default()));

    let timer = Rc::new(Timer::default());
    let weak = ui.as_weak();
    let (phase_cb, frames_cb, log_cb, failure_cb) =
        (phase.clone(), frames.clone(), log.clone(), failure.clone());
    let (previous_cb, tail_cb, last_y_cb, worst_cb) =
        (previous.clone(), tail.clone(), last_y.clone(), worst.clone());
    let rows_cb = rows.clone();
    let visible_cb = visible.clone();
    let model_cb = model.clone();
    let timer_stop = timer.clone();
    let (rows_a_cb, rows_b_cb) = (rows_a.clone(), rows_b.clone());
    let (owner_a_cb, owner_b_cb) = (owner_a.clone(), owner_b.clone());
    let viewports_cb = viewports.clone();
    timer.start(TimerMode::Repeated, std::time::Duration::from_millis(16), move || {
        let Some(ui) = weak.upgrade() else {
            let _ = slint::quit_event_loop();
            return;
        };
        *frames_cb.borrow_mut() += 1;
        let y = ui.get_transcript_scroll_y();
        // Read the phase into a local: the match must not hold a RefCell
        // borrow while an arm writes the next phase.
        let current = *phase_cb.borrow();
        match current {
            0 => {
                // Let the first layout and the follow pass settle.
                if *frames_cb.borrow() < 24 {
                    return;
                }
                *tail_cb.borrow_mut() = y;
                *last_y_cb.borrow_mut() = y;
                log_cb.borrow_mut().push(format!("tail y={y:.1}"));
                if y > -100.0 {
                    *failure_cb.borrow_mut() =
                        Some(format!("transcript did not overflow (y={y:.1})"));
                }
                *frames_cb.borrow_mut() = 0;
                *phase_cb.borrow_mut() = 1;
            }
            1 => {
                // Baseline: the old shell replaced the model with an identical
                // one. Measure without asserting; this is the bug's mechanism.
                if *frames_cb.borrow() == 1 {
                    let fresh = Rc::new(VecModel::from(rows_cb.clone()));
                    ui.set_rows(ModelRc::from(fresh));
                }
                let raised = worst_cb.borrow().max(y);
                *worst_cb.borrow_mut() = raised;
                if *frames_cb.borrow() >= 10 {
                    log_cb.borrow_mut().push(format!(
                        "baseline set_vec identical: y {:.1} -> worst {:.1}",
                        *last_y_cb.borrow(),
                        *worst_cb.borrow()
                    ));
                    // Restore the model used by the in-place path.
                    ui.set_rows(ModelRc::from(model_cb.clone()));
                    previous_cb.borrow_mut().clear();
                    ui.set_follow_output(true);
                    *frames_cb.borrow_mut() = 0;
                    *phase_cb.borrow_mut() = 2;
                }
            }
            2 => {
                // Settle after restoring the model, then prime the diff with
                // the rows the model already shows (the first apply after an
                // owner change legitimately patches every row).
                if *frames_cb.borrow() < 12 {
                    return;
                }
                let projected = visible_cb(&rows_cb);
                let changed = wunder_android::apply_projected_rows(
                    &model_cb,
                    &mut previous_cb.borrow_mut(),
                    &projected,
                );
                log_cb.borrow_mut().push(format!(
                    "prime projection: changed={changed} y={y:.1}"
                ));
                *frames_cb.borrow_mut() = 0;
                *phase_cb.borrow_mut() = 3;
            }
            3 => {
                // A second, identical projection must be a no-op and the
                // viewport must not move at all.
                if *frames_cb.borrow() == 1 {
                    let projected = visible_cb(&rows_cb);
                    let changed = wunder_android::apply_projected_rows(
                        &model_cb,
                        &mut previous_cb.borrow_mut(),
                        &projected,
                    );
                    log_cb.borrow_mut().push(format!(
                        "repeat projection: changed={changed} y={y:.1}"
                    ));
                    if changed {
                        *failure_cb.borrow_mut() =
                            Some("an identical projection reported a change".into());
                    }
                    *last_y_cb.borrow_mut() = y;
                    *worst_cb.borrow_mut() = y;
                } else {
                    let raised = worst_cb.borrow().max(y);
                    *worst_cb.borrow_mut() = raised;
                }
                if *frames_cb.borrow() >= 8 {
                    let drift = *worst_cb.borrow() - *last_y_cb.borrow();
                    log_cb.borrow_mut().push(format!("no-op drift {drift:.1}px"));
                    if drift > 1.5 {
                        *failure_cb.borrow_mut() = Some(format!(
                            "repeating the same rows moved the viewport {drift:.1}px"
                        ));
                    }
                    *frames_cb.borrow_mut() = 0;
                    *phase_cb.borrow_mut() = 4;
                }
            }
            4 => {
                // Append two rows through the in-place diff and re-arm follow,
                // exactly like a streaming frame does.
                if *frames_cb.borrow() == 1 {
                    let grown = wunder_android::preview_transcript_rows(28);
                    let projected = visible_cb(&grown);
                    let changed = wunder_android::apply_projected_rows(
                        &model_cb,
                        &mut previous_cb.borrow_mut(),
                        &projected,
                    );
                    log_cb.borrow_mut()
                        .push(format!("append two rows: changed={changed}"));
                    if !changed || model_cb.row_count() != 28 {
                        *failure_cb.borrow_mut() = Some(format!(
                            "append did not land (changed={changed} rows={})",
                            model_cb.row_count()
                        ));
                    }
                    ui.set_stream_revision(ui.get_stream_revision().wrapping_add(1));
                    *last_y_cb.borrow_mut() = y;
                } else {
                    // Growing content may only pull the viewport downwards
                    // (more negative). Any upward step is the shake.
                    let upward = y - *last_y_cb.borrow();
                    if upward > 1.5 {
                        *failure_cb.borrow_mut() = Some(format!(
                            "viewport jumped up {upward:.1}px while rows grew"
                        ));
                    }
                    if *frames_cb.borrow() == 2 {
                        log_cb.borrow_mut().push(format!(
                            "growing y {:.1} -> {:.1}",
                            *last_y_cb.borrow(),
                            y
                        ));
                    }
                    *last_y_cb.borrow_mut() = y;
                }
                if *frames_cb.borrow() >= 14 {
                    log_cb.borrow_mut().push(format!(
                        "final y={y:.1} tail was {:.1}",
                        *tail_cb.borrow()
                    ));
                    if y > -100.0 {
                        *failure_cb.borrow_mut() =
                            Some(format!("after appending the tail was lost (y={y:.1})"));
                    }
                    *frames_cb.borrow_mut() = 0;
                    *phase_cb.borrow_mut() = 5;
                }
            }
            5 => {
                // Thread A: read back into history. The shell saves exactly
                // this intended offset when the thread is left.
                if *frames_cb.borrow() == 1 {
                    ui.invoke_restore_transcript_view(-1500.0, false);
                }
                if *frames_cb.borrow() >= 8 {
                    let reading = ui.get_transcript_reading_y();
                    let follow = ui.get_follow_output();
                    log_cb.borrow_mut().push(format!(
                        "A reading y={reading:.1} follow={follow}"
                    ));
                    if (reading + 1500.0).abs() > 2.0 {
                        *failure_cb.borrow_mut() = Some(format!(
                            "A did not hold the reading offset (-1500 vs {reading:.1})"
                        ));
                    }
                    viewports_cb
                        .borrow_mut()
                        .remember(owner_a_cb.clone(), reading, follow);
                    *frames_cb.borrow_mut() = 0;
                    *phase_cb.borrow_mut() = 6;
                }
            }
            6 => {
                // Thread B was never opened: its viewport starts at its tail.
                if *frames_cb.borrow() == 1 {
                    let projected = visible_cb(&rows_b_cb);
                    let changed = wunder_android::apply_projected_rows(
                        &model_cb,
                        &mut previous_cb.borrow_mut(),
                        &projected,
                    );
                    let (target_y, follow) = viewports_cb.borrow_mut().recall(&owner_b_cb);
                    log_cb.borrow_mut().push(format!(
                        "switch to B: changed={changed} target={target_y:.1} follow={follow}"
                    ));
                    ui.invoke_restore_transcript_view(target_y, follow);
                }
                if *frames_cb.borrow() >= 12 {
                    let reading = ui.get_transcript_reading_y();
                    let follow = ui.get_follow_output();
                    log_cb.borrow_mut().push(format!(
                        "B reading y={reading:.1} scroll={y:.1} follow={follow}"
                    ));
                    if y > -100.0 {
                        *failure_cb.borrow_mut() =
                            Some(format!("B did not open at its tail (y={y:.1})"));
                    }
                    *frames_cb.borrow_mut() = 0;
                    *phase_cb.borrow_mut() = 7;
                }
            }
            7 => {
                // Back to A: the saved reading position must come back instead
                // of the viewport inheriting B's tail.
                if *frames_cb.borrow() == 1 {
                    let projected = visible_cb(&rows_a_cb);
                    let changed = wunder_android::apply_projected_rows(
                        &model_cb,
                        &mut previous_cb.borrow_mut(),
                        &projected,
                    );
                    let (target_y, follow) = viewports_cb.borrow_mut().recall(&owner_a_cb);
                    log_cb.borrow_mut().push(format!(
                        "back to A: changed={changed} target={target_y:.1} follow={follow}"
                    ));
                    if follow {
                        *failure_cb.borrow_mut() =
                            Some("A was saved reading history but restored as follow".into());
                    }
                    ui.invoke_restore_transcript_view(target_y, follow);
                }
                if *frames_cb.borrow() >= 12 {
                    let reading = ui.get_transcript_reading_y();
                    let back = ui.get_transcript_back_to_latest();
                    log_cb.borrow_mut().push(format!(
                        "A reopened reading y={reading:.1} scroll={y:.1} back={back}"
                    ));
                    if (reading + 1500.0).abs() > 2.0 {
                        *failure_cb.borrow_mut() = Some(format!(
                            "returning to A lost its offset (-1500 vs {reading:.1})"
                        ));
                    }
                    if !back {
                        *failure_cb.borrow_mut() =
                            Some("A reopened away from its tail but offered no way back".into());
                    }
                    *frames_cb.borrow_mut() = 0;
                    *phase_cb.borrow_mut() = 8;
                }
            }
            8 => {
                // Same-thread page round trip: opening and closing settings must
                // not move the transcript or drop its reading position.
                if *frames_cb.borrow() == 1 {
                    ui.set_settings_open(true);
                }
                if *frames_cb.borrow() == 10 {
                    ui.set_settings_open(false);
                }
                if *frames_cb.borrow() >= 20 {
                    let reading = ui.get_transcript_reading_y();
                    let follow = ui.get_follow_output();
                    log_cb.borrow_mut().push(format!(
                        "same-thread settings round trip reading y={reading:.1} follow={follow}"
                    ));
                    if (reading + 1500.0).abs() > 2.0 || follow {
                        *failure_cb.borrow_mut() = Some(format!(
                            "settings round trip moved the viewport (-1500/false vs {reading:.1}/{follow})"
                        ));
                    }
                    timer_stop.stop();
                    let _ = slint::quit_event_loop();
                }
            }
            _ => {}
        }
    });
    let _ = ui.run();

    let text = format!(
        "{}\n{}",
        log.borrow().join("\n"),
        failure
            .borrow()
            .clone()
            .unwrap_or_else(|| "PASS".to_string())
    );
    let _ = std::fs::write(dir.join("transcript-probe.txt"), text.as_bytes());
    let failure = failure.borrow().clone();
    if failure.is_none() {
        println!("PASS: transcript probe wrote {}", dir.display());
    }
    failure
}

fn run_composer_probe(
    ui: &wunder_android::MobileWindow,
    dir: std::path::PathBuf,
) -> Option<String> {
    use i_slint_core::input::{InternalKeyEvent, KeyEventType};
    use slint::{Timer, TimerMode};
    use std::cell::RefCell;
    use std::rc::Rc;

    if std::fs::create_dir_all(&dir).is_err() {
        return Some(format!("cannot create {}", dir.display()));
    }
    ui.set_ime_height(600.0);
    ui.set_draft("".into());
    ui.invoke_focus_editor();
    let log = Rc::new(RefCell::new(Vec::<String>::new()));
    let failure = Rc::new(RefCell::new(None::<String>));
    let timer = Rc::new(Timer::default());
    let weak = ui.as_weak();
    let (log_cb, failure_cb, timer_stop) = (log.clone(), failure.clone(), timer.clone());
    let dir_cb = dir.clone();
    let frame = Rc::new(RefCell::new(0u32));
    let frame_cb = frame.clone();
    timer.start(TimerMode::Repeated, std::time::Duration::from_millis(16), move || {
        let Some(ui) = weak.upgrade() else {
            let _ = slint::quit_event_loop();
            return;
        };
        let mut current = frame_cb.borrow_mut();
        *current += 1;
        let f = *current;
        drop(current);
        let record = |label: &str| {
            let visible_w = ui.get_editor_visible_width();
            let visible_h = ui.get_editor_visible_height();
            let input_w = ui.get_editor_input_width();
            let preferred_h = ui.get_editor_preferred_height();
            let caret_x = ui.get_editor_visual_caret_x();
            let caret_y = ui.get_editor_visual_caret_y();
            let content_x = ui.get_editor_content_x();
            let content_y = ui.get_editor_content_y();
            log_cb.borrow_mut().push(format!(
                "{label}: visible={visible_w:.1}x{visible_h:.1} input_w={input_w:.1} preferred_h={preferred_h:.1} caret={caret_x:.1},{caret_y:.1} content={content_x:.1},{content_y:.1}"
            ));
            if (input_w - visible_w).abs() > 0.5 {
                *failure_cb.borrow_mut() = Some(format!(
                    "{label}: wrapped input width {input_w:.1} != viewport {visible_w:.1}"
                ));
            }
            if matches!(label, "committed" | "composition") && preferred_h <= visible_h + 1.0 {
                *failure_cb.borrow_mut() = Some(format!(
                    "{label}: fixture did not overflow (preferred_h={preferred_h:.1}, visible_h={visible_h:.1})"
                ));
            }
            if label == "composition" && caret_y < preferred_h - 30.0 {
                *failure_cb.borrow_mut() = Some(format!(
                    "composition: logical caret {caret_y:.1} does not track visual tail at {preferred_h:.1}"
                ));
            }
            let visible_caret_y = caret_y + content_y;
            if preferred_h > visible_h + 1.0
                && (visible_caret_y < -0.5 || visible_caret_y > visible_h - 18.0)
            {
                *failure_cb.borrow_mut() = Some(format!(
                    "{label}: caret tail outside viewport (caret={caret_y:.1}, content_y={content_y:.1}, visible_h={visible_h:.1})"
                ));
            }
        };
        match f {
            20 => {
                ui.window().dispatch_event(slint::platform::WindowEvent::KeyPressed {
                    text: "普通已提交文本必须始终按输入框可视宽度自动换行，即使继续输入很多内容，最后一个字和光标也必须留在用户能看见的区域。".repeat(6).into(),
                });
            }
            40 => record("committed"),
            41 => {
                ui.set_draft("".into());
                ui.invoke_focus_editor();
            }
            50 => {
                let preedit = "组词中的文字也必须参与自动换行并跟随最后一个字；这段连续候选内容用来复现安卓输入法尚未提交时尾部被裁在输入框外的问题。".repeat(6);
                let event = InternalKeyEvent {
                    event_type: KeyEventType::UpdateComposition,
                    preedit_text: preedit.as_str().into(),
                    preedit_selection: Some(0..preedit.len() as i32),
                    replacement_range: Some(i32::MIN..i32::MAX),
                    cursor_position: Some(0),
                    anchor_position: Some(0),
                    ..Default::default()
                };
                ui.window().dispatch_event(slint::platform::WindowEvent::internal(event));
            }
            70 => {
                record("composition");
                if let Ok(frame) = ui.window().take_snapshot() {
                    let path = dir_cb.join("composer-composition.ppm");
                    let _ = write_ppm(path.to_str().unwrap(), frame.as_slice(), frame.width(), frame.height());
                }
            }
            71 => ui.set_ime_height(300.0),
            90 => {
                record("keyboard-expanded");
                ui.set_ime_height(600.0);
            }
            110 => {
                record("keyboard-restored");
                timer_stop.stop();
                let _ = slint::quit_event_loop();
            }
            _ => {}
        }
    });
    let _ = ui.run();
    let text = format!(
        "{}\n{}",
        log.borrow().join("\n"),
        failure
            .borrow()
            .clone()
            .unwrap_or_else(|| "PASS".to_string())
    );
    let _ = std::fs::write(dir.join("composer-probe.txt"), text.as_bytes());
    let result = failure.borrow().clone();
    if result.is_none() {
        println!("PASS: composer probe wrote {}", dir.display());
    }
    result
}

fn write_ppm(
    path: &str,
    pixels: &[slint::Rgba8Pixel],
    width: u32,
    height: u32,
) -> std::io::Result<()> {
    use std::io::Write;
    let mut file = std::fs::File::create(path)?;
    write!(file, "P6\n{width} {height}\n255\n")?;
    let mut rgb = Vec::with_capacity(pixels.len() * 3);
    for pixel in pixels {
        rgb.extend_from_slice(&[pixel.r, pixel.g, pixel.b]);
    }
    file.write_all(&rgb)
}
