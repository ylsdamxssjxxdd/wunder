use super::SqliteStorage;
use crate::storage::{StorageLifecycle, ThreadOpenLeaseRecord, ThreadOpenLeaseStatus};
use anyhow::Result;
use rusqlite::{params, ErrorCode, OptionalExtension, TransactionBehavior};

pub(super) trait SqliteThreadOpenLeaseStorage {
    fn try_acquire_thread_open_lease_impl(
        &self,
        session_id: &str,
        user_id: &str,
        owner_instance_id: &str,
        client_kind: &str,
        ttl_s: f64,
    ) -> Result<ThreadOpenLeaseStatus>;
    fn takeover_thread_open_lease_impl(
        &self,
        session_id: &str,
        user_id: &str,
        owner_instance_id: &str,
        client_kind: &str,
        ttl_s: f64,
    ) -> Result<ThreadOpenLeaseStatus>;
    fn touch_thread_open_lease_impl(
        &self,
        session_id: &str,
        owner_instance_id: &str,
        fencing_token: u64,
        ttl_s: f64,
    ) -> Result<bool>;
    fn release_thread_open_lease_impl(
        &self,
        session_id: &str,
        owner_instance_id: &str,
        fencing_token: u64,
    ) -> Result<bool>;
    fn force_release_thread_open_lease_impl(&self, session_id: &str, user_id: &str)
        -> Result<bool>;
    fn get_thread_open_lease_impl(
        &self,
        session_id: &str,
        user_id: &str,
    ) -> Result<Option<ThreadOpenLeaseRecord>>;
    fn purge_thread_open_leases_impl(
        &self,
        client_kind: &str,
        owner_instance_id: &str,
    ) -> Result<i64>;
}

impl SqliteThreadOpenLeaseStorage for SqliteStorage {
    fn try_acquire_thread_open_lease_impl(
        &self,
        session_id: &str,
        user_id: &str,
        owner_instance_id: &str,
        client_kind: &str,
        ttl_s: f64,
    ) -> Result<ThreadOpenLeaseStatus> {
        acquire_thread_open_lease(
            self,
            session_id,
            user_id,
            owner_instance_id,
            client_kind,
            ttl_s,
            false,
        )
    }

    fn takeover_thread_open_lease_impl(
        &self,
        session_id: &str,
        user_id: &str,
        owner_instance_id: &str,
        client_kind: &str,
        ttl_s: f64,
    ) -> Result<ThreadOpenLeaseStatus> {
        acquire_thread_open_lease(
            self,
            session_id,
            user_id,
            owner_instance_id,
            client_kind,
            ttl_s,
            true,
        )
    }

    fn touch_thread_open_lease_impl(
        &self,
        session_id: &str,
        owner_instance_id: &str,
        fencing_token: u64,
        ttl_s: f64,
    ) -> Result<bool> {
        self.ensure_initialized()?;
        let changed = self.open_queue()?.execute(
            "UPDATE thread_open_leases SET updated_time = (julianday('now')-2440587.5)*86400.0, expires_at = (julianday('now')-2440587.5)*86400.0 + ? WHERE session_id = ? AND owner_instance_id = ? AND fencing_token = ? AND expires_at > (julianday('now')-2440587.5)*86400.0",
            params![ttl_s.max(1.0), session_id.trim(), owner_instance_id.trim(), fencing_token],
        )?;
        Ok(changed > 0)
    }

    fn release_thread_open_lease_impl(
        &self,
        session_id: &str,
        owner_instance_id: &str,
        fencing_token: u64,
    ) -> Result<bool> {
        self.ensure_initialized()?;
        let changed = self.open_queue()?.execute(
            "DELETE FROM thread_open_leases WHERE session_id = ? AND owner_instance_id = ? AND fencing_token = ?",
            params![session_id.trim(), owner_instance_id.trim(), fencing_token],
        )?;
        Ok(changed > 0)
    }

    fn force_release_thread_open_lease_impl(
        &self,
        session_id: &str,
        user_id: &str,
    ) -> Result<bool> {
        self.ensure_initialized()?;
        let changed = self.open_queue()?.execute(
            "DELETE FROM thread_open_leases WHERE session_id = ? AND user_id = ?",
            params![session_id.trim(), user_id.trim()],
        )?;
        Ok(changed > 0)
    }

