use super::*;
#[cfg(test)]
use crate::token_utils::approx_token_count;

#[derive(serde::Serialize)]
pub(super) struct ToolResultPayload {
    pub(super) ok: bool,
    pub(super) data: Value,
    pub(super) error: String,
    pub(super) sandbox: bool,
    #[allow(dead_code)]
    pub(super) timestamp: DateTime<Utc>,
    pub(super) meta: Option<Value>,
}

impl ToolResultPayload {
    pub(super) fn from_value(mut value: Value) -> Self {
        let timestamp = Utc::now();
        if let Value::Object(map) = &mut value {
            if map.get("ok").and_then(Value::as_bool).is_some()
                && (map.contains_key("data") || map.contains_key("content"))
            {
                let ok = map.get("ok").and_then(Value::as_bool).unwrap_or(true);
                let mut data = map.remove("data").unwrap_or_else(|| json!({}));
                // Provider envelopes may contain both structured data and MCP
                // content blocks. Keep both through history, events and model
                // observations, including persisted image attachment references.
                if let Some(content) = map.remove("content").filter(|v| !v.is_null()) {
                    if !data.is_object() {
                        data = json!({ "result": data });
                    }
                    let object = data.as_object_mut().expect("object data");
                    let key = if object.contains_key("content") {
                        "content_blocks"
                    } else {
                        "content"
                    };
                    object.insert(key.to_string(), content);
                }
                if let Some(error_meta) = map.get("error_meta").cloned() {
                    if let Some(obj) = data.as_object_mut() {
                        obj.entry("error_meta".to_string()).or_insert(error_meta);
                    }
                }
                let error = map
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let sandbox = map.get("sandbox").and_then(Value::as_bool).unwrap_or(false);
                let meta = map.get("meta").cloned().filter(|value| !value.is_null());
                return Self {
                    ok,
                    data,
                    error,
                    sandbox,
                    timestamp,
                    meta,
                };
            }
        }

        let data = if value.is_object() {
            value
        } else {
            json!({ "result": value })
        };
        Self {
            ok: true,
            data,
            error: String::new(),
            sandbox: false,
            timestamp,
            meta: None,
        }
    }

    pub(super) fn error(message: String, data: Value) -> Self {
        Self {
            ok: false,
            data: if data.is_object() {
                data
            } else {
                json!({ "detail": data })
            },
            error: message,
            sandbox: false,
            timestamp: Utc::now(),
            meta: None,
        }
    }

    pub(super) fn insert_meta(&mut self, key: &str, value: Value) {
        let mut meta = merge_tool_result_meta(self.meta.take());
        meta.insert(key.to_string(), value);
        self.meta = Some(Value::Object(meta));
    }

    fn to_observation_payload(&self, tool_name: &str) -> Value {
        let mut payload = json!({
            "tool": tool_name,
            "ok": self.ok,
            "data": self.data,
        });
        if !self.error.trim().is_empty() {
            if let Value::Object(ref mut map) = payload {
                map.insert("error".to_string(), Value::String(self.error.clone()));
            }
        }
        if self.sandbox {
            if let Value::Object(ref mut map) = payload {
                map.insert("sandbox".to_string(), Value::Bool(true));
            }
        }
        if let Some(meta) = &self.meta {
            if let Value::Object(ref mut map) = payload {
                if let Some(code) = meta.get("error_code").and_then(Value::as_str) {
                    let cleaned = code.trim();
                    if !cleaned.is_empty() {
                        map.insert("error_code".to_string(), Value::String(cleaned.to_string()));
                    }
                }
                if let Some(retryable) = meta.get("error_retryable").and_then(Value::as_bool) {
                    map.insert("retryable".to_string(), Value::Bool(retryable));
                }
                if let Some(preflight) = compact_public_preflight(meta) {
                    map.insert("preflight".to_string(), preflight);
                }
            }
        }
        payload
    }

    #[cfg(test)]
    pub(super) fn to_compact_payload(&self, tool_name: &str) -> Value {
        self.to_compact_payload_with_token_budget(tool_name, None)
    }

    pub(super) fn to_compact_payload_with_token_budget(
        &self,
        tool_name: &str,
        token_budget: Option<i64>,
    ) -> Value {
        let mut payload = self.to_observation_payload(tool_name);
        // Preserve pagination metadata before reducing the envelope.
        copy_continuation_fields(&mut payload, &self.data);
        if let Some(meta) = &self.meta {
            copy_continuation_fields(&mut payload, meta);
        }
        compact_observation_payload(&mut payload, tool_name);
        if payload.get("truncated").and_then(Value::as_bool) == Some(true) {
            if let Some(map) = payload.as_object_mut() {
                map.insert("recovery_hint".to_string(), json!(
                    "reread_current_range_with_smaller_limit_or_narrower_query; next_page_skips_omitted_content"
                ));
            }
        }
        strip_compact_payload_noise(&mut payload, tool_name);
        copy_saved_result_reference(&mut payload, self);
        if let Some(token_budget) = token_budget {
            // 写类结果不走 token 预算收缩：它必须完整到达模型，否则模型会把
            // 自己刚写的内容读成「被省略」，只能重读文件才能继续编辑。
            let canonical = crate::services::tools::resolve_tool_name(tool_name);
            if !is_complete_write_observation(&canonical, &self.data) {
                fit_observation_payload_to_token_budget(&mut payload, tool_name, token_budget);
            }
        }
        payload
    }

    pub(super) fn to_event_payload(&self, tool_name: &str) -> Value {
        let mut payload = json!({
            "tool": tool_name,
            "ok": self.ok,
            "data": self.data,
        });
        if !self.error.trim().is_empty() {
            if let Value::Object(ref mut map) = payload {
                map.insert("error".to_string(), Value::String(self.error.clone()));
            }
        }
        if self.sandbox {
            if let Value::Object(ref mut map) = payload {
                map.insert("sandbox".to_string(), Value::Bool(true));
            }
        }
        if let Some(meta) = &self.meta {
            if let Value::Object(ref mut map) = payload {
                map.insert("meta".to_string(), meta.clone());
                if let Some(code) = meta.get("error_code").and_then(Value::as_str) {
                    let cleaned = code.trim();
                    if !cleaned.is_empty() {
                        map.insert("error_code".to_string(), Value::String(cleaned.to_string()));
                    }
                }
                if let Some(retryable) = meta.get("error_retryable").and_then(Value::as_bool) {
                    map.insert("retryable".to_string(), Value::Bool(retryable));
                }
                if let Some(preflight) = compact_public_preflight(meta) {
                    map.insert("preflight".to_string(), preflight);
                }
            }
        }
        payload
    }
}

pub(super) fn observation_has_omissions(value: &Value, depth: usize) -> bool {
    if depth > 16 {
        return false;
    }
    match value {
        Value::Object(map) => {
            map.get("truncated").and_then(Value::as_bool) == Some(true)
                || map.get("__truncated").and_then(Value::as_bool) == Some(true)
                || ["omitted_items", "rows_omitted", "content_omitted_chars"]
                    .iter()
                    .any(|key| map.get(*key).and_then(Value::as_u64).is_some_and(|n| n > 0))
                || map
                    .values()
                    .any(|v| observation_has_omissions(v, depth + 1))
        }
        Value::Array(items) => items
            .iter()
            .any(|v| observation_has_omissions(v, depth + 1)),
        _ => false,
    }
}

fn valid_result_handle(value: &Value) -> Option<&str> {
    let handle = value.as_str()?;
    let id = handle.strip_prefix("tool-result:")?;
    (id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())).then_some(handle)
}

pub(super) fn saved_result_metadata(result: &ToolResultPayload) -> Option<Value> {
    let saved = result.meta.as_ref()?.get("saved_result")?;
    let handle = saved.get("handle").and_then(valid_result_handle)?;
    Some(json!({
        "handle": handle,
        "bytes": saved.get("bytes")?.as_u64()?,
        "expires_at": saved.get("expires_at")?.as_i64()?,
    }))
}

fn copy_saved_result_reference(payload: &mut Value, result: &ToolResultPayload) {
    let saved = result
        .meta
        .as_ref()
        .and_then(|meta| meta.get("saved_result"));
    let handle = saved
        .and_then(|v| v.get("handle"))
        .and_then(valid_result_handle)
        .or_else(|| {
            (result.data.get("result_read") == Some(&Value::Bool(true)))
                .then(|| {
                    result
                        .data
                        .get("result_handle")
                        .and_then(valid_result_handle)
                })
                .flatten()
        });
    let Some(handle) = handle else {
        if result
            .meta
            .as_ref()
            .and_then(|v| v.get("result_store_failed"))
            == Some(&Value::Bool(true))
        {
            payload["result_store_failed"] = json!(true);
            payload["recoverable"] = json!(false);
        }
        return;
    };
    let Some(map) = payload.as_object_mut() else {
        return;
    };
    map.insert("result_handle".to_string(), json!(handle));
    map.insert("recoverable".to_string(), Value::Bool(true));
    map.insert(
        "recovery_hint".to_string(),
        json!("read_file: path=result_handle; offset=0; limit=1024; query optional"),
    );
    if let Some(saved) = saved {
        for (source, target) in [
            ("bytes", "result_bytes"),
            ("expires_at", "result_expires_at"),
        ] {
            if let Some(value) = saved.get(source).filter(|v| v.is_u64() || v.is_i64()) {
                map.insert(target.to_string(), value.clone());
            }
        }
    } else if let Some(offset) = result.data.get("offset").and_then(Value::as_u64) {
        map.insert("offset".to_string(), json!(offset));
        map.insert("recovery_hint".to_string(), json!("read_file: path=result_handle; reread same offset with smaller limit if preview truncated"));
    }
}

pub(super) fn merge_tool_result_meta(meta: Option<Value>) -> Map<String, Value> {
    match meta {
        Some(Value::Object(map)) => map,
        Some(Value::Null) | None => Map::new(),
        Some(other) => {
            let mut map = Map::new();
            map.insert("value".to_string(), other);
            map
        }
    }
}

fn compact_public_preflight(meta: &Value) -> Option<Value> {
    let preflight = meta
        .as_object()
        .and_then(|meta| meta.get("preflight"))
        .and_then(Value::as_object)?;
    let mut compacted = Map::new();
    if let Some(status) = preflight.get("status").and_then(Value::as_str) {
        let cleaned = status.trim();
        if !cleaned.is_empty() {
            compacted.insert("status".to_string(), Value::String(cleaned.to_string()));
        }
    }
    if let Some(summary) = preflight.get("summary").and_then(Value::as_str) {
        let cleaned = summary.trim();
        if !cleaned.is_empty() {
            compacted.insert("summary".to_string(), Value::String(cleaned.to_string()));
        }
    }
    if let Some(changes) = preflight.get("changes").and_then(Value::as_array) {
        let changes = changes
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(|value| Value::String(value.to_string()))
            .collect::<Vec<_>>();
        if !changes.is_empty() {
            compacted.insert("changes".to_string(), Value::Array(changes));
        }
    }
    if compacted.is_empty() {
        return None;
    }
    Some(Value::Object(compacted))
}

fn compact_failure_observation_payload(map: &mut Map<String, Value>) -> bool {
    let ok = map.get("ok").and_then(Value::as_bool).unwrap_or(true);
    if ok {
        return false;
    }
    let raw_data = map.get("data").cloned().unwrap_or(Value::Null);
    // 超时类失败要把“结果是否已生效”的判断留给模型，`unknown` 和
    // `likely_applied` 都必须透传出去，否则模型会把已生效的动作再重跑一遍。
    let execution_outcome = raw_data
        .get("execution_outcome")
        .and_then(Value::as_str)
        .filter(|value| matches!(*value, "unknown" | "likely_applied"))
        .map(str::to_string);
    if let Some(outcome) = execution_outcome {
        map.insert("execution_outcome".to_string(), json!(outcome));
        map.insert("retryable".to_string(), Value::Bool(false));
        if let Some(code) = raw_data.pointer("/error_meta/code").and_then(Value::as_str) {
            map.insert(
                "error_code".to_string(),
                json!(code.chars().take(64).collect::<String>()),
            );
        }
    }
    let command_terminal = raw_data.as_object().map(|data| {
        ["status", "exit_code", "command_session_id", "interrupted"]
            .into_iter()
            .filter_map(|key| data.get(key).map(|value| (key.to_string(), value.clone())))
            .collect::<Map<String, Value>>()
    });
    let error = build_compact_failure_error_message(
        map.get("error").and_then(Value::as_str).unwrap_or(""),
        &raw_data,
    );
    map.remove("data");
    if let Some(terminal) = command_terminal {
        for (key, value) in terminal {
            map.insert(key, value);
        }
    }
    if let Some(progress) = raw_data
        .as_object()
        .filter(|data| data.contains_key("completed_steps") && data.contains_key("failed_step"))
    {
        let progress: Map<String, Value> = ["completed_steps", "failed_step", "results"]
            .into_iter()
            .filter_map(|key| progress.get(key).map(|v| (key.to_string(), v.clone())))
            .collect();
        map.insert("data".to_string(), Value::Object(progress));
    }
    map.remove("preflight");
    map.remove("duration_ms");
    map.remove("sandbox");
    map.remove("truncated");
    map.remove("observation_output_chars");
    map.remove("truncation_reasons");
    map.remove("continuation_required");
    map.remove("continuation_hint");
    if !error.is_empty() {
        map.insert("error".to_string(), Value::String(error));
    }
    true
}

fn build_compact_failure_error_message(error: &str, data: &Value) -> String {
    let mut fragments = Vec::new();
    push_compact_error_fragment(&mut fragments, error);
    if let Some(detail) = extract_compact_failure_detail(data) {
        push_compact_error_fragment(&mut fragments, &detail);
    }
    match data.get("execution_outcome").and_then(Value::as_str) {
        Some("unknown") => push_compact_error_fragment(
            &mut fragments,
            "Outcome unknown; verify side effects before retrying.",
        ),
        Some("likely_applied") => push_compact_error_fragment(
            &mut fragments,
            "Output was produced before the timeout, so the command did run; verify its side effects instead of rerunning it.",
        ),
        _ => {}
    }
    fragments.join(" ")
}

fn push_compact_error_fragment(fragments: &mut Vec<String>, candidate: &str) {
    let cleaned = candidate
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim()
        .to_string();
    if cleaned.is_empty() {
        return;
    }
    let normalized = normalize_error_fragment(&cleaned);
    if fragments
        .iter()
        .any(|existing| normalize_error_fragment(existing) == normalized)
    {
        return;
    }
    fragments.push(cleaned);
}

fn normalize_error_fragment(value: &str) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

fn extract_compact_failure_detail(data: &Value) -> Option<String> {
    let map = data.as_object()?;
    if let Some(preflight) = map.get("preflight").and_then(Value::as_object) {
        if let Some(message) = extract_preflight_diagnostic_message(preflight) {
            return Some(message);
        }
    }
    if let Some(detail) = extract_execute_command_failure_detail(map) {
        return Some(detail);
    }
    if let Some(detail) = map
        .get("results")
        .and_then(Value::as_array)
        .and_then(|rows| {
            rows.iter()
                .filter(|row| extract_exit_code(row).is_some_and(|code| code != 0))
                .filter_map(Value::as_object)
                .find_map(extract_execute_command_failure_detail)
        })
    {
        return Some(detail);
    }
    if let Some(message) = map
        .get("detail")
        .or_else(|| map.get("message"))
        .or_else(|| map.get("content"))
        .and_then(Value::as_str)
    {
        return Some(message.trim().to_string());
    }
    let meta = map.get("error_meta").and_then(Value::as_object)?;
    meta.get("hint")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToString::to_string)
}

fn extract_preflight_diagnostic_message(preflight: &Map<String, Value>) -> Option<String> {
    if let Some(items) = preflight.get("diagnostics").and_then(Value::as_array) {
        for item in items {
            if let Some(message) = extract_diagnostic_message(item) {
                return Some(message);
            }
        }
    }
    let diagnostics_jsonl = preflight.get("diagnostics_jsonl").and_then(Value::as_str)?;
    for line in diagnostics_jsonl.lines() {
        if let Ok(parsed) = serde_json::from_str::<Value>(line) {
            if let Some(message) = extract_diagnostic_message(&parsed) {
                return Some(message);
            }
        }
    }
    None
}

fn extract_diagnostic_message(value: &Value) -> Option<String> {
    let item = value.as_object()?;
    item.get("message")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|message| !message.is_empty())
        .map(ToString::to_string)
        .or_else(|| {
            item.get("hint")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|hint| !hint.is_empty())
                .map(ToString::to_string)
        })
}

fn extract_execute_command_failure_detail(map: &Map<String, Value>) -> Option<String> {
    // A failing command usually writes both streams (build and test tools put
    // diagnostics on stderr and the summary on stdout). Reporting only the
    // preferred stream forces the caller to re-run the command just to see the
    // other half, so keep a short excerpt of each non-empty stream.
    let mut details = Vec::new();
    for stream in ["stderr", "stdout"] {
        if let Some(detail) = summarize_command_failure_stream(map, stream) {
            details.push(detail);
        }
    }
    if details.is_empty() {
        return None;
    }
    Some(details.join("\n"))
}

/// 失败摘要至少保留的开头行数，以及触发「头 + 焦点窗口」的行数门槛。
const FAILURE_STREAM_HEAD_LINES: usize = 2;
const FAILURE_STREAM_FULL_LINES: usize = 6;
const FAILURE_STREAM_MAX_CHARS: usize = 320;

