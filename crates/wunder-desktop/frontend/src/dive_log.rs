use serde_json::{json, Map, Value};
use std::collections::VecDeque;
use std::time::Instant;

const SCHEMA_VERSION: u32 = 1;
const MAX_EVENTS: usize = 12_000;
const MAX_RETAINED_BYTES: usize = 32 * 1024 * 1024;
const MAX_STRING_CHARS: usize = 32 * 1024;

/// 本次桌面版进程内的堕落诊断日志。只保存结构化事件，不写后台文件；
/// 用户显式导出时才把快照编码为 JSONL。
pub struct DiveLog {
    process_started: Instant,
    process_started_rfc3339: String,
    session_id: Option<String>,
    sequence: u64,
    retained_bytes: usize,
    dropped_events: u64,
    events: VecDeque<Value>,
}

impl DiveLog {
    pub fn new() -> Self {
        let mut log = Self {
            process_started: Instant::now(),
            process_started_rfc3339: chrono::Local::now().to_rfc3339(),
            session_id: None,
            sequence: 0,
            retained_bytes: 0,
            dropped_events: 0,
            events: VecDeque::new(),
        };
        log.record(
            "system",
            "log_started",
            "Corrupt in-memory diagnostic log started",
            json!({
                "pid": std::process::id(),
                "os": std::env::consts::OS,
                "arch": std::env::consts::ARCH,
                "storage": "memory",
            }),
        );
        log
    }

    pub fn set_session(&mut self, session_id: Option<String>) {
        self.session_id = session_id.filter(|value| !value.trim().is_empty());
    }

    pub fn clear(&mut self) {
        self.events.clear();
        self.retained_bytes = 0;
        self.dropped_events = 0;
    }

    pub fn record(&mut self, category: &str, event: &str, summary: &str, data: Value) {
        self.sequence = self.sequence.wrapping_add(1).max(1);
        let mut entry = json!({
            "schema_version": SCHEMA_VERSION,
            "record_type": "dive_event",
            "sequence": self.sequence,
            "timestamp": chrono::Local::now().to_rfc3339(),
            "elapsed_ms": self.process_started.elapsed().as_millis() as u64,
            "mode": "corrupt",
            "session_id": self.session_id,
            "category": category,
            "event": event,
            "summary": clip_string(summary),
            "data": sanitize_json(data, None),
        });
        if let Some(object) = entry.as_object_mut() {
            if self.session_id.is_none() {
                object.remove("session_id");
            }
        }
        let entry_bytes = entry.to_string().len();
        self.events.push_back(entry);
        self.retained_bytes = self.retained_bytes.saturating_add(entry_bytes);
        while self.events.len() > MAX_EVENTS || self.retained_bytes > MAX_RETAINED_BYTES {
            let Some(removed) = self.events.pop_front() else {
                break;
            };
            self.retained_bytes = self
                .retained_bytes
                .saturating_sub(removed.to_string().len());
            self.dropped_events = self.dropped_events.saturating_add(1);
        }
    }

    pub fn record_native_event(&mut self, event: &Value) {
        let raw_kind = event
            .get("event")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        let category = if raw_kind.starts_with("tool_") {
            "tool"
        } else if raw_kind.starts_with("llm_")
            || raw_kind.starts_with("model_")
            || raw_kind.starts_with("context_")
        {
            "model"
        } else if raw_kind.starts_with("approval_") {
            "approval"
        } else if raw_kind == "dive_hud" {
            "frame"
        } else {
            "runtime"
        };
        self.record(category, raw_kind, "", event.clone());

        let envelope = event.get("data").unwrap_or(event);
        let payload = if envelope.get("tool").is_some() || envelope.get("tool_name").is_some() {
            envelope
        } else {
            envelope.get("data").unwrap_or(envelope)
        };
        if raw_kind == "tool_result" {
            self.record_frame_observation(payload);
            if let Some(steps) = payload.get("step_results").and_then(Value::as_array) {
                for step in steps {
                    let action = step
                        .get("action")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown");
                    self.record("desktop", "desktop_plan_step", action, step.clone());
                }
            }
        }
    }

