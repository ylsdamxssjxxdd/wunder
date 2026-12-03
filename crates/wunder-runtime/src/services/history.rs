// 历史管理：加载对话历史、压缩摘要与产物索引。
use crate::config::LlmModelConfig;
use crate::core::blocking;
use crate::i18n;
use crate::orchestrator_constants::{
    ARTIFACT_INDEX_MAX_ITEMS, COMPACTION_META_TYPE, COMPACTION_OUTPUT_RESERVE, COMPACTION_RATIO,
    COMPACTION_REPLACEMENT_HISTORY_META_KEY, COMPACTION_SAFETY_MARGIN, DEFAULT_MAX_OUTPUT_TOKENS,
    INTERNAL_USER_FLAG, MODEL_CONTEXT_INTERNAL_META_TYPE, OBSERVATION_PREFIX,
};
use crate::prompting::read_prompt_template;
use crate::tools::resolve_tool_name;
use crate::workspace::WorkspaceManager;
use chrono::DateTime;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

pub struct HistoryManager;

const FINAL_RESPONSE_TOOL_NAME: &str = "final_response";
const A2UI_TOOL_NAME: &str = "a2ui";

impl HistoryManager {
    pub fn format_compaction_summary(summary: &str) -> String {
        let cleaned = summary.trim();
        let mut output = if cleaned.is_empty() {
            i18n::t("memory.empty_summary")
        } else {
            cleaned.to_string()
        };
        let prefixes = i18n::get_known_prefixes("history.compaction_prefix");
        if !prefixes.iter().any(|prefix| output.starts_with(prefix)) {
            output = format!("{}\n{output}", i18n::t("history.compaction_prefix"));
        }
        output
    }

    pub fn format_artifact_index(content: &str) -> String {
        let cleaned = content.trim();
        if cleaned.is_empty() {
            return String::new();
        }
        let prefixes = i18n::get_known_prefixes("history.artifact_prefix");
        if prefixes.iter().any(|prefix| cleaned.starts_with(prefix)) {
            return cleaned.to_string();
        }
        format!("{}\n{cleaned}", i18n::t("history.artifact_prefix"))
    }

    pub fn is_compaction_summary_item(item: &Value) -> bool {
        let meta_type = item
            .get("meta")
            .and_then(Value::as_object)
            .and_then(|meta| meta.get("type"))
            .and_then(Value::as_str);
        if meta_type == Some(COMPACTION_META_TYPE) {
            return true;
        }
        let content = item.get("content").and_then(Value::as_str).unwrap_or("");
        let prefixes = i18n::get_known_prefixes("history.compaction_prefix");
        prefixes.iter().any(|prefix| content.starts_with(prefix))
    }

    pub fn load_compaction_prompt() -> String {
        let path = Path::new("prompts/compact_prompt.txt");
        let prompt = read_prompt_template(path).trim().to_string();
        if prompt.is_empty() {
            i18n::t("history.compaction_prompt_fallback")
        } else {
            prompt
        }
    }

    /// Token budget at which this model's history is compacted. It always
    /// exists: a model without a declared window is measured against the
    /// built-in default, because treating "unknown" as "never compact" lets a
    /// thread grow until the provider rejects the request.
    pub fn get_auto_compact_limit(llm_config: &LlmModelConfig) -> i64 {
        let max_context = llm_config.effective_max_context() as i64;
        let ratio_limit = (max_context as f64 * COMPACTION_RATIO) as i64;
        let reserve_output = llm_config
            .max_output
            .and_then(|value| if value > 0 { Some(value as i64) } else { None })
            .unwrap_or(DEFAULT_MAX_OUTPUT_TOKENS)
            .max(COMPACTION_OUTPUT_RESERVE);
        let hard_limit = max_context - reserve_output - COMPACTION_SAFETY_MARGIN;
        if hard_limit <= 0 {
            return max_context.max(1).min(ratio_limit.max(1));
        }
        hard_limit.min(ratio_limit.max(1)).max(1)
    }

    pub fn get_item_timestamp(item: &Value) -> Option<f64> {
        parse_timestamp(item.get("timestamp"))
    }

    pub fn load_history_messages(
        &self,
        workspace: &WorkspaceManager,
        user_id: &str,
        session_id: &str,
        max_items: i64,
    ) -> Vec<Value> {
        let history = workspace
            .load_execution_history(user_id, session_id, "", max_items)
            .unwrap_or_default();
        // Canonical execution context already expands the latest checkpoint.
        // Replaying display-history markers again would interpret a normal
        // summary-prefixed user message as another context reset.
        history
            .iter()
            .filter_map(|item| build_message_from_item(item, true))
            .collect()
    }

    pub async fn load_history_messages_async(
        &self,
        workspace: Arc<WorkspaceManager>,
        user_id: String,
        session_id: String,
        max_items: i64,
    ) -> Vec<Value> {
        blocking::run_fs("services.history.load_messages", move || {
            let manager = HistoryManager;
            Ok(manager.load_history_messages(&workspace, &user_id, &session_id, max_items))
        })
        .await
        .unwrap_or_default()
    }

    pub async fn load_execution_messages_async(
        &self,
        workspace: Arc<WorkspaceManager>,
        user_id: String,
        session_id: String,
        turn_id: String,
    ) -> anyhow::Result<Vec<Value>> {
        blocking::run_fs("services.history.load_execution_messages", move || {
            let history = workspace.load_execution_history(&user_id, &session_id, &turn_id, 0)?;
            Ok(history
                .iter()
                .filter_map(|item| build_message_from_item(item, true))
                .collect())
        })
        .await
    }

    pub fn build_compaction_candidates(history: &[Value]) -> (Vec<Value>, Vec<Value>) {
        let mut items = Vec::new();
        let mut messages = Vec::new();
        for item in materialize_history_items(history) {
            if let Some(message) = build_message_from_item(&item, true) {
                items.push(item.clone());
                messages.push(message);
            }
        }
        (items, messages)
    }

    pub fn load_artifact_index_message(
        &self,
        workspace: &WorkspaceManager,
        user_id: &str,
        session_id: &str,
    ) -> String {
        let artifacts = workspace
            .load_artifact_logs(user_id, session_id, ARTIFACT_INDEX_MAX_ITEMS)
            .unwrap_or_default();
        let text = self.build_artifact_index_text(&artifacts);
        Self::format_artifact_index(&text)
    }

    pub fn build_artifact_index_text(&self, artifacts: &[Value]) -> String {
        if artifacts.is_empty() {
            return String::new();
        }
        let mut file_reads = Vec::new();
        let mut file_changes: HashMap<String, Vec<String>> = HashMap::new();
        let mut commands = Vec::new();
        let mut scripts = Vec::new();
        let mut failures = Vec::new();
        let action_labels = HashMap::from([
            ("read", i18n::t("history.action.read")),
            ("write", i18n::t("history.action.write")),
            ("replace", i18n::t("history.action.replace")),
            ("edit", i18n::t("history.action.edit")),
            ("execute", i18n::t("history.action.execute")),
            ("run", i18n::t("history.action.run")),
        ]);

        for entry in artifacts {
            let kind = entry
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let action = entry
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let name = entry
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let ok = entry.get("ok").and_then(Value::as_bool).unwrap_or(true);
            let error = entry
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let meta = entry.get("meta").and_then(Value::as_object);
            if !error.is_empty() || !ok {
                let label = if !name.is_empty() {
                    name.to_string()
                } else {
                    entry
                        .get("tool")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_string()
                };
                if !label.is_empty() {
                    let failure_text = if error.is_empty() {
                        i18n::t("history.failure.execution")
                    } else {
                        error.to_string()
                    };
                    failures.push(format!("{label}: {failure_text}"));
                }
            }
            if name.is_empty() {
                continue;
            }
            match kind {
                "file" => {
                    if action == "read" {
                        file_reads.push(name.to_string());
                    } else {
                        let actions = file_changes.entry(name.to_string()).or_default();
                        let action_label =
                            action_labels.get(action).cloned().unwrap_or_else(|| {
                                if action.is_empty() {
                                    i18n::t("history.action.unknown")
                                } else {
                                    action.to_string()
                                }
                            });
                        if !actions.contains(&action_label) {
                            actions.push(action_label);
                        }
                    }
                }
                "command" => {
                    let returncode = meta
                        .and_then(|meta| meta.get("returncode"))
                        .and_then(Value::as_i64);
                    let suffix = returncode
                        .map(|rc| format!("(rc={rc})"))
                        .unwrap_or_default();
                    commands.push(format!("{name}{suffix}"));
                }
                "script" => {
                    let returncode = meta
                        .and_then(|meta| meta.get("returncode"))
                        .and_then(Value::as_i64);
                    let suffix = returncode
                        .map(|rc| format!("(rc={rc})"))
                        .unwrap_or_default();
                    scripts.push(format!("{name}{suffix}"));
                }
                _ => {}
            }
        }

        let file_reads = unique_in_order(file_reads);
        let commands = unique_in_order(commands);
        let scripts = unique_in_order(scripts);
        let failures = unique_in_order(failures);
        let mut file_change_items = Vec::new();
        for (path, actions) in file_changes {
            let action_text = if actions.is_empty() {
                i18n::t("history.action.unknown")
            } else {
                actions.join("/")
            };
            file_change_items.push(format!("{path}({action_text})"));
        }
        let file_change_items = unique_in_order(file_change_items);

        let list_limit = 12;
        let mut lines = vec![i18n::t("history.artifact_prefix")];
        if !file_reads.is_empty() {
            lines.push(i18n::t_with_params(
                "history.summary.file_reads",
                &HashMap::from([
                    ("count".to_string(), file_reads.len().to_string()),
                    (
                        "items".to_string(),
                        format_index_items(&file_reads, list_limit),
                    ),
                ]),
            ));
        }
        if !file_change_items.is_empty() {
            lines.push(i18n::t_with_params(
                "history.summary.file_changes",
                &HashMap::from([
                    ("count".to_string(), file_change_items.len().to_string()),
                    (
                        "items".to_string(),
                        format_index_items(&file_change_items, list_limit),
                    ),
                ]),
            ));
        }
        if !commands.is_empty() {
            lines.push(i18n::t_with_params(
                "history.summary.command_runs",
                &HashMap::from([
                    ("count".to_string(), commands.len().to_string()),
                    (
                        "items".to_string(),
                        format_index_items(&commands, list_limit),
                    ),
                ]),
            ));
        }
        if !scripts.is_empty() {
            lines.push(i18n::t_with_params(
                "history.summary.script_runs",
                &HashMap::from([
                    ("count".to_string(), scripts.len().to_string()),
                    (
                        "items".to_string(),
                        format_index_items(&scripts, list_limit),
                    ),
                ]),
            ));
        }
        if !failures.is_empty() {
            lines.push(i18n::t_with_params(
                "history.summary.failures",
                &HashMap::from([
                    ("count".to_string(), failures.len().to_string()),
                    (
                        "items".to_string(),
                        format_index_items(&failures, list_limit),
                    ),
                ]),
            ));
        }
        lines.join("\n")
    }
}