    fn get_thread_open_lease_impl(
        &self,
        session_id: &str,
        user_id: &str,
    ) -> Result<Option<ThreadOpenLeaseRecord>> {
        self.ensure_initialized()?;
        let now = Self::now_ts();
        let conn = self.read_queue()?;
        conn.query_row(
            "SELECT session_id, user_id, owner_instance_id, client_kind, fencing_token, updated_time, expires_at FROM thread_open_leases WHERE session_id = ? AND user_id = ? AND expires_at > ?",
            params![session_id.trim(), user_id.trim(), now],
            |row| Ok(ThreadOpenLeaseRecord {
                session_id: row.get(0)?,
                user_id: row.get(1)?,
                owner_instance_id: row.get(2)?,
                client_kind: row.get(3)?,
                fencing_token: row.get(4)?,
                updated_time: row.get(5)?,
                expires_at: row.get(6)?,
            }),
        ).optional().map_err(Into::into)
    }

    fn purge_thread_open_leases_impl(
        &self,
        client_kind: &str,
        owner_instance_id: &str,
    ) -> Result<i64> {
        self.ensure_initialized()?;
        // 过期行先清；同 kind 的其它实例行只可能来自本机上一个已退出/被强杀
        // 的进程（调用方以单实例锁为前提），因此可以立即释放，不必等 TTL。
        // 别种客户端的行保持不动：命令行可能仍在正常运行。
        let removed = self.open_queue()?.execute(
            "DELETE FROM thread_open_leases
             WHERE expires_at <= (julianday('now')-2440587.5)*86400.0
                OR (client_kind = ?1 AND owner_instance_id <> ?2)",
            params![client_kind.trim(), owner_instance_id.trim()],
        )?;
        Ok(removed as i64)
    }
}

