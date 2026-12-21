use super::mcp_pack;
use super::{
    android_notifications, android_screen, browser_tool, desktop_automation, desktop_control,
    multimodal_generation_tool, phone_control, read_audio_tool, read_image_tool,
    thread_control_tool, web_fetch_tool, web_search_tool,
};
use crate::config::Config;
use crate::core::json_schema::normalize_tool_input_schema;
use crate::i18n;
use crate::schemas::ToolSpec;
use crate::services::goal;
use crate::services::tools::context::ToolContext;
use crate::skills::SkillRegistry;
use crate::user_tools::{UserToolBindings, UserToolKind};
use anyhow::Result;
use serde_json::{json, Value};
use serde_yaml::Value as YamlValue;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::OnceLock;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpToolAliasEntry {
    pub runtime_name: String,
    pub display_name: String,
    pub server_name: String,
    pub tool_name: String,
    pub tool_title: Option<String>,
}

fn sanitize_mcp_display_segment(value: &str) -> String {
    let mut output = String::new();
    let mut last_underscore = false;
    for ch in value.trim().chars() {
        let mapped = if ch.is_ascii_alphanumeric() {
            ch.to_ascii_lowercase()
        } else if ch == '_' || ch == '-' {
            ch
        } else if ch.is_alphanumeric() {
            ch
        } else {
            '_'
        };
        if mapped == '_' {
            if last_underscore {
                continue;
            }
            last_underscore = true;
        } else {
            last_underscore = false;
        }
        output.push(mapped);
    }
    output.trim_matches('_').to_string()
}

fn short_hash_suffix(value: &str) -> String {
    let mut state = std::collections::hash_map::DefaultHasher::new();
    value.hash(&mut state);
    let hash = format!("{:x}", state.finish());
    hash.chars().take(6).collect()
}

/// 冻结快照必须存运行时名：MCP 工具对模型暴露 display name（如 `lookup`），
/// 但允许集、执行与存储都用 `server@lookup`。若快照把 display name 当 id，
/// 下一轮与允许集求交时整个 MCP 工具面都会被滤掉。
pub fn tool_specs_with_runtime_names(config: &Config, specs: Vec<ToolSpec>) -> Vec<ToolSpec> {
    let lookup: HashMap<String, String> = build_mcp_tool_alias_entries(config)
        .into_iter()
        .map(|entry| (entry.display_name, entry.runtime_name))
        .collect();
    if lookup.is_empty() {
        return specs;
    }
    specs
        .into_iter()
        .map(|mut spec| {
            if let Some(runtime) = lookup.get(&spec.name) {
                if runtime != &spec.name {
                    spec.name = runtime.clone();
                }
            }
            spec
        })
        .collect()
}

/// 旧线程快照可能把 MCP display name 当成 id；加载时映射回运行时名，
/// 只改标识、不改变工具集合，不会把已经收回的权限重新放出来。
pub fn normalize_frozen_tool_ids(config: &Config, ids: &[String]) -> Vec<String> {
    let lookup: HashMap<String, String> = build_mcp_tool_alias_entries(config)
        .into_iter()
        .map(|entry| (entry.display_name, entry.runtime_name))
        .collect();
    if lookup.is_empty() {
        return ids.to_vec();
    }
    let mut seen = HashSet::new();
    ids.iter()
        .filter(|id| !id.trim().is_empty())
        .map(|id| lookup.get(id).cloned().unwrap_or_else(|| id.clone()))
        .filter(|id| seen.insert(id.clone()))
        .collect()
}

fn build_mcp_tool_alias_entries_from_raw(
    raw_entries: Vec<(String, String, String, Option<String>)>,
) -> Vec<McpToolAliasEntry> {
    let mut tool_counts: HashMap<String, usize> = HashMap::new();
    let mut tool_server_counts: HashMap<(String, String), usize> = HashMap::new();
    for (_, server_name, tool_name, _) in &raw_entries {
        *tool_counts.entry(tool_name.clone()).or_default() += 1;
        *tool_server_counts
            .entry((tool_name.clone(), server_name.clone()))
            .or_default() += 1;
    }

    let mut used_display_names = HashSet::new();
    let mut output = Vec::new();
    for (runtime_name, server_name, tool_name, tool_title) in raw_entries {
        let tool_segment = sanitize_mcp_display_segment(&tool_name);
        let server_segment = sanitize_mcp_display_segment(&server_name);
        let base = if tool_counts.get(&tool_name).copied().unwrap_or_default() <= 1 {
            tool_segment.clone()
        } else {
            format!("{tool_segment}__{server_segment}")
        };
        let same_server_count = tool_server_counts
            .get(&(tool_name.clone(), server_name.clone()))
            .copied()
            .unwrap_or_default();
        let preferred_title = tool_title
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned);
        let mut display_name = preferred_title.unwrap_or_else(|| {
            if same_server_count <= 1 {
                base.clone()
            } else {
                format!("{base}__{}", short_hash_suffix(&runtime_name))
            }
        });
        if display_name.is_empty() {
            display_name = format!("mcp_tool__{}", short_hash_suffix(&runtime_name));
        }
        if !used_display_names.insert(display_name.clone()) {
            let candidate = format!("{display_name}__{}", short_hash_suffix(&runtime_name));
            used_display_names.insert(candidate.clone());
            display_name = candidate;
        }
        output.push(McpToolAliasEntry {
            runtime_name,
            display_name,
            server_name,
            tool_name,
            tool_title,
        });
    }
    output
}

pub fn build_mcp_tool_alias_entries_for_names<I, S>(names: I) -> Vec<McpToolAliasEntry>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut raw_entries = Vec::new();
    for raw_name in names {
        let runtime_name = raw_name.as_ref().trim();
        let Some((server_name, tool_name)) = runtime_name.split_once('@') else {
            continue;
        };
        let server_name = server_name.trim();
        let tool_name = tool_name.trim();
        if server_name.is_empty() || tool_name.is_empty() {
            continue;
        }
        raw_entries.push((
            runtime_name.to_string(),
            server_name.to_string(),
            tool_name.to_string(),
            None,
        ));
    }
    build_mcp_tool_alias_entries_from_raw(raw_entries)
}

pub fn build_mcp_tool_alias_entries(config: &Config) -> Vec<McpToolAliasEntry> {
    let mut raw_entries = Vec::new();
    for server in &config.mcp.servers {
        if !server.enabled {
            continue;
        }
        if server.packaged {
            let server_name = server.name.trim();
            if server_name.is_empty() {
                continue;
            }
            let tool_title = server
                .display_name
                .as_ref()
                .map(|value| format!("{} MCP package", value.trim()))
                .filter(|value| !value.trim().is_empty());
            raw_entries.push((
                mcp_pack::runtime_name(server_name),
                server_name.to_string(),
                "mcp_package".to_string(),
                tool_title,
            ));
            continue;
        }
        let allow: HashSet<String> = server.allow_tools.iter().cloned().collect();
        for tool in &server.tool_specs {
            let tool_name = tool.name.trim();
            if tool_name.is_empty() {
                continue;
            }
            if !allow.is_empty() && !allow.contains(&tool.name) {
                continue;
            }
            raw_entries.push((
                format!("{}@{}", server.name, tool_name),
                server.name.trim().to_string(),
                tool_name.to_string(),
                tool.title.clone(),
            ));
        }
    }
    build_mcp_tool_alias_entries_from_raw(raw_entries)
}

const EXEC_COMMAND_BRIEF: &str = "Put the command in content. Optional workdir and yield_time_ms (default 10000). If still running, continue with command_session using the returned command_session_id and seq.";

/// Describe the same shell selected by local execution. The PowerShell host
/// and its major version use the launcher's existing probe cache.
fn exec_shell_description() -> (&'static str, &'static str) {
    use crate::core::command_utils::{self, ShellKind};
    let shell = crate::core::python_runtime::resolve_desktop_shell();
    match shell.kind {
        ShellKind::Bash | ShellKind::Sh
            if shell.kind == ShellKind::Bash
                || std::env::var_os(command_utils::SHELL_SCRIPT_ENV).is_some() =>
        {
            ("tool.spec.exec.shell_bash", "Use Bash syntax.")
        }
        ShellKind::Bash => ("tool.spec.exec.shell_bash", "Use Bash syntax."),
        ShellKind::Sh => (
            "tool.spec.exec.shell_sh",
            "Use Android POSIX sh syntax. Invoke scripts with sh script.sh.",
        ),
        ShellKind::PowerShell => match command_utils::powershell_major_version() {
            Some(version) if version < 5 => (
                "tool.spec.exec.shell_powershell_legacy",
                "Use legacy Windows PowerShell syntax (2–4). Avoid &&, ||, Get-Content -Raw and ::new().",
            ),
            Some(version) if version >= 7 => (
                "tool.spec.exec.shell_pwsh",
                "Use PowerShell 7 (pwsh) syntax directly, e.g. foreach and Select-Object -First 1. Run Bash scripts explicitly with bash script.sh if available.",
            ),
            _ => (
                "tool.spec.exec.shell_powershell",
                "Use Windows PowerShell syntax. Avoid && and ||. Run Bash scripts explicitly with bash script.sh if available.",
            ),
        },
        ShellKind::Cmd => (
            "tool.spec.exec.shell_cmd",
            "Use cmd.exe syntax. Invoke other interpreters explicitly if available.",
        ),
    }
}

fn localized_tool_title(name: &str, language: &str) -> Option<String> {
    let key = format!("tool.title.{name}");
    let value = i18n::t_in_language(&key, language);
    let value = value.trim().to_string();
    if value.is_empty() || value == key {
        None
    } else {
        Some(value)
    }
}

