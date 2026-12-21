//! Per-turn statistics footer (§7.3 A).
//!
//! Every finished turn carries a `message_stats` object: the runtime builds it
//! in `build_persisted_message_stats` and the desktop façade either resolves it
//! onto `NativeMessage::stats` (durable history) or hands the raw object to
//! the live stream. Both paths land here, so the row a user sees while the
//! answer streams and the row they see after a restart are built by the same
//! code from the same keys.
//!
//! The timeline used to render none of this: `update_active_stats` computed a
//! duration that nothing read, and the history projection ignored the statistics
//! entirely. Keeping the projection in one function is what stops the two from
//! drifting again.
//!
//! A footer is a list of metric entries rather than one joined string because
//! the row is icon + value (no labels), matching the web messenger's
//! `MessageStats.vue`: the label survives only as the tooltip.

use serde_json::Value;

/// One rendered metric: the value plus the icon key `ToolIcons.image` maps to an
/// SVG, and the label used as the hover tooltip.
#[derive(Debug, Clone, PartialEq)]
pub struct Metric {
    /// A web-compatible footer metric or user-round status.
    pub key: &'static str,
    /// Icon key understood by `ui/tool_icons.slint`.
    pub icon: &'static str,
    /// Display value, already abbreviated (`12.4s`, `68.2k`, `3`).
    pub value: String,
}

/// Icon per metric, mirroring the web component so the two front ends agree on
/// what each number looks like.
fn icon_for(key: &str) -> &'static str {
    match key {
        "round" => "hashtag",
        "credits" => "coins",
        "duration" => "stopwatch",
        "speed" => "gauge-high",
        "quota" => "bolt",
        _ => "wrench",
    }
}

fn metric(key: &'static str, value: String) -> Metric {
    Metric {
        key,
        icon: icon_for(key),
        value,
    }
}

/// The runtime and history both resolve numeric values through the native façade.
pub fn metrics(message_stats: &Value) -> Vec<Metric> {
    metrics_from_native(&wunder_desktop::native::NativeMessageStats::from_payload(
        message_stats,
    ))
}

pub fn metrics_from_native(stats: &wunder_desktop::native::NativeMessageStats) -> Vec<Metric> {
    if stats.is_empty() {
        return Vec::new();
    }
    vec![
        metric(
            "duration",
            stats.duration_s.map(duration).unwrap_or_else(|| "-".into()),
        ),
        metric(
            "speed",
            stats
                .speed_tps
                .map(|value| format!("{value:.1} t/s"))
                .unwrap_or_else(|| "-".into()),
        ),
        metric(
            "quota",
            stats
                .consumed_tokens
                .map(count)
                .unwrap_or_else(|| "--".into()),
        ),
        metric(
            "credits",
            stats.credits.map(count).unwrap_or_else(|| "--".into()),
        ),
    ]
}

/// The user round is a thread-wide ordinal from the runtime, not a model round
/// or an index in the bounded history window.
pub fn with_user_round(mut metrics: Vec<Metric>, round: i64) -> Vec<Metric> {
    if round > 0 {
        metrics.insert(0, metric("round", round.to_string()));
    }
    metrics
}