fn unique_in_order(items: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut output = Vec::new();
    for item in items {
        if item.is_empty() || seen.contains(&item) {
            continue;
        }
        seen.insert(item.clone());
        output.push(item);
    }
    output
}

fn format_index_items(items: &[String], limit: usize) -> String {
    if items.is_empty() {
        return String::new();
    }
    let total = items.len();
    let display = items.iter().take(limit).cloned().collect::<Vec<_>>();
    let suffix = if total > limit {
        i18n::t_with_params(
            "history.items_suffix",
            &HashMap::from([("total".to_string(), total.to_string())]),
        )
    } else {
        String::new()
    };
    if suffix.is_empty() {
        display.join(", ")
    } else {
        format!("{}{}", display.join(", "), suffix)
    }
}

fn parse_timestamp(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(num) => num.as_f64(),
        Value::String(text) => {
            let cleaned = text.trim();
            if cleaned.is_empty() {
                return None;
            }
            let normalized = if let Some(prefix) = cleaned.strip_suffix('Z') {
                format!("{prefix}+00:00")
            } else {
                cleaned.to_string()
            };
            DateTime::parse_from_rfc3339(&normalized)
                .ok()
                .map(|dt| dt.timestamp() as f64)
        }
        _ => None,
    }
}

pub(crate) fn build_message_from_item(item: &Value, include_reasoning: bool) -> Option<Value> {
    let role = item.get("role").and_then(Value::as_str)?;
    // Manual compaction command/summary rows are durable UI transcript entries.
    // They must not be replayed into the next model request as a new user task.
    let meta_type = item
        .get("meta")
        .and_then(Value::as_object)
        .and_then(|meta| meta.get("type"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if meta_type == "manual_compaction_command" || meta_type == "manual_compaction_marker" {
        return None;
    }
    // 失败轮次的可见报错气泡只是 UI 回执：下一轮模型请求不应把它当成
    // assistant 已经说过的话。失败事实由 turn_terminal / 工具历史表达。
    if meta_type == "turn_error" {
        return None;
    }
    // Goal command rows are durable UI transcript entries. Reword them for the
    // model so the raw slash command is not replayed as a literal user task.
    if meta_type == "goal_command" {
        let raw = item
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let objective = raw.trim_start_matches("/goal").trim();
        let text = if objective.is_empty() || objective.eq_ignore_ascii_case("resume") {
            "The user resumed the session goal.".to_string()
        } else {
            format!("The user set a session goal: {objective}")
        };
        return Some(json!({ "role": "user", "content": text }));
    }
    // Display-override rows persist the model-visible copy under model_content;
    // derivation must replay that, not the display text.
    let content = item
        .get("model_content")
        .filter(|value| !value.is_null())
        .or_else(|| item.get("content"))?
        .clone();
    if role == "tool" {
        let content_text = match &content {
            Value::String(text) => text.clone(),
            other => other.to_string(),
        };
        if let Some(tool_call_id) = extract_tool_call_id(item) {
            return Some(json!({
                "role": "tool",
                "tool_call_id": tool_call_id,
                "content": content_text,
            }));
        }
        return Some(json!({
            "role": "user",
            "content": format!("{OBSERVATION_PREFIX}{content_text}"),
        }));
    }
    let mut message = json!({ "role": role, "content": content });
    if let Some(map) = message.as_object_mut() {
        crate::orchestrator_constants::copy_compaction_kind(item, map);
    }
    // Engine-written user rows (image re-reads, screenshot follow-ups, notices)
    // stay marked through the replay projection. `meta` is dropped on the way
    // to the wire, and the context card must not count them as person turns.
    if role == "user"
        && (meta_type == MODEL_CONTEXT_INTERNAL_META_TYPE
            || item
                .get(INTERNAL_USER_FLAG)
                .and_then(Value::as_bool)
                .unwrap_or(false))
    {
        message[INTERNAL_USER_FLAG] = Value::Bool(true);
    }
    if include_reasoning && role == "assistant" {
        let reasoning = item
            .get("reasoning_content")
            .or_else(|| item.get("reasoning"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if !reasoning.is_empty() {
            if let Value::Object(ref mut map) = message {
                map.insert("reasoning_content".to_string(), json!(reasoning));
            }
        }
        let thinking = item.get("anthropic_thinking_blocks").or_else(|| {
            item.get("meta")
                .and_then(|meta| meta.get("anthropic_thinking_blocks"))
        });
        if let Some(thinking) =
            thinking.filter(|value| value.as_array().is_some_and(|blocks| !blocks.is_empty()))
        {
            message["anthropic_thinking_blocks"] = thinking.clone();
        }
        let field = crate::llm::RESPONSES_REASONING_FIELD;
        if let Some(replay) = item.get(field).or_else(|| item.get("meta")?.get(field)) {
            message[field] = replay.clone();
        }
    }
    if role == "assistant" {
        if let Some(tool_calls) = extract_tool_calls_payload(item)
            .and_then(filter_replay_tool_calls_payload)
            .map(|payload| project_tool_calls_for_history(&payload))
        {
            if let Value::Object(ref mut map) = message {
                map.insert("tool_calls".to_string(), tool_calls);
            }
        }
        if let Some(tool_call_id) = extract_tool_call_id(item) {
            if let Value::Object(ref mut map) = message {
                map.insert("tool_call_id".to_string(), Value::String(tool_call_id));
            }
        }
        if is_empty_assistant_replay_message(&message) {
            return None;
        }
    }
    Some(message)
}

fn is_tool_call_item(item: &Value) -> bool {
    item.get("meta")
        .and_then(Value::as_object)
        .and_then(|meta| meta.get("type"))
        .and_then(Value::as_str)
        .map(|value| value == "tool_call")
        .unwrap_or(false)
}

fn extract_tool_calls_payload(item: &Value) -> Option<Value> {
    let value = item
        .get("tool_calls")
        .or_else(|| item.get("tool_call"))
        .or_else(|| item.get("function_call"))?;
    if value.is_null() {
        None
    } else {
        Some(value.clone())
    }
}

/// 工具调用参数里的大块正文（整份文件、长脚本）只在执行与落盘时需要：模型
/// 历史再带一遍会按轮次重复计费——一次 35k 字符的写入，之后每一轮请求都要
/// 多付约 16k tokens。
///
/// 这里把超长字符串参数投影成省略说明，参数结构不变、仍是合法 JSON。投影只
/// 取决于参数本身（纯函数、幂等），实时请求与历史重建得到字节一致的结果，
/// 因此不破坏 append-only 前缀与 KV 缓存复用；完整的原始参数仍留在持久化记录
/// 与落盘文件里，需要时可用读取文件重取。
///
/// 写类工具（写入文件 / 文本编辑）不留头部：它们的回执已经写明落盘事实，留一段
/// 开头会被模型读成“文件正文被截断”，进而整篇回读。占位符用对象而不是字符串，
/// 模型把整段调用复制回来时，工具边界可以明确拒绝，而不会把占位文字当成正文写盘。
/// 其它工具仍需保留头部帮助辨认内容，继续用“头 + 省略量”的投影。
pub(crate) const HISTORY_TOOL_ARGS_MAX_STRING_CHARS: usize = 2_000;
/// 写类参数保留阈值。写入的正文已经落盘，回执与有界回显是「实际生效内容」
/// 的权威记录；把整份正文再放回后续每一次请求只会重复计费。超过这个量级就换
/// 对象哨兵，模型需要精确原文时按路径重读。
pub(crate) const HISTORY_WRITE_TOOL_ARGS_MAX_STRING_CHARS: usize = 2_048;
pub(crate) const HISTORY_TOOL_ARGS_KEEP_HEAD_CHARS: usize = 320;
const HISTORY_TOOL_ARGS_MAX_DEPTH: usize = 6;

/// 历史投影中写类参数的占位对象键；值是被省略的字符数。
pub(crate) const HISTORY_ELIDED_ARG_KEY: &str = "__wunder_history_elided__";
pub(crate) const HISTORY_ELIDED_ARG_HINT: &str = "Omitted from model history; the argument was already applied. Do not resend this placeholder. \
Read the file or rebuild the content if you need the exact text.";

/// 写类工具按原始名判断，避开 `resolve_tool_name` 每次构表；`apply_patch`
/// 及其别名不在此列，它们的补丁正文仍保留头部供辨认。
fn is_write_tool_for_history(name: &str) -> bool {
    matches!(
        name.trim(),
        "write_file"
            | "写入文件"
            | "edit"
            | "edit_file"
            | "edit_batch"
            | "edit_lines"
            | "edit_create"
            | "edit_insert"
            | "编辑"
            | "文本编辑"
            | "str_replace_editor"
    )
}

pub(crate) fn project_tool_calls_for_history(tool_calls: &Value) -> Value {
    match tool_calls {
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(project_tool_call_for_history)
                .collect::<Vec<_>>(),
        ),
        Value::Object(_) => project_tool_call_for_history(tool_calls),
        other => other.clone(),
    }
}

fn project_tool_call_for_history(call: &Value) -> Value {
    let Some(map) = call.as_object() else {
        return call.clone();
    };
    let Some(function) = map.get("function").and_then(Value::as_object) else {
        return call.clone();
    };
    let tool_name = function
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let Some(projected_arguments) = project_tool_arguments_for_history(
        function.get("arguments").unwrap_or(&Value::Null),
        is_write_tool_for_history(tool_name),
    ) else {
        return call.clone();
    };
    let mut projected_function = function.clone();
    projected_function.insert("arguments".to_string(), projected_arguments);
    let mut projected = map.clone();
    projected.insert("function".to_string(), Value::Object(projected_function));
    Value::Object(projected)
}

/// 参数既可能是 JSON 字符串（OpenAI 风格），也可能是已经展开的对象。返回
/// `None` 表示“无需投影”，调用方保留原值以维持字节稳定。
fn project_tool_arguments_for_history(arguments: &Value, write_tool: bool) -> Option<Value> {
    match arguments {
        Value::String(raw) => {
            let parsed = serde_json::from_str::<Value>(raw).ok()?;
            let projected = elide_long_tool_argument_strings(&parsed, 0, write_tool);
            if projected == parsed {
                return None;
            }
            serde_json::to_string(&projected).ok().map(Value::String)
        }
        Value::Null => None,
        other => {
            let projected = elide_long_tool_argument_strings(other, 0, write_tool);
            (projected != *other).then_some(projected)
        }
    }
}

fn elide_long_tool_argument_strings(value: &Value, depth: usize, write_tool: bool) -> Value {
    if depth > HISTORY_TOOL_ARGS_MAX_DEPTH {
        return value.clone();
    }
    match value {
        Value::String(text) => {
            let chars = text.chars().count();
            let limit = if write_tool {
                HISTORY_WRITE_TOOL_ARGS_MAX_STRING_CHARS
            } else {
                HISTORY_TOOL_ARGS_MAX_STRING_CHARS
            };
            if chars <= limit {
                return value.clone();
            }
            if write_tool {
                // 整段换成一个对象占位符：既不留正文片段，也不能被当成字符串
                // 参数直接写盘。模型复制历史调用时会明显看到它不是正文。
                return history_write_arg_elision_marker(chars);
            }
            let head: String = text
                .chars()
                .take(HISTORY_TOOL_ARGS_KEEP_HEAD_CHARS)
                .collect();
            let omitted = chars.saturating_sub(HISTORY_TOOL_ARGS_KEEP_HEAD_CHARS);
            // 报“省略了多少”，不是“原本多少”：保留的头部不算省略。
            Value::String(format!(
                "{head}{}",
                history_tool_args_elision_marker(omitted)
            ))
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| elide_long_tool_argument_strings(item, depth + 1, write_tool))
                .collect(),
        ),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, item)| {
                    (
                        key.clone(),
                        elide_long_tool_argument_strings(item, depth + 1, write_tool),
                    )
                })
                .collect(),
        ),
        other => other.clone(),
    }
}

