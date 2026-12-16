use super::{now_ts, MonitorState};

impl MonitorState {
    /// Count dispatched provider requests and return the absolute thread total.
    pub fn record_model_request(&self, session_id: &str, count: i64) -> Option<i64> {
        if count <= 0 {
            return None;
        }
        let now = now_ts();
        let (total, to_persist) = {
            let mut sessions = self.sessions.lock();
            let record = sessions.get_mut(session_id)?;
            record.model_request_count = record
                .model_request_count
                .map(|value| value.saturating_add(count));
            record.updated_time = now;
            record.dirty = true;
            (
                record.model_request_count,
                self.maybe_persist_record(record, now, false),
            )
        };
        if let Some(record) = to_persist {
            self.save_record(record);
        }
        total
    }
}

#[cfg(all(test, feature = "sqlite-storage"))]
mod tests {
    use super::*;
    use crate::config::ObservabilityConfig;
    use crate::storage::{SqliteStorage, StorageBackend};
    use serde_json::json;
    use std::sync::Arc;

    #[test]
    fn model_cost_survives_reload_without_repricing_or_counting_tool_echoes() {
        let root = tempfile::tempdir().unwrap();
        let storage: Arc<dyn StorageBackend> = Arc::new(SqliteStorage::new(
            root.path().join("cost.db").to_string_lossy().into_owned(),
        ));
        storage.ensure_initialized().unwrap();
        let monitor = MonitorState::new(
            storage,
            ObservabilityConfig::default(),
            root.path().to_string_lossy().into_owned(),
        );
        monitor.register("cost", "test", "", "", false);
        let response = json!({"usage":{"total_tokens":252109},"usage_charge":{"peak":true,"hit_e8":3072,"miss_e8":50013400,"output_e8":1019200,"total_e8":51035672},"purpose":"compaction"});
        for kind in ["model_usage", "llm_output", "tool_result", "round_usage"] {
            monitor.record_event("cost", kind, &response);
        }
        let mut stored = monitor.sessions.lock()["cost"].to_storage();
        stored["events"] = json!([]);
        let restored = super::super::SessionRecord::from_storage(&stored).unwrap();
        let total = MonitorState::build_log_overview(&restored);
        assert_eq!(total["model_cost"]["priced_requests"], 1);
        assert_eq!(total["model_cost"]["total_cny"], json!(0.51035672));
        assert_eq!(total["model_cost"], restored.to_summary()["model_cost"]);
    }

    #[test]
    fn thread_quota_survives_event_eviction_storage_reload_and_new_turns() {
        let root = tempfile::tempdir().unwrap();
        let storage: Arc<dyn StorageBackend> = Arc::new(SqliteStorage::new(
            root.path().join("state.db").to_string_lossy().into_owned(),
        ));
        storage.ensure_initialized().unwrap();
        let monitor = MonitorState::new(
            storage.clone(),
            ObservabilityConfig::default(),
            root.path().to_string_lossy().into_owned(),
        );
        monitor.register("session_1", "user_1", "", "", false);
        assert_eq!(monitor.record_model_request("session_1", 1), Some(1));
        assert_eq!(monitor.record_model_request("session_1", 1), Some(2));
        monitor.register("session_1", "user_1", "", "", false);
        assert_eq!(monitor.record_model_request("session_1", 1), Some(3));
        monitor.record_event(
            "session_1",
            "model_request_usage",
            &json!({"session_request_count":3,"request_count":1}),
        );
        let mut payload = monitor.sessions.lock()["session_1"].to_storage();
        payload["events"] = json!([]);
        let hydrated = super::super::SessionRecord::from_storage(&payload).unwrap();
        assert_eq!(
            (
                hydrated.model_request_count,
                hydrated.consumed_tokens,
                hydrated.tool_calls
            ),
            (Some(3), 0, 0)
        );
        // A cold catalog must read the same serialized summary, without scanning messages.
        payload["session_id"] = json!("session_2");
        storage.upsert_monitor_record(&payload).unwrap();
        assert_eq!(
            {
                let cold =
                    monitor.session_usage_summaries(&["session_2".into()])["session_2"].clone();
                (
                    cold.consumed_tokens,
                    cold.tool_calls,
                    cold.model_request_count,
                )
            },
            (0, 0, Some(3))
        );
        payload
            .as_object_mut()
            .unwrap()
            .remove("model_request_count");
        payload.as_object_mut().unwrap().remove("quota_used");
        assert_eq!(
            super::super::SessionRecord::from_storage(&payload)
                .unwrap()
                .model_request_count,
            None
        );
    }
}