pub(crate) fn builtin_tool_specs_with_language(language: &str) -> Vec<ToolSpec> {
    let t = |key: &str| i18n::t_in_language(key, language);
    let schedule_task_schema = || {
        // One flat action object. Shared field types live in $defs so every
        // parameter is declared once instead of being repeated across eleven
        // oneOf branches. The executor still enforces per-action requirements
        // (add needs message + a schedule, id actions need job_id) and rejects
        // unknown keys, so no model-side union is needed.
        let reference = |name: &str| json!({"$ref": format!("#/$defs/{name}")});
        json!({
            "type": "object",
            "$defs": {
                "s": {"type":"string","minLength":1},
                "b": {"type":"boolean"},
                "schedule": {
                    "type":"object", "additionalProperties":false,
                    "properties": {
                        "kind":{"type":"string","enum":["at","every","cron"]},
                        "at":reference("s"), "every_ms":{"type":"integer","minimum":1000},
                        "cron":reference("s"), "tz":reference("s")
                    }, "required":["kind"]
                }
            },
            "properties": {
                "action": {
                    "type":"string",
                    "enum":["add","update","get","remove","enable","disable","run","list","status"],
                    "description":"add takes message plus schedule_text or schedule, not job_id. For update/get/remove/enable/disable/run, use the returned job.job_id."
                },
                "job_id": reference("s"),
                "name": reference("s"),
                "message": reference("s"),
                "schedule_text": {"type":"string","minLength":1,"description":"Natural-language schedule for add/update. Recurring: 'every 5 minutes', '每 5 分钟', 'daily at 9am', '每天 09:00', '每周一 10:30', or cron such as '0 9 * * *'. One-shot: '3 分钟后', 'in 30 minutes', 'after 2h', or an absolute time such as '2027-06-01T09:00:00Z' / '2027-06-01 09:00' (local) — one-shot jobs are stored as kind=at and self-deleting by default."},
                "schedule": reference("schedule"),
                "session": {"type":"string","enum":["main","isolated"],"description":"main interrupts the bound thread and runs there; isolated runs in its own child thread and posts the result back to the bound thread."},
                "enabled": reference("b")
            },
            "required": ["action"],
            "additionalProperties": false
        })
    };
    let memory_manager_schema = || {
        // Flat action object with $defs reuse; the seven oneOf branches used to
        // repeat the same string/limit/order definitions. Action-specific
        // requirements are enforced by the executor, not by the model surface.
        let reference = |name: &str| json!({"$ref": format!("#/$defs/{name}")});
        json!({
            "type": "object",
            "$defs": {
                "s": {"type":"string","minLength":1},
                "limit": {"type":"integer","minimum":1,"maximum":200},
                "order": {"type":"string","enum":["desc","asc"]}
            },
            "properties": {
                "action": {
                    "type":"string",
                    "enum":["list","search","get","add","update","remove","clear"],
                    "description":"add/update need content; get/remove need memory_id; clear deletes every fragment in the current scope."
                },
                "query": reference("s"),
                "limit": reference("limit"),
                "order": reference("order"),
                "memory_id": reference("s"),
                "title": reference("s"),
                "content": {"type":"string","minLength":1,"description":"Memory body; required for add/update."},
                "tag": reference("s"),
                "related_memory_id": reference("s"),
                "memory_time": reference("s")
            },
            "required": ["action"],
            "additionalProperties": false
        })
    };
    let mut specs = vec![
        ToolSpec {
            name: "计划面板".to_string(),
            title: None,
            description: t("tool.spec.plan.description"),
            input_schema: super::schema::object(vec![
                super::schema::string("explanation")
                    .desc(t("tool.spec.plan.args.explanation"))
                    .optional(),
                super::schema::array("plan")
                    .desc(t("tool.spec.plan.args.plan"))
                    .min_items(1)
                    .max_items(12)
                    .items(
                        super::schema::object_param("_")
                            .props(vec![
                                super::schema::string("step")
                                    .desc(t("tool.spec.plan.args.plan.step")),
                                super::schema::string("status")
                                    .desc(t("tool.spec.plan.args.plan.status"))
                                    .enums(vec!["pending", "in_progress", "completed"]),
                            ])
                            // 单一形态（对齐 codex 的 update_plan）：每步必带
                            // step + status，步骤内不再接受额外键；运行时仍容忍
                            // title/content 等别名与字符串清单，但 schema 只宣传一种写法，
                            // 少一种选择就少一次“两种形态混着用”的重试。
                            .closed(),
                    ),
            ]),
        },
        ToolSpec {
            name: "问询面板".to_string(),
            title: None,
            description: t("tool.spec.question_panel.description"),
            input_schema: super::schema::object(vec![super::schema::array("questions")
                .desc(t("tool.spec.question_panel.args.questions"))
                .min_items(1)
                .max_items(4)
                .items(
                    super::schema::object_param("_")
                        .props(vec![
                            super::schema::string("question")
                                .desc(t("tool.spec.question_panel.args.questions.question")),
                            super::schema::array("options")
                                .desc(t("tool.spec.question_panel.args.options"))
                                .min_items(1)
                                .max_items(4)
                                .items(
                                    super::schema::object_param("_")
                                        .props(vec![
                                            super::schema::string("label")
                                                .desc(t("tool.spec.question_panel.args.options.label")),
                                            super::schema::string("description")
                                                .desc(t(
                                                    "tool.spec.question_panel.args.options.description",
                                                ))
                                                .optional(),
                                            super::schema::boolean("recommended")
                                                .desc(t(
                                                    "tool.spec.question_panel.args.options.recommended",
                                                ))
                                                .optional(),
                                        ])
                                        .closed(),
                                ),
                            super::schema::boolean("multiple")
                                .desc(t("tool.spec.question_panel.args.multiple"))
                                .optional(),
                        ])
                        .closed(),
                ),
            ]),
        },
        ToolSpec {
            name: "定时任务".to_string(),
            title: None,
            description: t("tool.spec.schedule_task.description"),
            input_schema: schedule_task_schema(),
        },
        ToolSpec {
            name: "记忆管理".to_string(),
            title: None,
            description: t("tool.spec.memory_manager.description"),
            input_schema: memory_manager_schema(),
        },
        ToolSpec {
            name: "执行命令".to_string(),
            title: None,
            description: t("tool.spec.exec.description"),
            input_schema: super::schema::object(vec![
                super::schema::string("description").desc(t("tool.spec.exec.args.description")),
                super::schema::string("content").desc(t("tool.spec.exec.args.content")),
                super::schema::string("workdir")
                    .desc(t("tool.spec.exec.args.workdir"))
                    .optional(),
                super::schema::integer("yield_time_ms")
                    .desc(t("tool.spec.exec.args.yield_time_ms"))
                    .min(50)
                    .max(30000)
                    .optional(),
                super::schema::boolean("run_in_background")
                    .desc(t("tool.spec.exec.args.run_in_background"))
                    .optional(),
            ]),
        },
        ToolSpec {
            name: "命令会话".to_string(),
            title: None,
            description: t("tool.spec.command_session.description"),
            input_schema: super::schema::object(vec![
                super::schema::string("command_session_id")
                    .desc(t("tool.spec.command_session.args.id"))
                    .optional(),
                super::schema::string("chars")
                    .desc(t("tool.spec.command_session.args.input"))
                    .optional(),
                super::schema::integer("yield_time_ms")
                    .desc(t("tool.spec.command_session.args.yield_time_ms"))
                    .min(0)
                    .max(300000)
                    .optional(),
                super::schema::integer("after_seq")
                    .desc(t("tool.spec.command_session.args.after_seq"))
                    .min(0)
                    .optional(),
                super::schema::string("wait_for")
                    .desc(t("tool.spec.command_session.args.wait_for"))
                    .enums(vec!["exit", "output"])
                    .optional(),
            ]),
        },
        ToolSpec {
            name: "列出文件".to_string(),
            title: None,
            description: t("tool.spec.list.description"),
            input_schema: super::schema::object(vec![
                super::schema::string("path")
                    .desc(t("tool.spec.list.args.path"))
                    .optional(),
                super::schema::integer("max_depth")
                    .desc(t("tool.spec.list.args.max_depth"))
                    .min(0)
                    .optional(),
                super::schema::boolean("top_level_only")
                    .desc(t("tool.spec.list.args.top_level_only"))
                    .default_value(json!(false))
                    .optional(),
                super::schema::boolean("folders_first")
                    .desc(t("tool.spec.list.args.folders_first"))
                    .default_value(json!(true))
                    .optional(),
                super::schema::string("cursor")
                    .desc(t("tool.spec.list.args.cursor"))
                    .optional(),
                super::schema::integer("limit")
                    .desc(t("tool.spec.list.args.limit"))
                    .min(1)
                    .max(500)
                    .optional(),
                super::schema::array("exclude")
                    .desc(t("tool.spec.list.args.exclude"))
                    .items(super::schema::string("_"))
                    .optional(),
                super::schema::boolean("include_ignored")
                    .desc(t("tool.spec.list.args.include_ignored"))
                    .default_value(json!(false))
                    .optional(),
            ]),
        },
        ToolSpec {
            name: "文件名匹配".to_string(),
            title: None,
            description: t("tool.spec.glob.description"),
            input_schema: super::schema::object(vec![
                super::schema::string("pattern").desc(t("tool.spec.glob.args.pattern")),
                super::schema::string("path")
                    .desc(t("tool.spec.glob.args.path"))
                    .optional(),
                super::schema::array("exclude")
                    .desc(t("tool.spec.glob.args.exclude"))
                    .items(super::schema::string("_"))
                    .optional(),
                super::schema::boolean("include_ignored")
                    .desc(t("tool.spec.glob.args.include_ignored"))
                    .default_value(json!(false))
                    .optional(),
                super::schema::integer("offset")
                    .desc(t("tool.spec.glob.args.offset"))
                    .min(0)
                    .optional(),
            ]),
        },
        ToolSpec {
            name: "搜索内容".to_string(),
            title: None,
            description: t("tool.spec.search.description"),
            input_schema: super::schema::object(vec![
                super::schema::string("query").desc(t("tool.spec.search.args.query")),
                super::schema::string("pattern")
                    .desc(t("tool.spec.search.args.pattern"))
                    .optional(),
                super::schema::string("path")
                    .desc(t("tool.spec.search.args.path"))
                    .optional(),
                // 声明为数组：调用方天然按清单传多个模式，若这里声明 string，
                // 参数层会把数组整串转成 `["*.rs"]` 这样的字面量，过滤就失效了。
                super::schema::array("glob")
                    .desc(t("tool.spec.search.args.glob"))
                    .items(super::schema::string("_"))
                    .optional(),
                super::schema::array("include")
                    .desc(t("tool.spec.search.args.include"))
                    .items(super::schema::string("_"))
                    .optional(),
                super::schema::array("exclude")
                    .desc(t("tool.spec.search.args.exclude"))
                    .items(super::schema::string("_"))
                    .optional(),
                super::schema::string("query_mode")
                    .desc(t("tool.spec.search.args.query_mode"))
                    .enums(vec!["literal", "regex"])
                    .optional(),
                super::schema::boolean("case_sensitive")
                    .desc(t("tool.spec.search.args.case_sensitive"))
                    .optional(),
                super::schema::integer("max_matches")
                    .desc(t("tool.spec.search.args.max_matches"))
                    .min(1)
                    .max(2000)
                    .optional(),
                super::schema::integer("offset")
                    .desc(t("tool.spec.search.args.offset"))
                    .min(0)
                    .optional(),
                super::schema::integer("timeout_ms")
                    .desc("Search timeout in milliseconds (default 30000).")
                    .min(1)
                    .max(120000)
                    .optional(),
                super::schema::integer("context_before")
                    .desc(t("tool.spec.search.args.context_before"))
                    .min(0)
                    .max(80)
                    .optional(),
                super::schema::integer("context_after")
                    .desc(t("tool.spec.search.args.context_after"))
                    .min(0)
                    .max(80)
                    .optional(),
                super::schema::integer("context_matches")
                    .desc(t("tool.spec.search.args.context_matches"))
                    .min(0)
                    .max(32)
                    .optional(),
                super::schema::string("mode")
                    .desc(t("tool.spec.search.args.mode"))
                    .enums(vec!["content", "paths"])
                    .optional(),
                super::schema::boolean("files_only")
                    .desc(t("tool.spec.search.args.files_only"))
                    .optional(),
                super::schema::boolean("search_binary")
                    .desc(t("tool.spec.search.args.search_binary"))
                    .default_value(json!(false))
                    .optional(),
            ]),
        },
        ToolSpec {
            name: "读取文件".to_string(),
            title: None,
            description: format!(
                "{} {} {} {}",
                t("tool.spec.read.description"),
                "Read on demand: if you already know the spot, read only that start_line/end_line window; if you do not, locate it first with search_content or pattern and then read one narrow window instead of pulling in a large file end to end.",
                "Repeating an identical read in the same thread returns unchanged=true with a one-line notice instead of the body, because those exact bytes are already in the conversation; pass fresh=true to force a full re-read.",
                "To inspect a complete saved tool result, pass its original result_handle as path (tool-result: prefix, current task thread only). Files use 1-based start_line/end_line; saved results use 0-based UTF-8 byte offset and limit; do not combine them. Saved results support literal query search. Continue with the returned next_offset."
            ),
            input_schema: super::schema::object(vec![
                super::schema::string("path").desc(format!(
                    "{} {}",
                    t("tool.spec.read.args.path"),
                    "Also accepts a tool-result: handle from the current task thread; pass the complete original handle unchanged."
                )),
                super::schema::integer("start_line")
                    .desc(t("tool.spec.read.args.start_line"))
                    .optional(),
                super::schema::integer("end_line")
                    .desc(t("tool.spec.read.args.end_line"))
                    .optional(),
                super::schema::string("mode")
                    .desc("Read mode: slice returns raw lines by range (default); indentation reads the indentation block at start_line; outline returns Markdown headings and common code declarations with source line numbers for targeted follow-up reads.")
                    .enums(vec!["slice", "indentation", "outline"])
                    .default_value(json!("slice"))
                    .optional(),
                super::schema::string("pattern")
                    .desc("Slice mode only: locate regex matches in this file and return their surrounding lines in one call; cannot be combined with line ranges. Returns at most 16 matches and 500 lines by default. Use query_mode=literal for fixed-string matching.")
                    .min_len(1)
                    .max_len(512)
                    .optional(),
                super::schema::string("query_mode")
                    .desc("Matching mode for pattern: regex (default) or literal.")
                    .enums(vec!["regex", "literal"])
                    .optional(),
                super::schema::boolean("case_sensitive")
                    .desc("Whether pattern matching is case-sensitive; default false.")
                    .optional(),
                super::schema::integer("context")
                    .desc("Lines returned before and after each pattern match, default 3, range 0..500; overlapping context is merged and capped at 500 lines per call.")
                    .min(0)
                    .max(500)
                    .optional(),
                super::schema::integer("output_budget_bytes")
                    .desc("Byte budget for ordinary file output, default 16384, range 1024..2097152. Overflow is explicitly marked; continue with pattern or a narrower range.")
                    .min(1024)
                    .max(2097152)
                    .default_value(json!(16384))
                    .optional(),
                super::schema::integer("offset")
                    .desc("For files, a 1-based line offset; for tool-result: handles, a zero-based UTF-8 byte offset. Continue saved results with next_offset.")
                    .min(0)
                    .optional(),
                super::schema::integer("limit")
                    .desc("For files, the line count; it works on its own, so without start_line/offset it means 'read the first limit lines' (default and maximum 500). For tool-result: handles, the byte budget (default 8192, maximum 16384).")
                    .min(1)
                    .max(16384)
                    .optional(),
                super::schema::string("query")
                    .desc("For tool-result: handles only: non-empty literal search text (not a regex), at most 512 UTF-8 bytes. Search from offset and return bounded matching excerpts.")
                    .min_len(1)
                    .max_len(512)
                    .optional(),
                super::schema::boolean("fresh")
                    .desc(t("tool.spec.read.args.fresh"))
                    .default_value(json!(false))
                    .optional(),
            ]),
        },
        ToolSpec {
            name: read_image_tool::TOOL_READ_IMAGE.to_string(),
            title: None,
            description: t("tool.spec.read_image.description"),
            input_schema: super::schema::object(vec![
                super::schema::string("path").desc(t("tool.spec.read_image.args.path")),
                super::schema::string("crop")
                    .desc(t("tool.spec.read_image.args.crop"))
                    .optional(),
                super::schema::string("crop_xyxy")
                    .desc(t("tool.spec.read_image.args.crop_xyxy"))
                    .optional(),
                super::schema::number("scale")
                    .desc(t("tool.spec.read_image.args.scale"))
                    .max(16)
                    .optional(),
                super::schema::boolean("stats")
                    .desc(t("tool.spec.read_image.args.stats"))
                    .optional(),
                super::schema::boolean("stats_only")
                    .desc(t("tool.spec.read_image.args.stats_only"))
                    .optional(),
                super::schema::string("compare_with")
                    .desc(t("tool.spec.read_image.args.compare_with"))
                    .optional(),
                super::schema::string("compare_mode")
                    .desc(t("tool.spec.read_image.args.compare_mode"))
                    .enums(vec!["side_by_side", "diff"])
                    .optional(),
                super::schema::integer("compare_frame")
                    .desc(t("tool.spec.read_image.args.compare_frame"))
                    .optional(),
                super::schema::number("frame_rate")
                    .desc(t("tool.spec.read_image.args.frame_rate"))
                    .optional(),
                super::schema::integer("frame_step")
                    .desc(t("tool.spec.read_image.args.frame_step"))
                    .optional(),
                super::schema::integer("frame")
                    .desc(t("tool.spec.read_image.args.frame"))
                    .optional(),
                super::schema::array("frames")
                    .desc(t("tool.spec.read_image.args.frames"))
                    .items(super::schema::integer("_"))
                    .max_items(8)
                    .optional(),
                super::schema::integer("frame_start")
                    .desc(t("tool.spec.read_image.args.frame_start"))
                    .optional(),
                super::schema::boolean("sheet")
                    .desc(t("tool.spec.read_image.args.sheet"))
                    .optional(),
            ]),
        },
        read_audio_tool::spec(language),
        ToolSpec {
            name: multimodal_generation_tool::TOOL_GENERATE_SPEECH.to_string(),
            title: None,
            description: t("tool.spec.generate_speech.description"),
            input_schema: super::schema::object(vec![
                super::schema::string("text").desc(t("tool.spec.generate_speech.args.text")),
                super::schema::string("path")
                    .desc(t("tool.spec.generate_speech.args.path"))
                    .optional(),
                super::schema::string("model_name")
                    .desc(t("tool.spec.generate_speech.args.model_name"))
                    .optional(),
                super::schema::string("voice")
                    .desc(t("tool.spec.generate_speech.args.voice"))
                    .optional(),
                super::schema::string("instructions")
                    .desc(t("tool.spec.generate_speech.args.instructions"))
                    .optional(),
                super::schema::string("response_format")
                    .desc(t("tool.spec.generate_speech.args.response_format"))
                    .optional(),
                super::schema::number("speed")
                    .desc(t("tool.spec.generate_speech.args.speed"))
                    .optional(),
                super::schema::string("reference_path")
                    .desc(t("tool.spec.generate_speech.args.reference_path"))
                    .optional(),
                super::schema::string("ref_audio")
                    .desc(t("tool.spec.generate_speech.args.ref_audio"))
                    .optional(),
                super::schema::string("ref_text")
                    .desc(t("tool.spec.generate_speech.args.ref_text"))
                    .optional(),
                super::schema::object_param("model_specific_params")
                    .desc(t("tool.spec.generate_speech.args.model_specific_params"))
                    .optional(),
            ]),
        },
        ToolSpec {
            name: multimodal_generation_tool::TOOL_TRANSCRIBE_SPEECH.to_string(),
            title: None,
            description: t("tool.spec.transcribe_speech.description"),
            input_schema: super::schema::object(vec![
                super::schema::string("path").desc(t("tool.spec.transcribe_speech.args.path")),
                super::schema::string("source_public_path")
                    .desc(t("tool.spec.transcribe_speech.args.source_public_path"))
                    .optional(),
                super::schema::string("model_name")
                    .desc(t("tool.spec.transcribe_speech.args.model_name"))
                    .optional(),
                super::schema::string("language")
                    .desc(t("tool.spec.transcribe_speech.args.language"))
                    .optional(),
                super::schema::string("prompt")
                    .desc(t("tool.spec.transcribe_speech.args.prompt"))
                    .optional(),
                super::schema::string("response_format")
                    .desc(t("tool.spec.transcribe_speech.args.response_format"))
                    .optional(),
                super::schema::number("temperature")
                    .desc(t("tool.spec.transcribe_speech.args.temperature"))
                    .optional(),
                super::schema::string("filename")
                    .desc(t("tool.spec.transcribe_speech.args.filename"))
                    .optional(),
                super::schema::string("content_type")
                    .desc(t("tool.spec.transcribe_speech.args.content_type"))
                    .optional(),
            ]),
        },
        ToolSpec {
            name: multimodal_generation_tool::TOOL_GENERATE_IMAGE.to_string(),
            title: None,
            description: t("tool.spec.generate_image.description"),
            input_schema: super::schema::object(vec![
                super::schema::string("prompt").desc(t("tool.spec.generate_image.args.prompt")),
                super::schema::string("path")
                    .desc(t("tool.spec.generate_image.args.path"))
                    .optional(),
                super::schema::string("model_name")
                    .desc(t("tool.spec.generate_image.args.model_name"))
                    .optional(),
                super::schema::string("size")
                    .desc(t("tool.spec.generate_image.args.size"))
                    .optional(),
                super::schema::string("output_format")
                    .desc(t("tool.spec.generate_image.args.output_format"))
                    .optional(),
                super::schema::string("negative_prompt")
                    .desc(t("tool.spec.generate_image.args.negative_prompt"))
                    .optional(),
                super::schema::integer("num_inference_steps")
                    .desc(t("tool.spec.generate_image.args.num_inference_steps"))
                    .optional(),
                super::schema::number("guidance_scale")
                    .desc(t("tool.spec.generate_image.args.guidance_scale"))
                    .optional(),
                super::schema::integer("seed")
                    .desc(t("tool.spec.generate_image.args.seed"))
                    .min(0)
                    .max(4_294_967_295)
                    .optional(),
                super::schema::string("input_path")
                    .desc(t("tool.spec.generate_image.args.input_path"))
                    .optional(),
                super::schema::array("input_paths")
                    .desc(t("tool.spec.generate_image.args.input_paths"))
                    .items(super::schema::string("_"))
                    .optional(),
                super::schema::string("mask_path")
                    .desc(t("tool.spec.generate_image.args.mask_path"))
                    .optional(),
                super::schema::string("reference_path")
                    .desc(t("tool.spec.generate_image.args.reference_path"))
                    .optional(),
                super::schema::number("strength")
                    .desc(t("tool.spec.generate_image.args.strength"))
                    .min(0)
                    .max(1)
                    .optional(),
                super::schema::boolean("overwrite")
                    .desc(t("tool.spec.generate_image.args.overwrite"))
                    .optional(),
                super::schema::number("true_cfg_scale")
                    .desc(t("tool.spec.generate_image.args.true_cfg_scale"))
                    .optional(),
                super::schema::integer("output_compression")
                    .desc(t("tool.spec.generate_image.args.output_compression"))
                    .optional(),
                super::schema::integer("layers")
                    .desc(t("tool.spec.generate_image.args.layers"))
                    .optional(),
                super::schema::integer("resolution")
                    .desc(t("tool.spec.generate_image.args.resolution"))
                    .optional(),
            ]),
        },
        ToolSpec {
            name: multimodal_generation_tool::TOOL_GENERATE_VIDEO.to_string(),
            title: None,
            description: t("tool.spec.generate_video.description"),
            input_schema: super::schema::object(vec![
                super::schema::string("prompt").desc(t("tool.spec.generate_video.args.prompt")),
                super::schema::string("path")
                    .desc(t("tool.spec.generate_video.args.path"))
                    .optional(),
                super::schema::string("model_name")
                    .desc(t("tool.spec.generate_video.args.model_name"))
                    .optional(),
                super::schema::string("size")
                    .desc(t("tool.spec.generate_video.args.size"))
                    .optional(),
                super::schema::number("seconds")
                    .desc(t("tool.spec.generate_video.args.seconds"))
                    .optional(),
                super::schema::integer("fps")
                    .desc(t("tool.spec.generate_video.args.fps"))
                    .optional(),
                super::schema::integer("num_frames")
                    .desc(t("tool.spec.generate_video.args.num_frames"))
                    .optional(),
                super::schema::string("negative_prompt")
                    .desc(t("tool.spec.generate_video.args.negative_prompt"))
                    .optional(),
                super::schema::integer("num_inference_steps")
                    .desc(t("tool.spec.generate_video.args.num_inference_steps"))
                    .optional(),
                super::schema::number("guidance_scale")
                    .desc(t("tool.spec.generate_video.args.guidance_scale"))
                    .optional(),
                super::schema::number("guidance_scale_2")
                    .desc(t("tool.spec.generate_video.args.guidance_scale_2"))
                    .optional(),
                super::schema::number("boundary_ratio")
                    .desc(t("tool.spec.generate_video.args.boundary_ratio"))
                    .optional(),
                super::schema::number("flow_shift")
                    .desc(t("tool.spec.generate_video.args.flow_shift"))
                    .optional(),
                super::schema::integer("seed")
                    .desc(t("tool.spec.generate_video.args.seed"))
                    .optional(),
                super::schema::boolean("enable_frame_interpolation")
                    .desc(t("tool.spec.generate_video.args.enable_frame_interpolation"))
                    .optional(),
            ]),
        },
        ToolSpec {
            name: "技能调用".to_string(),
            title: None,
            description: t("tool.spec.skill_call.description"),
            input_schema: super::schema::object(vec![
                super::schema::string("name")
                    .desc(t("tool.spec.skill_call.args.name")),
                super::schema::string("action")
                    .desc("load (default) returns SKILL.md plus its resource index in one page; read fetches one bounded resource page; manifest returns metadata and one resource-index page only")
                    .enums(vec!["load", "read", "manifest"])
                    .optional(),
                super::schema::string("path")
                    .desc("Skill-relative resource path, default SKILL.md")
                    .optional(),
                super::schema::string("section")
                    .desc("Optional Markdown heading to read")
                    .optional(),
                super::schema::integer("start_line")
                    .desc("1-based line offset for bounded reads")
                    .min(1)
                    .optional(),
                super::schema::integer("line_limit")
                    .desc("Maximum lines to return (default 800 for load, 160 for read; capped by runtime)")
                    .min(1)
                    .max(800)
                    .optional(),
                super::schema::string("cursor")
                    .desc("Opaque UTF-8 continuation cursor from a prior read; mutually exclusive with section, start_line and full.")
                    .optional(),
                super::schema::integer("bytes_limit")
                    .desc("Maximum UTF-8 bytes for one page (default 49152 for load, 16384 for read; maximum 65536).")
                    .min(4)
                    .max(65536)
                    .optional(),
                super::schema::string("manifest_cursor")
                    .desc("Opaque resource-index cursor from a prior manifest page; use only with action=manifest.")
                    .optional(),
            ]),
        },
        ToolSpec {
            name: "写入文件".to_string(),
            title: None,
            description: t("tool.spec.write.description"),
            input_schema: super::schema::object(vec![
                super::schema::string("path")
                    .desc(t("tool.spec.write.args.path")),
                super::schema::string("content")
                    .desc(t("tool.spec.write.args.content")),
                super::schema::boolean("dry_run")
                    .desc(t("tool.spec.write.args.dry_run"))
                    .optional(),
            ]),
        },
        ToolSpec {
            // 由原 `编辑` 与 `str_replace_editor` 合并：字面替换为主，
            // 兼容补丁（input）与子命令（command）；各形态的必填项在运行时校验。
            name: "文本编辑".to_string(),
            title: None,
            description: t("tool.spec.text_edit.description"),
            input_schema: super::schema::object(vec![
                super::schema::string("file_path").desc(t("tool.spec.text_edit.args.file_path")).optional(),
                super::schema::string("old_string")
                    .desc(t("tool.spec.text_edit.args.old_string"))
                    .optional(),
                super::schema::string("new_string")
                    .desc(t("tool.spec.text_edit.args.new_string"))
                    .optional(),
                super::schema::boolean("replace_all")
                    .desc(t("tool.spec.text_edit.args.replace_all"))
                    .optional(),
                super::schema::string("input")
                    .desc(t("tool.spec.text_edit.args.input"))
                    .optional(),
                super::schema::boolean("dry_run")
                    .desc(t("tool.spec.text_edit.args.dry_run"))
                    .optional(),
                super::schema::integer("start_line")
                    .desc(t("tool.spec.text_edit.args.start_line"))
                    .optional(),
                super::schema::integer("end_line")
                    .desc(t("tool.spec.text_edit.args.end_line"))
                    .optional(),
                super::schema::string("anchor")
                    .desc(t("tool.spec.text_edit.args.anchor"))
                    .optional(),
                super::schema::string("command")
                    .desc(t("tool.spec.text_edit.args.command"))
                    .enums(vec!["view", "create", "str_replace", "insert", "undo_edit", "redo"])
                    .optional(),
                super::schema::string("file_text")
                    .desc(t("tool.spec.text_edit.args.file_text"))
                    .optional(),
                super::schema::integer("insert_line")
                    .desc(t("tool.spec.text_edit.args.insert_line"))
                    .optional(),
                super::schema::array("view_range")
                    .desc(t("tool.spec.text_edit.args.view_range"))
                    .items(super::schema::integer("_"))
                    .optional(),
                super::schema::string("on_miss")
                    .desc(t("tool.spec.text_edit.args.on_miss"))
                    .enums(vec!["stop", "continue"])
                    .optional(),
                // `edits` 的 items 是对象，用 object_param + props 表达；字段说明放在
                // 参数描述里，items 内部只留结构，省固定开销。
                super::schema::array("edits")
                    .desc(t("tool.spec.text_edit.args.edits"))
                    .items(
                        super::schema::object_param("_")
                            .props(vec![
                                super::schema::string("old_string").desc(""),
                                super::schema::string("new_string").desc(""),
                                super::schema::boolean("replace_all").desc("").optional(),
                            ])
                            .closed(),
                    )
                    .max_items(64)
                    .optional(),
            ]),
        },
        ToolSpec {
            name: "子智能体控制".to_string(),
            title: None,
            description: t("tool.spec.subagent_control.description"),
            input_schema: {
                // Flat action object: every field is declared once in $defs.
                // The old eleven-branch oneOf repeated selector_fields, spawn
                // fields and lifecycle fields in each branch, which made this
                // the single largest item in the tool catalogue. Swarm-style
                // batch dispatch is no longer advertised to the model; the
                // executor still validates every action's allowed fields.
                let reference = |name: &str| json!({"$ref": format!("#/$defs/{name}")});
                json!({
                    "type": "object",
                    "$defs": {
                        "s": {"type":"string","minLength":1},
                        "m": {"type":"string","minLength":1,"maxLength":20000},
                        "ids": {"type":"array","items":reference("s"),"maxItems":64},
                        "n": {"type":"number","minimum":0},
                        "b": {"type":"boolean"},
                        "limit": {"type":"integer","minimum":1,"maximum":200},
                        "cleanup": {"type":"string","enum":["keep","delete"]},
                        "wait_mode": {"type":"string","enum":["all","any","first_success"]}
                    },
                    "properties": {
                        "action": {
                            "type":"string",
                            "enum":["list","history","send","report","spawn","status","wait","interrupt","close","resume"],
                            "description":"spawn(task) -> wait/status -> history; send/report exchange messages; interrupt/close/resume control lifecycle. Selectors default to the current parent scope."
                        },
                        "task": {"type":"string","minLength":1,"description":"spawn: self-contained brief for the new child. The child cannot see this thread, so include the goal, necessary context, constraints and the expected deliverable."},
                        "session_name": {"type":"string","minLength":1,"maxLength":64,"description":"spawn: short name for the child thread, its title in lists (defaults to task's first line). alias: label."},
                        "label": {"type":"string","minLength":1,"maxLength":64,"description":"spawn: alias for session_name."},
                        "agent_id": reference("s"),
                        "model": {"type":"string","minLength":1,"description":"spawn: model id for the child; omit to inherit. The model actually dispatched is reported back."},
                        "run_timeout_seconds": {"type":"number","minimum":0,"description":"spawn: child run time limit in seconds; it no longer controls the parent's synchronous wait. alias: timeout_seconds."},
                        "run_in_background": {"type":"boolean","description":"spawn: default true. true dispatches and returns accepted immediately, and completion auto-wakes the parent; false blocks this turn until the child finishes. alias: runInBackground."},
                        "cleanup": reference("cleanup"),
                        "fork_turns": {"type":"integer","minimum":0,"maximum":16,"description":"spawn: number of recent parent turns to quote into the child brief (0-16)."},
                        "context_summary": {"type":"string","minLength":1,"maxLength":16384,"description":"spawn: parent-provided context appended to the child brief when the child needs background it cannot see."},
                        "message": reference("m"),
                        "message_id": reference("s"),
                        "timeout_seconds": {"type":"number","minimum":0,"description":"spawn: alias for run_timeout_seconds; wait: alias for wait_seconds; send/resume: response wait timeout."},
                        "announce_persist_history": reference("b"),
                        "announce_emit_parent_events": reference("b"),
                        "session_id": reference("s"),
                        "session_ids": reference("ids"),
                        "run_id": reference("s"),
                        "run_ids": reference("ids"),
                        "parent_id": {"type":"string","minLength":1,"description":"Parent scope; root and /root both select the current task-tree root."},
                        "limit": reference("limit"),
                        "include_tools": reference("b"),
                        "wait_seconds": reference("n"),
                        "poll_interval_seconds": reference("n"),
                        "wait_mode": reference("wait_mode"),
                        "cascade": reference("b")
                    },
                    "required": ["action"],
                    "additionalProperties": false
                })
            },
        },
        ToolSpec {
            name: thread_control_tool::TOOL_THREAD_CONTROL.to_string(),
            title: None,
            description: t("tool.spec.thread_control.description"),
            input_schema: {
                let branch = |name: &str, mut properties: serde_json::Map<String, Value>, required: &[&str]| {
                    properties.insert("action".to_string(), json!({"const": name}));
                    json!({"type":"object","properties":properties,"required":required.iter().map(|v| json!(v)).collect::<Vec<_>>(),"additionalProperties":false})
                };
                let id = || super::schema::string("session_id").desc(t("tool.spec.thread_control.args.session_id")).optional().to_schema();
                let mut list = serde_json::Map::new();
                list.insert("session_id".into(), id());
                list.insert("scope".into(), super::schema::string("scope").desc(t("tool.spec.thread_control.args.scope")).enums(vec!["branch","children","roots","all"]).optional().to_schema());
                list.insert("status".into(), super::schema::string("status").desc(t("tool.spec.thread_control.args.status")).enums(vec!["active","archived","all"]).optional().to_schema());
                list.insert("limit".into(), super::schema::integer("limit").desc(t("tool.spec.thread_control.args.limit")).min(1).max(200).optional().to_schema());
                let mut target = serde_json::Map::new(); target.insert("session_id".into(), id());
                let mut create = serde_json::Map::new();
                create.insert("parent_session_id".into(), super::schema::string("parent_session_id").desc(t("tool.spec.thread_control.args.parent_session_id")).optional().to_schema());
                create.insert("title".into(), super::schema::string("title").desc(t("tool.spec.thread_control.args.title")).max_len(512).optional().to_schema());
                create.insert("label".into(), super::schema::string("label").optional().to_schema());
                create.insert("agent_id".into(), super::schema::string("agent_id").optional().to_schema());
                create.insert("switch".into(), super::schema::boolean("switch").optional().to_schema());
                let mut rename = target.clone(); rename.insert("title".into(), super::schema::string("title").desc(t("tool.spec.thread_control.args.title")).max_len(512).to_schema());
                let mut transition = target.clone(); transition.insert("switch".into(), super::schema::boolean("switch").optional().to_schema());
                let variants = vec![
                    branch("list", list, &["action"]), branch("info", target.clone(), &["action"]), branch("create", create, &["action"]),
                    branch("switch", target.clone(), &["action","session_id"]), branch("back", target.clone(), &["action"]),
                    branch("update_title", rename, &["action","title"]), branch("archive", transition.clone(), &["action"]), branch("restore", transition, &["action"])
                ];
                json!({"oneOf": variants})
            },
        },
        ToolSpec {
            name: web_search_tool::TOOL_WEB_SEARCH.to_string(),
            title: None,
            description: t("tool.spec.web_search.description"),
            input_schema: super::schema::object(vec![
                super::schema::array("queries")
                    .desc(t("tool.spec.web_search.args.queries"))
                    .items(super::schema::string("_"))
                    .min_items(1)
                    .max_items(4),
                super::schema::string("query")
                    .desc(t("tool.spec.web_search.args.query"))
                    .optional(),
                super::schema::integer("count")
                    .desc(t("tool.spec.web_search.args.count"))
                    .min(1)
                    .max(10)
                    .optional(),
                super::schema::string("site")
                    .desc(t("tool.spec.web_search.args.site"))
                    .optional(),
                super::schema::array("sites")
                    .desc(t("tool.spec.web_search.args.sites"))
                    .items(super::schema::string("_"))
                    .optional(),
                super::schema::boolean("scrape_results")
                    .desc(t("tool.spec.web_search.args.scrape_results"))
                    .optional(),
                super::schema::integer("max_result_chars")
                    .desc(t("tool.spec.web_search.args.max_result_chars"))
                    .min(120)
                    .max(4000)
                    .optional(),
                super::schema::array("sources")
                    .desc(t("tool.spec.web_search.args.sources"))
                    .items(super::schema::string("_"))
                    .optional(),
                super::schema::array("categories")
                    .desc(t("tool.spec.web_search.args.categories"))
                    .items(super::schema::string("_"))
                    .optional(),
            ]),
        },
        ToolSpec {
            name: web_fetch_tool::TOOL_WEB_FETCH.to_string(),
            title: None,
            description: t("tool.spec.web_fetch.description"),
            input_schema: super::schema::object(vec![
                super::schema::string("url")
                    .desc(t("tool.spec.web_fetch.args.url")),
                super::schema::string("extract_mode")
                    .desc(t("tool.spec.web_fetch.args.extract_mode"))
                    .enums(vec!["markdown", "text"])
                    .optional(),
                super::schema::integer("max_chars")
                    .desc(t("tool.spec.web_fetch.args.max_chars"))
                    .min(100)
                    .optional(),
            ]),
        },
        desktop_control::desktop_control_tool_spec(language),
        desktop_automation::desktop_plan_tool_spec(language),
        desktop_automation::desktop_locate_tool_spec(language),
        desktop_automation::desktop_watch_click_tool_spec(language),
        phone_control::phone_control_tool_spec(language),
    ];
    // Android-only surfaces are listed only after their device host is
    // installed, so desktop, CLI and server catalogues never advertise tools
    // that have no executor in this process.
    if android_screen::android_screen_tools_enabled() {
        specs.push(android_screen::android_screen_tool_spec(language));
    }
    if android_notifications::android_notifications_tools_enabled() {
        specs.push(android_notifications::android_notifications_tool_spec(
            language,
        ));
    }
    specs.extend(goal::goal_tool_specs());
    // Browser tools come from the active provider's native surface (dsh parity).
    specs.extend(browser_tool::browser_tool_specs());
    for spec in specs.iter_mut() {
        if spec.title.is_none() {
            if let Some(title) = localized_tool_title(&spec.name, language) {
                spec.title = Some(title);
            }
        }
    }
    specs
}

