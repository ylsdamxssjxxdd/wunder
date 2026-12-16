use super::{EventEmitter, Orchestrator, OrchestratorError, RoundInfo, TokenUsage};
use serde_json::json;

pub(super) fn request_context_tokens(usage: &TokenUsage) -> Option<i64> {
    // Occupancy is the whole prompt the provider saw, cache buckets included;
    // `input` alone is only the uncached share after `normalize_usage`.
    let prompt = usage.prompt_tokens();
    (!usage.estimated && prompt > 0).then_some(prompt.min(i64::MAX as u64) as i64)
}

/// Context occupancy for providers that compute the exact prompt locally.
///
/// The virtual simulator marks its usage `estimated = true` because its numbers
/// are synthesized rather than billed, yet its `input` is a precise count of the
/// prompt that was actually sent. Treating it as observed lets the simulator
/// report context occupancy and trigger compaction exactly like a real provider
/// without flipping `estimated`, which would trip the output-limit heuristic.
pub(super) fn simulated_request_context_tokens(usage: &TokenUsage) -> Option<i64> {
    let prompt = usage.prompt_tokens();
    (prompt > 0).then_some(prompt.min(i64::MAX as u64) as i64)
}

impl Orchestrator {
    // Account completed provider responses before validating their tool calls.
    // Invalid calls still consumed tokens; network failures without usage do not.
    pub(super) async fn account_model_usage(
        &self,
        usage: &TokenUsage,
        emitter: &EventEmitter,
        round: RoundInfo,
        tariff: Option<crate::ops::model_cost::Tariff>,
        purpose: &str,
    ) -> Result<(), OrchestratorError> {
        let charge = tariff.and_then(|rate| rate.charge(usage));
        let cumulative = emitter.record_usage(usage, charge, purpose);
        let mut payload = json!({
            "usage": usage,
            "round_usage": cumulative,
            "request_consumed_tokens": cumulative.total,
            "purpose": purpose,
        });
        if let Some(charge) = charge {
            payload["usage_charge"] = json!(charge);
        }
        round.insert_into(payload.as_object_mut().expect("usage object"));
        // Cumulative snapshots are replay-safe, including partial failed turns.
        emitter.emit("model_usage", payload).await;
        // Quota admission runs before each HTTP attempt, including provider fallbacks.
        // Provider token usage remains diagnostic and never affects the user's allowance.
        Ok(())
    }
}

pub(super) fn accumulate_usage(target: &mut TokenUsage, usage: &TokenUsage) {
    target.input = target.input.saturating_add(usage.input);
    target.output = target.output.saturating_add(usage.output);
    target.cache_read = target.cache_read.saturating_add(usage.cache_read);
    target.cache_write = target.cache_write.saturating_add(usage.cache_write);
    target.total = target.total.saturating_add(usage.total);
    // A mixed turn has no exact reasoning split if any response omitted it.
    target.reasoning = match (target.reasoning, usage.reasoning) {
        (Some(left), Some(right)) => Some(left.saturating_add(right)),
        _ => None,
    };
    target.estimated |= usage.estimated;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_context_uses_only_observed_input() {
        let mut usage = TokenUsage {
            input: 120,
            output: 10,
            total: 170,
            reasoning: Some(40),
            cache_read: 0,
            cache_write: 0,
            estimated: false,
        };
        assert_eq!(request_context_tokens(&usage), Some(120));
        usage.estimated = true;
        assert_eq!(request_context_tokens(&usage), None);
        usage.estimated = false;
        usage.input = 0;
        assert_eq!(request_context_tokens(&usage), None);
    }

    #[test]
    fn simulated_usage_reports_occupancy_without_losing_its_estimated_flag() {
        // The simulator keeps `estimated = true` for billing semantics, so the
        // strict accessor stays silent and the dedicated one carries occupancy.
        let usage = TokenUsage {
            input: 321,
            output: 10,
            total: 371,
            reasoning: Some(40),
            cache_read: 0,
            cache_write: 0,
            estimated: true,
        };
        assert_eq!(request_context_tokens(&usage), None);
        assert_eq!(simulated_request_context_tokens(&usage), Some(321));
        let empty = TokenUsage {
            input: 0,
            ..Default::default()
        };
        assert_eq!(simulated_request_context_tokens(&empty), None);
    }

    #[test]
    fn includes_rejected_and_summary_responses_without_fabricating_unknown_reasoning() {
        let mut total = TokenUsage {
            reasoning: Some(0),
            ..Default::default()
        };
        for usage in [
            TokenUsage {
                input: 100,
                output: 10,
                total: 130,
                reasoning: Some(20),
                cache_read: 0,
                cache_write: 0,
                estimated: false,
            },
            TokenUsage {
                input: 120,
                output: 20,
                total: 140,
                reasoning: None,
                cache_read: 0,
                cache_write: 0,
                estimated: false,
            },
            TokenUsage {
                input: 30,
                output: 10,
                total: 40,
                reasoning: Some(0),
                cache_read: 0,
                cache_write: 0,
                estimated: true,
            },
        ] {
            accumulate_usage(&mut total, &usage);
        }
        assert_eq!(
            total,
            TokenUsage {
                input: 250,
                output: 40,
                total: 310,
                reasoning: None,
                cache_read: 0,
                cache_write: 0,
                estimated: true
            }
        );
    }
}