/// What the bubble under a turn reports: that turn's own phase, and only that.
///
/// A child run is a separate execution unit with its own card and its own live
/// status. It must never stand in for the parent's phase, and nothing here
/// rewrites the phrase because some child happens to be running: the bubble
/// used to read 「子智能体执行中」 for the whole remainder of a turn as soon as a
/// background child was alive, so an answer that was streaming, calling tools
/// or waiting on the model claimed the child was the one being observed. The
/// caller passes the phrase the parent turn's own event published
/// (`llm_request` / `llm_output_delta` / tool frames / terminal frames).
///
/// The only phrases that map to the child chip are the ones that name child
/// activity themselves (`子智能体执行中` / `subagent_running`), which a durable
/// history row or another client may still carry; this function renders them
/// but no projection invents them.
pub fn with_status(metrics: Vec<Metric>, state: &str) -> Vec<Metric> {
    // Runtime states can carry an informative suffix (for example, queue
    // position).  The footer should retain that useful detail while selecting
    // its presentation from the same status family as the web messenger.
    let state = state.trim();
    let (key, label) = match state {
        "已停止" | "cancelled" | "canceled" | "interrupted" | "stopped" => {
            ("status-stopped", "已停止")
        }
        "执行失败" | "failed" | "error" | "rejected" => ("status-error", "任务失败"),
        "等待用户输入" | "waiting_input" | "waiting_user_input" | "等待确认"
        | "waiting_approval" => ("status-waiting", "等待确认"),
        "正在执行工具…" | "使用工具中" | "tool_running" | "tooling" => {
            ("status-tool", "使用工具中")
        }
        "子智能体执行中" | "subagent_running" => ("status-subagent", "子智能体执行中"),
        "正在思考…" | "正在生成…" | "模型输出中" | "model_outputting" | "streaming" => {
            ("status-outputting", "模型输出中")
        }
        "模型响应中" | "请求中" | "requesting" | "waiting_first_output" => {
            ("status-requesting", "请求中")
        }
        "上下文压缩中…" | "上下文压缩中" | "compacting" => {
            ("status-compacting", "上下文压缩中")
        }
        "正在排队" | "任务已排队…" | "queued" | "pending" => ("status-queued", "排队中"),
        "" | "任务完成" | "输出已结束" | "completed" | "done" | "final" => return metrics,
        _ if state.starts_with("模型请求正在排队")
            || state.starts_with("正在排队")
            || state.starts_with("任务已排队") =>
        {
            ("status-queued", state)
        }
        _ if state.starts_with("正在执行工具") => ("status-tool", "使用工具中"),
        _ if state.starts_with("上下文压缩中") => ("status-compacting", "上下文压缩中"),
        _ if state.starts_with("模型响应中") => ("status-requesting", "请求中"),
        _ if state.starts_with("模型服务暂时不可用") || state.starts_with("正在重试") => {
            ("status-running", state)
        }
        _ if state.starts_with("正在思考") || state.starts_with("正在生成") => {
            ("status-outputting", "模型输出中")
        }
        // A goal execution is still a request owned by this assistant bubble.
        // Do not leak its internal scheduling phrase into the reader-facing
        // status line.
        _ if state.starts_with("目标继续执行") => ("status-requesting", "请求中"),
        _ => ("status-running", "处理中"),
    };
    let mut result = Vec::with_capacity(metrics.len() + 1);
    result.push(Metric {
        key: "status",
        icon: key,
        value: label.into(),
    });
    // The round badge sits right next to the state so it stays put while the
    // status chip changes during a long turn.
    result.extend(
        metrics
            .iter()
            .filter(|metric| metric.key == "round")
            .cloned(),
    );
    result.extend(metrics.into_iter().filter(|metric| metric.key != "round"));
    result
}

/// Match the web footer's precision for seconds, minutes and hours. 秒一律取整：
/// 运行中的秒表逐秒推进，带小数的数字每 0.1 秒跳一次反而看不清。
pub fn duration(seconds: f64) -> String {
    let total = seconds.max(0.0).round() as u64;
    let minutes = total / 60;
    let hours = minutes / 60;
    let sec = total % 60;
    let m = minutes % 60;
    if hours > 0 {
        format!("{}h {}m {}s", hours, m, sec)
    } else if minutes > 0 {
        format!("{}m {}s", minutes, sec)
    } else {
        format!("{}s", sec)
    }
}

/// 把 [`duration`] 生成的标签读回秒数。秒表校准只用这一个通道：服务端报的是
/// 标签，本地需要的是数值基准，读回比另开一条数值字段更不容易走偏。
pub fn parse_duration(label: &str) -> Option<f64> {
    let mut total = 0.0;
    let mut seen = false;
    for part in label.split_whitespace() {
        let (value, scale) = if let Some(value) = part.strip_suffix('h') {
            (value, 3600.0)
        } else if let Some(value) = part.strip_suffix('m') {
            (value, 60.0)
        } else if let Some(value) = part.strip_suffix('s') {
            (value, 1.0)
        } else {
            return None;
        };
        let value: f64 = value.parse().ok()?;
        if !(0.0..=1_000_000.0).contains(&value) {
            return None;
        }
        total += value * scale;
        seen = true;
    }
    seen.then_some(total)
}

fn count(value: f64) -> String {
    let value = value.trunc();
    if value < 1000.0 {
        return format!("{value:.0}");
    }
    let (scaled, unit) = if value >= 1_000_000.0 {
        (value / 1_000_000.0, "m")
    } else {
        (value / 1000.0, "k")
    };
    let text = if scaled >= 100.0 {
        format!("{scaled:.0}")
    } else {
        format!("{scaled:.1}")
    };
    format!("{}{unit}", text.strip_suffix(".0").unwrap_or(&text))
}

