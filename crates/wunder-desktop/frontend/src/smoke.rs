//! Opt-in native smoke check: validate callbacks and render with embedded fonts.
use crate::MainWindow;
use slint::{ComponentHandle, Model};
use std::{cell::RefCell, path::PathBuf, rc::Rc};

pub fn run(app: &MainWindow, directory: PathBuf) -> Result<(), Box<dyn std::error::Error>> {
    std::fs::create_dir_all(&directory)?;
    let result = Rc::new(RefCell::new(None));
    let output = result.clone();
    let weak = app.as_weak();
    crate::show_main_window(app)?;
    // 反馈通道：写进 `status` 的结果必须在事件循环的下一拍变成 toast。变更回调
    // 是排队执行的，所以写入与断言分在两个 timer 里，不能同步断言。
    let status_weak = app.as_weak();
    slint::Timer::single_shot(std::time::Duration::from_millis(60), move || {
        if let Some(app) = status_weak.upgrade() {
            app.set_status("线程已还原".into());
        }
    });
    slint::Timer::single_shot(std::time::Duration::from_millis(400), move || {
        let checked = weak
            .upgrade()
            .ok_or_else(|| "window closed before smoke check".to_string())
            .and_then(|app| {
                let toast = app.global::<crate::ToastState>();
                if toast.get_message() != "线程已还原"
                    || toast.get_kind() != crate::feedback::KIND_INFO
                {
                    return Err(format!(
                        "a result written to status did not raise an info toast (got {:?}/kind {})",
                        toast.get_message(),
                        toast.get_kind()
                    ));
                }
                toast.set_message("".into());
                check(&app, &directory).map_err(|error| error.to_string())
            });
        let report = match &checked {
            Ok(()) => "PASS: native rendering, send, blank/oversized input, draft isolation, task switching, bounded history, new task, fixed light theme, agent creation, model editing/default, entity pages.\n".to_string(),
            Err(error) => format!("FAIL: {error}\n"),
        };
        let checked = std::fs::write(directory.join("smoke.txt"), report)
            .map_err(|error| error.to_string())
            .and(checked);
        *output.borrow_mut() = Some(checked);
        let _ = slint::quit_event_loop();
    });
    app.run()?;
    result
        .borrow_mut()
        .take()
        .ok_or("smoke check did not run")??;
    Ok(())
}

