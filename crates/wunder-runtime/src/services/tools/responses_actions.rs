use super::{memory_manager_tool, prompt_surface, schedule_task_tool, subagent_control};
use crate::schemas::ToolSpec;
use crate::services::browser::providers::browser_action_allowed_fields;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ActionBinding {
    pub(crate) fixed: Option<(String, String)>,
    pub(crate) fields: Vec<String>,
    pub(crate) required: Vec<String>,
}

impl ActionBinding {
    pub(crate) fn bind(&self, arguments: &mut Value) -> Result<(), String> {
        let object = arguments
            .as_object_mut()
            .ok_or_else(|| "Arguments must be a JSON object.".to_string())?;
        if let Some(key) = object.keys().find(|key| !self.fields.contains(key)) {
            return Err(format!(
                "Unexpected argument '{key}'. Use only the fields in this function's schema."
            ));
        }
        if let Some(key) = self
            .required
            .iter()
            .find(|key| object.get(*key).is_none_or(Value::is_null))
        {
            return Err(format!("Missing required argument '{key}'."));
        }
        if let Some((key, value)) = &self.fixed {
            object.insert(key.clone(), Value::String(value.clone()));
        }
        Ok(())
    }
}

pub(crate) struct ActionFunction {
    pub(crate) name: String,
    pub(crate) description: &'static str,
    pub(crate) parameters: Value,
    pub(crate) binding: ActionBinding,
}

pub(crate) fn project(
    spec: &ToolSpec,
    full_spec: &ToolSpec,
    runtime_name: &str,
) -> Option<Vec<ActionFunction>> {
    let (prefix, contract): (&str, fn(&str) -> Option<&'static [&'static str]>) = match runtime_name
    {
        "browser" => ("browser", browser_action_allowed_fields),
        "记忆管理" => ("memory", |action| {
            Some(memory_manager_tool::action_fields(action))
        }),
        "定时任务" => ("schedule", schedule_task_tool::action_fields),
        "子智能体控制" => ("subagent", |action| {
            Some(subagent_control::action_fields(action))
        }),
        "技能调用" => return skill_functions(&full_spec.input_schema),
        "文本编辑" => return edit_functions(&spec.input_schema),
        _ => return None,
    };
    let schema = &spec.input_schema;
    let actions = schema.pointer("/properties/action/enum")?.as_array()?;
    actions
        .iter()
        .map(|action| {
            let action = action.as_str()?;
            let (description, required) = action_help(prefix, action)?;
            make_function(
                schema,
                format!("{prefix}_{action}"),
                description,
                contract(action)?,
                required,
                Some(("action", action)),
            )
        })
        .collect()
}

fn make_function(
    schema: &Value,
    name: String,
    description: &'static str,
    fields: &[&str],
    required: &[&str],
    fixed: Option<(&str, &str)>,
) -> Option<ActionFunction> {
    let original = schema.get("properties")?.as_object()?;
    let properties: Map<String, Value> = fields
        .iter()
        .filter(|field| fixed.is_none_or(|(key, _)| **field != key))
        .filter_map(|field| Some((field.to_string(), original.get(*field)?.clone())))
        .collect();
    if !required.iter().all(|field| properties.contains_key(*field)) {
        return None;
    }
    let binding = ActionBinding {
        fields: properties.keys().cloned().collect(),
        required: required.iter().map(|field| field.to_string()).collect(),
        fixed: fixed.map(|(key, value)| (key.to_string(), value.to_string())),
    };
    let mut parameters = json!({"type":"object", "properties":properties,
        "required":required, "additionalProperties":false});
    if let Some(defs) = schema.get("$defs") {
        parameters["$defs"] = defs.clone();
    }
    prompt_surface::tidy_schema(&mut parameters);
    Some(ActionFunction {
        name,
        description,
        parameters,
        binding,
    })
}