/// Digs the `message_stats` object out of an event payload, whether it sits at
/// the top level or under the payload's `meta`.
pub fn message_stats(payload: &Value) -> Option<&Value> {
    payload.get("message_stats").or_else(|| {
        payload
            .get("meta")
            .and_then(|meta| meta.get("message_stats"))
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn duration_labels_parse_back_to_seconds() {
        assert_eq!(super::parse_duration("0s"), Some(0.0));
        assert_eq!(super::parse_duration("42s"), Some(42.0));
        assert_eq!(super::parse_duration("1m 5s"), Some(65.0));
        assert_eq!(super::parse_duration("1h 2m 3s"), Some(3723.0));
        // 秒表只接受自己写出的形状：占位符和空串都不能被当成 0 秒。
        assert_eq!(super::parse_duration("--"), None);
        assert_eq!(super::parse_duration(""), None);
    }

    use super::*;
    use serde_json::json;

    fn values(metrics: &[Metric]) -> Vec<(&str, &str)> {
        metrics
            .iter()
            .map(|metric| (metric.key, metric.value.as_str()))
            .collect()
    }

    #[test]
    fn complete_footer_matches_web_order_units_and_round_identity() {
        let stats = json!({
            "interaction_duration_s": 3725.25, "request_consumed_tokens": 4096,
            "toolCalls": 0, "context_occupancy_tokens": 120000,
            "avg_model_round_speed_rounds": 2, "avg_model_round_speed_tps": 68234,
            "model_request_count": 4, "account_credits_consumed": 0
        });
        let native = wunder_desktop::native::NativeMessageStats::from_payload(&stats);
        let live = with_user_round(metrics(&stats), 57);
        assert_eq!(live, with_user_round(metrics_from_native(&native), 57));
        assert_eq!(
            values(&live),
            vec![
                ("round", "57"),
                ("duration", "1h 2m 5s"),
                ("speed", "68234.0 t/s"),
                ("quota", "4.1k"),
                ("credits", "4")
            ]
        );
    }

    #[test]
    fn zero_and_missing_are_distinct_and_unreported_metrics_stay_readable() {
        assert!(metrics(&json!({})).is_empty());
        assert_eq!(
            values(&metrics(&json!({"toolCalls": 0, "contextTokens": 0}))),
            vec![
                ("duration", "-"),
                ("speed", "-"),
                ("quota", "--"),
                ("credits", "--")
            ]
        );
        assert_eq!(duration(125.4), "2m 5s");
        assert_eq!(count(2048.0), "2k");
    }

    #[test]
    fn the_same_event_round_trips_through_both_message_stats_holders() {
        let stats = json!({"interaction_duration_s": 1.0});
        assert!(message_stats(&json!({"message_stats": stats.clone()})).is_some());
        assert!(message_stats(&json!({"meta": {"message_stats": stats}})).is_some());
    }

    /// A background child used to rewrite the parent's chip to
    /// 「子智能体执行中」 whenever the parent was active. Each parent phase must
    /// keep its own chip, and terminal/waiting phases must keep their own
    /// outcome, with no child argument able to reach the projection at all.
    #[test]
    fn parent_phases_keep_their_own_chip_and_never_become_child_activity() {
        for (state, icon) in [
            ("requesting", "status-requesting"),
            ("模型响应中", "status-requesting"),
            ("streaming", "status-outputting"),
            ("正在生成…", "status-outputting"),
            ("tool_running", "status-tool"),
            ("正在执行工具…", "status-tool"),
            ("compacting", "status-compacting"),
            ("queued", "status-queued"),
            ("stopped", "status-stopped"),
            ("error", "status-error"),
            ("waiting_approval", "status-waiting"),
        ] {
            let metrics = with_status(Vec::new(), state);
            assert_eq!(metrics[0].icon, icon, "state {state}");
            assert_ne!(metrics[0].icon, "status-subagent", "state {state}");
        }
        // A settled turn keeps its identity and gains no status chip at all.
        let settled = with_status(with_user_round(Vec::new(), 3), "completed");
        assert!(settled
            .iter()
            .all(|metric| metric.icon != "status-subagent"));
        assert_eq!(values(&settled), vec![("round", "3")]);
    }

    #[test]
    fn live_footer_normalizes_prefixed_queue_and_subagent_states() {
        let queued = with_status(Vec::new(), "模型请求正在排队 · 前方 2 个任务");
        assert_eq!(queued[0].icon, "status-queued");
        assert_eq!(queued[0].value, "模型请求正在排队 · 前方 2 个任务");

        let subagent = with_status(Vec::new(), "subagent_running");
        assert_eq!(subagent[0].icon, "status-subagent");
        assert_eq!(subagent[0].value, "子智能体执行中");
    }

    #[test]
    fn provider_retry_preserves_attempt_and_backoff_in_live_footer() {
        for state in [
            "模型服务暂时不可用 · 正在重试 2/5（4 秒后）",
            "模型服务暂时不可用 · 正在重试…",
            "正在重试…",
        ] {
            let status = with_status(Vec::new(), state);
            assert_eq!(status[0].icon, "status-running");
            assert_eq!(status[0].value, state);
        }
    }

    #[test]
    fn live_status_keeps_the_turn_round_badge() {
        // The reader must see which user round a running answer belongs to;
        // a status frame may reorder the footer but must never drop the round.
        let live = with_status(with_user_round(Vec::new(), 57), "tool_running");
        assert_eq!(
            values(&live),
            vec![("status", "使用工具中"), ("round", "57")]
        );

        let settled = with_status(with_user_round(Vec::new(), 57), "任务完成");
        assert_eq!(values(&settled), vec![("round", "57")]);
    }
}
