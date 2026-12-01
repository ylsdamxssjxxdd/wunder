use crate::{
    TrajectoryAudit, TrajectoryBar, TrajectoryBoundary, TrajectoryItem, TrajectorySegment,
    TrajectoryTick,
};
use chrono::{DateTime, Local};
use serde_json::Value;
use std::collections::BTreeSet;
use wunder_desktop::trajectory_axis as axis;
use wunder_desktop::trajectory_usage::step_usage;

const AXIS_WIDTH_PX: f64 = 1000.0;

pub(crate) struct TrajectoryProjection {
    pub(crate) items: Vec<TrajectoryItem>,
    pub(crate) audit: TrajectoryAudit,
    pub(crate) segments: Vec<TrajectorySegment>,
    pub(crate) ticks: Vec<TrajectoryTick>,
    pub(crate) boundaries: Vec<TrajectoryBoundary>,
    pub(crate) bars: Vec<TrajectoryBar>,
}

#[derive(Clone)]
struct SpanPoint {
    start: f64,
    end: f64,
    kind: i32,
    lane: i32,
    failed: bool,
    item_index: i32,
}

struct UsagePoint {
    item_index: i32,
    title: String,
    failed: bool,
    reported: bool,
    total: f64,
    input: f64,
    output: f64,
    cache_read: f64,
    cache_write: f64,
}

fn timestamp_ms(value: &Value) -> Option<f64> {
    let number = value.as_f64().or_else(|| value.as_str()?.parse().ok())?;
    number.is_finite().then_some(if number.abs() < 1e11 {
        number * 1000.0
    } else {
        number
    })
}

fn started_ms(row: &Value) -> Option<f64> {
    timestamp_ms(row.get("started_at")?).filter(|value| *value > 0.0)
}

fn detail_line_estimate(text: &str) -> i32 {
    const CELLS_PER_LINE: usize = 52;
    let mut lines = 0usize;
    for line in text.lines() {
        let cells: usize = line
            .chars()
            .map(|ch| if ch.is_ascii() { 1 } else { 2 })
            .sum();
        lines += cells.div_ceil(CELLS_PER_LINE).max(1);
    }
    lines.clamp(1, 60) as i32
}

fn trajectory_lane(kind: i32) -> i32 {
    match kind {
        1 | 4 => 1,
        2 | 3 => 2,
        _ => 0,
    }
}

fn trajectory_kind(raw: &str) -> (i32, &'static str) {
    match raw {
        "user_message" | "user" => (0, "用户消息"),
        "assistant_message" | "assistant" => (1, "模型回复"),
        "tool_call" | "tool_result" | "tool_message" | "tool" => (2, "工具调用"),
        "subagent" | "subagent_run" | "subagent_message" => (3, "子智能体"),
        "compaction" | "compacted" | "compaction_summary" => (4, "上下文压缩"),
        "system_message" | "system" => (5, "系统提示"),
        _ => (6, "上下文"),
    }
}

fn truncate_chars(mut text: String, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text;
    }
    text = text.chars().take(limit).collect();
    text.push('…');
    text
}

fn json_number(value: Option<&Value>) -> Option<f64> {
    value?
        .as_f64()
        .or_else(|| value?.as_str()?.trim().parse::<f64>().ok())
        .filter(|number| number.is_finite() && *number >= 0.0)
}

fn stat_number(row: &Value, key: &str) -> Option<f64> {
    json_number(row.get("stats")?.get(key))
}

fn row_duration(row: &Value) -> Option<f64> {
    if let Some(value) = stat_number(row, "interaction_duration_s") {
        return Some(value);
    }
    let prefill = stat_number(row, "prefill_duration_s").unwrap_or(0.0);
    let decode = stat_number(row, "decode_duration_s").unwrap_or(0.0);
    if prefill + decode > 0.0 {
        return Some(prefill + decode);
    }
    stat_number(row, "duration_s")
}

fn legacy_tokens(row: &Value) -> Option<f64> {
    let stats = row.get("stats")?;
    for key in ["request_consumed_tokens", "consumed_tokens"] {
        if let Some(value) = json_number(stats.get(key)) {
            return Some(value);
        }
    }
    for container in ["usage", "round_usage", "roundUsage"] {
        if let Some(value) = json_number(stats.get(container)?.get("total_tokens")) {
            return Some(value);
        }
    }
    None
}

