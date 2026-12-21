//! Dive 桌面快操自测的桌面 façade 投影（自动化设置页使用）。

use super::NativeDesktop;
use anyhow::Result;
#[cfg(not(all(feature = "desktop-control", any(windows, target_os = "linux"))))]
use anyhow::bail;

/// 自测结果的界面投影：一行综合评分 + 多行明细文本 + 报告目录。
#[derive(Clone, Debug, Default)]
pub struct DiveBenchView {
    pub overall_score: Option<f64>,
    pub summary_text: String,
    pub output_dir: String,
}

#[cfg(all(feature = "desktop-control", any(windows, target_os = "linux")))]
impl NativeDesktop {
    /// 运行与 `wunder-cli dive-bench` 相同的自测（被动观测，不移动鼠标），
    /// 报告写到用户目录的 `dive-bench/`。
    pub fn run_dive_bench(&self, frames: usize) -> Result<DiveBenchView> {
        let output = self.desktop.wunder_home.join("dive-bench");
        let options = wunder_server::tools::dive_bench::DiveBenchOptions {
            output: output.clone(),
            frames: frames.clamp(3, 30),
            with_pointer: false,
            plan_steps: 0,
            fast_samples: 0,
            live_repeats: 0,
            cases: Vec::new(),
            expect_text: None,
        };
        let report = self.runtime.block_on(
            wunder_server::tools::dive_bench::run_dive_bench_with_state(self.state(), &options),
        )?;
        Ok(project_view(&report, &output))
    }
}

#[cfg(not(all(feature = "desktop-control", any(windows, target_os = "linux"))))]
impl NativeDesktop {
    pub fn run_dive_bench(&self, _frames: usize) -> Result<DiveBenchView> {
        bail!("desktop-control feature is disabled")
    }
}

#[cfg(all(feature = "desktop-control", any(windows, target_os = "linux")))]
fn project_view(
    report: &wunder_server::tools::dive_bench::DiveBenchReport,
    output: &std::path::Path,
) -> DiveBenchView {
    let score = &report.score;
    let overall = score["overall_score"].as_f64();
    let dim = |name: &str| score["dimensions"][name]["score"].as_f64();
    let fmt_dim = |value: Option<f64>| match value {
        Some(value) => format!("{value:.1}"),
        None => "—".to_string(),
    };
    let row = |metric: &str| report.summary.iter().find(|row| row.metric == metric);
    let p50 = |metric: &str| row(metric).and_then(|row| row.p50_ms);
    let fixture = |metric: &str| {
        row(metric)
            .map(|row| format!("{}/{}", row.passed, row.passed + row.failed))
            .unwrap_or_else(|| "—".to_string())
    };
    let lines = vec![
        format!(
            "综合 {} · 感知 {} · 帧门控 {} · 校验 {} · 控制 {}",
            fmt_dim(overall),
            fmt_dim(dim("perception")),
            fmt_dim(dim("frame_gate")),
            fmt_dim(dim("verify")),
            fmt_dim(dim("control")),
        ),
        format!(
            "截图 {} ms（原始 {} ms）· OS 快照 {} ms · 帧门控 {} ms",
            fmt_opt(p50("capture")),
            fmt_opt(p50("capture_raw")),
            fmt_opt(p50("os_snapshot")),
            fmt_opt(p50("frame_gate")),
        ),
        format!(
            "夹具 frame_gate {} · verify_os {} · 定位 {} · OCR {}",
            fixture("frame_gate_fixture"),
            fixture("verify_os_fixture"),
            grounding_summary(row("grounding")),
            ocr_summary(row("verify_ocr")),
        ),
        format!("报告目录：{}", output.display()),
    ];
    let summary_text = lines.join("\n");
    DiveBenchView {
        overall_score: overall,
        summary_text,
        output_dir: output.to_string_lossy().to_string(),
    }
}

#[cfg(all(feature = "desktop-control", any(windows, target_os = "linux")))]
fn fmt_opt(value: Option<f64>) -> String {
    value.map(|number| format!("{number:.2}")).unwrap_or_else(|| "—".to_string())
}

#[cfg(all(feature = "desktop-control", any(windows, target_os = "linux")))]
fn grounding_summary(row: Option<&wunder_server::tools::dive_bench::DiveBenchSummary>) -> String {
    match row {
        Some(row) if row.passed + row.failed > 0 => {
            format!("{}/{}", row.passed, row.passed + row.failed)
        }
        Some(row) if row.skipped > 0 => "未配置/未运行".to_string(),
        Some(_) => "—".to_string(),
        None => "—".to_string(),
    }
}

#[cfg(all(feature = "desktop-control", any(windows, target_os = "linux")))]
fn ocr_summary(row: Option<&wunder_server::tools::dive_bench::DiveBenchSummary>) -> String {
    grounding_summary(row)
}