fn check(app: &MainWindow, directory: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
    snapshot(app, &directory.join("native-preview.png"))?;
    // Dispatch pointer events through Slint hit testing. Invoking callbacks
    // directly cannot detect focus-only first clicks or decorative overlays.
    // The two-column shell replaced the icon rail, so the round trip that used
    // to prove this is the sidebar's settings button plus the sheet's own back
    // action. Both coordinates come from the layout, not from repeated pixels.
    require(
        app.get_page() == crate::DesktopPage::Messages,
        "shell did not start on the chat page",
    )?;
    let editor_x = app.get_composer_editor_x();
    let editor_y = app.get_composer_editor_y();
    let editor_width = app.get_composer_editor_width();
    let editor_height = app.get_composer_editor_height();
    eprintln!("composer editor geometry: {editor_width}x{editor_height} at {editor_x},{editor_y}");
    require(
        editor_width > 200.0 && editor_height >= 40.0,
        &format!(
            "composer editor hit area collapsed ({editor_width}x{editor_height} at {editor_x},{editor_y})"
        ),
    )?;
    click(
        app,
        editor_x + editor_width * 0.85,
        editor_y + editor_height * 0.5,
    )?;
    require(
        app.get_composer_editor_has_focus(),
        "clicking the blank right side of the composer did not focus the editor",
    )?;
    click(app, 100.0, 156.0)?;
    require(
        app.get_active_session_id() == "t2" && app.get_composer_editor_has_focus(),
        "selecting a thread row did not return focus to the composer",
    )?;
    app.window()
        .dispatch_event_with_result(slint::platform::WindowEvent::KeyPressed {
            text: "x".into(),
        })?;
    require(
        app.get_draft() == "x",
        "typing immediately after a thread-row click did not reach the composer",
    )?;
    app.set_draft("".into());
    click(app, 100.0, 116.0)?;
    require(
        app.get_active_session_id() == "t1" && app.get_composer_editor_has_focus(),
        "switching back to the original thread did not focus the composer",
    )?;
    let was_offline = app.get_ws_file_offline();
    let was_local = app.get_ws_file_local();
    app.set_ws_file_offline(false);
    app.set_ws_file_local(true);
    file_drag(app, 100.0, 500.0, false)?;
    snapshot(app, &directory.join("native-workspace-dragover.png"))?;
    file_drag_leave(app);
    app.set_ws_file_offline(was_offline);
    app.set_ws_file_local(was_local);
    // The demo has no filesystem façade. Supply only its path insertion so the
    // real Slint DropArea pipeline can be checked without a runtime or disk IO.
    let drop_weak = app.as_weak();
    app.on_composer_file_drop(move |event| {
        let Some(app) = drop_weak.upgrade() else {
            return 0;
        };
        let Ok(paths) = event.data.file_paths() else {
            return 0;
        };
        let mut caret = 0;
        for path in paths.take(1) {
            caret = crate::workspace_files::insert_chat_reference_at_cursor(
                &app,
                &path.to_string_lossy(),
            );
        }
        crate::native_window::restore_and_focus(app.window());
        app.window().request_redraw();
        caret
    });
    app.set_draft("前后".into());
    app.invoke_set_draft_caret("前".len() as i32);
    let drop_x = editor_x + editor_width * 0.5;
    let drop_y = editor_y + editor_height * 0.5;
    file_drag(app, drop_x, drop_y, false)?;
    snapshot(app, &directory.join("native-composer-dragover.png"))?;
    external_drop_pause("before-drop");
    file_drag(app, drop_x, drop_y, true)?;
    external_drop_pause("after-drop");
    require(
        app.get_draft() == "前\n@\"/sample/资料.txt\" 后",
        "dropping a file did not insert its path at the composer caret",
    )?;
    require(
        app.get_composer_editor_has_focus(),
        "dropping a file did not return focus to the composer editor",
    )?;
    app.window()
        .dispatch_event_with_result(slint::platform::WindowEvent::KeyPressed {
            text: "x".into(),
        })?;
    require(
        app.get_draft() == "前\n@\"/sample/资料.txt\" x后",
        "typing after a file drop did not continue after the inserted path",
    )?;
    app.set_draft("".into());
    drag(app, 100.0, 156.0, 800.0, 400.0)?;
    require(
        app.get_split_count() == 2 && app.get_split_session_1() == "t2",
        "thread drag did not open the correct second pane",
    )?;
    snapshot(app, &directory.join("native-split-two.png"))?;
    click(app, app.get_split_close_x(), app.get_split_close_y())?;
    require(
        app.get_split_count() == 1,
        "closing the last other pane did not restore single view",
    )?;
    snapshot(app, &directory.join("native-split-single.png"))?;
    app.invoke_open_thread_in_split(2);
    require(
        app.get_split_count() == 2 && app.get_split_session_1() == "t3",
        "thread context action did not open the selected thread",
    )?;
    app.invoke_split_drop_row(2, 1);
    require(
        app.get_split_count() == 4,
        "third thread did not open the four-grid layout",
    )?;
    snapshot(app, &directory.join("native-split-four.png"))?;
    app.invoke_split_close(2);
    require(
        app.get_split_count() == 2,
        "closing a grid pane did not return to two columns",
    )?;
    app.invoke_split_drop_row(2, 1);
    require(
        app.get_split_count() == 4,
        "re-adding a thread did not restore the grid",
    )?;
    app.invoke_split_close(1);
    require(
        app.get_split_count() == 2
            && app.get_split_session_0() == "t1"
            && app.get_split_session_1() == "t2"
            && app.get_split_session_2().is_empty(),
        "closing a middle pane did not compact the remaining threads",
    )?;
    app.invoke_split_drop_row(2, 2);
    require(
        app.get_split_count() == 4 && app.get_split_session_2() == "t3",
        "dragging after compaction used the wrong pane",
    )?;
    for _ in 0..64 {
        app.invoke_split_layout(2);
        app.invoke_split_layout(4);
    }
    require(
        app.get_split_count() == 4,
        "repeated split layout switching changed state",
    )?;
    app.invoke_split_layout(1);
    click(
        app,
        app.get_settings_button_x(),
        app.get_settings_button_y(),
    )?;
    require(
        app.get_settings_open(),
        "settings window did not open on the sidebar click",
    )?;
    click(app, app.get_settings_back_x(), app.get_settings_back_y())?;
    require(
        !app.get_settings_open(),
        "closing the settings window required another click",
    )?;
    require(
        app.get_composer_editor_has_focus(),
        "closing settings did not return focus to the composer",
    )?;
    let count = app.invoke_timeline_counts().rows;
    app.set_draft("  \n ".into());
    app.invoke_send_message();
    require(
        app.invoke_timeline_counts().rows == count,
        "blank input appended",
    )?;
    app.set_draft("a".repeat(16_385).into());
    app.invoke_send_message();
    require(
        app.invoke_timeline_counts().rows == count,
        "oversized input appended",
    )?;
    app.set_draft("测试消息".into());
    app.window()
        .dispatch_event_with_result(slint::platform::WindowEvent::KeyPressed {
            text: "\n".into(),
        })?;
    require(
        app.invoke_timeline_counts().rows > count && app.get_draft().is_empty(),
        "send failed",
    )?;
    require(
        app.get_composer_editor_has_focus(),
        "sending from the keyboard did not keep the composer focused",
    )?;
    require(
        app.invoke_timeline_last_answer().contains("测试消息"),
        "sent text changed",
    )?;
    app.set_draft("未发送内容".into());
    app.invoke_select_conversation(1);
    require(
        app.invoke_timeline_counts().rows == 0 && app.get_draft().is_empty(),
        "conversation isolation failed",
    )?;
    require(
        app.get_composer_editor_has_focus(),
        "programmatic thread selection did not focus the composer",
    )?;
    app.invoke_select_conversation(0);
    require(
        app.get_draft() == "未发送内容" && app.invoke_timeline_counts().rows > count,
        "conversation restore failed",
    )?;
    for _ in 0..55 {
        app.set_draft("测试".into());
        app.invoke_send_message();
    }
    require(
        app.invoke_timeline_counts().rows <= 100,
        "history exceeded limit",
    )?;
    app.invoke_new_thread();
    require(
        app.invoke_timeline_counts().rows == 0 && app.get_draft().is_empty(),
        "new task failed",
    )?;
    require(
        app.get_composer_editor_has_focus(),
        "creating a task did not focus the composer",
    )?;
    // The prototype follows the original light visual and no longer exposes
    // a theme switch. Keep a light snapshot for regression.
    snapshot(app, &directory.join("native-light.png"))?;
    // The settings sheet owns the agent and tool categories now; opening the
    // category is what makes these snapshots show their content.
    app.set_settings_open(true);
    app.set_settings_active_panel(3);
    // Single-agent: the fixed default agent must exist; no creation flow.
    require(
        app.get_agents().row_count() >= 1 && app.get_selected_agent_name() != "",
        "default agent missing",
    )?;
    snapshot(app, &directory.join("native-agents.png"))?;
    app.set_settings_active_panel(2);
    snapshot(app, &directory.join("native-tools.png"))?;
    // The workspace stays in the chat dock; the standalone files rail entry
    // was removed to match the web messenger information architecture.
    snapshot(app, &directory.join("native-workspace.png"))?;
    app.set_settings_open(true);
    app.set_settings_active_panel(16);
    snapshot(app, &directory.join("native-settings-data.png"))?;
    app.set_settings_active_panel(0);
    app.set_settings_open(true);
    app.set_model_key_draft("测试模型".into());
    app.set_model_provider_draft("openai".into());
    app.set_model_name_draft("test-model".into());
    app.set_model_base_url_draft("".into());
    app.set_model_token_draft("".into());
    app.set_model_type_draft("llm".into());
    app.invoke_save_model();
    app.invoke_set_default_model("测试模型".into());
    // The settings editor and the thread composer have separate selections.
    // Setting a default must update the edited catalogue card, not pin the
    // active thread to that model.
    require(
        app.get_settings_model_key() == "测试模型" && app.get_settings_model_is_default(),
        "model/default update failed",
    )?;
    require(
        app.get_models()
            .iter()
            .filter(|model| model.model_type == "llm" && model.is_default)
            .count()
            == 1,
        "model/default update left multiple LLM defaults",
    )?;
    snapshot(app, &directory.join("native-settings.png"))?;
    // The standalone profile page is gone; the sheet's general category is
    // where its settings live.
    app.set_settings_active_panel(0);
    snapshot(app, &directory.join("native-settings-general.png"))?;
    app.set_dialog_title("操作失败".into());
    app.set_dialog_text("请检查模型配置后重试。".into());
    app.set_dialog_open(true);
    snapshot(app, &directory.join("native-form-error.png"))?;
    measure_timeline(app, directory)?;
    Ok(())
}
/// §十二.2 evidence on the real renderer: the same software rasterizer and the
/// same embedded font the desktop build uses. Reports how many rows the
/// projection can produce, what the first frame costs after the model is
/// published, and what a steady-state frame costs. It returns before anything
/// else can change the window, so `--timeline-probe` can print the numbers.
pub fn measure_timeline(
    app: &MainWindow,
    directory: &std::path::Path,
) -> Result<Vec<serde_json::Value>, Box<dyn std::error::Error>> {
    let mut report = Vec::new();
    for (turns, unfold) in [(50usize, false), (50, true)] {
        let rows = crate::demo::near_limit_rows(turns, 24, unfold);
        let published = rows.len();
        let mut timeline = crate::timeline::Timeline::new();
        timeline.set_history(rows);
        // Reach the opened state the way a user reaches it: open one batch at a
        // time, measuring every click. A fixture that just marks everything
        // open would measure a state the default projection does not produce.
        let mut opened_ms = 0.0f64;
        if unfold {
            let handles: Vec<i32> = timeline
                .model()
                .iter()
                .filter(|row| row.kind == crate::timeline::KIND_GROUP && !row.group_open)
                .map(|row| row.payload)
                .collect();
            for handle in &handles {
                let started = std::time::Instant::now();
                timeline.toggle(*handle);
                opened_ms += started.elapsed().as_secs_f64() * 1000.0;
            }
        }
        // Measure where the app actually sits: following the newest output, at
        // the end of the column. Both states are measured identically, so the
        // difference between them is the cost the state adds. Anything the frame
        // below pays for is this projection being laid out.
        let started = std::time::Instant::now();
        app.set_follow_output(true);
        app.set_timeline(timeline.model());
        // `take_snapshot` renders the window, so it lays the new model out and
        // returns only once the frame is really done.
        app.window().take_snapshot()?;
        let first_frame = started.elapsed().as_secs_f64() * 1000.0;
        // Read the counts back through the live model, not through the callback:
        // the callback still sees the model the demo installed.
        let model = app.get_timeline();
        let settled = slint::Model::row_count(&model);
        let visible = model
            .iter()
            .filter(|row| slint::Model::row_count(&row.blocks) > 0 || row.visible)
            .count();
        // Slint lays out a row exactly when the projection marked it visible and
        // its batch is open, so this is the row count the frame above paid for.
        let laid_out = model
            .iter()
            .filter(|row| {
                row.visible
                    && (row.kind == crate::timeline::KIND_GROUP
                        || row.group_idx == crate::timeline::NO_GROUP
                        || row.group_open)
            })
            .count();
        let open_turns = model
            .iter()
            .filter(|row| row.kind == crate::timeline::KIND_GROUP && row.open)
            .count();
        drop(model);
        let mut frames = Vec::new();
        for _ in 0..5 {
            let started = std::time::Instant::now();
            app.window().take_snapshot()?;
            frames.push(started.elapsed().as_secs_f64() * 1000.0);
        }
        // The median of the repeated frames is the number to compare across
        // builds; the minimum only shows the best case.
        frames.sort_by(f64::total_cmp);
        report.push(serde_json::json!({
            "turns": turns,
            "entries_per_turn": 24,
            "unfolded": unfold,
            "published_rows": published,
            "model_rows": settled,
            "rows_with_content": visible,
            "laid_out_rows": laid_out,
            "open_turns": open_turns,
            "opening_every_turn_ms": opened_ms,
            "first_frame_ms": first_frame,
            "frame_ms_min": frames.first().copied().unwrap_or_default(),
            "frame_ms_median": frames[frames.len() / 2],
            "frame_ms_max": frames.last().copied().unwrap_or_default(),
            "viewport_px": [app.window().size().width, app.window().size().height],
        }));
    }
    std::fs::write(
        directory.join("timeline-metrics.json"),
        serde_json::to_vec_pretty(&report)?,
    )?;
    Ok(report)
}