pub fn builtin_tool_specs() -> Vec<ToolSpec> {
    let language = i18n::prompt_language().to_string();
    builtin_tool_specs_with_language(&language)
}

pub fn builtin_aliases() -> HashMap<String, String> {
    let mut map = HashMap::new();
    map.insert("update_plan".to_string(), "计划面板".to_string());
    map.insert("question_panel".to_string(), "问询面板".to_string());
    map.insert("ask_panel".to_string(), "问询面板".to_string());
    map.insert("schedule_task".to_string(), "定时任务".to_string());
    map.insert("memory_manager".to_string(), "记忆管理".to_string());
    map.insert("memory_manage".to_string(), "记忆管理".to_string());
    map.insert("execute_command".to_string(), "执行命令".to_string());
    map.insert("exec_command".to_string(), "执行命令".to_string());
    map.insert("command_session".to_string(), "命令会话".to_string());
    map.insert("write_stdin".to_string(), "命令会话".to_string());
    map.insert("write_command_stdin".to_string(), "命令会话".to_string());
    map.insert("list_files".to_string(), "列出文件".to_string());
    map.insert("glob".to_string(), "文件名匹配".to_string());
    map.insert("search_content".to_string(), "搜索内容".to_string());
    map.insert("read_file".to_string(), "读取文件".to_string());
    map.insert(read_audio_tool::ALIAS.into(), read_audio_tool::NAME.into());
    map.insert(
        read_image_tool::TOOL_READ_IMAGE_ALIAS.to_string(),
        read_image_tool::TOOL_READ_IMAGE.to_string(),
    );
    map.insert(
        read_image_tool::TOOL_VIEW_IMAGE_ALIAS.to_string(),
        read_image_tool::TOOL_READ_IMAGE.to_string(),
    );
    map.insert(
        multimodal_generation_tool::TOOL_GENERATE_SPEECH_ALIAS.to_string(),
        multimodal_generation_tool::TOOL_GENERATE_SPEECH.to_string(),
    );
    map.insert(
        multimodal_generation_tool::TOOL_TRANSCRIBE_SPEECH_ALIAS.to_string(),
        multimodal_generation_tool::TOOL_TRANSCRIBE_SPEECH.to_string(),
    );
    map.insert(
        multimodal_generation_tool::TOOL_GENERATE_IMAGE_ALIAS.to_string(),
        multimodal_generation_tool::TOOL_GENERATE_IMAGE.to_string(),
    );
    map.insert(
        multimodal_generation_tool::TOOL_GENERATE_IMAGE_LEGACY.to_string(),
        multimodal_generation_tool::TOOL_GENERATE_IMAGE.to_string(),
    );
    map.insert(
        multimodal_generation_tool::TOOL_GENERATE_VIDEO_ALIAS.to_string(),
        multimodal_generation_tool::TOOL_GENERATE_VIDEO.to_string(),
    );
    map.insert("skill_call".to_string(), "技能调用".to_string());
    map.insert("skill_get".to_string(), "技能调用".to_string());
    map.insert("skill_manifest".to_string(), "技能调用".to_string());
    map.insert("skill_read".to_string(), "技能调用".to_string());
    map.insert("write_file".to_string(), "写入文件".to_string());
    map.insert("apply_patch".to_string(), "文本编辑".to_string());
    map.insert("应用补丁".to_string(), "文本编辑".to_string());
    map.insert("patch".to_string(), "文本编辑".to_string());
    map.insert("edit".to_string(), "文本编辑".to_string());
    map.insert("edit_file".to_string(), "文本编辑".to_string());
    // 合并前的两个规范名保留为别名，保证历史调用与旧前端仍可解析。
    map.insert("编辑".to_string(), "文本编辑".to_string());
    map.insert("str_replace_editor".to_string(), "文本编辑".to_string());
    map.insert("subagent_control".to_string(), "子智能体控制".to_string());
    map.insert(
        thread_control_tool::TOOL_THREAD_CONTROL_ALIAS.to_string(),
        thread_control_tool::TOOL_THREAD_CONTROL.to_string(),
    );
    map.insert(
        thread_control_tool::TOOL_THREAD_CONTROL_ALIAS_ALT.to_string(),
        thread_control_tool::TOOL_THREAD_CONTROL.to_string(),
    );
    map.insert(
        web_search_tool::TOOL_WEB_SEARCH_ALIAS.to_string(),
        web_search_tool::TOOL_WEB_SEARCH.to_string(),
    );
    map.insert(
        web_fetch_tool::TOOL_WEB_FETCH_ALIAS.to_string(),
        web_fetch_tool::TOOL_WEB_FETCH.to_string(),
    );
    // 内置浏览器只有一个可调用工具；模型在文本协议下常按中文或产品名试探，
    // 别名让这些调用直接落到 `browser`，而不是报未知工具再重试。
    // 「浏览器」本身是用户侧的聚合条目名，保持原样交给整组展开逻辑。
    map.insert("内置浏览器".to_string(), "browser".to_string());
    map.insert("playwright".to_string(), "browser".to_string());
    map.insert(
        desktop_control::TOOL_DESKTOP_CONTROL_ALIAS.to_string(),
        desktop_control::TOOL_DESKTOP_CONTROL.to_string(),
    );
    map.insert(
        desktop_control::TOOL_DESKTOP_CONTROL_ALIAS_SHORT.to_string(),
        desktop_control::TOOL_DESKTOP_CONTROL.to_string(),
    );
    map.insert(
        desktop_automation::TOOL_DESKTOP_PLAN.to_string(),
        desktop_automation::TOOL_DESKTOP_PLAN.to_string(),
    );
    map.insert(
        desktop_automation::TOOL_DESKTOP_PLAN_ALIAS.to_string(),
        desktop_automation::TOOL_DESKTOP_PLAN.to_string(),
    );
    map.insert(
        desktop_automation::TOOL_DESKTOP_LOCATE_ALIAS.to_string(),
        desktop_automation::TOOL_DESKTOP_LOCATE.to_string(),
    );
    map.insert(
        desktop_automation::TOOL_DESKTOP_WATCH_CLICK_ALIAS.to_string(),
        desktop_automation::TOOL_DESKTOP_WATCH_CLICK.to_string(),
    );
    map.insert(
        phone_control::TOOL_PHONE_CONTROL_ALIAS.to_string(),
        phone_control::TOOL_PHONE_CONTROL.to_string(),
    );
    map.insert(
        phone_control::TOOL_PHONE_CONTROL_ALIAS_SHORT.to_string(),
        phone_control::TOOL_PHONE_CONTROL.to_string(),
    );
    map.insert(
        android_screen::TOOL_ANDROID_SCREEN_ALIAS.to_string(),
        android_screen::TOOL_ANDROID_SCREEN.to_string(),
    );
    map.insert(
        android_screen::TOOL_ANDROID_SCREEN_ALIAS_SHORT.to_string(),
        android_screen::TOOL_ANDROID_SCREEN.to_string(),
    );
    map.insert(
        android_notifications::TOOL_ANDROID_NOTIFICATIONS_ALIAS.to_string(),
        android_notifications::TOOL_ANDROID_NOTIFICATIONS.to_string(),
    );
    map.insert(
        android_notifications::TOOL_ANDROID_NOTIFICATIONS_ALIAS_SHORT.to_string(),
        android_notifications::TOOL_ANDROID_NOTIFICATIONS.to_string(),
    );
    map
}

pub fn is_browser_tool_name(name: &str) -> bool {
    browser_tool::is_browser_tool_name(name)
}

pub fn is_browser_group_name(name: &str) -> bool {
    browser_tool::is_browser_group_name(name)
}

/// 授权清单以聚合条目放行时，补上成员工具名，避免交集把整组工具判没了。
pub fn with_browser_group_members(names: &mut HashSet<String>) {
    if !names.iter().any(|name| is_browser_group_name(name)) {
        return;
    }
    for member in browser_tool::browser_tool_names() {
        names.insert(member);
    }
}

/// 选择结果里的聚合「浏览器」条目代表整组 provider 工具，交给模型前换成细粒度
/// 工具名。`universe` 是当前真正可用的工具名集合：未启用的成员不会被补进来。
pub fn expand_browser_group_selection(
    names: HashSet<String>,
    universe: &HashSet<String>,
) -> HashSet<String> {
    if !names.iter().any(|name| is_browser_group_name(name)) {
        return names;
    }
    let mut expanded = HashSet::new();
    for name in names {
        if !is_browser_group_name(&name) {
            expanded.insert(name);
            continue;
        }
        for member in browser_tool::browser_tool_names() {
            if universe.contains(&member) {
                expanded.insert(member);
            }
        }
    }
    expanded
}

pub fn browser_tools_available(config: &Config) -> bool {
    browser_tool::browser_tools_enabled(config)
}

pub fn desktop_tools_available(config: &Config) -> bool {
    desktop_control::desktop_tools_enabled(config)
}

pub fn is_desktop_control_tool_name(name: &str) -> bool {
    desktop_control::is_desktop_control_tool_name(name)
}

pub fn phone_tools_available() -> bool {
    phone_control::phone_tools_enabled()
}

pub fn is_phone_control_tool_name(name: &str) -> bool {
    phone_control::is_phone_control_tool_name(name)
}

pub fn android_screen_tools_enabled() -> bool {
    android_screen::android_screen_tools_enabled()
}

pub fn is_android_screen_tool_name(name: &str) -> bool {
    android_screen::is_android_screen_tool_name(name)
}

pub fn android_notifications_tools_enabled() -> bool {
    android_notifications::android_notifications_tools_enabled()
}

pub fn is_android_notifications_tool_name(name: &str) -> bool {
    android_notifications::is_android_notifications_tool_name(name)
}

pub async fn build_desktop_followup_user_message(result: &Value) -> Result<Option<Value>> {
    desktop_control::build_followup_user_message(result).await
}

pub async fn build_phone_followup_user_message(result: &Value) -> Result<Option<Value>> {
    phone_control::build_followup_user_message(result).await
}

pub async fn build_browser_followup_user_message(
    context: &ToolContext<'_>,
    result: &Value,
) -> Result<Option<Value>> {
    browser_tool::build_followup_user_message(context, result).await
}

pub fn is_read_image_tool_name(name: &str) -> bool {
    read_image_tool::is_read_image_tool_name(name)
}

pub async fn build_read_image_followup_user_message(
    context: &ToolContext<'_>,
    result: &Value,
) -> Result<Option<Value>> {
    read_image_tool::build_followup_user_message(context, result).await
}

fn is_local_mode(config: &Config) -> bool {
    crate::services::prompting::is_local_runtime_mode(&config.server.mode)
}