fn summarize_command_failure_stream(map: &Map<String, Value>, stream: &str) -> Option<String> {
    let output = map
        .get(stream)
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())?;
    let lines = output
        .lines()
        .map(str::trim_end)
        .filter(|line| !line.trim().is_empty())
        .collect::<Vec<_>>();
    if lines.is_empty() {
        return None;
    }
    let focus_index = lines
        .iter()
        .rposition(|line| {
            let trimmed = line.trim_start();
            trimmed.contains("Error:")
                || trimmed.contains("Exception:")
                || trimmed.contains("SyntaxError")
                || trimmed.contains("IndentationError")
                || trimmed.contains("NameError")
                || trimmed.contains("TypeError")
                || trimmed.contains("ValueError")
                || trimmed.contains("Traceback")
        })
        .unwrap_or(lines.len().saturating_sub(1));
    let start = focus_index.saturating_sub(2);
    let end = (focus_index + 1).min(lines.len().saturating_sub(1));
    let window = lines[start..=end]
        .iter()
        .map(|line| line.trim())
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" | ");
    // 只看焦点附近会让人以为前半截丢了：输出较长时补上开头两行，中间行数说清楚。
    let total = lines.len();
    let detail = if start > FAILURE_STREAM_HEAD_LINES && total > FAILURE_STREAM_FULL_LINES {
        let head = lines[..FAILURE_STREAM_HEAD_LINES]
            .iter()
            .map(|line| line.trim())
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>()
            .join(" | ");
        let omitted = start - FAILURE_STREAM_HEAD_LINES;
        let mut joined = head;
        joined.push_str(" | ...(");
        joined.push_str(&omitted.to_string());
        joined.push_str(" lines omitted)... | ");
        joined.push_str(&window);
        joined
    } else {
        window
    };
    let detail = if detail.chars().count() > FAILURE_STREAM_MAX_CHARS {
        let head = detail
            .chars()
            .take(FAILURE_STREAM_MAX_CHARS)
            .collect::<String>();
        format!("{head}...")
    } else {
        detail
    };
    Some(format!("{stream}: {detail}"))
}

// Character limits are only a last-resort circuit breaker for malformed or
// provider-owned payloads. Model input is governed by token budgets below.
/// Inline observation budget for one tool result. Larger results keep a head
/// and a tail and point at the stored carrier (`tool-result:` handle) instead of
/// riding along in every later request; 64K chars is roughly 16K tokens, close
/// to the spill-policy defaults used by comparable harnesses.
const OBSERVATION_MAX_CHARS: usize = 65_536;
const OBSERVATION_HEAD_CHARS: usize = 32_768;
const OBSERVATION_TAIL_CHARS: usize = 32_768;
const OBSERVATION_MAX_ARRAY_ITEMS: usize = 32;
/// A top-level listing is bounded by the number of direct children (normally
/// dozens), so keeping it inline is both cheap and avoids forcing a second
/// read through the result handle. Still bounded so a pathological directory
/// cannot put an unbounded array into the observation envelope.
const TOP_LEVEL_LIST_INLINE_MAX_ITEMS: usize = 256;
const OBSERVATION_ARRAY_HEAD_ITEMS: usize = 20;
const OBSERVATION_ARRAY_TAIL_ITEMS: usize = 8;
const OBSERVATION_TABLE_SAMPLE_ROWS: usize = 4;
// Search already applies an output budget at execution time. Keep enough hits
// and local context for the model to make an edit decision without replaying
// the same search, while bounding the second observation envelope.
const OBSERVATION_SEARCH_HIT_LIMIT: usize = 12;
/// mode=paths 只回文件清单，条数上限按可直接行动的文件数给足。
const OBSERVATION_SEARCH_PATH_LIMIT: usize = 40;
const OBSERVATION_SEARCH_CONTENT_HEAD_CHARS: usize = 360;
const OBSERVATION_SEARCH_CONTEXT_LINE_LIMIT: usize = 2;
/// 调用方用 `context_matches` 把上下文集中到前几个命中时，单个命中可以带整段
/// 代码。只有少数命中带上下文，总量仍然是有限的；反之不给名额就把每个命中都
/// 撑到 40 行，才会真的爆掉观察包。上限与搜索侧 `MAX_CONTEXT_LINES` 对齐，避免
/// 「工具给了 80 行、观察层只留 40 行」这种没有提示的静默丢失。
const OBSERVATION_SEARCH_FOCUS_CONTEXT_LINE_LIMIT: usize = 80;
const OBSERVATION_SEARCH_CONTEXT_LINE_CHARS: usize = 220;
// A tool observation that fits in a couple of hundred tokens is usually a
// clipped one: the model then pays a second round-trip to reread the same
// thing. Keep the floor high enough that ordinary results arrive whole; the
// real ceiling is still the turn budget below.
pub(super) const OBSERVATION_MIN_TOKEN_BUDGET: i64 = 512;
const OBSERVATION_STATUS_TOKEN_BUDGET: i64 = 768;
/// 写文件结果带回执与 60 行 unified diff，比纯状态结果需要更多余地。
const OBSERVATION_WRITE_TOKEN_BUDGET: i64 = 2_000;
const OBSERVATION_LIST_TOKEN_BUDGET: i64 = 3_000;
const OBSERVATION_COMMAND_TOKEN_BUDGET: i64 = 6_000;
const OBSERVATION_DOCUMENT_TOKEN_BUDGET: i64 = 8_000;
// A skill load promises SKILL.md plus its resource index (up to 48 KiB on the
// first page, 64 KiB hard cap), so its observation budget must be able to carry
// that whole payload. Otherwise the one-call load would be clipped here and
// force the model back into a cursor round-trip.
const OBSERVATION_SKILL_TOKEN_BUDGET: i64 = 16_000;
const OBSERVATION_DEFAULT_TOKEN_BUDGET: i64 = 6_000;
// Packaged MCP calls are provider-owned and may contain arbitrary JSON or
// base64 content blocks. Keep their model projection small before the generic
// observation budget runs; audit/event payloads still retain the raw result.
const MCP_RESULT_MAX_CHARS: usize = 12_000;
const MCP_RESULT_MAX_STRING_CHARS: usize = 1_200;
const MCP_RESULT_MAX_OBJECT_FIELDS: usize = 24;
const MCP_RESULT_MAX_ARRAY_ITEMS: usize = 12;
const MCP_RESULT_MAX_DEPTH: usize = 4;
const MCP_RESULT_MAX_CONTENT_BLOCKS: usize = 8;
const MCP_RESULT_MAX_TEXT_CHARS: usize = 4_000;
// Content target for one turn's tool observations. It must be able to host the
// largest single-tool promise (a skill load: 16k tokens), otherwise the target
// would clip a payload the tool itself already agreed to return.
pub(super) const OBSERVATION_TURN_TARGET_TOKENS: i64 = 24_000;
pub(super) const OBSERVATION_TURN_MAX_TOKENS: i64 = 32_000;
const OBSERVATION_READ_FILE_LIMIT: usize = 8;
// Keep list-like/browser observations small even when a provider returns an
// unbounded page. The complete provider payload remains in the event stream;
// these limits apply only to the model-facing projection.
const OBSERVATION_BROWSER_TABS_LIMIT: usize = 12;
const OBSERVATION_BROWSER_REFS_LIMIT: usize = 32;
const OBSERVATION_BROWSER_TEXT_CHARS: usize = 12_000;
const OBSERVATION_BROWSER_EVALUATE_CHARS: usize = 4_000;
const OBSERVATION_SCHEDULE_JOBS_LIMIT: usize = 20;
const OBSERVATION_MEMORY_ITEMS_LIMIT: usize = 20;
const OBSERVATION_MEMORY_CONTENT_CHARS: usize = 4_000;
const OBSERVATION_MEMORY_TEXT_CHARS: usize = 512;
const READ_OUTPUT_TRUNCATION_PREFIX: &str = "...(truncated read output, omitted ";
const READ_OUTPUT_TRUNCATION_SUFFIX: &str = " bytes)...";
pub(super) const TRUNCATION_CONTINUATION_HINT: &str =
    "result_truncated_continue_with_pagination_or_narrower_query";
const CONTINUATION_SIGNAL_KEYS: [&str; 10] = [
    "query_handle",
    "next_cursor",
    "cursor",
    "next_page_token",
    "page_token",
    "continuation_token",
    "next_token",
    "next_url",
    "next_offset",
    "resume_token",
];
const CONTINUATION_NESTED_KEYS: [&str; 7] = [
    "meta",
    "data",
    "result",
    "output",
    "payload",
    "structured_content",
    "pagination",
];

/// 写类工具的结果不参与观察层压缩：回执与完整 diff 是模型下一步编辑的依据，
/// 截断或折叠都会让它把文件重新读一遍。
///
/// 「文本编辑」还兼作读取（`command=view` 返回带行号的文件内容）。那种结果是
/// 纯读，必须继续受观察层预算约束，否则一次 view 就能把整份文件灌进上下文；
/// 所以只有带写类回执字段的结果才算完整观察。
pub(super) fn is_complete_write_observation(canonical: &str, data: &Value) -> bool {
    match canonical {
        "写入文件" | "write_file" => true,
        "文本编辑" => is_text_edit_write_result(data),
        _ => false,
    }
}

fn is_text_edit_write_result(data: &Value) -> bool {
    let Some(map) = model_tool_result_data_map(data) else {
        return false;
    };
    // `command=view` 只回 content，是读结果，走通用观察预算。
    if map.contains_key("content") {
        return false;
    }
    [
        "unified_diff",
        "receipt",
        "sha256",
        "changed_files",
        "bytes",
    ]
    .iter()
    .any(|key| map.contains_key(*key))
}

pub(super) fn default_observation_token_budget(tool_name: &str) -> i64 {
    let canonical = crate::services::tools::resolve_tool_name(tool_name);
    match canonical.as_str() {
        // Browser action is selected at runtime from the structured response.
        // Use the document cap as the safe default before that response exists.
        "browser" => OBSERVATION_DOCUMENT_TOKEN_BUDGET,
        "写入文件" | "write_file" => OBSERVATION_WRITE_TOKEN_BUDGET,
        "apply_patch" | "应用补丁" => OBSERVATION_STATUS_TOKEN_BUDGET,
        // `command=view` shares the edit tool but returns line-numbered file
        // content; give it the same room as a document read.
        "编辑" | "文本编辑" => OBSERVATION_DOCUMENT_TOKEN_BUDGET,
        "列出文件" | "list_files" | "文件名匹配" | "glob" | "搜索内容" | "search_content" => {
            OBSERVATION_LIST_TOKEN_BUDGET
        }
        "执行命令" | "execute_command" => OBSERVATION_COMMAND_TOKEN_BUDGET,
        "读取文件" | "read_file" => OBSERVATION_DOCUMENT_TOKEN_BUDGET,
        "技能调用" | "skill_call" | "skill_get" => OBSERVATION_SKILL_TOKEN_BUDGET,
        _ => OBSERVATION_DEFAULT_TOKEN_BUDGET,
    }
}

pub(super) fn observation_token_count(value: &Value) -> i64 {
    serialized_token_count(value)
}

// Match approx_token_count (UTF-8 bytes / 4), counting JSON escaping and keys
// without allocating another copy of the serialized envelope.
fn serialized_token_count(value: &impl serde::Serialize) -> i64 {
    #[derive(Default)]
    struct ByteCounter(usize);
    impl std::io::Write for ByteCounter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 = self.0.saturating_add(bytes.len());
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut counter = ByteCounter::default();
    let _ = serde_json::to_writer(&mut counter, value);
    i64::try_from(counter.0.saturating_add(3) / 4).unwrap_or(i64::MAX)
}

/// Keep a complete model-observation envelope inside its allotted token
/// estimate. Preserve a runtime-minted carrier reference when available;
/// otherwise recovery requires rereading the current range or narrowing the
/// query. Native next-page cursors never recover omitted current-page entries.
fn fit_observation_payload_to_token_budget(
    payload: &mut Value,
    tool_name: &str,
    token_budget: i64,
) {
    // An explicit budget is a caller contract: compaction deliberately shrinks
    // observations far below the per-result floor. Keep only a hard floor of
    // one token so the envelope is never erased.
    let token_budget = token_budget.max(1);
    let original_tokens = observation_token_count(payload);
    if original_tokens <= token_budget {
        return;
    }
    let Some(map) = payload.as_object_mut() else {
        return;
    };

    let raw_data = map.remove("data").unwrap_or(Value::Null);
    let serialized_data = serde_json::to_string(&raw_data).unwrap_or_else(|_| raw_data.to_string());
    // Preserve opaque continuation values and their original field names.
    // They describe the producer's next page, not recovery of this preview.
    let controls = raw_data.as_object();
    for key in CONTINUATION_SIGNAL_KEYS.iter().copied().chain([
        "exit_code",
        "returncode",
        "session_id",
        "command_session_id",
        "path",
        "truncation_scope",
        "recoverable",
    ]) {
        if let Some(value) = controls.and_then(|data| data.get(key)) {
            map.entry(key.to_string()).or_insert_with(|| value.clone());
        }
    }
    map.remove("continuation_required");
    map.remove("continuation_hint");
    map.remove("observation_output_chars");
    map.insert("truncated".to_string(), Value::Bool(true));
    map.insert("observation_token_budget".to_string(), json!(token_budget));
    map.insert(
        "original_observation_tokens".to_string(),
        json!(original_tokens),
    );
    let reasons = map.entry("truncation_reasons").or_insert_with(|| json!([]));
    if let Some(reasons) = reasons.as_array_mut() {
        if !reasons.iter().any(|value| value == "token_budget") {
            reasons.push(json!("token_budget"));
        }
    }
    if !map.contains_key("result_handle") {
        map.insert(
            "recovery_hint".to_string(),
            json!("reread_current_range_with_smaller_limit_or_narrower_query; next_page_skips_omitted_content"),
        );
    }

    let mut wrapper = Map::new();
    wrapper.insert("truncated".to_string(), Value::Bool(true));
    wrapper.insert("original_bytes".to_string(), json!(serialized_data.len()));
    wrapper.insert("omitted_bytes".to_string(), json!(serialized_data.len()));
    wrapper.insert("preview".to_string(), Value::String(String::new()));
    map.insert("data".to_string(), Value::Object(wrapper));

    // Untrusted error text and optional metadata also consume the envelope.
    // Do not let an oversized opaque cursor force us to corrupt it or lose the
    // error status: omit the cursor as a whole and explicitly report that fact.
    if serialized_token_count(map) > token_budget {
        let mut continuation_omitted = false;
        for key in CONTINUATION_SIGNAL_KEYS
            .iter()
            .copied()
            .chain(["pagination"])
        {
            continuation_omitted |= map.remove(key).is_some();
        }
        for key in [
            "preflight",
            "path",
            "sandbox",
            "session_id",
            "command_session_id",
        ] {
            map.remove(key);
        }
        if continuation_omitted {
            map.insert("continuation_omitted".to_string(), Value::Bool(true));
        }
    }
    if serialized_token_count(map) > token_budget {
        // Keep status and an error preview even for malformed provider fields.
        let ok = map.get("ok").and_then(Value::as_bool).unwrap_or(false);
        let error = map
            .remove("error")
            .and_then(|value| value.as_str().map(str::to_owned));
        let continuation_omitted = map.contains_key("continuation_omitted");
        let transport_truncated = map.get("recoverable") == Some(&Value::Bool(false));
        let error_code = map
            .remove("error_code")
            .filter(|value| value.is_string() && serialized_token_count(value) <= 32);
        let retryable = map.get("retryable").and_then(Value::as_bool);
        let recovery = take_recovery_fields(map);
        let (tool, _) = truncate_utf8_head_tail_to_bytes(tool_name, 64, "...");
        *map = Map::from_iter([
            ("tool".to_string(), Value::String(tool)),
            ("ok".to_string(), Value::Bool(ok)),
            ("truncated".to_string(), Value::Bool(true)),
            (
                "data".to_string(),
                json!({"preview": "", "omitted_bytes": serialized_data.len()}),
            ),
            (
                "recovery_hint".to_string(),
                json!("reread_with_smaller_limit"),
            ),
        ]);
        map.extend(recovery);
        if continuation_omitted {
            map.insert("continuation_omitted".to_string(), Value::Bool(true));
        }
        if transport_truncated {
            map.insert("recoverable".to_string(), Value::Bool(false));
        }
        if let Some(code) = error_code {
            map.insert("error_code".to_string(), code);
        }
        if let Some(retryable) = retryable {
            map.insert("retryable".to_string(), Value::Bool(retryable));
        }
        if !ok {
            let source = error.as_deref().unwrap_or("tool_failed");
            fit_error_preview(map, source, token_budget);
        }
    }

    // JSON escaping means a raw-byte allowance is not itself a token
    // allowance. Find the largest preview whose *serialised envelope* fits.
    let mut low = 0_usize;
    let mut high = serialized_data.len().min(
        usize::try_from(token_budget)
            .unwrap_or(usize::MAX)
            .saturating_mul(4),
    );
    while low < high {
        let middle = low + (high - low + 1) / 2;
        set_observation_preview(map, &serialized_data, middle);
        if serialized_token_count(map) <= token_budget {
            low = middle;
        } else {
            high = middle.saturating_sub(1);
        }
    }
    set_observation_preview(map, &serialized_data, low);

    // The envelope metadata itself is deliberately small. If a malformed tool
    // name or provider field still makes it exceed the budget, drop optional
    // detail before falling back to a minimal actionable result.
    if serialized_token_count(map) > token_budget {
        let ok = map.get("ok").cloned().unwrap_or(Value::Bool(false));
        let recoverable = map.get("recoverable").and_then(Value::as_bool);
        let continuation_omitted = map.get("continuation_omitted").and_then(Value::as_bool);
        let recovery = take_recovery_fields(map);
        *map = Map::from_iter([
            ("ok".to_string(), ok),
            ("truncated".to_string(), Value::Bool(true)),
        ]);
        map.extend(recovery);
        if let Some(recoverable) = recoverable {
            map.insert("recoverable".to_string(), Value::Bool(recoverable));
        }
        if let Some(omitted) = continuation_omitted {
            map.insert("continuation_omitted".to_string(), Value::Bool(omitted));
        }
        if map.get("ok") == Some(&Value::Bool(false)) {
            map.insert("error".to_string(), json!("tool_failed; details_omitted"));
        }
    }
}