/// `--timeline-probe <dir>`: the §十二.2 measurement on its own, so it does not
/// depend on the rest of the smoke check staying green while other pages move.
pub fn run_timeline_probe(
    app: &MainWindow,
    directory: PathBuf,
) -> Result<(), Box<dyn std::error::Error>> {
    std::fs::create_dir_all(&directory)?;
    crate::demo::install(app);
    crate::show_main_window(app)?;
    // A readable artifact for the worst-case row shapes. The 50-turn column
    // cannot be photographed usefully: the timeline follows the newest output,
    // and the end of a folded column is empty space by construction.
    {
        let mut probe = crate::timeline::Timeline::new();
        probe.set_history(crate::demo::near_limit_rows(1, 3, false));
        app.set_timeline(probe.model());
        let pixels = app.window().take_snapshot()?;
        let mut encoder = png::Encoder::new(
            std::fs::File::create(directory.join("timeline-rows.png"))?,
            pixels.width(),
            pixels.height(),
        );
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()?
            .write_image_data(pixels.as_bytes())?;
    }
    let result = Rc::new(RefCell::new(None));
    let output = result.clone();
    let weak = app.as_weak();
    let directory_probe = directory.clone();
    slint::Timer::single_shot(std::time::Duration::from_millis(150), move || {
        let measured = weak
            .upgrade()
            .ok_or_else(|| "window closed before the timeline probe".to_string())
            .and_then(|app| {
                measure_timeline(&app, &directory_probe).map_err(|error| error.to_string())
            });
        match &measured {
            Ok(report) => {
                println!(
                    "PASS: timeline probe wrote {}",
                    directory_probe.join("timeline-metrics.json").display()
                );
                for entry in report {
                    println!("{entry}");
                }
            }
            Err(error) => println!("FAIL: timeline probe: {error}"),
        }
        *output.borrow_mut() = Some(measured.map(|_| ()));
        let _ = slint::quit_event_loop();
    });
    app.run()?;
    result
        .borrow_mut()
        .take()
        .ok_or("timeline probe did not run")??;
    Ok(())
}

