use super::*;

#[test]
fn admin_sessions_filter_time_and_separate_waiting_from_active() {
    let temp = tempdir().expect("tempdir");
    let storage: Arc<dyn StorageBackend> = Arc::new(SqliteStorage::new(
        temp.path()
            .join("monitor-admin-filter.db")
            .to_string_lossy()
            .into(),
    ));
    storage.ensure_initialized().expect("initialize storage");
    let monitor = MonitorState::new(
        storage,
        ObservabilityConfig::default(),
        temp.path().to_string_lossy().to_string(),
    );
    {
        let mut sessions = monitor.sessions.lock();
        for (id, status, updated) in [
            ("sess-running", MonitorState::STATUS_RUNNING, 200.0),
            ("sess-waiting", MonitorState::STATUS_WAITING, 200.0),
            ("sess-queued", MonitorState::STATUS_QUEUED, 200.0),
            ("sess-old", MonitorState::STATUS_FINISHED, 50.0),
        ] {
            let mut record = SessionRecord::new(
                SessionRecordInit {
                    session_id: id.to_string(),
                    user_id: "user".to_string(),
                    agent_id: "agent".to_string(),
                    question: "question".to_string(),
                    is_admin: false,
                    trace_id: id.to_string(),
                },
                100.0,
            );
            record.status = status.to_string();
            record.updated_time = updated;
            sessions.insert(id.to_string(), record);
        }
    }
    let active = monitor.list_admin_sessions(true, None, None);
    let ids: Vec<&str> = active
        .iter()
        .filter_map(|item| item["session_id"].as_str())
        .collect();
    assert_eq!(ids, vec!["sess-running"]);
    let waiting = monitor.list_admin_sessions(false, Some(150.0), Some(250.0));
    let mut ids: Vec<&str> = waiting
        .iter()
        .filter_map(|item| item["session_id"].as_str())
        .collect();
    ids.sort_unstable();
    assert_eq!(ids, vec!["sess-queued", "sess-running", "sess-waiting"]);
    let metrics = monitor.get_service_metrics(Some(100.0), Some(250.0));
    assert_eq!(metrics["active_sessions"], json!(1));
    assert_eq!(metrics["waiting_sessions"], json!(1));
    assert_eq!(metrics["queued_sessions"], json!(1));
    assert_eq!(metrics["finished_sessions"], json!(0));
}

#[test]
fn admin_monitor_sessions_filter_window_and_keep_waiting_separate() {
    let temp = tempdir().expect("tempdir");
    let storage: Arc<dyn StorageBackend> = Arc::new(SqliteStorage::new(
        temp.path()
            .join("monitor-admin-window.db")
            .to_string_lossy()
            .into(),
    ));
    storage.ensure_initialized().expect("initialize storage");
    let monitor = MonitorState::new(
        storage,
        ObservabilityConfig::default(),
        temp.path().to_string_lossy().to_string(),
    );
    let mut rows = vec![
        ("sess-running", "running", 100.0, 100.0),
        ("sess-cancelling", "cancelling", 100.0, 110.0),
        ("sess-waiting", "waiting", 100.0, 120.0),
        ("sess-queued", "queued", 100.0, 130.0),
        ("sess-old", "finished", 10.0, 10.0),
        ("sess-future", "finished", 900.0, 900.0),
    ];
    {
        let mut sessions = monitor.sessions.lock();
        for (id, status, start, updated) in rows.drain(..) {
            let mut record = SessionRecord::new(
                SessionRecordInit {
                    session_id: id.to_string(),
                    user_id: "sample-owner".to_string(),
                    agent_id: "sample-agent".to_string(),
                    question: "sample".to_string(),
                    is_admin: false,
                    trace_id: format!("trace-{id}"),
                },
                start,
            );
            record.status = status.to_string();
            record.start_time = start;
            // updated_time=0 falls back to start_time for the window filter.
            record.updated_time = if id == "sess-waiting" { 0.0 } else { updated };
            sessions.insert(id.to_string(), record);
        }
    }

    let active_ids: Vec<String> = monitor
        .list_admin_sessions(true, None, None)
        .into_iter()
        .filter_map(|item| item["session_id"].as_str().map(str::to_string))
        .collect();
    assert_eq!(active_ids.len(), 2);
    assert!(active_ids.contains(&"sess-running".to_string()));
    assert!(active_ids.contains(&"sess-cancelling".to_string()));
    assert!(!active_ids.contains(&"sess-waiting".to_string()));

    let window_ids: Vec<String> = monitor
        .list_admin_sessions(false, Some(50.0), Some(200.0))
        .into_iter()
        .filter_map(|item| item["session_id"].as_str().map(str::to_string))
        .collect();
    assert_eq!(window_ids.len(), 4);
    assert!(window_ids.contains(&"sess-waiting".to_string()));
    assert!(!window_ids.contains(&"sess-old".to_string()));
    assert!(!window_ids.contains(&"sess-future".to_string()));

    let metrics = monitor.get_service_metrics(Some(450.0), Some(500.0));
    assert_eq!(metrics["active_sessions"], json!(2));
    assert_eq!(metrics["waiting_sessions"], json!(1));
    assert_eq!(metrics["queued_sessions"], json!(1));
    assert_eq!(metrics["history_sessions"], json!(0));
    assert_eq!(metrics["total_sessions"], json!(4));
}