fn runtime_builtin_tool_allowed(config: &Config, canonical: &str) -> bool {
    // 临时下架（网页搜索）：无论配置是否启用，都不对智能体与用户暴露。
    if crate::services::default_tool_profile::is_temporarily_hidden_tool_name(canonical) {
        return false;
    }
    if web_fetch_tool::is_web_fetch_tool_name(canonical)
        && !web_fetch_tool::web_fetch_enabled(config)
    {
        return false;
    }
    if web_search_tool::is_web_search_tool_name(canonical)
        && !web_search_tool::web_search_enabled(config)
    {
        return false;
    }
    if (browser_tool::is_browser_tool_name(canonical)
        || browser_tool::is_browser_group_name(canonical))
        && !browser_tool::browser_tools_enabled(config)
    {
        return false;
    }
    if desktop_control::is_desktop_control_tool_name(canonical)
        && !desktop_control::desktop_tools_enabled(config)
    {
        return false;
    }
    if desktop_automation::is_desktop_automation_tool_name(canonical) {
        let allowed = if matches!(
            canonical,
            desktop_automation::TOOL_DESKTOP_LOCATE | desktop_automation::TOOL_DESKTOP_WATCH_CLICK
        ) {
            desktop_automation::locator_tools_enabled(config)
        } else {
            desktop_automation::automation_tools_enabled(config)
        };
        if !allowed {
            return false;
        }
    }
    if phone_control::is_phone_control_tool_name(canonical) && !phone_control::phone_tools_enabled()
    {
        return false;
    }
    if android_screen::is_android_screen_tool_name(canonical)
        && !android_screen::android_screen_tools_enabled()
    {
        return false;
    }
    if android_notifications::is_android_notifications_tool_name(canonical)
        && !android_notifications::android_notifications_tools_enabled()
    {
        return false;
    }
    if canonical == multimodal_generation_tool::TOOL_GENERATE_SPEECH
        && !multimodal_generation_tool::speech_tool_available(config)
    {
        return false;
    }
    if canonical == multimodal_generation_tool::TOOL_TRANSCRIBE_SPEECH
        && !multimodal_generation_tool::transcribe_tool_available(config)
    {
        return false;
    }
    if canonical == multimodal_generation_tool::TOOL_GENERATE_IMAGE
        && !multimodal_generation_tool::image_tool_available(config)
    {
        return false;
    }
    if canonical == multimodal_generation_tool::TOOL_GENERATE_VIDEO
        && !multimodal_generation_tool::video_tool_available(config)
    {
        return false;
    }
    true
}

fn desktop_builtin_tool_names() -> &'static HashSet<String> {
    static BUILTIN_NAMES: OnceLock<HashSet<String>> = OnceLock::new();
    BUILTIN_NAMES.get_or_init(|| {
        builtin_tool_specs_with_language("zh-CN")
            .into_iter()
            .map(|spec| spec.name.trim().to_string())
            .filter(|name| !name.is_empty())
            // goal 等系统级工具不对桌面端开放：goal 由运行时按会话自动注入，
            // 其余为内部协调工具，均不应出现在桌面工具选择器或默认启用集合中。
            .filter(|name| {
                !crate::services::default_tool_profile::is_desktop_hidden_tool_name(name)
            })
            .collect()
    })
}

pub fn filter_tool_names_by_model_capability(
    mut allowed_tool_names: HashSet<String>,
    model: Option<&crate::config::LlmModelConfig>,
) -> HashSet<String> {
    if !model.is_some_and(read_audio_tool::supported) {
        read_audio_tool::remove_from(&mut allowed_tool_names);
    }
    // An omitted capability is common for OpenAI-compatible desktop models.
    // Keep desktop control available until the provider explicitly declares
    // that it cannot accept images; otherwise the desktop checkbox silently
    // disappears from the model tool list.
    if model.and_then(|model| model.support_vision) != Some(false) {
        return allowed_tool_names;
    }
    allowed_tool_names
        .into_iter()
        .filter(|name| {
            let canonical = resolve_tool_name(name);
            !read_image_tool::is_read_image_tool_name(&canonical)
                && !read_image_tool::is_read_image_tool_name(name)
                && !desktop_control::is_desktop_control_tool_name(&canonical)
                && !desktop_control::is_desktop_control_tool_name(name)
                && !phone_control::is_phone_control_tool_name(&canonical)
                && !phone_control::is_phone_control_tool_name(name)
                && !android_screen::is_android_screen_tool_name(&canonical)
                && !android_screen::is_android_screen_tool_name(name)
        })
        .collect()
}

#[cfg(test)]
mod model_capability_tests {
    use super::filter_tool_names_by_model_capability;
    use super::read_image_tool::TOOL_READ_IMAGE;
    use crate::config::LlmModelConfig;
    use std::collections::HashSet;

    #[test]
    fn unspecified_vision_capability_keeps_desktop_control_available() {
        let names = HashSet::from(["桌面控制".to_string(), TOOL_READ_IMAGE.to_string()]);
        let filtered = filter_tool_names_by_model_capability(names, None);
        assert!(filtered.contains("桌面控制"));
        assert!(filtered.contains(TOOL_READ_IMAGE));
    }

    #[test]
    fn explicitly_unsupported_vision_removes_desktop_visual_tools() {
        let names = HashSet::from(["桌面控制".to_string(), TOOL_READ_IMAGE.to_string()]);
        let filtered = without_vision(names);
        assert!(!filtered.contains("桌面控制"));
        assert!(!filtered.contains(TOOL_READ_IMAGE));
    }

    #[test]
    fn unsupported_vision_also_removes_phone_frames() {
        let names = HashSet::from(["手机控制".to_string(), TOOL_READ_IMAGE.to_string()]);
        let filtered = without_vision(names);
        assert!(filtered.is_empty());
    }

    #[test]
    fn phone_control_requires_an_installed_device_host() {
        let config = crate::config::Config::default();
        assert!(!super::runtime_builtin_tool_allowed(&config, "手机控制"));
        assert!(
            !crate::services::default_tool_profile::default_tool_candidates()
                .contains(&"手机控制".to_string())
        );
    }

    #[test]
    fn unsupported_vision_also_removes_android_screen_frames() {
        let names = HashSet::from(["安卓屏幕".to_string(), "安卓通知".to_string()]);
        let filtered = without_vision(names);
        assert!(!filtered.contains("安卓屏幕"));
        assert!(filtered.contains("安卓通知"));
    }

    fn without_vision(names: HashSet<String>) -> HashSet<String> {
        let model = LlmModelConfig {
            support_vision: Some(false),
            ..Default::default()
        };
        filter_tool_names_by_model_capability(names, Some(&model))
    }

    #[test]
    fn android_device_tools_require_an_installed_host() {
        let config = crate::config::Config::default();
        for name in ["安卓屏幕", "android_screen", "screen_capture"] {
            assert!(!super::runtime_builtin_tool_allowed(&config, name));
        }
        for name in ["安卓通知", "android_notifications", "notification_listener"] {
            assert!(!super::runtime_builtin_tool_allowed(&config, name));
        }
        let specs = super::builtin_tool_specs_with_language("zh-CN");
        assert!(!specs.iter().any(|spec| spec.name == "安卓屏幕"));
        assert!(!specs.iter().any(|spec| spec.name == "安卓通知"));
    }

    #[test]
    fn android_tool_aliases_resolve_to_canonical_names() {
        assert_eq!(super::resolve_tool_name("android_screen"), "安卓屏幕");
        assert_eq!(super::resolve_tool_name("screen_capture"), "安卓屏幕");
        assert_eq!(super::resolve_tool_name("安卓截屏"), "安卓屏幕");
        assert_eq!(
            super::resolve_tool_name("android_notifications"),
            "安卓通知"
        );
        assert_eq!(
            super::resolve_tool_name("notification_listener"),
            "安卓通知"
        );
        assert_eq!(super::resolve_tool_name("通知监听"), "安卓通知");
    }
}

pub fn resolve_tool_name(name: &str) -> String {
    let alias_map = builtin_aliases();
    alias_map
        .get(name)
        .cloned()
        .or_else(|| match name.trim() {
            // These aliases are migration-only. They are deliberately kept
            // out of builtin_aliases so old names are accepted from persisted
            // session snapshots without being exposed as separate tools.
            "桌面控制器" | "桌面监视器" | "desktop_controller" | "desktop_monitor" => {
                Some(desktop_control::TOOL_DESKTOP_CONTROL.to_string())
            }
            "手机控制器" | "手机监视器" | "phone_controller" | "phone_monitor" => {
                Some(phone_control::TOOL_PHONE_CONTROL.to_string())
            }
            "安卓截屏" | "屏幕采集" => {
                Some(android_screen::TOOL_ANDROID_SCREEN.to_string())
            }
            "安卓通知栏" | "通知监听" => {
                Some(android_notifications::TOOL_ANDROID_NOTIFICATIONS.to_string())
            }
            _ => None,
        })
        .unwrap_or_else(|| name.to_string())
}

/// 线程轨迹展示工具调用所需的 schema 描述：`{name, description, parameters}`。
/// 与提示词暴露给模型的规格同源；仅覆盖内置工具，外部/MCP 工具返回 None。
pub fn runtime_tool_schema(tool_name: &str) -> Option<Value> {
    let canonical = resolve_tool_name(tool_name);
    let spec = builtin_tool_specs()
        .into_iter()
        .find(|spec| spec.name == tool_name || spec.name == canonical)?;
    Some(json!({
        "name": spec.name,
        "description": spec.description,
        "parameters": spec.input_schema,
    }))
}

/// Stable metadata for audit events. Persist this reference and recover the
/// actual full definition through the catalog, rather than repeating schema.
pub fn runtime_tool_schema_reference(tool_name: &str) -> Option<super::ToolSchemaReference> {
    let canonical = resolve_tool_name(tool_name);
    let spec = builtin_tool_specs()
        .into_iter()
        .find(|spec| spec.name == tool_name || spec.name == canonical)?;
    Some(super::schema_reference(
        &canonical,
        &super::tool_schema_document(&spec),
    ))
}

/// Return the schema reference for the definition that is executable *now*.
///
/// Dynamic tools are deliberately resolved from the request's immutable
/// configuration, skill registry, and user bindings.  This function is for
/// writing a reference at invocation time only: it does not attempt to map a
/// historical call onto a newer MCP, skill, or knowledge definition.
pub fn current_tool_schema_reference(
    config: &Config,
    skills: &SkillRegistry,
    user_tool_bindings: Option<&UserToolBindings>,
    tool_name: &str,
) -> Option<super::ToolSchemaReference> {
    let spec = current_tool_spec(config, skills, user_tool_bindings, tool_name)?;
    Some(super::schema_reference(
        tool_name.trim(),
        &super::tool_schema_document(&spec),
    ))
}

/// Resolve a currently executable tool specification without fabricating a
/// definition for a tool that is absent from this request's sources.
/// Return the schema accepted by the executable tool selected for this call.
///
/// This mirrors dispatch precedence so schema-guided argument recovery cannot
/// coerce values against an unrelated builtin when a user tool shadows it.
pub(crate) fn current_executable_tool_input_schema(
    config: &Config,
    skills: &SkillRegistry,
    user_tool_bindings: Option<&UserToolBindings>,
    tool_name: &str,
) -> Option<Value> {
    current_tool_spec(config, skills, user_tool_bindings, tool_name).map(|spec| spec.input_schema)
}

fn current_tool_spec(
    config: &Config,
    skills: &SkillRegistry,
    user_tool_bindings: Option<&UserToolBindings>,
    tool_name: &str,
) -> Option<ToolSpec> {
    let tool_name = tool_name.trim();
    if tool_name.is_empty() {
        return None;
    }

    // Keep source precedence aligned with `execute_tool`: an alias may route
    // an otherwise identical name to a user-owned tool, so never fall through
    // to a global definition once an alias is known but incomplete.
    if let Some(bindings) = user_tool_bindings {
        if let Some(alias) = bindings.alias_map.get(tool_name) {
            if let Some(spec) = bindings.alias_specs.get(tool_name) {
                return Some(spec.clone());
            }
            if matches!(alias.kind, UserToolKind::Skill) {
                let source = bindings
                    .skill_specs
                    .iter()
                    .find(|spec| spec.name == tool_name || spec.name == alias.target)?;
                return Some(skill_tool_spec(tool_name, source));
            }
            return None;
        }
    }

    if let Some(skill) = skills.get(tool_name) {
        return Some(skill_tool_spec(tool_name, &skill));
    }
    if let Some(spec) = current_mcp_tool_spec(config, tool_name) {
        return Some(spec);
    }
    if let Some(base) = config
        .knowledge
        .bases
        .iter()
        .find(|base| base.enabled && base.name.trim() == tool_name)
    {
        return Some(knowledge_tool_spec(
            base,
            tool_name,
            i18n::prompt_language(),
        ));
    }

    let canonical = resolve_tool_name(tool_name);
    builtin_tool_specs()
        .into_iter()
        .find(|spec| spec.name == tool_name || spec.name == canonical)
}

fn skill_tool_spec(name: &str, skill: &crate::skills::SkillSpec) -> ToolSpec {
    ToolSpec {
        name: name.to_string(),
        title: None,
        description: skill.description.clone(),
        input_schema: skill.input_schema.clone(),
    }
}

fn current_mcp_tool_spec(config: &Config, runtime_name: &str) -> Option<ToolSpec> {
    let (server_name, remote_tool_name) = runtime_name.split_once('@')?;
    let server_name = server_name.trim();
    let remote_tool_name = remote_tool_name.trim();
    if server_name.is_empty() || remote_tool_name.is_empty() {
        return None;
    }
    let server = config
        .mcp
        .servers
        .iter()
        .find(|server| server.enabled && server.name.trim() == server_name)?;
    if server.packaged {
        let spec = mcp_pack::spec_for_server(server)?;
        return (spec.name == runtime_name).then_some(spec);
    }
    let allowed: HashSet<&str> = server
        .allow_tools
        .iter()
        .map(|name| name.trim())
        .filter(|name| !name.is_empty())
        .collect();
    let tool = server
        .tool_specs
        .iter()
        .find(|tool| tool.name.trim() == remote_tool_name)?;
    if !allowed.is_empty() && !allowed.contains(remote_tool_name) {
        return None;
    }
    Some(ToolSpec {
        name: runtime_name.to_string(),
        title: tool.title.clone(),
        description: tool.description.clone(),
        input_schema: yaml_to_json(&tool.input_schema),
    })
}

fn knowledge_tool_spec(
    base: &crate::config::KnowledgeBaseConfig,
    name: &str,
    language: &str,
) -> ToolSpec {
    let description = if base.description.trim().is_empty() {
        i18n::t_with_params_in_language(
            "knowledge.tool.description",
            &HashMap::from([("name".to_string(), name.to_string())]),
            language,
        )
    } else {
        base.description.clone()
    };
    ToolSpec {
        name: name.to_string(),
        title: None,
        description,
        input_schema: knowledge_input_schema(language),
    }
}

fn knowledge_input_schema(language: &str) -> Value {
    json!({
        "type": "object",
        "properties": {
            "query": {"type": "string", "description": i18n::t_in_language("knowledge.tool.query.description", language)},
            "keywords": {"type": "array", "items": {"type": "string"}, "minItems": 1, "description": i18n::t_in_language("knowledge.tool.keywords.description", language)},
            "limit": {"type": "integer", "minimum": 1, "description": i18n::t_in_language("knowledge.tool.limit.description", language)}
        },
        "anyOf": [
            {"required": ["query"]},
            {"required": ["keywords"]}
        ]
    })
}

/// Resolve a persisted builtin schema reference against the current catalog.
///
/// References intentionally identify only native builtin tools. MCP, skill,
/// knowledge, and per-user tools can change independently and must retain their
/// own source-specific snapshots instead of being guessed from this catalog.
/// All three reference fields are checked so a stale catalog version or a
/// mismatched hash cannot accidentally recover a different schema.
pub fn resolve_builtin_tool_schema(
    schema_ref: &str,
    catalog_version: &str,
    schema_hash: &str,
) -> Option<ToolSpec> {
    // Validate borrowed request parts before allocating a reference object.
    // This route accepts a path parameter, so this keeps malformed large input
    // from turning into needless heap copies.
    if !is_current_builtin_schema_reference(schema_ref, catalog_version, schema_hash) {
        return None;
    }
    let requested = super::ToolSchemaReference {
        schema_ref: schema_ref.to_string(),
        catalog_version: catalog_version.to_string(),
        schema_hash: schema_hash.to_string(),
    };
    resolve_builtin_tool_schema_reference(&requested)
}

/// Variant of [`resolve_builtin_tool_schema`] for callers that already hold
/// the persisted reference object.
pub fn resolve_builtin_tool_schema_reference(
    requested: &super::ToolSchemaReference,
) -> Option<ToolSpec> {
    if !is_current_builtin_schema_reference(
        &requested.schema_ref,
        &requested.catalog_version,
        &requested.schema_hash,
    ) {
        return None;
    }

    // A schema reference may have been emitted in a request-scoped language.
    // Probe the configured catalog languages, while retaining the current
    // language first for the common case. The list is deduplicated and bounded
    // because this endpoint is also callable without a prior in-memory cache.
    const MAX_CATALOG_LANGUAGES: usize = 32;
    let mut languages = Vec::with_capacity(MAX_CATALOG_LANGUAGES);
    for language in std::iter::once(i18n::get_language())
        .chain(std::iter::once(i18n::get_default_language()))
        // Builtin messages always ship these catalog languages. Keep them as
        // recovery candidates if a later configuration removes a language
        // used by an earlier persisted event.
        .chain(["zh-CN".to_string(), "en-US".to_string()])
        .chain(i18n::get_supported_languages())
    {
        let language = language.trim();
        if !language.is_empty()
            && !languages
                .iter()
                .any(|existing: &String| existing == language)
            && languages.len() < MAX_CATALOG_LANGUAGES
        {
            languages.push(language.to_string());
        }
    }

    for language in languages {
        for spec in builtin_tool_specs_with_language(&language) {
            let canonical = resolve_tool_name(&spec.name);
            let reference =
                super::schema_reference(&canonical, &super::tool_schema_document(&spec));
            if reference == *requested {
                return Some(spec);
            }
        }
    }
    None
}

fn is_current_builtin_schema_reference(
    schema_ref: &str,
    catalog_version: &str,
    schema_hash: &str,
) -> bool {
    const SCHEMA_REF_PREFIX: &str = "tool-schema:";
    catalog_version == super::TOOL_CATALOG_VERSION
        && schema_hash.len() == 64
        && schema_hash.bytes().all(|byte| byte.is_ascii_hexdigit())
        && schema_ref.len() == SCHEMA_REF_PREFIX.len() + schema_hash.len()
        && schema_ref.starts_with(SCHEMA_REF_PREFIX)
        && schema_ref.get(SCHEMA_REF_PREFIX.len()..) == Some(schema_hash)
}

pub fn build_runtime_tool_display_map(config: &Config) -> HashMap<String, String> {
    let language = i18n::get_language();
    let prefer_alias = language.to_lowercase().starts_with("en");
    let aliases_by_name = {
        let mut map: HashMap<String, Vec<String>> = HashMap::new();
        for (alias, canonical) in builtin_aliases() {
            map.entry(canonical).or_default().push(alias);
        }
        for aliases in map.values_mut() {
            aliases.sort();
        }
        map
    };
    let mut display_map = HashMap::new();
    for spec in builtin_tool_specs() {
        let runtime_name = spec.name.trim().to_string();
        if runtime_name.is_empty() {
            continue;
        }
        let display_name = if prefer_alias {
            aliases_by_name
                .get(&runtime_name)
                .and_then(|aliases| aliases.first())
                .cloned()
                .unwrap_or_else(|| runtime_name.clone())
        } else {
            localized_tool_title(&runtime_name, &language).unwrap_or_else(|| runtime_name.clone())
        };
        display_map.insert(runtime_name, display_name);
    }
    for entry in build_mcp_tool_alias_entries(config) {
        display_map.insert(entry.runtime_name, entry.display_name);
    }
    display_map
}

pub fn resolve_runtime_tool_display_name(config: &Config, runtime_name: &str) -> String {
    let trimmed = runtime_name.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    build_runtime_tool_display_map(config)
        .get(trimmed)
        .cloned()
        .unwrap_or_else(|| trimmed.to_string())
}