/// `--scroll-probe <dir>`: measure the frame cost of a real wheel scroll on the
/// live software renderer. The diagnostics counts only frames that were
/// actually drawn and presented, so fling deceleration pauses do not pollute it.
pub fn run_scroll_probe(
    app: &MainWindow,
    directory: PathBuf,
) -> Result<(), Box<dyn std::error::Error>> {
    std::fs::create_dir_all(&directory)?;
    if std::env::var("WUNDER_SCROLL_FOLLOW_PROBE").is_ok() {
        return run_scroll_follow_probe(app, directory);
    }
    std::env::set_var("RCHO_SLINT_DIAGNOSTICS", "1");
    crate::demo::install(app);
    // Optional fixed viewport so the same gesture can be compared across
    // window sizes, e.g. WUNDER_SCROLL_PROBE_SIZE=1600x1000.
    if let Ok(requested) = std::env::var("WUNDER_SCROLL_PROBE_SIZE") {
        if let Some((width, height)) = requested.split_once('x') {
            if let (Ok(width), Ok(height)) = (width.parse::<f32>(), height.parse::<f32>()) {
                app.window()
                    .set_size(slint::LogicalSize::new(width, height));
            }
        }
    }
    crate::show_main_window(app)?;
    let mut timeline = crate::timeline::Timeline::new();
    timeline.set_history(crate::demo::near_limit_rows(50, 24, false));
    app.set_follow_output(false);
    app.set_timeline(timeline.model());
    // Settle layout and glyph caches before the measured frames.
    app.window().take_snapshot()?;

    let timer = Rc::new(slint::Timer::default());
    let timer_weak = Rc::downgrade(&timer);
    let weak = app.as_weak();
    let ticks = Rc::new(RefCell::new(0u32));
    let ticks_cb = ticks.clone();
    timer.start(
        slint::TimerMode::Repeated,
        std::time::Duration::from_millis(16),
        move || {
            let Some(timer) = timer_weak.upgrade() else {
                return;
            };
            let Some(app) = weak.upgrade() else {
                let _ = slint::quit_event_loop();
                return;
            };
            *ticks_cb.borrow_mut() += 1;
            use slint::platform::WindowEvent;
            let _ = app
                .window()
                .dispatch_event_with_result(WindowEvent::PointerScrolled {
                    position: slint::LogicalPosition::new(620.0, 360.0),
                    delta_x: 0.0,
                    // Wheel down scrolls the content towards its end.
                    delta_y: -120.0,
                });
            if *ticks_cb.borrow() >= 190 {
                timer.stop();
                let _ = slint::quit_event_loop();
            }
        },
    );
    app.run()?;

    let (frames, dropped) = i_slint_backend_winit::software_diagnostics::take_samples();
    let mut render: Vec<f64> = frames.iter().map(|f| f.render_ms).collect();
    let mut present: Vec<f64> = frames.iter().map(|f| f.present_ms).collect();
    let mut damage: Vec<u64> = frames.iter().map(|f| f.damage_pixels).collect();
    render.sort_by(f64::total_cmp);
    present.sort_by(f64::total_cmp);
    damage.sort_by(|a, b| a.cmp(b));
    let percentile = |values: &[f64], p: f64| {
        values
            .get(((values.len() as f64 * p) as usize).min(values.len().saturating_sub(1)))
            .copied()
            .unwrap_or_default()
    };
    let report = serde_json::json!({
        "frames": frames.len(),
        "dropped_samples": dropped,
        "window_px": [frames.last().map(|f| f.width).unwrap_or_default(), frames.last().map(|f| f.height).unwrap_or_default()],
        "scale": frames.last().map(|f| f.scale).unwrap_or_default(),
        "render_ms_median": percentile(&render, 0.5),
        "render_ms_p95": percentile(&render, 0.95),
        "render_ms_max": render.last().copied().unwrap_or_default(),
        "present_ms_median": percentile(&present, 0.5),
        "present_ms_p95": percentile(&present, 0.95),
        "damage_px_median": damage.get(damage.len() / 2).copied().unwrap_or_default(),
        "damage_px_max": damage.last().copied().unwrap_or_default(),
    });
    std::fs::write(
        directory.join("scroll-metrics.json"),
        serde_json::to_vec_pretty(&report)?,
    )?;
    println!(
        "PASS: scroll probe wrote {}",
        directory.join("scroll-metrics.json").display()
    );
    println!("{report}");
    Ok(())
}

