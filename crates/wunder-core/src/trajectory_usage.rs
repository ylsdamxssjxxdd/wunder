//! Token buckets for one request in a thread trajectory, not the running turn total.
use serde_json::Value;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StepUsage {
    /// Provider-reported total (may include reasoning); distinct from the chart buckets.
    pub reported_total: Option<f64>,
    pub input: Option<f64>,
    pub cache_read: Option<f64>,
    pub cache_write: Option<f64>,
    pub output: Option<f64>,
    pub think: Option<f64>,
}

impl StepUsage {
    /// The histogram compares prompt (including both cache buckets) and visible output.
    /// A missing breakdown is not a reported zero.
    pub fn bar_total(self) -> Option<f64> {
        let mut buckets = [self.input, self.cache_read, self.cache_write, self.output]
            .into_iter()
            .flatten();
        buckets
            .next()
            .map(|first| buckets.fold(first, |a, b| a + b))
    }
}

fn number(source: &Value, keys: &[&str]) -> Option<f64> {
    keys.iter().find_map(|key| {
        let value = source.get(key)?;
        value
            .as_f64()
            .or_else(|| value.as_str()?.trim().parse().ok())
            .filter(|n| n.is_finite() && *n >= 0.0)
    })
}

fn from_object(source: &Value) -> Option<StepUsage> {
    let usage = StepUsage {
        reported_total: number(source, &["total_tokens", "totalTokens"]),
        input: number(
            source,
            &[
                "input_tokens",
                "prompt_tokens",
                "inputTokens",
                "promptTokens",
                "input",
                "prompt",
            ],
        ),
        cache_read: number(
            source,
            &[
                "cache_read_tokens",
                "cached_input_tokens",
                "cache_read_input_tokens",
                "cached_tokens",
                "cacheReadTokens",
                "cacheReadInputTokens",
            ],
        ),
        cache_write: number(
            source,
            &[
                "cache_write_tokens",
                "cache_creation_input_tokens",
                "cacheWriteTokens",
                "cacheCreationInputTokens",
            ],
        ),
        output: number(
            source,
            &[
                "output_tokens",
                "completion_tokens",
                "outputTokens",
                "completionTokens",
                "output",
                "completion",
            ],
        ),
        think: number(
            source,
            &["reasoning_tokens", "reasoningTokens", "reasoning"],
        ),
    };
    (usage != StepUsage::default()).then_some(usage)
}

/// Resolve one whole usage object, from either the assistant payload or bounded
/// row stats. A zero cache bucket is normally omitted by `TokenUsage`: filling
/// it from a different object (especially `round_usage`) invents consumption.
pub fn step_usage(payload: &Value) -> Option<StepUsage> {
    fn message_stats(v: &Value) -> Option<&Value> {
        ["message_stats", "messageStats"]
            .iter()
            .find_map(|k| v.get(k).filter(|v| v.is_object()))
    }
    let stats = payload.get("stats");
    let data = payload.get("data");
    let data_stats = data.and_then(|d| d.get("stats"));
    let containers = [
        Some(payload),
        message_stats(payload),
        payload.get("meta").and_then(message_stats),
        stats,
        stats.and_then(message_stats),
        data,
        data.and_then(message_stats),
        data_stats,
        data_stats.and_then(message_stats),
    ];
    let sources = || containers.iter().copied().flatten();
    if let Some(usage) = sources().find_map(|s| from_object(s.get("usage")?)) {
        return Some(usage);
    }
    let multi_request = |s: &Value| {
        number(s, &["model_request_count", "modelRequestCount"]).is_some_and(|n| n > 1.0)
    };
    if let Some(usage) = sources()
        .filter(|s| !multi_request(s))
        .find_map(from_object)
    {
        return Some(usage);
    }
    // Unmarked legacy roundUsage is the last resort, never a known multi-request sum.
    if sources().any(multi_request) {
        return None;
    }
    sources().find_map(|s| {
        ["round_usage", "roundUsage"]
            .into_iter()
            .find_map(|key| from_object(s.get(key)?))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn omitted_cache_is_not_backfilled_from_turn_totals() {
        let request = json!({"input_tokens": 1800, "output_tokens": 20});
        let stats = json!({
            "usage": request, "model_request_count": 3,
            "round_usage": {"input_tokens": 1900, "cache_read_tokens": 4000, "cache_write_tokens": 60}
        });
        for payload in [json!({"usage":request, "message_stats": stats}), stats] {
            let step = step_usage(&payload).unwrap();
            assert_eq!(
                (step.bar_total(), step.cache_read, step.cache_write),
                (Some(1820.0), None, None)
            );
        }
    }

    #[test]
    fn canonical_buckets_and_explicit_zero_are_retained() {
        let usage = step_usage(&json!({"usage": {
            "input_tokens": 50, "cache_read_tokens": 0, "cache_write_tokens": 7, "output_tokens": 5, "reasoning_tokens": 2
        }})).unwrap();
        assert_eq!(usage.cache_read, Some(0.0));
        assert_eq!(usage.bar_total(), Some(62.0));
    }

    #[test]
    fn wrapped_and_flat_steps_precede_legacy_round_fallback() {
        let round = json!({"inputTokens": "4200", "outputTokens": 30});
        let step = json!({"inputTokens": "400", "outputTokens": 5});
        for payload in [
            json!({"round_usage":round, "stats":{"messageStats":{"usage":step}}}),
            json!({"roundUsage":round, "data":step}),
        ] {
            assert_eq!(step_usage(&payload).unwrap().bar_total(), Some(405.0));
        }
        assert_eq!(
            step_usage(&json!({"data":{"messageStats":{"roundUsage":round}}}))
                .unwrap()
                .bar_total(),
            Some(4230.0)
        );
        assert_eq!(
            step_usage(&json!({"message_stats":{"model_request_count":3, "round_usage": round}})),
            None
        );
    }
}