fn take_recovery_fields(map: &mut Map<String, Value>) -> Map<String, Value> {
    [
        "result_handle",
        "recoverable",
        "recovery_hint",
        "result_bytes",
        "result_expires_at",
        "offset",
        "result_store_failed",
    ]
    .into_iter()
    .filter_map(|key| map.remove(key).map(|v| (key.to_string(), v)))
    .collect()
}

fn fit_error_preview(map: &mut Map<String, Value>, source: &str, token_budget: i64) {
    let mut low = 0;
    let mut high = source.len().min(token_budget.max(0) as usize * 4);
    while low < high {
        let middle = low + (high - low + 1) / 2;
        let (preview, _) = truncate_utf8_head_tail_to_bytes(source, middle, "...");
        map.insert("error".to_string(), Value::String(preview));
        if serialized_token_count(map) <= token_budget {
            low = middle;
        } else {
            high = middle - 1;
        }
    }
    let (preview, _) = truncate_utf8_head_tail_to_bytes(source, low, "...");
    map.insert("error".to_string(), Value::String(preview));
}

fn set_observation_preview(map: &mut Map<String, Value>, source: &str, preview_bytes: usize) {
    let (preview, omitted_bytes) =
        truncate_utf8_head_tail_to_bytes(source, preview_bytes, TOOL_RESULT_TRUNCATION_MARKER);
    let Some(wrapper) = map.get_mut("data").and_then(Value::as_object_mut) else {
        return;
    };
    wrapper.insert("preview".to_string(), Value::String(preview));
    wrapper.insert("omitted_bytes".to_string(), json!(omitted_bytes));
}

fn truncate_utf8_head_tail_to_bytes(
    value: &str,
    max_preview_bytes: usize,
    marker: &str,
) -> (String, usize) {
    if value.len() <= max_preview_bytes {
        return (value.to_string(), 0);
    }
    if max_preview_bytes <= marker.len() {
        return (String::new(), value.len());
    }
    let visible = max_preview_bytes.saturating_sub(marker.len());
    let target_head = visible / 2;
    let target_tail = visible.saturating_sub(target_head);
    let head_end = floor_char_boundary(value, target_head);
    let tail_start = ceil_tail_char_boundary(value, target_tail);
    let omitted_bytes = tail_start.saturating_sub(head_end);
    let mut preview = String::with_capacity(head_end + marker.len() + value.len() - tail_start);
    preview.push_str(&value[..head_end]);
    preview.push_str(marker);
    preview.push_str(&value[tail_start..]);
    (preview, omitted_bytes)
}

fn floor_char_boundary(value: &str, target: usize) -> usize {
    let mut index = target.min(value.len());
    while index > 0 && !value.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn ceil_tail_char_boundary(value: &str, target_tail: usize) -> usize {
    let mut index = value.len().saturating_sub(target_tail.min(value.len()));
    while index < value.len() && !value.is_char_boundary(index) {
        index += 1;
    }
    index
}

fn value_has_continuation_signal(value: &Value, depth: usize) -> bool {
    if depth > 4 {
        return false;
    }
    match value {
        Value::Object(map) => {
            if map.get("continuation_required").and_then(Value::as_bool) == Some(true)
                || map.get("has_more").and_then(Value::as_bool) == Some(true)
            {
                return true;
            }
            if CONTINUATION_SIGNAL_KEYS
                .iter()
                .any(|key| map.get(*key).is_some_and(is_non_empty_continuation_value))
            {
                return true;
            }
            CONTINUATION_NESTED_KEYS.iter().any(|key| {
                map.get(*key)
                    .is_some_and(|nested| value_has_continuation_signal(nested, depth + 1))
            })
        }
        Value::Array(items) => items
            .iter()
            .take(6)
            .any(|item| value_has_continuation_signal(item, depth + 1)),
        _ => false,
    }
}

fn is_non_empty_continuation_value(value: &Value) -> bool {
    match value {
        Value::String(text) => !text.trim().is_empty(),
        Value::Number(_) => true,
        Value::Bool(flag) => *flag,
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
        Value::Null => false,
    }
}

fn map_has_continuation_signal(map: &Map<String, Value>) -> bool {
    if map.get("continuation_required").and_then(Value::as_bool) == Some(true)
        || map.get("has_more").and_then(Value::as_bool) == Some(true)
    {
        return true;
    }
    CONTINUATION_SIGNAL_KEYS
        .iter()
        .any(|key| map.get(*key).is_some_and(is_non_empty_continuation_value))
}

fn looks_like_read_file_payload(data: &Value) -> bool {
    let Some(meta) = data.get("meta").and_then(Value::as_object) else {
        return false;
    };
    data.get("content").and_then(Value::as_str).is_some()
        && meta.get("files").and_then(Value::as_array).is_some()
        && meta.get("read").and_then(Value::as_object).is_some()
}

pub(super) fn supports_tool_result_continuation(data: &Value, meta: Option<&Value>) -> bool {
    value_has_continuation_signal(data, 0)
        || meta.is_some_and(|value| value_has_continuation_signal(value, 0))
        || looks_like_read_file_payload(data)
}

fn compact_observation_payload(payload: &mut Value, tool_name: &str) {
    let Some(map) = payload.as_object_mut() else {
        return;
    };
    // Result reads already enforce a byte page. Preserve that page and its
    // source offset; a smaller observation budget can request the same offset.
    if map.get("data").and_then(|d| d.get("result_read")) == Some(&Value::Bool(true)) {
        return;
    }
    // A transport preview describes information already lost upstream; normal
    // success projections must not erase that state or its remaining preview.
    if map
        .get("data")
        .and_then(|data| data.get("truncation_scope"))
        .and_then(Value::as_str)
        == Some("transport_safety")
    {
        map.insert("truncated".to_string(), Value::Bool(true));
        return;
    }
    let canonical = crate::services::tools::resolve_tool_name(tool_name);
    // 写类结果就是模型刚写下的内容：回执加完整 diff。压缩它等于让模型记不清
    // 自己写过什么，下一步 edit 只能把文件重读一遍；所以这类观察不做头尾截断、
    // 数组取样或字符预算收缩，原样交给模型。`command=view` 是读结果，不在此列。
    let write_observation_complete =
        is_complete_write_observation(&canonical, map.get("data").unwrap_or(&Value::Null));
    // top-level listing must also bypass the generic array sampler below,
    // otherwise the enlarged projection is cut back down to 32 entries.
    let top_level_listing = matches!(canonical.as_str(), "列出文件" | "list_files")
        && map
            .get("data")
            .and_then(model_tool_result_data_map)
            .and_then(|data| data.get("top_level_only"))
            .and_then(Value::as_bool)
            == Some(true);
    // 搜索指名了上下文名额（context_matches>0）时，带上下文的那几处会输出整段
    // 代码；通用数组取样会把 40 行的 before/after 再砍成 20+8 并在中间塞占位对象，
    // 等于把「一次调用看清实现」又退化成两次往返。名额本身已经限制了总量，这里
    // 只需要把取样阈值提到单命中上下文上限。
    let focused_search_context = matches!(canonical.as_str(), "搜索内容" | "search_content")
        && map
            .get("data")
            .and_then(model_tool_result_data_map)
            .and_then(|data| data.get("context_match_limit"))
            .and_then(Value::as_u64)
            .unwrap_or(0)
            > 0;
    let array_limit = if top_level_listing {
        TOP_LEVEL_LIST_INLINE_MAX_ITEMS
    } else if focused_search_context {
        OBSERVATION_SEARCH_FOCUS_CONTEXT_LINE_LIMIT
    } else {
        OBSERVATION_MAX_ARRAY_ITEMS
    };
    let projected_success = compact_success_observation_payload(map, canonical.as_str());
    // The MCP projection deliberately keeps a small identity envelope around
    // the remote result. Generic structured-content extraction would replace
    // that envelope with `structured_content` and drop the server/tool
    // identity needed for the next call, so leave the bounded projection in
    // place and let the later token-budget pass trim it if necessary.
    if projected_success && canonical.ends_with("@__mcp_pack__") {
        return;
    }
    let keep_path_in_data = matches!(canonical.as_str(), "写入文件" | "write_file");
    if !projected_success
        && matches!(
            canonical.as_str(),
            "apply_patch" | "应用补丁" | "编辑" | "文本编辑" | "写入文件" | "write_file"
        )
    {
        let maybe_compacted = map
            .get("data")
            .and_then(Value::as_object)
            .and_then(compact_apply_patch_observation_data);
        if let Some(mut compacted_data) = maybe_compacted {
            let observation_truncated = truncate_observation_data(
                &mut compacted_data,
                OBSERVATION_HEAD_CHARS,
                OBSERVATION_TAIL_CHARS,
                TOOL_RESULT_TRUNCATION_MARKER,
                array_limit,
            );
            let observation_output_chars = estimate_tool_result_chars(&compacted_data);
            map.insert("data".to_string(), compacted_data);
            map.remove("meta");
            if observation_truncated {
                map.insert("truncated".to_string(), Value::Bool(true));
                map.insert(
                    "observation_output_chars".to_string(),
                    json!(observation_output_chars),
                );
            }
            return;
        }
    }
    if compact_failure_observation_payload(map) {
        return;
    }
    let Some(raw_data) = map.remove("data") else {
        return;
    };
    // Projection may intentionally drop provider-specific fields. Preserve a
    // continuation signal copied onto the envelope before projection so a
    // large browser/skill result still tells the model how to continue.
    let skill_read_truncated =
        matches!(canonical.as_str(), "技能调用" | "skill_call" | "skill_get")
            && raw_data.get("truncated").and_then(Value::as_bool) == Some(true);
    let continuation_supported = supports_tool_result_continuation(&raw_data, None)
        || map_has_continuation_signal(map)
        || skill_read_truncated;
    let mut compacted_data = extract_observation_data(&raw_data, canonical.as_str());
    compact_tabular_observation_data(&mut compacted_data);
    compact_command_observation_rows(&mut compacted_data, canonical.as_str());
    copy_continuation_fields(&mut compacted_data, &raw_data);
    if let Some(compacted_map) = compacted_data.as_object_mut() {
        fit_read_file_content_to_observation_budget(compacted_map);
    }
    let mut observation_truncated = if write_observation_complete {
        false
    } else {
        truncate_observation_data(
            &mut compacted_data,
            OBSERVATION_HEAD_CHARS,
            OBSERVATION_TAIL_CHARS,
            TOOL_RESULT_TRUNCATION_MARKER,
            array_limit,
        )
    };
    let mut truncation_reasons = if observation_truncated {
        collect_truncation_reasons_from_value(&compacted_data, TOOL_RESULT_TRUNCATION_MARKER)
    } else {
        Vec::new()
    };
    let chars_before_compact = estimate_tool_result_chars(&compacted_data);
    if chars_before_compact > OBSERVATION_MAX_CHARS && !write_observation_complete {
        append_truncation_reason(&mut truncation_reasons, "char_budget");
        compacted_data = compact_large_tool_result_data(
            &compacted_data,
            chars_before_compact,
            OBSERVATION_HEAD_CHARS,
            OBSERVATION_TAIL_CHARS,
            TOOL_RESULT_TRUNCATION_MARKER,
            continuation_supported,
            &truncation_reasons,
        );
        observation_truncated = true;
    }
    let observation_output_chars = estimate_tool_result_chars(&compacted_data);
    // A semantic projection can already have bounded a provider-owned field
    // (for example browser text or a list). Preserve that state on the outer
    // observation envelope so the model does not mistake the preview for a
    // complete result.
    let data_truncated = compacted_data.get("truncated").and_then(Value::as_bool) == Some(true);
    let data_continuation_required = compacted_data
        .get("continuation_required")
        .and_then(Value::as_bool)
        == Some(true)
        || (data_truncated && continuation_supported);
    let data_continuation_hint = compacted_data
        .get("continuation_hint")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToString::to_string);
    map.insert("data".to_string(), compacted_data);
    if data_truncated {
        map.insert("truncated".to_string(), Value::Bool(true));
    }
    if observation_truncated {
        map.insert("truncated".to_string(), Value::Bool(true));
        map.insert(
            "observation_output_chars".to_string(),
            json!(observation_output_chars),
        );
        if !truncation_reasons.is_empty() {
            map.insert(
                "truncation_reasons".to_string(),
                Value::Array(
                    truncation_reasons
                        .iter()
                        .cloned()
                        .map(Value::String)
                        .collect(),
                ),
            );
        }
        if continuation_supported {
            map.insert("continuation_required".to_string(), Value::Bool(true));
            map.insert(
                "continuation_hint".to_string(),
                Value::String(TRUNCATION_CONTINUATION_HINT.to_string()),
            );
        }
    }
    if data_continuation_required {
        map.insert("continuation_required".to_string(), Value::Bool(true));
        map.insert(
            "continuation_hint".to_string(),
            Value::String(
                data_continuation_hint.unwrap_or_else(|| TRUNCATION_CONTINUATION_HINT.to_string()),
            ),
        );
    }
    map.remove("meta");
    if keep_path_in_data {
        restore_compact_observation_path(map, &raw_data);
    }
}

/// Project successful built-in results into the smallest shape needed for the
/// next model action. `to_event_payload` deliberately bypasses this function,
/// so the audit/event stream keeps the provider result intact.
///
/// This runs before generic extraction and truncation. Semantic projection is
/// both less expensive and safer than serialising an implementation envelope
/// and then slicing it by character count.
fn compact_success_observation_payload(map: &mut Map<String, Value>, tool_name: &str) -> bool {
    if map.get("ok").and_then(Value::as_bool) != Some(true) {
        return false;
    }
    let Some(data) = map.get("data") else {
        return false;
    };
    let Some(compacted_data) = project_success_observation_data(tool_name, data) else {
        return false;
    };
    map.insert("data".to_string(), compacted_data);
    map.remove("error");
    map.remove("sandbox");
    map.remove("retryable");
    map.remove("preflight");
    map.remove("meta");
    true
}

fn project_success_observation_data(tool_name: &str, data: &Value) -> Option<Value> {
    match tool_name {
        "browser" => project_browser_action(data),
        "问询面板" | "question_panel" => project_question_panel_success(data),
        name if name.ends_with("@__mcp_pack__") => project_mcp_pack_success(data),
        "定时任务" | "schedule_task" => project_schedule_task_success(data),
        "记忆管理" | "memory_manager" | "memory_manage" => project_memory_manager_success(data),
        "goal" => project_goal_success(data),
        "桌面控制" | "desktop_control" => project_desktop_control(data),
        "手机控制" | "phone_control" => project_phone_control(data),
        "安卓屏幕" | "android_screen" => project_android_screen(data),
        "安卓通知" | "android_notifications" => project_android_notifications(data),
        "执行命令" | "execute_command" => project_command_success(data),
        "命令会话" | "command_session" => project_command_session_success(data),
        "读取文件" | "read_file" => project_read_file_success(data),
        "搜索内容" | "search_content" => project_search_content_success(data),
        "网页抓取" | "web_fetch" => project_web_fetch_success(data),
        "读图工具" | "read_image" | "view_image" => project_read_image_success(data),
        "子智能体控制" | "subagent_control" => project_subagent_control_success(data),
        "写入文件" | "write_file" | "apply_patch" | "应用补丁" | "编辑" | "文本编辑" => {
            project_file_write_success(data)
        }
        "列出文件" | "list_files" => project_list_files_success(data),
        "文件名匹配" | "glob" => project_glob_success(data),
        _ => None,
    }
}

fn project_goal_success(data: &Value) -> Option<Value> {
    // Goal-round wrap-up instructions are consumed from the original result
    // by the scheduler. They remain in events, but repeating them alongside
    // the same follow-up message spends context without changing the model's
    // next tool action.
    Some(json!({"goal": data.as_object()?.get("goal")?}))
}

fn project_schedule_task_success(data: &Value) -> Option<Value> {
    let outer = data.as_object()?;
    let map = model_tool_result_data_map(data)?;
    let mut output = pick_non_empty_fields(
        map,
        &[
            "action",
            "removed",
            "queued",
            "deduped",
            "running",
            "resolved_session_id",
            "delivery_session_id",
            "last_status",
            "last_error",
            "reason",
        ],
    );
    if !output.contains_key("action") {
        copy_field_value(&mut output, "action", outer.get("action"));
    }
    if let Some(job) = map.get("job") {
        output.insert("job".to_string(), compact_schedule_job(job));
    }
    if let Some(jobs) = map.get("jobs").and_then(Value::as_array) {
        let omitted = jobs.len().saturating_sub(OBSERVATION_SCHEDULE_JOBS_LIMIT);
        let mut compacted_jobs = jobs
            .iter()
            .take(OBSERVATION_SCHEDULE_JOBS_LIMIT)
            .map(compact_schedule_job)
            .collect::<Vec<_>>();
        if omitted > 0 {
            compacted_jobs.push(build_omitted_items_marker(omitted));
        }
        output.insert("jobs".to_string(), Value::Array(compacted_jobs));
        if omitted > 0 {
            output.insert("truncated".to_string(), Value::Bool(true));
            output.insert("omitted_jobs".to_string(), json!(omitted));
        }
    }
    if let Some(counts) = map.get("user_jobs").and_then(Value::as_object) {
        output.insert(
            "user_jobs".to_string(),
            Value::Object(pick_non_empty_fields(
                counts,
                &["total", "enabled", "running", "next_run_at_text"],
            )),
        );
    }
    Some(Value::Object(output))
}