fn history_tool_args_elision_marker(chars: usize) -> String {
    format!(
        "\n…[wunder] {chars} characters of this argument were omitted from model history. \
The value was already applied (file on disk or tool record); re-read it if you need the exact text."
    )
}

fn history_write_arg_elision_marker(chars: usize) -> Value {
    json!({
        HISTORY_ELIDED_ARG_KEY: chars,
        "hint": HISTORY_ELIDED_ARG_HINT,
    })
}

/// 参数里是否出现历史投影占位符（对象哨兵、被序列化成字符串的哨兵，或旧版
/// 字符串标记）。
///
/// 工具边界用它拦住「模型把上一轮的历史调用原样发回」：占位符不是正文，
/// 直接落盘会把文件写坏，直接执行则可能把半截脚本交给 shell。
///
/// `arguments` 在模型侧是 JSON 字符串，投影后的哨兵常常被模型整段复制成
/// 字符串正文（`{"__wunder_history_elided__": 7620, "hint": "..."}`）；只认
/// 对象键会漏掉这种形态，占位文字就会静默落盘。
pub(crate) fn contains_history_elision(value: &Value) -> bool {
    match value {
        Value::Object(map) => {
            is_history_elision_object(map) || map.values().any(contains_history_elision)
        }
        Value::Array(items) => items.iter().any(contains_history_elision),
        Value::String(text) => string_contains_history_elision(text),
        _ => false,
    }
}

/// 哨兵对象只由「省略字符数 + hint」组成。正文或文档里恰好出现这个键名
/// （例如说明投影机制的资料、测试夹具）不应被误判成占位符。
fn is_history_elision_object(map: &serde_json::Map<String, Value>) -> bool {
    map.contains_key(HISTORY_ELIDED_ARG_KEY)
        && map
            .keys()
            .all(|key| key == HISTORY_ELIDED_ARG_KEY || key == "hint")
}

fn string_contains_history_elision(text: &str) -> bool {
    if contains_legacy_elision_marker(text) {
        return true;
    }
    let trimmed = text.trim();
    if !trimmed.contains(HISTORY_ELIDED_ARG_KEY) {
        return false;
    }
    // 完整复制：整段就是哨兵本体，或整段是被投影过的参数对象。
    if let Ok(parsed) = serde_json::from_str::<Value>(trimmed) {
        if matches!(parsed, Value::Object(_) | Value::Array(_)) && contains_history_elision(&parsed)
        {
            return true;
        }
    }
    // 截断/拼接后的残片：短、以对象开头、同时带着投影提示，仍按占位符处理。
    trimmed.len() <= 1024
        && trimmed.starts_with('{')
        && trimmed.contains("Omitted from model history")
}

/// 旧版标记是一整句 `[wunder] <数字> characters of this argument were omitted ...`。
/// 只在标记与数字紧邻、数字后面紧跟说明句时判定；旧版投影总是把这一句
/// **追加在参数末尾**，所以只在尾部窗口里找，正文中间引用整句不会误判。
fn contains_legacy_elision_marker(text: &str) -> bool {
    const TAG: &str = "[wunder]";
    const PHRASE: &str = "characters of this argument were omitted from model history";
    const TAIL_CHARS: usize = 512;
    let mut rest = tail_chars(text, TAIL_CHARS);
    while let Some(index) = rest.find(TAG) {
        let after = &rest[index + TAG.len()..];
        let gap_len = after
            .char_indices()
            .take_while(|(_, ch)| ch.is_ascii_digit() || ch.is_whitespace())
            .map(|(offset, ch)| offset + ch.len_utf8())
            .last()
            .unwrap_or(0);
        let gap = &after[..gap_len];
        if !gap.trim().is_empty() && after[gap_len..].starts_with(PHRASE) {
            return true;
        }
        rest = after;
    }
    false
}

/// 取字符串末尾至多 `count` 个字符（按字符边界截断）。
fn tail_chars(text: &str, count: usize) -> &str {
    let mut start = text.len();
    for (index, _) in text.char_indices().rev().take(count) {
        start = index;
    }
    &text[start..]
}

fn extract_tool_call_id(item: &Value) -> Option<String> {
    item.get("tool_call_id")
        .or_else(|| item.get("toolCallId"))
        .or_else(|| item.get("call_id"))
        .or_else(|| item.get("callId"))
        .and_then(|value| match value {
            Value::String(text) => Some(text.clone()),
            Value::Number(num) => Some(num.to_string()),
            _ => None,
        })
        .and_then(|text| {
            let cleaned = text.trim().to_string();
            if cleaned.is_empty() {
                None
            } else {
                Some(cleaned)
            }
        })
}

fn has_tool_calls_payload(item: &Value) -> bool {
    extract_tool_calls_payload(item).is_some()
}

#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Default)]
struct FilteredHistoryItems {
    head_items: Vec<Value>,
    tail_items: Vec<Value>,
    summary_item: Option<Value>,
    compacted_until_ts: Option<f64>,
    summary_index: i64,
}

impl FilteredHistoryItems {
    #[cfg_attr(not(test), allow(dead_code))]
    fn active_items(self) -> Vec<Value> {
        let mut items = self.head_items;
        items.extend(self.tail_items);
        items
    }
}

// Legacy compatibility: older compaction summaries may only record retained
// head/tail indexes instead of a committed replacement_history snapshot.
fn extract_legacy_retained_summary_index(item: Option<&Value>, key: &str) -> Option<usize> {
    item?.get("meta")?.get(key).and_then(|value| match value {
        Value::Number(num) => num.as_u64().and_then(|value| usize::try_from(value).ok()),
        Value::String(text) => text.trim().parse::<usize>().ok(),
        _ => None,
    })
}

fn apply_legacy_summary_boundary(
    active_items: Vec<Value>,
    compacted_until_ts: Option<f64>,
) -> Vec<Value> {
    let Some(boundary) = compacted_until_ts else {
        return Vec::new();
    };
    active_items
        .into_iter()
        .filter(|item| {
            parse_timestamp(item.get("timestamp"))
                .map(|item_ts| item_ts > boundary)
                .unwrap_or(false)
        })
        .collect()
}

fn split_legacy_retained_summary_items(
    active_items: &[Value],
    summary_item: Option<&Value>,
) -> Option<(usize, Vec<Value>)> {
    let head_end = extract_legacy_retained_summary_index(summary_item, "retained_head_until_index");
    let tail_start =
        extract_legacy_retained_summary_index(summary_item, "retained_tail_from_index");
    if head_end.is_none() && tail_start.is_none() {
        return None;
    }

    let mut next_items = Vec::new();
    let mut head_len = 0usize;

    if let Some(head_end) = head_end {
        let keep = head_end.saturating_add(1).min(active_items.len());
        next_items.extend(active_items.iter().take(keep).cloned());
        head_len = next_items.len();
    }

    let mut effective_tail_start = tail_start
        .unwrap_or(active_items.len())
        .min(active_items.len());
    if head_len > 0 {
        effective_tail_start = effective_tail_start.max(head_len);
    }
    next_items.extend(active_items.iter().skip(effective_tail_start).cloned());
    Some((head_len, next_items))
}

fn build_formatted_compaction_summary_message(summary_item: &Value) -> Value {
    use crate::orchestrator_constants::{COMPACTION_KIND_FIELD, COMPACTION_SUMMARY_KIND};
    json!({
        COMPACTION_KIND_FIELD: COMPACTION_SUMMARY_KIND,
        "role": "user",
        "content": HistoryManager::format_compaction_summary(
            summary_item
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or("")
        )
    })
}