fn row_usage(row: &Value) -> Option<(f64, f64, f64, f64, f64)> {
    if let Some(usage) = step_usage(row) {
        if let Some(total) = usage.bar_total() {
            return Some((
                total,
                usage.input.unwrap_or(0.0),
                usage.output.unwrap_or(0.0),
                usage.cache_read.unwrap_or(0.0),
                usage.cache_write.unwrap_or(0.0),
            ));
        }
    }
    legacy_tokens(row).map(|total| (total, 0.0, 0.0, 0.0, 0.0))
}

fn format_duration(seconds: f64) -> String {
    if !seconds.is_finite() || seconds <= 0.0 {
        return String::new();
    }
    if seconds < 1.0 {
        return format!("{}ms", (seconds * 1000.0).round().max(1.0) as i64);
    }
    if seconds < 60.0 {
        return format!("{seconds:.1}s");
    }
    let total = seconds.round() as i64;
    if total < 3600 {
        return format!("{}m {:02}s", total / 60, total % 60);
    }
    format!("{}h {:02}m", total / 3600, total % 3600 / 60)
}

fn format_tokens(tokens: f64) -> String {
    if tokens >= 1_000_000.0 {
        return format!("{:.1}M", tokens / 1_000_000.0);
    }
    if tokens >= 10_000.0 {
        return format!("{:.0}k", tokens / 1_000.0);
    }
    if tokens >= 1_000.0 {
        return format!("{:.1}k", tokens / 1_000.0);
    }
    tokens.round().to_string()
}

fn format_clock(ms: f64) -> String {
    let Some(time) = DateTime::from_timestamp_millis(ms.round() as i64) else {
        return String::new();
    };
    let local = time.with_timezone(&Local);
    if local.date_naive() == Local::now().date_naive() {
        local.format("%H:%M:%S").to_string()
    } else {
        local.format("%m-%d %H:%M").to_string()
    }
}

fn aggregate_spans(page: &Value) -> Vec<SpanPoint> {
    let Some(tiles) = page.get("tiles").and_then(Value::as_array) else {
        return Vec::new();
    };
    let per_tile = (4096usize / tiles.len().max(1)).clamp(1, 8);
    let mut output = Vec::new();
    for tile in tiles {
        let count = tile
            .get("count")
            .and_then(Value::as_i64)
            .unwrap_or(0)
            .max(0);
        let Some(start) = tile.get("start").and_then(timestamp_ms) else {
            continue;
        };
        let end = tile
            .get("end")
            .and_then(timestamp_ms)
            .unwrap_or(start)
            .max(start);
        if count == 0 {
            continue;
        }
        let lane_count = |key: &str| tile.get(key).and_then(Value::as_i64).unwrap_or(0).max(0);
        let mut counts = [
            lane_count("input_count"),
            lane_count("model_count"),
            lane_count("tool_count"),
        ];
        if counts.iter().sum::<i64>() == 0 {
            counts = [count / 5, count / 2, count - count / 5 - count / 2];
        }
        let lane_total = counts.iter().sum::<i64>().max(1) as f64;
        let failed = tile.get("failed").and_then(Value::as_i64).unwrap_or(0) > 0;
        for segment in 0..(count as usize).clamp(1, per_tile) {
            let fraction = segment as f64 / (count as usize).clamp(1, per_tile) as f64;
            let next_fraction = (segment + 1) as f64 / (count as usize).clamp(1, per_tile) as f64;
            let quantile =
                (segment as f64 + 0.5) / (count as usize).clamp(1, per_tile) as f64 * lane_total;
            let mut lane = 2;
            let mut accumulated = 0;
            for candidate in 0..3 {
                accumulated += counts[candidate];
                if quantile <= accumulated as f64 {
                    lane = candidate;
                    break;
                }
            }
            let kind = match lane {
                0 => 6,
                1 => 1,
                _ => 2,
            };
            output.push(SpanPoint {
                start: start + (end - start) * fraction,
                end: start + (end - start) * next_fraction,
                kind,
                lane: lane as i32,
                failed,
                item_index: -1,
            });
        }
    }
    output
}