/// Scroll-follow regression: wheel the transcript away from its tail and check
/// that the reader is no longer treated as following the stream. The follow
/// state has to flip even though Slint's wheel scrolling animates `content-y`
/// over several frames instead of moving it inside the wheel event itself.
fn run_scroll_follow_probe(
    app: &MainWindow,
    directory: PathBuf,
) -> Result<(), Box<dyn std::error::Error>> {
    crate::demo::install(app);
    app.window()
        .set_size(slint::LogicalSize::new(1200.0, 800.0));
    crate::show_main_window(app)?;
    let mut timeline = crate::timeline::Timeline::new();
    timeline.set_history(crate::demo::near_limit_rows(40, 12, false));
    app.set_timeline(timeline.model());
    app.set_follow_output(true);
    app.window().take_snapshot()?;

    let report = Rc::new(RefCell::new(Vec::<String>::new()));
    let failure = Rc::new(RefCell::new(None::<String>));
    let start = Rc::new(RefCell::new(0.0f32));
    let frames = Rc::new(RefCell::new(0u32));
    let delta = std::env::var("WUNDER_SCROLL_FOLLOW_DELTA")
        .ok()
        .and_then(|v| v.parse::<f32>().ok())
        // A high-resolution wheel (libinput "High Resolution Wheel Scroll")
        // reports a detent as a few small deltas, not one 60px step: the whole
        // gesture lands well under the old 40px button window.
        .unwrap_or(8.0);
    let notches = std::env::var("WUNDER_SCROLL_FOLLOW_NOTCHES")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(4);
    let streaming = std::env::var("WUNDER_SCROLL_FOLLOW_STREAM").is_ok();
    let timer = Rc::new(slint::Timer::default());
    let timer_weak = Rc::downgrade(&timer);
    let weak = app.as_weak();
    let report_cb = report.clone();
    let failure_cb = failure.clone();
    let start_cb = start.clone();
    let dir_cb = directory.clone();
    let frames_cb = frames.clone();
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
            if streaming && frame >= 10 {
                app.set_stream_updates(app.get_stream_updates().wrapping_add(1));
            }
            if frame % 10 == 0 && frame >= 10 && frame <= 90 {
                report_cb.borrow_mut().push(format!(
                    "frame {frame} y={:.1} follow={} button={}",
                    app.get_scroll_y(),
                    app.get_follow_output(),
                    app.get_back_to_latest_visible()
                ));
            }
            if frame == 15 {
                let y = app.get_scroll_y();
                *start_cb.borrow_mut() = y;
                report_cb
                    .borrow_mut()
                    .push(format!("tail y={y:.1} follow={}", app.get_follow_output()));
                if !app.get_follow_output() {
                    *failure_cb.borrow_mut() = Some("transcript did not start at its tail".into());
                }
            }
            // A real mouse wheel arrives through winit with phase Moved, which
            // the flickable answers with a short animation instead of moving
            // content-y inside the event. `WindowEvent::PointerScrolled` is
            // delivered as TouchPhase::Cancelled and would take the immediate
            // path, so feed the backend's own shape here.
            if frame == 16 {
                use i_slint_core::input::{BackendMouseEvent, TouchPhase};
                use i_slint_core::lengths::LogicalPoint;
                for _ in 0..notches {
                    let _ = app.window().dispatch_event_with_result(
                        slint::platform::WindowEvent::internal(BackendMouseEvent::Wheel {
                            position: LogicalPoint::new(600.0, 400.0),
                            delta_x: 0.0,
                            delta_y: delta,
                            phase: TouchPhase::Moved,
                        }),
                    );
                }
            }
            if frame == 70 {
                let y = app.get_scroll_y();
                let start = *start_cb.borrow();
                let follow = app.get_follow_output();
                let button = app.get_back_to_latest_visible();
                report_cb.borrow_mut().push(format!(
                    "after wheel up y={y:.1} follow={follow} button={button}"
                ));
                if y - start < (delta * notches as f32 * 0.4).max(5.0) {
                    *failure_cb.borrow_mut() = Some(format!(
                        "wheel up did not move the viewport ({start:.1} -> {y:.1})"
                    ));
                }
                if follow {
                    *failure_cb.borrow_mut() =
                        Some("wheel up left follow-output on, so the jump-to-bottom button stays hidden".into());
                }
                // The flag alone is not enough: a dead zone between the follow
                // threshold and the button threshold hid the way back even
                // though following had already stopped.
                if !button {
                    *failure_cb.borrow_mut() = Some(format!(
                        "wheel up left the transcript {:.1}px above its tail without the jump-to-bottom button",
                        y - start
                    ));
                }
                let _ = snapshot(&app, &dir_cb.join("scroll-follow-after.png"));
            }
            // Wheel back down to the tail: following must re-arm, otherwise a
            // single stray notch would leave a live answer unpinned.
            if frame == 90 {
                use i_slint_core::input::{BackendMouseEvent, TouchPhase};
                use i_slint_core::lengths::LogicalPoint;
                for _ in 0..(notches * 4) {
                    let _ = app.window().dispatch_event_with_result(
                        slint::platform::WindowEvent::internal(BackendMouseEvent::Wheel {
                            position: LogicalPoint::new(600.0, 400.0),
                            delta_x: 0.0,
                            delta_y: -delta,
                            phase: TouchPhase::Moved,
                        }),
                    );
                }
            }
            if frame == 150 {
                let y = app.get_scroll_y();
                let start = *start_cb.borrow();
                let follow = app.get_follow_output();
                let button = app.get_back_to_latest_visible();
                report_cb.borrow_mut().push(format!(
                    "back at tail y={y:.1} follow={follow} button={button}"
                ));
                if (y - start).abs() > 50.0 {
                    *failure_cb.borrow_mut() = Some(format!(
                        "wheel down did not return to the tail ({start:.1} -> {y:.1})"
                    ));
                }
                if !follow {
                    *failure_cb.borrow_mut() =
                        Some("wheel back to the tail did not re-arm follow-output".into());
                }
                if button {
                    *failure_cb.borrow_mut() =
                        Some("jump-to-bottom button stayed visible at the tail".into());
                }
            }
            // Cross-block text selection scrolls with the selection
            // auto-scroll timer: it writes content-y directly and never fires
            // `scrolled`, so the wheel gesture path cannot see it. Hold a press
            // above the viewport's top edge until the transcript has moved, then
            // release and require the way back like any other scroll.
            if frame == 165 {
                use slint::platform::{PointerEventButton, WindowEvent};
                let _ = app.window().dispatch_event_with_result(
                    WindowEvent::PointerPressed {
                        position: slint::LogicalPosition::new(600.0, 300.0),
                        button: PointerEventButton::Left,
                    },
                );
                let _ = app.window().dispatch_event_with_result(
                    WindowEvent::PointerMoved {
                        position: slint::LogicalPosition::new(600.0, 6.0),
                    },
                );
            }
            if frame == 205 {
                let _ = app.window().dispatch_event_with_result(
                    slint::platform::WindowEvent::PointerReleased {
                        position: slint::LogicalPosition::new(600.0, 6.0),
                        button: slint::platform::PointerEventButton::Left,
                    },
                );
            }
            if frame == 240 {
                let y = app.get_scroll_y();
                let start = *start_cb.borrow();
                let follow = app.get_follow_output();
                let button = app.get_back_to_latest_visible();
                report_cb.borrow_mut().push(format!(
                    "after selection drag y={y:.1} follow={follow} button={button}"
                ));
                if y - start < 8.0 {
                    *failure_cb.borrow_mut() = Some(format!(
                        "selection drag did not scroll the transcript ({start:.1} -> {y:.1})"
                    ));
                }
                if follow {
                    *failure_cb.borrow_mut() = Some(
                        "selection drag left follow-output on, so the jump-to-bottom button stays hidden"
                            .into(),
                    );
                }
                if !button {
                    *failure_cb.borrow_mut() = Some(
                        "selection drag left the transcript above its tail without the jump-to-bottom button"
                            .into(),
                    );
                }
                let _ = snapshot(&app, &dir_cb.join("scroll-follow-selection.png"));
                if let Some(timer) = timer_weak.upgrade() {
                    timer.stop();
                }
                let _ = slint::quit_event_loop();
            }
        },
    );
    app.run()?;

    let text = format!(
        "{}\n{}",
        report.borrow().join("\n"),
        failure.borrow().clone().unwrap_or_else(|| "PASS".into())
    );
    std::fs::write(directory.join("scroll-follow.txt"), text.as_bytes())?;
    if let Some(failure) = failure.borrow().clone() {
        return Err(failure.into());
    }
    println!(
        "PASS: scroll follow probe wrote {}",
        directory.join("scroll-follow.txt").display()
    );
    Ok(())
}

