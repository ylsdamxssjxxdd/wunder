use super::TuiApp;
use std::time::{Duration, Instant};

const HANDOVER_POLL_INTERVAL: Duration = Duration::from_millis(500);

pub(super) fn takeover_notice(is_zh: bool, session_id: &str) -> String {
    if is_zh {
        format!("已接管线程 {session_id}，旧任务会继续运行；现在可以跟随进度并排队下一句。")
    } else {
        format!(
            "took over thread {session_id}; the current task keeps running and you can queue the next prompt"
        )
    }
}

pub(super) fn detached_notice(is_zh: bool) -> &'static str {
    if is_zh {
        "另一终端已接管线程；当前实例只完成已启动的工作，不再接受新输入。"
    } else {
        "another terminal took over; this instance only finishes work already started"
    }
}

impl TuiApp {
    pub(super) fn mark_execution_handover(&mut self) {
        self.following_external_execution = true;
        self.handover_next_poll = Instant::now();
    }

    /// The new terminal already owns the open lease. Only the previous process's
    /// execution remains external, so durable replay keeps its progress visible
    /// until that execution settles; no cancellation or reacquisition is needed.
    pub(super) async fn poll_execution_handover(&mut self) {
        if !self.following_external_execution || Instant::now() < self.handover_next_poll {
            return;
        }
        self.handover_next_poll = Instant::now() + HANDOVER_POLL_INTERVAL;
        let session_id = self.session_id.clone();
        self.thread_registry.demand_durable_replay(&session_id);
        self.replay_thread_events_if_needed(&session_id).await;
        self.ensure_engine_queue_follow().await;
    }
}
