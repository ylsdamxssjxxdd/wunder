//! 真实在线模型的 Dive 延迟与动作正确性基准。
//!
//! API key 只进入内存配置，报告不包含凭据、请求头或原始模型内容。

use super::desktop_control_impl as dc;
use super::dive_bench::{DiveBenchOptions, DiveBenchSample};
use crate::config::{Config, LlmModelConfig};
use crate::core::config_store::ConfigStore;
use crate::schemas::WunderRequest;
use crate::state::{AppState, AppStateInitOptions};
use futures::StreamExt;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Clone, Copy)]
enum LiveTaskKind {
    Move,
    Refresh,
    Scroll,
}

impl LiveTaskKind {
    fn name(self) -> &'static str {
        match self {
            Self::Move => "move_mouse",
            Self::Refresh => "press_f5",
            Self::Scroll => "scroll_down_5",
        }
    }

    fn prompt(self) -> &'static str {
        match self {
            Self::Move => "将鼠标移动到截图坐标 (400,360)，只执行这一步，不要解释。",
            Self::Refresh => "按下 F5 刷新当前页面，只执行这一步，不要解释。",
            Self::Scroll => "在当前位置向下滚动 5 格，只执行这一步，不要解释。",
        }
    }
}

#[derive(Default)]
struct LiveOutcome {
    passed: bool,
    ttft_ms: Option<u64>,
    first_action_ms: Option<u64>,
    completion_ms: Option<u64>,
    action: String,
    actions: Vec<String>,
    action_model_rounds: Vec<i64>,
    duplicate_actions: usize,
    wrong_actions: usize,
    final_seen: bool,
    error: Option<String>,
}

fn sample(
    metric: &str,
    profile: &str,
    passed: bool,
    latency_ms: Option<u64>,
    details: Value,
) -> DiveBenchSample {
    DiveBenchSample {
        metric: metric.to_string(),
        profile: profile.to_string(),
        status: if passed {
            "passed".into()
        } else {
            "failed".into()
        },
        latency_ms: latency_ms.map(|value| value as f64),
        observation_id: None,
        error_px: None,
        cache: None,
        details,
    }
}

pub async fn run(config: &Config, options: &DiveBenchOptions, samples: &mut Vec<DiveBenchSample>) {
    let model =
        std::env::var("WUNDER_DIVE_LIVE_MODEL").unwrap_or_else(|_| "deepseek-flash".to_string());
    let Ok(api_key) =
        std::env::var("DEEPSEEK_API_KEY").or_else(|_| std::env::var("WUNDER_DEEPSEEK_TEST_KEY"))
    else {
        samples.push(sample(
            "live_task",
            &model,
            false,
            None,
            json!({"status":"skipped","reason":"DEEPSEEK_API_KEY is not configured"}),
        ));
        return;
    };
    let mut live_config = config.clone();
    live_config.server.mode = "desktop".into();
    live_config.storage.backend = "sqlite".into();
    live_config.storage.data_root = options
        .output
        .join("live-state")
        .to_string_lossy()
        .into_owned();
    live_config.workspace.root = options
        .output
        .join("live-workspace")
        .to_string_lossy()
        .into_owned();
    live_config.tools.desktop_control.enabled = true;
    live_config.tools.automation.enabled = true;
    live_config.tools.automation.execution_mode = "standard".into();
    live_config.tools.automation.pause_on_user_input = false;
    live_config.tools.automation.brain_reasoning_effort = "none".into();
    live_config.tools.builtin.enabled = vec![
        crate::tools::resolve_tool_name("desktop_plan"),
        crate::tools::resolve_tool_name("desktop_control"),
    ];
    live_config.llm.default = model.clone();
    live_config.llm.models.insert(
        model.clone(),
        LlmModelConfig {
            provider: Some("deepseek".into()),
            model: Some(model.clone()),
            base_url: Some("https://api.deepseek.com".into()),
            api_key: Some(api_key),
            max_rounds: Some(4),
            max_context: Some(131072),
            max_output: Some(512),
            timeout_s: Some(60),
            stream: Some(true),
            support_vision: Some(true),
            tool_call_mode: Some("function_call".into()),
            reasoning_effort: Some("none".into()),
            temperature: Some(0.0),
            ..Default::default()
        },
    );
    let store =
        ConfigStore::from_config(options.output.join("live-config.yaml"), live_config.clone());
    let state = match AppState::new_with_options(
        store,
        live_config,
        AppStateInitOptions::cli_default().with_start_thread_runtime(false),
    ) {
        Ok(state) => Arc::new(state),
        Err(error) => {
            samples.push(sample(
                "live_task",
                &model,
                false,
                None,
                json!({"reason": error.to_string()}),
            ));
            return;
        }
    };
    for kind in [
        LiveTaskKind::Move,
        LiveTaskKind::Refresh,
        LiveTaskKind::Scroll,
    ] {
        for repeat in 0..options.live_repeats {
            let outcome = run_task(&state, kind, repeat).await;
            let details = json!({
                "task": kind.name(),
                "repeat": repeat + 1,
                "action": outcome.action,
                "actions": outcome.actions,
                "action_model_rounds": outcome.action_model_rounds,
                "duplicate_action_count": outcome.duplicate_actions,
                "wrong_action_count": outcome.wrong_actions,
                "stale_action_count": 0,
                "final_seen": outcome.final_seen,
                "error": outcome.error,
                "verdict": if outcome.passed { "confirmed" } else { "contradicted" },
            });
            samples.push(sample(
                "live_task",
                &model,
                outcome.passed,
                outcome.completion_ms,
                details.clone(),
            ));
            samples.push(sample(
                "live_ttft",
                &model,
                outcome.passed,
                outcome.ttft_ms,
                details.clone(),
            ));
            samples.push(sample(
                "live_first_action",
                &model,
                outcome.passed,
                outcome.first_action_ms,
                details,
            ));
        }
    }
}