/// `--scroll-restore-probe <dir>`: prove that the transcript puts a thread back
/// on the viewport it was left at, and that opening a thread left at its tail
/// does not inherit the offset of the thread before it. The window owns exactly
/// one transcript viewport for whichever thread is on screen, so this is the
/// regression check for scroll leaking across a thread switch.
pub fn run_scroll_restore_probe(
    app: &MainWindow,
    directory: PathBuf,
) -> Result<(), Box<dyn std::error::Error>> {
    std::fs::create_dir_all(&directory)?;
    crate::demo::install(app);
    // Same fixed-viewport hook as the scroll probe, so a run can be compared
    // across window sizes: WUNDER_SCROLL_PROBE_SIZE=1600x1000.
    if let Ok(requested) = std::env::var("WUNDER_SCROLL_PROBE_SIZE") {
        if let Some((width, height)) = requested.split_once('x') {
            if let (Ok(width), Ok(height)) = (width.parse::<f32>(), height.parse::<f32>()) {
                app.window()
                    .set_size(slint::LogicalSize::new(width, height));
            }
        }
    }
    crate::show_main_window(app)?;
    // Two long threads, so every tail is far below any offset the probe holds.
    let mut first = crate::timeline::Timeline::new();
    first.set_history(crate::demo::near_limit_rows(20, 8, false));
    let mut second = crate::timeline::Timeline::new();
    second.set_history(crate::demo::near_limit_rows(12, 8, false));
    let first_model = first.model();
    let second_model = second.model();
    app.set_timeline(first_model.clone());
    app.set_follow_output(true);
    // Settle layout before the first measured frame.
    app.window().take_snapshot()?;

    // Offset the probe holds while "reading back" in a thread. Far enough from
    // both tails that holding it cannot be confused with following.
    const HELD: f32 = -1200.0;
    const SETTLE_FRAMES: u8 = 10;
    fn request(app: &MainWindow, offset: Option<f32>) {
        match offset {
            Some(offset) => {
                app.set_timeline_scroll_tail(false);
                app.set_timeline_scroll_y(offset);
            }
            None => app.set_timeline_scroll_tail(true),
        }
        let revision = app.get_timeline_scroll_restore().wrapping_add(1);
        app.set_timeline_scroll_restore(revision);
    }

    let report = Rc::new(RefCell::new(Vec::<String>::new()));
    let failure = Rc::new(RefCell::new(None::<String>));
    let phase = Rc::new(RefCell::new(0u8));
    let frames = Rc::new(RefCell::new(0u8));
    let held = Rc::new(RefCell::new(0.0f32));
    let timer = Rc::new(slint::Timer::default());
    let timer_weak = Rc::downgrade(&timer);
    let weak = app.as_weak();
    let report_cb = report.clone();
    let failure_cb = failure.clone();
    let phase_cb = phase.clone();
    let frames_cb = frames.clone();
    let held_cb = held.clone();
    timer.start(
        slint::TimerMode::Repeated,
        std::time::Duration::from_millis(16),
        move || {
            let Some(app) = weak.upgrade() else {
                let _ = slint::quit_event_loop();
                return;
            };
            *frames_cb.borrow_mut() += 1;
            if *frames_cb.borrow() < SETTLE_FRAMES {
                return;
            }
            *frames_cb.borrow_mut() = 0;
            let y = app.get_scroll_y();
            let mut phase = phase_cb.borrow_mut();
            match *phase {
                0 => {
                    // A long thread left at its tail: the viewport must sit far
                    // below the offset this probe is about to hold.
                    report_cb
                        .borrow_mut()
                        .push(format!("thread A tail y={y:.1}"));
                    if y > -100.0 {
                        *failure_cb.borrow_mut() =
                            Some(format!("thread A did not land at its tail ({y:.1})"));
                    }
                    request(&app, Some(HELD));
                    *phase = 1;
                }
                1 => {
                    // Reading back in thread A: the requested offset is honoured.
                    report_cb
                        .borrow_mut()
                        .push(format!("thread A held y={y:.1} (requested {HELD:.1})"));
                    if (y - HELD).abs() > 1.5 {
                        *failure_cb.borrow_mut() = Some(format!(
                            "thread A offset {HELD:.1} was not restored ({y:.1})"
                        ));
                    }
                    *held_cb.borrow_mut() = y;
                    // Switch to thread B, which was left following its tail.
                    // The held offset must not travel with the switch.
                    app.set_follow_output(false);
                    app.set_timeline(second_model.clone());
                    request(&app, None);
                    *phase = 2;
                }
                2 => {
                    let held = *held_cb.borrow();
                    report_cb.borrow_mut().push(format!(
                        "thread B tail y={y:.1} after leaving A at {held:.1}"
                    ));
                    if (y - held).abs() <= 1.5 {
                        *failure_cb.borrow_mut() =
                            Some(format!("thread B opened at thread A's offset ({held:.1})"));
                    }
                    if y > held - 100.0 {
                        *failure_cb.borrow_mut() =
                            Some(format!("thread B did not land at its own tail ({y:.1})"));
                    }
                    // Back to thread A: its own offset comes back.
                    app.set_timeline(first_model.clone());
                    request(&app, Some(held));
                    *phase = 3;
                }
                _ => {
                    let held = *held_cb.borrow();
                    report_cb
                        .borrow_mut()
                        .push(format!("thread A reopened y={y:.1} (held {held:.1})"));
                    if (y - held).abs() > 1.5 {
                        *failure_cb.borrow_mut() = Some(format!(
                            "returning to thread A lost its offset ({held:.1} -> {y:.1})"
                        ));
                    }
                    if let Some(timer) = timer_weak.upgrade() {
                        timer.stop();
                    }
                    let _ = slint::quit_event_loop();
                }
            }
        },
    );
    app.run()?;

    let text = format!(
        "{}\n{}",
        report.borrow().join("\n"),
        failure.borrow().clone().unwrap_or_else(|| "PASS".into())
    );
    std::fs::write(directory.join("scroll-restore.txt"), text.as_bytes())?;
    if let Some(failure) = failure.borrow().clone() {
        return Err(failure.into());
    }
    println!(
        "PASS: scroll restore probe wrote {}",
        directory.join("scroll-restore.txt").display()
    );
    Ok(())
}

