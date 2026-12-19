use super::*;

// Runtime startup projects process-wide state; keep this fixture
// serialized and isolated under its own WUNDER_HOME.
pub(super) fn with_test_desktop(test: impl FnOnce(Arc<NativeDesktop>, &std::path::Path)) {
    static FIXTURE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = FIXTURE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let root = std::env::temp_dir().join(format!(
        "wunder-android-workspace-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let config = root.join("runtime/config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("wunder.yaml"), "{}\n").unwrap();
    let settings = serde_json::json!({
        "workspace_root": "", "desktop_token": "", "updated_at": 0,
        "lan_mesh": {"enabled": false},
        "llm": {"default": "test-model", "models": {
            "test-model": {"provider": "openai", "model": "test-model", "model_type": "llm",
                           "base_url": "http://127.0.0.1:9/v1", "timeout_s": 5,
                           "support_vision": false}}}
    });
    std::fs::write(
        config.join("desktop.settings.json"),
        serde_json::to_vec(&settings).unwrap(),
    )
    .unwrap();
    std::env::set_var("WUNDER_HOME", root.join("runtime"));
    let mut args = wunder_desktop::args::DesktopArgs::native_defaults();
    args.temp_root = Some(root.join("runtime").canonicalize().unwrap());
    args.workspace = Some(root.join("workspace"));
    let desktop = Arc::new(NativeDesktop::start_with_args(args).expect("isolated runtime"));
    test(desktop, &root);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn an_unchanged_catalogue_still_restores_an_unpinned_thread_model() {
    with_test_desktop(|desktop, _| {
        let shared = Arc::new(Mutex::new(Shared::default()));
        refresh_sessions(&desktop, &shared, None);
        let expected = shared.lock().unwrap().model_key.clone();
        assert!(!expected.is_empty());
        {
            let mut state = shared.lock().unwrap();
            state.model_key.clear();
            state.model_name.clear();
            state.model_pinned = false;
        }
        refresh_sessions(&desktop, &shared, None);
        let state = shared.lock().unwrap();
        assert_eq!(state.model_key, expected);
        assert_eq!(state.model_name, expected);
    });
}

#[test]
fn batch_archive_moves_the_active_thread_to_a_remaining_session() {
    with_test_desktop(|desktop, _| {
        let first = desktop.create_session(None).unwrap().id;
        let second = desktop.create_session(None).unwrap().id;
        let third = desktop.create_session(None).unwrap().id;
        let shared = Arc::new(Mutex::new(Shared::default()));
        let generation = Arc::new(AtomicU64::new(0));
        let mut watch = None;
        select_session(&desktop, &shared, &first, &generation, &mut watch).unwrap();
        archive_local_sessions(
            &desktop,
            &shared,
            vec![first.clone(), second.clone()],
            &generation,
            &mut watch,
        );
        let state = shared.lock().unwrap();
        assert_eq!(state.session_id, third);
        assert!(state.selected_sessions.is_empty());
        assert!(!state.sessions.iter().any(|row| row.id == first || row.id == second));
        assert!(state.archived_sessions.iter().any(|row| row.id == first));
        assert!(state.archived_sessions.iter().any(|row| row.id == second));
        drop(state);
        if let Some(watch) = watch {
            watch.cancel();
        }
    });
}

#[test]
fn running_thread_reopens_while_its_execution_lock_is_live() {
    with_test_desktop(|desktop, _| {
        let session = desktop.create_session(None).unwrap().id;
        let other = desktop.create_session(None).unwrap().id;
        let shared = Arc::new(Mutex::new(Shared::default()));
        let generation = Arc::new(AtomicU64::new(0));
        let mut watch = None;
        let storage = &desktop.state().storage;
        let user = desktop.user_id();
        storage
            .accept_thread_turn(user, &session, &serde_json::json!({"content":"sample"}))
            .unwrap();
        desktop.open_session(&session).unwrap();
        storage
            .try_acquire_session_lock(&session, user, "agent", 120.0, 8)
            .unwrap();
        // Reach the post-suspension state deterministically: the execution is
        // still protected, but there is no usable open lease.
        desktop.close_session(&session).unwrap();
        assert!(desktop
            .open_session(&session)
            .unwrap_err()
            .to_string()
            .contains("THREAD_IN_USE"));
        select_session(&desktop, &shared, &other, &generation, &mut watch).unwrap();
        select_session(&desktop, &shared, &session, &generation, &mut watch).unwrap();
        {
            let state = shared.lock().unwrap();
            assert_eq!(state.session_id, session);
            assert!(state
                .durable_turns
                .iter()
                .any(|turn| turn.user.text == "sample"));
        }
        assert!(storage
            .get_thread_open_lease(&session, user)
            .unwrap()
            .is_none());
        let input = NativeChatInput {
            session_id: session.clone(),
            content: "new message".into(),
            client_message_id: None,
            reasoning_effort: None,
            dive: false,
            inquiry_turn_id: None,
            attachments: Vec::new(),
        };
        assert!(desktop
            .send_chat(input)
            .err()
            .unwrap()
            .to_string()
            .contains("THREAD_IN_USE"));
        let current = watch.as_ref().unwrap().clone();
        select_session(&desktop, &shared, &session, &generation, &mut watch).unwrap();
        assert!(!current.is_cancelled());
        assert!(select_session(&desktop, &shared, "missing", &generation, &mut watch).is_err());
        assert!(!current.is_cancelled());
        assert_eq!(shared.lock().unwrap().session_id, session);
        // Browsing the trajectory of another leased thread must leave the
        // writer's fencing token in place.
        desktop.open_session(&other).unwrap();
        let owner = storage
            .get_thread_open_lease(&other, user)
            .unwrap()
            .unwrap();
        load_trajectory(&desktop, &shared, &other, "history");
        assert!(shared.lock().unwrap().trajectory_error.is_empty());
        let after = storage
            .get_thread_open_lease(&other, user)
            .unwrap()
            .unwrap();
        assert_eq!(after.fencing_token, owner.fencing_token);
        assert_eq!(after.owner_instance_id, owner.owner_instance_id);
        current.cancel();
        storage.force_release_session_lock(&session).unwrap();
        desktop.open_session(&session).unwrap();
    });
}
