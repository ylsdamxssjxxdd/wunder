use super::*;

async fn run_cron_action_for_test(
    runtime: &super::super::CronRuntime,
    user_id: &str,
    session_id: Option<&str>,
    agent_id: Option<&str>,
    action: &str,
    job: serde_json::Value,
) -> anyhow::Result<serde_json::Value> {
    super::super::handle_cron_action(
        runtime.config.clone(),
        runtime.storage.clone(),
        Some(runtime.orchestrator.clone()),
        Some(runtime.wake_signal.clone()),
        runtime.user_store.clone(),
        runtime.user_tool_manager.clone(),
        runtime.skills.clone(),
        user_id,
        session_id,
        agent_id,
        super::super::CronActionRequest {
            action: action.to_string(),
            job: Some(serde_json::from_value(job).unwrap()),
        },
    )
    .await
}

#[tokio::test]
async fn cron_preset_template_add_binds_dedicated_real_thread() {
    let (runtime, state, _dir) = runtime_fixture().await;
    let input = json!({
        "name": "preset schedule",
        "schedule": {"kind": "every", "every_ms": 60000},
        "payload": {"message": "fixture preset task"},
        "agent_id": "__default__",
        "session": "main",
    });
    let added = run_cron_action_for_test(
        &runtime,
        "preset_template",
        None,
        Some("__default__"),
        "add",
        input,
    )
    .await
    .unwrap();
    let job_id = added["job"]["job_id"].as_str().unwrap().to_string();
    let job = state
        .storage
        .get_cron_job("preset_template", &job_id)
        .unwrap()
        .unwrap();
    assert!(job.session_id.starts_with("cron_"));
    let session = state
        .storage
        .get_chat_session("preset_template", &job.session_id)
        .unwrap()
        .expect("dedicated task thread must exist");
    assert_eq!(session.status, "active");
    assert_eq!(session.user_id, "preset_template");
    assert!(super::super::normalize_agent_id(session.agent_id.as_deref()).is_none());
    let routing = super::super::resolve_cron_session_routing(state.storage.as_ref(), &job).unwrap();
    assert_eq!(routing.deliver_session_id, job.session_id);
    assert_eq!(routing.run_session_id, job.session_id);
    runtime
        .build_request(
            "preset_template",
            &job.session_id,
            job.agent_id.as_deref(),
            "fixture",
            None,
        )
        .await
        .expect("bound task thread must build an executable request");
    let second = run_cron_action_for_test(
        &runtime,
        "preset_template",
        None,
        Some("__default__"),
        "add",
        json!({
            "name": "second preset schedule",
            "schedule": {"kind": "every", "every_ms": 60000},
            "payload": {"message": "fixture second"},
            "agent_id": "__default__",
            "session": "main",
        }),
    )
    .await
    .unwrap();
    let second_job = state
        .storage
        .get_cron_job("preset_template", second["job"]["job_id"].as_str().unwrap())
        .unwrap()
        .unwrap();
    assert_ne!(second_job.session_id, job.session_id);
    assert_eq!(
        state
            .storage
            .get_chat_session("preset_template", &second_job.session_id)
            .unwrap()
            .unwrap()
            .status,
        "active"
    );
}

#[tokio::test]
async fn cron_edit_rebinds_legacy_fake_thread_and_preserves_explicit_id() {
    let (runtime, state, _dir) = runtime_fixture().await;
    let now = now_ts_test();
    let mut legacy = build_job("cron_legacy_fake", "main", now);
    legacy.job_id = "legacy_job".into();
    state.storage.upsert_cron_job(&legacy).unwrap();
    let updated = run_cron_action_for_test(
        &runtime,
        "cron_user",
        None,
        Some("agent_a"),
        "update",
        json!({"job_id": "legacy_job", "name": "edited"}),
    )
    .await
    .unwrap();
    let stored = state
        .storage
        .get_cron_job("cron_user", "legacy_job")
        .unwrap()
        .unwrap();
    assert_ne!(stored.session_id, "cron_legacy_fake");
    assert_eq!(updated["job"]["session_id"], stored.session_id);
    let bound = state
        .storage
        .get_chat_session("cron_user", &stored.session_id)
        .unwrap()
        .expect("edited job must bind a real thread");
    assert_eq!(bound.status, "active");
    assert_eq!(bound.agent_id.as_deref(), Some("agent_a"));
    let edited_again = run_cron_action_for_test(
        &runtime,
        "cron_user",
        None,
        Some("agent_a"),
        "update",
        json!({"job_id": "legacy_job", "name": "edited twice"}),
    )
    .await
    .unwrap();
    assert_eq!(edited_again["job"]["session_id"], stored.session_id);
    let explicit = run_cron_action_for_test(
        &runtime,
        "cron_user",
        None,
        Some("agent_a"),
        "update",
        json!({"job_id": "legacy_job", "session_id": "explicit_thread"}),
    )
    .await
    .unwrap();
    assert_eq!(explicit["job"]["session_id"], "explicit_thread");
    let explicit_add = run_cron_action_for_test(
        &runtime,
        "cron_user",
        None,
        Some("agent_a"),
        "add",
        json!({
            "name": "explicit add",
            "schedule": {"kind": "every", "every_ms": 60000},
            "payload": {"message": "fixture explicit"},
            "agent_id": "agent_a",
            "session_id": "explicit_add_thread",
        }),
    )
    .await
    .unwrap();
    assert_eq!(explicit_add["job"]["session_id"], "explicit_add_thread");
}