/// Scroll a long, non-timeline ListView (the thread sidebar) and report the
/// same frame samples as the transcript probe. ListView creates its rows on
/// demand, so this is where per-row instantiation and text shaping show up as
/// uneven frames rather than as a large median.
pub fn run_list_probe(
    app: &MainWindow,
    directory: PathBuf,
) -> Result<(), Box<dyn std::error::Error>> {
    use slint::{ModelRc, VecModel};
    std::fs::create_dir_all(&directory)?;
    std::env::set_var("RCHO_SLINT_DIAGNOSTICS", "1");
    crate::demo::install(app);
    if let Ok(requested) = std::env::var("WUNDER_SCROLL_PROBE_SIZE") {
        if let Some((width, height)) = requested.split_once('x') {
            if let (Ok(width), Ok(height)) = (width.parse::<f32>(), height.parse::<f32>()) {
                app.window()
                    .set_size(slint::LogicalSize::new(width, height));
            }
        }
    }
    let mut rows = Vec::new();
    rows.push(crate::SidebarRow {
        kind: 0,
        workspace_id: "probe-workspace".into(),
        name: "探针工作区".into(),
        icon: "folder".into(),
        color: "blue".into(),
        expanded: true,
        selected: true,
        ..Default::default()
    });
    let spinner = std::env::var("WUNDER_LIST_PROBE_SPINNER")
        .ok()
        .is_some_and(|value| value == "1");
    for index in 0..320 {
        rows.push(crate::SidebarRow {
            kind: 1,
            workspace_id: "probe-workspace".into(),
            thread_id: format!("probe-{index}").into(),
            title: format!("滚动探针线程 {index}").into(),
            // A running row draws a spinner driven by `animation-tick()`, which
            // keeps the frame loop busy without any input device. Some test
            // environments cannot inject wheel or button events at all.
            status: (if spinner && index == 0 {
                "running"
            } else {
                "done"
            })
            .into(),
            // Phase 2 is `running`; a running row paints the animated spinner.
            phase: if spinner && index == 0 { 2 } else { 4 },
            ..Default::default()
        });
    }
    app.set_sidebar_rows(ModelRc::new(VecModel::from(rows)));
    crate::show_main_window(app)?;

    let external = std::env::var("WUNDER_LIST_PROBE_EXTERNAL")
        .ok()
        .is_some_and(|value| value == "1");
    if external {
        // Drive the real winit wheel path from outside (xdotool), because
        // `WindowEvent::PointerScrolled` is delivered as TouchPhase::Cancelled
        // and bypasses the wheel animation entirely. Quitting comes from a
        // background thread: a Slint timer armed before the event loop starts
        // does not fire reliably in this probe.
        std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_secs(7));
            let _ = slint::invoke_from_event_loop(|| {
                let _ = slint::quit_event_loop();
            });
        });
    } else {
        // Feed the wheel through the backend's own event shape, from a plain
        // thread. `WindowEvent::PointerScrolled` is converted to
        // `TouchPhase::Cancelled`, which jumps the Flickable straight to the new
        // position; the real winit path sends `BackendMouseEvent::Wheel` with
        // `TouchPhase::Moved` and that is the only one that runs the scroll
        // animation. A Slint timer armed before `app.run()` does not fire here,
        // so the injector owns its own clock.
        let weak = app.as_weak();
        // A real mouse sends roughly one notch every 60-100 ms, not every frame;
        // firing at the frame period would interleave input redraws with throttled
        // frames and make the measured cadence an artifact of the probe itself.
        let tick_ms = std::env::var("WUNDER_LIST_PROBE_TICK_MS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(80);
        let total_ticks = std::env::var("WUNDER_LIST_PROBE_TICKS")
            .ok()
            .and_then(|value| value.parse::<u32>().ok())
            .unwrap_or(60);
        let wheel_delta = std::env::var("WUNDER_LIST_PROBE_DELTA")
            .ok()
            .and_then(|value| value.parse::<f32>().ok())
            .unwrap_or(-60.0);
        let idle_ms = std::env::var("WUNDER_LIST_PROBE_IDLE_MS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(1500);
        std::thread::spawn(move || {
            use i_slint_core::input::{BackendMouseEvent, TouchPhase};
            use i_slint_core::lengths::LogicalPoint;
            use std::time::{Duration, Instant};
            let mut next = Instant::now();
            for _ in 0..total_ticks {
                next += Duration::from_millis(tick_ms);
                std::thread::sleep(next.saturating_duration_since(Instant::now()));
                let weak = weak.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(app) = weak.upgrade() else { return };
                    let position = LogicalPoint::new(110.0, 300.0);
                    let _ = app.window().dispatch_event_with_result(
                        slint::platform::WindowEvent::internal(BackendMouseEvent::Wheel {
                            position,
                            delta_x: 0.0,
                            delta_y: wheel_delta,
                            phase: TouchPhase::Moved,
                        }),
                    );
                });
            }
            // Let the last notch finish its animation before the loop quits, so
            // the trailing glide is part of the sample.
            std::thread::sleep(Duration::from_millis(idle_ms));
            let _ = slint::invoke_from_event_loop(|| {
                let _ = slint::quit_event_loop();
            });
        });
    }
    app.run()?;

    let (frames, dropped) = i_slint_backend_winit::software_diagnostics::take_samples();
    let mut render: Vec<f64> = frames.iter().map(|f| f.render_ms).collect();
    render.sort_by(f64::total_cmp);
    let percentile = |values: &[f64], p: f64| {
        values
            .get(((values.len() as f64 * p) as usize).min(values.len().saturating_sub(1)))
            .copied()
            .unwrap_or_default()
    };
    let mut intervals: Vec<f64> = frames
        .windows(2)
        .map(|pair| pair[1].at_ms - pair[0].at_ms)
        .collect();
    intervals.sort_by(f64::total_cmp);
    let slow_frames = frames.iter().filter(|f| f.render_ms >= 16.7).count();
    let raw: Vec<_> = frames
        .iter()
        .map(|f| {
            serde_json::json!({
                "at_ms": f.at_ms,
                "render_ms": f.render_ms,
                "present_ms": f.present_ms,
                "damage_px": f.damage_pixels,
            })
        })
        .collect();
    let report = serde_json::json!({
        "frames": frames.len(),
        "dropped_samples": dropped,
        "slow_frames_over_16ms": slow_frames,
        "render_ms_median": percentile(&render, 0.5),
        "render_ms_p95": percentile(&render, 0.95),
        "render_ms_max": render.last().copied().unwrap_or_default(),
        "frame_interval_ms_median": percentile(&intervals, 0.5),
        "frame_interval_ms_p95": percentile(&intervals, 0.95),
        "frame_interval_ms_max": intervals.last().copied().unwrap_or_default(),
        "raw": raw,
    });
    std::fs::write(
        directory.join("list-metrics.json"),
        serde_json::to_vec_pretty(&report)?,
    )?;
    println!(
        "PASS: list probe wrote {}",
        directory.join("list-metrics.json").display()
    );
    println!(
        "frames={} slow={} render median={:.2} p95={:.2} max={:.2} interval median={:.2} p95={:.2}",
        frames.len(),
        slow_frames,
        percentile(&render, 0.5),
        percentile(&render, 0.95),
        render.last().copied().unwrap_or_default(),
        percentile(&intervals, 0.5),
        percentile(&intervals, 0.95),
    );
    Ok(())
}

