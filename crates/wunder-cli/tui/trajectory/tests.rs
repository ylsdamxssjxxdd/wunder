use super::super::snapshot_tests::{TempRoot, fixture_app};
use super::*;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{Terminal, backend::TestBackend};
use serde_json::json;

fn rows(start: i64, end: i64) -> Vec<TrajectoryViewRow> {
    (start..end)
        .map(|n| TrajectoryViewRow {
            item_id: format!("fixture-item-{n}"),
            root_turn_id: format!("root-{}", n / 10),
            turn_id: format!("root-{}", n / 10),
            user_round: n / 10,
            created_seq: n,
            kind: "assistant_message".into(),
            status: "completed".into(),
            started_at: n as f64,
            completed_at: Some(n as f64 + 0.5),
            summary: format!("record {n}"),
            ..Default::default()
        })
        .collect()
}
#[test]
fn trajectory_window_preserves_anchor_and_reads_evicted_directions() {
    let mut v = TrajectoryView::new("fixture-thread".into());
    v.apply_page(
        Direction::Latest,
        ThreadViewPage {
            trajectory: rows(100, 700),
            has_more: true,
            ..Default::default()
        },
    );
    v.selected = 0;
    let id = v.row().unwrap().item_id.clone();
    v.apply_page(
        Direction::Older,
        ThreadViewPage {
            trajectory: rows(20, 100),
            has_more: true,
            ..Default::default()
        },
    );
    assert_eq!(v.rows.len(), MAX_ROWS);
    assert_eq!(v.rows[0].created_seq, 20);
    assert_eq!(v.row().unwrap().item_id, id);
    assert!(v.newer);
    v.apply_page(
        Direction::Newer,
        ThreadViewPage {
            trajectory: rows(620, 700),
            has_newer: false,
            ..Default::default()
        },
    );
    assert_eq!(v.rows[0].created_seq, 100);
    assert!(!v.newer);
    assert!(v.older);
}
#[test]
fn trajectory_timeline_respects_time_gaps_and_model_lane() {
    assert_eq!(coordinate(10., (0., 100.), 101), 10);
    assert_eq!(coordinate(90., (0., 100.), 101), 90);
    assert_eq!(lane("model_call"), 1);
    let mut v = TrajectoryView::new("fixture-thread".into());
    v.rows = rows(100, 110);
    // row_span 把持久化的秒投影成毫秒；让 fixture 仍落在瓦片区间内。
    for row in &mut v.rows {
        row.started_at /= 1000.0;
        row.completed_at = Some(row.started_at + 0.0005);
    }
    v.tiles = vec![TrajectoryTile {
        start: 10.,
        end: 200.,
        bucket: 0,
        count: 10,
        ..Default::default()
    }];
    v.duration = true;
    assert_eq!(v.domain(), (10., 200.));
    v.zoom = 2;
    assert!((v.domain().1 - v.domain().0 - 47.5).abs() < 0.01);
}
#[test]
fn full_domain_axis_stays_fixed_across_ledger_pages() {
    let axis = ThreadViewAxis {
        seq_start: 1,
        seq_end: 12_000,
        time_start_ms: 1_800_000_000_000.0,
        time_end_ms: 1_800_072_000_000.0,
        total_events: 12_000,
        bucket_width: 24,
        turns: vec![
            wunder_server::stable_core::thread_view::TrajectoryAxisTurn {
                round: 120,
                seq: 11_900,
                time_ms: 1_800_071_000_000.0,
            },
        ],
        complete: true,
    };
    let mut v = TrajectoryView::new("fixture-thread".into());
    v.apply_page(
        Direction::Latest,
        ThreadViewPage {
            trajectory: rows(100, 180),
            axis: axis.clone(),
            tiles: vec![TrajectoryTile {
                bucket: 0,
                count: 40,
                start: 1_800_000_000_000.0,
                end: 1_800_000_300_000.0,
                ..Default::default()
            }],
            ..Default::default()
        },
    );
    let first = v.domain_bounds();
    v.apply_page(
        Direction::Older,
        ThreadViewPage {
            trajectory: rows(20, 100),
            axis,
            ..Default::default()
        },
    );
    assert_eq!(v.domain_bounds(), first);
    assert_eq!(v.tile_size(), 24.0);
    assert_eq!(v.axis.turns.len(), 1);
    v.duration = true;
    assert_eq!(
        v.domain_bounds(),
        (1_800_000_000_000.0, 1_800_072_000_000.0)
    );
}