fn acquire_thread_open_lease(
    storage: &SqliteStorage,
    session_id: &str,
    user_id: &str,
    owner_instance_id: &str,
    client_kind: &str,
    ttl_s: f64,
    takeover: bool,
) -> Result<ThreadOpenLeaseStatus> {
    storage.ensure_initialized()?;
    let session_id = session_id.trim();
    let user_id = user_id.trim();
    let owner_instance_id = owner_instance_id.trim();
    let client_kind = client_kind.trim();
    if session_id.is_empty() || user_id.is_empty() || owner_instance_id.is_empty() {
        return Ok(ThreadOpenLeaseStatus::Busy);
    }
    let mut conn = storage.open_queue()?;
    let tx = match conn.transaction_with_behavior(TransactionBehavior::Immediate) {
        Ok(tx) => tx,
        Err(rusqlite::Error::SqliteFailure(err, _))
            if matches!(
                err.code,
                ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked
            ) =>
        {
            return Ok(ThreadOpenLeaseStatus::Busy)
        }
        Err(err) => return Err(err.into()),
    };
    let now: f64 = tx.query_row(
        "SELECT (julianday('now') - 2440587.5) * 86400.0",
        [],
        |row| row.get(0),
    )?;
    let expires_at = now + ttl_s.max(1.0);
    tx.execute(
        "DELETE FROM thread_open_leases WHERE session_id = ? AND expires_at <= ?",
        params![session_id, now],
    )?;
    let existing: Option<(String, u64)> = tx
        .query_row(
            "SELECT owner_instance_id, fencing_token FROM thread_open_leases WHERE session_id = ?",
            params![session_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    if let Some((owner, fencing_token)) = existing {
        if owner == owner_instance_id {
            tx.execute(
                "UPDATE thread_open_leases SET updated_time = ?, expires_at = ?, client_kind = ? WHERE session_id = ? AND owner_instance_id = ?",
                params![now, expires_at, client_kind, session_id, owner_instance_id],
            )?;
            tx.commit()?;
            return Ok(ThreadOpenLeaseStatus::Acquired { fencing_token });
        }
        if !takeover {
            tx.commit()?;
            return Ok(ThreadOpenLeaseStatus::Busy);
        }
        // 接管只撤销 UI 写入租约；session_locks 刻意不动，旧执行器继续完成
        // 已受理轮次。新代次同时阻止旧实例继续受理下一轮或释放新租约。
        tx.execute(
            "DELETE FROM thread_open_leases WHERE session_id = ? AND user_id = ?",
            params![session_id, user_id],
        )?;
    }
    if !takeover {
        let running: i64 = tx.query_row(
            "SELECT CASE WHEN EXISTS (
                SELECT 1 FROM session_locks
                WHERE session_id = ? AND expires_at > ?
            ) THEN 1 ELSE 0 END",
            params![session_id, now],
            |row| row.get(0),
        )?;
        if running > 0 {
            tx.commit()?;
            return Ok(ThreadOpenLeaseStatus::Busy);
        }
    }
    tx.execute(
        "INSERT INTO thread_open_lease_generations (session_id, last_token) VALUES (?, 1) ON CONFLICT(session_id) DO UPDATE SET last_token = last_token + 1",
        params![session_id],
    )?;
    let fencing_token: u64 = tx.query_row(
        "SELECT last_token FROM thread_open_lease_generations WHERE session_id = ?",
        params![session_id],
        |row| row.get(0),
    )?;
    tx.execute(
        "INSERT INTO thread_open_leases (session_id, user_id, owner_instance_id, client_kind, fencing_token, updated_time, expires_at) VALUES (?, ?, ?, ?, ?, ?, ?)",
        params![session_id, user_id, owner_instance_id, client_kind, fencing_token, now, expires_at],
    )?;
    tx.commit()?;
    Ok(ThreadOpenLeaseStatus::Acquired { fencing_token })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{SessionLockStore, ThreadLogStore, ThreadOpenLeaseStore};
    use tempfile::tempdir;

    #[test]
    fn lease_is_exclusive_across_storage_connections() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("shared.db");
        let first = SqliteStorage::new(path.to_string_lossy().to_string());
        let second = SqliteStorage::new(path.to_string_lossy().to_string());
        let token_a = match first
            .try_acquire_thread_open_lease("thread", "user", "instance-a", "desktop", 30.0)
            .expect("first lease")
        {
            ThreadOpenLeaseStatus::Acquired { fencing_token } => fencing_token,
            ThreadOpenLeaseStatus::Busy => panic!("first acquisition should succeed"),
        };
        assert_eq!(
            second
                .try_acquire_thread_open_lease("thread", "user", "instance-b", "cli", 30.0)
                .expect("second lease"),
            ThreadOpenLeaseStatus::Busy
        );
        assert!(!second
            .release_thread_open_lease("thread", "instance-b", token_a)
            .expect("wrong release"));
        assert!(first
            .touch_thread_open_lease("thread", "instance-a", token_a, 30.0)
            .expect("valid heartbeat"));
        assert!(first
            .release_thread_open_lease("thread", "instance-a", token_a)
            .expect("valid release"));
        let token_b = match second
            .try_acquire_thread_open_lease("thread", "user", "instance-b", "cli", 30.0)
            .expect("second acquisition")
        {
            ThreadOpenLeaseStatus::Acquired { fencing_token } => fencing_token,
            ThreadOpenLeaseStatus::Busy => panic!("released lease should be available"),
        };
        assert!(token_b > token_a);
        assert!(!first
            .touch_thread_open_lease("thread", "instance-a", token_a, 30.0)
            .expect("stale heartbeat"));
        assert!(!first
            .release_thread_open_lease("thread", "instance-a", token_a)
            .expect("stale release"));
        assert_eq!(
            second
                .get_thread_open_lease("thread", "user")
                .expect("lease read")
                .unwrap()
                .fencing_token,
            token_b
        );
    }

    #[test]
    fn force_release_revokes_only_the_users_live_lease() {
        let dir = tempdir().expect("tempdir");
        let storage =
            SqliteStorage::new(dir.path().join("force.db").to_string_lossy().into_owned());
        let token = match storage
            .try_acquire_thread_open_lease("thread", "user", "other-instance", "cli", 300.0)
            .expect("fixture lease")
        {
            ThreadOpenLeaseStatus::Acquired { fencing_token } => fencing_token,
            ThreadOpenLeaseStatus::Busy => panic!("fixture lease should be acquired"),
        };
        assert!(!storage
            .force_release_thread_open_lease("thread", "another-user")
            .expect("wrong user release"));
        assert!(storage
            .force_release_thread_open_lease("thread", "user")
            .expect("forced release"));
        assert!(storage
            .get_thread_open_lease("thread", "user")
            .expect("released lease read")
            .is_none());
        assert!(!storage
            .touch_thread_open_lease("thread", "other-instance", token, 300.0)
            .expect("stale heartbeat"));
        assert!(matches!(
            storage
                .try_acquire_thread_open_lease("thread", "user", "new-instance", "desktop", 30.0)
                .expect("takeover"),
            ThreadOpenLeaseStatus::Acquired { .. }
        ));
    }

    #[test]
    fn expired_same_owner_cannot_reuse_old_generation() {
        let dir = tempdir().unwrap();
        let storage =
            SqliteStorage::new(dir.path().join("fixture.db").to_string_lossy().into_owned());
        let acquire = || match storage
            .try_acquire_thread_open_lease("thread", "user", "owner", "cli", 30.0)
            .unwrap()
        {
            ThreadOpenLeaseStatus::Acquired { fencing_token } => fencing_token,
            _ => panic!("lease unavailable"),
        };
        let first = acquire();
        assert_eq!(first, acquire());
        storage
            .open_queue()
            .unwrap()
            .execute(
                "UPDATE thread_open_leases SET expires_at=0 WHERE session_id='thread'",
                [],
            )
            .unwrap();
        assert!(!storage
            .touch_thread_open_lease("thread", "owner", first, 30.0)
            .unwrap());
        let next = acquire();
        assert!(next > first);
        assert!(storage.accept_thread_turn("user", "thread", &serde_json::json!({"content":"fixture", "local_open_lease":{"owner":"owner","token":first}})).is_err());
        assert!(storage.accept_thread_turn("user", "thread", &serde_json::json!({"content":"fixture", "local_open_lease":{"owner":"owner","token":next}})).is_ok());
        assert!(!storage
            .touch_thread_open_lease("thread", "owner", first, 30.0)
            .unwrap());
        assert!(!storage
            .release_thread_open_lease("thread", "owner", first)
            .unwrap());
        assert!(storage
            .touch_thread_open_lease("thread", "owner", next, 30.0)
            .unwrap());
    }

    #[test]
    fn execution_lock_blocks_new_open_lease() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("running.db");
        let storage = SqliteStorage::new(path.to_string_lossy().to_string());
        assert!(matches!(
            storage
                .try_acquire_session_lock("thread", "user", "agent", 30.0, 8)
                .expect("execution lock"),
            crate::storage::SessionLockStatus::Acquired { .. }
        ));
        assert_eq!(
            storage
                .try_acquire_thread_open_lease("thread", "user", "instance", "desktop", 30.0)
                .expect("open lease"),
            ThreadOpenLeaseStatus::Busy
        );
    }

    #[test]
    fn takeover_replaces_only_the_open_lease_and_preserves_execution() {
        let dir = tempdir().expect("tempdir");
        let storage = SqliteStorage::new(
            dir.path()
                .join("takeover.db")
                .to_string_lossy()
                .into_owned(),
        );
        let old_token = match storage
            .try_acquire_thread_open_lease("thread", "user", "old-instance", "cli", 300.0)
            .expect("old lease")
        {
            ThreadOpenLeaseStatus::Acquired { fencing_token } => fencing_token,
            ThreadOpenLeaseStatus::Busy => panic!("old lease should be acquired"),
        };
        storage
            .try_acquire_session_lock("thread", "user", "agent", 300.0, 8)
            .expect("execution lock");

        let new_token = match storage
            .takeover_thread_open_lease("thread", "user", "new-instance", "cli", 300.0)
            .expect("takeover")
        {
            ThreadOpenLeaseStatus::Acquired { fencing_token } => fencing_token,
            ThreadOpenLeaseStatus::Busy => panic!("takeover should preserve execution and succeed"),
        };
        assert!(new_token > old_token);
        assert!(!storage
            .touch_thread_open_lease("thread", "old-instance", old_token, 300.0)
            .expect("old heartbeat"));
        assert!(storage
            .list_session_locks_by_user("user")
            .expect("execution locks")
            .iter()
            .any(|lock| lock.session_id == "thread"));
        assert!(storage
            .accept_thread_turn("user", "thread", &serde_json::json!({"content":"old","local_open_lease":{"owner":"old-instance","token":old_token}}))
            .is_err());
        assert!(storage
            .accept_thread_turn("user", "thread", &serde_json::json!({"content":"new","local_open_lease":{"owner":"new-instance","token":new_token}}))
            .is_ok());
    }

    #[test]
    fn durable_active_turn_without_execution_lock_is_recoverable() {
        let dir = tempdir().unwrap();
        let storage = SqliteStorage::new(
            dir.path()
                .join("recoverable.db")
                .to_string_lossy()
                .into_owned(),
        );
        storage.ensure_initialized().unwrap();
        let accepted = storage
            .accept_thread_turn("user", "thread", &serde_json::json!({"content":"fixture"}))
            .unwrap();
        let turn = accepted["turn_id"].as_str().unwrap();
        storage
            .update_thread_turn(
                "user",
                "thread",
                turn,
                "running",
                "",
                &serde_json::json!({}),
            )
            .unwrap();
        assert!(matches!(
            storage
                .try_acquire_thread_open_lease("thread", "user", "new-instance", "desktop", 30.0)
                .unwrap(),
            ThreadOpenLeaseStatus::Acquired { .. }
        ));
    }

    #[test]
    fn purge_releases_dead_same_kind_leases_but_keeps_other_clients() {
        let dir = tempdir().expect("tempdir");
        let storage =
            SqliteStorage::new(dir.path().join("purge.db").to_string_lossy().into_owned());
        for (thread, instance, kind) in [
            ("dead-desktop", "old-instance", "desktop"),
            ("live-desktop", "current-instance", "desktop"),
            ("cli-thread", "cli-process", "cli"),
        ] {
            assert!(matches!(
                storage
                    .try_acquire_thread_open_lease(thread, "user", instance, kind, 30.0)
                    .expect("lease"),
                ThreadOpenLeaseStatus::Acquired { .. }
            ));
        }
        let removed = storage
            .purge_thread_open_leases("desktop", "current-instance")
            .expect("purge");
        assert_eq!(removed, 1);
        assert!(storage
            .get_thread_open_lease("dead-desktop", "user")
            .expect("read dead lease")
            .is_none());
        assert!(storage
            .get_thread_open_lease("live-desktop", "user")
            .expect("read live lease")
            .is_some());
        // 另一个命令行进程可能仍在正常运行，不得被桌面版的启动清扫删掉。
        assert!(storage
            .get_thread_open_lease("cli-thread", "user")
            .expect("read cli lease")
            .is_some());
    }

    #[test]
    fn dead_instance_lease_is_reclaimed_immediately() {
        let dir = tempdir().expect("tempdir");
        let database = dir.path().join("shared.db");
        let storage = SqliteStorage::new(database.to_string_lossy().to_string());
        match storage
            .try_acquire_thread_open_lease("thread", "user", "dead-instance", "cli", 30.0)
            .expect("lease")
        {
            ThreadOpenLeaseStatus::Acquired { .. } => {}
            ThreadOpenLeaseStatus::Busy => panic!("lease should be free"),
        }
        let instances = dir.path().join("instances");
        std::fs::create_dir_all(&instances).unwrap();
        // 崩溃残留：文件还在，但进程已消失，锁可以拿到。
        std::fs::write(instances.join("dead-instance.lock"), b"pid=0\n").unwrap();
        assert!(crate::instance_liveness::reclaim_dead_thread_lease(
            &storage, "user", "thread", &instances, "survivor",
        ));
        assert!(matches!(
            storage
                .try_acquire_thread_open_lease("thread", "user", "survivor", "desktop", 30.0)
                .expect("reacquire"),
            ThreadOpenLeaseStatus::Acquired { .. }
        ));
    }

    #[test]
    fn live_instance_lease_is_kept() {
        let dir = tempdir().expect("tempdir");
        let database = dir.path().join("shared.db");
        let storage = SqliteStorage::new(database.to_string_lossy().to_string());
        let instances = dir.path().join("instances");
        let guard =
            crate::instance_liveness::InstanceGuard::claim(&instances, "live-instance").unwrap();
        match storage
            .try_acquire_thread_open_lease("thread", "user", "live-instance", "cli", 30.0)
            .expect("lease")
        {
            ThreadOpenLeaseStatus::Acquired { .. } => {}
            ThreadOpenLeaseStatus::Busy => panic!("lease should be free"),
        }
        assert!(!crate::instance_liveness::reclaim_dead_thread_lease(
            &storage, "user", "thread", &instances, "survivor",
        ));
        assert_eq!(
            storage
                .try_acquire_thread_open_lease("thread", "user", "survivor", "desktop", 30.0)
                .expect("second attempt"),
            ThreadOpenLeaseStatus::Busy
        );
        drop(guard);
    }
}
