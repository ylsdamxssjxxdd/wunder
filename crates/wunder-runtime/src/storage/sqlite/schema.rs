use super::{runtime_state::DatabaseRole, SqliteStorage};
use anyhow::Result;
use std::sync::atomic::Ordering;

pub(super) trait SqliteSchemaStorage {
    fn ensure_initialized_impl(&self) -> Result<()>;
}

impl SqliteSchemaStorage for SqliteStorage {
    fn ensure_initialized_impl(&self) -> Result<()> {
        if self.initialized.load(Ordering::Acquire) {
            return Ok(());
        }
        let _guard = self.init_guard.lock();
        if self.initialized.load(Ordering::Acquire) {
            return Ok(());
        }
        let mut conn = self.open()?;
        let schema = match self.database_role {
            DatabaseRole::State => include_str!("schema_state.sql"),
            DatabaseRole::Queue => include_str!("schema_queue.sql"),
            DatabaseRole::Goals => include_str!("schema_goals.sql"),
            DatabaseRole::Memories => include_str!("schema_memories.sql"),
            DatabaseRole::Logs => include_str!("schema_logs.sql"),
        };
        let tx = conn.transaction()?;
        tx.execute_batch(schema)?;
        if matches!(self.database_role, DatabaseRole::Queue) {
            // 存量 queue 库的列补建：CREATE TABLE IF NOT EXISTS 不会为旧表加列。
            ensure_column(
                &tx,
                "session_locks",
                "lock_token",
                "TEXT NOT NULL DEFAULT ''",
            )?;
            ensure_column(
                &tx,
                "session_locks",
                "suspended",
                "INTEGER NOT NULL DEFAULT 0",
            )?;
        }
        if matches!(self.database_role, DatabaseRole::State) {
            ensure_column(&tx, "cloud_devices", "user_interlink_enabled", "INTEGER")?;
            // 存量 state 库的归档工作区快照没有文件夹列：老库补建后，删掉工作区
            // 时就能记住文件夹，还原归档线程时才能把它放回原处。
            ensure_column(
                &tx,
                "workspace_labels",
                "root_path",
                "TEXT NOT NULL DEFAULT ''",
            )?;
            ensure_column(&tx, "workspace_labels", "icon", "TEXT NOT NULL DEFAULT ''")?;
            ensure_column(&tx, "workspace_labels", "color", "TEXT NOT NULL DEFAULT ''")?;
        }
        tx.commit()?;
        *self.wal_anchor.lock() = Some(conn);
        self.initialized.store(true, Ordering::Release);
        Ok(())
    }
}

/// 为存量库补齐列；PRAGMA table_info 判定后幂等 ALTER，重复执行安全。
fn ensure_column(
    tx: &rusqlite::Transaction<'_>,
    table: &str,
    column: &str,
    ddl: &str,
) -> Result<()> {
    let mut statement = tx.prepare(&format!("PRAGMA table_info({table})"))?;
    let exists = statement
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .iter()
        .any(|name| name == column);
    if !exists {
        tx.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {ddl}"))?;
    }
    Ok(())
}