fn compact_schedule_job(job: &Value) -> Value {
    let map = job.as_object();
    let mut output = Map::new();
    for key in [
        "job_id",
        "name",
        "enabled",
        "running",
        "last_status",
        // Routing and self-deletion are the two fields the model needs to
        // reason about a job's behaviour after creation; both are tiny.
        "session_target",
        "delete_after_run",
    ] {
        if let Some(value) = map
            .and_then(|m| m.get(key))
            .filter(|value| !value.is_null())
        {
            output.insert(key.to_string(), compact_schedule_value(value, 512));
        }
    }
    if let Some(value) = map
        .and_then(|m| m.get("last_error"))
        .filter(|value| !value.is_null())
    {
        output.insert(
            "last_error".to_string(),
            compact_schedule_value(value, 1024),
        );
    }
    if let Some(value) = map
        .and_then(|m| m.get("schedule"))
        .filter(|value| !value.is_null())
    {
        output.insert("schedule".to_string(), value.clone());
    }
    if let Some(value) = map
        .and_then(|m| m.get("next_run_at_text").or_else(|| m.get("next_run_at")))
        .filter(|value| !value.is_null())
    {
        output.insert("next_run_at".to_string(), value.clone());
    }
    Value::Object(output)
}

fn compact_schedule_value(value: &Value, max_chars: usize) -> Value {
    match value {
        Value::String(text) => {
            let (text, omitted) = truncate_text_head(text, max_chars);
            if omitted == 0 {
                Value::String(text)
            } else {
                json!({"value": text, "truncated": true, "omitted_chars": omitted})
            }
        }
        _ => value.clone(),
    }
}

/// A question panel is rendered from the dedicated event and persisted panel
/// metadata. The model only needs a hand-off marker because the turn stops as
/// soon as this tool succeeds; echoing all labels and descriptions back into
/// the next context window wastes tokens and can confuse follow-up planning.
fn project_question_panel_success(data: &Value) -> Option<Value> {
    let map = model_tool_result_data_map(data)?;
    let count = map
        .get("questions")
        .and_then(Value::as_array)
        .map(|items| items.len());
    let mut output = Map::new();
    output.insert("waiting_for_input".to_string(), Value::Bool(true));
    if let Some(count) = count {
        output.insert("question_count".to_string(), json!(count));
    }
    Some(Value::Object(output))
}

fn project_memory_manager_success(data: &Value) -> Option<Value> {
    let outer = data.as_object()?;
    let map = model_tool_result_data_map(data)?;
    let mut output = pick_non_empty_fields(
        map,
        &[
            "action",
            "memory_id",
            "saved",
            "updated",
            "deleted",
            "query",
            "count",
        ],
    );
    if !output.contains_key("action") {
        copy_field_value(&mut output, "action", outer.get("action"));
    }
    if let Some(item) = map.get("item") {
        output.insert("item".to_string(), compact_memory_item(item));
    }
    if let Some(items) = map.get("items").and_then(Value::as_array) {
        let omitted = items.len().saturating_sub(OBSERVATION_MEMORY_ITEMS_LIMIT);
        let mut compacted_items = items
            .iter()
            .take(OBSERVATION_MEMORY_ITEMS_LIMIT)
            .map(compact_memory_item)
            .collect::<Vec<_>>();
        if omitted > 0 {
            compacted_items.push(build_omitted_items_marker(omitted));
        }
        output.insert("items".to_string(), Value::Array(compacted_items));
        if omitted > 0 {
            output.insert("truncated".to_string(), Value::Bool(true));
            output.insert("omitted_items".to_string(), json!(omitted));
        }
    }
    Some(Value::Object(output))
}

/// Memory detail records may contain user-authored content of arbitrary size.
/// Keep the index fields intact, but bound the one field that can otherwise
/// dominate a model observation. The full record remains available in the
/// event/audit stream and can be fetched again with the memory tool.
fn compact_memory_item(value: &Value) -> Value {
    let Some(source) = value.as_object() else {
        return value.clone();
    };
    let mut item = source.clone();
    for key in ["title", "tag", "category"] {
        if let Some(text) = item.get(key).and_then(Value::as_str) {
            let (text, _) = truncate_text_head(text, OBSERVATION_MEMORY_TEXT_CHARS);
            item.insert(key.to_string(), Value::String(text));
        }
    }
    if let Some(content) = item.get("content").and_then(Value::as_str) {
        let (text, omitted) = truncate_text_head(content, OBSERVATION_MEMORY_CONTENT_CHARS);
        item.insert("content".to_string(), Value::String(text));
        if omitted > 0 {
            item.insert("truncated".to_string(), Value::Bool(true));
            item.insert("content_omitted_chars".to_string(), json!(omitted));
        }
    }
    Value::Object(item)
}

/// Reduce a packaged MCP call to a bounded, content-only model result.
///
/// MCP providers are allowed to return arbitrary structured JSON and content
/// blocks (including base64 blobs). Those values remain available in the
/// event/audit payload, while the model receives only stable identity,
/// status, short text, safe resource metadata and a bounded structured
/// preview.
fn project_mcp_pack_success(data: &Value) -> Option<Value> {
    let map = data.as_object()?;
    // `ToolResultPayload::from_value` unwraps the outer `{ok,data}` envelope,
    // so packaged MCP's call payload is already the `{server,tool,result}`
    // object here. List/get payloads do not contain `result` and are left to
    // their existing bounded package projection.
    let payload = map.get("data").and_then(Value::as_object).unwrap_or(map);
    let result = payload.get("result")?;
    let mut projected = Map::new();
    copy_field_value(&mut projected, "server", payload.get("server"));
    copy_field_value(&mut projected, "tool", payload.get("tool"));
    if let Some(result_map) = result.as_object() {
        if let Some(is_error) = result_map.get("is_error").and_then(Value::as_bool) {
            projected.insert("remote_error".to_string(), Value::Bool(is_error));
        }
        if let Some(content) = result_map.get("content").and_then(Value::as_array) {
            let mut blocks = content
                .iter()
                .take(MCP_RESULT_MAX_CONTENT_BLOCKS)
                .filter_map(project_mcp_content_block)
                .collect::<Vec<_>>();
            if content.len() > MCP_RESULT_MAX_CONTENT_BLOCKS {
                blocks.push(json!({
                    "__truncated": true,
                    "omitted_items": content.len() - MCP_RESULT_MAX_CONTENT_BLOCKS
                }));
            }
            if !blocks.is_empty() {
                projected.insert("content".to_string(), Value::Array(blocks));
            }
        }
        if let Some(structured) = result_map
            .get("structured_content")
            .filter(|value| !value.is_null())
        {
            projected.insert(
                "structured_content".to_string(),
                bound_mcp_value(structured, 0),
            );
        }
    } else if !result.is_null() {
        projected.insert("result".to_string(), bound_mcp_value(result, 0));
    }
    if projected.is_empty() {
        return Some(Value::Object(projected));
    }
    let output = Value::Object(projected);
    if estimate_tool_result_chars(&output) <= MCP_RESULT_MAX_CHARS {
        Some(output)
    } else {
        let serialized = serde_json::to_string(&output).unwrap_or_default();
        Some(json!({
            "server": output.get("server").cloned().unwrap_or(Value::Null),
            "tool": output.get("tool").cloned().unwrap_or(Value::Null),
            "truncated": true,
            "original_chars": serialized.chars().count(),
            "preview": truncate_tool_result_string_to_budget(
                &serialized,
                MCP_RESULT_MAX_CHARS.saturating_sub(96),
                TOOL_RESULT_TRUNCATION_MARKER,
            )
        }))
    }
}

fn copy_field_value(target: &mut Map<String, Value>, key: &str, value: Option<&Value>) {
    if let Some(value) = value.filter(|value| !value.is_null() && !is_empty_string(value)) {
        target.insert(key.to_string(), value.clone());
    }
}

fn project_mcp_content_block(value: &Value) -> Option<Value> {
    let map = value.as_object()?;
    let block_type = map.get("type").and_then(Value::as_str).unwrap_or("unknown");
    let mut projected = Map::new();
    projected.insert("type".to_string(), Value::String(block_type.to_string()));
    match block_type {
        "text" => {
            let text = map.get("text").and_then(Value::as_str).unwrap_or("");
            if !text.is_empty() {
                projected.insert(
                    "text".to_string(),
                    Value::String(truncate_tool_result_string(
                        text,
                        MCP_RESULT_MAX_TEXT_CHARS / 2,
                        MCP_RESULT_MAX_TEXT_CHARS / 2,
                        TOOL_RESULT_TRUNCATION_MARKER,
                    )),
                );
            }
        }
        "image" | "audio" | "resource" | "resource_link" => {
            // Never pass provider data/blob/base64 fields through to the model.
            for key in ["uri", "mimeType", "mime_type", "name", "title", "size"] {
                copy_field_value(&mut projected, key, map.get(key));
            }
            if let Some(resource) = map.get("resource").and_then(Value::as_object) {
                for key in ["uri", "mimeType", "mime_type", "name"] {
                    copy_field_value(&mut projected, key, resource.get(key));
                }
            }
        }
        _ => {
            // Preserve a short diagnostic for an extension block without
            // copying arbitrary provider fields.
            if let Some(text) = map.get("text").and_then(Value::as_str) {
                projected.insert(
                    "text".to_string(),
                    Value::String(truncate_tool_result_string(
                        text,
                        MCP_RESULT_MAX_STRING_CHARS,
                        0,
                        TOOL_RESULT_TRUNCATION_MARKER,
                    )),
                );
            }
        }
    }
    Some(Value::Object(projected))
}

fn bound_mcp_value(value: &Value, depth: usize) -> Value {
    if depth >= MCP_RESULT_MAX_DEPTH {
        return if value.is_object() || value.is_array() {
            json!({"__truncated": true})
        } else {
            value.clone()
        };
    }
    match value {
        Value::String(text) => Value::String(truncate_tool_result_string(
            text,
            MCP_RESULT_MAX_STRING_CHARS,
            0,
            TOOL_RESULT_TRUNCATION_MARKER,
        )),
        Value::Array(items) => {
            let mut bounded = items
                .iter()
                .take(MCP_RESULT_MAX_ARRAY_ITEMS)
                .map(|item| bound_mcp_value(item, depth + 1))
                .collect::<Vec<_>>();
            if items.len() > MCP_RESULT_MAX_ARRAY_ITEMS {
                bounded.push(json!({
                    "__truncated": true,
                    "omitted_items": items.len() - MCP_RESULT_MAX_ARRAY_ITEMS
                }));
            }
            Value::Array(bounded)
        }
        Value::Object(map) => {
            let mut bounded = Map::new();
            for (key, child) in map.iter().take(MCP_RESULT_MAX_OBJECT_FIELDS) {
                if is_mcp_raw_or_sensitive_key(key) {
                    continue;
                }
                bounded.insert(key.clone(), bound_mcp_value(child, depth + 1));
            }
            if map.len() > MCP_RESULT_MAX_OBJECT_FIELDS {
                bounded.insert("__truncated".to_string(), Value::Bool(true));
                bounded.insert(
                    "omitted_fields".to_string(),
                    json!(map.len() - MCP_RESULT_MAX_OBJECT_FIELDS),
                );
            }
            Value::Object(bounded)
        }
        _ => value.clone(),
    }
}

fn is_mcp_raw_or_sensitive_key(key: &str) -> bool {
    matches!(
        key.to_ascii_lowercase().as_str(),
        "data"
            | "blob"
            | "base64"
            | "bytes_data"
            | "authorization"
            | "token"
            | "access_token"
            | "api_key"
            | "secret"
            | "password"
            | "cookie"
            | "set_cookie"
    )
}

fn project_browser_action(data: &Value) -> Option<Value> {
    match data.get("action").and_then(Value::as_str) {
        Some("navigate") | Some("back") => project_browser_navigation(data),
        Some("tabs_list") | Some("tabs_new") | Some("tabs_select") | Some("tabs_close") => {
            project_browser_tabs(data)
        }
        Some("observe_refs") | Some("observe_text") | Some("screenshot") => {
            project_browser_observation(data)
        }
        Some("click") | Some("type") | Some("hover") | Some("select") | Some("drag")
        | Some("press") => project_browser_interaction(data),
        Some("wait") => project_browser_wait(data),
        Some("batch") => project_browser_batch(data),
        _ => None,
    }
}

/// 弹框信息必须穿过投影：交互类结果只保留白名单字段，丢在这里模型就只
/// 看到"点击成功"，却不知道页面弹了确认框、更不知道它被接受还是丢弃。
fn insert_browser_dialog_fields(projected: &mut Map<String, Value>, map: &Map<String, Value>) {
    if let Some(notice) = map.get("notice").and_then(Value::as_str) {
        let notice = notice.trim();
        if !notice.is_empty() {
            let (text, _) = truncate_text_head(notice, 600);
            projected.insert("notice".to_string(), Value::String(text));
        }
    }
    let Some(dialogs) = map.get("dialogs").and_then(Value::as_array) else {
        return;
    };
    let items: Vec<Value> = dialogs
        .iter()
        .take(4)
        .map(|dialog| {
            json!({
                "type": dialog.get("type").cloned().unwrap_or(Value::Null),
                "message": dialog
                    .get("message")
                    .and_then(Value::as_str)
                    .map(|message| truncate_text_head(message, 200).0)
                    .unwrap_or_default(),
                "handled": dialog.get("handled").cloned().unwrap_or(Value::Null),
                "armed": dialog.get("armed").cloned().unwrap_or(Value::Null),
            })
        })
        .collect();
    if !items.is_empty() {
        projected.insert("dialogs".to_string(), Value::Array(items));
    }
}

fn project_browser_navigation(data: &Value) -> Option<Value> {
    let map = data.as_object()?;
    let mut projected = Map::new();
    for key in ["url", "title"] {
        if let Some(value) = map.get(key).and_then(Value::as_str) {
            let (value, _) = truncate_text_head(value, if key == "url" { 2048 } else { 512 });
            projected.insert(key.to_string(), Value::String(value));
        }
    }
    if projected.is_empty() {
        projected.insert("navigated".to_string(), Value::Bool(true));
    }
    for key in ["page_generation", "generation"] {
        if let Some(value) = map.get(key).filter(|value| !value.is_null()) {
            projected.insert(key.to_string(), value.clone());
        }
    }
    insert_browser_dialog_fields(&mut projected, map);
    Some(Value::Object(projected))
}

fn project_browser_tabs(data: &Value) -> Option<Value> {
    let map = data.as_object()?;
    let mut projected = Map::new();
    if let Some(tabs) = map.get("tabs").and_then(Value::as_array) {
        let omitted = tabs.len().saturating_sub(OBSERVATION_BROWSER_TABS_LIMIT);
        let tabs = tabs
            .iter()
            .take(OBSERVATION_BROWSER_TABS_LIMIT)
            .filter_map(Value::as_object)
            .map(|tab| {
                let mut item = Map::new();
                for key in ["id", "target_id", "title", "url"] {
                    if let Some(value) = tab.get(key).and_then(Value::as_str) {
                        let (value, _) =
                            truncate_text_head(value, if key == "url" { 2048 } else { 512 });
                        item.insert(key.to_string(), Value::String(value));
                    }
                }
                if let Some(id) = item.remove("target_id") {
                    item.entry("id".to_string()).or_insert(id);
                }
                Value::Object(item)
            })
            .collect::<Vec<_>>();
        let mut tabs = tabs;
        if omitted > 0 {
            tabs.push(build_omitted_items_marker(omitted));
            projected.insert("truncated".to_string(), Value::Bool(true));
            projected.insert("omitted_tabs".to_string(), json!(omitted));
        }
        projected.insert("tabs".to_string(), Value::Array(tabs));
    }
    if let Some(active_id) = map
        .get("active_id")
        .or_else(|| map.get("active_target_id"))
        .filter(|value| !value.is_null())
    {
        projected.insert("active_id".to_string(), active_id.clone());
    }
    Some(Value::Object(projected))
}

fn project_browser_observation(data: &Value) -> Option<Value> {
    let map = data.as_object()?;
    let mut projected = Map::new();
    if let Some(content) = map
        .get("text")
        .or_else(|| map.get("content"))
        .or_else(|| map.get("snapshot"))
        .and_then(Value::as_str)
    {
        let (text, omitted_chars) = truncate_text_head(content, OBSERVATION_BROWSER_TEXT_CHARS);
        projected.insert("text".to_string(), Value::String(text));
        if omitted_chars > 0 {
            projected.insert("truncated".to_string(), Value::Bool(true));
            projected.insert("text_omitted_chars".to_string(), json!(omitted_chars));
            projected.insert("continuation_required".to_string(), Value::Bool(true));
        }
    } else if let Some(content) = browser_content_text(data) {
        let (text, omitted_chars) = truncate_text_head(&content, OBSERVATION_BROWSER_TEXT_CHARS);
        projected.insert("text".to_string(), Value::String(text));
        if omitted_chars > 0 {
            projected.insert("truncated".to_string(), Value::Bool(true));
            projected.insert("text_omitted_chars".to_string(), json!(omitted_chars));
            projected.insert("continuation_required".to_string(), Value::Bool(true));
        }
    }
    for key in [
        "truncated",
        "next_cursor",
        "has_more",
        "page_generation",
        "generation",
    ] {
        if let Some(value) = map.get(key).filter(|value| !value.is_null()) {
            projected.insert(key.to_string(), value.clone());
        }
    }
    // The snapshot text already carries each ref next to its role/name. The
    // separate refs array repeated the same elements with selectors and frame
    // paths, which doubled observation tokens without adding a next step. Keep
    // it only in the event/audit payload.
    if let Some(artifact) = project_artifact(data) {
        projected.insert("artifact".to_string(), artifact);
    }
    Some(Value::Object(projected))
}