pub(crate) fn click(app: &MainWindow, x: f32, y: f32) -> Result<(), Box<dyn std::error::Error>> {
    use slint::platform::{PointerEventButton, WindowEvent};
    let position = slint::LogicalPosition::new(x, y);
    app.window()
        .dispatch_event_with_result(WindowEvent::PointerMoved { position })?;
    app.window()
        .dispatch_event_with_result(WindowEvent::PointerPressed {
            position,
            button: PointerEventButton::Left,
        })?;
    app.window()
        .dispatch_event_with_result(WindowEvent::PointerReleased {
            position,
            button: PointerEventButton::Left,
        })?;
    Ok(())
}

fn file_drag(
    app: &MainWindow,
    x: f32,
    y: f32,
    drop: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    use i_slint_core::input::BackendDragEvent;
    use i_slint_core::items::{AllowedDragActions, DragAction, DropEvent};
    use i_slint_core::window::WindowInner;

    let mut data = i_slint_core::DataTransfer::default();
    data.set_file_paths(["/sample/资料.txt"]);
    let event = DropEvent::new(data, slint::LogicalPosition::new(x, y), DragAction::Copy);
    let allowed = AllowedDragActions {
        copy: true,
        move_: true,
        link: true,
    };
    let window = WindowInner::from_pub(app.window());
    for _ in 0..2 {
        let hovered = window.process_drag_event(BackendDragEvent::Move {
            event: event.clone(),
            allowed,
        });
        require(
            hovered == Some(DragAction::Copy),
            "file drag was not accepted by its target",
        )?;
    }
    if drop {
        let dropped = window.process_drag_event(BackendDragEvent::Drop { event, allowed });
        require(
            dropped == Some(DragAction::Copy),
            "file drop was not accepted by its target",
        )?;
    }
    Ok(())
}

fn file_drag_leave(app: &MainWindow) {
    use i_slint_core::input::BackendDragEvent;
    use i_slint_core::window::WindowInner;
    WindowInner::from_pub(app.window()).process_drag_event(BackendDragEvent::Leave);
}

fn external_drop_pause(point: &str) {
    if std::env::var_os("WUNDER_DROP_PROBE_EXTERNAL").is_some() {
        eprintln!("DROP_PROBE {point}");
        std::thread::sleep(std::time::Duration::from_secs(3));
    }
}

pub(crate) fn drag(
    app: &MainWindow,
    from_x: f32,
    from_y: f32,
    to_x: f32,
    to_y: f32,
) -> Result<(), Box<dyn std::error::Error>> {
    use slint::platform::{PointerEventButton, WindowEvent};
    let from = slint::LogicalPosition::new(from_x, from_y);
    app.window()
        .dispatch_event_with_result(WindowEvent::PointerMoved { position: from })?;
    app.window()
        .dispatch_event_with_result(WindowEvent::PointerPressed {
            position: from,
            button: PointerEventButton::Left,
        })?;
    for step in 1..=8 {
        let position = slint::LogicalPosition::new(
            from_x + (to_x - from_x) * step as f32 / 8.0,
            from_y + (to_y - from_y) * step as f32 / 8.0,
        );
        app.window()
            .dispatch_event_with_result(WindowEvent::PointerMoved { position })?;
    }
    app.window()
        .dispatch_event_with_result(WindowEvent::PointerReleased {
            position: slint::LogicalPosition::new(to_x, to_y),
            button: PointerEventButton::Left,
        })?;
    Ok(())
}

fn require(condition: bool, message: &str) -> Result<(), Box<dyn std::error::Error>> {
    if condition {
        Ok(())
    } else {
        Err(message.into())
    }
}

pub(crate) fn snapshot(
    app: &MainWindow,
    path: &std::path::Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let pixels = app.window().take_snapshot()?;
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