fn preferred_english_alias(canonical: &str) -> Option<&'static str> {
    match canonical {
        "执行命令" => Some("execute_command"),
        "问询面板" => Some("question_panel"),
        "技能调用" => Some("skill_call"),
        "浏览器" | "browser" => Some("browser"),
        // 合并后以字面替换为主，模型侧优先暴露 `edit`。
        "文本编辑" => Some("edit"),
        thread_control_tool::TOOL_THREAD_CONTROL => {
            Some(thread_control_tool::TOOL_THREAD_CONTROL_ALIAS)
        }
        "记忆管理" => Some("memory_manager"),
        web_search_tool::TOOL_WEB_SEARCH => Some(web_search_tool::TOOL_WEB_SEARCH_ALIAS),
        web_fetch_tool::TOOL_WEB_FETCH => Some(web_fetch_tool::TOOL_WEB_FETCH_ALIAS),
        desktop_control::TOOL_DESKTOP_CONTROL => Some("desktop_control"),
        desktop_automation::TOOL_DESKTOP_PLAN => Some("desktop_plan"),
        desktop_automation::TOOL_DESKTOP_LOCATE => Some("desktop_locate"),
        desktop_automation::TOOL_DESKTOP_WATCH_CLICK => Some("desktop_watch_click"),
        phone_control::TOOL_PHONE_CONTROL => Some(phone_control::TOOL_PHONE_CONTROL_ALIAS),
        android_screen::TOOL_ANDROID_SCREEN => Some(android_screen::TOOL_ANDROID_SCREEN_ALIAS),
        android_notifications::TOOL_ANDROID_NOTIFICATIONS => {
            Some(android_notifications::TOOL_ANDROID_NOTIFICATIONS_ALIAS)
        }
        read_image_tool::TOOL_READ_IMAGE => Some(read_image_tool::TOOL_READ_IMAGE_ALIAS),
        multimodal_generation_tool::TOOL_GENERATE_SPEECH => {
            Some(multimodal_generation_tool::TOOL_GENERATE_SPEECH_ALIAS)
        }
        multimodal_generation_tool::TOOL_TRANSCRIBE_SPEECH => {
            Some(multimodal_generation_tool::TOOL_TRANSCRIBE_SPEECH_ALIAS)
        }
        multimodal_generation_tool::TOOL_GENERATE_IMAGE => {
            Some(multimodal_generation_tool::TOOL_GENERATE_IMAGE_ALIAS)
        }
        multimodal_generation_tool::TOOL_GENERATE_VIDEO => {
            Some(multimodal_generation_tool::TOOL_GENERATE_VIDEO_ALIAS)
        }
        canonical if goal::is_goal_tool_name(canonical) => Some("goal"),
        _ => None,
    }
}

fn select_english_tool_alias(
    canonical: &str,
    aliases: &[String],
    allowed_names: &HashSet<String>,
) -> Option<String> {
    if aliases.is_empty() {
        return None;
    }
    if let Some(preferred) = preferred_english_alias(canonical).filter(|value| {
        aliases.iter().any(|alias| alias == *value) && allowed_names.contains(*value)
    }) {
        return Some(preferred.to_string());
    }
    aliases
        .iter()
        .find(|alias| allowed_names.contains(*alias))
        .cloned()
}

/// 设置界面的英文标题。
///
/// 英文界面没有逐个工具的标题文案，别名又是给模型用的标识符；直接显示
/// `read_file` 只会让人以为映射坏了。这里把别名转成可读短语（`Read file`）。
fn english_alias_title(canonical: &str, aliases: &[String], language: &str) -> Option<String> {
    if !language.to_lowercase().starts_with("en") {
        return None;
    }
    let alias = preferred_english_alias(canonical)
        .map(str::to_string)
        .or_else(|| {
            aliases
                .iter()
                .find(|alias| {
                    alias
                        .chars()
                        .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
                })
                .cloned()
        })?;
    Some(humanize_tool_alias(&alias))
}

/// 用户可见的内置工具标题（设置、清单与提示预览共用）。
///
/// 永远返回可展示文本：没有显式标题时中文界面回落到规范名，英文界面回落到
/// 可读别名；身份仍然只由 [`ToolSpec::name`] 承担。
pub fn tool_catalog_title(name: &str, language: &str) -> Option<String> {
    let mut aliases = builtin_aliases()
        .into_iter()
        .filter(|(_, canonical)| canonical == name)
        .map(|(alias, _)| alias)
        .collect::<Vec<_>>();
    aliases.sort();
    Some(
        localized_tool_title(name, language)
            .or_else(|| english_alias_title(name, &aliases, language))
            .unwrap_or_else(|| name.to_string()),
    )
}

fn humanize_tool_alias(alias: &str) -> String {
    let mut words = alias.split('_').filter(|part| !part.is_empty());
    let Some(first) = words.next() else {
        return alias.to_string();
    };
    let mut label = first.to_string();
    if let Some(first_char) = label.chars().next() {
        let upper = first_char.to_uppercase().to_string();
        label.replace_range(0..first_char.len_utf8(), &upper);
    }
    for word in words {
        label.push(' ');
        label.push_str(word);
    }
    label
}

/// 汇总系统当前可用的工具名称（包含内置别名、MCP、技能与用户工具）。
pub fn collect_available_tool_names(
    config: &Config,
    skills: &SkillRegistry,
    user_tool_bindings: Option<&UserToolBindings>,
) -> HashSet<String> {
    let mut names = HashSet::new();
    let mut enabled_builtin = HashSet::new();
    if is_local_mode(config) {
        for canonical in desktop_builtin_tool_names() {
            if !runtime_builtin_tool_allowed(config, canonical) {
                continue;
            }
            enabled_builtin.insert(canonical.clone());
            names.insert(canonical.clone());
        }
    } else {
        for name in &config.tools.builtin.enabled {
            let canonical = resolve_tool_name(name);
            if canonical.is_empty() || !runtime_builtin_tool_allowed(config, &canonical) {
                continue;
            }
            enabled_builtin.insert(canonical.clone());
            names.insert(canonical);
        }
    }
    if browser_tool::browser_tools_enabled(config) {
        // Browser tools are auto-registered from the active provider's native
        // surface, so they do not need a duplicated entry in tools.builtin.enabled.
        for name in browser_tool::browser_tool_names() {
            enabled_builtin.insert(name.clone());
            names.insert(name);
        }
        // 聚合条目名可被选择与授权，实际调用前再展开为成员工具。
        enabled_builtin.insert(browser_tool::BROWSER_GROUP_NAME.to_string());
        names.insert(browser_tool::BROWSER_GROUP_NAME.to_string());
    }
    for server in &config.mcp.servers {
        if !server.enabled {
            continue;
        }
        if server.packaged {
            if let Some(spec) = mcp_pack::spec_for_server(server) {
                names.insert(spec.name);
            }
            continue;
        }
        let allow: HashSet<String> = server.allow_tools.iter().cloned().collect();
        for tool in &server.tool_specs {
            if tool.name.is_empty() {
                continue;
            }
            if !allow.is_empty() && !allow.contains(&tool.name) {
                continue;
            }
            names.insert(format!("{}@{}", server.name, tool.name));
        }
    }
    let skill_names: HashSet<String> = skills
        .list_specs()
        .into_iter()
        .map(|spec| spec.name)
        .collect();
    names.extend(skill_names.clone());
    for base in &config.knowledge.bases {
        if !base.enabled {
            continue;
        }
        let name = base.name.trim();
        if name.is_empty() {
            continue;
        }
        if skill_names.contains(name) {
            continue;
        }
        names.insert(name.to_string());
    }
    if let Some(bindings) = user_tool_bindings {
        names.extend(bindings.alias_map.keys().cloned());
        names.extend(bindings.skill_specs.iter().map(|spec| spec.name.clone()));
    }
    let alias_map = builtin_aliases();
    for (alias, canonical) in alias_map {
        if enabled_builtin.contains(&canonical) && !names.contains(&alias) {
            names.insert(alias);
        }
    }
    names
}

pub fn collect_enabled_tool_names_for_catalog(
    config: &Config,
    skills: &SkillRegistry,
    user_tool_bindings: Option<&UserToolBindings>,
) -> HashSet<String> {
    let mut names = HashSet::new();
    let mut enabled_builtin = HashSet::new();
    if is_local_mode(config) {
        for canonical in desktop_builtin_tool_names() {
            if !runtime_builtin_tool_allowed(config, canonical) {
                continue;
            }
            enabled_builtin.insert(canonical.clone());
            names.insert(canonical.clone());
        }
    } else {
        for name in &config.tools.builtin.enabled {
            let canonical = resolve_tool_name(name);
            if canonical.is_empty() || !runtime_builtin_tool_allowed(config, &canonical) {
                continue;
            }
            enabled_builtin.insert(canonical.clone());
            names.insert(canonical);
        }
    }
    if browser_tool::browser_tools_enabled(config) {
        for name in browser_tool::browser_tool_names() {
            enabled_builtin.insert(name.clone());
            names.insert(name);
        }
        enabled_builtin.insert(browser_tool::BROWSER_GROUP_NAME.to_string());
        names.insert(browser_tool::BROWSER_GROUP_NAME.to_string());
    }
    for server in &config.mcp.servers {
        if !server.enabled {
            continue;
        }
        if server.packaged {
            if let Some(spec) = mcp_pack::spec_for_server(server) {
                names.insert(spec.name);
            }
            continue;
        }
        let allow: HashSet<String> = server.allow_tools.iter().cloned().collect();
        for tool in &server.tool_specs {
            if tool.name.is_empty() {
                continue;
            }
            if !allow.is_empty() && !allow.contains(&tool.name) {
                continue;
            }
            names.insert(format!("{}@{}", server.name, tool.name));
        }
    }
    let skill_names: HashSet<String> = skills
        .list_specs()
        .into_iter()
        .map(|spec| spec.name)
        .collect();
    names.extend(skill_names.clone());
    for base in &config.knowledge.bases {
        if !base.enabled {
            continue;
        }
        let name = base.name.trim();
        if name.is_empty() {
            continue;
        }
        if skill_names.contains(name) {
            continue;
        }
        names.insert(name.to_string());
    }
    if let Some(bindings) = user_tool_bindings {
        names.extend(bindings.alias_map.keys().cloned());
        names.extend(bindings.skill_specs.iter().map(|spec| spec.name.clone()));
    }
    let alias_map = builtin_aliases();
    for (alias, canonical) in alias_map {
        if enabled_builtin.contains(&canonical) && !names.contains(&alias) {
            names.insert(alias);
        }
    }
    names
}

/// 构建提示词使用的工具规格，避免向模型暴露未启用的工具。
pub fn collect_prompt_tool_specs(
    config: &Config,
    skills: &SkillRegistry,
    allowed_names: &HashSet<String>,
    user_tool_bindings: Option<&UserToolBindings>,
) -> Vec<ToolSpec> {
    let language = i18n::prompt_language().to_string();
    collect_prompt_tool_specs_with_language(
        config,
        skills,
        allowed_names,
        user_tool_bindings,
        &language,
    )
}

pub fn collect_prompt_tool_specs_with_language(
    config: &Config,
    skills: &SkillRegistry,
    allowed_names: &HashSet<String>,
    user_tool_bindings: Option<&UserToolBindings>,
    language: &str,
) -> Vec<ToolSpec> {
    collect_tool_specs(
        config,
        skills,
        allowed_names,
        user_tool_bindings,
        language,
        ToolSpecSurface::Prompt,
    )
}

/// 设置界面的工具目录。
///
/// 选择开关的身份必须是稳定的规范名（例如 `执行命令`），不能复用模型侧的
/// 英文别名：智能体保存的 `tool_names` 存规范名，清单若给英文别名，勾选状态
/// 永远对不上，写回去的别名又会在保存时被解析掉，开关看起来就"按不动"。
/// 展示用 [`ToolSpec::title`] 按界面语言本地化，名称只做身份。
pub fn collect_tool_catalog_specs(
    config: &Config,
    skills: &SkillRegistry,
    allowed_names: &HashSet<String>,
    user_tool_bindings: Option<&UserToolBindings>,
) -> Vec<ToolSpec> {
    let language = i18n::get_language();
    collect_tool_specs(
        config,
        skills,
        allowed_names,
        user_tool_bindings,
        &language,
        ToolSpecSurface::Catalog,
    )
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum ToolSpecSurface {
    /// 模型侧：名称取英文别名，规格做紧凑化。
    Prompt,
    /// 设置界面：名称保持规范名，标题与描述按界面语言本地化。
    Catalog,
}

fn collect_tool_specs(
    config: &Config,
    skills: &SkillRegistry,
    allowed_names: &HashSet<String>,
    user_tool_bindings: Option<&UserToolBindings>,
    language: &str,
    surface: ToolSpecSurface,
) -> Vec<ToolSpec> {
    let model_facing = surface == ToolSpecSurface::Prompt;
    let mut output = Vec::new();
    let mut seen = HashSet::new();
    let language = language.trim();
    let language_lower = language.to_lowercase();
    let alias_map = builtin_aliases();
    let mut canonical_aliases: HashMap<String, Vec<String>> = HashMap::new();
    for (alias, canonical) in alias_map {
        canonical_aliases.entry(canonical).or_default().push(alias);
    }
    for aliases in canonical_aliases.values_mut() {
        aliases.sort();
    }
    for spec in builtin_tool_specs_with_language(language) {
        let aliases: &[String] = canonical_aliases
            .get(&spec.name)
            .map(|value| value.as_slice())
            .unwrap_or(&[]);
        let enabled = allowed_names.contains(&spec.name)
            || aliases.iter().any(|alias| allowed_names.contains(alias));
        if !enabled {
            continue;
        }
        let preferred_alias = if model_facing && language_lower.starts_with("en") {
            select_english_tool_alias(&spec.name, aliases, allowed_names)
        } else {
            None
        };
        let name = preferred_alias.unwrap_or_else(|| spec.name.clone());
        if !seen.insert(name.clone()) {
            continue;
        }
        // 设置界面的标题只影响展示；身份仍是 `spec.name` 规范名。
        let title = if model_facing {
            None
        } else {
            Some(
                localized_tool_title(&spec.name, language)
                    .or_else(|| english_alias_title(&spec.name, aliases, language))
                    .unwrap_or_else(|| spec.name.clone()),
            )
        };
        let description = if spec.name == "执行命令" {
            if model_facing {
                let shell = if crate::sandbox::sandbox_enabled(config) {
                    "Commands run in the sandbox shell."
                } else {
                    exec_shell_description().0
                };
                format!("{shell} {EXEC_COMMAND_BRIEF}")
            } else if !crate::sandbox::sandbox_enabled(config) {
                let (_, mut key) = exec_shell_description();
                if key == "tool.spec.exec.shell_cmd"
                    && crate::core::command_utils::unused_pwsh().is_some()
                {
                    key = "tool.spec.exec.shell_cmd_with_pwsh";
                }
                format!(
                    "{}\n{}",
                    spec.description,
                    i18n::t_in_language(key, language)
                )
            } else {
                spec.description
            }
        } else {
            spec.description
        };
        let mut input_schema = spec.input_schema;
        if spec.name == desktop_automation::TOOL_DESKTOP_PLAN {
            let limit = config.tools.automation.max_plan_steps.clamp(1, 24);
            if let Some(steps) = input_schema.pointer_mut("/properties/steps") {
                steps["maxItems"] = serde_json::json!(limit);
            }
        }
        output.push(ToolSpec {
            name,
            title,
            description,
            input_schema,
        });
    }
    let mcp_alias_entries = build_mcp_tool_alias_entries(config);
    let mut mcp_tool_lookup: HashMap<String, ToolSpec> = HashMap::new();
    for server in config.mcp.servers.iter().filter(|server| server.enabled) {
        if server.packaged {
            if let Some(spec) = mcp_pack::spec_for_server(server) {
                mcp_tool_lookup.insert(spec.name.clone(), spec);
            }
            continue;
        }
        let allow: HashSet<String> = server.allow_tools.iter().cloned().collect();
        for tool in &server.tool_specs {
            if tool.name.is_empty() {
                continue;
            }
            if !allow.is_empty() && !allow.contains(&tool.name) {
                continue;
            }
            mcp_tool_lookup.insert(
                format!("{}@{}", server.name, tool.name),
                ToolSpec {
                    name: tool.name.clone(),
                    title: tool.title.clone(),
                    description: tool.description.clone(),
                    input_schema: yaml_to_json(&tool.input_schema),
                },
            );
        }
    }
    for entry in mcp_alias_entries {
        // 模型侧用展示别名；设置界面用运行时名（`server@tool`），因为智能体
        // 保存的选择就是这个身份，展示别名只放在 title 里。
        let identity = if model_facing {
            entry.display_name.clone()
        } else {
            entry.runtime_name.clone()
        };
        if !allowed_names.contains(&entry.runtime_name) || !seen.insert(identity.clone()) {
            continue;
        }
        let Some(spec) = mcp_tool_lookup.get(&entry.runtime_name) else {
            continue;
        };
        let title = if model_facing {
            spec.title.clone()
        } else {
            Some(
                spec.title
                    .clone()
                    .filter(|title| !title.trim().is_empty())
                    .unwrap_or_else(|| entry.display_name.clone()),
            )
        };
        output.push(ToolSpec {
            name: identity,
            title,
            description: spec.description.clone(),
            input_schema: spec.input_schema.clone(),
        });
    }
    let skill_names: HashSet<String> = skills
        .list_specs()
        .into_iter()
        .map(|spec| spec.name)
        .collect();
    for base in &config.knowledge.bases {
        if !base.enabled {
            continue;
        }
        let name = base.name.trim();
        if name.is_empty() || skill_names.contains(name) {
            continue;
        }
        if !allowed_names.contains(name) || !seen.insert(name.to_string()) {
            continue;
        }
        let description = if base.description.trim().is_empty() {
            i18n::t_with_params_in_language(
                "knowledge.tool.description",
                &HashMap::from([("name".to_string(), name.to_string())]),
                language,
            )
        } else {
            base.description.clone()
        };
        output.push(ToolSpec {
            name: name.to_string(),
            title: None,
            description,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "query": {"type": "string", "description": i18n::t_in_language("knowledge.tool.query.description", language)},
                    "keywords": {"type": "array", "items": {"type": "string"}, "minItems": 1, "description": i18n::t_in_language("knowledge.tool.keywords.description", language)},
                    "limit": {"type": "integer", "minimum": 1, "description": i18n::t_in_language("knowledge.tool.limit.description", language)}
                },
                "anyOf": [
                    {"required": ["query"]},
                    {"required": ["keywords"]}
                ]
            }),
        });
    }
    if let Some(bindings) = user_tool_bindings {
        for (name, spec) in &bindings.alias_specs {
            if !allowed_names.contains(name) || !seen.insert(name.clone()) {
                continue;
            }
            output.push(spec.clone());
        }
    }
    // Stable provider order improves prefix-cache reuse and makes a profile
    // revision independent of HashMap iteration order.
    output.sort_by_cached_key(|spec| resolve_tool_name(&spec.name));
    if model_facing {
        return output
            .into_iter()
            .map(|spec| super::compact_tool_spec(&spec))
            .collect();
    }
    output
}

/// 将 YAML 配置值转换为 JSON，便于统一处理输入 Schema 与鉴权字段。
pub(crate) fn yaml_to_json(value: &YamlValue) -> Value {
    let schema = serde_json::to_value(value).unwrap_or(Value::Null);
    normalize_tool_input_schema(Some(&schema))
}

#[cfg(test)]
mod tests {
    use super::{
        build_mcp_tool_alias_entries, builtin_tool_specs_with_language,
        collect_available_tool_names, collect_enabled_tool_names_for_catalog,
        collect_prompt_tool_specs_with_language, collect_tool_specs, current_tool_schema_reference,
        expand_browser_group_selection, resolve_tool_name, select_english_tool_alias,
        ToolSpecSurface,
    };
    use crate::config::{Config, McpServerConfig, McpToolSpec};
    use crate::schemas::ToolSpec;
    use crate::skills::SkillSpec;
    use crate::user_tools::{UserToolAlias, UserToolBindings, UserToolKind};
    use serde_json::json;
    use std::path::PathBuf;