fn token_bars(usage: &[UsagePoint]) -> (Vec<TrajectoryBar>, String, String) {
    let mut previous: Option<f64> = None;
    let mut max_total = 0.0f64;
    let mut max_delta = 0.0f64;
    let mut total_sum = 0.0;
    let mut delta_sum = 0.0;
    let values: Vec<f64> = usage
        .iter()
        .map(|point| {
            if !point.reported {
                return 0.0;
            }
            let delta = previous.map_or(point.total, |old| (point.total - old).max(0.0));
            previous = Some(point.total);
            max_total = max_total.max(point.total);
            max_delta = max_delta.max(delta);
            total_sum += point.total;
            delta_sum += delta;
            delta
        })
        .collect();
    let bars = usage
        .iter()
        .zip(values)
        .map(|(point, delta)| {
            let prompt = point.input + point.cache_read + point.cache_write;
            let mut label = if point.reported {
                format!(
                    "{} · 本步共 {} tok · 新增 {} tok",
                    point.title,
                    format_tokens(point.total),
                    format_tokens(delta)
                )
            } else {
                format!("{} · 未上报", point.title)
            };
            if point.reported && (point.input > 0.0 || point.output > 0.0) {
                label.push_str(&format!(
                    " · 输入 {} · 输出 {}",
                    format_tokens(point.input),
                    format_tokens(point.output)
                ));
            }
            if point.reported && point.cache_read > 0.0 {
                label.push_str(&format!(" · 缓存读 {}", format_tokens(point.cache_read)));
            }
            if point.reported && point.cache_write > 0.0 {
                label.push_str(&format!(" · 缓存写 {}", format_tokens(point.cache_write)));
            }
            TrajectoryBar {
                ratio: if max_total > 0.0 {
                    (point.total / max_total) as f32
                } else {
                    0.0
                },
                delta_ratio: if max_delta > 0.0 {
                    (delta / max_delta) as f32
                } else {
                    0.0
                },
                cache_ratio: if prompt > 0.0 {
                    (point.cache_read / prompt).clamp(0.0, 1.0) as f32
                } else {
                    0.0
                },
                kind: 1,
                failed: point.failed,
                reported: point.reported,
                label: label.into(),
                item_index: point.item_index,
            }
        })
        .collect();
    (
        bars,
        format!("共 {} tok", format_tokens(total_sum)),
        format!("新增 {} tok", format_tokens(delta_sum)),
    )
}

