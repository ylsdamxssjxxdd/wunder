//! Dive 桌面快操自测与评分（对齐 DeskDive 的 bench 报告格式）。
//!
//! 产出与 DeskDive `bench` 同构的 `samples.jsonl` / `summary.csv` /
//! `summary.json`，并额外写出 `score.json` 评分卡，方便直接对比：
//! - `capture_raw` / `capture`：原始抓屏与完整截图工具（编码 + 落盘）耗时；
//! - `os_snapshot`：活动窗口/标题/几何快照耗时；
//! - `frame_gate` / `frame_gate_fixture`：变化帧门控实测与确定性夹具评分；
//! - `verify_os_fixture`：OS 谓词（标题包含、窗口变化）夹具评分；
//! - `grounding`：配置了定位端点且有基线用例时的命中率与像素误差；
//! - `verify_ocr`：配置了 OCR 端点时的调用与文字校验；
//! - `os_gui`：可选的真实指针移动精度（默认关闭，避免干扰当前桌面）。
//!
//! 所有耗时都是单调时钟毫秒；`skipped` 不计入耗时和准确率，显式失败计入。

use super::desktop_automation_impl;
use super::desktop_control_impl as dc;
use super::desktop_frame_gate::{self, ChangeReason, FrameGateState, OsSnapshot};
use super::ToolContext;
use crate::config::Config;
use crate::state::AppState;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const BENCH_VERSION: u32 = 2;

/// 定位用例：`x`/`y` 使用定位端点返回的同一截图像素空间（1080p 桌面为 1920×1080）。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GroundingBenchCase {
    pub query: String,
    pub x: f64,
    pub y: f64,
    #[serde(default)]
    pub tolerance_px: Option<f64>,
}

#[derive(Clone, Debug)]
pub struct DiveBenchOptions {
    pub output: PathBuf,
    /// 抓屏样本数（默认 20，与 DeskDive 的 capture 次数一致）。
    pub frames: usize,
    /// 是否执行真实指针移动自检（会移动当前鼠标指针）。
    pub with_pointer: bool,
    /// 每批真实计划包含的移动步骤数；0 表示不跑批量计划。
    pub plan_steps: usize,
    /// 零模型快指令的真实原生调用样本数；0 表示跳过。
    pub fast_samples: usize,
    /// 真实模型任务的每类重复次数；0 表示不调用在线模型。
    pub live_repeats: usize,
    /// 可选的定位基线用例。
    pub cases: Vec<GroundingBenchCase>,
    /// 可选的 OCR 期望文字。
    pub expect_text: Option<String>,
}