    #[test]
    fn catalog_specs_keep_canonical_identity_while_titles_follow_the_ui_language() {
        let config = Config::default();
        let skills = crate::skills::SkillRegistry::default();
        let allowed = HashSet::from([
            "读取文件".to_string(),
            "read_file".to_string(),
            "执行命令".to_string(),
            "execute_command".to_string(),
        ]);

        let catalog = collect_tool_specs(
            &config,
            &skills,
            &allowed,
            None,
            "en-US",
            ToolSpecSurface::Catalog,
        );
        let read = catalog
            .iter()
            .find(|spec| spec.name == "读取文件")
            .expect("canonical read_file entry");
        assert_eq!(
            read.title.as_deref(),
            Some("Read file"),
            "settings surface must show a readable English title"
        );
        let prompt = collect_tool_specs(
            &config,
            &skills,
            &allowed,
            None,
            "en-US",
            ToolSpecSurface::Prompt,
        );
        assert!(
            prompt.iter().any(|spec| spec.name == "read_file"),
            "the model surface still uses the English alias as the callable name"
        );

        let zh_catalog = collect_tool_specs(
            &config,
            &skills,
            &allowed,
            None,
            "zh-CN",
            ToolSpecSurface::Catalog,
        );
        let zh_read = zh_catalog
            .iter()
            .find(|spec| spec.name == "读取文件")
            .expect("canonical read_file entry");
        assert_eq!(
            zh_read.title.as_deref(),
            Some("读取文件"),
            "Chinese settings titles stay the canonical label"
        );
    }

    /// 线程冻结快照必须存运行时名（`server@tool`），不能存给模型看的
    /// display name；否则第二轮按冻结集求交时 MCP 工具会全部消失。
    #[test]
    fn frozen_snapshot_keeps_mcp_runtime_names() {
        let mut config = Config::default();
        config.mcp.servers.push(McpServerConfig {
            name: "demo".to_string(),
            enabled: true,
            tool_specs: vec![McpToolSpec {
                name: "lookup".to_string(),
                description: "demo lookup".to_string(),
                ..Default::default()
            }],
            ..Default::default()
        });
        let allowed: std::collections::HashSet<String> =
            ["demo@lookup".to_string()].into_iter().collect();
        let specs = collect_prompt_tool_specs_with_language(
            &config,
            &crate::skills::SkillRegistry::default(),
            &allowed,
            None,
            "en-US",
        );
        assert_eq!(specs.len(), 1);
        let specs = crate::tools::tool_specs_with_runtime_names(&config, specs);
        let snapshot = crate::tools::tool_profile_snapshot_for_profile(
            &specs,
            crate::tools::ToolProfile::Authorized,
        );
        let filtered =
            crate::tools::filter_tool_names_by_frozen_ids(allowed.clone(), &snapshot.tool_ids);
        assert!(
            filtered.contains("demo@lookup"),
            "snapshot ids: {:?}",
            snapshot.tool_ids
        );
        // 旧线程存的是 display name，加载时应就地修回运行时名。
        assert_eq!(
            crate::tools::normalize_frozen_tool_ids(&config, &["lookup".to_string()]),
            vec!["demo@lookup".to_string()]
        );
    }

    /// Baseline for the fixed cost of the tool catalogue on every first turn.
    /// Each tool contributes its full name + description + arguments JSON to
    /// either the system prompt's tool block or the API `tools` parameter.
    #[test]
    fn tool_spec_prompt_budget_report() {
        // 模型面统一英文，预算只按英文目录核算。
        for language in ["en-US"] {
            let authoritative = builtin_tool_specs_with_language(language);
            let specs: Vec<_> = authoritative
                .iter()
                .map(|spec| crate::tools::prompt_tool_spec(spec))
                .collect();
            let mut rows: Vec<(usize, String, usize, usize)> = specs
                .iter()
                .map(|spec| {
                    let rendered = serde_json::to_string(&json!({
                        "name": spec.name.as_str(),
                        "description": spec.description.as_str(),
                        "arguments": &spec.input_schema
                    }))
                    .unwrap_or_default();
                    let schema = serde_json::to_string(&spec.input_schema)
                        .unwrap_or_default()
                        .chars()
                        .count();
                    (
                        rendered.chars().count(),
                        spec.name.clone(),
                        spec.description.chars().count(),
                        schema,
                    )
                })
                .collect();
            rows.sort_by(|left, right| right.0.cmp(&left.0));
            let total: usize = rows.iter().map(|row| row.0).sum();
            let audio_chars = rows.iter().find(|row| row.1 == "听音工具").unwrap().0;
            assert!(
                audio_chars < 400,
                "opt-in audio spec grew to {audio_chars} chars"
            );
            // Ceilings apply to the model-facing projection, not the
            // authoritative schemas. A verbose new tool must not silently
            // add another few thousand tokens to every first turn.
            // 图像生成在精简面暴露 mask_path/strength 两个修图参数后突破 20k，
            // 这是有意增加的改图入口，故把总预算上调到 20.2k 而不是裁掉参数。
            // 之后又把尺寸/蒙版/seed/覆盖这些硬约束写进 brief（原先只能靠试错），
            // 再上调到 20.5k：这是替代“反复浪费调用”的确定性信息，不是装饰。
            // 子智能体 brief 补上「默认后台、完成自动唤醒、交办要点、并行派发」
            // 后英文面到 21.0k，这些规则能直接避免阻塞等待与空任务，故上调到 21.2k。
            // 文本编辑公开 edits 批量替换结构（~0.3k）后到 21.33k：它替代的是模型
            // 逐条重发替换与自写补丁脚本，属于减少轮次的确定性信息，故上调到 21.4k。
            // 21.4k 在之后三个功能上被突破（21.54k）：浏览器补全元素操作参数（+0.29k）、
            // 读图工具公开视频帧参数（+0.30k）、文本编辑补 start_line/end_line（+0.03k）。
            // 三者都是「不给参数就只能靠试错或整段重发」的确定性信息，故上调到 21.6k。
            // 21.6k 在之后的目录上已实际到 21.63k（本轮对话与文本编辑参数），
            // 再给 spawn 加 session_name（+0.03k）后到 21.66k：它是唯一能命名子线程
            // 的入口，否则列表与详情只能显示占位标题，故上调到 21.7k。
            // 注意：阈值只是护栏。下一次再想上调时，先确认新增文字能否用更短的表述
            // 达到同样效果——这段目录是每个首轮请求的固定成本，也决定前缀缓存的上限。
            // 桌面计划（desktop_plan）作为单次多步执行入口，需要暴露同屏动作的
            // 完整字段与边界说明，规格到 3.65k；它是减少往返轮次的确定性信息，
            // 单个工具上限相应放宽到 4k。
            let largest = rows.first().map(|row| row.0).unwrap_or(0);
            assert!(
                largest < 4_000,
                "largest model-facing tool spec is {largest} chars in {language}"
            );
            // 桌面计划（desktop_plan）新增约 1.4k，目录总量到 23.16k，故把默认
            // 目录预算从 21.7k 上调到 23.5k；它换来的是同屏多步一次完成。
            assert!(
                total - audio_chars < 23_500,
                "default model-facing tool catalogue grew to {} chars in {language}",
                total - audio_chars
            );
            let authoritative_chars: usize = authoritative
                .iter()
                .map(|spec| {
                    serde_json::to_string(&json!({
                        "name": spec.name.as_str(),
                        "description": spec.description.as_str(),
                        "arguments": &spec.input_schema
                    }))
                    .unwrap_or_default()
                    .chars()
                    .count()
                })
                .sum();
            println!(
                "TOOL_SPEC_BUDGET lang={language} tools={} model_chars={total} authoritative_chars={authoritative_chars}",
                rows.len()
            );
            for (index, (len, name, desc, schema)) in rows.iter().enumerate() {
                println!(
                    "  {:2} {:<24} chars={:<6} desc={:<5} schema={:<6}",
                    index + 1,
                    name,
                    len,
                    desc,
                    schema
                );
            }
        }
    }

    /// Inline the local definitions used by an action schema for a byte-size
    /// comparison. This intentionally supports the catalog's `$defs` form
    /// only: it is a regression metric for repeated field definitions, not a
    /// general JSON-Schema resolver.
    fn inline_local_definitions(schema: &serde_json::Value) -> serde_json::Value {
        let definitions = schema
            .get("$defs")
            .and_then(serde_json::Value::as_object)
            .cloned()
            .unwrap_or_default();
        let mut expanded = schema.clone();
        if let Some(root) = expanded.as_object_mut() {
            root.remove("$defs");
        }
        inline_local_definitions_in_place(&mut expanded, &definitions);
        expanded
    }

