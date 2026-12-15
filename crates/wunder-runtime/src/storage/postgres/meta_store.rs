use super::PostgresStorage;
use crate::storage::StorageLifecycle;
use anyhow::Result;

pub(super) trait PostgresMetaStorage {
    fn get_meta_impl(&self, key: &str) -> Result<Option<String>>;
    fn set_meta_impl(&self, key: &str, value: &str) -> Result<()>;
    fn compare_and_swap_meta_impl(
        &self,
        key: &str,
        expected: Option<&str>,
        value: Option<&str>,
    ) -> Result<bool>;
    fn list_meta_prefix_impl(&self, prefix: &str) -> Result<Vec<(String, String)>>;
    fn delete_meta_prefix_impl(&self, prefix: &str) -> Result<usize>;
}

impl PostgresMetaStorage for PostgresStorage {
    fn get_meta_impl(&self, key: &str) -> Result<Option<String>> {
        self.ensure_initialized()?;
        let mut conn = self.conn()?;
        let row = conn.query_opt("SELECT value FROM meta WHERE key = $1", &[&key])?;
        Ok(row.map(|row| row.get::<_, String>(0)))
    }

    fn set_meta_impl(&self, key: &str, value: &str) -> Result<()> {
        self.ensure_initialized()?;
        let now = Self::now_ts();
        let mut conn = self.conn()?;
        conn.execute(
            "INSERT INTO meta (key, value, updated_time) VALUES ($1, $2, $3) \
             ON CONFLICT(key) DO UPDATE SET value = EXCLUDED.value, updated_time = EXCLUDED.updated_time",
            &[&key, &value, &now],
        )?;
        Ok(())
    }

    fn compare_and_swap_meta_impl(
        &self,
        key: &str,
        expected: Option<&str>,
        value: Option<&str>,
    ) -> Result<bool> {
        self.ensure_initialized()?;
        let cleaned = key.trim();
        if cleaned.is_empty() {
            return Ok(false);
        }
        let mut conn = self.conn()?;
        // A missing row cannot be locked with SELECT FOR UPDATE. Let the unique
        // index arbitrate creation and check existing values in the write itself.
        let affected = match (expected, value) {
            (None, Some(value)) => conn.execute(
                "INSERT INTO meta (key, value, updated_time) VALUES ($1, $2, $3) \
                 ON CONFLICT(key) DO NOTHING",
                &[&cleaned, &value, &Self::now_ts()],
            )?,
            (Some(expected), Some(value)) => conn.execute(
                "UPDATE meta SET value = $2, updated_time = $3 WHERE key = $1 AND value = $4",
                &[&cleaned, &value, &Self::now_ts(), &expected],
            )?,
            (Some(expected), None) => conn.execute(
                "DELETE FROM meta WHERE key = $1 AND value = $2",
                &[&cleaned, &expected],
            )?,
            (None, None) => {
                return Ok(conn
                    .query_opt("SELECT 1 FROM meta WHERE key = $1", &[&cleaned])?
                    .is_none());
            }
        };
        Ok(affected == 1)
    }

    fn list_meta_prefix_impl(&self, prefix: &str) -> Result<Vec<(String, String)>> {
        self.ensure_initialized()?;
        let cleaned = prefix.trim();
        if cleaned.is_empty() {
            return Ok(Vec::new());
        }
        let pattern = format!("{cleaned}%");
        let mut conn = self.conn()?;
        let rows = conn.query(
            "SELECT key, value FROM meta WHERE key LIKE $1 ORDER BY updated_time DESC, key ASC",
            &[&pattern],
        )?;
        Ok(rows
            .into_iter()
            .map(|row| (row.get::<_, String>(0), row.get::<_, String>(1)))
            .collect())
    }

    fn delete_meta_prefix_impl(&self, prefix: &str) -> Result<usize> {
        self.ensure_initialized()?;
        let cleaned = prefix.trim();
        if cleaned.is_empty() {
            return Ok(0);
        }
        let pattern = format!("{cleaned}%");
        let mut conn = self.conn()?;
        let affected = conn.execute("DELETE FROM meta WHERE key LIKE $1", &[&pattern])?;
        Ok(affected as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::PostgresStorage;
    use crate::storage::MetaStore;
    use std::sync::{Arc, Barrier};

    #[test]
    #[ignore = "requires an isolated WUNDER_TEST_POSTGRES_DSN"]
    fn metadata_creation_has_one_winner_and_replacements_check_the_value() {
        let storage = Arc::new(
            PostgresStorage::new(std::env::var("WUNDER_TEST_POSTGRES_DSN").unwrap(), 5, 4).unwrap(),
        );
        let key = format!("sample-cas-{}", uuid::Uuid::new_v4().simple());
        assert!(storage.compare_and_swap_meta(&key, None, None).unwrap());
        let barrier = Arc::new(Barrier::new(4));
        let workers = ["a", "b", "c", "d"].map(|value| {
            let (storage, key, barrier) = (storage.clone(), key.clone(), barrier.clone());
            std::thread::spawn(move || {
                barrier.wait();
                storage
                    .compare_and_swap_meta(&key, None, Some(value))
                    .unwrap()
                    .then_some(value)
            })
        });
        let winners: Vec<_> = workers
            .into_iter()
            .filter_map(|w| w.join().unwrap())
            .collect();
        assert_eq!(winners.len(), 1);
        assert_eq!(storage.get_meta(&key).unwrap().as_deref(), Some(winners[0]));
        let cas = |old, new| storage.compare_and_swap_meta(&key, old, new).unwrap();
        assert!(!cas(None, None));
        assert!(!cas(Some("other"), Some("next")));
        assert!(cas(Some(winners[0]), Some("next")));
        assert!(!cas(Some(winners[0]), None));
        assert!(cas(Some("next"), None));
        assert!(cas(None, None));
    }
}