#[test]
fn trajectory_step_token_bars_track_total_and_increment() {
    let usage_row = |seq: i64, stats: Option<serde_json::Value>| TrajectoryViewRow {
        item_id: format!("fixture-usage-{seq}"),
        root_turn_id: "root-0".into(),
        turn_id: "root-0".into(),
        user_round: 0,
        created_seq: seq,
        kind: "assistant_message".into(),
        status: "completed".into(),
        started_at: seq as f64,
        stats,
        ..Default::default()
    };
    let mut v = TrajectoryView::new("fixture-thread".into());
    v.rows = vec![
        usage_row(0, Some(json!({"input_tokens": 3200, "output_tokens": 480}))),
        // 输入含累积上下文：本步新增 = 7,000 − 3,680 = 3,320
        usage_row(
            1,
            Some(json!({"input_tokens": 5400, "output_tokens": 1600})),
        ),
        // 未上报：画基线，不参与增量链
        usage_row(2, None),
        // 压缩后总量回落：增量钳为 0
        usage_row(3, Some(json!({"input_tokens": 2000, "output_tokens": 200}))),
        usage_row(4, Some(json!({"input_tokens": 6000, "output_tokens": 400}))),
        // 非模型请求行不产生柱子
        TrajectoryViewRow {
            kind: "tool_call".into(),
            ..usage_row(5, Some(json!({"input_tokens": 99999})))
        },
    ];
    let steps = view::step_token_bars(&v);
    let deltas: Vec<Option<f64>> = steps
        .bars
        .iter()
        .map(|(_, bar)| bar.map(|(_, delta)| delta))
        .collect();
    let totals: Vec<Option<f64>> = steps
        .bars
        .iter()
        .map(|(_, bar)| bar.map(|(total, _)| total))
        .collect();
    assert_eq!(
        deltas,
        vec![Some(3680.0), Some(3320.0), None, Some(0.0), Some(4200.0)]
    );
    assert_eq!(
        totals,
        vec![Some(3680.0), Some(7000.0), None, Some(2200.0), Some(6400.0)]
    );
    assert!((steps.delta_sum - 11200.0).abs() < 1e-9);
    assert!((steps.total_sum - 19280.0).abs() < 1e-9);
}
/// 同一份 message_stats 里 `usage` 是单步、`round_usage` 是整轮累计。某步
/// 没有上报缓存分项时必须保持未知，不能借累计值造出假峰。
#[test]
fn trajectory_step_bars_keep_one_usage_scope_per_request() {
    let usage_row = |seq: i64, stats: serde_json::Value| TrajectoryViewRow {
        item_id: format!("fixture-scope-{seq}"),
        root_turn_id: "root-0".into(),
        turn_id: "root-0".into(),
        user_round: 0,
        created_seq: seq,
        kind: "assistant_message".into(),
        status: "completed".into(),
        started_at: seq as f64,
        stats: Some(stats),
        ..Default::default()
    };
    let mut v = TrajectoryView::new("fixture-thread".into());
    v.rows = vec![
        usage_row(
            0,
            json!({
                "usage": {
                    "input_tokens": 8000, "cache_read_tokens": 2000,
                    "cache_write_tokens": 500, "output_tokens": 300, "total_tokens": 10800
                },
                "round_usage": {
                    "input_tokens": 8000, "cache_read_tokens": 2000,
                    "cache_write_tokens": 500, "output_tokens": 300, "total_tokens": 10800
                }
            }),
        ),
        // 这一步只上报输入/输出；累计快照里的 52k 缓存读属于整轮，不属于本步。
        usage_row(
            1,
            json!({
                "usage": {"input_tokens": 9000, "output_tokens": 400, "total_tokens": 9400},
                "round_usage": {
                    "input_tokens": 17000, "cache_read_tokens": 52000,
                    "cache_write_tokens": 500, "output_tokens": 700, "total_tokens": 70200
                }
            }),
        ),
    ];
    let steps = view::step_token_bars(&v);
    let totals: Vec<Option<f64>> = steps
        .bars
        .iter()
        .map(|(_, bar)| bar.map(|(total, _)| total))
        .collect();
    let deltas: Vec<Option<f64>> = steps
        .bars
        .iter()
        .map(|(_, bar)| bar.map(|(_, delta)| delta))
        .collect();
    assert_eq!(totals, vec![Some(10800.0), Some(9400.0)]);
    assert_eq!(deltas, vec![Some(10800.0), Some(0.0)]);
    assert!((steps.total_sum - 20200.0).abs() < 1e-9);
    assert!((steps.delta_sum - 10800.0).abs() < 1e-9);
}
/// 台账 tokens 列与直方图同源：单步缺失的缓存分项不会被累计值补上。
#[tokio::test]
async fn trajectory_ledger_reports_step_total_without_borrowing_round_usage() {
    let root = TempRoot::new("trajectory-step-total");
    let mut app = fixture_app(root.path()).await;
    let mut v = TrajectoryView::new("fixture-thread".into());
    v.rows = vec![TrajectoryViewRow {
        item_id: "fixture-step-total".into(),
        root_turn_id: "root-0".into(),
        turn_id: "root-0".into(),
        user_round: 0,
        created_seq: 0,
        kind: "assistant_message".into(),
        status: "completed".into(),
        summary: "fixture step".into(),
        started_at: 0.0,
        completed_at: Some(0.5),
        stats: Some(json!({
            "usage": {"input_tokens": 9000, "output_tokens": 400, "total_tokens": 9400},
            "round_usage": {
                "input_tokens": 17000, "cache_read_tokens": 52000,
                "cache_write_tokens": 500, "output_tokens": 700, "total_tokens": 70200
            }
        })),
        ..Default::default()
    }];
    app.trajectory_view = Some(v);
    let text = render(&mut app, 140, 30);
    // 台账 tokens 列宽 7：只认列内的 9.4k（直方图汇总是“9.4k tok”，只有一个空格）。
    assert!(text.contains("9.4k   "), "{text}");
    assert!(!text.contains("61.9k"), "{text}");
}
/// 台账优先展示同一份单步统计自己上报的 total_tokens（含思考或仅有总和），
/// 直方图仍只按分项 `bar_total`，不用合计值拼凑缺失分项。
#[test]
fn trajectory_ledger_prefers_reported_total_while_bars_use_buckets() {
    let row = |stats: serde_json::Value| TrajectoryViewRow {
        item_id: "fixture-reported-total".into(),
        root_turn_id: "root-0".into(),
        turn_id: "root-0".into(),
        user_round: 0,
        created_seq: 0,
        kind: "assistant_message".into(),
        status: "completed".into(),
        started_at: 0.0,
        stats: Some(stats),
        ..Default::default()
    };
    let with_think = row(json!({
        "usage": {
            "input_tokens": 100, "output_tokens": 50,
            "reasoning_tokens": 200, "total_tokens": 350
        }
    }));
    assert_eq!(view::token_text(&with_think), "350");
    let mut v = TrajectoryView::new("fixture-thread".into());
    v.rows = vec![with_think];
    assert_eq!(view::step_token_bars(&v).bars[0].1, Some((150.0, 150.0)));
    // 只有总和的旧记录：台账可读，直方图不拿总数拼分项。
    let total_only = row(json!({"usage": {"total_tokens": 5120}}));
    assert_eq!(view::token_text(&total_only), "5.1k");
    let mut v = TrajectoryView::new("fixture-thread".into());
    v.rows = vec![total_only];
    assert_eq!(view::step_token_bars(&v).bars[0].1, None);
    // 没有合计才退回柱值；未知保持未知。
    assert_eq!(
        view::token_text(&row(json!({"usage": {"input_tokens": 9000, "output_tokens": 400}}))),
        "9.4k"
    );
    assert_eq!(view::token_text(&row(json!({"usage": {}}))), "—");
}
#[tokio::test]
async fn trajectory_tokenbars_render_and_toggle() {
    let root = TempRoot::new("trajectory-tokenbars");
    let mut app = fixture_app(root.path()).await;
    let usage_row = |seq: i64, input: i64, output: i64| TrajectoryViewRow {
        item_id: format!("fixture-bar-{seq}"),
        root_turn_id: "root-0".into(),
        turn_id: "root-0".into(),
        user_round: 0,
        created_seq: seq,
        kind: "assistant_message".into(),
        status: "completed".into(),
        started_at: seq as f64,
        completed_at: Some(seq as f64 + 0.5),
        summary: format!("record {seq}"),
        stats: Some(json!({"input_tokens": input, "output_tokens": output})),
        ..Default::default()
    };
    let mut v = TrajectoryView::new("fixture-thread".into());
    v.rows = vec![usage_row(0, 3200, 480), usage_row(1, 5400, 1600)];
    app.trajectory_view = Some(v);
    // 默认全部消耗：柱值取本步总量（峰值 7,000 → '█'），汇总为各步总量之和。
    let total_view = render(&mut app, 120, 30);
    assert!(total_view.contains('█'), "{total_view}");
    assert!(total_view.contains("10.7k tok"), "{total_view}");
    key(&mut app, KeyCode::Char('x')).await;
    assert!(!app.trajectory_view.as_ref().unwrap().token_total);
    // 切换为新增占用：柱值取相对上一步的增量（峰值 3,680 → '█'），汇总为增量之和。
    let delta_view = render(&mut app, 120, 30);
    assert!(delta_view.contains('█'), "{delta_view}");
    assert!(delta_view.contains("7.0k tok"), "{delta_view}");
}
#[test]
fn trajectory_folding_keeps_turn_anchor_and_context_records() {
    let mut v = TrajectoryView::new("fixture-thread".into());
    v.rows = rows(0, 30);
    v.selected = 21;
    v.fold_turns = true;
    v.reconcile();
    assert_eq!(v.selected, 20);
    assert_eq!(v.visible().len(), 3);
    v.fold_turns = false;
    v.fold_calls = true;
    v.rows[21].kind = "tool_call".into();
    v.rows[22].kind = "tool_call".into();
    v.rows[23].kind = "approval".into();
    let visible = v.visible();
    assert!(visible.contains(&21));
    assert!(!visible.contains(&22));
    assert!(visible.contains(&23));
}
async fn settle(app: &mut TuiApp) {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            app.poll_trajectory_results();
            if app
                .trajectory_view
                .as_ref()
                .is_none_or(|v| v.pending.is_none())
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("trajectory I/O completed");
    assert!(
        app.trajectory_view
            .as_ref()
            .is_none_or(|v| v.error.is_none()),
        "{:?}",
        app.trajectory_view.as_ref().and_then(|v| v.error.as_ref())
    );
}
async fn key(app: &mut TuiApp, code: KeyCode) {
    app.on_key(KeyEvent::new(code, KeyModifiers::NONE))
        .await
        .unwrap();
    settle(app).await;
}
fn render(app: &mut TuiApp, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| crate::tui::ui::draw(frame, app))
        .unwrap();
    terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|c| c.symbol())
        .collect::<String>()
}
#[tokio::test]
async fn trajectory_storage_keyboard_search_detail_export_and_frames() {
    let root = TempRoot::new("trajectory");
    let mut app = fixture_app(root.path()).await;
    let store = app.runtime.state.storage.clone();
    let user = app.runtime.user_id.clone();
    let session = app.session_id.clone();
    let turn = store
        .accept_thread_turn(&user, &session, &json!({"content":"fixture request"}))
        .unwrap();
    crate::tui::app::snapshot_tests::freeze_fixture_instructions(&app).await;
    let turn_id = turn["turn_id"].as_str().unwrap();
    let content = format!("{}\nneedle-final", "fixture line\n".repeat(1400));
    store.append_thread_item(&user, &json!({"session_id":session,"turn_id":turn_id,"item_id":"fixture-answer", "kind":"assistant_message","status":"completed","content":content})).unwrap();
    app.open_trajectory_view(None).await.unwrap();
    settle(&mut app).await;
    assert!(
        app.trajectory_view
            .as_ref()
            .unwrap()
            .rows
            .iter()
            .any(|r| r.item_id == "fixture-answer")
    );
    let wide = render(&mut app, 140, 34);
    assert!(wide.contains("Trajectory"));
    assert!(wide.contains("Ledger"));
    assert!(wide.contains("Details"));
    key(&mut app, KeyCode::Enter).await;
    let view = app.trajectory_view.as_ref().unwrap();
    assert_eq!(view.root.as_deref(), Some(turn_id));
    assert_eq!(view.detail.value["content"], content);
    key(&mut app, KeyCode::Tab).await;
    key(&mut app, KeyCode::Char('i')).await;
    let narrow = render(&mut app, 70, 24);
    assert!(narrow.contains("Details"));
    key(&mut app, KeyCode::PageDown).await;
    assert_eq!(app.trajectory_view.as_ref().unwrap().detail_scroll, 8);
    key(&mut app, KeyCode::End).await;
    let tail = render(&mut app, 70, 24);
    assert!(tail.contains("needle-final"));
    key(&mut app, KeyCode::Esc).await;
    key(&mut app, KeyCode::Char('/')).await;
    app.on_paste("needle-final".into());
    key(&mut app, KeyCode::Enter).await;
    let view = app.trajectory_view.as_ref().unwrap();
    assert!(
        view.hits
            .as_ref()
            .unwrap()
            .iter()
            .any(|r| r.item_id == "fixture-answer")
    );
    assert!(
        view.detail.value["content"]
            .as_str()
            .unwrap()
            .contains("needle-final")
    );
    for (width, height) in [(1, 1), (20, 8), (80, 24), (140, 34)] {
        render(&mut app, width, height);
    }
    let path = root.path().join("fixture-export.jsonl");
    crate::trajectory::export(&app.runtime, session, path.clone())
        .await
        .unwrap();
    let exported = std::fs::read_to_string(&path).unwrap();
    let records: Vec<serde_json::Value> = exported
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(records.last().unwrap()["record_type"], "export_complete");
    assert!(exported.contains("needle-final"));
    assert!(
        crate::trajectory::export(&app.runtime, app.session_id.clone(), path)
            .await
            .is_err()
    );
    app.trajectory_view = None;
}

