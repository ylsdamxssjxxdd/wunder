use super::{ThreadCancelSettlement, ThreadRuntime};
use crate::core::blocking;
use crate::i18n;
use anyhow::{anyhow, Result};

impl ThreadRuntime {
    /// 本地桌面版/命令行的强制接管：先结算旧工作，再按顺序清除执行锁与
    /// 打开租约。旧执行器的心跳发现执行锁失权后，只停止自己的进程内工作。
    pub async fn force_terminate_local_session(
        &self,
        user_id: &str,
        session_id: &str,
    ) -> Result<ThreadCancelSettlement> {
        let cleaned_user = user_id.trim();
        let cleaned_session = session_id.trim();
        if cleaned_user.is_empty() || cleaned_session.is_empty() {
            return Err(anyhow!(i18n::t("error.content_required")));
        }
        let store = self.user_store.clone();
        let user = cleaned_user.to_string();
        let session = cleaned_session.to_string();
        blocking::run_db("thread.force_terminate.owner", move || {
            store
                .get_chat_session(&user, &session)?
                .ok_or_else(|| anyhow!("chat session not found"))
        })
        .await?;
        let goal_service = self.orchestrator.goal_handle();
        let _ = goal_service
            .clear(
                self.user_store.storage_backend(),
                cleaned_user,
                cleaned_session,
            )
            .await;
        goal_service
            .driver()
            .notify_session_cancelled(cleaned_session);
        let settlement = self
            .cancel_session_activity(cleaned_user, cleaned_session, "force_terminate")
            .await?;
        let storage = self.user_store.storage_backend();
        let user = cleaned_user.to_string();
        let session = cleaned_session.to_string();
        blocking::run_db("thread.force_terminate.release", move || {
            storage.force_release_session_lock(&session)?;
            storage.force_release_thread_open_lease(&session, &user)?;
            Ok(())
        })
        .await?;
        Ok(settlement)
    }

    /// 执行锁已被本地用户强制撤销时，旧进程只取消自己的执行器和命令，
    /// 不再写任务或轮次终态；此时新实例可能已经接管了同一线程。
    pub(crate) async fn interrupt_local_execution_after_lock_loss(
        &self,
        user_id: &str,
        session_id: &str,
    ) {
        if self.has_local_execution(session_id) {
            if let Some(execution) = self
                .executions
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .get_mut(session_id)
            {
                execution.interrupted = true;
            }
        }
        self.monitor
            .cancel_with_source(session_id, "execution_lock_lost");
        self.cancel_remote_command_sessions(user_id, session_id)
            .await;
        self.command_sessions.terminate_scope(user_id, session_id);
        self.orchestrator.scheduling.cancel(session_id);
    }
}

#[cfg(test)]
mod tests {
    use crate::config_store::ConfigStore;
    use crate::state::{AppState, AppStateInitOptions};

    #[tokio::test]
    async fn execution_lock_loss_interrupts_the_old_process_local_run() {
        let root = tempfile::tempdir().unwrap();
        let mut config = crate::config::Config::default();
        config.storage.backend = "sqlite".into();
        config.storage.data_root = root.path().join("data").to_string_lossy().into_owned();
        config.workspace.root = root.path().join("workspace").to_string_lossy().into_owned();
        let store = ConfigStore::new(root.path().join("config.yaml"));
        store
            .update(|current| *current = config.clone())
            .await
            .unwrap();
        let state = AppState::new_with_options(
            store,
            config,
            AppStateInitOptions::cli_default().with_start_thread_runtime(false),
        )
        .unwrap();
        let runtime = &state.kernel.thread_runtime;
        let _lease = runtime
            .try_acquire_start_lease("session-a", "fixture-execution")
            .await
            .unwrap();
        runtime
            .monitor
            .register("session-a", "user-a", "agent-a", "fixture", false);

        runtime
            .interrupt_local_execution_after_lock_loss("user-a", "session-a")
            .await;

        assert!(runtime.monitor.is_cancelled("session-a"));
        assert!(runtime.execution_interrupted("session-a"));
    }
}