    fn inline_local_definitions_in_place(
        value: &mut serde_json::Value,
        definitions: &serde_json::Map<String, serde_json::Value>,
    ) {
        match value {
            serde_json::Value::Object(fields) => {
                let reference = fields
                    .get("$ref")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned);
                if let Some(name) =
                    reference.and_then(|value| value.strip_prefix("#/$defs/").map(str::to_owned))
                {
                    if let Some(definition) = definitions.get(&name) {
                        *value = definition.clone();
                        inline_local_definitions_in_place(value, definitions);
                        return;
                    }
                }
                for child in fields.values_mut() {
                    inline_local_definitions_in_place(child, definitions);
                }
            }
            serde_json::Value::Array(items) => {
                for item in items {
                    inline_local_definitions_in_place(item, definitions);
                }
            }
            _ => {}
        }
    }

    #[test]
    fn executable_schemas_recover_stringified_typed_action_arguments() {
        let config = Config::default();
        let skills = SkillRegistry::default();
        let schema_for = |name: &str| {
            let resolved =
                super::current_executable_tool_input_schema(&config, &skills, None, name)
                    .unwrap_or_else(|| panic!("missing executable schema for {name}"));
            let canonical = resolve_tool_name(name);
            let expected = builtin_tool_specs_with_language(crate::i18n::prompt_language())
                .into_iter()
                .find(|spec| spec.name == canonical)
                .unwrap_or_else(|| panic!("missing builtin schema for {canonical}"))
                .input_schema;
            assert_eq!(
                resolved, expected,
                "resolver returned a stale schema for {name}"
            );
            resolved
        };
        let recover = |arguments: serde_json::Value, schema: serde_json::Value| {
            crate::core::tool_args::recover_tool_args_value_against_schema_with_meta(
                &arguments, &schema,
            )
            .value
        };

        let goal = recover(
            json!({
                "action": "complete",
                "goal_id": "goal-007",
                "revision": "4"
            }),
            schema_for("goal"),
        );
        assert_eq!(goal["revision"], 4);
        assert_eq!(goal["goal_id"], "goal-007");

        let desktop = recover(
            json!({"action": "left_click", "bbox": "[10,20,30,40]"}),
            schema_for("desktop_control"),
        );
        assert_eq!(desktop["bbox"], json!([10, 20, 30, 40]));

        let schedule = recover(
            json!({
                "action": "add",
                "message": "scheduled notification",
                "enabled": "false",
                "schedule": "{\"kind\":\"every\",\"every_ms\":\"5000\"}"
            }),
            schema_for("定时任务"),
        );
        assert_eq!(schedule["enabled"], false);
        assert_eq!(schedule["schedule"]["every_ms"], 5000);

        let memory = recover(
            json!({"action": "search", "query": "007", "limit": "12"}),
            schema_for("记忆管理"),
        );
        assert_eq!(memory["limit"], 12);
        assert_eq!(memory["query"], "007");
    }

    #[test]
    fn desktop_shared_action_definitions_reduce_schema_bytes() {
        let specs = builtin_tool_specs_with_language("en-US");
        let schema = &specs
            .iter()
            .find(|spec| spec.name == "桌面控制")
            .expect("missing 桌面控制 schema")
            .input_schema;
        let compact_bytes = serde_json::to_vec(schema)
            .expect("serialize compact schema")
            .len();
        let expanded_bytes = serde_json::to_vec(&inline_local_definitions(schema))
            .expect("serialize expanded schema")
            .len();
        eprintln!(
            "桌面控制 schema bytes: compact={compact_bytes}, expanded={expanded_bytes}, saved={}",
            expanded_bytes.saturating_sub(compact_bytes)
        );
        assert!(
            compact_bytes < expanded_bytes,
            "桌面控制: $defs schema should be smaller (compact={compact_bytes}, expanded={expanded_bytes})"
        );
    }

    #[test]
    fn builtin_schema_reference_resolves_only_the_exact_current_definition() {
        let spec = builtin_tool_specs_with_language("en-US")
            .into_iter()
            .find(|spec| spec.name == "读取文件")
            .expect("read file spec");
        let reference = crate::tools::schema_reference(
            &resolve_tool_name(&spec.name),
            &crate::tools::tool_schema_document(&spec),
        );

        let restored = super::resolve_builtin_tool_schema(
            &reference.schema_ref,
            &reference.catalog_version,
            &reference.schema_hash,
        )
        .expect("current builtin schema should resolve");
        assert_eq!(restored.name, spec.name);
        assert_eq!(restored.description, spec.description);
        assert_eq!(restored.input_schema, spec.input_schema);

        assert!(super::resolve_builtin_tool_schema(
            &reference.schema_ref,
            "tools-v999",
            &reference.schema_hash,
        )
        .is_none());
        assert!(super::resolve_builtin_tool_schema(
            &reference.schema_ref,
            &reference.catalog_version,
            "0".repeat(64).as_str(),
        )
        .is_none());
        assert!(super::resolve_builtin_tool_schema(
            "tool-schema:not-a-hash",
            &reference.catalog_version,
            &reference.schema_hash,
        )
        .is_none());
    }

    #[test]
    fn current_schema_reference_covers_direct_mcp_and_dynamic_user_skill() {
        let mut config = Config::default();
        config.mcp.servers = vec![McpServerConfig {
            name: "catalog_mcp".to_string(),
            endpoint: "http://127.0.0.1:9020/mcp".to_string(),
            enabled: true,
            tool_specs: vec![McpToolSpec {
                name: "query_records".to_string(),
                title: Some("Query records".to_string()),
                description: "Query the configured source.".to_string(),
                input_schema: serde_yaml::to_value(json!({
                    "type":"object",
                    "properties":{"query":{"type":"string"}},
                    "required":["query"],
                    "additionalProperties":false
                }))
                .expect("valid MCP schema"),
            }],
            ..Default::default()
        }];
        let skills = SkillRegistry::default();
        let mcp_name = "catalog_mcp@query_records";
        let mcp_reference = current_tool_schema_reference(&config, &skills, None, mcp_name)
            .expect("direct MCP tool should receive a current schema reference");
        let expected_mcp = ToolSpec {
            name: mcp_name.to_string(),
            title: Some("Query records".to_string()),
            description: "Query the configured source.".to_string(),
            input_schema: json!({
                "type":"object",
                "properties":{"query":{"type":"string"}},
                "required":["query"],
                "additionalProperties":false
            }),
        };
        assert_eq!(
            mcp_reference,
            crate::tools::schema_reference(
                mcp_name,
                &crate::tools::tool_schema_document(&expected_mcp),
            )
        );

        let skill_name = "user@dynamic_skill";
        let skill = SkillSpec {
            name: skill_name.to_string(),
            description: "Run the user-provided dynamic skill.".to_string(),
            path: String::new(),
            input_schema: json!({
                "type":"object",
                "properties":{"input":{"type":"string"}},
                "required":["input"],
                "additionalProperties":false
            }),
            frontmatter: String::new(),
            root: PathBuf::new(),
            entrypoint: None,
        };
        let mut bindings = UserToolBindings::default();
        bindings.alias_map.insert(
            skill_name.to_string(),
            UserToolAlias {
                kind: UserToolKind::Skill,
                owner_id: "user".to_string(),
                target: "dynamic_skill".to_string(),
            },
        );
        bindings.skill_specs.push(skill.clone());
        let skill_reference =
            current_tool_schema_reference(&config, &skills, Some(&bindings), skill_name)
                .expect("dynamic user skill should receive a current schema reference");
        let expected_skill = ToolSpec {
            name: skill_name.to_string(),
            title: None,
            description: skill.description,
            input_schema: skill.input_schema,
        };
        assert_eq!(
            skill_reference,
            crate::tools::schema_reference(
                skill_name,
                &crate::tools::tool_schema_document(&expected_skill),
            )
        );

        // A current dynamic reference must never be misclassified as an
        // independently recoverable builtin schema.
        assert!(super::resolve_builtin_tool_schema(
            &mcp_reference.schema_ref,
            &mcp_reference.catalog_version,
            &mcp_reference.schema_hash,
        )
        .is_none());
        assert!(super::resolve_builtin_tool_schema(
            &skill_reference.schema_ref,
            &skill_reference.catalog_version,
            &skill_reference.schema_hash,
        )
        .is_none());
    }

    #[test]
    fn skill_call_schema_exposes_bounded_paging_protocol() {
        let spec = builtin_tool_specs_with_language("en-US")
            .into_iter()
            .find(|spec| spec.name == "技能调用")
            .expect("skill spec");
        let fields = &spec.input_schema["properties"];
        assert_eq!(fields["cursor"]["type"], "string");
        assert_eq!(fields["manifest_cursor"]["type"], "string");
        assert_eq!(fields["bytes_limit"]["maximum"], 65536);
        assert!(fields["cursor"]["description"]
            .as_str()
            .is_some_and(|description| description.contains("mutually exclusive")));
    }

    #[test]
    fn prompt_specs_are_stably_sorted_and_compact_annotations() {
        let config = Config::default();
        let allowed = HashSet::from(["读取文件".to_string(), "执行命令".to_string()]);
        let specs = collect_prompt_tool_specs_with_language(
            &config,
            &SkillRegistry::default(),
            &allowed,
            None,
            "en-US",
        );
        let names = specs
            .iter()
            .map(|spec| resolve_tool_name(&spec.name))
            .collect::<Vec<_>>();
        let sorted = {
            let mut values = names.clone();
            values.sort();
            values
        };
        assert_eq!(names, sorted);
        assert!(specs.iter().all(|spec| spec.title.is_none()));
    }

    #[test]
    fn text_edit_tool_spec_is_registered() {
        let spec = builtin_tool_specs_with_language("en-US")
            .into_iter()
            .find(|spec| spec.name == "文本编辑")
            .expect("text edit spec");
        assert!(spec.description.to_lowercase().contains("edit"));
        // 多文件补丁无需额外目标路径；所有必填项按形态校验。
        assert!(spec.input_schema["required"]
            .as_array()
            .is_none_or(Vec::is_empty));
        assert!(spec.input_schema["properties"]["old_str"].is_null());
        assert!(spec.input_schema["properties"]["new_str"].is_null());
        assert_eq!(spec.input_schema["additionalProperties"], false);
        assert_eq!(
            spec.input_schema["properties"]["replace_all"]["type"],
            "boolean"
        );
        assert!(spec.input_schema["properties"]["file_path"].is_object());
        assert!(spec.input_schema["properties"]["command"].is_object());
        assert!(spec.input_schema["properties"]["view_range"].is_object());
        // 批量替换是公开参数：数组里每条都是独立的替换步骤。
        let edits = &spec.input_schema["properties"]["edits"];
        assert_eq!(edits["type"], "array");
        assert_eq!(edits["items"]["type"], "object");
        assert_eq!(
            edits["items"]["required"],
            json!(["old_string", "new_string"])
        );
        assert_eq!(
            spec.input_schema["properties"]["on_miss"]["enum"],
            json!(["stop", "continue"])
        );
        // 旧名与旧规范名全部回落到合并后的规范名。
        for alias in [
            "edit",
            "edit_file",
            "apply_patch",
            "应用补丁",
            "patch",
            "编辑",
            "str_replace_editor",
            "文本编辑",
        ] {
            assert_eq!(resolve_tool_name(alias), "文本编辑", "alias {alias}");
        }
    }

    #[test]
    fn merged_desktop_control_aliases_migrate_old_session_names() {
        for alias in [
            "桌面控制",
            "桌面控制器",
            "桌面监视器",
            "desktop_control",
            "desktop_controller",
            "desktop_monitor",
        ] {
            assert_eq!(resolve_tool_name(alias), "桌面控制", "alias {alias}");
        }
    }
    use crate::i18n;
    use crate::skills::SkillRegistry;
    use serde_json::Value;
    use std::collections::HashSet;

    #[test]
    fn command_session_catalog_is_localized_and_removed_tools_are_not_exposed() {
        let zh = builtin_tool_specs_with_language("zh-CN");
        let zh_session = zh
            .iter()
            .find(|spec| spec.name == "命令会话")
            .expect("Chinese command session spec");
        assert!(zh_session.description.contains("命令会话"));
        assert!(zh_session.description.contains("chars 为空"));
        assert!(
            zh_session.input_schema["properties"]["chars"]["description"]
                .as_str()
                .is_some_and(|value| value.contains("stdin"))
        );
        // 等待与输入共用一个窗口，不再暴露 action；续读游标与阻塞等待作为可选参数暴露。
        assert!(zh_session.input_schema["properties"]["action"].is_null());
        assert!(zh_session.input_schema["properties"]["after_seq"].is_object());
        assert!(zh_session.input_schema["properties"]["wait_for"].is_object());
        assert!(zh_session.input_schema["properties"]["wait_for"]["enum"]
            .as_array()
            .is_some_and(|values| values.iter().any(|value| value == "exit")));
        assert!(zh
            .iter()
            .all(|spec| spec.name != "LSP查询" && spec.name != "节点调用"));

        let en_session = builtin_tool_specs_with_language("en-US")
            .into_iter()
            .find(|spec| spec.name == "命令会话")
            .expect("English command session spec");
        assert!(en_session.description.contains("command_session"));
        assert!(en_session.description.contains("after_seq"));
        assert!(en_session.input_schema["properties"]["after_seq"].is_object());
        assert!(en_session.input_schema["properties"]["wait_for"].is_object());
        assert!(
            en_session.input_schema["properties"]["chars"]["description"]
                .as_str()
                .is_some_and(|value| value.contains("stdin"))
        );
        assert_eq!(resolve_tool_name("write_stdin"), "命令会话");
        assert_eq!(resolve_tool_name("exec_command"), "执行命令");
        assert_eq!(resolve_tool_name("lsp"), "lsp");
        assert_eq!(resolve_tool_name("node_invoke"), "node_invoke");
    }

    #[test]
    fn english_prompt_prefers_execute_command_name() {
        let aliases = vec!["exec_command".to_string(), "execute_command".to_string()];
        let allowed: std::collections::HashSet<String> = aliases.iter().cloned().collect();
        assert_eq!(
            select_english_tool_alias("执行命令", &aliases, &allowed).as_deref(),
            Some("execute_command")
        );
    }

    #[test]
    fn read_file_spec_clarifies_plain_text_only_in_english() {
        let spec = builtin_tool_specs_with_language("en-US")
            .into_iter()
            .find(|spec| spec.name == "读取文件")
            .expect("read_file spec");
        assert!(spec.description.contains("plain-text"));
        assert!(spec.description.contains("500 raw lines"));
        assert!(spec.description.contains("read_image"));
        assert!(spec.description.contains("pattern"));
        let path_description = spec.input_schema["properties"]["path"]["description"]
            .as_str()
            .expect("path description");
        assert!(path_description.contains("plain-text"));
        assert!(path_description.contains("read_image"));
        assert!(path_description.contains("raw file lines"));
        assert!(spec.input_schema["properties"]["start_line"].is_object());
        assert!(spec.input_schema["properties"]["end_line"].is_object());
        assert!(spec.input_schema["properties"]["files"].is_null());
        assert!(spec.input_schema["properties"]["line_ranges"].is_null());
        assert!(spec.input_schema["properties"]["mode"].is_object());
        assert!(spec.input_schema["properties"]["pattern"].is_object());
        assert!(spec.input_schema["properties"]["output_budget_bytes"].is_object());
        assert!(spec.input_schema["properties"]["indentation"].is_null());
        assert!(spec.input_schema["properties"]["file_path"].is_null());
        assert!(spec.input_schema["properties"]["dry_run"].is_null());
        assert!(spec.input_schema["anyOf"].is_null());
        assert_eq!(
            spec.input_schema["required"]
                .as_array()
                .map(|items| items.len()),
            Some(1)
        );
    }

    #[test]
    fn read_file_spec_explains_saved_result_byte_pagination() {
        for language in ["en-US", "zh-CN"] {
            let spec = builtin_tool_specs_with_language(language)
                .into_iter()
                .find(|spec| spec.name == "读取文件")
                .expect("read_file spec");
            assert!(spec.description.contains("tool-result:"));
            assert!(spec.description.contains("UTF-8"));
            assert!(spec.description.contains("next_offset"));
            assert_eq!(spec.input_schema["properties"]["offset"]["minimum"], 0);
            assert_eq!(spec.input_schema["properties"]["limit"]["maximum"], 16384);
            assert_eq!(spec.input_schema["properties"]["query"]["minLength"], 1);
            assert_eq!(spec.input_schema["required"], serde_json::json!(["path"]));
        }
    }

    #[test]
    fn mcp_alias_prefers_plain_tool_name_when_unique() {
        let mut config = Config::default();
        config.mcp.servers = vec![crate::config::McpServerConfig {
            name: "extra_mcp".to_string(),
            endpoint: "http://127.0.0.1:9010/mcp".to_string(),
            enabled: true,
            tool_specs: vec![crate::config::McpToolSpec {
                name: "db_query_人员信息".to_string(),
                title: None,
                description: String::new(),
                input_schema: serde_yaml::Value::Mapping(Default::default()),
            }],
            ..Default::default()
        }];
        let aliases = build_mcp_tool_alias_entries(&config);
        assert_eq!(aliases.len(), 1);
        assert_eq!(aliases[0].runtime_name, "extra_mcp@db_query_人员信息");
        assert_eq!(aliases[0].display_name, "db_query_人员信息");
    }

    #[test]
    fn mcp_alias_adds_server_suffix_when_tool_names_conflict() {
        let mut config = Config::default();
        config.mcp.servers = vec![
            crate::config::McpServerConfig {
                name: "extra_mcp".to_string(),
                endpoint: "http://127.0.0.1:9010/mcp".to_string(),
                enabled: true,
                tool_specs: vec![crate::config::McpToolSpec {
                    name: "search".to_string(),
                    title: None,
                    description: String::new(),
                    input_schema: serde_yaml::Value::Mapping(Default::default()),
                }],
                ..Default::default()
            },
            crate::config::McpServerConfig {
                name: "ragflow".to_string(),
                endpoint: "http://127.0.0.1:9380/mcp".to_string(),
                enabled: true,
                tool_specs: vec![crate::config::McpToolSpec {
                    name: "search".to_string(),
                    title: None,
                    description: String::new(),
                    input_schema: serde_yaml::Value::Mapping(Default::default()),
                }],
                ..Default::default()
            },
        ];
        let aliases = build_mcp_tool_alias_entries(&config);
        assert_eq!(aliases.len(), 2);
        assert!(aliases
            .iter()
            .any(|item| item.display_name == "search__extra_mcp"));
        assert!(aliases
            .iter()
            .any(|item| item.display_name == "search__ragflow"));
    }

    #[test]
    fn packaged_mcp_exposes_single_runtime_tool() {
        let mut config = Config::default();
        config.mcp.servers = vec![crate::config::McpServerConfig {
            name: "extra_mcp".to_string(),
            endpoint: "http://127.0.0.1:9010/mcp".to_string(),
            enabled: true,
            packaged: true,
            tool_specs: vec![crate::config::McpToolSpec {
                name: "search".to_string(),
                title: None,
                description: String::new(),
                input_schema: serde_yaml::Value::Mapping(Default::default()),
            }],
            ..Default::default()
        }];

        let available = collect_available_tool_names(&config, &SkillRegistry::default(), None);
        assert!(available.contains("extra_mcp@__mcp_pack__"));
        assert!(!available.contains("extra_mcp@search"));
    }

    #[test]
    fn packaged_mcp_prompt_spec_uses_package_schema() {
        let mut config = Config::default();
        config.mcp.servers = vec![crate::config::McpServerConfig {
            name: "extra_mcp".to_string(),
            endpoint: "http://127.0.0.1:9010/mcp".to_string(),
            enabled: true,
            packaged: true,
            tool_specs: vec![crate::config::McpToolSpec {
                name: "search".to_string(),
                title: None,
                description: String::new(),
                input_schema: serde_yaml::Value::Mapping(Default::default()),
            }],
            ..Default::default()
        }];
        let allowed = HashSet::from(["extra_mcp@__mcp_pack__".to_string()]);

        let specs = collect_prompt_tool_specs_with_language(
            &config,
            &SkillRegistry::default(),
            &allowed,
            None,
            "en-US",
        );

        assert_eq!(specs.len(), 1);
        assert_eq!(specs[0].name, "mcp_package");
        let branches = specs[0].input_schema["oneOf"]
            .as_array()
            .expect("MCP package action branches");
        assert_eq!(branches.len(), 3);
        assert!(branches.iter().all(|branch| {
            branch["required"]
                .as_array()
                .is_some_and(|required| required.iter().any(|item| item == "action"))
                && branch["additionalProperties"] == false
        }));
    }

    #[test]
    fn read_file_spec_clarifies_plain_text_only_in_chinese() {
        let spec = builtin_tool_specs_with_language("zh-CN")
            .into_iter()
            .find(|spec| spec.name == "读取文件")
            .expect("read_file spec");
        assert!(spec.description.contains("纯文本"));
        assert!(spec.description.contains("500 行裸文本"));
        assert!(spec.description.contains("read_image"));
        let path_description = spec.input_schema["properties"]["path"]["description"]
            .as_str()
            .expect("path description");
        assert!(path_description.contains("纯文本"));
        assert!(path_description.contains("read_image"));
        assert!(spec.input_schema["properties"]["start_line"].is_object());
        assert!(spec.input_schema["properties"]["end_line"].is_object());
        assert!(spec.input_schema["properties"]["files"].is_null());
        assert!(spec.input_schema["properties"]["line_ranges"].is_null());
        assert!(spec.input_schema["properties"]["mode"].is_object());
        assert!(spec.input_schema["properties"]["pattern"].is_object());
        assert!(spec.input_schema["properties"]["indentation"].is_null());
        assert!(spec.input_schema["properties"]["file_path"].is_null());
        assert!(spec.input_schema["properties"]["dry_run"].is_null());
    }

    #[test]
    fn web_fetch_spec_discourages_search_and_guessed_urls() {
        let en = builtin_tool_specs_with_language("en-US")
            .into_iter()
            .find(|spec| spec.name == "网页抓取")
            .expect("web_fetch spec");
        assert!(en.description.contains("not a search provider"));
        assert!(en.description.contains("guessed URLs"));
        assert!(en
            .description
            .contains("search result pages may also be fetched"));
        let en_url = en.input_schema["properties"]["url"]["description"]
            .as_str()
            .expect("url description");
        assert!(en_url.contains("exact public URL"));
        assert!(en_url.contains("model-guessed site addresses"));

        assert!(
            i18n::t_in_language("tool.spec.web_fetch.description", "en-US")
                .contains("not a search provider")
        );
        assert!(i18n::t_in_language("tool.spec.web_fetch.args.url", "en-US")
            .contains("model-guessed site addresses"));
    }

    #[test]
    fn search_spec_exposes_canonical_model_side_fields_in_english() {
        let canonical = resolve_tool_name("search_content");
        let spec = builtin_tool_specs_with_language("en-US")
            .into_iter()
            .find(|spec| spec.name == canonical)
            .expect("search spec");
        assert!(spec.description.contains("local workspace file contents"));
        assert!(spec.description.contains("mode=paths"));
        assert!(spec.input_schema["properties"]["query"].is_object());
        assert!(spec.input_schema["properties"]["glob"].is_object());
        assert!(spec.input_schema["properties"]["query_mode"].is_object());
        assert!(spec.input_schema["properties"]["context_before"].is_object());
        assert!(spec.input_schema["properties"]["context_after"].is_object());
        assert!(spec.input_schema["properties"]["max_matches"].is_object());
        assert!(spec.input_schema["properties"]["context"].is_null());
        assert!(spec.input_schema["properties"]["pattern"].is_object());
        assert!(spec.input_schema["properties"]["include"].is_object());
        assert!(spec.input_schema["properties"]["-C"].is_null());
        assert!(spec.input_schema["properties"]["-i"].is_null());
        assert!(spec.input_schema["required"]
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item == "query")));
    }

    #[test]
    fn panel_schemas_bound_question_and_plan_item_shapes() {
        let plan_canonical = resolve_tool_name("update_plan");
        let plan_spec = builtin_tool_specs_with_language("zh-CN")
            .into_iter()
            .find(|spec| spec.name == plan_canonical)
            .expect("plan spec");
        assert_eq!(
            plan_spec.input_schema["properties"]["plan"]["maxItems"].as_i64(),
            Some(12)
        );
        // 单一形态：步骤条目只认 step + status，且两者都必填。
        let item = &plan_spec.input_schema["properties"]["plan"]["items"];
        assert_eq!(item["additionalProperties"].as_bool(), Some(false));
        assert_eq!(item["required"], serde_json::json!(["step", "status"]));
        // 旧的 current 形态不再出现在 schema 里：只宣传一种写法。
        assert!(plan_spec.input_schema["properties"]
            .get("current")
            .is_none());
        assert_eq!(
            plan_spec.input_schema["additionalProperties"].as_bool(),
            Some(false)
        );

        let question_panel_canonical = resolve_tool_name("question_panel");
        let question_spec = builtin_tool_specs_with_language("zh-CN")
            .into_iter()
            .find(|spec| spec.name == question_panel_canonical)
            .expect("question panel spec");
        assert_eq!(
            question_spec.input_schema["properties"]["questions"]["maxItems"].as_i64(),
            Some(4)
        );
        assert_eq!(
            question_spec.input_schema["properties"]["questions"]["items"]["required"]
                .as_array()
                .map(|items| items.len()),
            Some(2)
        );
        assert_eq!(
            question_spec.input_schema["properties"]["questions"]["items"]["properties"]["options"]
                ["maxItems"]
                .as_i64(),
            Some(4)
        );
        assert_eq!(
            question_spec.input_schema["properties"]["questions"]["items"]["properties"]["options"]
                ["items"]["additionalProperties"]
                .as_bool(),
            Some(false)
        );
        assert_eq!(
            question_spec.input_schema["additionalProperties"].as_bool(),
            Some(false)
        );
    }

    #[test]
    fn web_fetch_schema_disallows_extra_model_side_fields() {
        let canonical_name = resolve_tool_name("web_fetch");
        let spec = builtin_tool_specs_with_language("zh-CN")
            .into_iter()
            .find(|spec| spec.name == canonical_name)
            .expect("web_fetch spec");
        assert!(spec.description.contains("抓取单个公开网页"));
        assert!(spec.input_schema["properties"]["url"].is_object());
        assert!(spec.input_schema["properties"]["extract_mode"].is_object());
        assert!(spec.input_schema["properties"]["max_chars"].is_object());
        assert_eq!(
            spec.input_schema["additionalProperties"].as_bool(),
            Some(false)
        );
    }

    #[test]
    fn web_search_schema_exposes_query_not_url() {
        let canonical_name = resolve_tool_name("web_search");
        let spec = builtin_tool_specs_with_language("zh-CN")
            .into_iter()
            .find(|spec| spec.name == canonical_name)
            .expect("web_search spec");
        assert!(spec.description.contains("自然语言关键词"));
        assert!(spec.description.contains("web_fetch"));
        assert!(spec.input_schema["properties"]["queries"].is_object());
        assert!(spec.input_schema["properties"]["query"].is_object());
        assert!(spec.input_schema["properties"]["count"].is_object());
        assert!(spec.input_schema["properties"]["site"].is_object());
        assert!(spec.input_schema["properties"]["sites"].is_object());
        assert!(spec.input_schema["properties"]["scrape_results"].is_object());
        assert!(spec.input_schema["properties"]["url"].is_null());
        assert_eq!(
            spec.input_schema["properties"]["queries"]["minItems"].as_u64(),
            Some(1)
        );
        assert_eq!(
            spec.input_schema["properties"]["queries"]["maxItems"].as_u64(),
            Some(4)
        );
        assert_eq!(
            spec.input_schema["required"]
                .as_array()
                .and_then(|items| items.first())
                .and_then(Value::as_str),
            Some("queries")
        );
        assert_eq!(
            spec.input_schema["additionalProperties"].as_bool(),
            Some(false)
        );
    }

    #[test]
    fn subagent_control_schema_is_flat_and_drops_swarm_surface() {
        let spec = crate::tools::builtin_tool_specs()
            .into_iter()
            .find(|spec| spec.name == "子智能体控制")
            .expect("subagent_control spec");
        // 工具定义固定英文：即使请求中文，模型面同样是英文描述。
        assert!(
            spec.description.contains("spawn"),
            "subagent description lost the spawn contract: {}",
            spec.description
        );
        assert!(spec.description.contains("accepted"));
        let schema = &spec.input_schema;
        assert!(schema["oneOf"].is_null());
        assert_eq!(schema["additionalProperties"].as_bool(), Some(false));
        assert_eq!(schema["required"], json!(["action"]));
        assert!(schema["$defs"].is_object());
        let properties = schema["properties"].as_object().expect("properties");
        // 派生时模型必须能直接命名子线程，且名字长度有界。
        assert_eq!(properties["session_name"]["type"].as_str(), Some("string"));
        assert_eq!(properties["session_name"]["maxLength"], json!(64));
        assert!(properties["session_name"]["description"]
            .as_str()
            .is_some_and(|text| text.contains("spawn") && text.contains("name")));
        assert_eq!(
            properties["run_in_background"]["type"].as_str(),
            Some("boolean")
        );
        assert!(properties["run_timeout_seconds"]["description"]
            .as_str()
            .is_some_and(|text| text.contains("no longer controls")));
        let actions = schema["properties"]["action"]["enum"]
            .as_array()
            .expect("action enum");
        assert!(actions.iter().any(|action| action == "spawn"));
        assert!(!actions.iter().any(|action| action == "batch_spawn"));
        let properties = schema["properties"].as_object().expect("properties");
        for removed in [
            "tasks",
            "strategy",
            "remaining_action",
            "dispatch_id",
            "dispatch_label",
            "announce_parent_session_id",
            "active_minutes",
            "message_limit",
            "sessionId",
        ] {
            assert!(
                !properties.contains_key(removed),
                "{removed} must not be advertised to the model"
            );
        }
    }

    #[test]
    fn schedule_task_schema_exposes_flat_model_side_fields() {
        let spec = builtin_tool_specs_with_language("zh-CN")
            .into_iter()
            .find(|spec| spec.name == "定时任务")
            .expect("schedule_task spec");
        assert!(spec.description.contains("优先使用扁平字段"));
        let schema = &spec.input_schema;
        assert!(schema["oneOf"].is_null());
        assert_eq!(schema["additionalProperties"].as_bool(), Some(false));
        assert_eq!(schema["required"], json!(["action"]));
        let properties = schema["properties"].as_object().expect("properties");
        for field in ["job_id", "schedule_text", "schedule", "message", "enabled"] {
            assert!(properties.contains_key(field), "{field} must be exposed");
        }
        assert!(!properties.contains_key("delete_after_run"));
        assert!(!properties.contains_key("job"));
        assert_eq!(
            schema["$defs"]["schedule"]["additionalProperties"].as_bool(),
            Some(false)
        );
    }

    #[test]
    fn execute_command_schema_hides_budget_compatibility_shape() {
        let canonical_name = resolve_tool_name("execute_command");
        let spec = builtin_tool_specs_with_language("zh-CN")
            .into_iter()
            .find(|spec| spec.name == canonical_name)
            .expect("execute command spec");
        assert!(spec.input_schema["properties"]["content"].is_object());
        assert!(spec.input_schema["properties"]["workdir"].is_object());
        assert!(spec.input_schema["properties"]["yield_time_ms"].is_object());
        assert!(spec.input_schema["properties"]["timeout_s"].is_null());
        assert!(spec.input_schema["properties"]["run_in_background"].is_object());
        assert!(spec.input_schema["properties"]["dry_run"].is_null());
        assert!(spec.input_schema["properties"]["time_budget_ms"].is_null());
        assert!(spec.input_schema["properties"]["output_budget_bytes"].is_null());
        assert!(spec.input_schema["properties"]["max_commands"].is_null());
        assert!(spec.input_schema["properties"]["budget"].is_null());
    }

    #[test]
    fn list_files_schema_prefers_cursor_over_offset_alias() {
        let canonical_name = resolve_tool_name("list_files");
        let spec = builtin_tool_specs_with_language("zh-CN")
            .into_iter()
            .find(|spec| spec.name == canonical_name)
            .expect("list files spec");
        assert!(spec.input_schema["properties"]["path"].is_object());
        assert!(spec.input_schema["properties"]["cursor"].is_object());
        assert!(spec.input_schema["properties"]["limit"].is_object());
        assert!(spec.input_schema["properties"]["offset"].is_null());
        assert!(spec.input_schema["properties"]["top_level_only"].is_object());
        assert!(spec.input_schema["properties"]["folders_first"].is_object());
        assert!(spec.input_schema["properties"]["max_depth"].is_object());
    }

    #[test]
    fn read_file_spec_limit_works_without_offset() {
        for language in ["en-US", "zh-CN"] {
            let spec = builtin_tool_specs_with_language(language)
                .into_iter()
                .find(|spec| spec.name == "读取文件")
                .expect("read_file spec");
            let description = spec.input_schema["properties"]["limit"]["description"]
                .as_str()
                .expect("limit description");
            assert!(
                description.contains("start_line/offset") || description.contains("start_line")
            );
            let list_spec = builtin_tool_specs_with_language(language)
                .into_iter()
                .find(|spec| spec.name == resolve_tool_name("list_files"))
                .expect("list_files spec");
            assert!(list_spec.description.contains("search_content"));
        }
    }

    #[test]
    fn thread_control_schema_exposes_canonical_fields() {
        let spec = builtin_tool_specs_with_language("zh-CN")
            .into_iter()
            .find(|spec| spec.name == "会话线程控制")
            .expect("thread control spec");
        assert!(spec.description.contains("list/info"));
        let variants = spec.input_schema["oneOf"]
            .as_array()
            .expect("action variants");
        assert!(variants
            .iter()
            .all(|variant| variant["additionalProperties"].as_bool() == Some(false)));
        let list = variants
            .iter()
            .find(|variant| variant["properties"]["action"]["const"] == "list")
            .expect("list branch");
        assert!(list["properties"]["session_id"].is_object());
        let create = variants
            .iter()
            .find(|variant| variant["properties"]["action"]["const"] == "create")
            .expect("create branch");
        assert!(create["properties"]["parent_session_id"].is_object());
        assert!(variants
            .iter()
            .all(|variant| variant["properties"]["agentId"].is_null()));
        assert!(variants
            .iter()
            .all(|variant| variant["properties"]["setMain"].is_null()));
    }

    #[test]
    fn browser_provider_exposes_one_strict_action_tool() {
        let specs = builtin_tool_specs_with_language("zh-CN");
        let browser_specs: Vec<_> = specs.iter().filter(|spec| spec.name == "browser").collect();
        assert_eq!(browser_specs.len(), 1);
        let browser = browser_specs[0];
        assert!(browser.input_schema["oneOf"].is_null());
        assert_eq!(
            browser.input_schema["additionalProperties"].as_bool(),
            Some(false)
        );
        assert!(browser.input_schema["properties"]["action"]["enum"].is_array());
        assert!(specs.iter().all(|spec| !spec.name.starts_with("browser_")));
        assert!(specs.iter().all(|spec| spec.name != "浏览器"));
    }

    #[test]
    fn image_tool_description_prefers_retouching_over_regeneration() {
        for language in ["zh-CN", "en-US"] {
            let specs = builtin_tool_specs_with_language(language);
            let image = specs
                .iter()
                .find(|spec| spec.name == "图像生成")
                .expect("image generation spec");
            let property = |name: &str| {
                image.input_schema["properties"][name]["description"]
                    .as_str()
                    .unwrap_or_default()
            };
            let description = image.description.as_str();
            let prompt = property("prompt");
            let input_path = property("input_path");
            let expected: &[(&str, &str)] = if language == "zh-CN" {
                &[
                    (description, "优先使用本工具"),
                    (description, "修图"),
                    (description, "input_path"),
                    (description, "不要传 size"),
                    (description, "配图"),
                    (prompt, "只描述要改动"),
                    (input_path, "编辑模式"),
                    (property("size"), "保持原图尺寸"),
                ]
            } else {
                &[
                    (description, "Prefer this tool"),
                    (description, "retouch"),
                    (description, "input_path"),
                    (description, "do not pass size"),
                    (description, "imagery"),
                    (prompt, "describe only the change"),
                    (input_path, "image-to-image/edit"),
                    (property("size"), "keep the source dimensions"),
                ]
            };
            for (text, needle) in expected {
                assert!(
                    text.contains(needle),
                    "{language}: expected {needle:?} in {text}"
                );
            }
            let read_image = specs
                .iter()
                .find(|spec| spec.name == "读图工具")
                .expect("read image spec");
            assert!(
                read_image.description.contains("input_path"),
                "{}: read_image should point editing back to the image tool",
                language
            );
        }
    }

    #[test]
    fn desktop_control_schema_is_a_flat_action_object() {
        let spec = builtin_tool_specs_with_language("zh-CN")
            .into_iter()
            .find(|spec| spec.name == "桌面控制")
            .expect("desktop control spec");
        let schema = &spec.input_schema;
        assert!(schema["oneOf"].is_null());
        assert_eq!(schema["additionalProperties"], false);
        assert_eq!(schema["required"], json!(["action"]));
        let actions = schema["properties"]["action"]["enum"]
            .as_array()
            .expect("action enum");
        assert!(actions.iter().any(|value| value == "type_text"));
        assert!(actions.iter().any(|value| value == "annotate"));
        let properties = schema["properties"].as_object().expect("properties");
        assert!(properties["text"].is_object());
        assert!(properties["to_bbox"].is_object());
        assert!(properties.get("action").is_some());
    }

    #[test]
    fn local_modes_expose_all_available_builtin_tools_even_with_partial_whitelist() {
        for mode in ["desktop", "cli"] {
            let mut config = Config::default();
            config.server.mode = mode.to_string();
            config.tools.builtin.enabled = vec!["执行命令".to_string()];
            config.tools.browser.enabled = true;
            config.tools.desktop_control.enabled = true;
            config.tools.web.search.enabled = true;
            config.tools.web.search.provider = "firecrawl".to_string();

            let available = collect_available_tool_names(&config, &SkillRegistry::default(), None);
            for spec in builtin_tool_specs_with_language("zh-CN") {
                // Runtime feature gates (web, browser, desktop, multimodal) apply
                // on top of the desktop whitelist bypass; they filter 语音生成 etc.
                // when the matching provider/model is not configured.
                if !super::runtime_builtin_tool_allowed(&config, &spec.name) {
                    continue;
                }
                if crate::services::default_tool_profile::is_desktop_hidden_tool_name(&spec.name) {
                    assert!(
                        !available.contains(&spec.name),
                        "desktop mode should hide system tool {}",
                        spec.name
                    );
                    continue;
                }
                assert!(
                    available.contains(&spec.name),
                    "desktop mode should include builtin tool {}",
                    spec.name
                );
            }
            assert!(available.contains("read_file"));
            assert!(available.contains("update_plan"));
            let catalog =
                collect_enabled_tool_names_for_catalog(&config, &SkillRegistry::default(), None);
            assert_eq!(available, catalog, "{mode}: runtime and catalog must agree");
        }
    }

    #[test]
    fn web_search_is_hidden_by_default_when_disabled() {
        let config = Config::default();
        let available = collect_available_tool_names(&config, &SkillRegistry::default(), None);
        assert!(!available.contains("web_search"));
        assert!(!available.contains("网页搜索"));
    }

    #[test]
    fn catalog_available_tools_hide_runtime_disabled_web_search_by_default() {
        let config = Config::default();
        let available =
            collect_enabled_tool_names_for_catalog(&config, &SkillRegistry::default(), None);
        assert!(!available.contains("web_search"));
        assert!(!available.contains("网页搜索"));
    }

    #[test]
    fn temporarily_hidden_tools_stay_hidden_even_when_enabled() {
        let mut config = Config::default();
        config.server.mode = "api".to_string();
        config.tools.builtin.enabled = vec![
            "网页搜索".to_string(),
            "web_search".to_string(),
            "读取文件".to_string(),
        ];
        config.tools.web.search.enabled = true;
        config.tools.web.search.provider = "firecrawl".to_string();

        let available = collect_available_tool_names(&config, &SkillRegistry::default(), None);
        for hidden in ["网页搜索", "web_search"] {
            assert!(!available.contains(hidden), "{hidden} should stay hidden");
        }
        assert!(available.contains("读取文件"));

        let enabled =
            collect_enabled_tool_names_for_catalog(&config, &SkillRegistry::default(), None);
        for hidden in ["网页搜索", "web_search"] {
            assert!(
                !enabled.contains(hidden),
                "{hidden} should stay hidden in catalog"
            );
        }
    }

    #[cfg(not(feature = "web-fetch"))]
    #[test]
    fn catalog_available_tools_hide_web_fetch_when_feature_is_disabled() {
        let config = Config::default();
        let available =
            collect_enabled_tool_names_for_catalog(&config, &SkillRegistry::default(), None);
        assert!(!available.contains("web_fetch"));
        assert!(!available.contains(super::web_fetch_tool::TOOL_WEB_FETCH));
    }

    #[test]
    fn non_desktop_mode_still_follows_builtin_whitelist() {
        let mut config = Config::default();
        config.server.mode = "api".to_string();
        config.tools.builtin.enabled = vec!["读取文件".to_string()];

        let available = collect_available_tool_names(&config, &SkillRegistry::default(), None);
        assert!(available.contains("读取文件"));
        assert!(available.contains("read_file"));
        assert!(!available.contains("写入文件"));
        assert!(!available.contains("write_file"));
    }

    #[test]
    fn browser_tool_auto_registers_without_builtin_whitelist_entry() {
        let mut config = Config::default();
        config.server.mode = "api".to_string();
        config.browser.enabled = true;
        config.tools.browser.enabled = true;

        let available = collect_available_tool_names(&config, &SkillRegistry::default(), None);
        assert!(available.contains("browser"));
        assert!(!available.contains("browser_navigate"));
        assert!(!available.contains("browser_status"));
        // 「浏览器」是用户侧的聚合条目名，可选、可授权。
        assert!(available.contains("浏览器"));
        assert_eq!(resolve_tool_name("browser"), "browser");
        assert_eq!(resolve_tool_name("内置浏览器"), "browser");
        assert_eq!(resolve_tool_name("playwright"), "browser");
    }

    #[test]
    fn browser_group_entry_expands_into_the_provider_surface_when_selected() {
        let mut config = Config::default();
        config.server.mode = "api".to_string();
        config.browser.enabled = true;
        config.tools.browser.enabled = true;
        let available = collect_available_tool_names(&config, &SkillRegistry::default(), None);

        let selected: HashSet<String> = ["浏览器", "执行命令"]
            .iter()
            .map(|name| name.to_string())
            .collect();
        let expanded = expand_browser_group_selection(selected, &available);
        assert!(
            expanded.contains("browser"),
            "the aggregate entry must grant the browser tool"
        );
        assert!(!expanded.contains("browser_navigate"));
        assert!(expanded.contains("执行命令"));
        assert!(
            !expanded.contains("浏览器"),
            "the aggregate entry is not a callable tool name"
        );
    }

    #[test]
    fn browser_group_entry_grants_nothing_when_the_family_is_unavailable() {
        let config = Config::default();
        let available = collect_available_tool_names(&config, &SkillRegistry::default(), None);
        assert!(
            !available.contains("浏览器"),
            "the aggregate entry only exists together with the browser family"
        );

        let selected: HashSet<String> = ["浏览器", "执行命令"]
            .iter()
            .map(|name| name.to_string())
            .collect();
        let expanded = expand_browser_group_selection(selected, &available);
        assert!(!expanded.contains("浏览器"));
        assert!(
            expanded.iter().all(|name| !name.starts_with("browser_")),
            "disabled browser tools must not be granted: {expanded:?}"
        );
        assert!(expanded.contains("执行命令"));
    }

    #[test]
    fn simple_builtin_schemas_disallow_extra_model_side_fields() {
        let specs = builtin_tool_specs_with_language("zh-CN");

        let schedule_spec = specs
            .iter()
            .find(|spec| spec.name == resolve_tool_name("schedule_task"))
            .expect("schedule task spec");
        let schedule_schema = &schedule_spec.input_schema;
        assert!(schedule_schema["oneOf"].is_null());
        assert_eq!(
            schedule_schema["additionalProperties"].as_bool(),
            Some(false)
        );
        assert_eq!(
            schedule_schema["$defs"]["schedule"]["additionalProperties"].as_bool(),
            Some(false)
        );

        assert!(specs.iter().all(|spec| spec.name != "休眠等待"));

        let memory_spec = specs
            .iter()
            .find(|spec| spec.name == resolve_tool_name("memory_manage"))
            .expect("memory manage spec");
        assert!(memory_spec.description.contains("长期记忆"));
        assert!(memory_spec.description.contains("memory_id"));
        assert!(memory_spec.description.contains("list/search"));
        let memory_schema = &memory_spec.input_schema;
        assert!(memory_schema["oneOf"].is_null());
        assert_eq!(memory_schema["additionalProperties"].as_bool(), Some(false));
        let memory_properties = memory_schema["properties"].as_object().expect("properties");
        for field in [
            "title",
            "content",
            "tag",
            "related_memory_id",
            "memory_time",
        ] {
            assert!(
                memory_properties.contains_key(field),
                "{field} must be exposed"
            );
        }
        assert!(!memory_properties.contains_key("summary"));
        assert!(!memory_properties.contains_key("entities"));

        let execute_spec = specs
            .iter()
            .find(|spec| spec.name == resolve_tool_name("execute_command"))
            .expect("execute command spec");
        assert_eq!(
            execute_spec.input_schema["additionalProperties"].as_bool(),
            Some(false)
        );

        let list_spec = specs
            .iter()
            .find(|spec| spec.name == resolve_tool_name("list_files"))
            .expect("list files spec");
        assert!(list_spec.description.contains("search_content"));
        assert_eq!(
            list_spec.input_schema["additionalProperties"].as_bool(),
            Some(false)
        );

        let search_spec = specs
            .iter()
            .find(|spec| spec.name == resolve_tool_name("search_content"))
            .expect("search content spec");
        assert_eq!(
            search_spec.input_schema["additionalProperties"].as_bool(),
            Some(false)
        );

        let read_spec = specs
            .iter()
            .find(|spec| spec.name == resolve_tool_name("read_file"))
            .expect("read file spec");
        assert_eq!(
            read_spec.input_schema["additionalProperties"].as_bool(),
            Some(false)
        );
        assert!(read_spec.input_schema["properties"]["indentation"].is_null());
        assert!(read_spec.input_schema["properties"]["files"].is_null());
        assert!(read_spec.input_schema["properties"]["dry_run"].is_null());

        let read_image_spec = specs
            .iter()
            .find(|spec| spec.name == super::read_image_tool::TOOL_READ_IMAGE)
            .expect("read image spec");
        assert!(read_image_spec.description.contains("本地图片"));
        assert!(read_image_spec.input_schema["properties"]["path"].is_object());
        assert!(read_image_spec.input_schema["properties"]["frame_rate"].is_object());
        assert!(read_image_spec.input_schema["properties"]["frame_step"].is_object());
        assert!(read_image_spec.input_schema["properties"]["prompt"].is_null());
        assert_eq!(
            read_image_spec.input_schema["additionalProperties"].as_bool(),
            Some(false)
        );

        let skill_spec = specs
            .iter()
            .find(|spec| spec.name == resolve_tool_name("skill_call"))
            .expect("skill call spec");
        assert!(skill_spec.description.contains("SKILL.md"));
        assert_eq!(
            skill_spec.input_schema["additionalProperties"].as_bool(),
            Some(false)
        );

        let write_spec = specs
            .iter()
            .find(|spec| spec.name == resolve_tool_name("write_file"))
            .expect("write file spec");
        assert!(write_spec.description.contains("已存在文件会被覆盖"));
        assert_eq!(
            write_spec.input_schema["additionalProperties"].as_bool(),
            Some(false)
        );

        // 「应用补丁」已并入「文本编辑」：patch 输入作为可选兼容参数保留。
        let edit_spec = specs
            .iter()
            .find(|spec| spec.name == "文本编辑")
            .expect("edit spec (merged from apply_patch)");
        let patch_input_description = edit_spec.input_schema["properties"]["input"]["description"]
            .as_str()
            .unwrap_or("");
        assert!(patch_input_description.contains("*** Begin Patch"));
        assert!(patch_input_description.contains("*** End Patch"));
        assert!(patch_input_description.contains("dry_run"));
        assert!(patch_input_description.contains("read_file"));
        assert_eq!(
            edit_spec.input_schema["additionalProperties"].as_bool(),
            Some(false)
        );
    }

    #[test]
    fn read_image_schema_exposes_no_prompt_parameter() {
        let spec = builtin_tool_specs_with_language("zh-CN")
            .into_iter()
            .find(|spec| spec.name == super::read_image_tool::TOOL_READ_IMAGE)
            .expect("read image spec");

        assert!(spec.description.contains("本地图片"));
        assert!(spec.input_schema["properties"]["path"].is_object());
        assert!(spec.input_schema["properties"]["crop"].is_object());
        assert!(spec.input_schema["properties"]["crop_xyxy"].is_object());
        assert!(spec.input_schema["properties"]["frame_rate"].is_object());
        assert!(spec.input_schema["properties"]["frame_step"].is_object());
        assert!(spec.input_schema["properties"]["prompt"].is_null());
        assert_eq!(spec.input_schema["required"][0], "path");
        assert_eq!(
            spec.input_schema["additionalProperties"].as_bool(),
            Some(false)
        );
    }

    #[test]
    fn desktop_plan_schema_uses_the_effective_configured_step_limit() {
        let mut config = Config::default();
        config.tools.automation.max_plan_steps = 7;
        let skills = crate::skills::SkillRegistry::default();
        let allowed = [super::desktop_automation::TOOL_DESKTOP_PLAN.to_string()]
            .into_iter()
            .collect();
        let specs =
            collect_prompt_tool_specs_with_language(&config, &skills, &allowed, None, "en-US");
        assert_eq!(specs.len(), 1);
        assert_eq!(specs[0].input_schema["properties"]["steps"]["maxItems"], 7);
    }
}
#[test]
fn command_prompt_keeps_the_shell_after_compaction() {
    let mut config = Config::default();
    let skills = crate::skills::SkillRegistry::default();
    let allowed = ["执行命令".to_string()].into_iter().collect();
    for (mode, shell_note) in [
        ("desktop", exec_shell_description().0),
        ("server", "Commands run in the sandbox shell."),
    ] {
        config.server.mode = mode.to_string();
        for locale in ["en-US", "zh-CN"] {
            let specs =
                collect_prompt_tool_specs_with_language(&config, &skills, &allowed, None, locale);
            let spec = crate::tools::prompt_tool_spec(&specs[0]);
            assert!(spec.description.starts_with(shell_note), "{spec:?}");
            assert!(spec.description.contains("command_session_id"));
            assert!(spec.description.chars().count() <= 420);
            assert!(spec.input_schema["properties"]["content"].is_object());
            assert!(spec.input_schema["properties"]["dry_run"].is_null());
        }
    }
}