fn normalize_replacement_history_item(item: &Value) -> Option<Value> {
    let role = item.get("role").and_then(Value::as_str)?.trim();
    if role.is_empty() || role == "system" {
        return None;
    }
    let content = item
        .get("content")
        .cloned()
        .unwrap_or(Value::String(String::new()));
    let mut normalized = serde_json::Map::new();
    normalized.insert("role".to_string(), Value::String(role.to_string()));
    normalized.insert("content".to_string(), content);
    if let Some(reasoning) = item
        .get("reasoning_content")
        .or_else(|| item.get("reasoning"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        normalized.insert(
            "reasoning_content".to_string(),
            Value::String(reasoning.to_string()),
        );
    }
    if let Some(thinking) = item
        .get("anthropic_thinking_blocks")
        .cloned()
        .filter(|value| value.as_array().is_some_and(|blocks| !blocks.is_empty()))
    {
        normalized.insert("anthropic_thinking_blocks".to_string(), thinking);
    }
    let field = crate::llm::RESPONSES_REASONING_FIELD;
    if role == "assistant" {
        if let Some(replay) = item.get(field) {
            normalized.insert(field.to_string(), replay.clone());
        }
    }
    if let Some(tool_calls) =
        extract_tool_calls_payload(item).and_then(filter_replay_tool_calls_payload)
    {
        normalized.insert("tool_calls".to_string(), tool_calls);
    }
    if let Some(tool_call_id) = extract_tool_call_id(item) {
        normalized.insert("tool_call_id".to_string(), Value::String(tool_call_id));
    }
    if let Some(meta) = item.get("meta").cloned().filter(|value| !value.is_null()) {
        normalized.insert("meta".to_string(), meta);
    }
    crate::orchestrator_constants::copy_compaction_kind(item, &mut normalized);
    let normalized = Value::Object(normalized);
    if role == "assistant" && is_empty_assistant_replay_message(&normalized) {
        None
    } else {
        Some(normalized)
    }
}

fn filter_replay_tool_calls_payload(payload: Value) -> Option<Value> {
    match payload {
        Value::Array(items) => {
            let filtered = items
                .into_iter()
                .filter(|item| !is_terminal_replay_tool_call(item))
                .filter_map(normalize_replay_tool_call_payload)
                .collect::<Vec<_>>();
            if filtered.is_empty() {
                None
            } else {
                Some(Value::Array(filtered))
            }
        }
        Value::Object(_) => {
            if is_terminal_replay_tool_call(&payload) {
                None
            } else {
                normalize_replay_tool_call_payload(payload)
            }
        }
        Value::String(text) => match serde_json::from_str::<Value>(&text) {
            Ok(parsed) => filter_replay_tool_calls_payload(parsed),
            Err(_) => Some(Value::String(text)),
        },
        other => Some(other),
    }
}

fn is_terminal_replay_tool_call(payload: &Value) -> bool {
    let Some(name) = extract_replay_tool_call_name(payload) else {
        return false;
    };
    let canonical = resolve_tool_name(name.trim());
    canonical == resolve_tool_name(FINAL_RESPONSE_TOOL_NAME)
        || canonical == resolve_tool_name(A2UI_TOOL_NAME)
}

pub(crate) fn terminal_replay_tool_call_ids(item: &Value) -> HashSet<String> {
    fn collect(payload: &Value, ids: &mut HashSet<String>) {
        match payload {
            Value::Array(items) => {
                for item in items {
                    collect(item, ids);
                }
            }
            Value::Object(_) => {
                if is_terminal_replay_tool_call(payload) {
                    if let Some(id) = payload.get("id").and_then(Value::as_str) {
                        let id = id.trim();
                        if !id.is_empty() {
                            ids.insert(id.to_string());
                        }
                    }
                }
            }
            Value::String(text) => {
                if let Ok(parsed) = serde_json::from_str::<Value>(text) {
                    collect(&parsed, ids);
                }
            }
            _ => {}
        }
    }

    let mut ids = HashSet::new();
    if let Some(payload) = extract_tool_calls_payload(item) {
        collect(&payload, &mut ids);
    }
    ids
}

pub(crate) fn replay_tool_result_call_id(item: &Value) -> Option<String> {
    extract_tool_call_id(item)
}

fn extract_replay_tool_call_name(payload: &Value) -> Option<&str> {
    let map = payload.as_object()?;
    map.get("function")
        .and_then(Value::as_object)
        .and_then(|function| function.get("name"))
        .and_then(Value::as_str)
        .or_else(|| map.get("name").and_then(Value::as_str))
}

fn normalize_replay_tool_call_payload(payload: Value) -> Option<Value> {
    let Value::Object(map) = payload else {
        return Some(payload);
    };
    if map
        .get("function")
        .and_then(Value::as_object)
        .and_then(|function| function.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .is_some_and(|value| !value.is_empty())
    {
        return Some(Value::Object(map));
    }

    let name = map
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())?
        .to_string();
    let arguments = map
        .get("arguments")
        .map(|value| match value {
            Value::String(text) => text.clone(),
            other => serde_json::to_string(other).unwrap_or_else(|_| "{}".to_string()),
        })
        .unwrap_or_else(|| "{}".to_string());
    let id = map
        .get("id")
        .or_else(|| map.get("call_id"))
        .or_else(|| map.get("tool_call_id"))
        .or_else(|| map.get("toolCallId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let mut normalized = json!({
        "type": "function",
        "function": {
            "name": name,
            "arguments": arguments,
        }
    });
    if let Some(id) = id {
        normalized["id"] = Value::String(id);
    }
    Some(normalized)
}

fn is_empty_assistant_replay_message(message: &Value) -> bool {
    if message.get("role").and_then(Value::as_str) != Some("assistant") {
        return false;
    }
    let has_tool_calls = extract_tool_calls_payload(message).is_some();
    let has_reasoning = message
        .get("reasoning_content")
        .or_else(|| message.get("reasoning"))
        .and_then(Value::as_str)
        .map(str::trim)
        .is_some_and(|value| !value.is_empty());
    let has_thinking = message
        .get("anthropic_thinking_blocks")
        .and_then(Value::as_array)
        .is_some_and(|blocks| !blocks.is_empty());
    if has_tool_calls || has_reasoning || has_thinking {
        return false;
    }
    match message.get("content").unwrap_or(&Value::Null) {
        Value::String(text) => text.trim().is_empty(),
        Value::Array(items) => items.is_empty(),
        Value::Object(map) => map.is_empty(),
        Value::Null => true,
        other => other.to_string().trim().is_empty(),
    }
}

fn extract_compaction_replacement_history(summary_item: Option<&Value>) -> Option<Vec<Value>> {
    let items = summary_item?
        .get("meta")?
        .get(COMPACTION_REPLACEMENT_HISTORY_META_KEY)?
        .as_array()?;
    let normalized = items
        .iter()
        .filter_map(normalize_replacement_history_item)
        .collect::<Vec<_>>();
    if normalized.is_empty() {
        None
    } else {
        Some(normalized)
    }
}

fn push_replay_item(filtered: &mut Vec<Value>, item: &Value, skip_next_assistant: &mut bool) {
    let role = item.get("role").and_then(Value::as_str).unwrap_or("");
    if role == "system" {
        return;
    }
    if *skip_next_assistant {
        if role == "assistant" {
            *skip_next_assistant = false;
            return;
        }
        *skip_next_assistant = false;
    }
    if role == "assistant" && is_tool_call_item(item) && !has_tool_calls_payload(item) {
        *skip_next_assistant = true;
    }
    filtered.push(item.clone());
}

fn materialize_history_items(history: &[Value]) -> Vec<Value> {
    let mut active_items = Vec::new();
    let mut skip_next_assistant = false;

    for item in history {
        // Local microcompaction marker rows carry the reduced snapshot; replay it
        // the same way a compaction summary replacement history is replayed.
        if item
            .get("meta")
            .and_then(Value::as_object)
            .and_then(|meta| meta.get("type"))
            .and_then(Value::as_str)
            == Some("microcompaction")
        {
            if let Some(replacement_history) = extract_compaction_replacement_history(Some(item)) {
                active_items = replacement_history;
                skip_next_assistant = false;
            }
            continue;
        }
        if HistoryManager::is_compaction_summary_item(item) {
            if let Some(replacement_history) = extract_compaction_replacement_history(Some(item)) {
                active_items = replacement_history;
                skip_next_assistant = false;
                continue;
            }
            let summary_message = build_formatted_compaction_summary_message(item);
            let compacted_until_ts = extract_compacted_until_ts(Some(item));
            if let Some((head_len, retained_items)) =
                split_legacy_retained_summary_items(&active_items, Some(item))
            {
                active_items = retained_items;
                let insert_index = head_len.min(active_items.len());
                active_items.insert(insert_index, summary_message);
            } else {
                active_items = apply_legacy_summary_boundary(active_items, compacted_until_ts);
                active_items.insert(0, summary_message);
            }
            skip_next_assistant = false;
            continue;
        }
        push_replay_item(&mut active_items, item, &mut skip_next_assistant);
    }

    active_items
}

#[cfg_attr(not(test), allow(dead_code))]
fn filter_history_items(history: &[Value]) -> FilteredHistoryItems {
    let mut active_items = Vec::new();
    let mut summary_item: Option<Value> = None;
    let mut compacted_until_ts = None;
    let mut summary_index: i64 = -1;
    let mut latest_head_len = 0usize;
    let mut skip_next_assistant = false;

    for (index, item) in history.iter().enumerate() {
        if HistoryManager::is_compaction_summary_item(item) {
            summary_index = index as i64;
            summary_item = Some(item.clone());
            compacted_until_ts = extract_compacted_until_ts(Some(item));
            if let Some((head_len, retained_items)) =
                split_legacy_retained_summary_items(&active_items, Some(item))
            {
                active_items = retained_items;
                latest_head_len = head_len.min(active_items.len());
            } else {
                active_items = apply_legacy_summary_boundary(active_items, compacted_until_ts);
                latest_head_len = 0;
            }
            skip_next_assistant = false;
            continue;
        }
        push_replay_item(&mut active_items, item, &mut skip_next_assistant);
    }

    if summary_item.is_none() {
        return FilteredHistoryItems {
            head_items: Vec::new(),
            tail_items: active_items,
            summary_item,
            compacted_until_ts,
            summary_index,
        };
    }

    let head_len = latest_head_len.min(active_items.len());
    let tail_items = active_items.split_off(head_len);
    FilteredHistoryItems {
        head_items: active_items,
        tail_items,
        summary_item,
        compacted_until_ts,
        summary_index,
    }
}

fn extract_compacted_until_ts(item: Option<&Value>) -> Option<f64> {
    let meta = item?.get("meta")?.as_object()?;
    let raw = meta
        .get("compacted_until_ts")
        .or_else(|| meta.get("compacted_until"));
    parse_timestamp(raw)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n;
    use crate::storage::{SqliteStorage, ThreadLogStore};
    use serde_json::json;
    use std::sync::Arc;
    use tempfile::tempdir;
    use tokio::runtime::Builder;

    #[test]
    fn history_projection_replaces_oversized_write_argument_whole() {
        let body = "x".repeat(HISTORY_WRITE_TOOL_ARGS_MAX_STRING_CHARS + 500);
        let payload = json!([{
            "id": "call_1",
            "type": "function",
            "function": {
                "name": "write_file",
                "arguments": json!({ "path": "/tmp/film.js", "content": body }).to_string()
            }
        }]);
        let projected = project_tool_calls_for_history(&payload);
        let arguments = projected[0]["function"]["arguments"]
            .as_str()
            .expect("arguments stay a JSON string");
        let parsed: Value =
            serde_json::from_str(arguments).expect("projected arguments stay valid JSON");
        let content = &parsed["content"];
        // 写类参数整段换成对象哨兵：不留正文片段，也不会被当成字符串写盘。
        assert!(content.is_object(), "content placeholder must be an object");
        assert_eq!(content[HISTORY_ELIDED_ARG_KEY], json!(body.chars().count()));
        assert!(
            !content.to_string().contains("xxxx"),
            "write arguments must not keep a body fragment: {content}"
        );
        assert_eq!(content["hint"], json!(HISTORY_ELIDED_ARG_HINT));
        assert!(content.to_string().len() < body.len());
        // 结构不变：短字段原样保留，模型仍能知道写了哪个文件。
        assert_eq!(parsed["path"], json!("/tmp/film.js"));
        // 幂等：再次投影不会二次裁剪，前缀因此保持稳定。
        assert_eq!(project_tool_calls_for_history(&projected), projected);
    }

    #[test]
    fn history_projection_treats_localized_write_tool_names_whole() {
        let body = "q".repeat(HISTORY_WRITE_TOOL_ARGS_MAX_STRING_CHARS + 1);
        for (name, arguments) in [
            (
                "写入文件",
                json!({ "path": "a.txt", "content": body.clone() }),
            ),
            (
                "文本编辑",
                json!({ "file_path": "a.txt", "new_string": body.clone() }),
            ),
        ] {
            let payload = json!([{
                "id": "call_localized",
                "type": "function",
                "function": {
                    "name": name,
                    "arguments": arguments.to_string()
                }
            }]);
            let projected = project_tool_calls_for_history(&payload);
            let raw = projected[0]["function"]["arguments"]
                .as_str()
                .expect("arguments stay a JSON string");
            assert!(!raw.contains("qqqq"), "{name} kept a body fragment: {raw}");
            let parsed: Value = serde_json::from_str(raw).expect("valid JSON");
            let body_key = if name == "写入文件" {
                "content"
            } else {
                "new_string"
            };
            assert!(
                parsed[body_key][HISTORY_ELIDED_ARG_KEY].is_u64(),
                "{name} must use the object placeholder: {raw}"
            );
        }
    }

    #[test]
    fn history_projection_keeps_a_head_for_non_write_arguments() {
        let body = "y".repeat(HISTORY_TOOL_ARGS_MAX_STRING_CHARS + 500);
        let payload = json!([{
            "id": "call_cmd",
            "type": "function",
            "function": {
                "name": "execute_command",
                "arguments": json!({ "command": body }).to_string()
            }
        }]);
        let projected = project_tool_calls_for_history(&payload);
        let arguments = projected[0]["function"]["arguments"]
            .as_str()
            .expect("arguments stay a JSON string");
        let parsed: Value =
            serde_json::from_str(arguments).expect("projected arguments stay valid JSON");
        let command = parsed["command"].as_str().expect("command field kept");
        assert!(command.starts_with(&"y".repeat(HISTORY_TOOL_ARGS_KEEP_HEAD_CHARS)));
        let omitted = body.chars().count() - HISTORY_TOOL_ARGS_KEEP_HEAD_CHARS;
        assert!(command.contains(&format!(
            "{omitted} characters of this argument were omitted"
        )));
    }

    #[test]
    fn live_and_rebuilt_tool_call_projections_match_byte_for_byte() {
        let body = "z".repeat(HISTORY_WRITE_TOOL_ARGS_MAX_STRING_CHARS + 200);
        let calls = json!([{
            "id": "call_live",
            "type": "function",
            "function": {
                "name": "write_file",
                "arguments": json!({ "path": "/tmp/a.js", "content": body }).to_string()
            }
        }]);
        // 实时请求走 project_tool_calls_for_history，历史重建走 build_message_from_item；
        // 两者必须得到完全相同的文本，否则 append-only 前缀与提示词缓存会被改写。
        let live = project_tool_calls_for_history(&calls);
        let item = json!({ "role": "assistant", "content": "", "tool_calls": calls });
        let rebuilt = build_message_from_item(&item, true).expect("assistant message");
        assert_eq!(rebuilt["tool_calls"], live);
    }

    #[test]
    fn history_projection_keeps_small_tool_arguments_untouched() {
        let payload = json!([{
            "id": "call_2",
            "type": "function",
            "function": {
                "name": "read_file",
                "arguments": json!({ "path": "/tmp/a.md", "limit": 40 }).to_string()
            }
        }]);
        assert_eq!(project_tool_calls_for_history(&payload), payload);
    }

    #[test]
    fn rebuilt_assistant_history_uses_projected_tool_arguments() {
        let body = "y".repeat(HISTORY_WRITE_TOOL_ARGS_MAX_STRING_CHARS + 10);
        let item = json!({
            "role": "assistant",
            "content": "",
            "tool_calls": [{
                "id": "call_3",
                "type": "function",
                "function": {
                    "name": "write_file",
                    "arguments": json!({ "path": "/tmp/a.js", "content": body }).to_string()
                }
            }],
        });
        let message = build_message_from_item(&item, true).expect("assistant message");
        let arguments = message["tool_calls"][0]["function"]["arguments"]
            .as_str()
            .expect("arguments");
        assert!(arguments.contains(HISTORY_ELIDED_ARG_KEY));
        assert!(!arguments.contains("yyyy"));
        assert!(arguments.contains("Do not resend this placeholder"));
        assert!(arguments.len() < body.len());
    }

    #[test]
    fn history_elision_marker_is_detected_recursively() {
        let sentinel = json!({
            "content": { HISTORY_ELIDED_ARG_KEY: 42, "hint": HISTORY_ELIDED_ARG_HINT }
        });
        assert!(contains_history_elision(&sentinel));
        // 嵌套在批量 edits 里也要能认出来。
        assert!(contains_history_elision(&json!({
            "edits": [{ "old_string": "a", "new_string": sentinel["content"] }]
        })));
        // 旧版字符串标记（历史数据里仍可能存在）同样拦截。
        assert!(contains_history_elision(&json!({
            "content": "…[wunder] 900 characters of this argument were omitted from model history."
        })));
        // 正常正文里的普通文字不受影响。
        assert!(!contains_history_elision(&json!({
            "content": "print('…[wunder]')\n"
        })));
        assert!(!contains_history_elision(
            &json!({ "path": "a.txt", "limit": 20 })
        ));
    }

    #[test]
    fn history_projection_elides_large_write_bodies_but_keeps_short_ones() {
        // 写入正文已经落盘，回执/回显才是权威记录：超过阈值就换对象哨兵，
        // 否则同一份正文会以「参数 + 回显」出现两遍，并跟着之后每次请求计费。
        let large = "const line = 1;\n".repeat(2_000);
        let payload = json!([{
            "id": "call_big",
            "type": "function",
            "function": {
                "name": "write_file",
                "arguments": json!({ "path": "film.js", "content": large }).to_string()
            }
        }]);
        let projected = project_tool_calls_for_history(&payload);
        let args = projected[0]["function"]["arguments"]
            .as_str()
            .expect("arguments stay a JSON string");
        assert!(args.contains(HISTORY_ELIDED_ARG_KEY));
        assert!(!args.contains("const line = 1;"));
        assert_eq!(projected[0]["function"]["name"], json!("write_file"));

        // 阈值以内的小补丁保持完整：它们本来就是下一步编辑的上下文。
        let small = "const line = 1;\n".repeat(20);
        let payload = json!([{
            "id": "call_small",
            "type": "function",
            "function": {
                "name": "write_file",
                "arguments": json!({ "path": "small.js", "content": small }).to_string()
            }
        }]);
        assert_eq!(project_tool_calls_for_history(&payload), payload);
    }

    #[test]
    fn history_elision_marker_is_detected_after_string_serialization() {
        let sentinel = json!({
            HISTORY_ELIDED_ARG_KEY: 7_620,
            "hint": HISTORY_ELIDED_ARG_HINT,
        });
        // 事故形态：模型把历史里的哨兵当成字符串正文发回。
        assert!(contains_history_elision(&json!({
            "path": "film.js",
            "content": sentinel.to_string(),
        })));
        // 整段被投影过的参数被二次复制。
        assert!(contains_history_elision(&json!({
            "raw": json!({ "path": "film.js", "content": sentinel }).to_string(),
        })));
        // 截断的残片也要拦住，不能把半行 JSON 写进文件。
        assert!(contains_history_elision(&json!({
            "content": "{\"__wunder_history_elided__\": 7620, \"hint\": \"Omitted from model history",
        })));
    }

    #[test]
    fn history_elision_detection_keeps_documents_about_the_marker() {
        // 文档/源码引用键名和提示文字，不是占位符。
        assert!(!contains_history_elision(&json!({
            "content": "The key is __wunder_history_elided__; see Omitted from model history for details.\n",
        })));
        // 业务对象里恰好有这个键，但还带其他字段，不是哨兵。
        assert!(!contains_history_elision(&json!({
            "content": { HISTORY_ELIDED_ARG_KEY: 1, "hint": "keep", "path": "a.js" },
        })));
        // 大文件里引用过旧版标记的整句（例如测试夹具），也不是占位符。
        let tag = concat!("\u{2026}", "[wunder]");
        let phrase = concat!(
            "characters of this argument were omitted ",
            "from model history"
        );
        let quoted = format!(
            "let sample = \"{tag} 3811 {phrase}.\";\n{}",
            "x".repeat(5_000)
        );
        assert!(!contains_history_elision(&json!({ "content": quoted })));
    }

    fn with_language<T>(language: &str, f: impl FnOnce() -> T) -> T {
        Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build runtime")
            .block_on(i18n::with_language(
                language.to_string(),
                async move { f() },
            ))
    }

    fn seed_context_rows(
        root: &Path,
        storage: &SqliteStorage,
        user: &str,
        session: &str,
        rows: Vec<Value>,
    ) {
        use wunder_core::thread_store::*;
        let store = crate::storage::thread_store::LocalThreadStore::open(root).unwrap();
        let thread = ThreadId::new(session).unwrap();
        let rollout = RolloutId::new("sample-rollout").unwrap();
        let admission = storage
            .accept_thread_turn(user, session, &json!({"content":"sample input"}))
            .unwrap();
        let turn = TurnId::new(admission["turn_id"].as_str().unwrap()).unwrap();
        crate::storage::canonical_thread_log::wait(async {
            store
                .create_thread(CreateThreadRequest {
                    metadata: ThreadMetadata {
                        thread_id: thread.clone(),
                        current_rollout_id: rollout.clone(),
                        status: ThreadStatus::Active,
                        created_at_ms: 1,
                        updated_at_ms: 1,
                        title: None,
                        workspace_id: None,
                        pinned: false,
                    },
                    session_meta: SessionMeta {
                        thread_id: thread.clone(),
                        rollout_id: rollout,
                        created_at_ms: 1,
                        source: "sample".into(),
                        initial_system_prompt: "frozen sample instructions".into(),
                        initial_memory: None,
                        parent_thread_id: None,
                        history_base: None,
                        capabilities: Value::Null,
                    },
                })
                .await
                .unwrap();
            store
                .begin_turn(user, &thread, &turn, "sample-model")
                .await
                .unwrap();
            for mut row in rows {
                row["session_id"] = json!(session);
                row["turn_id"] = json!(turn);
                store.append_chat_payload(user, &row).await.unwrap();
            }
        })
        .unwrap();
    }

    #[test]
    fn build_message_rewords_goal_command_for_model_input() {
        let item = json!({
            "role": "user",
            "content": "/goal finish the migration",
            "meta": {"type": "goal_command", "goal_command": true},
        });
        let message = build_message_from_item(&item, false).expect("goal command kept");
        assert_eq!(
            message,
            json!({
                "role": "user",
                "content": "The user set a session goal: finish the migration",
            })
        );

        let resume = json!({
            "role": "user",
            "content": "/goal resume",
            "meta": {"type": "goal_command", "goal_command": true},
        });
        let message = build_message_from_item(&resume, false).expect("goal resume kept");
        assert_eq!(
            message,
            json!({
                "role": "user",
                "content": "The user resumed the session goal.",
            })
        );
    }

    #[test]
    fn load_compaction_prompt_uses_english_template() {
        // 上下文压缩提示属于模型面文本，界面语言不再改变它。
        for language in ["zh-CN", "en-US"] {
            let prompt = with_language(language, HistoryManager::load_compaction_prompt);
            assert!(prompt.contains("## Current progress"), "{language}");
            assert!(prompt.contains("## Critical references"), "{language}");
        }
    }

    #[test]
    fn get_auto_compact_limit_falls_back_to_the_default_window_when_unset() {
        // An unconfigured model is compacted against the built-in window instead
        // of never compacting, which would let the request grow until the
        // provider rejects it.
        let llm_config = LlmModelConfig::default();

        assert_eq!(HistoryManager::get_auto_compact_limit(&llm_config), 117_964);
    }

    #[test]
    fn get_auto_compact_limit_reserves_default_output_budget_when_unset() {
        let llm_config = LlmModelConfig {
            max_context: Some(156_000),
            max_output: None,
            ..Default::default()
        };

        assert_eq!(HistoryManager::get_auto_compact_limit(&llm_config), 140_400);
    }

    #[test]
    fn get_auto_compact_limit_respects_explicit_output_budget() {
        let llm_config = LlmModelConfig {
            max_context: Some(156_000),
            max_output: Some(8_192),
            ..Default::default()
        };

        assert_eq!(HistoryManager::get_auto_compact_limit(&llm_config), 140_400);
    }

    #[test]
    fn filter_history_items_discards_pre_summary_history_by_timestamp_boundary() {
        let summary = json!({
            "role": "user",
            "content": "summary",
            "timestamp": "2026-03-26T10:00:02Z",
            "meta": {
                "type": COMPACTION_META_TYPE,
                "compacted_until": "2026-03-26T10:00:01Z"
            }
        });
        let current_user = json!({
            "role": "user",
            "content": "current question",
            "timestamp": "2026-03-26T10:00:03Z"
        });
        let current_assistant = json!({
            "role": "assistant",
            "content": "current answer",
            "timestamp": "2026-03-26T10:00:04Z"
        });
        let history = vec![
            json!({
                "role": "user",
                "content": "old question",
                "timestamp": "2026-03-26T10:00:00Z"
            }),
            json!({
                "role": "assistant",
                "content": "old answer",
                "timestamp": "2026-03-26T10:00:01Z"
            }),
            summary.clone(),
            current_user.clone(),
            current_assistant.clone(),
        ];

        let filtered = filter_history_items(&history);

        assert_eq!(filtered.summary_item, Some(summary));
        assert!(filtered.compacted_until_ts.is_some());
        assert_eq!(filtered.summary_index, 2);
        assert!(filtered.head_items.is_empty());
        assert_eq!(filtered.tail_items, vec![current_user, current_assistant]);
    }

    #[test]
    fn filter_history_items_uses_summary_index_fallback_without_timestamps() {
        let summary = json!({
            "role": "user",
            "content": "summary",
            "meta": {
                "type": COMPACTION_META_TYPE
            }
        });
        let history = vec![
            json!({ "role": "user", "content": "old question" }),
            json!({ "role": "assistant", "content": "old answer" }),
            summary.clone(),
            json!({ "role": "user", "content": "current question" }),
        ];

        let filtered = filter_history_items(&history);

        assert_eq!(filtered.summary_item, Some(summary));
        assert_eq!(filtered.compacted_until_ts, None);
        assert_eq!(filtered.summary_index, 2);
        assert!(filtered.head_items.is_empty());
        assert_eq!(filtered.tail_items.len(), 1);
        assert_eq!(filtered.tail_items[0]["content"], json!("current question"));
    }

    #[test]
    fn filter_history_items_keeps_recent_tail_before_summary_when_boundary_allows_it() {
        let summary = json!({
            "role": "user",
            "content": "summary",
            "timestamp": "2026-03-27T00:00:06Z",
            "meta": {
                "type": COMPACTION_META_TYPE,
                "compacted_until": "2026-03-27T00:00:02Z"
            }
        });
        let tail_user = json!({
            "role": "user",
            "content": "tail question",
            "timestamp": "2026-03-27T00:00:03Z"
        });
        let tail_assistant = json!({
            "role": "assistant",
            "content": "tail answer",
            "timestamp": "2026-03-27T00:00:04Z"
        });
        let current_user = json!({
            "role": "user",
            "content": "current question",
            "timestamp": "2026-03-27T00:00:07Z"
        });
        let history = vec![
            json!({
                "role": "user",
                "content": "old question",
                "timestamp": "2026-03-27T00:00:01Z"
            }),
            json!({
                "role": "assistant",
                "content": "old answer",
                "timestamp": "2026-03-27T00:00:02Z"
            }),
            tail_user.clone(),
            tail_assistant.clone(),
            summary,
            current_user.clone(),
        ];

        let filtered = filter_history_items(&history);

        assert_eq!(filtered.summary_index, 4);
        assert!(filtered.compacted_until_ts.is_some());
        assert!(filtered.head_items.is_empty());
        assert_eq!(
            filtered.tail_items,
            vec![tail_user, tail_assistant, current_user]
        );
    }

    #[test]
    fn materialize_history_items_prefers_committed_replacement_history_snapshot() {
        let summary_prefix = with_language("en-US", || i18n::t("history.compaction_prefix"));
        let summary = json!({
            "role": "system",
            "content": "summary",
            "meta": {
                "type": COMPACTION_META_TYPE,
                COMPACTION_REPLACEMENT_HISTORY_META_KEY: [
                    { "role": "user", "content": "snapshot question" },
                    { "role": "assistant", "content": "snapshot answer" },
                    { "role": "user", "content": format!("{summary_prefix}\nsnapshot summary") }
                ]
            }
        });
        let history = vec![
            json!({ "role": "user", "content": "old question" }),
            json!({ "role": "assistant", "content": "old answer" }),
            summary,
            json!({ "role": "user", "content": "future question" }),
        ];

        let materialized = materialize_history_items(&history);

        assert_eq!(materialized.len(), 4);
        assert_eq!(materialized[0]["content"], json!("snapshot question"));
        assert_eq!(materialized[1]["content"], json!("snapshot answer"));
        assert_eq!(
            materialized[2]["content"],
            json!(format!("{summary_prefix}\nsnapshot summary"))
        );
        assert_eq!(materialized[3]["content"], json!("future question"));
    }

    #[test]
    fn materialize_history_items_prefers_latest_replacement_history_snapshot() {
        let summary_prefix = with_language("en-US", || i18n::t("history.compaction_prefix"));
        let first_summary = json!({
            "role": "system",
            "content": "summary-1",
            "meta": {
                "type": COMPACTION_META_TYPE,
                COMPACTION_REPLACEMENT_HISTORY_META_KEY: [
                    { "role": "user", "content": "snapshot one" },
                    { "role": "user", "content": format!("{summary_prefix}\nsummary one") }
                ]
            }
        });
        let second_summary = json!({
            "role": "system",
            "content": "summary-2",
            "meta": {
                "type": COMPACTION_META_TYPE,
                COMPACTION_REPLACEMENT_HISTORY_META_KEY: [
                    { "role": "assistant", "content": "snapshot two" },
                    { "role": "user", "content": format!("{summary_prefix}\nsummary two") }
                ]
            }
        });
        let history = vec![
            json!({ "role": "user", "content": "old question" }),
            first_summary,
            json!({ "role": "user", "content": "middle question" }),
            second_summary,
            json!({ "role": "assistant", "content": "future answer" }),
        ];

        let materialized = materialize_history_items(&history);

        assert_eq!(materialized.len(), 3);
        assert_eq!(materialized[0]["content"], json!("snapshot two"));
        assert_eq!(
            materialized[1]["content"],
            json!(format!("{summary_prefix}\nsummary two"))
        );
        assert_eq!(materialized[2]["content"], json!("future answer"));
    }

    #[test]
    fn build_message_from_item_preserves_signed_anthropic_thinking_blocks() {
        let item = json!({
            "role": "assistant",
            "content": "",
            "reasoning_content": "step one",
            "meta": {
                "type": "tool_call",
                "anthropic_thinking_blocks": [
                    {"type": "thinking", "thinking": "step one", "signature": "signed-abc"}
                ]
            },
            "tool_calls": [{
                "id": "call_1",
                "type": "function",
                "function": {"name": "read_file", "arguments": "{}"}
            }]
        });
        let message = build_message_from_item(&item, true).expect("assistant replay");
        assert_eq!(
            message["anthropic_thinking_blocks"][0]["signature"],
            json!("signed-abc")
        );
        assert_eq!(message["reasoning_content"], json!("step one"));
    }

    #[test]
    fn build_message_from_item_excludes_visible_turn_error_rows() {
        let item = json!({
            "role": "assistant",
            "content": "模型不可用: LLM request failed: HTTP 550 (empty response body)",
            "meta": { "type": "turn_error" }
        });

        assert!(build_message_from_item(&item, true).is_none());
    }

    #[test]
    fn build_message_from_item_marks_engine_user_rows() {
        // 引擎自己写的 user 消息（截图跟进、提醒）在投影里保留标记，重放后
        // 上下文卡片才能把它和用户轮次分开。
        let injected = json!({
            "role": "user",
            "content": "Waited and captured a fresh desktop screenshot.",
            "meta": { "type": "model_context_internal", "hidden": true }
        });
        let message = build_message_from_item(&injected, true).expect("injected row");
        assert_eq!(message[INTERNAL_USER_FLAG], json!(true));

        let replayed = json!({
            "role": "user",
            "content": "Waited and captured a fresh desktop screenshot.",
            "internal_user": true
        });
        let message = build_message_from_item(&replayed, true).expect("replayed row");
        assert_eq!(message[INTERNAL_USER_FLAG], json!(true));

        let person = json!({ "role": "user", "content": "继续" });
        let message = build_message_from_item(&person, true).expect("person row");
        assert!(message.get(INTERNAL_USER_FLAG).is_none());
    }

    #[test]
    fn build_message_from_item_drops_terminal_tool_only_assistant_entries() {
        let history = vec![
            json!({
                "role": "assistant",
                "content": "",
                "meta": { "type": "tool_call" },
                "tool_calls": [{
                    "id": "call_final",
                    "type": "function",
                    "function": {
                        "name": "final_response",
                        "arguments": "{\"content\":\"ok\"}"
                    }
                }]
            }),
            json!({
                "role": "assistant",
                "content": "final answer"
            }),
        ];

        let messages = history
            .iter()
            .filter_map(|item| build_message_from_item(item, true))
            .collect::<Vec<_>>();

        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0]["content"], json!("final answer"));
    }

    #[test]
    fn build_message_from_item_filters_terminal_tool_calls_but_keeps_live_calls() {
        let item = json!({
            "role": "assistant",
            "content": "",
            "tool_calls": [
                {
                    "id": "call_final",
                    "type": "function",
                    "function": {
                        "name": "final_response",
                        "arguments": "{\"content\":\"ok\"}"
                    }
                },
                {
                    "id": "call_read",
                    "type": "function",
                    "function": {
                        "name": "read_file",
                        "arguments": "{\"path\":\"a.txt\"}"
                    }
                }
            ]
        });

        let message = build_message_from_item(&item, true).expect("message");
        let calls = message["tool_calls"].as_array().expect("tool calls array");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0]["function"]["name"], json!("read_file"));
    }

    #[test]
    fn build_message_from_item_normalizes_legacy_tool_call_shape_for_replay() {
        let item = json!({
            "role": "assistant",
            "content": "",
            "tool_calls": [{
                "id": "call_skill",
                "name": "skill_call",
                "arguments": "{\"name\":\"深度研究\"}"
            }]
        });

        let message = build_message_from_item(&item, true).expect("message");
        let calls = message["tool_calls"].as_array().expect("tool calls array");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0]["type"], json!("function"));
        assert_eq!(calls[0]["function"]["name"], json!("skill_call"));
        assert_eq!(
            calls[0]["function"]["arguments"],
            json!("{\"name\":\"深度研究\"}")
        );
    }

    #[test]
    fn build_message_from_item_preserves_replay_tool_arguments_order() {
        let item = json!({
            "role": "assistant",
            "content": "",
            "tool_calls": [{
                "id": "call_fetch",
                "type": "function",
                "function": {
                    "name": "web_fetch",
                    "arguments": "{\"url\":\"https://example.invalid/item\",\"extract_mode\":\"markdown\"}"
                }
            }]
        });
        let message = build_message_from_item(&item, true).expect("message");
        assert_eq!(message["tool_calls"], item["tool_calls"]);
    }

    #[test]
    fn filter_history_items_only_keeps_current_turn_when_boundary_is_after_tail() {
        let summary = json!({
            "role": "user",
            "content": "summary",
            "timestamp": "2026-03-27T00:00:06Z",
            "meta": {
                "type": COMPACTION_META_TYPE,
                "compacted_until": "2026-03-27T00:00:04Z"
            }
        });
        let current_user = json!({
            "role": "user",
            "content": "current question",
            "timestamp": "2026-03-27T00:00:07Z"
        });
        let history = vec![
            json!({
                "role": "user",
                "content": "old question",
                "timestamp": "2026-03-27T00:00:01Z"
            }),
            json!({
                "role": "assistant",
                "content": "old answer",
                "timestamp": "2026-03-27T00:00:02Z"
            }),
            json!({
                "role": "user",
                "content": "tail question",
                "timestamp": "2026-03-27T00:00:03Z"
            }),
            json!({
                "role": "assistant",
                "content": "tail answer",
                "timestamp": "2026-03-27T00:00:04Z"
            }),
            summary,
            current_user.clone(),
        ];

        let filtered = filter_history_items(&history);

        assert_eq!(filtered.summary_index, 4);
        assert!(filtered.compacted_until_ts.is_some());
        assert!(filtered.head_items.is_empty());
        assert_eq!(filtered.tail_items, vec![current_user]);
    }

    #[test]
    fn filter_history_items_retains_legacy_head_and_tail_anchors_around_summary() {
        let summary = json!({
            "role": "user",
            "content": "summary",
            "timestamp": "2026-03-27T00:00:07Z",
            "meta": {
                "type": COMPACTION_META_TYPE,
                "compacted_until": "2026-03-27T00:00:06Z",
                "retained_head_until_index": 1,
                "retained_tail_from_index": 4
            }
        });
        let head_user = json!({
            "role": "user",
            "content": "head question",
            "timestamp": "2026-03-27T00:00:01Z"
        });
        let head_assistant = json!({
            "role": "assistant",
            "content": "head answer",
            "timestamp": "2026-03-27T00:00:02Z"
        });
        let middle_user = json!({
            "role": "user",
            "content": "middle question",
            "timestamp": "2026-03-27T00:00:03Z"
        });
        let middle_assistant = json!({
            "role": "assistant",
            "content": "middle answer",
            "timestamp": "2026-03-27T00:00:04Z"
        });
        let tail_user = json!({
            "role": "user",
            "content": "tail question",
            "timestamp": "2026-03-27T00:00:05Z"
        });
        let tail_assistant = json!({
            "role": "assistant",
            "content": "tail answer",
            "timestamp": "2026-03-27T00:00:06Z"
        });
        let current_user = json!({
            "role": "user",
            "content": "current question",
            "timestamp": "2026-03-27T00:00:08Z"
        });
        let history = vec![
            head_user.clone(),
            head_assistant.clone(),
            middle_user,
            middle_assistant,
            tail_user.clone(),
            tail_assistant.clone(),
            summary.clone(),
            current_user.clone(),
        ];

        let filtered = filter_history_items(&history);

        assert_eq!(filtered.summary_item, Some(summary));
        assert_eq!(filtered.summary_index, 6);
        assert_eq!(filtered.head_items, vec![head_user, head_assistant]);
        assert_eq!(
            filtered.tail_items,
            vec![tail_user, tail_assistant, current_user]
        );
    }

    #[test]
    fn filter_history_items_applies_latest_retained_summary_without_reviving_old_turns() {
        let history = vec![
            json!({
                "role": "user",
                "content": "head question",
                "timestamp": "2026-03-27T00:00:01Z"
            }),
            json!({
                "role": "assistant",
                "content": "head answer",
                "timestamp": "2026-03-27T00:00:02Z"
            }),
            json!({
                "role": "user",
                "content": "dropped question",
                "timestamp": "2026-03-27T00:00:03Z"
            }),
            json!({
                "role": "assistant",
                "content": "dropped answer",
                "timestamp": "2026-03-27T00:00:04Z"
            }),
            json!({
                "role": "user",
                "content": "old tail question",
                "timestamp": "2026-03-27T00:00:05Z"
            }),
            json!({
                "role": "assistant",
                "content": "old tail answer",
                "timestamp": "2026-03-27T00:00:06Z"
            }),
            json!({
                "role": "user",
                "content": "older tail question",
                "timestamp": "2026-03-27T00:00:07Z"
            }),
            json!({
                "role": "assistant",
                "content": "older tail answer",
                "timestamp": "2026-03-27T00:00:08Z"
            }),
            json!({
                "role": "user",
                "content": "summary-1",
                "timestamp": "2026-03-27T00:00:09Z",
                "meta": {
                    "type": COMPACTION_META_TYPE,
                    "compacted_until": "2026-03-27T00:00:08Z",
                    "retained_head_until_index": 1,
                    "retained_tail_from_index": 4
                }
            }),
            json!({
                "role": "user",
                "content": "middle question",
                "timestamp": "2026-03-27T00:00:10Z"
            }),
            json!({
                "role": "assistant",
                "content": "middle answer",
                "timestamp": "2026-03-27T00:00:11Z"
            }),
            json!({
                "role": "user",
                "content": "latest tail question",
                "timestamp": "2026-03-27T00:00:12Z"
            }),
            json!({
                "role": "assistant",
                "content": "latest tail answer",
                "timestamp": "2026-03-27T00:00:13Z"
            }),
            json!({
                "role": "user",
                "content": "summary-2",
                "timestamp": "2026-03-27T00:00:14Z",
                "meta": {
                    "type": COMPACTION_META_TYPE,
                    "compacted_until": "2026-03-27T00:00:13Z",
                    "retained_head_until_index": 1,
                    "retained_tail_from_index": 6
                }
            }),
            json!({
                "role": "user",
                "content": "current question",
                "timestamp": "2026-03-27T00:00:15Z"
            }),
        ];

        let filtered = filter_history_items(&history);
        let kept_contents = filtered
            .head_items
            .iter()
            .chain(filtered.tail_items.iter())
            .map(|item| item["content"].as_str().unwrap_or("").to_string())
            .collect::<Vec<_>>();

        assert_eq!(filtered.summary_index, 13);
        assert_eq!(
            kept_contents,
            vec![
                "head question".to_string(),
                "head answer".to_string(),
                "middle question".to_string(),
                "middle answer".to_string(),
                "latest tail question".to_string(),
                "latest tail answer".to_string(),
                "current question".to_string(),
            ]
        );
        assert!(kept_contents
            .iter()
            .all(|content| !content.contains("dropped") && !content.contains("old tail")));
    }

    #[test]
    fn build_compaction_candidates_merge_legacy_retained_head_and_tail_without_summary() {
        let history = vec![
            json!({
                "role": "user",
                "content": "head question",
                "timestamp": "2026-03-27T00:00:01Z"
            }),
            json!({
                "role": "assistant",
                "content": "head answer",
                "timestamp": "2026-03-27T00:00:02Z"
            }),
            json!({
                "role": "user",
                "content": "middle question",
                "timestamp": "2026-03-27T00:00:03Z"
            }),
            json!({
                "role": "assistant",
                "content": "middle answer",
                "timestamp": "2026-03-27T00:00:04Z"
            }),
            json!({
                "role": "user",
                "content": "tail question",
                "timestamp": "2026-03-27T00:00:05Z"
            }),
            json!({
                "role": "assistant",
                "content": "tail answer",
                "timestamp": "2026-03-27T00:00:06Z"
            }),
            json!({
                "role": "user",
                "content": "summary",
                "timestamp": "2026-03-27T00:00:07Z",
                "meta": {
                    "type": COMPACTION_META_TYPE,
                    "compacted_until": "2026-03-27T00:00:06Z",
                    "retained_head_until_index": 1,
                    "retained_tail_from_index": 4
                }
            }),
            json!({
                "role": "user",
                "content": "current question",
                "timestamp": "2026-03-27T00:00:08Z"
            }),
        ];

        let (_, messages) = HistoryManager::build_compaction_candidates(&history);
        let contents = messages
            .iter()
            .map(|item| item["content"].as_str().unwrap_or("").to_string())
            .collect::<Vec<_>>();
        assert_eq!(
            contents,
            vec![
                "head question".to_string(),
                "head answer".to_string(),
                HistoryManager::format_compaction_summary("summary"),
                "tail question".to_string(),
                "tail answer".to_string(),
                "current question".to_string(),
            ]
        );
    }

    #[test]
    fn load_history_messages_uses_the_canonical_compaction_checkpoint() {
        let dir = tempdir().unwrap();
        let storage = Arc::new(SqliteStorage::new(
            dir.path()
                .join("state_1.sqlite")
                .to_string_lossy()
                .into_owned(),
        ));
        let workspace = WorkspaceManager::new(
            &dir.path().join("workspaces").to_string_lossy(),
            storage.clone(),
            0,
            &HashMap::new(),
        );
        let user = "sample-user";
        let thread = "sample-thread";
        seed_context_rows(
            dir.path(),
            &storage,
            user,
            thread,
            vec![
                json!({"role":"user","content":"earlier input"}),
                json!({"role":"assistant","content":"earlier output"}),
                json!({"role":"system","content":"sample summary","meta":{
                "type":"microcompaction","hidden":true,
                COMPACTION_REPLACEMENT_HISTORY_META_KEY:[{"role":"user","content":"retained input"},
                    {"role":"assistant","content":"retained output"}]}}),
                json!({"role":"user","content":"latest input"}),
            ],
        );
        assert_eq!(
            HistoryManager.load_history_messages(&workspace, user, thread, 0),
            vec![
                json!({"role":"user","content":"retained input"}),
                json!({"role":"assistant","content":"retained output"}),
                json!({"role":"user","content":"latest input"}),
            ]
        );
    }

    #[tokio::test]
    async fn execution_context_preserves_head_summary_prefix_and_tail_after_reopen() {
        let dir = tempdir().unwrap();
        let database = dir.path().join("state_1.sqlite");
        let storage = SqliteStorage::new(database.to_string_lossy().into_owned());
        let user = "sample-user";
        let thread = "sample-thread";
        let replacement = vec![
            json!({"role":"user", "content":"retained head input"}),
            json!({"role":"assistant", "content":"retained head output"}),
            json!({"role":"user", "content":HistoryManager::format_compaction_summary("sample summary")}),
            json!({"role":"user", "content":"retained tail input"}),
            json!({"role":"assistant", "content":"retained tail output"}),
        ];
        seed_context_rows(
            dir.path(),
            &storage,
            user,
            thread,
            vec![
                json!({"role":"user", "content":"earlier input"}),
                json!({"role":"system", "content":"sample summary", "meta":{
                    "type":COMPACTION_META_TYPE, "hidden":true,
                    COMPACTION_REPLACEMENT_HISTORY_META_KEY:replacement
                }}),
                json!({"role":"user", "content":"latest input"}),
            ],
        );
        drop(storage);
        let workspace = Arc::new(WorkspaceManager::new(
            &dir.path().join("workspaces").to_string_lossy(),
            Arc::new(SqliteStorage::new(database.to_string_lossy().into_owned())),
            0,
            &HashMap::new(),
        ));
        let mut expected = replacement;
        expected[2][crate::orchestrator_constants::COMPACTION_KIND_FIELD] = json!("summary");
        expected.push(json!({"role":"user", "content":"latest input"}));
        assert_eq!(
            HistoryManager.load_history_messages(&workspace, user, thread, 0),
            expected
        );
        assert_eq!(
            HistoryManager
                .load_execution_messages_async(
                    workspace,
                    user.into(),
                    thread.into(),
                    String::new(),
                )
                .await
                .unwrap(),
            expected
        );
    }

    #[tokio::test]
    async fn committed_compaction_prefix_survives_store_reopen_and_later_turn() {
        use crate::orchestrator_constants::{
            COMPACTION_CONTINUATION_KIND, COMPACTION_KIND_FIELD, COMPACTION_SUMMARY_KIND,
        };
        let dir = tempdir().unwrap();
        let path = dir
            .path()
            .join("history.sqlite")
            .to_string_lossy()
            .into_owned();
        let db = SqliteStorage::new(path.clone());
        let rows = vec![
            json!({"role":"user", "content":"sample summary", COMPACTION_KIND_FIELD: COMPACTION_SUMMARY_KIND}),
            json!({"role":"user", "content":"preserved question"}),
            json!({"role":"assistant", "content":"preserved response"}),
            json!({"role":"user", "content":"continue\n\n  exact spacing\n", COMPACTION_KIND_FIELD: COMPACTION_CONTINUATION_KIND}),
        ];
        let after = json!({"role":"assistant", "content":"continued response"});
        let next_user = json!({"role":"user", "content":"new question"});
        seed_context_rows(
            dir.path(),
            &db,
            "user",
            "thread",
            vec![
                json!({"role":"user", "content":"superseded input"}),
                json!({"role":"system", "content":"sample summary", "meta":{
                "type":COMPACTION_META_TYPE, COMPACTION_REPLACEMENT_HISTORY_META_KEY: rows}}),
                after.clone(),
                next_user.clone(),
            ],
        );
        drop(db);
        let workspace = WorkspaceManager::new(
            &dir.path().join("workspace").to_string_lossy(),
            Arc::new(SqliteStorage::new(path)),
            0,
            &HashMap::new(),
        );
        let rebuilt = HistoryManager.load_history_messages(&workspace, "user", "thread", 0);
        assert_eq!(rebuilt, [rows, vec![after, next_user]].concat());
    }

    #[test]
    fn load_history_messages_prefers_model_content_and_replays_microcompaction_marker() {
        let dir = tempdir().expect("tempdir");
        let db_path = dir.path().join("history-derived-model-input.db");
        let storage = Arc::new(SqliteStorage::new(db_path.to_string_lossy().to_string()));
        let workspace_root = dir.path().join("workspaces");
        let workspace = Arc::new(WorkspaceManager::new(
            workspace_root.to_string_lossy().as_ref(),
            storage.clone(),
            0,
            &HashMap::new(),
        ));
        let user_id = "history-test-user";
        let session_id = "history-test-session";
        let rows = vec![
            // Display-override row: derivation must replay model_content.
            json!({
                "role": "user",
                "content": "display text",
                "model_content": "model text",
                "session_id": session_id,
            }),
            json!({
                "role": "assistant",
                "content": "first answer",
                "session_id": session_id,
            }),
            json!({
                "role": "tool",
                "tool_call_id": "call_1",
                "content": "{\"tool\":\"read_file\",\"ok\":true}",
                "session_id": session_id,
            }),
            // Hidden model-only injection stays in the derived model input.
            json!({
                "role": "user",
                "content": "internal notice",
                "meta": { "type": "model_context_internal", "hidden": true, "internal_user": true },
                "session_id": session_id,
            }),
            // Microcompaction marker resets the derived history to its snapshot.
            json!({
                "role": "system",
                "content": "",
                "meta": {
                    "type": "microcompaction",
                    "hidden": true,
                    COMPACTION_REPLACEMENT_HISTORY_META_KEY: [
                        { "role": "user", "content": "reduced question" },
                        { "role": "assistant", "content": "reduced answer" }
                    ]
                },
                "session_id": session_id,
            }),
            json!({
                "role": "user",
                "content": "latest question",
                "session_id": session_id,
            }),
        ];
        seed_context_rows(dir.path(), &storage, user_id, session_id, rows);

        let messages = HistoryManager.load_history_messages(&workspace, user_id, session_id, 0);
        assert_eq!(
            messages,
            vec![
                json!({ "role": "user", "content": "reduced question" }),
                json!({ "role": "assistant", "content": "reduced answer" }),
                json!({ "role": "user", "content": "latest question" }),
            ]
        );
    }

    #[test]
    fn load_history_messages_replays_model_content_override_and_internal_rows() {
        let dir = tempdir().expect("tempdir");
        let db_path = dir.path().join("history-model-content.db");
        let storage = Arc::new(SqliteStorage::new(db_path.to_string_lossy().to_string()));
        let workspace_root = dir.path().join("workspaces");
        let workspace = Arc::new(WorkspaceManager::new(
            workspace_root.to_string_lossy().as_ref(),
            storage.clone(),
            0,
            &HashMap::new(),
        ));
        let user_id = "history-test-user";
        let session_id = "history-test-session";
        let rows = vec![
            json!({
                "role": "user",
                "content": "display text",
                "model_content": "model text",
                "session_id": session_id,
            }),
            json!({
                "role": "user",
                "content": "internal notice",
                "meta": { "type": "model_context_internal", "hidden": true, "internal_user": true },
                "session_id": session_id,
            }),
            json!({
                "role": "assistant",
                "content": "answer",
                "session_id": session_id,
            }),
        ];
        seed_context_rows(dir.path(), &storage, user_id, session_id, rows);

        let messages = HistoryManager.load_history_messages(&workspace, user_id, session_id, 0);
        assert_eq!(
            messages,
            vec![
                json!({ "role": "user", "content": "model text" }),
                // 引擎自己写的 user 行带来源标记，重放后仍能区分用户轮次。
                json!({ "role": "user", "content": "internal notice", "internal_user": true }),
                json!({ "role": "assistant", "content": "answer" }),
            ]
        );
    }
}