#[tokio::test]
async fn trajectory_reads_completed_content_and_exports_without_private_fields() {
    let root = TempRoot::new("trajectory-blocks");
    let app = fixture_app(root.path()).await;
    let store = app.runtime.state.storage.clone();
    let user = &app.runtime.user_id;
    let session = &app.session_id;
    let turn = store
        .accept_thread_turn(user, session, &json!({"content":"fixture request"}))
        .unwrap();
    crate::tui::app::snapshot_tests::freeze_fixture_instructions(&app).await;
    store.append_thread_item(user, &json!({"session_id":session,"turn_id":turn["turn_id"],"item_id":"fixture-blocked-answer","kind":"assistant_message","status":"completed","content":"streamed fixture answer","reasoning":"streamed fixture reasoning","model_content":"fixture-private-field"})).unwrap();
    let row =
        crate::trajectory::public_item_row(store.as_ref(), user, session, "fixture-blocked-answer")
            .unwrap();
    let detail = crate::trajectory::load_detail(store.as_ref(), user, session, &row).unwrap();
    assert_eq!(detail.value["content"], "streamed fixture answer");
    assert_eq!(detail.value["reasoning"], "streamed fixture reasoning");
    assert!(detail.value.get("model_content").is_none());
    let path = root.path().join("fixture-blocks.jsonl");
    crate::trajectory::export(&app.runtime, session.clone(), path.clone())
        .await
        .unwrap();
    let exported = std::fs::read_to_string(path).unwrap();
    assert!(exported.contains("streamed fixture answer"));
    assert!(exported.contains("streamed fixture reasoning"));
    assert!(!exported.contains("fixture-private-field"));
    assert!(!exported.contains("item_block"));
}