pub(crate) fn trajectory_projection(page: &Value) -> TrajectoryProjection {
    let rows = page
        .get("trajectory")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut items = Vec::with_capacity(rows.len());
    let mut detail = Vec::with_capacity(rows.len());
    let mut usage = Vec::new();
    let mut current_turn = i64::MIN;
    let mut detail_turns = Vec::new();
    let mut turns = BTreeSet::new();
    let mut tools = 0i32;
    let mut runs = 0i32;
    let mut failed_count = 0i32;
    let mut real_start = f64::INFINITY;
    let mut real_end = f64::NEG_INFINITY;

    for (index, row) in rows.iter().enumerate() {
        let raw_kind = row.get("kind").and_then(Value::as_str).unwrap_or("context");
        let (kind, title) = trajectory_kind(raw_kind);
        let tool = row.get("tool_name").and_then(Value::as_str).unwrap_or("");
        let title = if tool.is_empty() {
            title.to_string()
        } else {
            format!("{title} · {tool}")
        };
        let summary = row
            .get("summary")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let mut body = String::new();
        if let Some(args) = row.get("args_preview").and_then(Value::as_str) {
            if !args.trim().is_empty() {
                body.push_str("参数\n");
                body.push_str(args.trim());
            }
        }
        if let Some(result) = row.get("result_preview").and_then(Value::as_str) {
            if !result.trim().is_empty() {
                if !body.is_empty() {
                    body.push_str("\n\n");
                }
                body.push_str("结果\n");
                body.push_str(result.trim());
            }
        }
        let raw_status = row.get("status").and_then(Value::as_str).unwrap_or("");
        let failed = matches!(raw_status, "failed" | "error" | "rejected");
        let status = match raw_status {
            "completed" | "complete" | "ok" => "完成",
            "failed" | "error" | "rejected" => "失败",
            "running" | "streaming" => "运行中",
            "queued" | "pending" => "排队中",
            "cancelled" | "canceled" | "stopped" => "已停止",
            other => other,
        };
        let turn = row.get("user_round").and_then(Value::as_i64).unwrap_or(0);
        let group = if turn != current_turn {
            current_turn = turn;
            if turn > 0 {
                format!("第 {turn} 轮")
            } else {
                "会话准备".to_string()
            }
        } else {
            String::new()
        };
        let started = started_ms(row);
        let duration = row
            .get("completed_at")
            .and_then(timestamp_ms)
            .zip(started)
            .filter(|(end, start)| *end > *start)
            .map(|(end, start)| (end - start) / 1000.0)
            .or_else(|| row_duration(row))
            .unwrap_or(0.0);
        let time = started.map(format_clock).unwrap_or_default();
        let duration_text = format_duration(duration);
        let consumed = row_usage(row);
        let mut meta = Vec::new();
        if !time.is_empty() {
            meta.push(format!("开始 {time}"));
        }
        if !duration_text.is_empty() {
            meta.push(format!("耗时 {duration_text}"));
        }
        if let Some((total, ..)) = consumed {
            meta.push(format!("消耗 {}", format_tokens(total)));
        }
        if !status.is_empty() {
            meta.push(format!("状态 {status}"));
        }
        let body = truncate_chars(body, 900);
        let detail_lines = detail_line_estimate(&body);
        items.push(TrajectoryItem {
            group: group.clone().into(),
            kind,
            title: title.clone().into(),
            summary: summary.into(),
            detail: body.into(),
            detail_lines,
            status: status.into(),
            time: time.into(),
            failed,
            meta: meta.join(" · ").into(),
            round: turn.clamp(0, i64::from(i32::MAX)) as i32,
        });
        if failed {
            failed_count += 1;
        }
        match kind {
            2 => tools += 1,
            1 => runs += 1,
            _ => {}
        }
        if turn > 0 {
            turns.insert(turn);
        }
        if let Some(start) = started {
            let lane = trajectory_lane(kind);
            let end = start
                + if lane == 0 {
                    0.0
                } else {
                    duration.max(0.0) * 1000.0
                };
            real_start = real_start.min(start);
            real_end = real_end.max(end);
            detail.push(SpanPoint {
                start,
                end,
                kind,
                lane,
                failed,
                item_index: index as i32,
            });
            if !group.is_empty() && turn > 0 {
                detail_turns.push((turn, start));
            }
        }
        if kind == 1 {
            let (total, input, output, cache_read, cache_write) = consumed.unwrap_or_default();
            usage.push(UsagePoint {
                item_index: index as i32,
                title,
                failed,
                reported: consumed.is_some(),
                total,
                input,
                output,
                cache_read,
                cache_write,
            });
        }
    }

    let axis_value = page.get("axis");
    let full_axis = axis_value
        .and_then(|axis| axis.get("complete"))
        .and_then(Value::as_bool)
        == Some(true);
    let mut aggregate = if full_axis {
        aggregate_spans(page)
    } else {
        Vec::new()
    };
    aggregate.retain(|candidate| {
        !detail.iter().any(|point| {
            point.start <= candidate.end.max(candidate.start)
                && point.end.max(point.start) >= candidate.start
        })
    });
    if full_axis {
        if let Some(axis) = axis_value {
            real_start = axis
                .get("time_start_ms")
                .and_then(timestamp_ms)
                .unwrap_or(real_start);
            real_end = axis
                .get("time_end_ms")
                .and_then(timestamp_ms)
                .unwrap_or(real_end);
        }
    }
    if detail.is_empty() && aggregate.is_empty() {
        return TrajectoryProjection {
            items,
            audit: TrajectoryAudit::default(),
            segments: Vec::new(),
            ticks: Vec::new(),
            boundaries: Vec::new(),
            bars: Vec::new(),
        };
    }

    let mut points: Vec<SpanPoint> = aggregate.into_iter().chain(detail).collect();
    let intervals: Vec<(f64, f64)> = points
        .iter()
        .map(|point| (point.start, point.end))
        .collect();
    let warp = axis::idle_warp(&intervals);
    for point in &mut points {
        point.start = warp.map(point.start);
        point.end = warp.map(point.end).max(point.start);
    }
    let domain_start = warp.map(real_start);
    let mut domain_end = warp.map(real_end);
    for point in &points {
        domain_end = domain_end.max(point.end);
    }
    domain_end = domain_end.max(domain_start + 1.0);
    let domain = domain_end - domain_start;

    let raw_ticks = axis::axis_ticks(
        domain_start,
        domain_start,
        domain,
        AXIS_WIDTH_PX,
        axis::AxisMode::Duration,
    );
    let real_origin = warp.unmap(domain_start);
    let mut ticks = Vec::new();
    for tick in raw_ticks {
        let label = if warp.is_empty() {
            tick.label
        } else {
            axis::format_label(
                warp.unmap(tick.value) - real_origin,
                axis::AxisMode::Duration,
            )
        };
        if ticks
            .last()
            .is_some_and(|previous: &TrajectoryTick| previous.label.as_str() == label)
        {
            continue;
        }
        ticks.push(TrajectoryTick {
            pos: (tick.x / AXIS_WIDTH_PX) as f32,
            label: label.into(),
        });
    }

    let turn_candidates: Vec<(i64, f64)> = if full_axis {
        axis_value
            .and_then(|axis| axis.get("turns"))
            .and_then(Value::as_array)
            .map(|turns| {
                turns
                    .iter()
                    .filter_map(|turn| {
                        Some((turn.get("round")?.as_i64()?, turn.get("time_ms")?.as_f64()?))
                    })
                    .collect()
            })
            .unwrap_or(detail_turns)
    } else {
        detail_turns
    };
    let turn_candidates: Vec<(i64, f64)> = turn_candidates
        .into_iter()
        .map(|(turn, time)| {
            let mapped = warp.map(if time.abs() < 1e11 {
                time * 1000.0
            } else {
                time
            });
            (turn, (mapped - domain_start) / domain * AXIS_WIDTH_PX)
        })
        .collect();
    let boundaries = axis::thin_turns(&turn_candidates, AXIS_WIDTH_PX)
        .into_iter()
        .map(|turn| TrajectoryBoundary {
            pos: (turn.x / AXIS_WIDTH_PX) as f32,
            label: turn.label.into(),
        })
        .collect();

    let projected: Vec<TrajectorySegment> = points
        .iter()
        .map(|point| TrajectorySegment {
            offset: ((point.start - domain_start) / domain).clamp(0.0, 1.0) as f32,
            width: ((point.end - point.start) / domain).clamp(0.0, 1.0) as f32,
            kind: point.kind,
            lane: point.lane,
            failed: point.failed,
            item_index: point.item_index,
        })
        .collect();
    let pixels: Vec<axis::PixelSpan> = projected
        .iter()
        .enumerate()
        .map(|(index, point)| {
            let at_end = point.offset >= 1.0 && point.width <= 0.0;
            axis::PixelSpan {
                left: if at_end {
                    AXIS_WIDTH_PX - axis::MIN_SPAN_PX
                } else {
                    point.offset as f64 * AXIS_WIDTH_PX
                },
                right: if at_end {
                    AXIS_WIDTH_PX
                } else {
                    (point.offset + point.width).max(point.offset + 0.0005) as f64 * AXIS_WIDTH_PX
                },
                lane: point.lane,
                error: point.failed,
                selected: false,
                dimmed: false,
                outside: false,
                index: index as i64,
            }
        })
        .collect();
    let segments = axis::fold_spans(&pixels, AXIS_WIDTH_PX, axis::MIN_SPAN_PX)
        .into_iter()
        .map(|folded| {
            let mut point = projected[folded.index as usize].clone();
            point.offset = (folded.left / AXIS_WIDTH_PX) as f32;
            point.width = ((folded.right - folded.left) / AXIS_WIDTH_PX) as f32;
            point.failed = folded.error;
            point
        })
        .collect();

    let (bars, token_summary, delta_summary) = token_bars(&usage);
    let mut summary = Vec::new();
    summary.push(format!("工具 {tools}"));
    if runs > 0 {
        summary.push(format!("模型 {runs}"));
    }
    if !turns.is_empty() {
        summary.push(format!("{} 轮", turns.len()));
    }
    TrajectoryProjection {
        items,
        audit: TrajectoryAudit {
            enabled: true,
            start: format_clock(real_start).into(),
            end: format_clock(real_end).into(),
            span: format_duration((real_end - real_start).max(0.0) / 1000.0).into(),
            summary: summary.join(" · ").into(),
            failed: failed_count,
            token_summary: token_summary.into(),
            delta_summary: delta_summary.into(),
        },
        segments,
        ticks,
        boundaries,
        bars,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rows_group_turns_and_keep_bounded_details() {
        let page = json!({"trajectory": [
            {"kind":"user_message","user_round":2,"status":"completed","summary":"继续","started_at":1_700_000_000.0},
            {"kind":"tool_call","user_round":2,"status":"failed","tool_name":"shell","args_preview":"x".repeat(4000)}
        ]});
        let projection = trajectory_projection(&page);
        assert_eq!(projection.items.len(), 2);
        assert_eq!(projection.items[0].group.as_str(), "第 2 轮");
        assert_eq!(projection.items[1].status.as_str(), "失败");
        assert_eq!(projection.items[1].detail.chars().count(), 901);
    }

    #[test]
    fn axis_uses_shared_ticks_turns_and_idle_compression() {
        let page = json!({
            "axis": {"complete":true,"time_start_ms":1_700_000_000_000.0,"time_end_ms":1_700_003_600_000.0,"turns":[
                {"round":1,"time_ms":1_700_000_000_000.0},{"round":2,"time_ms":1_700_003_600_000.0}
            ]},
            "trajectory": [
                {"kind":"user_message","user_round":1,"status":"completed","started_at":1_700_000_000.0},
                {"kind":"assistant_message","user_round":1,"status":"completed","started_at":1_700_000_001.0,"completed_at":1_700_000_002.0},
                {"kind":"user_message","user_round":2,"status":"completed","started_at":1_700_003_600.0}
            ]
        });
        let projection = trajectory_projection(&page);
        assert!(!projection.ticks.is_empty());
        assert_eq!(projection.ticks[0].label.as_str(), "0ms");
        assert_eq!(projection.boundaries.len(), 2);
        assert!(projection.audit.span.as_str().contains("1h"));
        let positions: Vec<(i32, f32)> = projection
            .segments
            .iter()
            .map(|segment| (segment.item_index, segment.offset))
            .collect();
        assert!(
            projection
                .segments
                .iter()
                .find(|segment| segment.item_index == 2)
                .is_some_and(|segment| segment.offset > 0.9),
            "{positions:?}"
        );
    }

    #[test]
    fn consumption_bars_include_total_delta_and_cache() {
        let page = json!({"trajectory": [
            {"kind":"assistant_message","user_round":1,"status":"completed","started_at":100.0,"completed_at":101.0,"stats":{"usage":{"input_tokens":1000,"cache_read_tokens":400,"cache_write_tokens":100,"output_tokens":100}}},
            {"kind":"assistant_message","user_round":1,"status":"completed","started_at":102.0,"completed_at":104.2,"stats":{"usage":{"input_tokens":1500,"cache_read_tokens":1000,"output_tokens":200}}}
        ]});
        let projection = trajectory_projection(&page);
        assert_eq!(projection.bars.len(), 2);
        assert!((projection.bars[0].ratio - 1600.0 / 2700.0).abs() < 0.001);
        assert_eq!(projection.bars[1].ratio, 1.0);
        assert!(projection.bars[0].label.contains("本步共 1.6k tok"));
        assert!(projection.bars[1].label.contains("新增 1.1k tok"));
        assert!((projection.bars[1].cache_ratio - 0.4).abs() < 0.001);
        assert_eq!(projection.audit.token_summary.as_str(), "共 4.3k tok");
    }

    #[test]
    fn aggregate_tiles_cover_the_full_thread_without_duplicating_detail() {
        let page = json!({
            "axis":{"complete":true,"time_start_ms":0.0,"time_end_ms":20_000.0,"turns":[]},
            "tiles":[{"start":0.0,"end":10.0,"count":4,"input_count":1,"model_count":1,"tool_count":2,"failed":0}],
            "trajectory":[{"kind":"assistant_message","user_round":1,"status":"completed","started_at":2.0,"completed_at":3.0}]
        });
        let projection = trajectory_projection(&page);
        assert!(projection.segments.iter().any(|span| span.item_index < 0));
        assert!(projection.segments.iter().any(|span| span.item_index == 0));
    }
}