fn action_help(prefix: &str, action: &str) -> Option<(&'static str, &'static [&'static str])> {
    Some(match (prefix, action) {
        ("browser", "navigate") => ("Navigate to a URL or preview a workspace file using path (relative or absolute inside the workspace). Inspect next with browser_observe_refs.", &[]),
        ("browser", "back") => ("Go back in the current browser tab.", &[]),
        ("browser", "tabs_list") => ("List browser tabs and their target IDs.", &[]),
        ("browser", "tabs_new") => ("Open a browser tab, optionally at a URL.", &[]),
        ("browser", "tabs_select") => ("Activate a tab by target_id or zero-based index.", &[]),
        ("browser", "tabs_close") => ("Close a tab by target_id or zero-based index.", &[]),
        ("browser", "observe_refs") => ("Inspect interactive elements and obtain refs. Re-observe after changing the page.", &[]),
        ("browser", "observe_text") => ("Read visible page text; pass the returned cursor for the next page.", &[]),
        ("browser", "screenshot") => ("Capture the current browser view; optionally save it to path.", &[]),
        ("browser", "click") => ("Click a single element by ref, selector, or visible text.", &[]),
        ("browser", "type") => ("Replace text in an element selected by ref or selector.", &["text"]),
        ("browser", "hover") => ("Hover one element by ref, selector, or visible text.", &[]),
        ("browser", "select") => ("Select an option by value in an element selected by ref or selector.", &["value"]),
        ("browser", "drag") => ("Drag between two elements or two coordinate pairs.", &[]),
        ("browser", "scroll") => ("Scroll the browser by delta_x or delta_y pixels.", &[]),
        ("browser", "press") => ("Press a key in the current tab or on an element.", &["key"]),
        ("browser", "wait") => ("Wait for a browser condition or a bounded duration.", &[]),
        ("browser", "console") => ("Read browser console messages.", &[]),
        ("browser", "resize") => ("Set the browser viewport size in pixels.", &["width", "height"]),
        ("browser", "file_upload") => ("Provide workspace files (relative or absolute inside the workspace) to a browser file input.", &["files"]),
        ("browser", "dialog") => ("Answer a page dialog: accept=true confirms it, false dismisses it. With no dialog open the answer is armed for the next one (a dialog blocks the renderer, so arm before the action that opens it).", &["accept"]),
        ("browser", "network") => ("Inspect recent browser network activity.", &[]),
        ("memory", "list") => ("List long-term memory indexes without loading their full content.", &[]),
        ("memory", "search") => ("Search long-term memory indexes; use memory_get for complete content.", &["query"]),
        ("memory", "get") => ("Read one long-term memory by ID.", &["memory_id"]),
        ("memory", "add") => ("Save a durable memory; title is the index label.", &["content"]),
        ("memory", "update") => ("Replace the content of a saved memory.", &["memory_id", "content"]),
        ("memory", "remove") => ("Remove one saved memory by ID.", &["memory_id"]),
        ("schedule", "list") => ("List scheduled jobs.", &[]),
        ("schedule", "add") => ("Schedule a message using natural-language or cron schedule_text. Use the returned job.job_id for later actions. session=main uses the bound thread; isolated uses a child thread.", &["message", "schedule_text"]),
        ("schedule", "update") => ("Update only the supplied fields of an existing job.", &["job_id"]),
        ("schedule", "remove") => ("Remove a scheduled job.", &["job_id"]),
        ("schedule", "enable") => ("Enable a scheduled job.", &["job_id"]),
        ("schedule", "disable") => ("Disable a scheduled job.", &["job_id"]),
        ("schedule", "run") => ("Queue an existing job to run once now; queued is not completed.", &["job_id"]),
        ("subagent", "list") => ("List child agents in the task tree.", &[]),
        ("subagent", "history") => ("Read recent messages from a child session.", &["session_id"]),
        ("subagent", "send") => ("Send a message to an existing child by session_id or run_id.", &["message"]),
        ("subagent", "report") => ("Report a result to the parent agent.", &["message"]),
        ("subagent", "spawn") => ("Start a child agent with a self-contained task and a short session_name that becomes the child's title in lists. Background by default; continue or end the turn and wait for completion notification.", &["task"]),
        ("subagent", "status") => ("Inspect a child agent by session_id or run_id.", &[]),
        ("subagent", "wait") => ("Wait for a child only when its result blocks this turn. Do not poll background agents.", &[]),
        ("subagent", "close") => ("Close an existing child agent by session_id or run_id.", &[]),
        _ => return None,
    })
}

fn skill_functions(schema: &Value) -> Option<Vec<ActionFunction>> {
    [
        ("skill_call", "Load a mounted skill by name before using other tools for matching work. Returns SKILL.md and its resource index. For next_cursor use skill_read_next; for index_next_cursor use skill_index_next.", &["name", "line_limit"][..], &["name"][..], "load"),
        ("skill_read", "Read a bounded skill resource; path defaults to SKILL.md, start_line is 1-based.", &["name", "path", "start_line", "line_limit"], &["name"], "read"),
        ("skill_read_next", "Read the next page using a cursor returned by a skill. Do not invent a cursor.", &["name", "cursor", "line_limit"], &["name", "cursor"], "read"),
        ("skill_index_next", "Continue a truncated skill resource index. Use index_next_cursor from skill_call or next_cursor from skill_index_next as manifest_cursor. Do not use a resource body cursor here.", &["name", "manifest_cursor"], &["name", "manifest_cursor"], "manifest"),
    ].into_iter().map(|(name, description, fields, required, action)| {
        make_function(schema, name.into(), description, fields, required, Some(("action", action)))
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subagent_spawn_action_exposes_the_session_name() {
        let specs = super::super::builtin_tool_specs_with_language("en-US");
        let canonical = super::super::resolve_tool_name("subagent_control");
        let spec = specs
            .iter()
            .find(|spec| spec.name == canonical)
            .expect("subagent spec");
        let projected =
            project(&prompt_surface::prompt_tool_spec(spec), spec, &canonical).expect("split");
        let spawn = projected
            .iter()
            .find(|function| function.name == "subagent_spawn")
            .expect("spawn action");
        // 拆开的 action 也必须能命名子线程，否则模型只能传任务。
        assert!(spawn.parameters["properties"].get("session_name").is_some());
        assert!(spawn.description.contains("session_name"));
        assert!(!spawn.binding.required.contains(&"session_name".to_string()));
    }

    #[test]
    fn responses_actions_follow_compact_catalog_without_mixing_fields() {
        let mut specs = super::super::builtin_tool_specs_with_language("en-US");
        specs.extend(crate::browser::providers::playwright::playwright_tool_specs());
        let fixtures = [
            (
                "browser",
                "browser_tabs_list",
                json!({}),
                json!({"action":"tabs_list"}),
                "accept",
            ),
            (
                "memory_manager",
                "memory_list",
                json!({"limit":1}),
                json!({"action":"list","limit":1}),
                "content",
            ),
            (
                "schedule_task",
                "schedule_list",
                json!({}),
                json!({"action":"list"}),
                "enabled",
            ),
            (
                "schedule_task",
                "schedule_add",
                json!({"message":"fixture","schedule_text":"every 5 minutes"}),
                json!({"action":"add","message":"fixture","schedule_text":"every 5 minutes"}),
                "job_id",
            ),
            (
                "subagent_control",
                "subagent_list",
                json!({}),
                json!({"action":"list"}),
                "cascade",
            ),
            (
                "skill_call",
                "skill_read_next",
                json!({"name":"fixture","cursor":"opaque"}),
                json!({"action":"read","name":"fixture","cursor":"opaque"}),
                "start_line",
            ),
            (
                "skill_call",
                "skill_index_next",
                json!({"name":"fixture","manifest_cursor":"opaque"}),
                json!({"action":"manifest","name":"fixture","manifest_cursor":"opaque"}),
                "cursor",
            ),
            (
                "edit",
                "edit_view",
                json!({"file_path":"fixture.txt"}),
                json!({"command":"view","file_path":"fixture.txt"}),
                "edits",
            ),
        ];
        for (family, name, args, expected, unrelated) in fixtures {
            let canonical = super::super::resolve_tool_name(family);
            let spec = specs.iter().find(|spec| spec.name == canonical).unwrap();
            let projected = project(&prompt_surface::prompt_tool_spec(spec), spec, &canonical)
                .unwrap_or_else(|| panic!("could not split {family}"));
            let function = projected
                .iter()
                .find(|function| function.name == name)
                .unwrap();
            assert_eq!(function.parameters["additionalProperties"], false);
            assert!(function.parameters["properties"].get(unrelated).is_none());
            let mut bad_args = args.clone();
            bad_args[unrelated] = json!(false);
            let original = bad_args.clone();
            assert!(function.binding.bind(&mut bad_args).is_err());
            assert_eq!(bad_args, original);
            let mut bound = args;
            function.binding.bind(&mut bound).unwrap();
            assert_eq!(bound, expected);
        }
    }

    #[test]
    fn responses_actions_cannot_override_a_fixed_action_or_omit_required_fields() {
        let binding = ActionBinding {
            fixed: Some(("action".into(), "get".into())),
            fields: vec!["memory_id".into()],
            required: vec!["memory_id".into()],
        };
        assert!(binding
            .bind(&mut json!({"action":"remove", "memory_id":"fixture"}))
            .is_err());
        assert!(binding.bind(&mut json!({})).is_err());
    }
}

fn edit_functions(schema: &Value) -> Option<Vec<ActionFunction>> {
    [
        ("edit", "Replace literal text in a UTF-8 file. The old string must be unique unless replace_all is true.", &["old_string", "new_string", "replace_all", "dry_run"][..], &["old_string", "new_string"][..], None),
        ("edit_batch", "Apply a sequence of literal replacements to one file.", &["edits", "on_miss", "dry_run"], &["edits"], None),
        ("edit_lines", "Replace a 1-based inclusive range of lines with new_string.", &["start_line", "end_line", "new_string", "anchor", "dry_run"], &["start_line", "end_line", "new_string"], None),
        ("edit_view", "View a file or directory. For a file, omit view_range to read from the start, or use a 1-based inclusive range with end at an existing line or -1 for EOF.", &["view_range"], &[], Some("view")),
        ("edit_create", "Create a UTF-8 file with file_text.", &["file_text", "dry_run"], &["file_text"], Some("create")),
        ("edit_insert", "Insert new_string after insert_line; use 0 for the beginning.", &["insert_line", "new_string", "dry_run"], &["insert_line", "new_string"], Some("insert")),
        ("edit_undo", "Undo the last recorded edit to a file. dry_run previews the change.", &["dry_run"], &[], Some("undo_edit")),
        ("edit_redo", "Redo the last undone edit to a file. dry_run previews the change.", &["dry_run"], &[], Some("redo")),
    ].into_iter().map(|(name, description, fields, required, command)| {
        let fields: Vec<_> = std::iter::once("file_path").chain(fields.iter().copied()).collect();
        let required: Vec<_> = std::iter::once("file_path").chain(required.iter().copied()).collect();
        make_function(schema, name.into(), description, &fields, &required, command.map(|command| ("command", command)))
    }).collect()
}
