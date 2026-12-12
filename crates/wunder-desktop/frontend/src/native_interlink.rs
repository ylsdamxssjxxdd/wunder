//! Interlink (§I9) shell bindings: a low-frequency poll reads the tunnel state and drains
//! the approval queue in-process. The 设备互通 settings page is gone, so the
//! cloud-workspace browsing that used to ride the same façade now lives only in
//! the working-directory panel (`crate::workspace_files`).
use crate::{InterlinkApproval, MainWindow};
use slint::ComponentHandle;
use std::{cell::RefCell, sync::Arc};
use wunder_desktop::NativeDesktop;

thread_local! {
    /// One standing poll; started by [install] and kept alive for the whole
    /// session. The two façade reads per tick are in-process map lookups, so
    /// the idle cost is negligible.
    static POLL_TIMER: RefCell<slint::Timer> = RefCell::new(slint::Timer::default());
}

/// One poll tick: push status, then open the next approval if the card is
/// free. Runs on the UI thread; both façade calls are synchronous in-process.
fn poll(app: &MainWindow, api: &Arc<NativeDesktop>) {
    // Cloud workspace access depends on outbound login, independently of
    // whether the user enabled the inbound device tunnel.
    crate::workspace_files::tunnel_tick(
        app,
        api,
        app.get_cloud_logged_in() && !app.get_cloud_expired(),
    );
    if !app.get_cloud_inbound_enabled() || app.get_cloud_expired() {
        app.set_interlink_approval_open(false);
        return;
    }
    let pending = api.interlink_pending_approvals();
    if let Some(next) = pending.first() {
        if app.get_interlink_approval_open()
            && app.get_interlink_approval().approval_id == next.approval_id.as_str()
        {
            return;
        }
        let zh = app.get_ui_zh();
        app.set_interlink_approval(InterlinkApproval {
            approval_id: next.approval_id.clone().into(),
            command_id: next.command_id.clone().into(),
            kind: next.action_label(zh).into(),
            level: next.level.clone().into(),
            risk: next.risk.clone().into(),
            from_node: next.from_node.clone().into(),
            prompt: next.description(zh).into(),
        });
        app.set_interlink_approval_open(true);
    } else if app.get_interlink_approval_open() {
        app.set_interlink_approval_open(false);
    }
}

fn schedule_poll(app: &MainWindow, api: Arc<NativeDesktop>) {
    let interval = if app.get_cloud_inbound_enabled() && !app.get_cloud_expired() {
        std::time::Duration::from_millis(500)
    } else {
        std::time::Duration::from_secs(5)
    };
    let weak = app.as_weak();
    POLL_TIMER.with(|timer| {
        timer
            .borrow()
            .start(slint::TimerMode::SingleShot, interval, move || {
                let Some(app) = weak.upgrade() else { return };
                poll(&app, &api);
                schedule_poll(&app, api.clone());
            });
    });
}

pub fn install(app: &MainWindow, api: Arc<NativeDesktop>) {
    poll(app, &api);
    schedule_poll(app, api.clone());
    // Approval card: the in-process decision is fast enough to run inline,
    // then the poll picks up the next pending approval immediately.
    let weak = app.as_weak();
    let card_api = api.clone();
    let decide_card = move |approve: bool| {
        let Some(app) = weak.upgrade() else { return };
        let approval_id = app.get_interlink_approval().approval_id.to_string();
        if approval_id.is_empty() {
            return;
        }
        if !card_api.interlink_decide_approval(&approval_id, approve, false) {
            crate::native_pages::show_error(&app, "该请求已失效或被取消".into());
        } else if approve
            && app.get_interlink_approval().level == "L2"
            && !crate::workspace_files::is_cloud_target()
        {
            crate::workspace_files::execution_finished(&app, card_api.clone());
        }
        app.set_interlink_approval_open(false);
        poll(&app, &card_api);
    };
    app.on_interlink_approve({
        let decide = decide_card.clone();
        move || decide(true)
    });
    let decide_card = decide_card.clone();
    app.on_interlink_reject(move || decide_card(false));
}