#[tokio::test]
async fn trajectory_refresh_catches_every_page_and_recovers_revisions() {
    let root = TempRoot::new("trajectory-refresh");
    let mut app = fixture_app(root.path()).await;
    let store = app.runtime.state.storage.clone();
    let owner = app.runtime.user_id.clone();
    let session = app.session_id.clone();
    let turn = store
        .accept_thread_turn(&owner, &session, &json!({"content":"fixture request"}))
        .unwrap();
    crate::tui::app::snapshot_tests::freeze_fixture_instructions(&app).await;
    let turn_id = turn["turn_id"].as_str().unwrap();
    // Running stream items are deliberately not committed by
    // commit_thread_item (only completed/failed/cancelled reach thread_items),
    // and re-appending an existing item_id is ignored.  Seed a settled
    // baseline row, then let the revision arrive as its own first durable
    // commit instead of assuming an in-place overwrite.
    store.append_thread_item(&owner, &json!({"session_id":session,"turn_id":turn_id,"item_id":"fixture-base","kind":"assistant_message","status":"completed","content":"partial"})).unwrap();
    app.open_trajectory_view(None).await.unwrap();
    settle(&mut app).await;
    for i in 0..105 {
        store.append_thread_item(&owner, &json!({"session_id":session,"turn_id":turn_id,"item_id":format!("fixture-new-{i}"),"kind":"tool_call","status":"completed","tool":"fixture_tool","args":{"index":i},"result":"fixture result"})).unwrap();
    }
    key(&mut app, KeyCode::Char('r')).await;
    assert!(app.trajectory_view.as_ref().unwrap().newer);
    app.trajectory_view.as_mut().unwrap().refreshed = Instant::now() - REFRESH;
    settle(&mut app).await;
    let view = app.trajectory_view.as_ref().unwrap();
    assert!(!view.newer);
    assert_eq!(
        view.rows
            .iter()
            .filter(|r| r.item_id.starts_with("fixture-new-"))
            .count(),
        105
    );
    // A settled revision is a new durable record: the refresh must surface its
    // row and the detail read must return the final body.
    store.append_thread_item(&owner, &json!({"session_id":session,"turn_id":turn_id,"item_id":"fixture-final","kind":"assistant_message","status":"completed","content":"final revision"})).unwrap();
    key(&mut app, KeyCode::Char('r')).await;
    app.trajectory_view.as_mut().unwrap().live = false;
    let final_index = app
        .trajectory_view
        .as_ref()
        .unwrap()
        .rows
        .iter()
        .position(|r| r.item_id == "fixture-final")
        .unwrap();
    app.trajectory_view.as_mut().unwrap().selected = final_index;
    key(&mut app, KeyCode::Char('i')).await;
    let view = app.trajectory_view.as_ref().unwrap();
    assert_eq!(view.row().unwrap().item_id, "fixture-final");
    assert_eq!(view.row().unwrap().status, "completed");
    assert_eq!(view.detail.value["content"], "final revision");
}
#[tokio::test]
async fn trajectory_reader_discards_stale_detail_and_surfaces_errors() {
    let root = TempRoot::new("trajectory-stale");
    let mut app = fixture_app(root.path()).await;
    let mut view = TrajectoryView::new("fixture-thread".into());
    view.rows = rows(0, 3);
    view.live = false;
    view.detail_key = Some((view.rows[0].item_id.clone(), 0));
    let (tx, receiver) = oneshot::channel();
    let detail = Detail {
        value: json!("stale body"),
        ..Default::default()
    };
    tx.send(Ok(Reply::Detail(view.rows[0].item_id.clone(), 0, detail)))
        .ok();
    view.selected = 1;
    view.pending = Some(Pending {
        receiver,
        task: tokio::spawn(async {}),
    });
    app.trajectory_view = Some(view);
    settle(&mut app).await;
    assert_ne!(
        app.trajectory_view.as_ref().unwrap().detail.value,
        json!("stale body")
    );
    let (tx, receiver) = oneshot::channel();
    tx.send(Err(anyhow::anyhow!("fixture read failure"))).ok();
    app.trajectory_view.as_mut().unwrap().pending = Some(Pending {
        receiver,
        task: tokio::spawn(async {}),
    });
    app.poll_trajectory_results();
    assert_eq!(
        app.trajectory_view.as_ref().unwrap().error.as_deref(),
        Some("fixture read failure")
    );
    assert!(render(&mut app, 100, 24).contains("fixture read failure"));
    key(&mut app, KeyCode::Char('r')).await;
    assert!(app.trajectory_view.as_ref().unwrap().error.is_none());
}

#[test]
fn trajectory_degraded_page_keeps_rows_and_epoch_for_recovery() {
    let mut v = TrajectoryView::new("fixture-thread".into());
    v.apply_page(
        Direction::Latest,
        ThreadViewPage {
            epoch: 1,
            trajectory: rows(0, 10),
            ..Default::default()
        },
    );
    v.apply_page(
        Direction::Refresh,
        ThreadViewPage {
            epoch: -1,
            degraded: true,
            diagnostic: Some("fixture busy".into()),
            ..Default::default()
        },
    );
    assert_eq!(v.rows.len(), 10);
    assert_eq!(v.epoch, Some(1));
    assert_eq!(v.diagnostic.as_deref(), Some("fixture busy"));
    v.apply_page(
        Direction::Refresh,
        ThreadViewPage {
            epoch: 2,
            trajectory: rows(20, 30),
            ..Default::default()
        },
    );
    assert_eq!(v.rows.first().unwrap().created_seq, 20);
}