fn project_browser_interaction(data: &Value) -> Option<Value> {
    let map = data.as_object()?;
    let mut projected = pick_non_empty_fields(
        map,
        &[
            "action",
            "kind",
            "target_ref",
            "ref",
            "ref_recovered",
            "page_generation",
            "generation",
        ],
    );
    if let Some(action) = projected.remove("kind") {
        projected.entry("action".to_string()).or_insert(action);
    }
    if let Some(target_ref) = projected.remove("ref") {
        projected
            .entry("target_ref".to_string())
            .or_insert(target_ref);
    }
    if let Some(url) = map.get("url").filter(|value| !value.is_null()) {
        projected.insert("url".to_string(), url.clone());
    }
    if projected.get("action").and_then(Value::as_str) == Some("evaluate") {
        if let Some(result) = map.get("result").filter(|value| !value.is_null()) {
            projected.insert(
                "result".to_string(),
                compact_browser_value(result, OBSERVATION_BROWSER_EVALUATE_CHARS),
            );
        }
    }
    insert_browser_dialog_fields(&mut projected, map);
    Some(Value::Object(projected))
}

fn project_browser_wait(data: &Value) -> Option<Value> {
    let map = data.as_object()?;
    let mut projected = pick_non_empty_fields(map, &["matched", "elapsed_ms", "url"]);
    if projected.is_empty() {
        projected.insert("matched".to_string(), Value::Bool(true));
    }
    insert_browser_dialog_fields(&mut projected, map);
    Some(Value::Object(projected))
}

fn project_browser_batch(data: &Value) -> Option<Value> {
    let map = data.as_object()?;
    let mut projected = pick_non_empty_fields(map, &["completed_steps", "failed_step", "url"]);
    if let Some(results) = map.get("results").and_then(Value::as_array) {
        let mut budget = OBSERVATION_BROWSER_TEXT_CHARS;
        let mut compacted = Vec::new();
        for result in results {
            let Some(item) = result.as_object() else {
                continue;
            };
            let mut step = pick_non_empty_fields(
                item,
                &[
                    "kind",
                    "target_id",
                    "url",
                    "ref",
                    "ref_recovered",
                    "truncated",
                    "has_more",
                    "next_cursor",
                ],
            );
            if let Some(content) = item.get("content").and_then(Value::as_str) {
                let limit = budget.max(1);
                let (text, omitted) = truncate_text_head(content, limit);
                budget = budget.saturating_sub(text.chars().count());
                step.insert("text".to_string(), Value::String(text));
                if omitted > 0 {
                    step.insert("truncated".to_string(), Value::Bool(true));
                    step.insert("text_omitted_chars".to_string(), json!(omitted));
                }
            }
            if !step.is_empty() {
                compacted.push(Value::Object(step));
            }
        }
        if !compacted.is_empty() {
            projected.insert("results".to_string(), Value::Array(compacted));
        }
    }
    if let Some(snapshot) = map.get("snapshot").and_then(Value::as_str) {
        let (snapshot, omitted) = truncate_text_head(snapshot, OBSERVATION_BROWSER_TEXT_CHARS);
        projected.insert("snapshot".to_string(), Value::String(snapshot));
        if omitted > 0 {
            projected.insert("truncated".to_string(), Value::Bool(true));
            projected.insert("snapshot_omitted_chars".to_string(), json!(omitted));
        }
    }
    insert_browser_dialog_fields(&mut projected, map);
    Some(Value::Object(projected))
}

fn compact_browser_value(value: &Value, max_chars: usize) -> Value {
    match value {
        Value::String(text) => {
            let (text, omitted) = truncate_text_head(text, max_chars);
            if omitted == 0 {
                Value::String(text)
            } else {
                json!({"value": text, "truncated": true, "omitted_chars": omitted})
            }
        }
        Value::Array(items) => {
            let mut projected = items
                .iter()
                .take(OBSERVATION_BROWSER_REFS_LIMIT)
                .map(|item| compact_browser_value(item, max_chars / 2))
                .collect::<Vec<_>>();
            if items.len() > projected.len() {
                projected.push(build_omitted_items_marker(items.len() - projected.len()));
            }
            Value::Array(projected)
        }
        Value::Object(map) => {
            let mut projected = Map::new();
            for (key, child) in map.iter().take(16) {
                projected.insert(key.clone(), compact_browser_value(child, max_chars / 2));
            }
            if map.len() > 16 {
                projected.insert("__truncated".to_string(), Value::Bool(true));
            }
            Value::Object(projected)
        }
        _ => value.clone(),
    }
}

fn project_desktop_control(data: &Value) -> Option<Value> {
    let map = data.as_object()?;
    let mut projected = pick_non_empty_fields(
        map,
        &[
            "action",
            "observation_stable",
            // The coordinate space the next bbox must use. Without it a model
            // that lost the followup text has to spend a whole `wait` call to
            // learn 1280x720 again.
            "normalized_width",
            "normalized_height",
            // Reported when native input was delivered but the screenshot
            // failed; the action must not be treated as unconfirmed.
            "observation_error",
            "observation_change_ratio",
            // Recovery instruction for that case, since no followup image
            // message is produced when there is no frame.
            "next_step",
        ],
    );
    projected.insert(
        "action_applied".to_string(),
        map.get("action_applied")
            .and_then(Value::as_bool)
            .map(Value::Bool)
            .unwrap_or(Value::Bool(true)),
    );
    if let Some(artifact) = map
        .get("screenshot_artifact")
        .filter(|value| !value.is_null())
        .cloned()
        .or_else(|| project_artifact(data))
    {
        projected.insert("screenshot_artifact".to_string(), artifact);
    }
    if projected.is_empty() {
        None
    } else {
        Some(Value::Object(projected))
    }
}

fn project_phone_control(data: &Value) -> Option<Value> {
    let map = data.as_object()?;
    let mut projected = pick_non_empty_fields(
        map,
        &[
            "action",
            "state",
            "action_applied",
            "accessibility_connected",
            "foreground_app",
            "message",
            // The pixel grid the next bbox must use; without it a model that
            // lost the followup image has to take a fresh screenshot to learn
            // the size again.
            "normalized_width",
            "normalized_height",
        ],
    );
    if let Some(tree) = map
        .get("ui_tree")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
    {
        projected.insert("ui_tree".to_string(), Value::String(tree.to_string()));
    }
    if projected.is_empty() {
        None
    } else {
        Some(Value::Object(projected))
    }
}

fn project_android_screen(data: &Value) -> Option<Value> {
    let map = data.as_object()?;
    let projected = pick_non_empty_fields(
        map,
        &[
            "action",
            "state",
            "action_applied",
            "path",
            "width",
            "height",
            "screenshot_bytes",
            "authorized",
            "projecting",
            "service_running",
            "screen_width",
            "screen_height",
            "message",
            "code",
        ],
    );
    if projected.is_empty() {
        None
    } else {
        Some(Value::Object(projected))
    }
}

fn project_android_notifications(data: &Value) -> Option<Value> {
    let map = data.as_object()?;
    let mut projected = pick_non_empty_fields(
        map,
        &[
            "action",
            "state",
            "action_applied",
            "count",
            "total",
            "dismissed",
            "key",
            "connected",
            "message",
            "code",
        ],
    );
    if let Some(items) = map.get("notifications").and_then(Value::as_array) {
        let bounded = items
            .iter()
            .take(50)
            .filter_map(Value::as_object)
            .map(|item| {
                Value::Object(pick_non_empty_fields(
                    item,
                    &[
                        "package",
                        "title",
                        "text",
                        "post_time",
                        "key",
                        "can_dismiss",
                    ],
                ))
            })
            .collect::<Vec<_>>();
        projected.insert("notifications".to_string(), Value::Array(bounded));
    }
    if projected.is_empty() {
        None
    } else {
        Some(Value::Object(projected))
    }
}

fn project_command_success(data: &Value) -> Option<Value> {
    let map = model_tool_result_data_map(data)?;
    let mut projected = Map::new();
    if let Some(session_id) = map
        .get("session_id")
        .or_else(|| map.get("command_session_id"))
        .filter(|value| !value.is_null())
    {
        projected.insert("session_id".to_string(), session_id.clone());
    }
    if let Some(status) = map.get("status").filter(|value| !value.is_null()) {
        projected.insert("status".to_string(), status.clone());
    }
    if let Some(results) = map.get("results").and_then(Value::as_array) {
        let rows = results
            .iter()
            .filter_map(Value::as_object)
            .map(project_command_row)
            .collect::<Vec<_>>();
        if rows.len() == 1 {
            if let Some(row) = rows
                .into_iter()
                .next()
                .and_then(|row| row.as_object().cloned())
            {
                for key in [
                    "exit_code",
                    "stdout",
                    "stderr",
                    "stdout_summary",
                    "stderr_summary",
                    "session_id",
                    "truncated",
                ] {
                    if let Some(value) = row.get(key) {
                        projected.insert(key.to_string(), value.clone());
                    }
                }
            }
        } else if !rows.is_empty() {
            projected.insert("results".to_string(), Value::Array(rows));
        }
    } else {
        let row = project_command_row(map);
        if let Some(row) = row.as_object() {
            projected.extend(row.clone());
        }
    }
    if projected.is_empty() {
        None
    } else {
        Some(Value::Object(projected))
    }
}

/// A command-session poll is already incremental. Keep only the cursor,
/// status and newly returned stream deltas; the broker/audit payload retains
/// process metadata and complete tails.
fn project_command_session_success(data: &Value) -> Option<Value> {
    let map = model_tool_result_data_map(data)?;
    let mut projected = pick_non_empty_fields(
        map,
        &[
            "command_session_id",
            "session_id",
            "status",
            "seq",
            "exit_code",
            "exit_note",
            "timed_out",
            "dropped",
            "output_truncated",
            "next_seq",
            "next_step",
            "stdin_note",
            "interrupted",
        ],
    );
    if map.get("status").and_then(Value::as_str) != Some("running") {
        if let Some(exit_code) = map.get("exit_code") {
            // null is meaningful for signal termination: the session has ended,
            // but the operating system supplied no normal exit code.
            projected.insert("exit_code".to_string(), exit_code.clone());
        }
    }
    for key in ["stdout", "stderr", "pty", "error"] {
        if let Some(value) = map
            .get(key)
            .filter(|value| !value.is_null() && !is_empty_string(value))
        {
            let value = if let Some(text) = value.as_str() {
                // Polls should carry only the delta. A defensive cap prevents
                // a provider that ignores after_seq from replaying history.
                // 单次轮询给到约 7.5k 字符：编译失败、测试报告这类多行输出
                // 通常一次就能读完，不必让模型为看后半段再轮询一次。
                let compacted =
                    truncate_tool_result_string(text, 5_000, 2_500, TOOL_RESULT_TRUNCATION_MARKER);
                if compacted.chars().count() < text.chars().count() {
                    projected.insert("output_truncated".to_string(), Value::Bool(true));
                }
                Value::String(compacted)
            } else {
                value.clone()
            };
            projected.insert(key.to_string(), value);
        }
    }
    if projected.is_empty() {
        None
    } else {
        Some(Value::Object(projected))
    }
}

fn project_read_file_success(data: &Value) -> Option<Value> {
    let map = model_tool_result_data_map(data)?;
    // Saved-result reads use a different compact shape and must retain their
    // byte cursor for the next read_file call.
    if map.get("result_read") == Some(&Value::Bool(true)) {
        let mut projected = pick_non_empty_fields(
            map,
            &[
                "result_read",
                "path",
                "content",
                "text",
                "text_bytes",
                "text_offset",
                "total_text_bytes",
                "match_count",
                "matches_truncated",
                "ranges",
                "offset",
                "next_offset",
                "bytes_read",
                "total_bytes",
                "truncated",
                "has_more",
                "query",
            ],
        );
        copy_pagination_fields(&mut projected, map);
        return Some(Value::Object(projected));
    }
    compact_read_file_observation_data(map)
}

fn project_search_content_success(data: &Value) -> Option<Value> {
    let map = model_tool_result_data_map(data)?;
    compact_search_observation_data(map)
}

fn project_web_fetch_success(data: &Value) -> Option<Value> {
    let map = model_tool_result_data_map(data)?;
    let mut projected = pick_non_empty_fields(
        map,
        &[
            "url",
            "final_url",
            "status",
            "title",
            "content_type",
            "content_kind",
            "format",
            "truncated",
            "cached",
        ],
    );
    if let Some(content) = map.get("content").and_then(Value::as_str) {
        let content_chars = content.chars().count();
        let compacted =
            truncate_tool_result_string(content, 6_000, 6_000, TOOL_RESULT_TRUNCATION_MARKER);
        let omitted = content_chars.saturating_sub(compacted.chars().count());
        projected.insert("content".to_string(), Value::String(compacted));
        if omitted > 0 {
            projected.insert("content_omitted_chars".to_string(), json!(omitted));
            projected.insert("continuation_required".to_string(), Value::Bool(true));
            projected.insert(
                "continuation_hint".to_string(),
                Value::String(
                    "retry_web_fetch_with_a_narrower_page_or_max_chars_window".to_string(),
                ),
            );
        }
    }
    if let Some(warning) = map
        .get("warning")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        projected.insert(
            "warning".to_string(),
            Value::String(truncate_tool_result_string(warning, 320, 0, "…")),
        );
    }
    copy_pagination_fields(&mut projected, map);
    Some(Value::Object(projected))
}

fn project_read_image_success(data: &Value) -> Option<Value> {
    let map = model_tool_result_data_map(data)?;
    let mut projected = pick_non_empty_fields(
        map,
        &[
            "path",
            "source_public_path",
            "media_kind",
            "size_bytes",
            "view",
            "stats",
            "crop",
            "mode",
            "frame",
            "frame_scope",
            "compare",
        ],
    );
    let result = map.get("result").and_then(Value::as_object);
    if let Some(result) = result {
        for key in [
            "duration_ms",
            "frame_count",
            "total_frame_count",
            "has_audio",
            "requested_frame_rate",
            "applied_frame_rate",
            "requested_frame_step",
            "applied_frame_step",
            "sheet",
            "warnings",
        ] {
            if let Some(value) = result.get(key).filter(|value| {
                !value.is_null() && !matches!(value, Value::Array(items) if items.is_empty())
            }) {
                projected.insert(key.to_string(), value.clone());
            }
        }
        if let Some(attachments) = result.get("attachments").and_then(Value::as_array) {
            let mut artifacts = attachments
                .iter()
                .take(8)
                .filter_map(project_read_image_attachment)
                .collect::<Vec<_>>();
            if attachments.len() > 8 {
                artifacts.push(build_omitted_items_marker(attachments.len() - 8));
            }
            if !artifacts.is_empty() {
                projected.insert("artifacts".to_string(), Value::Array(artifacts));
            }
        }
    }
    if projected.is_empty() {
        None
    } else {
        Some(Value::Object(projected))
    }
}

fn project_read_image_attachment(value: &Value) -> Option<Value> {
    let map = value.as_object()?;
    let mut projected = pick_non_empty_fields(
        map,
        &["name", "content_type", "mime_type", "public_path", "bytes"],
    );
    if let Some(mime) = projected.remove("mime_type") {
        projected.entry("content_type".to_string()).or_insert(mime);
    }
    (!projected.is_empty()).then_some(Value::Object(projected))
}

fn project_subagent_control_success(data: &Value) -> Option<Value> {
    let map = model_tool_result_data_map(data)?;
    let mut projected = pick_non_empty_fields(
        map,
        &[
            "run_id",
            "session_id",
            "dispatch_id",
            "parent_id",
            "status",
            "completion_mode",
            "completed_reason",
            "all_finished",
            "updated_total",
            "reply",
            "reply_pending",
            "error",
        ],
    );
    for key in ["summary", "next_step_hint"] {
        if let Some(text) = map
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
        {
            projected.insert(
                key.to_string(),
                Value::String(truncate_tool_result_string(text, 320, 0, "…")),
            );
        }
    }
    for key in ["items", "selected_items", "settled_items"] {
        if let Some(items) = map.get(key).and_then(Value::as_array) {
            let mut compacted = items
                .iter()
                .take(16)
                .map(compact_subagent_card)
                .collect::<Vec<_>>();
            if items.len() > 16 {
                compacted.push(build_omitted_items_marker(items.len() - 16));
            }
            projected.insert(key.to_string(), Value::Array(compacted));
        }
    }
    for key in ["winner_item", "selected_item"] {
        if let Some(item) = map.get(key).and_then(Value::as_object) {
            projected.insert(
                key.to_string(),
                compact_subagent_card(&Value::Object(item.clone())),
            );
        }
    }
    if let Some(messages) = map.get("messages").and_then(Value::as_array) {
        let mut compacted = messages
            .iter()
            .take(24)
            .map(compact_subagent_message)
            .collect::<Vec<_>>();
        if messages.len() > 24 {
            compacted.push(build_omitted_items_marker(messages.len() - 24));
        }
        projected.insert("messages".to_string(), Value::Array(compacted));
    }
    if let Some(counts) = map.get("counts").and_then(Value::as_object) {
        projected.insert(
            "counts".to_string(),
            Value::Object(pick_non_empty_fields(
                counts,
                &[
                    "total", "done", "success", "failed", "queued", "running", "selected",
                ],
            )),
        );
    }
    Some(Value::Object(projected))
}

fn compact_subagent_card(value: &Value) -> Value {
    let Some(map) = value.as_object() else {
        return Value::Null;
    };
    let mut projected = pick_non_empty_fields(
        map,
        &["session_id", "run_id", "dispatch_id", "task_path", "status"],
    );
    for key in ["summary", "result_preview", "result", "error"] {
        if let Some(text) = map
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty())
        {
            projected.insert(
                "summary".to_string(),
                Value::String(truncate_tool_result_string(text, 320, 0, "…")),
            );
            break;
        }
    }
    Value::Object(projected)
}

