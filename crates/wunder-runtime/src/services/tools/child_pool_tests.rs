use super::*;
use crate::config::Config;
use crate::config::LlmModelConfig;
use crate::config_store::ConfigStore;
use crate::skills::SkillRegistry;
use crate::state::{AppState, AppStateInitOptions};
use crate::storage::{ChatSessionRecord, SessionRunRecord};
use axum::{routing::post, Json, Router};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use std::time::Duration;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn child_pool_parent_stop_then_resume_and_reassign_same_session() {
    run_child_pool_scenario(Scenario::Interrupt, None).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn subagent_control_interrupt_stops_running_child() {
    run_child_pool_scenario(Scenario::ControlInterrupt, None).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn child_pool_running_messages_reports_and_frozen_prompt() {
    run_child_pool_scenario(Scenario::Messaging, None).await;
}

#[cfg(feature = "postgres-storage")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires isolated PostgreSQL via WUNDER_SUBAGENT_TEST_DSN"]
async fn child_pool_postgres_messages() {
    run_child_pool_scenario(
        Scenario::Messaging,
        Some(std::env::var("WUNDER_SUBAGENT_TEST_DSN").unwrap()),
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "release integration pressure experiment"]
async fn child_pool_pressure() {
    for concurrency in [1, 2, 4, 8] {
        let started = std::time::Instant::now();
        let mut workers = tokio::task::JoinSet::new();
        for _ in 0..concurrency {
            workers.spawn(run_child_pool_scenario(Scenario::Messaging, None));
        }
        while let Some(result) = workers.join_next().await {
            result.unwrap();
        }
        println!(
            "CHILD_POOL_PRESSURE concurrency={concurrency} elapsed_ms={:.1}",
            started.elapsed().as_secs_f64() * 1000.
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn subagent_same_round_completions_reach_parent_independently() {
    run_child_pool_scenario(Scenario::Siblings, None).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn subagent_invalid_tool_call_exhaustion_reports_failure_to_parent() {
    run_child_pool_scenario(Scenario::InvalidToolCalls, None).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn subagent_deadline_notifies_active_parent_once_without_wait() {
    run_child_pool_scenario(Scenario::DeadlineInbox, None).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn subagent_deadline_wakes_idle_parent_once_without_wait() {
    run_child_pool_scenario(Scenario::DeadlineIdle, None).await;
}

#[derive(Clone, Copy, PartialEq)]
enum Scenario {
    Messaging,
    Interrupt,
    ControlInterrupt,
    Siblings,
    InvalidToolCalls,
    DeadlineInbox,
    DeadlineIdle,
}

async fn run_child_pool_scenario(scenario: Scenario, postgres: Option<String>) {
    let messaging = scenario == Scenario::Messaging;
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
    let counter = calls.clone();
    let capture = observed.clone();
    let release = Arc::new(tokio::sync::Notify::new());
    let gate = release.clone();
    let app = Router::new().route("/v1/chat/completions", post(move |Json(body): Json<Value>| {
        let index = counter.fetch_add(1, Ordering::SeqCst);
        capture.lock().unwrap().push(body);
        let gate = gate.clone();
        async move {
            if index == 0 { gate.notified().await; }
            if scenario == Scenario::InvalidToolCalls {
                return Json(json!({"choices":[{"message":{
                    "role":"assistant","content":"Sample invalid call",
                    "tool_calls":[{"id":format!("call_{index}"),"type":"function","function":{
                        "name":"fixture_unavailable_tool","arguments":"{}"
                    }}]
                },"finish_reason":"tool_calls"}]}));
            }
            Json(json!({"choices":[{"message":{"role":"assistant","content":"done"},"finish_reason":"stop"}],
                "usage":{"prompt_tokens":10,"completion_tokens":1,"total_tokens":11}}))
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let dir = tempfile::tempdir().unwrap();
    let mut config = Config::default();
    config.storage.backend = "sqlite".into();
    if let Some(dsn) = postgres {
        config.storage.backend = "postgres".into();
        config.storage.postgres.dsn = dsn;
    }
    config.storage.data_root = dir.path().join("data").to_string_lossy().into();
    config.workspace.root = dir.path().join("workspace").to_string_lossy().into();
    config.llm.default = "test".into();
    config.llm.models.clear();
    config.llm.models.insert(
        "test".into(),
        LlmModelConfig {
            provider: Some("openai".into()),
            model: Some("test".into()),
            base_url: Some(format!("http://{address}/v1")),
            stream: Some(false),
            timeout_s: Some(60),
            max_rounds: Some(if scenario == Scenario::InvalidToolCalls {
                6
            } else {
                2
            }),
            ..Default::default()
        },
    );
    std::fs::write(
        dir.path().join("config.yaml"),
        serde_yaml::to_string(&config).unwrap(),
    )
    .unwrap();
    let store = ConfigStore::new(dir.path().join("config.yaml"));
    store
        .update(|current| *current = config.clone())
        .await
        .unwrap();
    let state =
        AppState::new_with_options(store, config.clone(), AppStateInitOptions::cli_default())
            .unwrap();
    let user = state
        .user_store
        .create_user(
            &format!("user_{}", uuid::Uuid::new_v4().simple()),
            None,
            "test-password",
            None,
            None,
            vec!["user".into()],
            "active",
            false,
        )
        .unwrap();
    let parent_id = format!("parent_{}", uuid::Uuid::new_v4().simple());
    let child_id = format!("child_{}", uuid::Uuid::new_v4().simple());
    let skills = SkillRegistry::default();
    let http = reqwest::Client::new();
    let mut context = ToolContext {
        user_id: &user.user_id,
        session_id: &parent_id,
        workspace_id: &user.user_id,
        agent_id: None,
        model_name: None,
        user_round: Some(1),
        model_round: Some(1),
        is_admin: true,
        storage: state.storage.clone(),
        orchestrator: Some(state.kernel.orchestrator.clone()),
        monitor: Some(state.monitor.clone()),
        workspace: state.workspace.clone(),
        lsp_manager: state.lsp_manager.clone(),
        config: &config,
        skills: &skills,
        gateway: None,
        user_world: None,
        cron_wake_signal: None,
        user_tool_manager: None,
        user_tool_bindings: None,
        user_tool_store: None,
        request_config_overrides: None,
        allow_roots: None,
        read_roots: None,
        command_sessions: None,
        event_emitter: None,
        http: &http,
    };
    for (id, parent) in [
        (parent_id.as_str(), None),
        (child_id.as_str(), Some(parent_id.as_str())),
    ] {
        state
            .storage
            .upsert_chat_session(&ChatSessionRecord {
                session_id: id.into(),
                user_id: user.user_id.clone(),
                title: "thread".into(),
                status: "active".into(),
                created_at: 1.0,
                updated_at: 1.0,
                last_message_at: 1.0,
                agent_id: None,
                workspace_id: None,
                tool_overrides: vec![],
                parent_session_id: parent.map(str::to_string),
                parent_message_id: None,
                spawn_label: None,
                spawned_by: parent.map(|_| "model".into()),
            })
            .unwrap();
    }
    state
        .monitor
        .register(&parent_id, &user.user_id, "", "task", true);
    if matches!(scenario, Scenario::DeadlineInbox | Scenario::DeadlineIdle) {
        let inbox = (scenario == Scenario::DeadlineInbox).then(|| {
            state
                .monitor
                .mailboxes
                .open(&user.user_id, &parent_id)
                .unwrap()
        });
        if inbox.is_none() {
            state.monitor.mark_finished(&parent_id);
        }
        // The first HTTP request is held until cancellation. Do not query
        // wait/status: either would consume the completion we want to observe.
        let accepted = subagent_control::execute(
            &context,
            &json!({"action":"spawn","task":"fixture","session_name":"deadline",
                "run_in_background":true,"run_timeout_seconds":1}),
        )
        .await
        .unwrap();
        let run = accepted["data"]["run_id"].as_str().unwrap();
        let child = accepted["data"]["session_id"].as_str().unwrap();
        tokio::time::timeout(Duration::from_secs(15), async {
            while state.monitor.child_run_token(child).is_some() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            state.storage.get_session_run(run).unwrap().unwrap().status,
            "timeout"
        );
        if let Some(inbox) = inbox {
            let messages = inbox.take(false);
            assert_eq!(messages.len(), 1, "deadline receipt missing or duplicated");
            let message = &messages[0];
            assert_eq!(message.source, child);
            assert!(!message.cancelled());
            let notice: Value = serde_json::from_str(&message.text).unwrap();
            assert_eq!(notice["dispatch"]["run_id"], run);
            assert_eq!(notice["dispatch"]["status"], "timeout");
        } else {
            tokio::time::timeout(Duration::from_secs(10), async {
                while calls.load(Ordering::SeqCst) < 2 {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .expect("idle parent never received deadline");
            let requests = observed.lock().unwrap();
            assert_eq!(requests.len(), 2);
            let input = requests[1]["messages"].to_string();
            assert!(input.contains(run) && input.contains("timeout"));
        }
        server.abort();
        return;
    }
    if scenario == Scenario::InvalidToolCalls {
        let inbox = state
            .monitor
            .mailboxes
            .open(&user.user_id, &parent_id)
            .unwrap();
        let accepted = subagent_control::execute(
            &context,
            &json!({"action":"send", "session_id":child_id,"message":"task"}),
        )
        .await
        .unwrap();
        let run_id = accepted["data"]["run_id"].as_str().unwrap();
        release.notify_one();
        let notice = tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                if let Some(message) = inbox.take(false).into_iter().next() {
                    break serde_json::from_str::<Value>(&message.text).unwrap();
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(notice["dispatch"]["run_id"], run_id);
        assert_eq!(notice["dispatch"]["status"], "error");
        assert!(notice["dispatch"]["error"]
            .as_str()
            .unwrap()
            .contains("LLM_OUTPUT_LOOP"));
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        server.abort();
        return;
    }
    if scenario == Scenario::Siblings {
        let inbox = state
            .monitor
            .mailboxes
            .open(&user.user_id, &parent_id)
            .unwrap();
        let mut sibling = state
            .storage
            .get_chat_session(&user.user_id, &child_id)
            .unwrap()
            .unwrap();
        sibling.session_id = format!("sibling_{}", uuid::Uuid::new_v4().simple());
        state.storage.upsert_chat_session(&sibling).unwrap();
        let mut expected = Vec::new();
        for session in [&child_id, &sibling.session_id] {
            let accepted = subagent_control::execute(
                &context,
                &json!({"action":"send", "session_id":session,"message":"task"}),
            )
            .await
            .unwrap();
            expected.push(accepted["data"]["run_id"].as_str().unwrap().to_owned());
        }
        release.notify_one();
        tokio::time::timeout(Duration::from_secs(15), async {
            while expected.iter().any(|run| {
                state
                    .storage
                    .get_session_run(run)
                    .unwrap()
                    .unwrap()
                    .finished_time
                    == 0.0
            }) || state.monitor.child_run_token(&child_id).is_some()
                || state.monitor.child_run_token(&sibling.session_id).is_some()
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        let mut received = inbox
            .take(false)
            .into_iter()
            .map(|message| {
                let notice: Value = serde_json::from_str(&message.text).unwrap();
                assert_eq!(notice["dispatch"]["answer"], "done");
                notice["dispatch"]["run_id"].as_str().unwrap().to_owned()
            })
            .collect::<Vec<_>>();
        expected.sort();
        received.sort();
        assert_eq!(received, expected);
        server.abort();
        return;
    }
    let accepted = subagent_control::execute(
        &context,
        &json!({"action":"send","session_id":child_id,"message":"first"}),
    )
    .await
    .unwrap();
    let run_id = accepted["data"]["run_id"].as_str().unwrap();
    tokio::time::timeout(Duration::from_secs(15), async {
        while calls.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    if scenario == Scenario::ControlInterrupt {
        let result = crate::services::subagents::control_parent_subagents(
            state.storage.as_ref(),
            Some(state.monitor.as_ref()),
            &user.user_id,
            &parent_id,
            "interrupt",
            &[child_id.clone()],
            None,
        )
        .unwrap();
        assert_eq!(result["updated_total"], 1, "{result}");
        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                let run = state.storage.get_session_run(run_id).unwrap().unwrap();
                if run.status == "cancelled" {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        // A durable running record whose worker disappeared (no live child-run
        // token) must still settle when the user clicks interrupt.
        let orphan_child = format!("orphan_{}", uuid::Uuid::new_v4().simple());
        let mut orphan_session = state
            .storage
            .get_chat_session(&user.user_id, &child_id)
            .unwrap()
            .unwrap();
        orphan_session.session_id = orphan_child.clone();
        state.storage.upsert_chat_session(&orphan_session).unwrap();
        let now = chrono::Utc::now().timestamp_millis() as f64 / 1000.0;
        state
            .storage
            .upsert_session_run(&SessionRunRecord {
                run_id: "run_orphan_fixture".into(),
                session_id: orphan_child.clone(),
                parent_session_id: Some(parent_id.clone()),
                user_id: user.user_id.clone(),
                dispatch_id: None,
                run_kind: Some("subagent".into()),
                requested_by: Some("subagent_control".into()),
                agent_id: None,
                model_name: None,
                status: "running".into(),
                queued_time: now,
                started_time: now,
                finished_time: 0.0,
                elapsed_s: 0.0,
                result: None,
                error: None,
                updated_time: now,
                metadata: None,
            })
            .unwrap();
        let orphan_result = crate::services::subagents::control_parent_subagents(
            state.storage.as_ref(),
            Some(state.monitor.as_ref()),
            &user.user_id,
            &parent_id,
            "interrupt",
            &[orphan_child],
            None,
        )
        .unwrap();
        assert_eq!(orphan_result["updated_total"], 1, "{orphan_result}");
        assert_eq!(orphan_result["items"][0]["status"], "cancelled");
        assert_eq!(
            state
                .storage
                .get_session_run("run_orphan_fixture")
                .unwrap()
                .unwrap()
                .status,
            "cancelled"
        );
        server.abort();
        return;
    }
    if messaging {
        let guide = json!({"action":"send","session_id":child_id,"message":"guidance","message_id":"guide_1"});
        for _ in 0..2 {
            let receipt = subagent_control::execute(&context, &guide).await.unwrap();
            assert_eq!(receipt["data"]["delivery"], "queued_current_turn");
        }
        let parent_inbox = state
            .monitor
            .mailboxes
            .open(&user.user_id, &parent_id)
            .unwrap();
        context.session_id = &child_id;
        let receipt = subagent_control::execute(
            &context,
            &json!({"action":"report","message":"partial","message_id":"report_1"}),
        )
        .await
        .unwrap();
        assert_eq!(receipt["data"]["delivery"], "queued_current_turn");
        context.session_id = &parent_id;
        let interrupted_wait = subagent_control::execute(
            &context,
            &json!({"action":"wait","run_id":run_id,"wait_seconds":10}),
        )
        .await
        .unwrap();
        assert_eq!(
            interrupted_wait["data"]["completed_reason"],
            "message_received"
        );
        assert_eq!(interrupted_wait["data"]["all_finished"], false);
        assert_eq!(
            parent_inbox
                .take(false)
                .iter()
                .map(|m| m.text.as_str())
                .collect::<Vec<_>>(),
            vec!["partial"]
        );
        drop(parent_inbox);
        context.session_id = &parent_id;
        assert!(subagent_control::execute(
            &context,
            &json!({"action":"report","message":"invalid"})
        )
        .await
        .is_err());
        release.notify_one();
        let result = subagent_control::execute(
            &context,
            &json!({"action":"wait","run_id":run_id,"wait_seconds":45,"poll_interval_seconds":5}),
        )
        .await
        .unwrap();
        assert_eq!(result["state"], "completed");
        assert!(result["data"]["elapsed_s"].as_f64().unwrap_or(45.) < 45.);

        let frozen_prompt = state
            .thread_store
            .session_meta(&wunder_core::thread_store::ThreadId::new(child_id.clone()).unwrap())
            .await
            .unwrap()
            .initial_system_prompt;
        {
            let captured = observed.lock().unwrap();
            assert_eq!(captured.len(), 2);
            assert_eq!(
                captured[1]["messages"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|m| m["content"].as_str().is_some_and(|s| s.contains("guide_1")))
                    .count(),
                1
            );
            let systems: Vec<_> = captured
                .iter()
                .map(|body| {
                    body["messages"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|m| m["role"] == "system")
                        .unwrap()
                })
                .collect();
            assert_eq!(systems[0], systems[1]);
            assert_eq!(systems[0]["content"], json!(frozen_prompt));
        }
        // Mailbox observations are model ResponseItems; transcript history
        // contains their completed activity item rather than a second copy of
        // the hidden model input.
        let model_context = state
            .storage
            .load_thread_execution_context(&user.user_id, &child_id, "", 500)
            .unwrap();
        assert_eq!(
            model_context
                .iter()
                .filter(|m| m["content"].as_str().is_some_and(|s| s.contains("guide_1")))
                .count(),
            1
        );
        let changes = state
            .storage
            .list_thread_changes_by_session(&child_id, 0, 100)
            .unwrap();
        let delivered: Vec<_> = changes
            .iter()
            .filter(|change| {
                change["change_type"] == "item_upsert"
                    && change["payload"]["kind"] == "subagent_message"
                    && change["payload"]["payload"]["message_id"] == "guide_1"
            })
            .collect();
        assert_eq!(delivered.len(), 1);
        assert_eq!(delivered[0]["payload"]["payload"]["message"], "guidance");
        // Hold the parent busy while duplicate durable reports are admitted.
        // A delayed completion already consumed by wait must not cancel its parent.
        let stale_request = crate::services::subagents::build_parent_auto_wake_request(
            state.storage.as_ref(),
            &user.user_id,
            &parent_id,
            None,
            json!({"dispatch":{"run_id":run_id}}),
        )
        .unwrap();
        let stale_message = crate::services::runtime::thread::mailbox::AgentMessage {
            id: "stale_completion".into(),
            source: child_id.clone(),
            kind: "completion".into(),
            text: stale_request.question.clone(),
            cancellation: None,
        };
        let stale_id = state
            .kernel
            .thread_runtime
            .submit_agent_message(stale_request, &stale_message)
            .await
            .unwrap();
        context.session_id = &child_id;
        let report = json!({"action":"report","message":"next input","message_id":"report_2"});
        let queued = subagent_control::execute(&context, &report).await.unwrap();
        let duplicate = subagent_control::execute(&context, &report).await.unwrap();
        assert_eq!(queued["data"], duplicate["data"]);
        let queue_id = queued["data"]["queue_id"].as_str().unwrap();
        assert_eq!(
            state
                .storage
                .get_agent_task(queue_id)
                .unwrap()
                .unwrap()
                .status,
            "pending"
        );
        state.monitor.mark_finished(&parent_id);
        state.kernel.thread_runtime.wake().await;
        // PostgreSQL admission and checkpoint contention can exceed the normal
        // local smoke window; this is a correctness test, not a latency gate.
        tokio::time::timeout(Duration::from_secs(60), async {
            loop {
                let task = state.storage.get_agent_task(queue_id).unwrap().unwrap();
                if task.status == "success"
                    && state
                        .storage
                        .get_agent_task(&stale_id)
                        .unwrap()
                        .unwrap()
                        .status
                        == "cancelled"
                {
                    break;
                }
                assert!(
                    !matches!(task.status.as_str(), "failed" | "cancelled" | "dead"),
                    "{task:?}"
                );
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            state
                .storage
                .get_agent_task(&stale_id)
                .unwrap()
                .unwrap()
                .status,
            "cancelled"
        );
        assert!(!state.monitor.is_cancelled(&parent_id));
        let duplicate = subagent_control::execute(&context, &report).await.unwrap();
        assert_eq!(queued["data"], duplicate["data"]);
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        state
            .monitor
            .register(&parent_id, &user.user_id, "", "held", true);
        let cancelled = subagent_control::execute(
            &context,
            &json!({"action":"report","message":"pending","message_id":"report_cancel"}),
        )
        .await
        .unwrap();
        let cancelled_id = cancelled["data"]["queue_id"].as_str().unwrap();
        state
            .kernel
            .thread_runtime
            .cancel_session_activity(&user.user_id, &parent_id, "test")
            .await
            .unwrap();
        assert_eq!(
            state
                .storage
                .get_agent_task(cancelled_id)
                .unwrap()
                .unwrap()
                .status,
            "cancelled"
        );
        assert!(
            subagent_control::execute(&context, &json!({"action":"report","message":"late"}))
                .await
                .is_err()
        );
        server.abort();
        return;
    }
    state
        .kernel
        .thread_runtime
        .cancel_session_activity(&user.user_id, &parent_id, "test")
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let run = state.storage.get_session_run(run_id).unwrap().unwrap();
            if run.status == "cancelled" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        state
            .storage
            .get_chat_session(&user.user_id, &child_id)
            .unwrap()
            .unwrap()
            .status,
        "active"
    );
    let pool = subagent_control::execute(&context, &json!({"action":"list"}))
        .await
        .unwrap();
    assert_eq!(pool["data"]["items"][0]["status"], "cancelled");

    state
        .monitor
        .register(&parent_id, &user.user_id, "", "next", true);
    context.user_round = Some(2);
    let sibling_id = format!("sibling_{}", uuid::Uuid::new_v4().simple());
    let mut sibling = state
        .storage
        .get_chat_session(&user.user_id, &child_id)
        .unwrap()
        .unwrap();
    sibling.session_id = sibling_id.clone();
    state.storage.upsert_chat_session(&sibling).unwrap();
    for (action, message) in [("resume", "second"), ("send", "third")] {
        if message == "third" {
            context.session_id = &sibling_id;
            state
                .monitor
                .register(&sibling_id, &user.user_id, "", "Fixture follow-up", true);
        }
        let result = subagent_control::execute(
            &context,
            &json!({"action":action,"session_id":child_id,"message":message,"timeout_seconds":15}),
        )
        .await
        .unwrap();
        assert_eq!(
            (
                result["state"].as_str(),
                result["data"]["session_id"].as_str()
            ),
            (Some("completed"), Some(child_id.as_str()))
        );
        let run = state
            .storage
            .get_session_run(result["data"]["run_id"].as_str().unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(run.metadata.unwrap()["parent_user_round"], 2);
        assert_eq!(
            state
                .storage
                .get_chat_session(&user.user_id, &child_id)
                .unwrap()
                .unwrap()
                .parent_session_id
                .as_deref(),
            Some(parent_id.as_str())
        );
    }
    let captured = observed.lock().unwrap();
    assert_eq!(captured.len(), 3);
    let systems = captured
        .iter()
        .map(|body| {
            body["messages"]
                .as_array()
                .unwrap()
                .iter()
                .find(|message| message["role"] == "system")
                .unwrap()
                .clone()
        })
        .collect::<Vec<_>>();
    assert_eq!(systems, vec![systems[0].clone(); 3]);
    assert!(captured[2]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|message| message["content"] == "second"));
    server.abort();
}