async fn run_task(state: &Arc<AppState>, kind: LiveTaskKind, repeat: usize) -> LiveOutcome {
    if matches!(kind, LiveTaskKind::Move) {
        let _ = dc::smooth_move(100, 100, 0).await;
    }
    let started = Instant::now();
    let request: WunderRequest = match serde_json::from_value(json!({
        "user_id": "dive-live-bench",
        "session_id": format!("dive-live-{}-{repeat}", kind.name()),
        "question": kind.prompt(),
        "stream": true,
        "tool_names": ["desktop_plan", "desktop_control"],
        "config_overrides": {"__dive_mode": true}
    })) {
        Ok(request) => request,
        Err(error) => {
            return LiveOutcome {
                error: Some(error.to_string()),
                ..Default::default()
            };
        }
    };
    let mut request = request;
    request.is_admin = true;
    let mut outcome = LiveOutcome::default();
    let run = async {
        let stream = state.kernel.orchestrator.stream(request).await?;
        tokio::pin!(stream);
        while let Some(event) = stream.next().await {
            let event = event?;
            match event.event.as_str() {
                "llm_output_delta" => {
                    if outcome.ttft_ms.is_none() {
                        outcome.ttft_ms = Some(started.elapsed().as_millis() as u64);
                    }
                }
                "tool_call" => {
                    if outcome.ttft_ms.is_none() {
                        outcome.ttft_ms = Some(started.elapsed().as_millis() as u64);
                    }
                    if outcome.first_action_ms.is_none() {
                        outcome.first_action_ms = Some(started.elapsed().as_millis() as u64);
                    }
                    outcome.duplicate_actions += 1;
                    outcome.action = summarize_action(&event.data["data"]["args"]);
                    outcome.actions.push(outcome.action.clone());
                    outcome
                        .action_model_rounds
                        .push(event.data["data"]["model_round"].as_i64().unwrap_or(0));
                }
                "progress" if event.data["data"]["stage"] == "dive_stream_action_completed" => {
                    outcome
                        .first_action_ms
                        .get_or_insert(started.elapsed().as_millis() as u64);
                }
                "final" => {
                    outcome.completion_ms = Some(started.elapsed().as_millis() as u64);
                    outcome.final_seen = true;
                }
                _ => {}
            }
        }
        Ok::<(), anyhow::Error>(())
    };
    match tokio::time::timeout(Duration::from_secs(90), run).await {
        Err(_) => outcome.error = Some("live task timed out".into()),
        Ok(Err(error)) => outcome.error = Some(error.to_string()),
        Ok(Ok(())) => {}
    }
    outcome.duplicate_actions = outcome.duplicate_actions.saturating_sub(1);
    let action_ok = action_matches(kind, &outcome.action);
    let state_ok = !matches!(kind, LiveTaskKind::Move) || dc::cursor_pos() == Some((400, 360));
    outcome.wrong_actions = usize::from(!action_ok || !state_ok);
    outcome.passed = outcome.final_seen
        && outcome.error.is_none()
        && outcome.duplicate_actions == 0
        && outcome.wrong_actions == 0;
    outcome
}

fn summarize_action(args: &Value) -> String {
    if let Some(steps) = args.get("steps").and_then(Value::as_array) {
        return steps
            .first()
            .map(|step| step.to_string())
            .unwrap_or_default();
    }
    args.to_string()
}

fn action_matches(kind: LiveTaskKind, action: &str) -> bool {
    let Ok(action) = serde_json::from_str::<Value>(action) else {
        return false;
    };
    let name = action["action"].as_str().unwrap_or_default();
    match kind {
        LiveTaskKind::Move => {
            name == "move_mouse"
                && action["bbox"][0].as_i64() == Some(400)
                && action["bbox"][1].as_i64() == Some(360)
        }
        LiveTaskKind::Refresh => {
            name == "press_key"
                && action["key"]
                    .as_str()
                    .unwrap_or_default()
                    .eq_ignore_ascii_case("f5")
        }
        LiveTaskKind::Scroll => name == "scroll_down" && action["scroll_steps"].as_i64() == Some(5),
    }
}