    fn record_frame_observation(&mut self, payload: &Value) {
        const FRAME_KEYS: &[&str] = &[
            "frame_token",
            "observation_id",
            "observation_stable",
            "observation_settled_ms",
            "observation_change_ratio",
            "frame_unchanged",
            "frame_reason",
            "change_reason",
            "changed_ratio",
            "dirty_rect",
            "normalized_width",
            "normalized_height",
            "action",
            "executed_steps",
            "stop_reason",
        ];
        let mut data = Map::new();
        for key in FRAME_KEYS {
            if let Some(value) = payload.get(*key) {
                data.insert((*key).to_string(), value.clone());
            }
        }
        if data.is_empty() {
            return;
        }
        let summary = payload
            .get("change_reason")
            .or_else(|| payload.get("frame_reason"))
            .and_then(Value::as_str)
            .unwrap_or("frame observation");
        self.record("frame", "frame_observation", summary, Value::Object(data));
    }

    pub fn export_jsonl(&self) -> String {
        let meta = json!({
            "schema_version": SCHEMA_VERSION,
            "record_type": "dive_log_meta",
            "mode": "corrupt",
            "storage": "memory",
            "process_started_at": self.process_started_rfc3339,
            "exported_at": chrono::Local::now().to_rfc3339(),
            "retained_events": self.events.len(),
            "dropped_events": self.dropped_events,
            "retained_bytes": self.retained_bytes,
        });
        let mut output = String::with_capacity(self.retained_bytes + 1024);
        output.push_str(&meta.to_string());
        output.push('\n');
        for event in &self.events {
            output.push_str(&event.to_string());
            output.push('\n');
        }
        output
    }

    #[cfg(test)]
    fn retained_events(&self) -> usize {
        self.events.len()
    }
}

fn clip_string(text: &str) -> String {
    if text.chars().count() <= MAX_STRING_CHARS {
        return text.to_string();
    }
    let original_chars = text.chars().count();
    let prefix: String = text.chars().take(MAX_STRING_CHARS).collect();
    format!("{prefix}…[truncated {original_chars} chars]")
}

fn sanitize_json(value: Value, key: Option<&str>) -> Value {
    if key.is_some_and(secret_key) {
        return Value::String("[redacted]".to_string());
    }
    match value {
        Value::String(text) => {
            let lower_key = key.unwrap_or("").to_ascii_lowercase();
            let looks_encoded = text.starts_with("data:image/")
                || text.starts_with("data:audio/")
                || lower_key.contains("base64")
                || lower_key == "data_url";
            if looks_encoded {
                json!({"omitted": "encoded_media", "original_bytes": text.len()})
            } else {
                Value::String(clip_string(&text))
            }
        }
        Value::Array(items) => Value::Array(
            items
                .into_iter()
                .map(|item| sanitize_json(item, key))
                .collect(),
        ),
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(name, item)| {
                    let sanitized = sanitize_json(item, Some(name.as_str()));
                    (name, sanitized)
                })
                .collect(),
        ),
        other => other,
    }
}

fn secret_key(key: &str) -> bool {
    matches!(
        key.trim().to_ascii_lowercase().as_str(),
        "api_key"
            | "authorization"
            | "access_token"
            | "refresh_token"
            | "password"
            | "secret"
            | "client_secret"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_is_memory_only_and_clear_empties_current_view() {
        let mut log = DiveLog::new();
        assert_eq!(log.retained_events(), 1);
        log.record("asr", "final", "recognized", json!({"text": "hello"}));
        assert_eq!(log.retained_events(), 2);
        log.clear();
        assert_eq!(log.retained_events(), 0);
        let exported = log.export_jsonl();
        assert!(exported.contains("\"storage\":\"memory\""));
        assert_eq!(exported.lines().count(), 1);
    }

    #[test]
    fn export_redacts_secrets_and_encoded_media() {
        let mut log = DiveLog::new();
        log.clear();
        log.record(
            "model",
            "request",
            "",
            json!({"api_key": "hidden", "data_url": "data:image/png;base64,AAAA"}),
        );
        let exported = log.export_jsonl();
        assert!(!exported.contains("hidden"));
        assert!(!exported.contains("AAAA"));
        assert!(exported.contains("[redacted]"));
        assert!(exported.contains("encoded_media"));
    }

    #[test]
    fn native_tool_result_adds_frame_and_plan_step_records() {
        let mut log = DiveLog::new();
        log.clear();
        log.record_native_event(&json!({
            "event": "tool_result",
            "data": {
                "tool": "desktop_plan",
                "change_reason": "content_changed",
                "dirty_rect": [1, 2, 3, 4],
                "step_results": [{"index": 0, "action": "press_key", "ok": true}]
            }
        }));
        let exported = log.export_jsonl();
        assert!(exported.contains("\"event\":\"tool_result\""));
        assert!(exported.contains("\"event\":\"frame_observation\""));
        assert!(exported.contains("\"event\":\"desktop_plan_step\""));
    }
}