impl Default for DiveBenchOptions {
    fn default() -> Self {
        Self {
            output: PathBuf::from("dive-bench-out"),
            frames: 20,
            with_pointer: false,
            plan_steps: 0,
            fast_samples: 0,
            live_repeats: 0,
            cases: Vec::new(),
            expect_text: None,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct DiveBenchSample {
    pub metric: String,
    pub profile: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observation_id: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_px: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache: Option<String>,
    #[serde(flatten)]
    pub details: Value,
}

#[derive(Clone, Debug, Serialize)]
pub struct DiveBenchSummary {
    pub metric: String,
    pub profile: String,
    pub cache: Option<String>,
    pub count: usize,
    pub passed: usize,
    pub failed: usize,
    pub skipped: usize,
    pub p50_ms: Option<f64>,
    pub p95_ms: Option<f64>,
    pub server_p50_ms: Option<f64>,
    pub server_p95_ms: Option<f64>,
    pub mean_error_px: Option<f64>,
    pub accuracy: Option<f64>,
    pub confirmed: usize,
    pub contradicted: usize,
    pub uncertain: usize,
}

#[derive(Clone, Debug)]
pub struct DiveBenchReport {
    pub output: PathBuf,
    pub samples: Vec<DiveBenchSample>,
    pub summary: Vec<DiveBenchSummary>,
    pub score: Value,
}

fn round3(value: f64) -> f64 {
    (value * 1000.0).round() / 1000.0
}

fn round4(value: f64) -> f64 {
    (value * 10_000.0).round() / 10_000.0
}

fn round1(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

fn timed(metric: &str, elapsed: Duration) -> DiveBenchSample {
    DiveBenchSample {
        metric: metric.to_string(),
        profile: String::new(),
        status: "passed".to_string(),
        latency_ms: Some(round3(ms(elapsed))),
        observation_id: None,
        error_px: None,
        cache: None,
        details: json!({}),
    }
}

fn skipped(metric: &str, reason: &str) -> DiveBenchSample {
    DiveBenchSample {
        metric: metric.to_string(),
        profile: String::new(),
        status: "skipped".to_string(),
        latency_ms: None,
        observation_id: None,
        error_px: None,
        cache: None,
        details: json!({"reason": reason}),
    }
}

fn failed(metric: &str, error: &str) -> DiveBenchSample {
    DiveBenchSample {
        metric: metric.to_string(),
        profile: String::new(),
        status: "failed".to_string(),
        latency_ms: None,
        observation_id: None,
        error_px: None,
        cache: None,
        details: json!({"reason": error}),
    }
}

fn check_case(
    samples: &mut Vec<DiveBenchSample>,
    metric: &str,
    case: &str,
    passed: bool,
    details: Value,
) {
    let mut sample = DiveBenchSample {
        metric: metric.to_string(),
        profile: "fixture".to_string(),
        status: if passed { "passed" } else { "failed" }.to_string(),
        latency_ms: Some(0.0),
        observation_id: None,
        error_px: None,
        cache: None,
        details,
    };
    if let Value::Object(ref mut map) = sample.details {
        map.insert("case".into(), json!(case));
    }
    samples.push(sample);
}

fn percentiles(mut values: Vec<f64>) -> (Option<f64>, Option<f64>) {
    values.sort_by(f64::total_cmp);
    let rank = |p: usize| {
        let rank = (values.len() * p).div_ceil(100);
        rank.checked_sub(1).map(|index| values[index])
    };
    (rank(50), rank(95))
}

pub(crate) fn summarize(samples: &[DiveBenchSample]) -> Vec<DiveBenchSummary> {
    let mut groups: BTreeMap<(&str, &str, Option<&str>), Vec<&DiveBenchSample>> = BTreeMap::new();
    for sample in samples {
        groups
            .entry((
                sample.metric.as_str(),
                sample.profile.as_str(),
                sample.cache.as_deref(),
            ))
            .or_default()
            .push(sample);
    }
    groups
        .into_iter()
        .map(|((metric, profile, cache), group)| {
            let times: Vec<f64> = group
                .iter()
                .filter_map(|sample| sample.latency_ms)
                .collect();
            let measured = times.len();
            let (p50_ms, p95_ms) = percentiles(times);
            let count = |status: &str| {
                group
                    .iter()
                    .filter(|sample| sample.status == status)
                    .count()
            };
            let passed = count("passed");
            let failed = count("failed");
            let skipped = count("skipped");
            let errors: Vec<f64> = group.iter().filter_map(|sample| sample.error_px).collect();
            let verdict = |value: &str| {
                group
                    .iter()
                    .filter(|sample| sample.details["verdict"] == value)
                    .count()
            };
            let accuracy = if matches!(
                metric,
                "grounding" | "verify_ocr" | "os_gui" | "plan_batch" | "fast_action" | "live_task"
            ) && measured > 0
            {
                Some(passed as f64 / measured as f64)
            } else {
                None
            };
            DiveBenchSummary {
                metric: metric.to_string(),
                profile: profile.to_string(),
                cache: cache.map(str::to_string),
                count: measured,
                passed,
                failed,
                skipped,
                p50_ms,
                p95_ms,
                server_p50_ms: None,
                server_p95_ms: None,
                mean_error_px: (!errors.is_empty())
                    .then(|| round3(errors.iter().sum::<f64>() / errors.len() as f64)),
                accuracy: accuracy.map(round4),
                confirmed: verdict("confirmed"),
                contradicted: verdict("contradicted"),
                uncertain: verdict("uncertain"),
            }
        })
        .collect()
}

fn csv_escape(value: &str) -> String {
    if value.contains(',') || value.contains('"') || value.contains('\n') {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_string()
    }
}

fn fmt_opt(value: Option<f64>) -> String {
    value.map(|number| format!("{number}")).unwrap_or_default()
}

pub(crate) fn write_reports(
    output: &Path,
    samples: &[DiveBenchSample],
    summary: &[DiveBenchSummary],
    score: &Value,
) -> Result<()> {
    std::fs::create_dir_all(output)?;
    let mut samples_text = String::new();
    for sample in samples {
        samples_text.push_str(&serde_json::to_string(sample)?);
        samples_text.push('\n');
    }
    std::fs::write(output.join("samples.jsonl"), samples_text)?;
    let mut csv = String::from(
        "metric,profile,cache,count,passed,failed,skipped,p50_ms,p95_ms,server_p50_ms,server_p95_ms,mean_error_px,accuracy,confirmed,contradicted,uncertain\n",
    );
    for row in summary {
        csv.push_str(&format!(
            "{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}\n",
            csv_escape(&row.metric),
            csv_escape(&row.profile),
            csv_escape(row.cache.as_deref().unwrap_or("")),
            row.count,
            row.passed,
            row.failed,
            row.skipped,
            fmt_opt(row.p50_ms),
            fmt_opt(row.p95_ms),
            fmt_opt(row.server_p50_ms),
            fmt_opt(row.server_p95_ms),
            fmt_opt(row.mean_error_px),
            fmt_opt(row.accuracy),
            row.confirmed,
            row.contradicted,
            row.uncertain,
        ));
    }
    std::fs::write(output.join("summary.csv"), csv)?;
    std::fs::write(
        output.join("summary.json"),
        serde_json::to_string_pretty(summary)?,
    )?;
    std::fs::write(
        output.join("score.json"),
        serde_json::to_string_pretty(score)?,
    )?;
    Ok(())
}

fn dimension_score(
    summary: &[DiveBenchSummary],
    metrics: &[&str],
) -> Option<(Option<f64>, usize, usize)> {
    let mut passed = 0usize;
    let mut failed = 0usize;
    for row in summary
        .iter()
        .filter(|row| metrics.contains(&row.metric.as_str()))
    {
        passed += row.passed;
        failed += row.failed;
    }
    let total = passed + failed;
    (total > 0).then(|| {
        (
            Some(round1(passed as f64 * 100.0 / total as f64)),
            passed,
            failed,
        )
    })
}

fn build_score(summary: &[DiveBenchSummary]) -> Value {
    let dimensions: [(&str, &[&str]); 5] = [
        ("perception", &["capture_raw", "capture", "os_snapshot"]),
        (
            "frame_gate",
            &["frame_gate", "frame_gate_fixture", "verify_os_fixture"],
        ),
        ("verify", &["grounding", "verify_ocr"]),
        ("control", &["os_gui", "plan_batch", "fast_action"]),
        ("live", &["live_task"]),
    ];
    let mut dimension_scores = serde_json::Map::new();
    let mut available: Vec<f64> = Vec::new();
    for (name, metrics) in dimensions {
        match dimension_score(summary, metrics) {
            Some((Some(value), passed, failed)) => {
                available.push(value);
                dimension_scores.insert(
                    name.into(),
                    json!({"score": value, "passed": passed, "failed": failed}),
                );
            }
            _ => {
                dimension_scores.insert(
                    name.into(),
                    json!({"score": Value::Null, "passed": 0, "failed": 0}),
                );
            }
        }
    }
    let overall = if available.is_empty() {
        None
    } else {
        Some(round1(
            available.iter().sum::<f64>() / available.len() as f64,
        ))
    };
    let p50_for = |metric: &str| {
        summary
            .iter()
            .find(|row| row.metric == metric)
            .and_then(|row| row.p50_ms)
    };
    json!({
        "version": BENCH_VERSION,
        "overall_score": overall,
        "scale": "0-100, equal weight across available dimensions",
        "dimensions": dimension_scores,
        "latency_p50_ms": {
            "capture_raw": p50_for("capture_raw"),
            "capture": p50_for("capture"),
            "os_snapshot": p50_for("os_snapshot"),
            "frame_gate": p50_for("frame_gate"),
            "grounding": p50_for("grounding"),
            "verify_ocr": p50_for("verify_ocr"),
            "os_gui": p50_for("os_gui"),
            "plan_batch": p50_for("plan_batch"),
            "fast_action": p50_for("fast_action"),
            "live_task": p50_for("live_task"),
            "live_ttft": p50_for("live_ttft"),
            "live_first_action": p50_for("live_first_action"),
        },
        "notes": [
            "grounding x/y use the locator endpoint's normalized pixel space",
            "pointer test is opt-in via --with-pointer",
            "brain TTFT and visual verifier are not part of this local bench"
        ]
    })
}

fn synth_rgba(width: usize, height: usize, value: u8) -> Vec<u8> {
    let mut rgba = vec![value; width * height * 4];
    for pixel in rgba.chunks_mut(4) {
        pixel[3] = 255;
    }
    rgba
}

fn fixture_signature(
    width: usize,
    height: usize,
    value: u8,
) -> super::desktop_control_impl::FrameSignature {
    super::desktop_control_impl::frame_signature(
        &synth_rgba(width, height, value),
        width,
        height,
        &[],
    )
}

fn run_gate_fixtures(samples: &mut Vec<DiveBenchSample>) {
    let (width, height) = (128usize, 72usize);
    let base = synth_rgba(width, height, 100);
    let sig = super::desktop_control_impl::frame_signature(&base, width, height, &[]);
    let os = OsSnapshot {
        window_id: Some(1),
        window_title: Some("Editor".to_string()),
        window_rect: Some((0, 0, 128, 72)),
        screen_width: 128,
        screen_height: 72,
    };
    let mut gate = FrameGateState::default();

    let first = gate.observe(&sig, &os);
    check_case(
        samples,
        "frame_gate_fixture",
        "initial_sends",
        first.send_frame && first.reason == ChangeReason::Initial,
        json!({"reason": first.reason.as_str(), "send_frame": first.send_frame}),
    );
    gate.mark_sent(first.observation_id, &sig, &os);

    let same = gate.observe(&sig, &os);
    check_case(
        samples,
        "frame_gate_fixture",
        "unchanged_suppressed",
        !same.send_frame && same.reason == ChangeReason::Unchanged,
        json!({"reason": same.reason.as_str(), "send_frame": same.send_frame}),
    );

    let mut caret = base.clone();
    for y in 10..20 {
        let offset = (y * width + 40) * 4;
        caret[offset] = 240;
        caret[offset + 1] = 240;
        caret[offset + 2] = 240;
    }
    let caret_sig = super::desktop_control_impl::frame_signature(&caret, width, height, &[]);
    let cursor = gate.observe(&caret_sig, &os);
    check_case(
        samples,
        "frame_gate_fixture",
        "cursor_flicker_ignored",
        cursor.cursor_only && !cursor.send_frame,
        json!({"cursor_only": cursor.cursor_only, "send_frame": cursor.send_frame}),
    );

    let mut changed = base.clone();
    for y in 10..50 {
        for x in 20..90 {
            let offset = (y * width + x) * 4;
            changed[offset] = 250;
            changed[offset + 1] = 250;
            changed[offset + 2] = 250;
        }
    }
    let changed_sig = super::desktop_control_impl::frame_signature(&changed, width, height, &[]);
    let content = gate.observe(&changed_sig, &os);
    check_case(
        samples,
        "frame_gate_fixture",
        "content_change_sends",
        content.send_frame
            && content.reason == ChangeReason::ContentChanged
            && content.dirty_rect.is_some(),
        json!({"reason": content.reason.as_str(), "dirty_rect": content.dirty_rect}),
    );
    let repeat = gate.observe(&changed_sig, &os);
    check_case(
        samples,
        "frame_gate_fixture",
        "baseline_not_promoted_until_mark_sent",
        repeat.observation_id == content.observation_id,
        json!({"candidate_id": content.observation_id, "repeat_id": repeat.observation_id}),
    );
    gate.mark_sent(content.observation_id, &changed_sig, &os);

    let mut focus = os.clone();
    focus.window_id = Some(2);
    focus.window_title = Some("Browser".to_string());
    let focus_delta = gate.observe(&changed_sig, &focus);
    check_case(
        samples,
        "frame_gate_fixture",
        "focus_change_sends",
        focus_delta.send_frame
            && focus_delta.reason == ChangeReason::FocusChanged
            && focus_delta.title_changed,
        json!({"reason": focus_delta.reason.as_str(), "title_changed": focus_delta.title_changed}),
    );
    gate.mark_sent(focus_delta.observation_id, &changed_sig, &focus);

    let mut title = focus.clone();
    title.window_title = Some("Browser - Tab".to_string());
    let title_delta = gate.observe(&changed_sig, &title);
    check_case(
        samples,
        "frame_gate_fixture",
        "title_change_sends",
        title_delta.send_frame && title_delta.reason == ChangeReason::TitleChanged,
        json!({"reason": title_delta.reason.as_str()}),
    );
    gate.mark_sent(title_delta.observation_id, &changed_sig, &title);

    let mut geometry = title.clone();
    geometry.window_rect = Some((10, 10, 128, 72));
    let geometry_delta = gate.observe(&changed_sig, &geometry);
    check_case(
        samples,
        "frame_gate_fixture",
        "geometry_change_sends",
        geometry_delta.send_frame && geometry_delta.reason == ChangeReason::GeometryChanged,
        json!({"reason": geometry_delta.reason.as_str()}),
    );
    gate.mark_sent(geometry_delta.observation_id, &changed_sig, &geometry);

    let mut monitor = geometry.clone();
    monitor.screen_width = 256;
    monitor.screen_height = 144;
    let monitor_delta = gate.observe(&changed_sig, &monitor);
    check_case(
        samples,
        "frame_gate_fixture",
        "monitor_change_sends",
        monitor_delta.send_frame && monitor_delta.reason == ChangeReason::MonitorChanged,
        json!({"reason": monitor_delta.reason.as_str()}),
    );
}

fn run_predicate_fixtures(samples: &mut Vec<DiveBenchSample>) {
    let os = OsSnapshot {
        window_id: Some(1),
        window_title: Some("Save Report - Editor".to_string()),
        window_rect: Some((0, 0, 128, 72)),
        screen_width: 128,
        screen_height: 72,
    };
    check_case(
        samples,
        "verify_os_fixture",
        "title_contains_case_insensitive",
        desktop_frame_gate::title_contains(&os, "save report"),
        json!({"title": os.window_title}),
    );
    check_case(
        samples,
        "verify_os_fixture",
        "title_contains_miss",
        !desktop_frame_gate::title_contains(&os, "download"),
        json!({"title": os.window_title}),
    );
    let mut other = os.clone();
    other.window_title = Some("Download - Browser".to_string());
    check_case(
        samples,
        "verify_os_fixture",
        "window_changed_on_title",
        desktop_frame_gate::window_changed(&os, &other),
        json!({"before": os.window_title, "after": other.window_title}),
    );
    check_case(
        samples,
        "verify_os_fixture",
        "window_unchanged",
        !desktop_frame_gate::window_changed(&os, &os),
        json!({}),
    );
    let mut focus = os.clone();
    focus.window_id = Some(2);
    check_case(
        samples,
        "verify_os_fixture",
        "window_changed_on_focus",
        desktop_frame_gate::window_changed(&os, &focus),
        json!({}),
    );
}

fn run_fast_actions(
    config: &Config,
    options: &DiveBenchOptions,
    samples: &mut Vec<DiveBenchSample>,
) {
    if options.fast_samples == 0 {
        samples.push(skipped("fast_action", "Pass --fast-samples to enable"));
        return;
    }
    let mut config = config.clone();
    config.tools.desktop_control.enabled = true;
    config.tools.automation.enabled = true;
    config.tools.automation.execution_mode = "standard".into();
    const CASES: &[(&str, &str)] = &[
        ("重置缩放", "zoom_reset"),
        ("下一个标签页", "next_tab"),
        ("上一个标签页", "previous_tab"),
        ("新建标签页", "new_tab"),
        ("刷新页面", "refresh"),
        ("返回上一页", "back"),
        ("前进", "forward"),
        ("放大页面", "zoom_in"),
        ("缩小页面", "zoom_out"),
        ("继续播放", "media_play_pause"),
        ("声音大一点", "volume_up"),
        ("音量小一点", "volume_down"),
        ("向下滚动", "scroll_down"),
        ("向上滚一点", "scroll_up_small"),
        (
            "在当前位置向下滚动5格，只执行这一步，不要解释。",
            "scroll_down",
        ),
        (
            "将鼠标移动到截图坐标(400,360)，只执行这一步，不要解释。",
            "move_mouse",
        ),
    ];
    for index in 0..options.fast_samples {
        let (text, expected) = CASES[index % CASES.len()];
        let started = Instant::now();
        match crate::services::dive_fast::try_execute_dive_fast_action(&config, text) {
            Ok(Some(result)) => {
                let position_ok = expected != "move_mouse" || dc::cursor_pos() == Some((400, 360));
                let passed = result.action == expected && !result.dry_run && position_ok;
                let mut sample = timed("fast_action", started.elapsed());
                sample.profile = "zero_model".into();
                sample.status = if passed {
                    "passed".into()
                } else {
                    "failed".into()
                };
                sample.details = json!({
                    "action": result.action,
                    "expected_action": expected,
                    "model_calls": 0,
                    "wrong_action_count": usize::from(!passed),
                    "verdict": if passed { "confirmed" } else { "contradicted" },
                });
                samples.push(sample);
            }
            Ok(None) => samples.push(failed("fast_action", "command was not matched")),
            Err(error) => samples.push(failed("fast_action", &error.to_string())),
        }
    }
}

async fn run_plan_batches(
    state: &Arc<AppState>,
    config: &Config,
    options: &DiveBenchOptions,
    samples: &mut Vec<DiveBenchSample>,
) {
    if options.plan_steps == 0 {
        samples.push(skipped("plan_batch", "Pass --plan-steps to enable"));
        return;
    }
    if !options.with_pointer {
        samples.push(skipped(
            "plan_batch",
            "Pointer test disabled; pass --with-pointer to enable",
        ));
        return;
    }
    let mut config = config.clone();
    config.tools.desktop_control.enabled = true;
    config.tools.automation.enabled = true;
    config.tools.automation.pause_on_user_input = false;
    let (screen_width, screen_height) = match dc::screen_size() {
        Ok(size) => size,
        Err(error) => {
            samples.push(failed("plan_batch", &error.to_string()));
            return;
        }
    };
    let (norm_width, norm_height) = dc::fit_normalized_size(
        screen_width,
        screen_height,
        config.tools.desktop_control.norm_width.max(1),
        config.tools.desktop_control.norm_height.max(1),
    );
    let http = crate::http_client::new();
    let skills = state.skills.read().await;
    let context = ToolContext {
        user_id: "dive-bench",
        session_id: "dive-bench-plan",
        workspace_id: "dive-bench",
        agent_id: None,
        model_name: None,
        user_round: None,
        model_round: None,
        is_admin: true,
        storage: state.storage.clone(),
        orchestrator: Some(state.kernel.orchestrator.clone()),
        monitor: Some(state.monitor.clone()),
        workspace: state.workspace.clone(),
        lsp_manager: state.lsp_manager.clone(),
        config: &config,
        skills: &skills,
        gateway: Some(state.control.gateway.clone()),
        user_world: Some(state.projection.user_world.clone()),
        cron_wake_signal: None,
        user_tool_manager: Some(state.user_tool_manager.clone()),
        user_tool_bindings: None,
        user_tool_store: Some(state.user_tool_store.as_ref()),
        request_config_overrides: None,
        allow_roots: None,
        read_roots: None,
        command_sessions: Some(state.control.command_sessions.clone()),
        event_emitter: None,
        http: &http,
    };
    let step_count = options.plan_steps.clamp(1, 24);
    for batch in 0..options.frames {
        let steps: Vec<Value> = (0..step_count)
            .map(|index| {
                let x = (200 + (index as i32 % 4) * 200).min(norm_width - 1);
                let y = (200 + (index as i32 / 4) * 160).min(norm_height - 1);
                json!({"action":"move_mouse", "bbox":[x, y], "duration_ms":0})
            })
            .collect();
        let last = steps.last().expect("at least one plan step")["bbox"].clone();
        let last_x = last[0].as_i64().unwrap_or(0) as i32;
        let last_y = last[1].as_i64().unwrap_or(0) as i32;
        let expected = (
            dc::map_coord(last_x, (norm_width - 1).max(0), (screen_width - 1).max(0)),
            dc::map_coord(last_y, (norm_height - 1).max(0), (screen_height - 1).max(0)),
        );
        let started = Instant::now();
        match desktop_automation_impl::tool_desktop_plan(&context, &json!({"steps": steps})).await {
            Ok(result) => {
                let data = &result["data"];
                let actual = dc::cursor_pos();
                let error = actual.map(|(x, y)| {
                    (((x - expected.0) as f64).powi(2) + ((y - expected.1) as f64).powi(2)).sqrt()
                });
                let executed = data["executed_steps"].as_u64().unwrap_or(0) as usize;
                let passed = executed == step_count
                    && data["stop_reason"].as_str() == Some("completed")
                    && error.is_some_and(|value| value <= 1.0);
                let mut sample = timed("plan_batch", started.elapsed());
                sample.profile = "native_plan".into();
                sample.status = if passed {
                    "passed".into()
                } else {
                    "failed".into()
                };
                sample.error_px = error.map(round3);
                sample.details = json!({
                    "batch": batch + 1,
                    "action_count": step_count,
                    "executed_steps": executed,
                    "wrong_action_count": usize::from(!passed),
                    "stop_reason": data["stop_reason"],
                    "capture_count": data["capture_count"],
                    "expected": expected,
                    "actual": actual,
                    "verdict": if passed { "confirmed" } else { "contradicted" },
                });
                samples.push(sample);
            }
            Err(error) => samples.push(failed("plan_batch", &error.to_string())),
        }
    }
}

async fn run_impl(
    config: &Config,
    options: &DiveBenchOptions,
    state: Option<&Arc<AppState>>,
) -> Result<DiveBenchReport> {
    let output = options.output.clone();
    let desktop = config.tools.desktop_control.clone();
    let automation = config.tools.automation.clone();
    let (screen_width, screen_height) = dc::screen_size()?;
    let (norm_width, norm_height) = dc::fit_normalized_size(
        screen_width,
        screen_height,
        desktop.norm_width.max(1),
        desktop.norm_height.max(1),
    );
    let timeout = desktop.capture_timeout_ms.max(100);
    let frame_count = options.frames.clamp(1, 200);
    let mut samples: Vec<DiveBenchSample> = Vec::new();

    for _ in 0..frame_count {
        let start = Instant::now();
        match super::desktop_control_impl::capture_screen_rgba() {
            Ok((width, height, _)) => {
                let mut sample = timed("capture_raw", start.elapsed());
                sample.details = json!({"width": width, "height": height});
                samples.push(sample);
            }
            Err(err) => samples.push(failed("capture_raw", &err.to_string())),
        }
    }

    let mut frames: Vec<(dc::CapturedFrame, OsSnapshot)> = Vec::new();
    for _ in 0..frame_count {
        let start = Instant::now();
        match dc::capture_screenshot(
            timeout,
            Some((screen_width, screen_height)),
            (norm_width, norm_height),
        )
        .await
        {
            Ok(shot) => {
                let capture_elapsed = start.elapsed();
                let encoded = dc::frame_data_url(&shot).await;
                match encoded {
                    Ok(data_url) => {
                        let mut sample = timed("capture", start.elapsed());
                        sample.details = json!({
                            "width": shot.norm_width,
                            "height": shot.norm_height,
                            "capture_ms": round3(capture_elapsed.as_secs_f64() * 1000.0),
                            "bytes": data_url.len(),
                        });
                        samples.push(sample);
                    }
                    Err(err) => samples.push(failed("capture", &err.to_string())),
                }
                let os_start = Instant::now();
                let os = dc::active_window_snapshot();
                let mut os_sample = timed("os_snapshot", os_start.elapsed());
                os_sample.details = json!({
                    "title": os.window_title,
                    "window_id": os.window_id,
                    "screen": [os.screen_width, os.screen_height],
                });
                samples.push(os_sample);
                frames.push((shot, os));
            }
            Err(err) => samples.push(failed("capture", &err.to_string())),
        }
    }

    let mut gate = FrameGateState::default();
    for (index, (shot, os)) in frames.iter().enumerate() {
        let start = Instant::now();
        let delta = gate.observe(&shot.signature, os);
        let elapsed = start.elapsed();
        if delta.send_frame {
            gate.mark_sent(delta.observation_id, &shot.signature, os);
        }
        let mut sample = timed("frame_gate", elapsed);
        sample.observation_id = Some(delta.observation_id);
        sample.details = json!({
            "frame": index + 1,
            "send_frame": delta.send_frame,
            "reason": delta.reason.as_str(),
            "cursor_only": delta.cursor_only,
            "changed_ratio": round4(delta.changed_ratio),
            "dirty_rect": delta.dirty_rect,
        });
        samples.push(sample);
    }

    run_gate_fixtures(&mut samples);
    run_predicate_fixtures(&mut samples);
    run_fast_actions(config, options, &mut samples);

    if options.cases.is_empty() {
        samples.push(skipped("grounding", "No grounding cases provided"));
    } else if !automation.locator_configured() {
        samples.push(skipped("grounding", "Locator endpoint not configured"));
    } else if let Some((first, _)) = frames.first() {
        let profile = automation.locator_model.trim().to_string();
        let first_data_url = dc::frame_data_url(first).await?;
        for case in &options.cases {
            let start = Instant::now();
            match desktop_automation_impl::locate_point(
                &automation,
                first,
                &first_data_url,
                &case.query,
                None,
            )
            .await
            {
                Ok((x, y)) => {
                    let tolerance = case.tolerance_px.unwrap_or(16.0);
                    let error = ((x as f64 - case.x).powi(2) + (y as f64 - case.y).powi(2)).sqrt();
                    let passed = error <= tolerance;
                    let mut sample = timed("grounding", start.elapsed());
                    sample.profile = profile.clone();
                    sample.status = if passed { "passed" } else { "failed" }.to_string();
                    sample.error_px = Some(round3(error));
                    sample.details = json!({
                        "query": case.query,
                        "expected": [case.x, case.y],
                        "actual": [x, y],
                        "tolerance_px": tolerance,
                        "unit": "normalized_px",
                        "norm_size": [first.norm_width, first.norm_height],
                        "verdict": if passed { "confirmed" } else { "contradicted" },
                    });
                    samples.push(sample);
                }
                Err(err) => {
                    let mut sample = failed("grounding", &err.to_string());
                    sample.profile = profile.clone();
                    sample.details["query"] = json!(case.query);
                    samples.push(sample);
                }
            }
        }
    } else {
        samples.push(skipped("grounding", "No captured frame"));
    }

    if !automation.ocr_configured() {
        samples.push(skipped("verify_ocr", "OCR endpoint not configured"));
    } else if let Some((first, _)) = frames.first() {
        let profile = automation.ocr_model.trim().to_string();
        let start = Instant::now();
        let first_data_url = dc::frame_data_url(first).await?;
        match desktop_automation_impl::ocr_screenshot(&automation, first, &first_data_url).await {
            Ok(text) => {
                let expected = options
                    .expect_text
                    .as_deref()
                    .map(str::trim)
                    .filter(|v| !v.is_empty());
                let present =
                    expected.map(|needle| text.to_lowercase().contains(&needle.to_lowercase()));
                let passed = present.unwrap_or(!text.trim().is_empty());
                let mut sample = timed("verify_ocr", start.elapsed());
                sample.profile = profile;
                sample.status = if passed { "passed" } else { "failed" }.to_string();
                sample.details = json!({
                    "chars": text.trim().chars().count(),
                    "expect_text": expected,
                    "present": present,
                    "verdict": if passed { "confirmed" } else { "contradicted" },
                });
                samples.push(sample);
            }
            Err(err) => {
                let mut sample = failed("verify_ocr", &err.to_string());
                sample.profile = profile;
                samples.push(sample);
            }
        }
    } else {
        samples.push(skipped("verify_ocr", "No captured frame"));
    }

    if let Some(state) = state {
        run_plan_batches(state, config, options, &mut samples).await;
    } else if options.plan_steps > 0 {
        samples.push(skipped(
            "plan_batch",
            "AppState is required for native plan benchmarking",
        ));
    }

    if options.with_pointer {
        let points = [
            (0.25, 0.25),
            (0.75, 0.25),
            (0.75, 0.75),
            (0.25, 0.75),
            (0.5, 0.5),
        ];
        for (nx, ny) in points {
            let target_x = (nx * (screen_width - 1).max(0) as f64).round() as i32;
            let target_y = (ny * (screen_height - 1).max(0) as f64).round() as i32;
            let start = Instant::now();
            if let Err(err) = dc::smooth_move(target_x, target_y, 120).await {
                let mut sample = failed("os_gui", &err.to_string());
                sample.details["suite"] = json!("move5");
                samples.push(sample);
                continue;
            }
            let elapsed = start.elapsed();
            let actual = dc::cursor_pos();
            let error = actual.map(|(ax, ay)| {
                (((ax - target_x) as f64).powi(2) + ((ay - target_y) as f64).powi(2)).sqrt()
            });
            let passed = error.is_some_and(|value| value <= 1.0);
            let mut sample = timed("os_gui", elapsed);
            sample.status = if passed { "passed" } else { "failed" }.to_string();
            sample.error_px = error.map(round3);
            sample.details = json!({
                "suite": "move5",
                "target": [target_x, target_y],
                "actual": actual,
                "verdict": if passed { "confirmed" } else { "contradicted" },
            });
            samples.push(sample);
        }
    } else {
        samples.push(skipped(
            "os_gui",
            "Pointer test disabled; pass --with-pointer to enable",
        ));
    }

    samples.push(skipped(
        "verify_visual",
        "Visual verifier role not configured",
    ));
    samples.push(skipped(
        "brain_ttft",
        "Measured by the agent runtime, not this local bench",
    ));
    samples.push(skipped(
        "vla_handshake",
        "Continuous motor not available in Dive",
    ));
    samples.push(skipped(
        "vla_step",
        "Continuous motor not available in Dive",
    ));

    if options.live_repeats > 0 {
        super::dive_live_bench::run(config, options, &mut samples).await;
    }

    let summary = summarize(&samples);
    let score = build_score(&summary);
    write_reports(&output, &samples, &summary, &score)?;
    Ok(DiveBenchReport {
        output,
        samples,
        summary,
        score,
    })
}

/// 运行 Dive 自测并写出报告目录。
pub async fn run_dive_bench(
    config: &Config,
    options: &DiveBenchOptions,
) -> Result<DiveBenchReport> {
    run_impl(config, options, None).await
}

/// 带正式应用状态的自测入口；额外支持真实 `desktop_plan` 批次测量。
pub async fn run_dive_bench_with_state(
    state: &Arc<AppState>,
    options: &DiveBenchOptions,
) -> Result<DiveBenchReport> {
    let config = state.config_store.get().await;
    run_impl(&config, options, Some(state)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentile_uses_nearest_rank() {
        let (p50, p95) = percentiles(vec![1.0, 2.0, 3.0, 4.0]);
        assert_eq!(p50, Some(2.0));
        assert_eq!(p95, Some(4.0));
        assert_eq!(percentiles(vec![]), (None, None));
    }

    #[test]
    fn fixtures_pass_and_score_is_bounded() {
        let mut samples = Vec::new();
        run_gate_fixtures(&mut samples);
        run_predicate_fixtures(&mut samples);
        assert!(samples.iter().all(|sample| sample.status == "passed"));
        let summary = summarize(&samples);
        let score = build_score(&summary);
        let gate_score = score["dimensions"]["frame_gate"]["score"].as_f64().unwrap();
        assert_eq!(gate_score, 100.0);
        assert!(score["overall_score"].as_f64().unwrap() <= 100.0);
    }
}
