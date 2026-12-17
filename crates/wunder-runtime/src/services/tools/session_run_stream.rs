use crate::orchestrator::Orchestrator;
use crate::schemas::WunderRequest;
use anyhow::{anyhow, Result};
use futures::StreamExt;
use serde_json::Value;
use std::sync::Arc;

pub(super) struct SessionRunStreamOutcome {
    pub answer: Option<String>,
}

pub(super) fn run_request(
    orchestrator: Arc<Orchestrator>,
    request: WunderRequest,
    cancellation: Option<tokio_util::sync::CancellationToken>,
    mut progress: Option<crate::services::subagents::runtime_progress::RuntimeProgress>,
) -> futures::future::BoxFuture<'static, Result<SessionRunStreamOutcome>> {
    // Box the recursive tool -> child -> orchestrator future at this boundary.
    Box::pin(async move {
        if cancellation
            .as_ref()
            .is_some_and(|token| token.is_cancelled())
        {
            return Err(anyhow!("interrupted"));
        }
        // A child stop must end the stream consumer even while the provider or
        // a tool is still producing events: checking the token only once before
        // opening the stream left interrupted children running to completion.
        let cancel = async {
            match &cancellation {
                Some(token) => token.cancelled().await,
                None => std::future::pending::<()>().await,
            }
        };
        tokio::pin!(cancel);
        let stream_source = orchestrator.clone();
        let mut stream = tokio::select! {
            biased;
            _ = &mut cancel => return Err(anyhow!("interrupted")),
            result = stream_source.stream(request) => Box::pin(result?),
        };
        let mut outcome = None;
        let mut failure = None;
        loop {
            let next = tokio::select! {
                biased;
                _ = &mut cancel => {
                    if let Some(progress) = progress.as_mut() {
                        let _ = progress.flush(&orchestrator).await;
                    }
                    return Err(anyhow!("interrupted"));
                }
                next = stream.next() => next,
            };
            let Some(event) = next else {
                break;
            };
            let event = match event {
                Ok(item) => item,
                Err(_) => continue,
            };
            let payload = event
                .data
                .get("data")
                .cloned()
                .unwrap_or_else(|| event.data.clone());
            let event_name = event.event.trim().to_ascii_lowercase();
            if let Some(progress) = progress.as_mut() {
                if let Err(error) = progress.observe(&orchestrator, &event_name, &payload).await {
                    tracing::warn!("publish child progress failed: {error}");
                }
            }
            if event_name == "error" {
                failure = Some(extract_error_text(&payload, &event.data));
                continue;
            }
            if event_name != "final" {
                continue;
            }
            outcome = Some(child_outcome(&payload, &event.data));
        }
        // Drain settlement before releasing ownership of the reusable child session.
        if let Some(progress) = progress.as_mut() {
            if let Err(error) = progress.flush(&orchestrator).await {
                tracing::warn!("flush child progress failed: {error}");
            }
        }
        if let Some(failure) = failure {
            return Err(anyhow!(failure));
        }
        outcome.unwrap_or_else(|| Err(anyhow!("child stream ended without a final response")))
    })
}

// A `final` event acknowledges transport settlement, not task success.
// Guard stops intentionally carry a human-readable diagnostic in `answer`.
fn child_outcome(payload: &Value, fallback: &Value) -> Result<SessionRunStreamOutcome> {
    let field = |name: &str| {
        [payload, fallback]
            .into_iter()
            .filter_map(|data| data.get(name)?.as_str())
            .map(str::trim)
            .find(|text| !text.is_empty())
    };
    let answer = field("answer")
        .or_else(|| field("content"))
        .or_else(|| field("message"));
    let reason = field("stop_reason").unwrap_or_default();
    if matches!(
        reason,
        "tool_failure_guard" | "tool_no_progress_guard" | "max_rounds" | "max_tokens"
    ) {
        return Err(anyhow!(
            "child stopped ({reason}): {}",
            answer.unwrap_or("no final answer")
        ));
    }
    let answer = answer.ok_or_else(|| anyhow!("child finished without a usable answer"))?;
    Ok(SessionRunStreamOutcome {
        answer: Some(answer.to_owned()),
    })
}

fn extract_error_text(payload: &Value, fallback: &Value) -> String {
    let code = payload
        .get("code")
        .and_then(Value::as_str)
        .or_else(|| fallback.get("code").and_then(Value::as_str))
        .map(str::trim)
        .unwrap_or("");
    let message = payload
        .get("message")
        .and_then(Value::as_str)
        .or_else(|| fallback.get("message").and_then(Value::as_str))
        .map(str::trim)
        .unwrap_or("");
    let detail = if message.is_empty() {
        serde_json::to_string(payload).unwrap_or_default()
    } else {
        message.to_string()
    };
    if code.is_empty() {
        detail
    } else {
        format!("code={code}, message={detail}")
    }
}

#[cfg(test)]
mod tests {
    use super::{child_outcome, extract_error_text};
    use serde_json::json;

    #[test]
    fn subagent_guard_diagnostics_are_not_winning_answers() {
        for reason in [
            "tool_failure_guard",
            "tool_no_progress_guard",
            "max_rounds",
            "max_tokens",
        ] {
            let err = child_outcome(
                &json!({"answer":"diagnostic"}),
                &json!({"stop_reason":reason}),
            )
            .err()
            .unwrap();
            assert!(err.to_string().contains(reason));
            assert!(err.to_string().contains("diagnostic"));
        }
        assert!(child_outcome(&json!({"answer":"  "}), &json!({})).is_err());
        let ok = child_outcome(
            &json!({"answer":"done","stop_reason":"model_response"}),
            &json!({}),
        )
        .unwrap();
        assert_eq!(ok.answer.as_deref(), Some("done"));
    }

    #[test]
    fn extract_error_text_prefers_payload_code_and_message() {
        let payload = json!({
            "code": "USER_BUSY",
            "message": "busy now",
        });
        let fallback = json!({
            "code": "INTERNAL_ERROR",
            "message": "fallback",
        });
        assert_eq!(
            extract_error_text(&payload, &fallback),
            "code=USER_BUSY, message=busy now"
        );
    }

    #[test]
    fn extract_error_text_falls_back_to_serialized_payload() {
        let payload = json!({
            "detail": { "trace": "abc" }
        });
        let fallback = json!({});
        let text = extract_error_text(&payload, &fallback);
        assert!(text.contains("\"detail\""));
        assert!(text.contains("\"trace\""));
    }
}