fn compact_subagent_message(value: &Value) -> Value {
    let Some(map) = value.as_object() else {
        return json!({"content": "[unsupported message]"});
    };
    let mut projected = pick_non_empty_fields(map, &["id", "role", "type", "status"]);
    let content = map
        .get("content")
        .or_else(|| map.get("text"))
        .map(|value| match value {
            Value::String(text) => {
                Value::String(truncate_tool_result_string(text.trim(), 320, 0, "…"))
            }
            Value::Array(parts) => {
                let text = parts
                    .iter()
                    .filter_map(|part| part.get("text").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join("\n");
                Value::String(truncate_tool_result_string(&text, 320, 0, "…"))
            }
            _ => Value::String("[structured message]".to_string()),
        })
        .unwrap_or_else(|| Value::String(String::new()));
    projected.insert("content".to_string(), content);
    Value::Object(projected)
}

/// Inline budget for one command stream. Below it the model gets the text; above
/// it the text moves to the saved-result handle. Kept at 8 KiB because a 2 KiB
/// cut folded ordinary `rg`/`ls`/`git` output and cost an extra handle read nearly
/// every time, while 8 KiB still bounds one observation.
const COMMAND_MODEL_OUTPUT_MAX_BYTES: usize = 8 * 1024;
/// A folded stream keeps a short head and tail so the caller can orient itself
/// without a second round-trip through the handle.
const COMMAND_PREVIEW_LINES: usize = 3;
const COMMAND_PREVIEW_LINE_CHARS: usize = 200;

fn project_command_stream(
    row: &Map<String, Value>,
    projected: &mut Map<String, Value>,
    stream: &str,
) -> bool {
    let Some(text) = row.get(stream).and_then(Value::as_str) else {
        return false;
    };
    if text.is_empty() {
        return false;
    }
    let stream_meta = row
        .get("output_meta")
        .and_then(Value::as_object)
        .and_then(|meta| meta.get(stream))
        .and_then(Value::as_object);
    let source_truncated = stream_meta
        .and_then(|meta| meta.get("truncated"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if text.len() <= COMMAND_MODEL_OUTPUT_MAX_BYTES && !source_truncated {
        projected.insert(stream.to_string(), Value::String(text.to_string()));
        return false;
    }
    let total_bytes = stream_meta
        .and_then(|meta| meta.get("total_bytes"))
        .and_then(Value::as_u64)
        .unwrap_or(text.len() as u64);
    // Orient the caller without a handle round-trip: keep the first and last
    // lines of the folded stream inline.
    let (preview_head, preview_tail) = command_output_preview(text);
    projected.insert(
        format!("{stream}_summary"),
        json!({
            "bytes": total_bytes,
            "captured_lines": text.lines().count(),
            "omitted": true,
            "head": preview_head,
            "tail": preview_tail,
        }),
    );
    true
}

/// First and last few lines of a folded stream, each bounded by characters so a
/// single minified line cannot blow the observation budget back open.
fn command_output_preview(text: &str) -> (String, String) {
    fn take(lines: &[&str]) -> String {
        lines
            .iter()
            .map(|line| {
                line.chars()
                    .take(COMMAND_PREVIEW_LINE_CHARS)
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
    let all = text.lines().collect::<Vec<_>>();
    let head_end = all.len().min(COMMAND_PREVIEW_LINES);
    let tail_start = all.len().saturating_sub(COMMAND_PREVIEW_LINES);
    let head = take(&all[..head_end]);
    let tail = if tail_start >= head_end {
        take(&all[tail_start..])
    } else {
        // Short output: the head already covers it, do not duplicate it.
        String::new()
    };
    if tail.is_empty() {
        if let Some(line) = all
            .last()
            .filter(|line| line.chars().count() > COMMAND_PREVIEW_LINE_CHARS)
        {
            // One long line (or a captured head+marker+tail) still has useful
            // tail context. Return its last characters instead of an empty tail.
            let tail = line
                .chars()
                .rev()
                .take(COMMAND_PREVIEW_LINE_CHARS)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<String>();
            return (head, tail);
        }
    }
    (head, tail)
}

fn project_command_row(row: &Map<String, Value>) -> Value {
    let mut projected = Map::new();
    copy_first_present(
        &mut projected,
        "exit_code",
        row,
        &["exit_code", "returncode"],
    );
    copy_first_present(
        &mut projected,
        "session_id",
        row,
        &["session_id", "command_session_id"],
    );
    let stdout_omitted = project_command_stream(row, &mut projected, "stdout");
    let stderr_omitted = project_command_stream(row, &mut projected, "stderr");
    for key in ["truncated", "status", "exit_note"] {
        if let Some(value) = row
            .get(key)
            .filter(|value| !value.is_null() && !is_empty_string(value))
        {
            projected.insert(key.to_string(), value.clone());
        }
    }
    let source_truncated = row
        .get("output_meta")
        .and_then(|meta| meta.get("truncated"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if stdout_omitted || stderr_omitted || source_truncated {
        projected.insert("truncated".to_string(), Value::Bool(true));
    }
    Value::Object(projected)
}

/// 写入类工具的变更摘要：路径与真实 diff 计数。空写提示和无进展守卫都从这里
/// 取值，保证「这次写入到底改了什么」只有一个口径。
pub(super) struct FileWriteChange {
    pub(super) path: String,
    pub(super) changed: bool,
    pub(super) added_lines: u64,
    pub(super) deleted_lines: u64,
    pub(super) hunks: u64,
}

/// 判定一次写入是否真的改动了文件内容。
///
/// * 新建文件始终算变更，空文件也是新事实。
/// * 既有文件只有在 diff 可用、且增删行与 hunk 全为 0 时才算空写。
/// * `dry_run`、diff 不可用或缺少判定字段时返回 `None`：无法判定就不能断言
///   「没变」，调用方保留原有计数口径。
pub(super) fn file_write_change(data: &Value) -> Option<FileWriteChange> {
    file_write_change_impl(data, false)
}

/// `dry_run` 预览的「真跑一次会改什么」。
///
/// 预览从未写盘，所以不能把预览结果当成已发生的事实（[`file_write_change`]
/// 对 `dry_run` 返回 `None` 正是这个原因）；但预览要回答的恰恰是「若执行会改
/// 多少」，因此复用同一套计数口径。编辑类的替换/插入结果不带 `existed`，此时
/// 按 diff 计数判定。
pub(super) fn file_write_would_change(data: &Value) -> Option<FileWriteChange> {
    file_write_change_impl(data, true)
}

/// 预览判定：`data.dry_run` 是首选，carrier 的 `state == "dry_run"` 是兜底。
/// 写类子命令一度只在 `state` 上标预览、`data` 里漏字段，只看 `data.dry_run`
/// 会把预览读成真实写入。
fn is_dry_run_preview(data: &Value, map: &Map<String, Value>) -> bool {
    map.get("dry_run").and_then(Value::as_bool) == Some(true)
        || data.get("state").and_then(Value::as_str) == Some("dry_run")
}

fn file_write_change_impl(data: &Value, preview: bool) -> Option<FileWriteChange> {
    let map = model_tool_result_data_map(data)?;
    let path = map.get("path").and_then(Value::as_str)?.to_string();
    if !preview && is_dry_run_preview(data, map) {
        return None;
    }
    let existed = map.get("existed").and_then(Value::as_bool);
    if existed.is_none() && !preview {
        return None;
    }
    let has_counts = ["added_lines", "deleted_lines", "hunks_applied"]
        .iter()
        .any(|key| map.get(*key).and_then(Value::as_u64).is_some());
    if existed == Some(true) && (!has_counts || map.get("diff_unavailable").is_some()) {
        return None;
    }
    if !has_counts && existed.is_none() {
        return None;
    }
    let added_lines = map.get("added_lines").and_then(Value::as_u64).unwrap_or(0);
    let deleted_lines = map
        .get("deleted_lines")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let hunks = map
        .get("hunks_applied")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    Some(FileWriteChange {
        path,
        changed: existed == Some(false) || added_lines > 0 || deleted_lines > 0 || hunks > 0,
        added_lines,
        deleted_lines,
        hunks,
    })
}

/// 模型只看到投影后的写入结果，空写必须显式说明，否则它会继续相信那一次
/// 「成功写入」已经改变了文件。
const NO_OP_WRITE_NOTICE: &str =
    "no_op: file content was already identical, nothing changed on disk. Do not repeat this write; re-read the file if you expected a different result.";

fn project_file_write_success(data: &Value) -> Option<Value> {
    let map = model_tool_result_data_map(data)?;
    // `command=view` reads a file or directory without mutating anything. Its
    // content is the observation the model asked for, so it must survive the
    // write-tool projection instead of collapsing to `changed`.
    if let Some(content) = map.get("content").and_then(Value::as_str) {
        let mut projected = pick_non_empty_fields(map, &["path", "kind"]);
        projected.insert("content".to_string(), Value::String(content.to_string()));
        return Some(Value::Object(projected));
    }
    let mut projected = pick_non_empty_fields(
        map,
        &[
            "path",
            "bytes",
            "changed",
            "dry_run",
            "added_lines",
            "deleted_lines",
            "changed_files",
            "hunks_applied",
            // 回执与 unified diff 才是「写进内容」的证据，压缩后必须留着。
            "receipt",
            "sha256",
            "lines",
            "syntax",
            "check",
            "history",
            "history_rev",
            "restored_from",
            "cursor",
            "unified_diff",
            "unified_diff_truncated",
            // 新文件写入的实际落盘文本（小文件）；用于核对参数是否被静默改写。
            "echo_content",
            "replacements",
            "range",
            // 行区间替换实际命中的首尾行与相邻行：用于确认行号没有错位。
            "range_echo",
            // 行号被 anchor 纠正过时的偏移量：模型据此更新自己的行号记忆。
            "range_shift",
            // 定位档位：`exact` 之外的命中是靠空白容错拿到的，模型据此决定要不要回读。
            "match",
            "match_note",
            // 批量替换的逐条结果：哪些落了、哪些 MISS、各自用了哪档。
            "edits",
            "edits_applied",
            "edits_missed",
            "partial",
        ],
    );
    // 回执已逐项写明行数、sha256 与语法结论；重复的扁平字段只多占上下文。
    // 结构化判定保留 `check`，其余事实以回执为准。
    if projected.contains_key("receipt") {
        projected.remove("lines");
        projected.remove("sha256");
        projected.remove("syntax");
    }
    let dry_run = is_dry_run_preview(data, map);
    if dry_run {
        // 预览从未写盘：`changed` 只能表示「磁盘已变」，因此恒为 false。
        // 「若执行会不会改动」单独用 `would_change` 表达，并把 `changed_files`
        // 同步改名为 `would_change_files`，避免模型看见 changed:false 却带着
        // changed_files:1 自相矛盾，进而把预览当成已经写入完成。
        projected.insert("changed".to_string(), Value::Bool(false));
        if let Some(files) = projected.remove("changed_files") {
            projected.insert("would_change_files".to_string(), files);
        }
        if let Some(would) = file_write_would_change(data).map(|change| change.changed) {
            projected.insert("would_change".to_string(), Value::Bool(would));
        }
    } else if !projected.contains_key("changed") {
        // `changed_files` 只统计「碰了哪些文件」，覆盖写同内容也会是 1，不能
        // 拿来判断是否真的改动了内容。
        let changed = file_write_change(data)
            .map(|change| change.changed)
            .or_else(|| {
                map.get("changed_files")
                    .and_then(Value::as_u64)
                    .map(|count| count > 0)
            })
            .unwrap_or(true);
        projected.insert("changed".to_string(), Value::Bool(changed));
    }
    if !dry_run && projected.get("changed").and_then(Value::as_bool) == Some(false) {
        projected.insert("no_op".to_string(), Value::Bool(true));
        projected.insert(
            "notice".to_string(),
            Value::String(NO_OP_WRITE_NOTICE.to_string()),
        );
    }
    Some(Value::Object(projected))
}

/// Built-in file tools return the shared `{action, state, summary, data}`
/// carrier. Audit history retains that carrier, while semantic projections
/// must read its inner `data`, where the actual file entries live. Other
/// providers can return data directly, so both forms remain accepted.
fn model_tool_result_data_map(data: &Value) -> Option<&Map<String, Value>> {
    let map = data.as_object()?;
    // Only unwrap the runtime's explicit model-tool carrier. Many providers
    // legitimately return a business field named `data`; unwrapping every
    // object would silently discard sibling fields from those results.
    let is_carrier = map.get("action").is_some()
        && (map.get("state").is_some() || map.get("summary").is_some())
        && map.get("data").and_then(Value::as_object).is_some();
    Some(if is_carrier {
        map.get("data").and_then(Value::as_object).unwrap_or(map)
    } else {
        map
    })
}

fn project_list_files_success(data: &Value) -> Option<Value> {
    let map = model_tool_result_data_map(data)?;
    let top_level_only = map
        .get("top_level_only")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    // `top_level_only` already guarantees a small, complete result set, so
    // give it a much larger inline allowance than a recursive directory walk.
    let inline_limit = if top_level_only {
        TOP_LEVEL_LIST_INLINE_MAX_ITEMS
    } else {
        OBSERVATION_MAX_ARRAY_ITEMS
    };
    let mut projected = Map::new();
    if let Some(items) = map.get("items").filter(|value| !value.is_null()) {
        if let Some(items) = items.as_array().filter(|items| items.len() > inline_limit) {
            // A generic head/tail sampler drops the middle of a 289-entry
            // listing, which is exactly where the top-level directories live.
            // Keep directories first so one call is enough for an architecture
            // survey instead of forcing a second read through result_handle.
            let (mut dirs, mut files): (Vec<&Value>, Vec<&Value>) = items
                .iter()
                .partition(|item| item.as_str().is_some_and(|text| text.ends_with('/')));
            let keep = inline_limit.saturating_sub(1);
            let dirs_kept = dirs.len().min(keep);
            let files_kept = files.len().min(keep.saturating_sub(dirs_kept));
            let omitted_dirs = dirs.len().saturating_sub(dirs_kept);
            let omitted_files = files.len().saturating_sub(files_kept);
            let mut compacted = Vec::with_capacity(dirs_kept + files_kept + 1);
            compacted.extend(dirs.drain(..dirs_kept).cloned());
            compacted.extend(files.drain(..files_kept).cloned());
            compacted.push(json!({
                "__truncated": true,
                "omitted_items": omitted_dirs.saturating_add(omitted_files),
                "omitted_dirs": omitted_dirs,
                "omitted_files": omitted_files
            }));
            projected.insert("items".to_string(), Value::Array(compacted));
            let hint = if top_level_only {
                "directories_first; this top-level listing exceeded the inline limit, reuse next_cursor or read the result_handle to recover the omitted entries"
            } else {
                "directories_first; pass top_level_only=true to get only direct children in one call"
            };
            projected.insert("hint".to_string(), Value::String(hint.to_string()));
        } else {
            projected.insert("items".to_string(), items.clone());
        }
    }
    copy_pagination_fields(&mut projected, map);
    Some(Value::Object(projected))
}

fn project_glob_success(data: &Value) -> Option<Value> {
    let map = model_tool_result_data_map(data)?;
    let mut projected = Map::new();
    if let Some(paths) = map.get("paths").filter(|value| !value.is_null()) {
        projected.insert("paths".to_string(), paths.clone());
    }
    for key in ["count", "total_matched", "truncated", "offset"] {
        if let Some(value) = map.get(key).filter(|value| !value.is_null()) {
            projected.insert(key.to_string(), value.clone());
        }
    }
    copy_pagination_fields(&mut projected, map);
    Some(Value::Object(projected))
}

fn project_artifact(data: &Value) -> Option<Value> {
    let map = data.as_object()?;
    if let Some(artifact) = map.get("artifact").filter(|value| !value.is_null()) {
        return Some(artifact.clone());
    }
    let block = ["content", "content_blocks"]
        .into_iter()
        .find_map(|key| data.get(key).and_then(Value::as_array))?
        .iter()
        .find_map(|block| {
            let attachment = block.get("attachment")?.as_object()?;
            let mut artifact = pick_non_empty_fields(
                attachment,
                &[
                    "id",
                    "artifact_id",
                    "mime",
                    "mime_type",
                    "width",
                    "height",
                    "bytes",
                ],
            );
            if let Some(id) = artifact.remove("artifact_id") {
                artifact.entry("id".to_string()).or_insert(id);
            }
            if !artifact.contains_key("id") {
                if let Some(id) = attachment
                    .get("workspace_relative_path")
                    .or_else(|| attachment.get("path"))
                    .or_else(|| attachment.get("filename"))
                    .filter(|value| !value.is_null() && !is_empty_string(value))
                {
                    artifact.insert("id".to_string(), id.clone());
                }
            }
            if let Some(mime) = artifact.remove("mime_type") {
                artifact.entry("mime".to_string()).or_insert(mime);
            }
            (!artifact.is_empty()).then_some(Value::Object(artifact))
        });
    block
}

fn browser_content_text(data: &Value) -> Option<String> {
    ["content", "content_blocks"]
        .into_iter()
        .find_map(|key| data.get(key).and_then(Value::as_array))?
        .iter()
        .find_map(|block| {
            (block.get("type").and_then(Value::as_str) == Some("text"))
                .then(|| block.get("text").and_then(Value::as_str))
                .flatten()
                .map(ToString::to_string)
        })
}

fn pick_non_empty_fields(map: &Map<String, Value>, keys: &[&str]) -> Map<String, Value> {
    let mut projected = Map::new();
    for key in keys {
        if let Some(value) = map
            .get(*key)
            .filter(|value| !value.is_null() && !is_empty_string(value))
        {
            projected.insert((*key).to_string(), value.clone());
        }
    }
    projected
}

fn copy_first_present(
    target: &mut Map<String, Value>,
    target_key: &str,
    source: &Map<String, Value>,
    source_keys: &[&str],
) {
    if let Some(value) = source_keys
        .iter()
        .find_map(|key| source.get(*key))
        .filter(|value| !value.is_null())
    {
        target.insert(target_key.to_string(), value.clone());
    }
}

fn copy_pagination_fields(target: &mut Map<String, Value>, source: &Map<String, Value>) {
    for key in ["next_cursor", "next_offset", "has_more", "truncated"] {
        if let Some(value) = source.get(key).filter(|value| !value.is_null()) {
            target.insert(key.to_string(), value.clone());
        }
    }
}

fn is_empty_string(value: &Value) -> bool {
    value.as_str().is_some_and(|value| value.trim().is_empty())
}

fn compact_command_observation_rows(value: &mut Value, tool_name: &str) {
    if !matches!(tool_name, "执行命令" | "execute_command") {
        return;
    }
    let Some(rows) = value.get_mut("results").and_then(Value::as_array_mut) else {
        return;
    };
    for row in rows {
        if let Some(compact) = row
            .as_object()
            .and_then(compact_execute_command_result_item)
        {
            *row = compact;
        }
    }
}

// Keep native JSON arrays: JSONL nested in a JSON string adds escaping and can
// also destroy null/empty positional values in arbitrary external tool results.
fn copy_continuation_fields(target: &mut Value, source: &Value) {
    let Some(target) = target.as_object_mut() else {
        return;
    };
    for key in CONTINUATION_SIGNAL_KEYS.iter().copied().chain([
        "has_more",
        "continuation_required",
        "continuation_hint",
        "truncated",
        "pagination",
    ]) {
        if let Some(value) = source.get(key) {
            target
                .entry(key.to_string())
                .or_insert_with(|| value.clone());
        }
    }
    if let Some(meta) = source.get("meta").and_then(Value::as_object) {
        for key in CONTINUATION_SIGNAL_KEYS.iter().copied().chain([
            "has_more",
            "continuation_required",
            "continuation_hint",
            "truncated",
        ]) {
            if let Some(value) = meta.get(key) {
                target
                    .entry(key.to_string())
                    .or_insert_with(|| value.clone());
            }
        }
    }
}

fn compact_execute_command_result_item(map: &Map<String, Value>) -> Option<Value> {
    if !map.contains_key("command") {
        return None;
    }
    let has_exec_result = map.contains_key("returncode")
        || map.get("stdout").and_then(Value::as_str).is_some()
        || map.get("stderr").and_then(Value::as_str).is_some();
    if !has_exec_result {
        return None;
    }
    let mut compacted = Map::new();
    for key in [
        "command",
        "command_session_id",
        "session_id",
        "status",
        "running",
        "truncated",
        "next_offset",
    ] {
        if let Some(value) = map.get(key) {
            compacted.insert(key.to_string(), value.clone());
        }
    }
    if let Some(returncode) = map.get("returncode").cloned() {
        compacted.insert("returncode".to_string(), returncode);
    }
    if let Some(stdout) = map.get("stdout").and_then(Value::as_str) {
        if !stdout.trim().is_empty() {
            compacted.insert("stdout".to_string(), Value::String(stdout.to_string()));
        }
    }
    if let Some(stderr) = map.get("stderr").and_then(Value::as_str) {
        if !stderr.trim().is_empty() {
            compacted.insert("stderr".to_string(), Value::String(stderr.to_string()));
        }
    }
    if compacted.is_empty() {
        None
    } else {
        Some(Value::Object(compacted))
    }
}

fn strip_compact_payload_noise(value: &mut Value, tool_name: &str) {
    let Value::Object(map) = value else {
        return;
    };
    for key in [
        "meta",
        "tool_call_id",
        "trace_id",
        "model_round",
        "user_round",
        "timestamp",
        "log_profile",
        "business_ok",
        "final_ok",
        "transport_ok",
    ] {
        map.remove(key);
    }
    // External payload fields are application data, even when their names look
    // like runtime metadata. Only known built-in envelopes have removable noise.
    let canonical = crate::services::tools::resolve_tool_name(tool_name);
    if !matches!(
        canonical.as_str(),
        "读取文件" | "搜索内容" | "列出文件" | "写入文件" | "执行命令"
    ) {
        return;
    }
    if let Some(data) = map.get_mut("data").and_then(Value::as_object_mut) {
        for key in [
            "meta",
            "budget",
            "scope",
            "scope_note",
            "resolved_path",
            "query_mode_inferred",
            "query_source",
            "query_used",
            "scanned_files",
            "file_pattern_items",
            "case_sensitive",
            "context_after",
            "context_before",
            "engine",
        ] {
            data.remove(key);
        }
    }
}

fn restore_compact_observation_path(compacted_map: &mut Map<String, Value>, raw_data: &Value) {
    let Some(path) = raw_data
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return;
    };
    let Some(data) = compacted_map.get_mut("data").and_then(Value::as_object_mut) else {
        return;
    };
    data.entry("path".to_string())
        .or_insert_with(|| Value::String(path.to_string()));
}

fn extract_observation_data(value: &Value, tool_name: &str) -> Value {
    let Value::Object(map) = value else {
        return value.clone();
    };
    if map.get("truncated").and_then(Value::as_bool) == Some(true) && map.contains_key("preview") {
        return compact_truncated_observation_wrapper(map);
    }
    if matches!(tool_name, "搜索内容" | "search_content") {
        if let Some(compacted_search) = compact_search_observation_data(map) {
            return compacted_search;
        }
    }
    if matches!(tool_name, "读取文件" | "read_file") {
        if let Some(compacted_read) = compact_read_file_observation_data(map) {
            return compacted_read;
        }
    }
    if let Some(structured_content) = map.get("structured_content") {
        if !structured_content.is_null() {
            return structured_content.clone();
        }
    }
    // Browser content can itself be JSON text. It must not replace its sibling
    // page identity, truncation state or persisted attachment references.
    if !map.contains_key("target_id") && !map.contains_key("content_blocks") {
        if let Some(parsed) = parse_json_from_content_text_blocks(value) {
            return parsed;
        }
    }
    value.clone()
}

fn compact_search_observation_data(map: &Map<String, Value>) -> Option<Value> {
    let has_matches = map.contains_key("hits") || map.contains_key("paths");
    if !has_matches || !map.contains_key("query") {
        return None;
    }
    let mut compacted = Map::new();
    for key in [
        "query",
        "query_mode",
        "path",
        "strategy",
        // Whether the exact phrase missed and only terms matched: without it the
        // caller cannot tell a real phrase hit from a fallback match.
        "fallback_applied",
        "returned_match_count",
        "matched_file_count",
        "files_only",
        "timeout_hit",
        "match_limit_hit",
        "file_limit_hit",
        // 命中条数与是否还有更多：调用方判断「是不是全量」不能只看文件数。
        "total_matches",
        "max_matches",
        "has_more",
        // 分页位置与单位：续页要能直接对上，不能只给 next_offset 却不说
        // 数的是文件还是命中行。
        "offset",
        "next_offset",
        "page_unit",
        "total_files",
        // 上下文名额：>0 表示只有前 N 个命中带 before/after，单个命中可以给足上下文。
        "context_match_limit",
    ] {
        if let Some(value) = map.get(key).filter(|value| !value.is_null()) {
            // 逐行命中是默认行为，files_only:false 只是噪声，不写进观察。
            if key == "files_only" && value.as_bool() == Some(false) {
                continue;
            }
            compacted.insert(key.to_string(), value.clone());
        }
    }
    if let Some(summary) = map.get("summary").and_then(Value::as_object) {
        let mut summary_compacted = Map::new();
        for key in ["focus_points", "matched_terms", "top_files", "next_hint"] {
            if let Some(value) = summary.get(key) {
                summary_compacted.insert(key.to_string(), value.clone());
            }
        }
        if !summary_compacted.is_empty() {
            compacted.insert("summary".to_string(), Value::Object(summary_compacted));
        }
    }
    if let Some(paths) = map.get("paths").and_then(Value::as_array) {
        let total = paths.len();
        let kept = paths
            .iter()
            .take(OBSERVATION_SEARCH_PATH_LIMIT)
            .filter_map(|path| path.as_str().map(|text| Value::String(text.to_string())))
            .collect::<Vec<_>>();
        if !kept.is_empty() {
            compacted.insert("paths".to_string(), Value::Array(kept));
            if total > OBSERVATION_SEARCH_PATH_LIMIT {
                compacted.insert(
                    "paths_omitted".to_string(),
                    json!(total - OBSERVATION_SEARCH_PATH_LIMIT),
                );
            }
        }
    }
    if let Some(hits) = map.get("hits").and_then(Value::as_array) {
        // 上下文只留给指定数量的命中时，这些命中可以带整段实现；否则沿用
        // 「每处两行」的取样，避免每个命中都把同样的上下文搬一遍。
        let context_line_limit = if map
            .get("context_match_limit")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            > 0
        {
            OBSERVATION_SEARCH_FOCUS_CONTEXT_LINE_LIMIT
        } else {
            OBSERVATION_SEARCH_CONTEXT_LINE_LIMIT
        };
        let mut compacted_hits = Vec::new();
        for hit in hits.iter().take(OBSERVATION_SEARCH_HIT_LIMIT) {
            let Some(hit_obj) = hit.as_object() else {
                continue;
            };
            let mut item = Map::new();
            for key in ["path", "line", "matched_terms"] {
                if let Some(value) = hit_obj.get(key) {
                    item.insert(key.to_string(), value.clone());
                }
            }
            if let Some(content) = hit_obj
                .get("content")
                .or_else(|| hit_obj.get("content_head"))
                .and_then(Value::as_str)
            {
                let (content_head, omitted_chars) =
                    truncate_text_head(content, OBSERVATION_SEARCH_CONTENT_HEAD_CHARS);
                if !content_head.trim().is_empty() {
                    item.insert("content_head".to_string(), Value::String(content_head));
                }
                if omitted_chars > 0 {
                    item.insert("content_omitted_chars".to_string(), json!(omitted_chars));
                }
            }
            if let Some(omitted) = hit_obj.get("content_omitted_chars") {
                item.entry("content_omitted_chars".to_string())
                    .or_insert_with(|| omitted.clone());
            }
            if let Some(content_head) = hit_obj.get("content_head").and_then(Value::as_str) {
                item.insert(
                    "content_head".to_string(),
                    Value::String(content_head.to_string()),
                );
            }
            for key in ["before", "after"] {
                let Some(lines) = hit_obj.get(key).and_then(Value::as_array) else {
                    continue;
                };
                let compacted_lines = lines
                    .iter()
                    .take(context_line_limit)
                    .filter_map(|line| {
                        let line_obj = line.as_object()?;
                        let line_no = line_obj.get("line").cloned().unwrap_or(Value::Null);
                        let content = line_obj.get("content").and_then(Value::as_str)?;
                        let (content, _) =
                            truncate_text_head(content, OBSERVATION_SEARCH_CONTEXT_LINE_CHARS);
                        Some(json!({"line": line_no, "content": content}))
                    })
                    .collect::<Vec<_>>();
                if !compacted_lines.is_empty() {
                    item.insert(key.to_string(), Value::Array(compacted_lines));
                }
            }
            if !item.is_empty() {
                compacted_hits.push(Value::Object(item));
            }
        }
        if hits.len() > OBSERVATION_SEARCH_HIT_LIMIT {
            compacted_hits.push(build_omitted_items_marker(
                hits.len().saturating_sub(OBSERVATION_SEARCH_HIT_LIMIT),
            ));
        }
        if !compacted_hits.is_empty() {
            compacted.insert("hits".to_string(), Value::Array(compacted_hits));
        }
    }
    // `matches` is a legacy flat representation. Do not send it alongside
    // structured hits: that duplicates the same evidence and costs tokens.
    if let Some(matches) = map
        .get("matches")
        .and_then(Value::as_array)
        .filter(|_| !map.get("hits").is_some_and(Value::is_array))
    {
        let mut compacted_matches = matches
            .iter()
            .take(OBSERVATION_SEARCH_HIT_LIMIT)
            .cloned()
            .collect::<Vec<_>>();
        if matches.len() > OBSERVATION_SEARCH_HIT_LIMIT {
            compacted_matches.push(build_omitted_items_marker(
                matches.len().saturating_sub(OBSERVATION_SEARCH_HIT_LIMIT),
            ));
        }
        if !compacted_matches.is_empty() {
            compacted.insert("matches".to_string(), Value::Array(compacted_matches));
        }
    }
    Some(Value::Object(compacted))
}

fn compact_read_file_observation_data(map: &Map<String, Value>) -> Option<Value> {
    if !map.get("files").is_some_and(Value::is_array)
        && !map
            .get("meta")
            .and_then(|meta| meta.get("files"))
            .is_some_and(Value::is_array)
    {
        return None;
    }
    let content = map.get("content").and_then(Value::as_str)?;
    let mut compacted = Map::new();
    let (clean_content, read_output_omitted_bytes) = strip_read_output_truncation_notice(content);
    compacted.insert("content".to_string(), Value::String(clean_content));
    if let Some(hint) = map
        .get("patch_usage_hint")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        compacted.insert(
            "patch_usage_hint".to_string(),
            Value::String(hint.to_string()),
        );
    }
    if map.get("continuation_required").and_then(Value::as_bool) == Some(true) {
        compacted.insert("continuation_required".to_string(), Value::Bool(true));
        if let Some(hint) = map
            .get("continuation_hint")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            compacted.insert(
                "continuation_hint".to_string(),
                Value::String(hint.to_string()),
            );
        }
    }
    if let Some(omitted_bytes) = read_output_omitted_bytes {
        compacted.insert(
            "read_output_omitted_bytes".to_string(),
            json!(omitted_bytes),
        );
        compacted.insert("continuation_required".to_string(), Value::Bool(true));
        compacted.insert(
            "continuation_hint".to_string(),
            Value::String(TRUNCATION_CONTINUATION_HINT.to_string()),
        );
    }
    for key in [
        "read_output_omitted_bytes",
        "continuation_required",
        "continuation_hint",
        "read_lines",
        "total_lines",
        "content_start_line",
        "returned_bytes",
        "output_budget_omitted_bytes",
        "truncation_reason",
        "has_more",
        "next_line",
        "repeated_paging",
        "reused_files",
        "reused_body_bytes",
    ] {
        if let Some(value) = map.get(key).filter(|value| !value.is_null()) {
            compacted.insert(key.to_string(), value.clone());
        }
    }
    // `truncation_reason` supersedes the old booleans. Only surface
    // `output_budget_hit` for producers that have not migrated yet, so the
    // model never has to reconcile `output_budget_hit: true` with
    // `truncated_by_size: false` in the same payload.
    if !map.contains_key("truncation_reason") {
        if let Some(value) = map
            .get("output_budget_hit")
            .filter(|value| !value.is_null())
        {
            compacted.insert("output_budget_hit".to_string(), value.clone());
        }
    }
    let files = map.get("files").and_then(Value::as_array).or_else(|| {
        map.get("meta")
            .and_then(Value::as_object)
            .and_then(|meta| meta.get("files"))
            .and_then(Value::as_array)
    });
    if let Some(files) = files {
        let mut file_entries = Vec::new();
        for file in files.iter().take(OBSERVATION_READ_FILE_LIMIT) {
            let Some(file_obj) = file.as_object() else {
                continue;
            };
            let mut item = Map::new();
            for key in [
                "path",
                "mode",
                "effective_ranges",
                "content_start_line",
                "pattern",
                "match_count",
                "matches_truncated",
                "outline_entries",
                "outline_truncated",
                "next_outline",
                "suggested_ranges",
                "read_lines",
                "total_lines",
                "request_satisfied",
                "complete",
                "unchanged",
                "reused_from",
                "reused_body_bytes",
            ] {
                if let Some(value) = file_obj.get(key).filter(|value| !value.is_null()) {
                    item.insert(key.to_string(), value.clone());
                }
            }
            // A `false` next to `truncation_reason: output_budget` reads like a
            // contradiction. Only the affirmative case carries information.
            if file_obj.get("truncated_by_size").and_then(Value::as_bool) == Some(true) {
                item.insert("truncated_by_size".to_string(), Value::Bool(true));
            }
            if !item.is_empty() {
                file_entries.push(Value::Object(item));
            }
        }
        if files.len() > OBSERVATION_READ_FILE_LIMIT {
            file_entries.push(build_omitted_items_marker(
                files.len().saturating_sub(OBSERVATION_READ_FILE_LIMIT),
            ));
        }
        if !file_entries.is_empty() {
            compacted.insert("files".to_string(), Value::Array(file_entries));
        }
    }
    fit_read_file_content_to_observation_budget(&mut compacted);
    Some(Value::Object(compacted))
}

fn compact_apply_patch_observation_data(map: &Map<String, Value>) -> Option<Value> {
    if !map.contains_key("changed_files")
        && !map.contains_key("files")
        && !map.contains_key("hunks_applied")
    {
        return None;
    }
    let mut compacted = Map::new();
    for key in [
        "dry_run",
        "changed_files",
        "added",
        "updated",
        "deleted",
        "moved",
        "hunks_applied",
        "added_lines",
        "deleted_lines",
        "no_effect_updates",
        "path",
        "receipt",
        "sha256",
        "lines",
        "syntax",
        "check",
        "history",
        "unified_diff",
        "unified_diff_truncated",
    ] {
        if let Some(value) = map.get(key) {
            compacted.insert(key.to_string(), value.clone());
        }
    }
    if let Some(files) = map.get("files").and_then(Value::as_array) {
        let mut compacted_files = Vec::new();
        for file in files.iter().take(12) {
            let Some(file_obj) = file.as_object() else {
                continue;
            };
            let mut item = Map::new();
            for key in ["action", "path", "to_path", "hunks"] {
                if let Some(value) = file_obj.get(key) {
                    item.insert(key.to_string(), value.clone());
                }
            }
            if !item.is_empty() {
                compacted_files.push(Value::Object(item));
            }
        }
        if files.len() > 12 {
            compacted_files.push(build_omitted_items_marker(files.len().saturating_sub(12)));
        }
        if !compacted_files.is_empty() {
            compacted.insert("files".to_string(), Value::Array(compacted_files));
        }
    }
    Some(Value::Object(compacted))
}

fn fit_read_file_content_to_observation_budget(compacted: &mut Map<String, Value>) {
    let Some(content) = compacted
        .get("content")
        .and_then(Value::as_str)
        .map(ToString::to_string)
    else {
        return;
    };
    let full_content = content.clone();
    let mut overhead = compacted.clone();
    overhead.remove("content");
    let content_budget = OBSERVATION_MAX_CHARS
        .saturating_sub(estimate_tool_result_chars(&Value::Object(overhead)))
        .saturating_sub("content".chars().count());
    let minimum_marker_budget = TOOL_RESULT_TRUNCATION_MARKER
        .chars()
        .count()
        .saturating_add(32);
    let content_budget = content_budget.max(minimum_marker_budget);
    let truncated = truncate_tool_result_string_to_budget(
        &content,
        content_budget,
        TOOL_RESULT_TRUNCATION_MARKER,
    );
    if truncated == content {
        return;
    }
    let (content_head, omitted_chars) = truncate_text_head(&content, 1200);
    compacted.insert("content".to_string(), Value::String(truncated));
    if !content_head.trim().is_empty() {
        compacted.insert("content_head".to_string(), Value::String(content_head));
    }
    // 观察预算把整份读取折叠时，先给一份 API 索引/结构大纲，模型可以按行号
    // 直接续读，而不是为了找入口再整份额外读一遍。
    let (entries, total) = crate::services::tools::read_outline::read_outline(&full_content, 16);
    if !entries.is_empty() {
        let index = entries
            .into_iter()
            .map(|(line, text)| {
                let mut text = text.trim().to_string();
                if text.chars().count() > 120 {
                    text = text.chars().take(120).collect::<String>() + "…";
                }
                json!({ "line": line, "text": text })
            })
            .collect::<Vec<_>>();
        compacted.insert("api_index".to_string(), Value::Array(index));
        compacted.insert("api_index_truncated".to_string(), Value::Bool(total > 16));
        if let Some(path) = compacted
            .get("files")
            .and_then(Value::as_array)
            .filter(|files| files.len() == 1)
            .and_then(|files| files.first())
            .and_then(|file| file.get("path"))
            .and_then(Value::as_str)
        {
            compacted.insert(
                "api_index_file".to_string(),
                Value::String(path.to_string()),
            );
        }
    }
    if omitted_chars > 0 {
        compacted.insert("content_omitted_chars".to_string(), json!(omitted_chars));
    }
    compacted.insert("continuation_required".to_string(), Value::Bool(true));
    // The observation budget is now the single reason this preview ends here.
    compacted.insert(
        "truncation_reason".to_string(),
        Value::String("observation_budget".to_string()),
    );
    compacted
        .entry("continuation_hint".to_string())
        .or_insert_with(|| Value::String(TRUNCATION_CONTINUATION_HINT.to_string()));
}

fn strip_read_output_truncation_notice(content: &str) -> (String, Option<u64>) {
    let Some(start) = content.rfind(READ_OUTPUT_TRUNCATION_PREFIX) else {
        return (content.to_string(), None);
    };
    let notice = &content[start..];
    if !notice.ends_with(READ_OUTPUT_TRUNCATION_SUFFIX) {
        return (content.to_string(), None);
    }
    let number_start = READ_OUTPUT_TRUNCATION_PREFIX.len();
    let number_end = notice
        .len()
        .saturating_sub(READ_OUTPUT_TRUNCATION_SUFFIX.len());
    let omitted = notice
        .get(number_start..number_end)
        .and_then(|value| value.trim().parse::<u64>().ok());
    let mut cleaned = content[..start].trim_end_matches('\n').to_string();
    if cleaned.is_empty() {
        cleaned = content.to_string();
    }
    (cleaned, omitted)
}

fn build_omitted_items_marker(omitted_items: usize) -> Value {
    json!({
        "__truncated": true,
        "omitted_items": omitted_items,
    })
}

fn compact_tabular_observation_data(value: &mut Value) {
    let Value::Object(map) = value else {
        return;
    };
    let Some(rows) = map.get_mut("rows").and_then(Value::as_array_mut) else {
        return;
    };
    if rows.len() <= OBSERVATION_TABLE_SAMPLE_ROWS {
        return;
    }
    let original_len = rows.len();
    rows.truncate(OBSERVATION_TABLE_SAMPLE_ROWS);
    // Keep a tiny head sample only; large tabular payloads should stay in tools/files,
    // not be replayed through the model context page by page.
    map.insert(
        "rows_sampled".to_string(),
        json!(OBSERVATION_TABLE_SAMPLE_ROWS.min(original_len)),
    );
    map.insert(
        "rows_omitted".to_string(),
        json!(original_len.saturating_sub(OBSERVATION_TABLE_SAMPLE_ROWS)),
    );
}

fn compact_truncated_observation_wrapper(map: &Map<String, Value>) -> Value {
    let mut compacted = Map::new();
    for key in [
        "truncated",
        "original_chars",
        "truncation_reasons",
        "continuation_required",
        "continuation_hint",
        "exit_code",
        "truncation_scope",
        "recoverable",
        "recovery_hint",
        "original_bytes",
        "omitted_bytes",
    ] {
        if let Some(value) = map.get(key) {
            compacted.insert(key.to_string(), value.clone());
        }
    }
    if let Some(preview) = map.get("preview").and_then(Value::as_str) {
        // Keep wrapper previews close to the observation budget so the model
        // still sees the overall shape of a large tool result.
        let preview_budget_chars = OBSERVATION_MAX_CHARS.saturating_sub(
            estimate_tool_result_chars(&Value::Object(compacted.clone()))
                .saturating_add("preview".chars().count()),
        );
        compacted.insert(
            "preview".to_string(),
            Value::String(truncate_tool_result_string_to_budget(
                preview,
                preview_budget_chars,
                TOOL_RESULT_TRUNCATION_MARKER,
            )),
        );
    }
    Value::Object(compacted)
}

fn parse_json_from_content_text_blocks(value: &Value) -> Option<Value> {
    let content = value.get("content")?.as_array()?;
    if content.len() != 1 {
        return None;
    }
    let block = content.first()?.as_object()?;
    if block.get("type").and_then(Value::as_str) != Some("text") {
        return None;
    }
    let text = block.get("text").and_then(Value::as_str)?.trim();
    if text.is_empty() {
        return None;
    }
    serde_json::from_str::<Value>(text).ok()
}

pub(super) fn truncate_tool_result_string(
    value: &str,
    head_chars: usize,
    tail_chars: usize,
    marker: &str,
) -> String {
    let value_len = value.chars().count();
    if value_len <= head_chars + tail_chars {
        return value.to_string();
    }
    let head_chars = head_chars.min(value_len);
    let tail_chars = tail_chars.min(value_len.saturating_sub(head_chars));
    let mut output = String::new();
    output.extend(value.chars().take(head_chars));
    output.push_str(marker);
    if tail_chars > 0 {
        output.extend(value.chars().skip(value_len - tail_chars).take(tail_chars));
    }
    output
}

fn truncate_tool_result_string_to_budget(value: &str, budget_chars: usize, marker: &str) -> String {
    let value_len = value.chars().count();
    if value_len <= budget_chars {
        return value.to_string();
    }
    let marker_chars = marker.chars().count();
    if budget_chars <= marker_chars {
        return marker.chars().take(budget_chars).collect();
    }
    let visible_chars = budget_chars.saturating_sub(marker_chars);
    let head_chars = visible_chars / 2;
    let tail_chars = visible_chars.saturating_sub(head_chars);
    truncate_tool_result_string(value, head_chars, tail_chars, marker)
}

fn truncate_text_head(value: &str, max_chars: usize) -> (String, usize) {
    let chars = value.chars().collect::<Vec<_>>();
    if chars.len() <= max_chars {
        return (value.to_string(), 0);
    }
    let head = chars.iter().take(max_chars).collect::<String>();
    (head, chars.len().saturating_sub(max_chars))
}

fn truncate_observation_data(
    value: &mut Value,
    head_chars: usize,
    tail_chars: usize,
    marker: &str,
    array_limit: usize,
) -> bool {
    match value {
        Value::String(text) => {
            if text.chars().count() > head_chars + tail_chars {
                *text = truncate_tool_result_string(text, head_chars, tail_chars, marker);
                true
            } else {
                false
            }
        }
        Value::Array(items) => {
            let mut truncated = false;
            // Semantic projections may already have inserted an explicit
            // omission marker with a tool-specific limit (for example the
            // browser keeps 32 refs plus one marker). Do not apply the
            // generic 32-item sampler again and silently discard that marker.
            let has_omission_marker = items
                .last()
                .and_then(Value::as_object)
                .and_then(|marker| marker.get("__truncated"))
                .and_then(Value::as_bool)
                == Some(true);
            if items.len() > array_limit && !has_omission_marker {
                let original_len = items.len();
                let head_items = OBSERVATION_ARRAY_HEAD_ITEMS.min(original_len);
                let tail_items = OBSERVATION_ARRAY_TAIL_ITEMS.min(original_len - head_items);
                let omitted = original_len.saturating_sub(head_items + tail_items);
                let mut compacted = Vec::with_capacity(head_items + tail_items + 1);
                compacted.extend(items.iter().take(head_items).cloned());
                compacted.push(build_omitted_items_marker(omitted));
                if tail_items > 0 {
                    compacted.extend(items.iter().skip(original_len - tail_items).cloned());
                }
                *items = compacted;
                truncated = true;
            }
            for item in items.iter_mut() {
                if truncate_observation_data(item, head_chars, tail_chars, marker, array_limit) {
                    truncated = true;
                }
            }
            truncated
        }
        Value::Object(map) => {
            let mut truncated = false;
            for (key, inner) in map.iter_mut() {
                // Opaque tokens must stay byte-for-byte intact. The final
                // envelope budget may omit a whole field, never mutate it.
                if CONTINUATION_SIGNAL_KEYS.contains(&key.as_str()) {
                    continue;
                }
                if truncate_observation_data(inner, head_chars, tail_chars, marker, array_limit) {
                    truncated = true;
                }
            }
            truncated
        }
        _ => false,
    }
}

pub(super) fn compact_large_tool_result_data(
    value: &Value,
    original_chars: usize,
    head_chars: usize,
    tail_chars: usize,
    marker: &str,
    continuation_supported: bool,
    truncation_reasons: &[String],
) -> Value {
    let serialized = serde_json::to_string(value).unwrap_or_else(|_| value.to_string());
    let mut payload = Map::new();
    payload.insert("truncated".to_string(), Value::Bool(true));
    payload.insert("original_chars".to_string(), json!(original_chars));
    if !truncation_reasons.is_empty() {
        payload.insert(
            "truncation_reasons".to_string(),
            Value::Array(
                truncation_reasons
                    .iter()
                    .cloned()
                    .map(Value::String)
                    .collect(),
            ),
        );
    }
    if continuation_supported {
        payload.insert("continuation_required".to_string(), Value::Bool(true));
        payload.insert(
            "continuation_hint".to_string(),
            Value::String(TRUNCATION_CONTINUATION_HINT.to_string()),
        );
    }
    if let Some(exit_code) = extract_exit_code(value) {
        payload.insert("exit_code".to_string(), json!(exit_code));
    }
    let max_chars = head_chars.saturating_add(tail_chars);
    let preview_budget = max_chars
        .saturating_sub(estimate_tool_result_chars(&Value::Object(payload.clone())))
        .saturating_sub("preview".chars().count());
    let preview = truncate_tool_result_string_to_budget(&serialized, preview_budget, marker);
    payload.insert("preview".to_string(), Value::String(preview));
    Value::Object(payload)
}

pub(super) fn append_truncation_reason(reasons: &mut Vec<String>, reason: &str) {
    if reasons.iter().any(|item| item == reason) {
        return;
    }
    reasons.push(reason.to_string());
}

pub(super) fn dedupe_truncation_reasons(reasons: &mut Vec<String>) {
    let mut deduped = Vec::with_capacity(reasons.len());
    for reason in reasons.iter() {
        if deduped.iter().any(|item: &String| item == reason) {
            continue;
        }
        deduped.push(reason.clone());
    }
    *reasons = deduped;
}

pub(super) fn collect_truncation_reasons_from_value(value: &Value, marker: &str) -> Vec<String> {
    let mut reasons = Vec::new();
    if value_contains_omitted_items_marker(value) {
        append_truncation_reason(&mut reasons, "array_items");
    }
    if value_contains_string_truncation_marker(value, marker) {
        append_truncation_reason(&mut reasons, "string_chars");
    }
    reasons
}

fn value_contains_omitted_items_marker(value: &Value) -> bool {
    match value {
        Value::Object(map) => {
            if map.get("__truncated").and_then(Value::as_bool) == Some(true)
                && map
                    .get("omitted_items")
                    .and_then(Value::as_u64)
                    .unwrap_or_default()
                    > 0
            {
                return true;
            }
            map.values().any(value_contains_omitted_items_marker)
        }
        Value::Array(items) => items.iter().any(value_contains_omitted_items_marker),
        _ => false,
    }
}

fn value_contains_string_truncation_marker(value: &Value, marker: &str) -> bool {
    match value {
        Value::String(text) => text.contains(marker),
        Value::Array(items) => items
            .iter()
            .any(|item| value_contains_string_truncation_marker(item, marker)),
        Value::Object(map) => map
            .values()
            .any(|item| value_contains_string_truncation_marker(item, marker)),
        _ => false,
    }
}

pub(super) fn estimate_tool_result_chars(value: &Value) -> usize {
    match value {
        Value::String(text) => text.chars().count(),
        Value::Number(num) => num.to_string().chars().count(),
        Value::Bool(flag) => {
            if *flag {
                4
            } else {
                5
            }
        }
        Value::Null => 4,
        Value::Array(items) => items.iter().map(estimate_tool_result_chars).sum(),
        Value::Object(map) => map
            .iter()
            .map(|(key, value)| key.chars().count() + estimate_tool_result_chars(value))
            .sum(),
    }
}

fn parse_exit_code(value: &Value) -> Option<i64> {
    match value {
        Value::Number(num) => num.as_i64().or_else(|| num.as_u64().map(|val| val as i64)),
        Value::String(text) => text.trim().parse::<i64>().ok(),
        _ => None,
    }
}

pub(super) fn extract_exit_code(value: &Value) -> Option<i64> {
    let obj = value.as_object()?;
    for key in [
        "exit_code",
        "exitCode",
        "returncode",
        "return_code",
        "status_code",
    ] {
        if let Some(code) = obj.get(key).and_then(parse_exit_code) {
            return Some(code);
        }
    }
    if let Some(Value::Array(items)) = obj.get("results") {
        for item in items {
            let Some(result) = item.as_object() else {
                continue;
            };
            for key in [
                "exit_code",
                "exitCode",
                "returncode",
                "return_code",
                "status_code",
            ] {
                if let Some(code) = result.get(key).and_then(parse_exit_code) {
                    return Some(code);
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod android_projection_tests {
    use super::project_success_observation_data;
    use serde_json::json;

    #[test]
    fn android_screen_keeps_capture_metadata() {
        let projected = project_success_observation_data(
            "android_screen",
            &json!({
                "action": "capture",
                "state": "completed",
                "action_applied": true,
                "path": "/tmp/shot.png",
                "width": 1080,
                "height": 2400,
                "screenshot_bytes": 9,
                "message": ""
            }),
        )
        .expect("android screen projection");
        assert_eq!(projected["path"], json!("/tmp/shot.png"));
        assert_eq!(projected["height"], json!(2400));
        assert_eq!(projected["action_applied"], json!(true));
        assert!(projected.get("message").is_none());
    }

    #[test]
    fn desktop_control_projection_keeps_coordinate_space_and_observation_error() {
        let projected = project_success_observation_data(
            "desktop_control",
            &json!({
                "action": "left_click",
                "action_applied": true,
                "observation_stable": true,
                "normalized_width": 1000,
                "normalized_height": 563,
                "center_norm": [10, 20],
                "center_screen": [19, 38],
                "screenshot_bytes": 424860,
                "screenshot_download_url": "/wunder/temp_dir/download?filename=x.png",
                "screenshot_artifact": {"id": "x.png", "mime": "image/png", "bytes": 424860}
            }),
        )
        .expect("desktop projection");
        assert_eq!(projected["normalized_height"], json!(563));
        assert_eq!(projected["screenshot_artifact"]["id"], json!("x.png"));
        assert!(projected.get("center_screen").is_none());
        assert!(projected.get("screenshot_bytes").is_none());

        let failed = project_success_observation_data(
            "desktop_control",
            &json!({
                "action": "left_click",
                "action_applied": true,
                "observation_stable": false,
                "observation_error": "capture failed",
                "next_step": "call wait first",
                "normalized_width": 1000,
                "normalized_height": 563
            }),
        )
        .expect("desktop projection without frame");
        assert_eq!(failed["observation_error"], json!("capture failed"));
        assert_eq!(failed["next_step"], json!("call wait first"));
        assert_eq!(failed["action_applied"], json!(true));
    }

    #[test]
    fn android_notification_lists_stay_bounded() {
        let items = (0..60)
            .map(|index| {
                json!({
                    "package": "com.example.app",
                    "title": "title",
                    "text": "",
                    "post_time": index,
                    "key": "key",
                    "can_dismiss": true
                })
            })
            .collect::<Vec<_>>();
        let projected = project_success_observation_data(
            "android_notifications",
            &json!({
                "action": "list",
                "state": "completed",
                "count": 60,
                "total": 60,
                "notifications": items
            }),
        )
        .expect("android notification projection");
        assert_eq!(
            projected["notifications"].as_array().map(Vec::len),
            Some(50)
        );
        assert!(projected["notifications"][0].get("text").is_none());
    }
}

#[cfg(test)]
mod tests;
