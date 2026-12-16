use super::*;

#[test]
fn thread_owner_follows_device_without_changing_the_local_editor() {
    let _ui = crate::test_support::lock();
    crate::register_bundled_font().unwrap();
    let app = MainWindow::new().unwrap();
    app.set_selected_agent_model("local-model".into());
    app.set_selected_model_key("local-pin".into());
    app.set_cloud_logged_in(true);
    app.set_cloud_chat_active(true);
    let agent = |id: &str, model: &str| NativeCloudAgent {
        id: id.into(),
        name: id.into(),
        description: "你好，有什么需要帮忙的？".into(),
        model_key: model.into(),
    };
    CATALOG.with(|c| {
        c.borrow_mut().0 = vec![agent("other", "extra"), agent("__default__", "standard")];
    });
    show_owner(&app, "", "");
    assert_eq!(app.get_cloud_model_key(), "standard");
    show_owner(&app, "other", "");
    assert_eq!(app.get_cloud_model_key(), "extra");
    show_owner(&app, "other", "chat");
    assert_eq!(app.get_cloud_model_key(), "chat");
    assert_eq!(app.get_cloud_current_agent(), "other");
    if let Some(dir) = std::env::var_os("WUNDER_AGENT_PREVIEW_DIR") {
        app.set_threads_ready(true);
        app.set_chat_loading(false);
        app.set_ws_file_offline(false);
        app.set_cloud_active_thread_id("thread".into());
        app.set_cloud_thread_models(ModelRc::new(VecModel::from(vec![ModelCard {
            key: "chat".into(),
            is_cloud: true,
            ..Default::default()
        }])));
        app.window().set_size(slint::PhysicalSize::new(1160, 720));
        crate::smoke::snapshot(&app, &std::path::PathBuf::from(dir).join("云端线程.png")).unwrap();
    }
    reset_account(&app);
    assert!(app.get_cloud_model_key().is_empty());
    assert!(app.get_cloud_current_agent().is_empty());
    assert_eq!(app.get_selected_agent_model(), "local-model");
    assert_eq!(app.get_selected_model_key(), "local-pin");
}
