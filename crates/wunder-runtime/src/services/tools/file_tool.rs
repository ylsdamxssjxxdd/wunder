use super::line_diff::{
    changed_lines, diff_added_file, diff_replaced, diff_source_too_large, insert_diff_fields,
    render_write_diff,
    LineDiff, DIFF_UNAVAILABLE_BINARY, DIFF_UNAVAILABLE_OVERSIZE, DIFF_UNAVAILABLE_UNREADABLE,
    MAX_DIFF_SOURCE_BYTES,
};
use super::{
    build_model_tool_success, build_model_tool_success_with_hint, collect_allow_roots,
    collect_read_roots,
    command_options::parse_dry_run,
    execute_in_sandbox, read_file_guard, read_image_tool, read_indentation, read_outline,
    read_receipts, recover_tool_args_value, resolve_tool_path, roots_allow_any_path,
    tool_error::{build_failed_tool_result, history_placeholder_failure, ToolErrorMeta},
    touch_lsp_file, ToolContext, DEFAULT_LIST_DEPTH, DEFAULT_LIST_PAGE_LIMIT,
    DEFAULT_READ_OUTPUT_BUDGET_BYTES, DEFAULT_START_LINE_WINDOW, MAX_LIST_ITEMS, MAX_RANGE_SPAN,
    MAX_READ_BUDGET_FILES, MAX_READ_BYTES, MAX_READ_LINES, MAX_READ_OUTPUT_BUDGET_BYTES,
    MAX_READ_TIME_BUDGET_MS, MIN_READ_OUTPUT_BUDGET_BYTES,
};
use super::{file_history, write_guard, write_receipt};
use crate::core::atomic_write::atomic_write_text;
use crate::core::blocking;
use crate::i18n;
use crate::path_utils::{is_within_root, normalize_path_for_compare, normalize_target_path};
use crate::services::tool_result_store;
use crate::workspace::WorkspaceManager;
use anyhow::{anyhow, Result};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

mod file_tool_large;

const MAX_PATTERN_MATCHES: usize = 16;

/// 新文件写入后回显全文的上限：超过这个体积只给 diff/回执，避免一次写入
/// 把上下文塞满；16 KB 足以覆盖绝大多数手写脚本与单页 SVG。
const MAX_ECHO_CONTENT_BYTES: usize = 16 * 1024;

pub(crate) async fn list_files(context: &ToolContext<'_>, args: &Value) -> Result<Value> {
    if let Some(result) = execute_in_sandbox(context, "列出文件", args).await {
        return Ok(result);
    }
    let raw_path = args
        .get("path")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .unwrap_or(".");
    let max_depth = args
        .get("max_depth")
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_LIST_DEPTH as u64) as usize;
    let top_level_only = args
        .get("top_level_only")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let folders_first = args
        .get("folders_first")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let pagination = match parse_list_files_pagination(args) {
        Ok(value) => value,
        Err(err) => {
            return Ok(build_failed_tool_result(
                err.to_string(),
                json!({}),
                ToolErrorMeta::new(
                    "TOOL_LIST_INVALID_ARGS",
                    Some(
                        "Use cursor/offset as non-negative integers and limit within 1..500."
                            .to_string(),
                    ),
                    false,
                    None,
                ),
                false,
            ));
        }
    };
    let exclude_patterns = match super::fs_walk::parse_exclude_patterns(args) {
        Ok(patterns) => patterns,
        Err(message) => {
            return Ok(build_failed_tool_result(
                message,
                json!({}),
                ToolErrorMeta::new(
                    "TOOL_LIST_INVALID_ARGS",
                    Some(
                        "exclude 接受 glob 字符串或字符串数组，例如 \"dist\" 或 [\"dist\", \"vendor\"]。"
                            .to_string(),
                    ),
                    false,
                    None,
                ),
                false,
            ));
        }
    };
    let include_ignored = super::fs_walk::parse_include_ignored(args);
    let workspace = context.workspace.clone();
    let user_id = context.workspace_id.to_string();
    let extra_roots = collect_read_roots(context);
    let path = raw_path.to_string();
    blocking::run_fs("tools.file.list", move || {
        list_files_inner(
            workspace.as_ref(),
            &user_id,
            &path,
            &extra_roots,
            max_depth,
            top_level_only,
            folders_first,
            pagination.start,
            pagination.limit,
            &exclude_patterns,
            include_ignored,
        )
    })
    .await
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ListFilesPagination {
    pub(crate) start: usize,
    pub(crate) limit: usize,
}

pub(crate) fn parse_list_files_pagination(args: &Value) -> Result<ListFilesPagination> {
    let start = if let Some(cursor) = args.get("cursor") {
        parse_list_cursor_value(cursor)?
    } else if let Some(offset) = args.get("offset") {
        parse_list_offset_value(offset)?
    } else {
        0
    };
    let limit = if let Some(limit) = args.get("limit") {
        parse_list_limit_value(limit)?
    } else {
        DEFAULT_LIST_PAGE_LIMIT
    };
    Ok(ListFilesPagination {
        start,
        limit: limit.clamp(1, MAX_LIST_ITEMS),
    })
}

fn parse_list_cursor_value(value: &Value) -> Result<usize> {
    match value {
        Value::String(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return Ok(0);
            }
            trimmed
                .parse::<usize>()
                .map_err(|_| anyhow!("cursor must be a non-negative integer string"))
        }
        Value::Number(number) => number
            .as_u64()
            .map(|raw| raw as usize)
            .ok_or_else(|| anyhow!("cursor must be a non-negative integer string")),
        Value::Null => Ok(0),
        _ => Err(anyhow!("cursor must be a non-negative integer string")),
    }
}

fn parse_list_offset_value(value: &Value) -> Result<usize> {
    match value {
        Value::Number(number) => number
            .as_u64()
            .map(|raw| raw as usize)
            .ok_or_else(|| anyhow!("offset must be a non-negative integer")),
        Value::String(text) => text
            .trim()
            .parse::<usize>()
            .map_err(|_| anyhow!("offset must be a non-negative integer")),
        Value::Null => Ok(0),
        _ => Err(anyhow!("offset must be a non-negative integer")),
    }
}

fn parse_list_limit_value(value: &Value) -> Result<usize> {
    let parsed = match value {
        Value::Number(number) => number
            .as_u64()
            .map(|raw| raw as usize)
            .ok_or_else(|| anyhow!("limit must be a positive integer"))?,
        Value::String(text) => text
            .trim()
            .parse::<usize>()
            .map_err(|_| anyhow!("limit must be a positive integer"))?,
        Value::Null => DEFAULT_LIST_PAGE_LIMIT,
        _ => return Err(anyhow!("limit must be a positive integer")),
    };
    Ok(parsed.max(1).min(MAX_LIST_ITEMS))
}

pub(crate) fn list_files_inner(
    workspace: &WorkspaceManager,
    user_id: &str,
    path: &str,
    extra_roots: &[PathBuf],
    max_depth: usize,
    top_level_only: bool,
    folders_first: bool,
    page_start: usize,
    page_limit: usize,
    exclude_patterns: &[String],
    include_ignored: bool,
) -> Result<Value> {
    let root = resolve_tool_path(workspace, user_id, path, extra_roots)?;
    if !root.exists() {
        return Ok(build_failed_tool_result(
            i18n::prompt_t("tool.list.path_not_found"),
            json!({ "path": path }),
            ToolErrorMeta::new(
                "TOOL_LIST_PATH_NOT_FOUND",
                Some(
                    "Use a directory path that exists under the current workspace or allowed roots."
                        .to_string(),
                ),
                false,
                None,
            ),
            false,
        ));
    }
    let walk_depth = if top_level_only {
        1
    } else {
        max_depth.saturating_add(1)
    };
    // Directory-first ordering needs to see beyond a single page, but the walk
    // must stay bounded on very large trees.
    let scan_cap = page_start
        .saturating_add(page_limit)
        .saturating_add(MAX_LIST_ITEMS)
        .min(MAX_LIST_ITEMS.saturating_mul(4))
        // Deep pagination must always be able to advance: never let the
        // look-ahead cap fall below the end of the requested page.
        .max(page_start.saturating_add(page_limit).saturating_add(1));
    let exclude = match super::fs_walk::ExcludeFilter::new(exclude_patterns) {
        Ok(filter) => filter.map(std::sync::Arc::new),
        Err(message) => {
            return Ok(build_failed_tool_result(
                message,
                json!({ "exclude": exclude_patterns }),
                ToolErrorMeta::new(
                    "TOOL_LIST_INVALID_ARGS",
                    Some(
                        "exclude 接受 glob 字符串或字符串数组，例如 \"dist\" 或 [\"dist\", \"vendor\"]。"
                            .to_string(),
                    ),
                    false,
                    None,
                ),
                false,
            ));
        }
    };
    let mut entries: Vec<(String, bool)> = Vec::new();
    let mut scan_limited = false;
    let unrestricted_paths = roots_allow_any_path(extra_roots);
    let _ = unrestricted_paths;
    let mut builder = super::fs_walk::walk_builder(&root, include_ignored);
    builder.max_depth(Some(walk_depth));
    {
        let exclude = exclude.clone();
        let root_ref = root.clone();
        builder.filter_entry(move |entry| {
            if entry.depth() == 0 {
                return true;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if let Some(exclude) = exclude.as_deref() {
                let rel = entry.path().strip_prefix(&root_ref).unwrap_or(entry.path());
                let rel_path = rel.to_string_lossy().replace('\\', "/");
                if exclude.is_match(&rel_path, &name) {
                    return false;
                }
            }
            if !entry.file_type().is_some_and(|kind| kind.is_dir()) {
                return true;
            }
            !super::fs_walk::prunes_dir(&name, include_ignored)
        });
    }
    for entry in builder.build().filter_map(|item| item.ok()) {
        if entry.depth() == 0 {
            continue;
        }
        if entries.len() >= scan_cap {
            scan_limited = true;
            break;
        }
        let rel = entry.path().strip_prefix(&root).unwrap_or(entry.path());
        let is_dir = entry.file_type().is_some_and(|kind| kind.is_dir());
        let mut display = rel.to_string_lossy().replace('\\', "/");
        if is_dir {
            display.push('/');
        }
        entries.push((display, is_dir));
    }
    let dir_count = entries.iter().filter(|(_, is_dir)| *is_dir).count();
    let file_count = entries.len().saturating_sub(dir_count);
    if folders_first {
        // Stable: directories first, original walk order preserved in each group.
        entries.sort_by_key(|(_, is_dir)| !*is_dir);
    }
    let total_collected = entries.len();
    let items: Vec<String> = entries
        .into_iter()
        .skip(page_start)
        .take(page_limit)
        .map(|(display, _)| display)
        .collect();
    let returned = items.len();
    let next_offset = page_start.saturating_add(returned);
    let has_more = next_offset < total_collected || scan_limited;
    let next_cursor = has_more.then(|| next_offset.to_string());
    let resolved_path = root.to_string_lossy().to_string();
    Ok(build_model_tool_success_with_hint(
        "list_files",
        "completed",
        format!("Listed {returned} entries from {path}."),
        json!({
            "path": path,
            "resolved_path": resolved_path,
            "items": items,
            "offset": page_start,
            "limit": page_limit,
            "returned": returned,
            "has_more": has_more,
            "next_offset": has_more.then_some(next_offset),
            "next_cursor": next_cursor,
            "max_depth": max_depth,
            "effective_depth": walk_depth.saturating_sub(1),
            "top_level_only": top_level_only,
            "folders_first": folders_first,
            "dir_count": dir_count,
            "file_count": file_count,
            "scan_limited": scan_limited,
            "exclude": exclude_patterns,
            "include_ignored": include_ignored,
        }),
        has_more.then(|| {
            if top_level_only {
                "More entries are available. Reuse next_cursor to continue listing the same directory."
                    .to_string()
            } else {
                "More entries are available. Directories are listed first; pass top_level_only=true to get only direct children in one call, or reuse next_cursor to continue."
                    .to_string()
            }
        }),
    ))
}

#[derive(Clone, Debug)]
pub(crate) struct ReadFileSpec {
    pub(crate) path: String,
    pub(crate) requested_ranges: Vec<(usize, usize)>,
    pub(crate) ranges: Vec<(usize, usize)>,
    pub(crate) used_default_range: bool,
    pub(crate) mode: ReadFileMode,
    pub(crate) indentation: read_indentation::IndentationReadOptions,
    pub(crate) pattern: Option<String>,
    pub(crate) pattern_literal: bool,
    pub(crate) pattern_case_sensitive: bool,
    pub(crate) context_lines: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ReadFileMode {
    Slice,
    Indentation,
    Outline,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ReadBudget {
    pub(crate) time_budget_ms: Option<u64>,
    pub(crate) output_budget_bytes: Option<usize>,
    pub(crate) max_files: Option<usize>,
}

impl Default for ReadBudget {
    fn default() -> Self {
        Self {
            time_budget_ms: None,
            output_budget_bytes: Some(DEFAULT_READ_OUTPUT_BUDGET_BYTES),
            max_files: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ReadFailureKind {
    PathInvalid,
    NotFound,
    Binary,
}

#[derive(Clone, Debug)]
struct ReadFailure {
    kind: ReadFailureKind,
}

#[derive(Clone, Debug)]
pub(crate) struct ReadSpecParseError {
    pub(crate) code: &'static str,
    pub(crate) message: String,
    pub(crate) hint: Option<String>,
    pub(crate) data: Value,
}

impl ReadBudget {
    fn to_json(self) -> Value {
        json!({
            "time_budget_ms": self.time_budget_ms,
            "output_budget_bytes": self.output_budget_bytes,
            "max_files": self.max_files,
        })
    }
}

/// 一次读取调用的回执范围。空 session（基准脚本、裸函数测试）时不启用：
/// 回执只对「同一线程、同一上下文」有意义。
pub(crate) struct ReadReceiptScope {
    session_id: String,
    clock: Option<read_receipts::ReadClock>,
    fresh: bool,
}

impl ReadReceiptScope {
    pub(crate) fn new(
        session_id: &str,
        clock: Option<read_receipts::ReadClock>,
        fresh: bool,
    ) -> Self {
        Self {
            session_id: session_id.to_string(),
            clock,
            fresh,
        }
    }

    fn enabled(&self) -> bool {
        !self.session_id.is_empty() && self.clock.is_some()
    }

    /// `fresh=true` 是显式的重取要求：正文照常返回，但仍刷新回执。
    fn reuses_body(&self) -> bool {
        self.enabled() && !self.fresh
    }
}

/// 待落库的回执。正文可能被多文件共享的输出预算再次截断，所以只在确认
/// 整段结果完整发出后才登记。
struct PendingReceipt {
    path_key: String,
    digest: [u8; 16],
    body_bytes: usize,
}

impl ReadSpecParseError {
    fn invalid_args(message: String) -> Self {
        Self {
            code: "TOOL_READ_INVALID_ARGS",
            message,
            hint: Some("请检查 files/path/line_ranges/mode/budget 参数格式。".to_string()),
            data: json!({}),
        }
    }

    fn reversed_range(start: usize, end: usize) -> Self {
        let params = HashMap::from([
            ("start".to_string(), start.to_string()),
            ("end".to_string(), end.to_string()),
        ]);
        Self {
            code: "TOOL_READ_INVALID_RANGE",
            message: i18n::prompt_t_with_params("tool.read.invalid_reversed_range", &params),
            hint: Some(i18n::prompt_t("tool.read.invalid_reversed_range_hint")),
            data: json!({
                "kind": "reversed_line_range",
                "start_line": start,
                "end_line": end,
            }),
        }
    }

    fn too_many_files(count: usize, max: usize) -> Self {
        let params = HashMap::from([
            ("count".to_string(), count.to_string()),
            ("max".to_string(), max.to_string()),
        ]);
        Self {
            code: "TOOL_READ_TOO_MANY_FILES",
            message: i18n::prompt_t_with_params("tool.read.too_many_files", &params),
            hint: Some(i18n::prompt_t("tool.read.too_many_files_hint")),
            data: json!({
                "kind": "too_many_files",
                "count": count,
                "max_files": max,
            }),
        }
    }
}

pub(crate) fn parse_read_file_specs(
    args: &Value,
) -> std::result::Result<Vec<ReadFileSpec>, ReadSpecParseError> {
    let mut specs = Vec::new();

    if let Some(files) = args.get("files").and_then(Value::as_array) {
        if files.len() > MAX_READ_BUDGET_FILES {
            return Err(ReadSpecParseError::too_many_files(
                files.len(),
                MAX_READ_BUDGET_FILES,
            ));
        }
        for file in files {
            let Some(obj) = file.as_object() else {
                continue;
            };
            if let Some(spec) = parse_read_file_spec_object(obj)? {
                specs.push(spec);
            }
        }
    }

    if specs.is_empty() {
        if let Some(obj) = args.as_object() {
            if let Some(spec) = parse_read_file_spec_object(obj)? {
                specs.push(spec);
            }
        } else if let Some(path) = args
            .as_str()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            specs.push(ReadFileSpec {
                path: path.to_string(),
                requested_ranges: vec![(1, MAX_READ_LINES)],
                ranges: vec![(1, MAX_READ_LINES)],
                used_default_range: true,
                mode: ReadFileMode::Slice,
                indentation: read_indentation::IndentationReadOptions::default(),
                pattern: None,
                pattern_literal: false,
                pattern_case_sensitive: false,
                context_lines: 3,
            });
        }
    }

    if specs.is_empty() {
        return Err(ReadSpecParseError::invalid_args(i18n::prompt_t(
            "tool.read.no_path",
        )));
    }
    Ok(coalesce_read_specs(specs))
}

fn parse_read_file_spec_object(
    obj: &serde_json::Map<String, Value>,
) -> std::result::Result<Option<ReadFileSpec>, ReadSpecParseError> {
    let path = normalize_read_path_hint(
        obj.get("path")
            .or_else(|| obj.get("file_path"))
            .or_else(|| obj.get("file"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string(),
    );
    if path.is_empty() {
        return Ok(None);
    }

    let mut requested_ranges = Vec::new();
    let mut ranges = Vec::new();
    if let Some(Value::Array(items)) = obj.get("line_ranges") {
        for item in items {
            let Some(pair) = item.as_array() else {
                continue;
            };
            if pair.len() < 2 {
                continue;
            }
            let Some(start) = pair.first().and_then(parse_line_number) else {
                continue;
            };
            let Some(end) = pair.get(1).and_then(parse_line_number) else {
                continue;
            };
            validate_line_range_order(start, end)?;
            requested_ranges.push((start, end));
            ranges.push(normalize_range(start, end));
        }
    }

    if let Some(start) = obj.get("start_line").and_then(parse_line_number) {
        let end = obj
            .get("end_line")
            .and_then(parse_line_number)
            .unwrap_or_else(|| start.saturating_add(DEFAULT_START_LINE_WINDOW.saturating_sub(1)));
        validate_line_range_order(start, end)?;
        requested_ranges.push((start, end));
        ranges.push(normalize_range(start, end));
    }
    if let Some(offset) = obj.get("offset").and_then(parse_line_number) {
        let limit = obj
            .get("limit")
            .and_then(parse_line_number)
            .unwrap_or(MAX_READ_LINES)
            .clamp(1, MAX_READ_LINES);
        let end = offset.saturating_add(limit.saturating_sub(1));
        requested_ranges.push((offset, end));
        ranges.push(normalize_range(offset, end));
    }

    let mode = parse_read_mode(obj);
    // `query` is the handle-read spelling of a content probe. Accepting it here
    // as a literal pattern keeps one mental model for both read paths instead of
    // failing with "query requires a tool-result: path".
    let pattern_source = obj
        .get("pattern")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| (value, false))
        .or_else(|| {
            obj.get("query")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(|value| (value, true))
        });
    let pattern = pattern_source.map(|(value, _)| value.to_string());
    let pattern_forced_literal = pattern_source.is_some_and(|(_, forced)| forced);
    let pattern_literal = pattern_forced_literal
        || obj
            .get("query_mode")
            .and_then(Value::as_str)
            .is_some_and(|mode| mode.eq_ignore_ascii_case("literal"));
    if let Some(pattern) = pattern.as_deref() {
        if pattern.len() > 512 {
            return Err(ReadSpecParseError::invalid_args(
                "pattern 最多 512 个 UTF-8 字节。".to_string(),
            ));
        }
        if !ranges.is_empty() || mode != ReadFileMode::Slice {
            return Err(ReadSpecParseError::invalid_args(
                "pattern 仅用于 slice 模式，不能与行范围或 outline/indentation 模式混用。"
                    .to_string(),
            ));
        }
        let expression = if pattern_literal {
            regex::escape(pattern)
        } else {
            pattern.to_string()
        };
        regex::RegexBuilder::new(&expression)
            .case_insensitive(
                !obj.get("case_sensitive")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            )
            .build()
            .map_err(|error| ReadSpecParseError::invalid_args(format!("pattern 无效：{error}")))?;
    }
    // `limit` is a first-class line window. It used to be ignored unless
    // `offset` was also supplied, which silently upgraded an explicit
    // "give me N lines" request to the 500-line default and tripped the output
    // budget even though the caller asked for fewer lines than that.
    if ranges.is_empty() && pattern.is_none() {
        if let Some(limit) = obj.get("limit").and_then(parse_line_number) {
            let limit = limit.clamp(1, MAX_READ_LINES);
            requested_ranges.push((1, limit));
            ranges.push((1, limit));
        }
    }
    let used_default_range =
        ranges.is_empty() && pattern.is_none() && mode != ReadFileMode::Outline;
    if ranges.is_empty() && pattern.is_none() && mode != ReadFileMode::Outline {
        requested_ranges.push((1, MAX_READ_LINES));
        ranges.push((1, MAX_READ_LINES));
    }
    ranges = merge_read_ranges(ranges);
    let mut indentation = parse_indentation_options(obj);
    if indentation.anchor_line.is_none() {
        indentation.anchor_line = ranges.first().map(|(start, _)| *start);
    }
    Ok(Some(ReadFileSpec {
        path,
        requested_ranges,
        ranges,
        used_default_range,
        mode,
        indentation,
        pattern,
        pattern_literal,
        pattern_case_sensitive: obj
            .get("case_sensitive")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        context_lines: obj
            .get("context")
            .and_then(parse_line_number)
            .unwrap_or(3)
            .min(MAX_READ_LINES),
    }))
}

fn parse_read_mode(obj: &serde_json::Map<String, Value>) -> ReadFileMode {
    let raw = obj
        .get("mode")
        .and_then(Value::as_str)
        .unwrap_or("slice")
        .trim()
        .to_ascii_lowercase();
    match raw.as_str() {
        "indentation" | "indent" | "block" => ReadFileMode::Indentation,
        "outline" | "symbols" | "structure" => ReadFileMode::Outline,
        _ => ReadFileMode::Slice,
    }
}

fn parse_indentation_options(
    obj: &serde_json::Map<String, Value>,
) -> read_indentation::IndentationReadOptions {
    let mut options = read_indentation::IndentationReadOptions {
        max_lines: Some(MAX_READ_LINES),
        ..Default::default()
    };
    let Some(indentation) = obj.get("indentation").and_then(Value::as_object) else {
        return options;
    };
    options.anchor_line = indentation.get("anchor_line").and_then(parse_line_number);
    options.max_levels = indentation
        .get("max_levels")
        .and_then(parse_line_number)
        .unwrap_or(0);
    options.include_siblings = indentation
        .get("include_siblings")
        .and_then(Value::as_bool)
        .unwrap_or(options.include_siblings);
    options.include_header = indentation
        .get("include_header")
        .and_then(Value::as_bool)
        .unwrap_or(options.include_header);
    options.max_lines = indentation
        .get("max_lines")
        .and_then(parse_line_number)
        .map(|value| value.clamp(1, MAX_READ_LINES))
        .or(Some(MAX_READ_LINES));
    options
}

pub(crate) fn parse_read_budget(args: &Value) -> ReadBudget {
    let Some(obj) = args.as_object() else {
        return ReadBudget::default();
    };
    let budget_obj = obj.get("budget").and_then(Value::as_object);
    let time_budget_ms = budget_obj
        .and_then(|value| value.get("time_budget_ms"))
        .or_else(|| obj.get("time_budget_ms"))
        .and_then(parse_optional_positive_u64)
        .map(|value| value.clamp(1, MAX_READ_TIME_BUDGET_MS));
    let output_budget_bytes = budget_obj
        .and_then(|value| value.get("output_budget_bytes"))
        .or_else(|| obj.get("output_budget_bytes"))
        .and_then(parse_optional_positive_usize)
        .map(|value| value.clamp(MIN_READ_OUTPUT_BUDGET_BYTES, MAX_READ_OUTPUT_BUDGET_BYTES))
        .or(Some(DEFAULT_READ_OUTPUT_BUDGET_BYTES));
    let max_files = budget_obj
        .and_then(|value| value.get("max_files"))
        .or_else(|| obj.get("max_files"))
        .and_then(parse_optional_positive_usize)
        .map(|value| value.clamp(1, MAX_READ_BUDGET_FILES));
    ReadBudget {
        time_budget_ms,
        output_budget_bytes,
        max_files,
    }
}

fn parse_optional_positive_u64(value: &Value) -> Option<u64> {
    match value {
        Value::Number(number) => number.as_u64(),
        Value::String(text) => text.trim().parse::<u64>().ok(),
        _ => None,
    }
    .filter(|value| *value > 0)
}

fn parse_optional_positive_usize(value: &Value) -> Option<usize> {
    parse_optional_positive_u64(value).map(|value| value as usize)
}

fn normalize_read_path_hint(path: String) -> String {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    trimmed.to_string()
}

pub(crate) fn normalize_read_path_for_workspace(raw_path: &str, workspace_id: &str) -> String {
    let _ = workspace_id;
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return String::new();
    }

    let normalized = trimmed.replace('\\', "/");

    for prefix in ["/workspaces/", "workspaces/"] {
        if let Some(value) = normalized.strip_prefix(prefix) {
            let candidate = value.trim_matches('/').trim();
            if candidate.is_empty() {
                return String::new();
            }
            return format!("/workspaces/{candidate}");
        }
    }

    // `/workspace/<...>`（单数、带前导斜杠）是逻辑公共根 `/workspaces/<...>` 的常见别名，
    // 统一映射到规范根，避免落到不存在的目录导致 TOOL_READ_NOT_FOUND。
    // 注意：裸相对路径 `workspace/...` 必须原样保留——智能体云端目录下真实存在名为
    // `workspace` 的子目录，剥离它会把 `workspace/heart.py` 破坏成 `heart.py` 这样的错误位置。
    if let Some(value) = normalized.strip_prefix("/workspace/") {
        let candidate = value.trim_matches('/').trim();
        if candidate.is_empty() {
            return String::new();
        }
        return format!("/workspaces/{candidate}");
    }

    trimmed.to_string()
}

#[cfg(test)]
mod normalize_read_path_tests {
    use super::normalize_read_path_for_workspace;

    #[test]
    fn keeps_bare_relative_workspace_subdir() {
        // 智能体云端目录下 `workspace/` 是真实子目录，不能被当作根别名剥离成 `heart.py`
        assert_eq!(
            normalize_read_path_for_workspace("workspace/heart.py", "sjxx"),
            "workspace/heart.py"
        );
    }

    #[test]
    fn maps_singular_absolute_root_to_canonical() {
        assert_eq!(
            normalize_read_path_for_workspace("/workspace/sjxx/workspace/heart.py", "sjxx"),
            "/workspaces/sjxx/workspace/heart.py"
        );
    }

    #[test]
    fn keeps_plural_public_root() {
        assert_eq!(
            normalize_read_path_for_workspace("workspaces/sjxx/workspace/heart.py", "sjxx"),
            "/workspaces/sjxx/workspace/heart.py"
        );
        assert_eq!(
            normalize_read_path_for_workspace("/workspaces/sjxx/workspace/heart.py", "sjxx"),
            "/workspaces/sjxx/workspace/heart.py"
        );
    }
}

fn parse_line_number(value: &Value) -> Option<usize> {
    if let Some(num) = value.as_u64() {
        return Some(num as usize);
    }
    if let Some(num) = value.as_i64() {
        if num >= 0 {
            return Some(num as usize);
        }
    }
    if let Some(num) = value.as_f64() {
        if num >= 0.0 {
            return Some(num as usize);
        }
    }
    if let Some(text) = value.as_str() {
        if let Ok(num) = text.trim().parse::<usize>() {
            return Some(num);
        }
    }
    None
}

fn normalize_range(start: usize, end: usize) -> (usize, usize) {
    let start = start.max(1);
    let end = end.max(start);
    if end - start + 1 > MAX_RANGE_SPAN {
        return (start, start + MAX_RANGE_SPAN - 1);
    }
    (start, end)
}

fn validate_line_range_order(
    start: usize,
    end: usize,
) -> std::result::Result<(), ReadSpecParseError> {
    if end < start {
        return Err(ReadSpecParseError::reversed_range(start, end));
    }
    Ok(())
}

fn merge_read_ranges(mut ranges: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
    if ranges.len() <= 1 {
        return ranges;
    }
    ranges.sort_by(|left, right| left.0.cmp(&right.0).then(left.1.cmp(&right.1)));
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(ranges.len());
    for (start, end) in ranges {
        if let Some((_, last_end)) = merged.last_mut() {
            if start <= last_end.saturating_add(1) {
                *last_end = (*last_end).max(end);
                continue;
            }
        }
        merged.push((start, end));
    }
    merged
}

fn can_merge_read_specs(left: &ReadFileSpec, right: &ReadFileSpec) -> bool {
    left.path == right.path
        && left.mode == right.mode
        && match left.mode {
            ReadFileMode::Slice => {
                left.pattern == right.pattern
                    && left.pattern_literal == right.pattern_literal
                    && left.pattern_case_sensitive == right.pattern_case_sensitive
                    && left.context_lines == right.context_lines
            }
            ReadFileMode::Indentation => left.indentation == right.indentation,
            ReadFileMode::Outline => true,
        }
}

fn coalesce_read_specs(specs: Vec<ReadFileSpec>) -> Vec<ReadFileSpec> {
    let mut merged = Vec::with_capacity(specs.len());
    for mut spec in specs {
        spec.ranges = merge_read_ranges(spec.ranges);
        if let Some(last) = merged.last_mut() {
            if can_merge_read_specs(last, &spec) {
                last.requested_ranges.extend(spec.requested_ranges);
                last.ranges.extend(spec.ranges);
                last.ranges = merge_read_ranges(std::mem::take(&mut last.ranges));
                last.used_default_range &= spec.used_default_range;
                continue;
            }
        }
        merged.push(spec);
    }
    merged
}

fn summarize_read_ranges(ranges: &[(usize, usize)], total_lines: usize) -> (usize, bool) {
    if total_lines == 0 {
        return (0, true);
    }
    if ranges.is_empty() {
        return (0, false);
    }
    let mut intervals = Vec::with_capacity(ranges.len());
    for (start, end) in ranges {
        let start = (*start).max(1);
        if start > total_lines {
            continue;
        }
        let end = (*end).min(total_lines).max(start);
        intervals.push((start, end));
    }
    if intervals.is_empty() {
        return (0, false);
    }
    intervals.sort_by_key(|(start, _)| *start);
    let mut read_lines = 0usize;
    let mut current = intervals[0];
    for (start, end) in intervals.into_iter().skip(1) {
        if start <= current.1 + 1 {
            current.1 = current.1.max(end);
        } else {
            read_lines += current.1 - current.0 + 1;
            current = (start, end);
        }
    }
    read_lines += current.1 - current.0 + 1;
    let complete = read_lines == total_lines;
    (read_lines, complete)
}

pub(crate) fn summarize_slice_eof(ranges: &[(usize, usize)], total_lines: usize) -> (bool, bool) {
    if total_lines == 0 || ranges.is_empty() {
        return (false, false);
    }
    let mut hit_eof = false;
    let mut range_reaches_eof = false;
    for (start, end) in ranges {
        if *start > total_lines {
            hit_eof = true;
            continue;
        }
        if *end >= total_lines {
            hit_eof = true;
            range_reaches_eof = true;
        }
    }
    (hit_eof, range_reaches_eof)
}

fn slice_request_satisfied(ranges: &[(usize, usize)], total_lines: usize) -> bool {
    if ranges.is_empty() {
        return total_lines == 0;
    }
    ranges
        .iter()
        .all(|(start, end)| *start <= total_lines && *end <= total_lines)
}

fn pattern_read_ranges(
    lines: &[&str],
    spec: &ReadFileSpec,
) -> Result<(Vec<(usize, usize)>, usize, bool)> {
    let Some(pattern) = spec.pattern.as_deref() else {
        return Ok((spec.ranges.clone(), 0, false));
    };
    let expression = if spec.pattern_literal {
        regex::escape(pattern)
    } else {
        pattern.to_string()
    };
    let matcher = regex::RegexBuilder::new(&expression)
        .case_insensitive(!spec.pattern_case_sensitive)
        .build()?;
    let mut match_count = 0usize;
    let mut ranges = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        if !matcher.is_match(line) {
            continue;
        }
        match_count += 1;
        if ranges.len() < MAX_PATTERN_MATCHES {
            let line = index + 1;
            ranges.push((
                line.saturating_sub(spec.context_lines).max(1),
                line.saturating_add(spec.context_lines).min(lines.len()),
            ));
        }
    }
    ranges = merge_read_ranges(ranges);
    let uncapped = ranges.clone();
    let mut remaining = MAX_READ_LINES;
    let mut capped = Vec::new();
    for (start, end) in ranges {
        if remaining == 0 {
            break;
        }
        let span = end.saturating_sub(start).saturating_add(1);
        let kept_end = if span > remaining {
            start.saturating_add(remaining).saturating_sub(1)
        } else {
            end
        };
        capped.push((start, kept_end));
        remaining = remaining.saturating_sub(kept_end.saturating_sub(start).saturating_add(1));
    }
    let matches_truncated = match_count > MAX_PATTERN_MATCHES || capped != uncapped;
    Ok((capped, match_count, matches_truncated))
}

fn cap_ranges_by_bytes(
    lines: &[&str],
    ranges: &[(usize, usize)],
    budget: Option<usize>,
) -> (Vec<(usize, usize)>, usize) {
    let Some(budget) = budget else {
        return (ranges.to_vec(), 0);
    };
    let total = ranges
        .iter()
        .filter_map(|(start, end)| {
            let last = (*end).min(lines.len());
            (*start <= last).then_some((*start, last))
        })
        .flat_map(|(start, end)| start..=end)
        .map(|line| lines[line - 1].len().saturating_add(1))
        .sum::<usize>();
    let mut capped = Vec::new();
    let mut used = 0usize;
    'ranges: for (start, end) in ranges {
        let last = (*end).min(lines.len());
        if *start > last {
            continue;
        }
        let mut kept_end = None;
        for line_number in *start..=last {
            let cost = lines[line_number - 1].len().saturating_add(1);
            if used.saturating_add(cost) > budget {
                break;
            }
            used = used.saturating_add(cost);
            kept_end = Some(line_number);
        }
        if let Some(kept_end) = kept_end {
            capped.push((*start, kept_end));
            if kept_end < last {
                break 'ranges;
            }
        } else {
            break 'ranges;
        }
    }
    (capped, total.saturating_sub(used))
}

fn cap_selected_by_bytes(
    selected: Vec<(usize, String)>,
    budget: Option<usize>,
    with_line_numbers: bool,
) -> (Vec<(usize, String)>, usize) {
    let Some(budget) = budget else {
        return (selected, 0);
    };
    let cost = |(line, text): &(usize, String)| {
        text.len()
            .saturating_add(1)
            .saturating_add(if with_line_numbers {
                line.to_string().len().saturating_add(2)
            } else {
                0
            })
    };
    let total = selected.iter().map(cost).sum::<usize>();
    let mut used = 0usize;
    let mut kept = Vec::new();
    for item in selected {
        let item_cost = cost(&item);
        if used.saturating_add(item_cost) > budget {
            break;
        }
        used = used.saturating_add(item_cost);
        kept.push(item);
    }
    (kept, total.saturating_sub(used))
}

/// Pick exactly one reason why a read result is not the whole file. The order
/// reflects what actually removed content; `line_window` is last because it is
/// only an informational default-window boundary, not a cut.
fn classify_read_truncation(
    timeout_hit: bool,
    budget_file_limit_hit: bool,
    output_budget_hit: bool,
    summaries: &[Value],
) -> Option<&'static str> {
    if timeout_hit {
        return Some("time_budget");
    }
    if budget_file_limit_hit {
        return Some("file_limit");
    }
    if summaries
        .iter()
        .any(|summary| summary.get("truncated_by_size").and_then(Value::as_bool) == Some(true))
    {
        return Some("source_size");
    }
    if output_budget_hit {
        return Some("output_budget");
    }
    if summaries
        .iter()
        .any(|summary| summary.get("matches_truncated").and_then(Value::as_bool) == Some(true))
    {
        return Some("pattern_matches");
    }
    if summaries
        .iter()
        .any(|summary| summary.get("outline_truncated").and_then(Value::as_bool) == Some(true))
    {
        return Some("outline_budget");
    }
    if summaries.iter().any(summary_stopped_at_default_window) {
        return Some("line_window");
    }
    None
}

fn summary_stopped_at_default_window(summary: &Value) -> bool {
    summary.get("used_default_range").and_then(Value::as_bool) == Some(true)
        && summary_has_more_lines(summary)
}

/// 「后面还有没读到的内容」按**读到的位置**判断，不按行数比大小。
///
/// 原来用 `read_lines < total_lines`：从文件中间读到末尾（读第 2-3 行、共 3 行）
/// 会报 `has_more: true`、`next_line: 4`，模型于是再读一次空范围；大纲/缩进模式
/// 的 `read_lines` 是条目数/块行数，拿它跟源文件行数比更是错位。
fn summary_has_more_lines(summary: &Value) -> bool {
    if summary.get("mode").and_then(Value::as_str) != Some("slice") {
        return false;
    }
    // pattern 读取给的是命中窗口：剩余由 matches_truncated 表达，这里再给
    // next_line 只会把模型引去顺序翻页。
    if summary.get("pattern").is_some() {
        return false;
    }
    // 只加载了安全前缀：磁盘上确实还有没读到的内容。
    if summary.get("truncated_by_size").and_then(Value::as_bool) == Some(true) {
        return true;
    }
    let total_lines = summary
        .get("total_lines")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if total_lines == 0 {
        return false;
    }
    let read_end = summary
        .get("effective_ranges")
        .and_then(Value::as_array)
        .map(|ranges| {
            ranges
                .iter()
                .filter_map(|range| range.as_array()?.get(1)?.as_u64())
                .max()
                .unwrap_or(0)
        })
        .unwrap_or(0);
    read_end > 0 && read_end < total_lines
}

/// 截断后的续读导航：只列“还没读到的章节/声明”，并给出三个可直接读取的
/// 窄窗口。读文档的人不必再盲猜下一段从哪行开始，也不必把同一份大纲读两遍。
fn attach_next_outline(
    summary: &mut Value,
    content: &str,
    file_output_budget_hit: bool,
    source_truncated_by_size: bool,
) {
    let Some(map) = summary.as_object_mut() else {
        return;
    };
    if map.get("mode").and_then(Value::as_str) != Some("slice") {
        return;
    }
    let truncated = file_output_budget_hit
        || source_truncated_by_size
        || map
            .get("used_default_range")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            && map
                .get("read_lines")
                .and_then(Value::as_u64)
                .zip(map.get("total_lines").and_then(Value::as_u64))
                .is_some_and(|(read, total)| read > 0 && total > read);
    if !truncated {
        return;
    }
    let read_end = map
        .get("effective_ranges")
        .and_then(Value::as_array)
        .and_then(|ranges| ranges.last())
        .and_then(Value::as_array)
        .and_then(|pair| pair.get(1))
        .and_then(Value::as_u64)
        .or_else(|| map.get("read_lines").and_then(Value::as_u64))
        .unwrap_or(0);
    let total_lines = map
        .get("total_lines")
        .and_then(Value::as_u64)
        .unwrap_or(u64::MAX);
    let (entries, _) = read_outline::read_outline(content, 400);
    let next: Vec<(usize, String)> = entries
        .into_iter()
        .filter(|(line, _)| *line as u64 > read_end)
        .take(8)
        .collect();
    if next.is_empty() {
        return;
    }
    let outline = next
        .iter()
        .map(|(line, text)| {
            let mut text = text.trim().to_string();
            if text.chars().count() > 100 {
                text = text.chars().take(100).collect::<String>() + "…";
            }
            json!({ "line": line, "text": text })
        })
        .collect::<Vec<_>>();
    let mut ranges = Vec::new();
    for (index, (line, _)) in next.iter().take(3).enumerate() {
        let start = (*line as u64).saturating_sub(2).max(1);
        let section_end = next
            .get(index + 1)
            .map(|(next_line, _)| (*next_line as u64).saturating_sub(1))
            .unwrap_or(total_lines);
        let end = section_end.min(start.saturating_add(119)).min(total_lines);
        if end >= start {
            ranges.push(json!([start, end]));
        }
    }
    map.insert("next_outline".to_string(), Value::Array(outline));
    map.insert("suggested_ranges".to_string(), Value::Array(ranges));
}

fn read_next_line(summaries: &[Value]) -> Option<u64> {
    let summary = summaries.last()?;
    // 已经读到文件末尾（或读取模式没有“下一行”这回事）就不再给续读起点，
    // 免得模型照着 next_line 去读一段不存在的范围。
    if !summary_has_more_lines(summary) {
        return None;
    }
    if let Some(end) = summary
        .get("effective_ranges")
        .and_then(Value::as_array)
        .and_then(|ranges| ranges.last())
        .and_then(Value::as_array)
        .and_then(|pair| pair.get(1))
        .and_then(Value::as_u64)
    {
        return Some(end.saturating_add(1));
    }
    let read_lines = summary
        .get("read_lines")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    (read_lines > 0).then_some(read_lines.saturating_add(1))
}

/// Bounded per-thread window history. The hard "no fixed-step paging" rule is
/// only worth emitting when the model is actually doing it; emitting it on a
/// single ordinary read was the false positive that made callers doubt the
/// result. At most 256 stamps are kept, so this cannot grow with session count.
const READ_WINDOW_HISTORY_CAPACITY: usize = 256;
static READ_WINDOW_HISTORY: OnceLock<Mutex<VecDeque<(String, u64, u64)>>> = OnceLock::new();

fn record_read_windows(session_id: &str, specs: &[ReadFileSpec]) -> bool {
    let [spec] = specs else {
        return false;
    };
    if spec.used_default_range || spec.mode != ReadFileMode::Slice {
        return false;
    }
    let Some(&(start, end)) = spec.requested_ranges.first() else {
        return false;
    };
    let key = format!("{session_id}\n{}", spec.path);
    let history = READ_WINDOW_HISTORY.get_or_init(|| Mutex::new(VecDeque::new()));
    let Ok(mut history) = history.lock() else {
        return false;
    };
    history.push_back((key.clone(), start as u64, end as u64));
    while history.len() > READ_WINDOW_HISTORY_CAPACITY {
        history.pop_front();
    }
    let recent: Vec<&(String, u64, u64)> = history
        .iter()
        .rev()
        .filter(|(candidate, _, _)| candidate == &key)
        .take(3)
        .collect();
    if recent.len() < 3 {
        return false;
    }
    // newest first: [w3, w2, w1]
    let (w1, w2, w3) = (recent[2], recent[1], recent[0]);
    let first_step = w2.1.saturating_sub(w1.1);
    let second_step = w3.1.saturating_sub(w2.1);
    let width1 = w1.2.saturating_sub(w1.1);
    let width2 = w2.2.saturating_sub(w2.1);
    let width3 = w3.2.saturating_sub(w3.1);
    first_step > 0 && first_step == second_step && width1 == width2 && width2 == width3
}

fn compact_read_file_summary_for_model(summary: &Value) -> Value {
    json!({
        "path": summary.get("path").cloned().unwrap_or(Value::Null),
        "mode": summary.get("mode").cloned().unwrap_or(Value::Null),
        "requested_ranges": summary.get("requested_ranges").cloned().unwrap_or(Value::Null),
        "effective_ranges": summary.get("effective_ranges").cloned().unwrap_or(Value::Null),
        "content_start_line": summary.get("content_start_line").cloned().unwrap_or(Value::Null),
        "used_default_range": summary.get("used_default_range").cloned().unwrap_or(Value::Null),
        "pattern": summary.get("pattern").cloned().unwrap_or(Value::Null),
        "match_count": summary.get("match_count").cloned().unwrap_or(Value::Null),
        "matches_truncated": summary.get("matches_truncated").cloned().unwrap_or(Value::Null),
        "outline_entries": summary.get("outline_entries").cloned().unwrap_or(Value::Null),
        "outline_truncated": summary.get("outline_truncated").cloned().unwrap_or(Value::Null),
        "exists": summary.get("exists").cloned().unwrap_or(Value::Null),
        "binary": summary.get("binary").cloned().unwrap_or(Value::Null),
        "mime_type": summary.get("mime_type").cloned().unwrap_or(Value::Null),
        "size_bytes": summary.get("size_bytes").cloned().unwrap_or(Value::Null),
        "read_lines": summary.get("read_lines").cloned().unwrap_or(Value::Null),
        "total_lines": summary.get("total_lines").cloned().unwrap_or(Value::Null),
        "request_satisfied": summary.get("request_satisfied").cloned().unwrap_or(Value::Null),
        "complete": summary.get("complete").cloned().unwrap_or(Value::Null),
        "truncated_by_size": summary.get("truncated_by_size").cloned().unwrap_or(Value::Null),
        "next_outline": summary.get("next_outline").cloned().unwrap_or(Value::Null),
        "suggested_ranges": summary.get("suggested_ranges").cloned().unwrap_or(Value::Null),
        "unchanged": summary.get("unchanged").cloned().unwrap_or(Value::Null),
        "reused_from": summary.get("reused_from").cloned().unwrap_or(Value::Null),
        "reused_body_bytes": summary.get("reused_body_bytes").cloned().unwrap_or(Value::Null),
        "error": summary.get("error").cloned().unwrap_or(Value::Null),
    })
}

const DEFAULT_RESULT_READ_BYTES: usize = 8 * 1024;
const MAX_RESULT_READ_BYTES: usize = 16 * 1024;
const MAX_RESULT_QUERY_BYTES: usize = 512;

#[derive(Debug, PartialEq, Eq)]
struct SavedResultReadArgs {
    handle: String,
    offset: u64,
    limit: usize,
    query: Option<String>,
}

fn saved_result_path(args: &Value) -> Option<&str> {
    args.as_str()
        .or_else(|| {
            args.get("path")
                .or_else(|| args.get("file_path"))
                .or_else(|| args.get("file"))
                .and_then(Value::as_str)
        })
        .map(str::trim)
        .filter(|path| path.starts_with("tool-result:"))
}

fn parse_saved_result_read_args(args: &Value) -> Result<Option<SavedResultReadArgs>> {
    let handle = saved_result_path(args);
    let has_nested_handle = args
        .get("files")
        .and_then(Value::as_array)
        .is_some_and(|files| files.iter().any(|file| saved_result_path(file).is_some()));
    let Some(handle) = handle else {
        if has_nested_handle {
            return Err(anyhow!(
                "Saved tool results must use a single top-level path; files cannot contain a tool-result: handle."
            ));
        }
        // `query` is also accepted on regular files as a literal content search
        // (see `parse_read_spec`); only a missing handle is worth returning here.
        return Ok(None);
    };
    if handle == "tool-result:" {
        return Err(anyhow!("The saved tool result handle is empty."));
    }
    for field in [
        "files",
        "start_line",
        "end_line",
        "line_ranges",
        "mode",
        "indentation",
        "pattern",
        "query_mode",
        "case_sensitive",
        "context",
        "output_budget_bytes",
        "dry_run",
    ] {
        if args.get(field).is_some() {
            return Err(anyhow!(
                "{field} cannot be combined with a tool-result: path; use byte offset/limit instead."
            ));
        }
    }
    let offset = args
        .get("offset")
        .map(|value| {
            value
                .as_u64()
                .ok_or_else(|| anyhow!("offset must be a non-negative integer byte offset."))
        })
        .transpose()?
        .unwrap_or(0);
    let limit = args
        .get("limit")
        .map(|value| {
            value
                .as_u64()
                .filter(|value| (1..=MAX_RESULT_READ_BYTES as u64).contains(value))
                .map(|value| value as usize)
                .ok_or_else(|| {
                    anyhow!("limit must be an integer within 1..{MAX_RESULT_READ_BYTES} bytes.")
                })
        })
        .transpose()?
        .unwrap_or(DEFAULT_RESULT_READ_BYTES);
    let query = args
        .get("query")
        .map(|value| {
            value
                .as_str()
                .filter(|value| !value.is_empty() && value.len() <= MAX_RESULT_QUERY_BYTES)
                .map(ToOwned::to_owned)
                .ok_or_else(|| {
                    anyhow!("query must be a non-empty literal string of at most {MAX_RESULT_QUERY_BYTES} UTF-8 bytes.")
                })
        })
        .transpose()?;
    Ok(Some(SavedResultReadArgs {
        handle: handle.to_string(),
        offset,
        limit,
        query,
    }))
}

/// Saved results retain at most 8 MiB. An explicit read may parse that bounded
/// document once so callers see extracted text instead of JSON escapes and
/// envelope metadata; responses remain limited to 16 KiB per page. Payloads
/// without a text projection still fall back to raw byte paging.
const MAX_TEXT_VIEW_PAYLOAD_BYTES: u64 = 8 * 1024 * 1024;
const MAX_TEXT_VIEW_BYTES: usize = 16 * 1024;

fn saved_result_text_view(
    root: &Path,
    user_id: &str,
    session_id: &str,
    workspace_id: &str,
    handle: &str,
    offset: u64,
    limit: usize,
) -> Option<Value> {
    let (document, total_bytes) = tool_result_store::read_document(
        root,
        user_id,
        session_id,
        workspace_id,
        handle,
        MAX_TEXT_VIEW_PAYLOAD_BYTES,
    )
    .ok()
    .flatten()?;
    let parsed = serde_json::from_str::<Value>(&document).ok()?;
    let text = saved_result_text(&parsed)?;
    let (page, start, has_more) = text_page(&text, offset, limit);
    Some(json!({
        "result_read": true,
        "text": page,
        "text_offset": start,
        "next_offset": if has_more { json!(start + page.len()) } else { Value::Null },
        "has_more": has_more,
        "total_text_bytes": text.len(),
        "total_bytes": total_bytes,
    }))
}

/// Slice a UTF-8 page out of the extracted text. Offsets are text bytes, kept on
/// character boundaries so a multibyte glyph never splits across pages.
fn text_page(text: &str, offset: u64, limit: usize) -> (String, usize, bool) {
    let total = text.len();
    let mut start = (offset as usize).min(total);
    while start > 0 && !text.is_char_boundary(start) {
        start -= 1;
    }
    let page_limit = limit.clamp(4, MAX_TEXT_VIEW_BYTES);
    let mut end = start.saturating_add(page_limit).min(total);
    while end > start && !text.is_char_boundary(end) {
        end -= 1;
    }
    // End on a line boundary so a continuation page never starts mid-token. A
    // single line longer than the page still gets cut by bytes, and the cut has
    // to keep at least half a page or the feed would crawl.
    if end < total {
        if let Some(newline) = text[start..end].rfind('\n') {
            let aligned = start + newline + 1;
            if aligned > start + page_limit / 2 {
                end = aligned;
            }
        }
    }
    (text[start..end].to_string(), start, end < total)
}

/// Pull the human-readable text out of a stored tool result. Single-value
/// payloads (file reads, fetches) carry it directly; command payloads nest one
/// row per executed command under `data.results`.
fn saved_result_text(parsed: &Value) -> Option<String> {
    let data = parsed.get("data");
    for holder in data.into_iter().chain(std::iter::once(parsed)) {
        for key in ["content", "stdout", "stderr", "text"] {
            if let Some(text) = holder
                .get(key)
                .and_then(Value::as_str)
                .filter(|text| !text.trim().is_empty())
            {
                return Some(text.to_string());
            }
        }
    }
    let mut parts: Vec<String> = Vec::new();
    for row in data
        .and_then(|data| data.get("results"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(text) = row
            .get("stdout")
            .and_then(Value::as_str)
            .filter(|text| !text.trim().is_empty())
        {
            parts.push(text.to_string());
        }
        if let Some(text) = row
            .get("stderr")
            .and_then(Value::as_str)
            .filter(|text| !text.trim().is_empty())
        {
            parts.push("stderr: ".to_string() + text);
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("\n"))
    }
}

/// Literal search over the extracted text, so a query on a handle matches whole
/// lines instead of JSON-escaped byte fragments.
fn text_query_view(
    root: &Path,
    user_id: &str,
    session_id: &str,
    workspace_id: &str,
    handle: &str,
    query: &str,
) -> Option<Value> {
    const QUERY_CONTEXT_LINES: usize = 3;
    const MAX_QUERY_MATCHES: usize = 16;
    let (document, total_bytes) = tool_result_store::read_document(
        root,
        user_id,
        session_id,
        workspace_id,
        handle,
        MAX_TEXT_VIEW_PAYLOAD_BYTES,
    )
    .ok()
    .flatten()?;
    let parsed = serde_json::from_str::<Value>(&document).ok()?;
    let text = saved_result_text(&parsed)?;
    let lines = text.lines().collect::<Vec<_>>();
    let (ranges, match_count) =
        text_query_windows(&lines, query, QUERY_CONTEXT_LINES, MAX_QUERY_MATCHES);
    let mut blocks = Vec::new();
    let mut budget = MAX_TEXT_VIEW_BYTES;
    for (start, end) in &ranges {
        let block = lines[start.saturating_sub(1)..*end].join("\n");
        if block.len() > budget && !blocks.is_empty() {
            break;
        }
        budget = budget.saturating_sub(block.len().saturating_add(5));
        blocks.push(block);
    }
    Some(json!({
        "result_read": true,
        "query": query,
        "match_count": match_count,
        "matches_truncated": match_count > ranges.len(),
        "ranges": ranges.iter().map(|(start, end)| json!([start, end])).collect::<Vec<_>>(),
        "text": blocks.join("\n...\n"),
        "total_text_bytes": text.len(),
        "total_bytes": total_bytes,
    }))
}

/// Matching line windows for a literal query, merged so nearby hits share one
/// window. Returns the windows (1-based, inclusive) and the total hit count.
fn text_query_windows(
    lines: &[&str],
    query: &str,
    context: usize,
    max_matches: usize,
) -> (Vec<(usize, usize)>, usize) {
    let mut match_count = 0usize;
    let mut ranges = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        if !line.contains(query) {
            continue;
        }
        match_count += 1;
        if ranges.len() < max_matches {
            let line = index + 1;
            ranges.push((
                line.saturating_sub(context).max(1),
                line.saturating_add(context).min(lines.len()),
            ));
        }
    }
    (merge_read_ranges(ranges), match_count)
}

fn saved_result_read_failure(code: &str, error: impl Into<String>) -> Value {
    build_failed_tool_result(
        error,
        json!({ "result_read": true }),
        ToolErrorMeta::new(
            code,
            Some("Read the original result_handle with path, a zero-based byte offset, limit (1..16384), and optional literal query. Handles belong to the current task thread.".to_string()),
            false,
            None,
        ),
        false,
    )
}

async fn read_saved_result(context: &ToolContext<'_>, args: SavedResultReadArgs) -> Result<Value> {
    let root = tool_result_store::store_root(context.config);
    let user_id = context.user_id.to_string();
    let session_id = context.session_id.to_string();
    let workspace_id = context.workspace_id.to_string();
    let result = blocking::run_fs("tools.result.read", move || {
        if args.query.is_none() {
            if let Some(view) = saved_result_text_view(
                &root,
                &user_id,
                &session_id,
                &workspace_id,
                &args.handle,
                args.offset,
                args.limit,
            ) {
                return Ok(view);
            }
        } else if let Some(view) = text_query_view(
            &root,
            &user_id,
            &session_id,
            &workspace_id,
            &args.handle,
            args.query.as_deref().unwrap_or_default(),
        ) {
            return Ok(view);
        }
        let mut data = tool_result_store::read(
            &root,
            &user_id,
            &session_id,
            &workspace_id,
            &args.handle,
            args.offset,
            args.limit,
            args.query.as_deref(),
        )?;
        let object = data
            .as_object_mut()
            .ok_or_else(|| anyhow!("Saved tool result reader returned an invalid response."))?;
        object.insert("result_read".to_string(), Value::Bool(true));
        Ok(data)
    })
    .await;
    Ok(match result {
        Ok(data) => {
            build_model_tool_success("read_file", "completed", "Read saved tool result.", data)
        }
        Err(error) => saved_result_read_failure("TOOL_RESULT_READ_FAILED", error.to_string()),
    })
}

pub(crate) async fn read_files(context: &ToolContext<'_>, args: &Value) -> Result<Value> {
    let args = recover_tool_args_value(args);
    match parse_saved_result_read_args(&args) {
        Ok(Some(saved_args)) => return read_saved_result(context, saved_args).await,
        Ok(None) => {}
        Err(error) => {
            return Ok(saved_result_read_failure(
                "TOOL_RESULT_READ_INVALID_ARGS",
                error.to_string(),
            ));
        }
    }
    if let Some(result) = execute_in_sandbox(context, "读取文件", &args).await {
        return Ok(result);
    }
    let dry_run = parse_dry_run(&args);
    let read_budget = parse_read_budget(&args);
    // 同线程同内容的重复读取默认只回一句提示；`fresh=true` 强制重取正文。
    let fresh = args.get("fresh").and_then(Value::as_bool).unwrap_or(false);
    let receipt_scope = ReadReceiptScope::new(
        context.session_id,
        read_receipts::ReadClock::from_rounds(context.user_round, context.model_round),
        fresh,
    );
    let mut specs = match parse_read_file_specs(&args) {
        Ok(specs) => specs,
        Err(err) => {
            return Ok(build_failed_tool_result(
                err.message,
                err.data,
                ToolErrorMeta::new(err.code, err.hint, false, None),
                false,
            ));
        }
    };
    let user_id = context.workspace_id.to_string();
    for spec in &mut specs {
        spec.path = normalize_read_path_for_workspace(&spec.path, &user_id);
    }
    let requested_files = specs.len();
    specs = coalesce_read_specs(specs);
    let mut budget_file_limit_hit = false;
    if let Some(max_files) = read_budget.max_files {
        if specs.len() > max_files {
            specs.truncate(max_files);
            budget_file_limit_hit = true;
        }
    }

    let specs_for_lsp = specs.clone();
    let repeated_paging = record_read_windows(context.session_id, &specs);
    let workspace = context.workspace.clone();
    let extra_roots = collect_read_roots(context);
    let budget_for_task = read_budget;
    let result = blocking::run_fs("tools.file.read", move || {
        read_files_inner(
            workspace.as_ref(),
            &user_id,
            &extra_roots,
            specs,
            budget_for_task,
            dry_run,
            requested_files,
            budget_file_limit_hit,
            repeated_paging,
            receipt_scope,
        )
    })
    .await;
    if result.is_ok() && context.config.lsp.enabled && !dry_run {
        for spec in specs_for_lsp {
            if let Ok(target) = context
                .workspace
                .resolve_path(context.workspace_id, &spec.path)
            {
                let _ = touch_lsp_file(context, &target, false).await;
            }
        }
    }
    result
}

/// 单文件读取不插分隔头，避免模型把 `>>> path` 当成正文第 1 行；
/// 多文件读取才用分隔头区分来源。
fn render_read_output(raw_path: &str, body: &str, include_header: bool) -> String {
    if include_header {
        format!(">>> {raw_path}\n{}", body)
    } else {
        body.to_string()
    }
}

/// 同线程里同内容的重复读取：正文换成一句提示，并给出上次读到它的位置。
/// 判定依据是**这次要发出的字节**的摘要，因此范围写法不同但结果相同也算命中，
/// 文件改动、预算变化、编码变化则自然失配。
fn reuse_unchanged_read_body(
    receipts: &ReadReceiptScope,
    path_key: &str,
    raw_path: &str,
    body: String,
    summary: &mut Value,
    include_header: bool,
    pending: &mut Vec<PendingReceipt>,
) -> (String, Option<usize>) {
    if !receipts.enabled() {
        return (body, None);
    }
    let Some(clock) = receipts.clock else {
        return (body, None);
    };
    let digest = read_receipts::body_digest(&body);
    // `fresh=true` 不做命中判定，但这次正文确实又进了上下文：照常登记回执，
    // 否则紧接着的下一次读取会去引用更早的那一轮。
    let hit = if receipts.reuses_body() {
        read_receipts::lookup(&receipts.session_id, path_key, &digest, clock)
    } else {
        None
    };
    let Some(hit) = hit else {
        pending.push(PendingReceipt {
            path_key: path_key.to_string(),
            digest,
            body_bytes: body.len(),
        });
        return (body, None);
    };
    let params = HashMap::from([
        ("range".to_string(), read_range_label(summary)),
        ("turn".to_string(), hit.user_round.to_string()),
        ("round".to_string(), hit.model_round.to_string()),
    ]);
    let notice = i18n::prompt_t_with_params("tool.read.unchanged_notice", &params);
    if let Some(map) = summary.as_object_mut() {
        map.insert("unchanged".to_string(), Value::Bool(true));
        map.insert(
            "reused_from".to_string(),
            json!({
                "user_round": hit.user_round,
                "model_round": hit.model_round,
            }),
        );
        map.insert("reused_body_bytes".to_string(), Value::from(hit.body_bytes as u64));
    }
    (
        render_read_output(raw_path, &notice, include_header),
        Some(hit.body_bytes),
    )
}

/// 提示里只报“哪一段”，不报行号格式细节：模型凭它回看上文即可。
fn read_range_label(summary: &Value) -> String {
    match summary.get("mode").and_then(Value::as_str) {
        Some("outline") => return i18n::prompt_t("tool.read.range_label_outline"),
        Some("indentation") => {
            return i18n::prompt_t("tool.read.range_label_indentation");
        }
        _ => {}
    }
    let ranges = summary
        .get("effective_ranges")
        .and_then(Value::as_array)
        .map(|ranges| {
            ranges
                .iter()
                .filter_map(|range| {
                    let pair = range.as_array()?;
                    Some(format!(
                        "{}-{}",
                        pair.first()?.as_u64()?,
                        pair.get(1)?.as_u64()?
                    ))
                })
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();
    if ranges.is_empty() {
        i18n::prompt_t("tool.read.range_label_any")
    } else {
        let params = HashMap::from([("ranges".to_string(), ranges)]);
        i18n::prompt_t_with_params("tool.read.range_label_lines", &params)
    }
}

pub(crate) fn read_files_inner(
    workspace: &WorkspaceManager,
    user_id: &str,
    extra_roots: &[PathBuf],
    specs: Vec<ReadFileSpec>,
    budget: ReadBudget,
    dry_run: bool,
    requested_files: usize,
    budget_file_limit_hit: bool,
    repeated_paging: bool,
    receipts: ReadReceiptScope,
) -> Result<Value> {
    let started_at = Instant::now();
    let mut outputs = Vec::new();
    let mut summaries = Vec::new();
    let mut failures = Vec::new();
    let mut successful_reads = 0usize;
    let mut reused_files = 0usize;
    let mut reused_body_bytes = 0usize;
    let mut pending_receipts: Vec<PendingReceipt> = Vec::new();
    let mut timeout_hit = false;
    let mut output_budget_hit = false;
    let mut output_budget_omitted_bytes = 0usize;
    let mut remaining_output_budget = budget.output_budget_bytes;
    // 单文件读取不再在正文前插 `>>> path` 头：模型按显示行计数时，这一行会
    // 被误当成第 1 行，导致 start_line/end_line 整体偏移一行。多文件仍保留
    // 分隔头，行号以 files[].content_start_line 为准。
    let include_file_headers = specs.len() > 1;
    for spec in specs {
        if let Some(limit_ms) = budget.time_budget_ms {
            if started_at.elapsed() >= Duration::from_millis(limit_ms) {
                timeout_hit = true;
                break;
            }
        }
        let raw_path = spec.path.as_str();
        let file_output_budget = remaining_output_budget
            .map(|remaining| remaining.saturating_sub(raw_path.len().saturating_add(16)));
        let requested_ranges = spec.requested_ranges.clone();
        let effective_ranges = spec.ranges.clone();
        let range_args_normalized = requested_ranges != effective_ranges;
        let mut summary = json!({
            "path": raw_path,
            "requested_ranges": requested_ranges,
            "effective_ranges": effective_ranges,
            "range_args_normalized": range_args_normalized,
            "used_default_range": spec.used_default_range,
            "read_lines": 0,
            "total_lines": 0,
            "complete": false,
            "dry_run": dry_run
        });
        let target = match resolve_tool_path(workspace, user_id, raw_path, extra_roots) {
            Ok(path) => Some(path),
            Err(err) => {
                let message = err.to_string();
                outputs.push(render_read_output(raw_path, &message, include_file_headers));
                failures.push(ReadFailure {
                    kind: ReadFailureKind::PathInvalid,
                });
                if let Value::Object(ref mut map) = summary {
                    map.insert("error".to_string(), Value::String(message));
                }
                None
            }
        };
        let Some(target) = target else {
            summaries.push(summary);
            continue;
        };
        let path_key = target.to_string_lossy().to_string();
        if let Value::Object(ref mut map) = summary {
            map.insert(
                "resolved_path".to_string(),
                Value::String(path_key.clone()),
            );
        }
        if !target.exists() {
            let message = i18n::prompt_t("tool.read.not_found");
            outputs.push(render_read_output(raw_path, &message, include_file_headers));
            failures.push(ReadFailure {
                kind: ReadFailureKind::NotFound,
            });
            if let Value::Object(ref mut map) = summary {
                map.insert("exists".to_string(), Value::Bool(false));
                map.insert("error".to_string(), Value::String(message));
            }
            summaries.push(summary);
            continue;
        }
        let size = target.metadata().map(|meta| meta.len()).unwrap_or(0);
        if dry_run {
            if let Value::Object(ref mut map) = summary {
                map.insert("exists".to_string(), Value::Bool(true));
                map.insert("size_bytes".to_string(), Value::from(size));
                map.insert(
                    "mode".to_string(),
                    Value::String(match spec.mode {
                        ReadFileMode::Slice => "slice".to_string(),
                        ReadFileMode::Indentation => "indentation".to_string(),
                        ReadFileMode::Outline => "outline".to_string(),
                    }),
                );
            }
            outputs.push(render_read_output(
                raw_path,
                &format!(
                    "[dry_run] exists=true size={} bytes mode={}",
                    size,
                    match spec.mode {
                        ReadFileMode::Slice => "slice",
                        ReadFileMode::Indentation => "indentation",
                        ReadFileMode::Outline => "outline",
                    }
                ),
                include_file_headers,
            ));
            successful_reads += 1;
            summaries.push(summary);
            continue;
        }
        if size > MAX_READ_BYTES as u64 && spec.mode == ReadFileMode::Slice {
            let large =
                file_tool_large::read_large_slice(&target, raw_path, &spec, include_file_headers)?;
            successful_reads += 1;
            let mut summary = large.summary;
            let (rendered, reused_bytes) = reuse_unchanged_read_body(
                &receipts,
                &path_key,
                raw_path,
                large.rendered,
                &mut summary,
                include_file_headers,
                &mut pending_receipts,
            );
            if let Some(reused_bytes) = reused_bytes {
                reused_files += 1;
                reused_body_bytes = reused_body_bytes.saturating_add(reused_bytes);
            }
            if let Some(remaining) = remaining_output_budget.as_mut() {
                *remaining = remaining.saturating_sub(rendered.len());
            }
            if large.omitted_bytes > 0 {
                output_budget_hit = true;
                output_budget_omitted_bytes =
                    output_budget_omitted_bytes.saturating_add(large.omitted_bytes);
            }
            outputs.push(rendered);
            summaries.push(summary);
            continue;
        }
        let source_truncated_by_size = size > MAX_READ_BYTES as u64;
        let guarded = read_file_guard::read_text_file_with_limit(&target, MAX_READ_BYTES)?;
        let content = match guarded {
            read_file_guard::ReadFileGuardResult::Text(content) => content,
            read_file_guard::ReadFileGuardResult::Omitted(notice) => {
                let read_file_guard::BinaryFileNotice {
                    message,
                    kind,
                    mime_type,
                } = notice;
                if let Value::Object(ref mut map) = summary {
                    map.insert("binary".to_string(), Value::Bool(true));
                    map.insert("kind".to_string(), Value::String(kind.to_string()));
                    if let Some(mime_type) = mime_type {
                        map.insert("mime_type".to_string(), Value::String(mime_type));
                    }
                    map.insert("size_bytes".to_string(), Value::from(size));
                }
                outputs.push(render_read_output(raw_path, &message, include_file_headers));
                failures.push(ReadFailure {
                    kind: ReadFailureKind::Binary,
                });
                summaries.push(summary);
                continue;
            }
        };
        successful_reads += 1;
        let lines: Vec<&str> = content.lines().collect();
        let loaded_lines = lines.len();
        if let Value::Object(ref mut map) = summary {
            map.insert("size_bytes".to_string(), Value::from(size));
            map.insert(
                "truncated_by_size".to_string(),
                Value::Bool(source_truncated_by_size),
            );
            if source_truncated_by_size {
                map.insert("loaded_lines".to_string(), Value::from(loaded_lines as u64));
                map.insert(
                    "loaded_bytes".to_string(),
                    Value::from(content.len() as u64),
                );
            }
        }
        let omitted_before_render = output_budget_omitted_bytes;
        let rendered_output = match spec.mode {
            ReadFileMode::Slice => {
                let (effective_ranges, match_count, mut matches_truncated) =
                    pattern_read_ranges(&lines, &spec)?;
                let slice_budget = file_output_budget.map(|budget| {
                    budget
                        .saturating_sub(effective_ranges.len().saturating_mul(24))
                        .saturating_sub(if source_truncated_by_size { 256 } else { 0 })
                });
                let (effective_ranges, omitted_bytes) =
                    cap_ranges_by_bytes(&lines, &effective_ranges, slice_budget);
                if omitted_bytes > 0 {
                    output_budget_hit = true;
                    output_budget_omitted_bytes =
                        output_budget_omitted_bytes.saturating_add(omitted_bytes);
                    matches_truncated = true;
                }
                let (read_lines, mut complete) =
                    summarize_read_ranges(&effective_ranges, loaded_lines);
                let request_satisfied = omitted_bytes == 0
                    && if spec.pattern.is_some() {
                        !matches_truncated && !source_truncated_by_size
                    } else {
                        slice_request_satisfied(&effective_ranges, loaded_lines)
                    };
                let (hit_eof, range_reaches_eof) = if source_truncated_by_size || omitted_bytes > 0
                {
                    complete = false;
                    (false, false)
                } else {
                    summarize_slice_eof(&effective_ranges, loaded_lines)
                };
                let content_start_line = effective_ranges.first().map(|(start, _)| *start);
                if let Value::Object(ref mut map) = summary {
                    map.insert("mode".to_string(), Value::String("slice".to_string()));
                    map.insert("effective_ranges".to_string(), json!(effective_ranges));
                    map.insert("content_start_line".to_string(), json!(content_start_line));
                    map.insert("read_lines".to_string(), Value::from(read_lines as u64));
                    map.insert("total_lines".to_string(), Value::from(loaded_lines as u64));
                    map.insert(
                        "request_satisfied".to_string(),
                        Value::Bool(request_satisfied),
                    );
                    map.insert("complete".to_string(), Value::Bool(complete));
                    map.insert("hit_eof".to_string(), Value::Bool(hit_eof));
                    map.insert(
                        "range_reaches_eof".to_string(),
                        Value::Bool(range_reaches_eof),
                    );
                    if let Some(pattern) = spec.pattern.as_deref() {
                        map.insert("pattern".to_string(), json!(pattern));
                        map.insert("match_count".to_string(), json!(match_count));
                        map.insert("matches_truncated".to_string(), json!(matches_truncated));
                    }
                }
                let mut file_output = Vec::new();
                if source_truncated_by_size {
                    file_output.push(i18n::prompt_t("tool.read.truncated_prefix"));
                }
                let show_range_headers = effective_ranges.len() > 1;
                for (start, end) in effective_ranges {
                    if lines.is_empty() {
                        file_output.push(i18n::prompt_t("tool.read.empty_file"));
                        continue;
                    }
                    if start > lines.len() {
                        if source_truncated_by_size {
                            let params = HashMap::from([
                                ("start".to_string(), start.to_string()),
                                ("end".to_string(), end.to_string()),
                                ("loaded".to_string(), lines.len().to_string()),
                            ]);
                            file_output.push(i18n::prompt_t_with_params(
                                "tool.read.range_out_of_truncated_excerpt",
                                &params,
                            ));
                        } else {
                            let params = HashMap::from([
                                ("start".to_string(), start.to_string()),
                                ("end".to_string(), end.to_string()),
                                ("total".to_string(), lines.len().to_string()),
                            ]);
                            file_output.push(i18n::prompt_t_with_params(
                                "tool.read.range_out_of_file",
                                &params,
                            ));
                        }
                        continue;
                    }
                    let last = end.min(lines.len());
                    let mut slice_lines = Vec::new();
                    if show_range_headers {
                        slice_lines.push(format!("[lines {start}-{last}]"));
                    }
                    for line in lines.iter().take(last).skip(start - 1) {
                        slice_lines.push((*line).to_string());
                    }
                    file_output.push(slice_lines.join("\n"));
                    if source_truncated_by_size && end > lines.len() {
                        let params = HashMap::from([
                            ("start".to_string(), start.to_string()),
                            ("end".to_string(), end.to_string()),
                            ("loaded".to_string(), lines.len().to_string()),
                        ]);
                        file_output.push(i18n::prompt_t_with_params(
                            "tool.read.range_out_of_truncated_excerpt",
                            &params,
                        ));
                    }
                }
                // A single line larger than the whole output budget cannot be
                // expressed as a line window, so dropping it returned no text at
                // all and left no continuation path (minified bundles, one-line
                // JSON, compressed logs). Emit a bounded excerpt instead.
                if file_output.is_empty() && !lines.is_empty() {
                    let anchor = spec.ranges.first().map(|(start, _)| *start).unwrap_or(1);
                    let long_line = lines
                        .get(anchor.saturating_sub(1))
                        .copied()
                        .unwrap_or(lines[0]);
                    // Keep the excerpt small enough to survive the outer output
                    // budget: a full-budget excerpt would be truncated again and
                    // the caller would still see nothing usable.
                    let budget = file_output_budget
                        .unwrap_or(DEFAULT_READ_OUTPUT_BUDGET_BYTES)
                        .saturating_sub(96)
                        .min(4096)
                        .max(256);
                    let (excerpt, omitted) = file_tool_large::excerpt_long_line(long_line, budget);
                    if omitted > 0 {
                        output_budget_hit = true;
                        output_budget_omitted_bytes =
                            output_budget_omitted_bytes.saturating_add(omitted);
                        if let Value::Object(ref mut map) = summary {
                            // The row *was* rendered, just partially: report the
                            // anchor line so `read_lines: 0` no longer reads as
                            // "the file is empty".
                            map.insert("long_line_excerpt".to_string(), Value::Bool(true));
                            map.insert(
                                "effective_ranges".to_string(),
                                json!(vec![(anchor, anchor)]),
                            );
                            map.insert("read_lines".to_string(), Value::from(1u64));
                        }
                    }
                    file_output.push(excerpt);
                }
                let joined = file_output.join("\n---\n");
                render_read_output(raw_path, &joined, include_file_headers)
            }
            ReadFileMode::Indentation => {
                let selected = read_indentation::read_block(&content, &spec.indentation);
                let (selected, omitted_bytes) =
                    cap_selected_by_bytes(selected, file_output_budget, false);
                if omitted_bytes > 0 {
                    output_budget_hit = true;
                    output_budget_omitted_bytes =
                        output_budget_omitted_bytes.saturating_add(omitted_bytes);
                }
                let read_lines = selected.len();
                let content_start_line = selected.first().map(|(line, _)| *line);
                let complete =
                    omitted_bytes == 0 && !source_truncated_by_size && loaded_lines == read_lines;
                if let Value::Object(ref mut map) = summary {
                    map.insert("mode".to_string(), Value::String("indentation".to_string()));
                    map.insert("read_lines".to_string(), Value::from(read_lines as u64));
                    map.insert("total_lines".to_string(), Value::from(loaded_lines as u64));
                    map.insert("content_start_line".to_string(), json!(content_start_line));
                    map.insert("complete".to_string(), Value::Bool(complete));
                }
                let mut parts = Vec::new();
                if source_truncated_by_size {
                    parts.push(i18n::prompt_t("tool.read.truncated_prefix"));
                }
                if selected.is_empty() {
                    parts.push(i18n::prompt_t("tool.read.empty_file"));
                } else {
                    let formatted = selected
                        .into_iter()
                        .map(|(_, text)| text)
                        .collect::<Vec<_>>()
                        .join("\n");
                    parts.push(formatted);
                }
                render_read_output(raw_path, &parts.join("\n"), include_file_headers)
            }
            ReadFileMode::Outline => {
                let (selected, outline_entries) =
                    read_outline::read_outline(&content, MAX_READ_LINES);
                let (selected, omitted_bytes) =
                    cap_selected_by_bytes(selected, file_output_budget, true);
                if omitted_bytes > 0 {
                    output_budget_hit = true;
                    output_budget_omitted_bytes =
                        output_budget_omitted_bytes.saturating_add(omitted_bytes);
                }
                let read_lines = selected.len();
                let content_start_line = selected.first().map(|(line, _)| *line);
                let outline_truncated =
                    omitted_bytes > 0 || outline_entries > read_lines || source_truncated_by_size;
                if let Value::Object(ref mut map) = summary {
                    map.insert("mode".to_string(), Value::String("outline".to_string()));
                    map.insert("read_lines".to_string(), Value::from(read_lines as u64));
                    map.insert("total_lines".to_string(), Value::from(loaded_lines as u64));
                    map.insert("content_start_line".to_string(), json!(content_start_line));
                    map.insert("outline_entries".to_string(), json!(outline_entries));
                    map.insert("outline_truncated".to_string(), json!(outline_truncated));
                    map.insert("complete".to_string(), Value::Bool(!outline_truncated));
                }
                let mut parts = Vec::new();
                if source_truncated_by_size {
                    parts.push(i18n::prompt_t("tool.read.truncated_prefix"));
                }
                if selected.is_empty() {
                    parts.push(i18n::prompt_t("tool.read.empty_file"));
                } else {
                    parts.push(
                        selected
                            .into_iter()
                            .map(|(line, text)| format!("{line}: {text}"))
                            .collect::<Vec<_>>()
                            .join("\n"),
                    );
                }
                render_read_output(raw_path, &parts.join("\n"), include_file_headers)
            }
        };
        let (rendered_output, reused_bytes) = reuse_unchanged_read_body(
            &receipts,
            &path_key,
            raw_path,
            rendered_output,
            &mut summary,
            include_file_headers,
            &mut pending_receipts,
        );
        if let Some(reused_bytes) = reused_bytes {
            reused_files += 1;
            reused_body_bytes = reused_body_bytes.saturating_add(reused_bytes);
        }
        if let Some(remaining) = remaining_output_budget.as_mut() {
            *remaining = remaining.saturating_sub(rendered_output.len());
        }
        let file_output_budget_hit = output_budget_omitted_bytes > omitted_before_render;
        attach_next_outline(
            &mut summary,
            &content,
            file_output_budget_hit,
            source_truncated_by_size,
        );
        outputs.push(rendered_output);
        summaries.push(summary);
    }
    let mut result = if outputs.is_empty() {
        i18n::prompt_t("tool.read.empty_result")
    } else {
        outputs.join("\n\n")
    };
    let bytes_before_budget = result.len().saturating_add(output_budget_omitted_bytes);
    let mut final_omitted_bytes = 0usize;
    if let Some(output_budget_bytes) = budget.output_budget_bytes {
        let (truncated, omitted) = truncate_utf8_output(result.as_str(), output_budget_bytes);
        final_omitted_bytes = omitted;
        if omitted > 0 {
            output_budget_hit = true;
            output_budget_omitted_bytes = output_budget_omitted_bytes.saturating_add(omitted);
        }
        result = truncated;
    }
    // 只有整段结果原样发出时才登记回执：被最终预算截断、或有时限提前结束时，
    // 模型看到的正文与摘要已不一致，下一轮不能再声称“内容相同”。
    if final_omitted_bytes == 0 && !timeout_hit {
        if let Some(clock) = receipts.clock {
            for receipt in pending_receipts {
                read_receipts::record(
                    &receipts.session_id,
                    &receipt.path_key,
                    receipt.digest,
                    receipt.body_bytes,
                    clock,
                );
            }
        }
    }
    // Exactly one reason explains why the payload is not the whole file.
    // Exposing `output_budget_hit` next to a per-file `truncated_by_size: false`
    // made two unrelated signals look contradictory to the model.
    let truncation_reason = classify_read_truncation(
        timeout_hit,
        budget_file_limit_hit,
        output_budget_hit,
        &summaries,
    );
    // A default window that simply reached its line limit is informative, not a
    // demand to keep reading. Only content that was actually cut short requires
    // a continuation, and only repeated fixed-step paging earns the hard rule.
    let continuation_required = truncation_reason.is_some_and(|reason| reason != "line_window");
    let has_more = summaries.iter().any(summary_has_more_lines);
    let next_line = read_next_line(&summaries);
    let continuation_hint = if continuation_required {
        Some(if repeated_paging {
            i18n::prompt_t("tool.read.continuation_hint_repeated")
        } else {
            i18n::prompt_t("tool.read.continuation_hint")
        })
    } else {
        None
    };
    let processed_files = summaries.len();
    let read_lines = summaries
        .iter()
        .filter_map(|summary| summary.get("read_lines").and_then(Value::as_u64))
        .sum::<u64>();
    let total_lines = summaries
        .iter()
        .filter_map(|summary| summary.get("total_lines").and_then(Value::as_u64))
        .sum::<u64>();
    let returned_bytes = result.len();
    let mut data = json!({
        "content": result,
        "read_lines": read_lines,
        "total_lines": total_lines,
        "returned_bytes": returned_bytes,
        "files": summaries
            .iter()
            .map(compact_read_file_summary_for_model)
            .collect::<Vec<_>>(),
        // 单文件读取的正文从第几行开始；多文件时为 null，按 files[].content_start_line 取。
        "content_start_line": if include_file_headers {
            Value::Null
        } else {
            summaries
                .first()
                .and_then(|summary| summary.get("content_start_line").cloned())
                .unwrap_or(Value::Null)
        },
        "patch_usage_hint": i18n::prompt_t("tool.read.patch_usage_hint"),
        "dry_run": dry_run,
        "requested_files": requested_files,
        "processed_files": processed_files,
        "budget_file_limit_hit": budget_file_limit_hit,
        "timeout_hit": timeout_hit,
        "output_budget_hit": output_budget_hit,
        "output_budget_omitted_bytes": output_budget_omitted_bytes,
        "content_bytes_before_budget": bytes_before_budget,
        "budget": budget.to_json(),
        "truncation_reason": truncation_reason,
        "has_more": has_more,
        "next_line": next_line,
    });
    if repeated_paging {
        data["repeated_paging"] = Value::Bool(true);
    }
    if reused_files > 0 {
        data["reused_files"] = Value::from(reused_files as u64);
        data["reused_body_bytes"] = Value::from(reused_body_bytes as u64);
        // 整次读取都是重复内容时，没有正文需要按行计数或写补丁：这条提示只会
        // 让模型以为手里还有一份新的原始行。
        if reused_files == processed_files {
            data["patch_usage_hint"] = Value::Null;
        }
    }
    if let Some(hint) = &continuation_hint {
        data["continuation_required"] = Value::Bool(true);
        data["continuation_hint"] = Value::String(hint.clone());
    }
    if successful_reads == 0 && !failures.is_empty() {
        let (code, hint) = classify_read_failure(&failures);
        let failure_files = summaries
            .iter()
            .zip(failures.iter())
            .map(|(summary, failure)| compact_read_failure_for_model(summary, failure))
            .collect::<Vec<_>>();
        let error = failure_files
            .first()
            .map(summarize_read_failure_for_model)
            .unwrap_or_else(|| i18n::prompt_t("tool.read.empty_result"));
        return Ok(build_failed_tool_result(
            error,
            build_read_failure_data(&failure_files),
            ToolErrorMeta::new(code, Some(hint), false, None),
            false,
        ));
    }
    Ok(build_model_tool_success_with_hint(
        "read_file",
        if dry_run { "dry_run" } else { "completed" },
        if dry_run {
            format!("Validated {processed_files} file read targets without reading content.")
        } else if reused_files > 0 {
            format!(
                "Read {read_lines} of {total_lines} lines from {processed_files} files; {reused_files} identical re-read(s) were not repeated ({reused_body_bytes} bytes reused from earlier context)."
            )
        } else {
            format!("Read {read_lines} of {total_lines} lines from {processed_files} files.")
        },
        data,
        continuation_hint,
    ))
}

fn build_read_failure_data(failures: &[Value]) -> Value {
    match failures {
        [] => json!({}),
        [single] => single.clone(),
        many => json!({
            "failed_count": many.len(),
            "failures": many,
        }),
    }
}

fn compact_read_failure_for_model(summary: &Value, failure: &ReadFailure) -> Value {
    let mut map = Map::new();
    if let Some(path) = summary
        .get("path")
        .cloned()
        .filter(|value| !value.is_null())
    {
        map.insert("path".to_string(), path);
    }
    match failure.kind {
        ReadFailureKind::PathInvalid => {
            map.insert(
                "reason".to_string(),
                Value::String("path_invalid".to_string()),
            );
        }
        ReadFailureKind::NotFound => {
            map.insert("reason".to_string(), Value::String("not_found".to_string()));
        }
        ReadFailureKind::Binary => {
            map.insert("reason".to_string(), Value::String("binary".to_string()));
            if let Some(kind) = summary
                .get("kind")
                .cloned()
                .filter(|value| !value.is_null())
            {
                map.insert("kind".to_string(), kind);
            }
            if let Some(mime_type) = summary
                .get("mime_type")
                .cloned()
                .filter(|value| !value.is_null())
            {
                map.insert("mime_type".to_string(), mime_type);
            }
            if let Some(size_bytes) = summary
                .get("size_bytes")
                .cloned()
                .filter(|value| !value.is_null())
            {
                map.insert("size_bytes".to_string(), size_bytes);
            }
            if summary
                .get("kind")
                .and_then(Value::as_str)
                .is_some_and(|kind| kind == "image")
            {
                map.insert(
                    "suggested_tool".to_string(),
                    Value::String(read_image_tool::TOOL_READ_IMAGE.to_string()),
                );
            }
        }
    }
    Value::Object(map)
}

fn summarize_read_failure_for_model(failure: &Value) -> String {
    let path = failure
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("目标文件");
    match failure
        .get("reason")
        .and_then(Value::as_str)
        .unwrap_or_default()
    {
        "path_invalid" => format!("{path} 路径无效或无法解析。"),
        "not_found" => format!("{path} 不存在。"),
        "binary" => {
            if failure
                .get("kind")
                .and_then(Value::as_str)
                .is_some_and(|kind| kind == "image")
            {
                format!(
                    "{path} 是图片，请改用{}。",
                    read_image_tool::TOOL_READ_IMAGE
                )
            } else {
                format!("{path} 是二进制文件，读取文件仅支持纯文本。")
            }
        }
        _ => format!("{path} 无法读取。"),
    }
}

fn classify_read_failure(failures: &[ReadFailure]) -> (&'static str, String) {
    let all_are = |kind| failures.iter().all(|failure| failure.kind == kind);
    if all_are(ReadFailureKind::NotFound) {
        return (
            "TOOL_READ_NOT_FOUND",
            "请先调用列出文件确认真实路径；若目标是技能正文，优先使用技能调用，不要猜测 SKILL.md 路径。".to_string(),
        );
    }
    if all_are(ReadFailureKind::PathInvalid) {
        return (
            "TOOL_READ_PATH_INVALID",
            "请使用当前工作目录相对路径、绝对路径，或直接传入 /workspaces/... 公共路径；若仍失败，请先 list_files 确认真实位置。".to_string(),
        );
    }
    if all_are(ReadFailureKind::Binary) {
        return (
            "TOOL_READ_BINARY_FILE",
            "该工具只适合纯文本文件；图片请改用读图工具，Office/PDF/压缩包请改用对应工具。"
                .to_string(),
        );
    }
    (
        "TOOL_READ_NO_USABLE_TEXT",
        "请先列出文件或搜索内容定位更精确的文本文件，再读取所需片段。".to_string(),
    )
}

pub(crate) fn truncate_utf8_output(text: &str, budget_bytes: usize) -> (String, usize) {
    if text.len() <= budget_bytes {
        return (text.to_string(), 0);
    }
    let mut cut = budget_bytes.min(text.len());
    while cut > 0 && !text.is_char_boundary(cut) {
        cut = cut.saturating_sub(1);
    }
    if cut == 0 {
        return ("".to_string(), text.len());
    }
    let omitted = text.len().saturating_sub(cut);
    (
        format!(
            "{}\n...(truncated read output, omitted {} bytes)...",
            &text[..cut],
            omitted
        ),
        omitted,
    )
}

struct WriteFileOutcome {
    target: PathBuf,
    existed: bool,
    previous_bytes: u64,
    /// 覆盖写前的旧内容（有界），只给回执与 unified diff 用。
    previous_text: Option<String>,
    /// 真正落盘的文本：可能在旧文件有 BOM 时补回了 BOM。
    written: String,
    diff: WriteDiff,
    snapshot: Option<file_history::Snapshot>,
    receipt: write_receipt::Receipt,
}

/// 覆盖写前的旧内容，只为 diff 服务；读不到或过大时降级为「只有计数」。
enum PreviousContent {
    /// 目标原本不存在（新建）。
    Absent,
    /// 有界读出的 UTF-8 文本。
    Text(String),
    /// 放弃 diff 的短原因串，直接进 `data.diff_unavailable`。
    Skipped(&'static str),
}

/// 写入结果的 diff 载荷：动作词沿用补丁家族的 `add`/`update`。
struct WriteDiff {
    action: &'static str,
    diff: LineDiff,
    unavailable: Option<&'static str>,
}

/// 有界读取旧内容：先按 metadata 长度判上限，最多读 `MAX_DIFF_SOURCE_BYTES + 1`
/// 字节；非 UTF-8 视为二进制。任何一步都只降级，不阻断写入。
fn read_previous_for_diff(target: &Path, size: u64) -> PreviousContent {
    if usize::try_from(size)
        .map(|size| size > MAX_DIFF_SOURCE_BYTES)
        .unwrap_or(true)
    {
        return PreviousContent::Skipped(DIFF_UNAVAILABLE_OVERSIZE);
    }
    let read = File::open(target).and_then(|file| {
        let mut buffer = Vec::new();
        file.take((MAX_DIFF_SOURCE_BYTES + 1) as u64)
            .read_to_end(&mut buffer)
            .map(|_| buffer)
    });
    match read {
        Err(_) => PreviousContent::Skipped(DIFF_UNAVAILABLE_UNREADABLE),
        Ok(buffer) if buffer.len() > MAX_DIFF_SOURCE_BYTES => {
            PreviousContent::Skipped(DIFF_UNAVAILABLE_OVERSIZE)
        }
        Ok(buffer) => match String::from_utf8(buffer) {
            Ok(text) => PreviousContent::Text(text),
            Err(_) => PreviousContent::Skipped(DIFF_UNAVAILABLE_BINARY),
        },
    }
}

/// 新文件走整份新增（热路径：不读盘、只扫一遍新内容）；覆盖写只在旧内容有界
/// 且为 UTF-8 时给真实块，否则只给计数与 `diff_unavailable` 原因。
fn build_write_diff(existed: bool, previous: &PreviousContent, content: &str) -> WriteDiff {
    if !existed {
        return WriteDiff {
            action: "add",
            diff: diff_added_file(content),
            unavailable: None,
        };
    }
    let skipped = |unavailable: &'static str| WriteDiff {
        action: "update",
        diff: LineDiff::default(),
        unavailable: Some(unavailable),
    };
    let previous_text = match previous {
        PreviousContent::Text(text) => text.as_str(),
        PreviousContent::Skipped(reason) => return skipped(reason),
        // 判定存在却读不到内容：按不可 diff 处理，不谎报为新建。
        PreviousContent::Absent => return skipped(DIFF_UNAVAILABLE_UNREADABLE),
    };
    if diff_source_too_large(previous_text, content) {
        return skipped(DIFF_UNAVAILABLE_OVERSIZE);
    }
    WriteDiff {
        action: "update",
        diff: diff_replaced(previous_text, content),
        unavailable: None,
    }
}

/// Validate the small, model-facing part of `write_file` before sandbox or
/// filesystem work.  Keeping this deterministic makes malformed calls cheap
/// to recover from and prevents the error payload from echoing file content.
pub(crate) fn validate_write_file_args(args: &Value) -> Option<Value> {
    let path = args
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let Some(path) = path else {
        return Some(build_failed_tool_result(
            "缺少 path",
            json!({"path_required": true}),
            ToolErrorMeta::new(
                "TOOL_WRITE_PATH_REQUIRED",
                Some("请提供非空字符串 path。".to_string()),
                false,
                None,
            ),
            false,
        ));
    };

    // 已知二进制路径：文本写入必然毁掉文件，必须先显式确认。
    if let Some(kind) = write_guard::binary_kind(path) {
        let confirmed = args
            .get("overwrite_binary")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !confirmed {
            return Some(build_failed_tool_result(
                "拒绝写入二进制文件：".to_string() + path,
                json!({
                    "path": path,
                    "binary_kind": kind,
                    "overwrite_binary_required": true,
                }),
                ToolErrorMeta::new(
                    "TOOL_WRITE_BINARY_GUARD",
                    Some(
                        "该扩展名是二进制文件（".to_string()
                            + kind
                            + "），文本写入会直接损坏它。确认要覆盖请显式传 overwrite_binary: true；"
                            + "要生成图片请改用图片生成工具，不要用写入文件。",
                    ),
                    false,
                    None,
                ),
                false,
            ));
        }
    }

    if !args.get("content").is_some_and(Value::is_string) {
        return Some(build_failed_tool_result(
            "缺少 content",
            json!({
                "path": path,
                "content_required": true,
            }),
            ToolErrorMeta::new(
                "TOOL_WRITE_CONTENT_REQUIRED",
                Some("请提供字符串 content；空字符串可用于明确清空文件。".to_string()),
                false,
                None,
            ),
            false,
        ));
    }

    None
}

pub(crate) async fn write_file(context: &ToolContext<'_>, args: &Value) -> Result<Value> {
    let args = recover_tool_args_value(args);
    // 历史投影占位符不是正文：分发层已拦一次，这里再拦一次，覆盖沙箱与
    // 内部直接调用，保证任何入口都不会把占位文字写进文件。
    if let Some(failure) = history_placeholder_failure("写入文件", &args) {
        return Ok(failure);
    }
    // Validate required input before sandbox dispatch or filesystem resolution.
    // Missing content must never be interpreted as an intentional empty write.
    if let Some(failure) = validate_write_file_args(&args) {
        return Ok(failure);
    }
    if let Some(result) = execute_in_sandbox(context, "写入文件", &args).await {
        if !parse_dry_run(&args) {
            context.workspace.mark_tree_dirty(context.workspace_id);
        }
        return Ok(result);
    }
    let path = args
        .get("path")
        .and_then(Value::as_str)
        .expect("write_file arguments were validated")
        .trim();
    let dry_run = parse_dry_run(&args);
    let verify = args.get("verify").and_then(Value::as_bool).unwrap_or(true);
    let content = args
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let path = path.to_string();
    let content = content.to_string();
    let workspace = context.workspace.clone();
    let user_id = context.workspace_id.to_string();
    let path_for_write = path.clone();
    let allow_roots = collect_allow_roots(context);
    let content_for_write = content.clone();
    let write_outcome = blocking::run_fs("tools.file.write", move || {
        let target =
            resolve_tool_path(workspace.as_ref(), &user_id, &path_for_write, &allow_roots)?;
        if target.exists() && target.is_dir() {
            return Err(anyhow!("target path is a directory"));
        }
        let existed = target.exists();
        let previous_bytes = if existed {
            target.metadata().map(|meta| meta.len()).unwrap_or(0)
        } else {
            0
        };
        // 旧内容必须在落盘前取，且有硬上限；失败只降级为「只有计数」。
        let previous = if existed {
            read_previous_for_diff(&target, previous_bytes)
        } else {
            PreviousContent::Absent
        };
        let previous_text = match &previous {
            PreviousContent::Text(text) => Some(text.clone()),
            _ => None,
        };
        let workspace_root = workspace.workspace_root(&user_id);
        // 覆盖前快照：写坏了能 diff 回滚；快照失败不影响写入。
        let snapshot = match (existed, dry_run, previous_text.as_deref()) {
            (true, false, Some(text)) => file_history::snapshot(&target, &workspace_root, text),
            _ => None,
        };
        // 旧文件带 BOM 就继续带：写入不该静默改掉文件的编码标记。
        let content_for_write =
            write_guard::preserve_bom(previous_text.as_deref(), &content_for_write);
        if !dry_run {
            let default_workspace_target = workspace.resolve_path(&user_id, &path_for_write)?;
            if is_within_root(&workspace_root, &target)
                && normalize_path_for_compare(&normalize_target_path(&target))
                    == normalize_path_for_compare(&normalize_target_path(&default_workspace_target))
            {
                workspace.write_file(&user_id, &path_for_write, &content_for_write, true)?;
            } else {
                if let Some(parent) = target.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                atomic_write_text(&target, &content_for_write)?;
            }
        }
        // dry_run 也给预览 diff，与 apply_patch 的 dry_run 语义一致。
        let diff = build_write_diff(existed, &previous, &content_for_write);
        let receipt = write_receipt::build(&path_for_write, &content_for_write, verify);
        Ok::<WriteFileOutcome, anyhow::Error>(WriteFileOutcome {
            target,
            existed,
            previous_bytes,
            previous_text,
            written: content_for_write,
            diff,
            snapshot,
            receipt,
        })
    })
    .await;
    let write_outcome = match write_outcome {
        Ok(outcome) => outcome,
        Err(err) => {
            return Ok(build_failed_tool_result(
                format!("写入文件失败：{}", err),
                json!({
                    "path": path,
                    "dry_run": dry_run,
                }),
                ToolErrorMeta::new(
                    "TOOL_WRITE_FAILED",
                    Some("请确认路径权限与目录状态后重试。".to_string()),
                    true,
                    Some(200),
                ),
                false,
            ));
        }
    };
    let lsp_info = if dry_run {
        Value::Null
    } else {
        touch_lsp_file(context, &write_outcome.target, true).await
    };
    let previous_text = write_outcome.previous_text.as_deref().unwrap_or("");
    // 写类结果必须让模型看到自己刚写的内容，否则下一次编辑只能回读文件。
    // 这里完整回显 unified diff（新文件为全部新增行，覆盖写为真实变更的 hunk），
    // 只有超过病态体积安全阀时才折叠。
    let (unified, unified_truncated) = render_write_diff(
        &path,
        previous_text,
        &write_outcome.written,
        &write_outcome.diff.diff,
    );
    let mut data = build_write_data(
        &path,
        write_outcome.written.len(),
        dry_run,
        write_outcome.existed,
        write_outcome.previous_bytes,
        lsp_info,
        &write_outcome.diff,
        &write_outcome.receipt,
        write_outcome.snapshot.as_ref(),
        &unified,
        unified_truncated,
    );
    // 模型必须能直接引用产物：`path` 是它自己传入的形状（可能是相对路径），
    // 只靠它拼绝对路径就得靠 {DIR} 猜层级，一旦多写一段目录引用就失效。
    if let Some(map) = data.as_object_mut() {
        map.insert("abs_path".to_string(), abs_path_value(&write_outcome.target));
    }
    // 新文件写入没有旧内容可 diff；只有 diff 本身被行预算截断时，才把实际
    // 落盘文本整份回显，模型才能核对参数里是否有字符被丢掉（例如 format 串
    // 少了左花括号），而不是靠猜。短文件 diff 已完整，不重复占上下文。
    let diff_was_truncated = data
        .get("diff_lines_omitted")
        .and_then(Value::as_u64)
        .is_some_and(|omitted| omitted > 0);
    if !dry_run
        && !write_outcome.existed
        && diff_was_truncated
        && write_outcome.written.len() <= MAX_ECHO_CONTENT_BYTES
    {
        if let Some(map) = data.as_object_mut() {
            map.insert(
                "echo_content".to_string(),
                json!(write_outcome.written.as_str()),
            );
        }
    }
    let receipt = &write_outcome.receipt;
    let summary = if dry_run {
        format!(
            "Dry run: would write {path} ({} lines, sha256 {}).",
            receipt.lines, receipt.sha256
        )
    } else if write_outcome.existed {
        format!(
            "Updated file {path} ({} lines, sha256 {}, syntax {}).",
            receipt.lines, receipt.sha256, receipt.syntax
        )
    } else {
        format!(
            "Created file {path} ({} lines, sha256 {}, syntax {}).",
            receipt.lines, receipt.sha256, receipt.syntax
        )
    };
    Ok(build_model_tool_success(
        "write_file",
        if dry_run { "dry_run" } else { "completed" },
        summary,
        data,
    ))
}

/// Absolute path handed back with a write/edit receipt. `path` in the payload
/// echoes the model's own argument, which may be workspace-relative, so a reply
/// quoting it later would depend on the model rebuilding `{DIR}` correctly.
/// Shared with the edit tool so both write paths report the same shape.
pub(crate) fn abs_path_value(target: &std::path::Path) -> Value {
    json!(normalize_target_path(target)
        .to_string_lossy()
        .to_string())
}

/// 组装写入结果 `data`：既有字段保持不变，回执、历史快照与 unified diff 一并给出。
fn build_write_data(
    path: &str,
    bytes: usize,
    dry_run: bool,
    existed: bool,
    previous_bytes: u64,
    lsp: Value,
    diff: &WriteDiff,
    receipt: &write_receipt::Receipt,
    snapshot: Option<&file_history::Snapshot>,
    unified: &str,
    unified_truncated: bool,
) -> Value {
    let mut data = Map::<String, Value>::new();
    insert_diff_fields(&mut data, diff.action, path, &diff.diff, diff.unavailable);
    if let Some(reason) = diff.unavailable {
        data.insert("diff_unavailable".to_string(), json!(reason));
    }
    data.insert("path".to_string(), json!(path));
    data.insert("bytes".to_string(), json!(bytes));
    data.insert("dry_run".to_string(), json!(dry_run));
    data.insert("existed".to_string(), json!(existed));
    data.insert("previous_bytes".to_string(), json!(previous_bytes));
    data.insert("lsp".to_string(), lsp);
    if let Some(snapshot) = snapshot {
        data.insert("history".to_string(), json!(snapshot.display));
        data.insert("history_rev".to_string(), json!(snapshot.rev));
    }
    write_receipt::insert_fields(&mut data, receipt);
    // 回显正文受行/字节预算约束；变更行号不受约束，始终给出。
    if diff.unavailable.is_none() {
        data.insert("changed_lines".to_string(), json!(changed_lines(&diff.diff)));
    }
    data.insert("unified_diff".to_string(), json!(unified));
    data.insert(
        "unified_diff_truncated".to_string(),
        json!(unified_truncated),
    );
    Value::Object(data)
}

#[cfg(test)]
mod saved_result_read_tests {
    use super::*;

    #[test]
    fn saved_result_text_reads_direct_fields_first() {
        let parsed = json!({"ok": true, "data": {"content": "plain body\n", "bytes": 11}});
        assert_eq!(saved_result_text(&parsed).as_deref(), Some("plain body\n"));
    }

    #[test]
    fn saved_result_text_joins_command_rows() {
        let parsed = json!({
            "ok": true,
            "data": {
                "results": [
                    {"command": "run", "returncode": 0, "stdout": "out text\n", "stderr": ""},
                    {"command": "run2", "returncode": 2, "stdout": "", "stderr": "boom\n"}
                ]
            }
        });
        assert_eq!(
            saved_result_text(&parsed).as_deref(),
            Some("out text\n\nstderr: boom\n")
        );
    }

    #[test]
    fn large_saved_results_use_the_plain_text_view() {
        let root = tempfile::tempdir().unwrap();
        let stdout = "中文日志\n".repeat(40_000);
        assert!(stdout.len() > 128 * 1024);
        let stored = tool_result_store::save(
            root.path(),
            "user-a",
            "thread-a",
            "workspace-a",
            &json!({"ok": true, "data": {"results": [{"stdout": stdout, "stderr": ""}]}}),
        )
        .unwrap();
        let view = saved_result_text_view(
            root.path(),
            "user-a",
            "thread-a",
            "workspace-a",
            &stored.handle,
            0,
            100,
        )
        .expect("large result should have a text projection");
        assert!(view["text"].as_str().unwrap().starts_with("中文日志\n"));
        assert!(view["total_text_bytes"].as_u64().unwrap() > 128 * 1024);
        assert!(view.get("content").is_none());
    }

    #[test]
    fn text_pages_stay_on_character_boundaries() {
        let text = "一二三\n";
        let (page, start, has_more) = text_page(text, 0, 4);
        assert_eq!(start, 0);
        // Four bytes would split the first glyph, so the page stops at three.
        assert_eq!(page, "一");
        assert!(has_more);

        let (page, start, has_more) = text_page(text, 4, 8);
        assert_eq!(start, 3);
        assert_eq!(page, "二三\n");
        assert!(!has_more);

        let (page, start, has_more) = text_page(text, 99, 8);
        assert_eq!(start, text.len());
        assert_eq!(page, "");
        assert!(!has_more);
    }

    #[test]
    fn text_pages_prefer_line_boundaries() {
        let text = "line1\nline2\nline3\n";
        let (page, start, has_more) = text_page(text, 0, 10);
        assert_eq!(start, 0);
        // Ten bytes would cut inside "line2"; the page ends after "line1".
        assert_eq!(page, "line1\n");
        assert!(has_more);

        // A single long line has no boundary to snap to, so it is cut by bytes.
        let wide = "x".repeat(64);
        let (page, _, has_more) = text_page(&wide, 0, 16);
        assert_eq!(page.len(), 16);
        assert!(has_more);
    }

    #[test]
    fn text_query_windows_merge_nearby_hits() {
        let lines: Vec<&str> = vec!["a", "hit one", "b", "c", "hit two", "d", "e"];
        let (ranges, count) = text_query_windows(&lines, "hit", 1, 16);
        assert_eq!(count, 2);
        assert_eq!(ranges, vec![(1, 6)]);

        let (ranges, count) = text_query_windows(&lines, "hit", 0, 1);
        assert_eq!(count, 2);
        // Only the first window is kept, but every hit is counted.
        assert_eq!(ranges, vec![(2, 2)]);
    }

    #[test]
    fn saved_result_text_ignores_blank_payloads() {
        let blank = json!({"ok": true, "data": {"stdout": "   "}});
        assert!(saved_result_text(&blank).is_none());
        let empty = json!({"ok": true, "data": {}});
        assert!(saved_result_text(&empty).is_none());
    }

    #[test]
    fn result_read_defaults_and_byte_offsets_are_distinct_from_file_lines() {
        let args = parse_saved_result_read_args(&json!({
            "path": "tool-result:sample"
        }))
        .expect("valid default read")
        .expect("saved result");
        assert_eq!(args.offset, 0);
        assert_eq!(args.limit, DEFAULT_RESULT_READ_BYTES);
        assert!(args.query.is_none());

        let args = parse_saved_result_read_args(&json!({
            "path": "tool-result:sample",
            "offset": 4096,
            "limit": 16384,
            "query": "sample value"
        }))
        .expect("valid paged search")
        .expect("saved result");
        assert_eq!(args.offset, 4096);
        assert_eq!(args.limit, MAX_RESULT_READ_BYTES);
        assert_eq!(args.query.as_deref(), Some("sample value"));
        assert!(parse_saved_result_read_args(&json!({
            "path": "sample.txt", "start_line": 1, "end_line": 5
        }))
        .expect("ordinary file read")
        .is_none());
    }

    #[test]
    fn result_read_rejects_invalid_pagination_instead_of_reading_a_file() {
        for invalid in [
            json!({ "offset": -1 }),
            json!({ "offset": 1.5 }),
            json!({ "offset": "0" }),
            json!({ "limit": 0 }),
            json!({ "limit": 16385 }),
            json!({ "limit": null }),
            json!({ "query": "" }),
            json!({ "query": 7 }),
            json!({ "query": "x".repeat(MAX_RESULT_QUERY_BYTES + 1) }),
        ] {
            let mut args = json!({ "path": "tool-result:sample" });
            args.as_object_mut()
                .expect("object")
                .extend(invalid.as_object().expect("object").clone());
            assert!(parse_saved_result_read_args(&args).is_err(), "{args}");
        }
        assert!(parse_saved_result_read_args(&json!({ "path": "tool-result:" })).is_err());
    }

    #[test]
    fn result_read_rejects_file_options_and_nested_handles() {
        for field in [
            "files",
            "start_line",
            "end_line",
            "line_ranges",
            "mode",
            "indentation",
            "pattern",
            "query_mode",
            "case_sensitive",
            "context",
            "output_budget_bytes",
            "dry_run",
        ] {
            let mut args = json!({ "path": "tool-result:sample" });
            args[field] = Value::Null;
            assert!(parse_saved_result_read_args(&args).is_err(), "{field}");
        }
        assert!(parse_saved_result_read_args(&json!({
            "files": [{ "path": "tool-result:sample" }]
        }))
        .is_err());
        // `query` is a handle-read spelling of a content probe. On a regular file
        // it must behave as a literal pattern instead of erroring out, so the two
        // read paths share one mental model.
        assert!(parse_saved_result_read_args(&json!({
            "path": "sample.txt", "query": "sample"
        }))
        .expect("query on a regular file is not a handle read")
        .is_none());
        let query_specs = parse_read_file_specs(&json!({
            "path": "sample.txt", "query": "sample"
        }))
        .expect("query resolves to a literal pattern");
        assert_eq!(query_specs[0].pattern.as_deref(), Some("sample"));
        assert!(query_specs[0].pattern_literal);
    }
}

#[cfg(test)]
mod truncation_contract_tests {
    use super::*;

    #[test]
    fn limit_without_offset_is_an_explicit_line_window() {
        let specs = parse_read_file_specs(&json!({ "path": "sample.txt", "limit": 200 }))
            .expect("valid read spec");
        assert_eq!(specs.len(), 1);
        assert_eq!(specs[0].requested_ranges, vec![(1, 200)]);
        assert!(!specs[0].used_default_range);
    }

    #[test]
    fn limit_is_clamped_and_does_not_collide_with_pattern() {
        let specs = parse_read_file_specs(&json!({ "path": "sample.txt", "limit": 99_999 }))
            .expect("valid read spec");
        assert_eq!(specs[0].requested_ranges, vec![(1, MAX_READ_LINES)]);
        assert!(parse_read_file_specs(&json!({
            "path": "sample.txt", "pattern": "needle", "limit": 20
        }))
        .is_ok());
    }

    #[test]
    fn only_one_truncation_reason_is_reported() {
        let default_window = json!({
            "mode": "slice",
            "used_default_range": true,
            "effective_ranges": [[1, 488]],
            "read_lines": 488,
            "total_lines": 676,
            "truncated_by_size": false
        });
        assert_eq!(
            classify_read_truncation(
                false,
                false,
                true,
                std::slice::from_ref(&default_window)
            ),
            Some("output_budget")
        );
        assert_eq!(
            classify_read_truncation(
                false,
                false,
                false,
                std::slice::from_ref(&default_window)
            ),
            Some("line_window")
        );
        assert_eq!(classify_read_truncation(false, false, false, &[]), None);
        let whole_file = json!({
            "mode": "slice",
            "used_default_range": true,
            "effective_ranges": [[1, 676]],
            "read_lines": 676,
            "total_lines": 676,
            "truncated_by_size": false
        });
        assert_eq!(
            classify_read_truncation(false, false, false, std::slice::from_ref(&whole_file)),
            None
        );
        assert!(summary_has_more_lines(&default_window));
        assert_eq!(read_next_line(&[default_window.clone()]), Some(489));
        assert!(!summary_has_more_lines(&whole_file));
        assert_eq!(read_next_line(&[whole_file]), None);
    }

    /// pattern 读取的剩余由 matches_truncated 表达，不再给“下一行”。
    #[test]
    fn pattern_reads_do_not_offer_a_next_line() {
        let pattern = json!({
            "mode": "slice",
            "pattern": "needle",
            "effective_ranges": [[10, 14]],
            "match_count": 1,
            "read_lines": 5,
            "total_lines": 40
        });
        assert!(!summary_has_more_lines(&pattern));
        assert_eq!(read_next_line(&[pattern]), None);
    }

    /// 从文件中间读到末尾不该再报“还有剩余”：读第 2-3 行、共 3 行时，
    /// 按 read_lines < total_lines 会给出 has_more + next_line=4，模型会去读
    /// 一段不存在的范围。
    #[test]
    fn reading_a_tail_to_eof_reports_no_more_content() {
        let tail = json!({
            "mode": "slice",
            "effective_ranges": [[2, 3]],
            "read_lines": 2,
            "total_lines": 3
        });
        assert!(!summary_has_more_lines(&tail));
        assert_eq!(read_next_line(&[tail]), None);
        let middle = json!({
            "mode": "slice",
            "effective_ranges": [[2, 3]],
            "read_lines": 2,
            "total_lines": 40
        });
        assert!(summary_has_more_lines(&middle));
        assert_eq!(read_next_line(&[middle]), Some(4));
    }

    /// 大纲/缩进模式的行数不是源文件行号，不能拿来算“还剩多少行”。
    #[test]
    fn outline_and_indentation_reads_never_claim_a_next_line() {
        let outline = json!({
            "mode": "outline",
            "read_lines": 12,
            "total_lines": 676,
            "outline_truncated": false
        });
        assert!(!summary_has_more_lines(&outline));
        assert_eq!(read_next_line(&[outline]), None);
        let indentation = json!({
            "mode": "indentation",
            "effective_ranges": [[100, 139]],
            "read_lines": 40,
            "total_lines": 676
        });
        assert!(!summary_has_more_lines(&indentation));
        assert_eq!(read_next_line(&[indentation]), None);
    }

    #[test]
    fn fixed_step_paging_is_detected_but_a_single_read_is_not() {
        let session = "truncation-contract-fixed-step";
        let mut hits = Vec::new();
        for (start, end) in [(1, 100), (101, 200), (201, 300)] {
            let specs = parse_read_file_specs(&json!({
                "path": "sample.txt", "start_line": start, "end_line": end
            }))
            .expect("valid read spec");
            hits.push(record_read_windows(session, &specs));
        }
        assert_eq!(hits, vec![false, false, true]);
        let narrow = parse_read_file_specs(&json!({
            "path": "sample.txt", "start_line": 205, "end_line": 210
        }))
        .expect("valid read spec");
        assert!(!record_read_windows(session, &narrow));
    }
}

#[cfg(test)]
mod read_behavior_tests {
    use super::*;

    #[test]
    fn default_read_is_bounded_to_500_lines_and_16_kib() {
        let specs = parse_read_file_specs(&json!({"path": "sample.txt"})).expect("read spec");
        assert_eq!(specs[0].ranges, vec![(1, 500)]);
        assert!(specs[0].used_default_range);
        let budget = parse_read_budget(&json!({}));
        assert_eq!(
            budget.output_budget_bytes,
            Some(DEFAULT_READ_OUTPUT_BUDGET_BYTES)
        );
        let specs = parse_read_file_specs(&json!({"path": "sample.txt", "limit": 900}))
            .expect("limited read spec");
        assert_eq!(specs[0].ranges, vec![(1, 500)]);
        let indentation = parse_read_file_specs(&json!({
            "path": "sample.py", "mode": "indentation", "start_line": 8
        }))
        .expect("indentation read spec");
        assert_eq!(indentation[0].indentation.max_lines, Some(500));
    }

    #[test]
    fn pattern_read_merges_context_and_outline_skips_default_range() {
        let specs = parse_read_file_specs(&json!({
            "path": "sample.py",
            "pattern": "needle",
            "query_mode": "literal",
            "context": 1
        }))
        .expect("pattern read spec");
        let lines = vec![
            "alpha",
            "needle beta",
            "gamma",
            "filler",
            "needle delta",
            "omega",
        ];
        let (ranges, matches, truncated) = pattern_read_ranges(&lines, &specs[0]).expect("ranges");
        assert_eq!(ranges, vec![(1, 6)]);
        assert_eq!(matches, 2);
        assert!(!truncated);

        let outline = parse_read_file_specs(&json!({"path": "sample.py", "mode": "outline"}))
            .expect("outline spec");
        assert_eq!(outline[0].mode, ReadFileMode::Outline);
        assert!(outline[0].ranges.is_empty());
        assert!(!outline[0].used_default_range);
    }

    #[test]
    fn pattern_rejects_ambiguous_ranges_and_invalid_regex() {
        assert!(parse_read_file_specs(&json!({
            "path": "sample.txt", "pattern": "x", "start_line": 2
        }))
        .is_err());
        assert!(parse_read_file_specs(&json!({"path": "sample.txt", "pattern": "("})).is_err());
    }

    fn record_pending(receipts: &ReadReceiptScope, pending: Vec<PendingReceipt>) {
        for receipt in pending {
            read_receipts::record(
                &receipts.session_id,
                &receipt.path_key,
                receipt.digest,
                receipt.body_bytes,
                receipts.clock.expect("test scope carries a clock"),
            );
        }
    }

    /// 同线程里第二次读到逐字节相同的内容：正文换成提示，计数仍取自本次调用。
    #[test]
    fn identical_repeat_reads_return_a_notice_instead_of_the_body() {
        let scope = ReadReceiptScope::new(
            "fixture-receipt-repeat",
            read_receipts::ReadClock::from_rounds(Some(2), Some(4)),
            false,
        );
        let mut summary = json!({"mode": "slice", "effective_ranges": [[10, 12]]});
        let mut pending = Vec::new();
        let (first, hit) = reuse_unchanged_read_body(
            &scope,
            "/w/sample.txt",
            "sample.txt",
            "alpha\nbeta\ngamma".to_string(),
            &mut summary,
            false,
            &mut pending,
        );
        assert_eq!(first, "alpha\nbeta\ngamma");
        assert!(hit.is_none());
        assert!(summary.get("unchanged").is_none());
        assert_eq!(pending.len(), 1);
        record_pending(&scope, pending);

        let mut summary = json!({"mode": "slice", "effective_ranges": [[10, 12]]});
        let mut pending = Vec::new();
        let (second, hit) = reuse_unchanged_read_body(
            &scope,
            "/w/sample.txt",
            "sample.txt",
            "alpha\nbeta\ngamma".to_string(),
            &mut summary,
            false,
            &mut pending,
        );
        assert_ne!(second, "alpha\nbeta\ngamma");
        assert!(second.contains("10-12"), "{second}");
        assert_eq!(hit, Some("alpha\nbeta\ngamma".len()));
        assert!(pending.is_empty());
        assert_eq!(summary["unchanged"], json!(true));
        assert_eq!(summary["reused_from"]["user_round"], json!(2));
        assert_eq!(summary["reused_from"]["model_round"], json!(4));
    }

    /// 文件改过了、或模型显式要求重取时，正文照常返回；上下文压缩后回执作废。
    #[test]
    fn changed_content_and_fresh_reads_still_return_the_body() {
        let scope = ReadReceiptScope::new(
            "fixture-receipt-changed",
            read_receipts::ReadClock::from_rounds(Some(1), Some(1)),
            false,
        );
        let mut pending = Vec::new();
        let mut summary = json!({"mode": "slice", "effective_ranges": [[1, 2]]});
        let body = "alpha\nbeta".to_string();
        reuse_unchanged_read_body(
            &scope,
            "/w/changed.txt",
            "changed.txt",
            body.clone(),
            &mut summary,
            false,
            &mut pending,
        );
        record_pending(&scope, pending);

        let mut pending = Vec::new();
        let mut summary = json!({"mode": "slice", "effective_ranges": [[1, 2]]});
        let (changed, hit) = reuse_unchanged_read_body(
            &scope,
            "/w/changed.txt",
            "changed.txt",
            "alpha\nBETA".to_string(),
            &mut summary,
            false,
            &mut pending,
        );
        assert_eq!(changed, "alpha\nBETA");
        assert!(hit.is_none());

        // fresh=true：正文照常返回，即使内容一字未改。
        let fresh = ReadReceiptScope::new(
            "fixture-receipt-changed",
            read_receipts::ReadClock::from_rounds(Some(1), Some(2)),
            true,
        );
        let mut summary = json!({"mode": "slice", "effective_ranges": [[1, 2]]});
        let mut pending = Vec::new();
        let (forced, hit) = reuse_unchanged_read_body(
            &fresh,
            "/w/changed.txt",
            "changed.txt",
            body.clone(),
            &mut summary,
            false,
            &mut pending,
        );
        assert_eq!(forced, body);
        assert!(hit.is_none());

        // fresh 也登记回执：下一次普通读取引用的是这次（第 2 次模型轮次），
        // 而不是更早的那一轮。
        record_pending(&fresh, pending);
        let later = ReadReceiptScope::new(
            "fixture-receipt-changed",
            read_receipts::ReadClock::from_rounds(Some(1), Some(3)),
            false,
        );
        let mut summary = json!({"mode": "slice", "effective_ranges": [[1, 2]]});
        let mut pending = Vec::new();
        let (again, hit) = reuse_unchanged_read_body(
            &later,
            "/w/changed.txt",
            "changed.txt",
            body.clone(),
            &mut summary,
            false,
            &mut pending,
        );
        assert!(hit.is_some());
        assert_ne!(again, body);
        assert_eq!(summary["reused_from"]["model_round"], json!(2));
        assert!(pending.is_empty());

        // 压缩后：回执全部作废，下一次照常返回正文。
        read_receipts::invalidate_session("fixture-receipt-changed");
        let mut summary = json!({"mode": "slice", "effective_ranges": [[1, 2]]});
        let mut pending = Vec::new();
        let (after_compaction, hit) = reuse_unchanged_read_body(
            &scope,
            "/w/changed.txt",
            "changed.txt",
            body.clone(),
            &mut summary,
            false,
            &mut pending,
        );
        assert_eq!(after_compaction, body);
        assert!(hit.is_none());
        assert!(summary.get("unchanged").is_none());
    }

    /// 提示里的范围标签跟随提示语言；这里只断言结构（三种形态互不相同、
    /// 行窗口带出真实区间），不绑定某一种语言的文案。
    #[test]
    fn outline_and_indentation_receipts_label_the_read_shape() {
        let outline = read_range_label(&json!({"mode": "outline"}));
        let indentation = read_range_label(&json!({"mode": "indentation"}));
        let any = read_range_label(&json!({"mode": "slice", "effective_ranges": []}));
        let slice =
            read_range_label(&json!({"mode": "slice", "effective_ranges": [[1, 2], [9, 12]]}));
        for label in [&outline, &indentation, &any, &slice] {
            assert!(!label.trim().is_empty(), "{label}");
        }
        assert!(slice.contains("1-2, 9-12"), "{slice}");
        assert_ne!(slice, outline);
        assert_ne!(outline, indentation);
        assert_ne!(any, slice);
    }
}

#[cfg(test)]
mod write_result_tests {
    use super::*;

    /// 造一份 `write_file` 参数（不用字面量 JSON，避开转义与花括号）。
    fn write_args(path: &str, overwrite_binary: Option<bool>) -> Value {
        let mut map = Map::new();
        map.insert("path".to_string(), json!(path));
        map.insert("content".to_string(), json!("hello"));
        if let Some(flag) = overwrite_binary {
            map.insert("overwrite_binary".to_string(), json!(flag));
        }
        Value::Object(map)
    }

    /// The receipt must carry a path the model can quote verbatim, even when it
    /// wrote the file with a workspace-relative argument.
    #[test]
    fn abs_path_value_is_absolute_even_for_a_relative_target() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("nested/deep/out.gif");
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(&target, b"GIF89a").unwrap();
        let value = abs_path_value(&target);
        let text = value.as_str().expect("abs_path is a string");
        assert!(std::path::Path::new(text).is_absolute(), "{text}");
        assert!(text.ends_with("nested/deep/out.gif"), "{text}");
        assert_eq!(
            std::path::Path::new(text).canonicalize().unwrap(),
            dir.path().canonicalize().unwrap().join("nested/deep/out.gif")
        );
    }

    #[test]
    fn binary_extensions_need_an_explicit_confirmation() {
        // 误把图片当文本写：直接拒，并给出可程序化判断的错误码。
        let refused = validate_write_file_args(&write_args("assets/logo.png", None))
            .expect("二进制路径必须被拦下");
        assert_eq!(
            refused["error_meta"]["code"],
            json!("TOOL_WRITE_BINARY_GUARD")
        );
        assert_eq!(refused["data"]["binary_kind"], json!("png"));

        // 明确确认过才放行；文本文件不受影响。
        assert!(validate_write_file_args(&write_args("assets/logo.png", Some(true))).is_none());
        assert!(validate_write_file_args(&write_args("notes.txt", None)).is_none());
    }

    #[test]
    fn bom_survives_an_overwrite() {
        // 旧文件带 BOM、新内容没带：写入不该静默把编码标记弄丢。
        let bom = char::from_u32(0xFEFF).unwrap().to_string();
        let previous = bom.clone() + "alpha\n";
        let written = write_guard::preserve_bom(Some(&previous), "beta\n");
        assert_eq!(written, bom + "beta\n");
    }

    #[test]
    fn new_file_write_reports_all_added_lines() {
        let diff = build_write_diff(false, &PreviousContent::Absent, "first\nsecond\n");
        let receipt = write_receipt::build("sample.txt", "first\nsecond\n", false);
        let data = build_write_data(
            "sample.txt",
            13,
            false,
            false,
            0,
            Value::Null,
            &diff,
            &receipt,
            None,
            "",
            false,
        );
        assert_eq!(data["added_lines"], json!(2));
        assert_eq!(data["deleted_lines"], json!(0));
        assert_eq!(data["files"][0]["action"], json!("add"));
        assert_eq!(data["files"][0]["added_lines"], json!(2));
        assert_eq!(
            data["files"][0]["diff_blocks"][0]["header"],
            json!("new file")
        );
        assert!(data.get("content").is_none());
    }

    #[test]
    fn overwrite_write_diffs_middle_with_both_line_numbers() {
        let previous = PreviousContent::Text("alpha\nbeta\ngamma\n".into());
        let diff = build_write_diff(true, &previous, "alpha\nbeta two\ngamma\n");
        let receipt = write_receipt::build("sample.txt", "alpha\nbeta two\ngamma\n", false);
        let data = build_write_data(
            "sample.txt",
            21,
            false,
            true,
            17,
            Value::Null,
            &diff,
            &receipt,
            None,
            "",
            false,
        );
        assert_eq!(data["added_lines"], json!(1));
        assert_eq!(data["deleted_lines"], json!(1));
        let block = &data["files"][0]["diff_blocks"][0];
        assert_eq!(block["lines"][0]["kind"], json!("delete"));
        assert_eq!(block["lines"][0]["old_line"], json!(2));
        assert_eq!(block["lines"][1]["kind"], json!("add"));
        assert_eq!(block["lines"][1]["new_line"], json!(2));
        assert!(data.get("content").is_none());
    }

    #[test]
    fn unreadable_previous_content_degrades_to_counts_only() {
        let diff = build_write_diff(
            true,
            &PreviousContent::Skipped(DIFF_UNAVAILABLE_BINARY),
            "next\n",
        );
        let receipt = write_receipt::build("sample.txt", "next\n", false);
        let data = build_write_data(
            "sample.txt",
            5,
            false,
            true,
            4,
            Value::Null,
            &diff,
            &receipt,
            None,
            "",
            false,
        );
        assert_eq!(data["diff_unavailable"], json!(DIFF_UNAVAILABLE_BINARY));
        // 放弃 diff 时计数报 null：0 会被误读成「文件没变」。
        assert_eq!(data["added_lines"], Value::Null);
        assert_eq!(data["deleted_lines"], Value::Null);
        assert_eq!(data["hunks_applied"], Value::Null);
        assert!(data["files"][0]["diff_blocks"]
            .as_array()
            .expect("blocks")
            .is_empty());
        assert!(data.get("content").is_none());
    }

    #[test]
    fn truncated_slice_attaches_next_outline_and_suggested_ranges() {
        let content = "# 标题\n\n## 第一节\n正文\n\n## 第二节\n正文\n";
        let mut summary = json!({
            "mode": "slice",
            "read_lines": 3,
            "total_lines": 7,
            "used_default_range": true,
            "effective_ranges": [[1, 3]],
        });
        attach_next_outline(&mut summary, content, false, false);
        let outline = summary["next_outline"].as_array().expect("outline");
        assert_eq!(outline[0]["line"], json!(6));
        assert_eq!(outline[0]["text"], json!("## 第二节"));
        let ranges = summary["suggested_ranges"].as_array().expect("ranges");
        assert_eq!(ranges[0], json!([4, 7]));
    }

    #[test]
    fn untruncated_slice_does_not_attach_outline() {
        let mut summary = json!({
            "mode": "slice",
            "read_lines": 11,
            "total_lines": 11,
            "effective_ranges": [[1, 11]],
        });
        attach_next_outline(&mut summary, "## 第二节\n", false, false);
        assert!(summary.get("next_outline").is_none());
    }

    #[test]
    fn oversized_previous_content_is_never_read_for_diff() {
        let mut file = std::env::temp_dir();
        file.push(format!("wunder-write-diff-{}", std::process::id()));
        std::fs::write(&file, "small\n").expect("fixture");
        assert!(matches!(
            read_previous_for_diff(&file, (MAX_DIFF_SOURCE_BYTES + 1) as u64),
            PreviousContent::Skipped(DIFF_UNAVAILABLE_OVERSIZE)
        ));
        assert!(matches!(
            read_previous_for_diff(&file, 6),
            PreviousContent::Text(_)
        ));
        let _ = std::fs::remove_file(file);
    }
}

/// 端到端：同线程重复读同一窗口时，第二次只回提示；改文件、fresh、压缩后
/// 恢复返回正文。需要真实工作区与存储来走完整的 `read_files` 入口。
#[cfg(all(test, feature = "sqlite-storage"))]
mod read_receipt_scope_tests {
    use super::*;
    use crate::config::Config;
    use crate::lsp::LspManager;
    use crate::skills::SkillRegistry;
    use crate::storage::{SqliteStorage, StorageBackend};
    use std::sync::Arc;

    fn context_fixture<'a>(
        storage: Arc<dyn StorageBackend>,
        workspace: Arc<WorkspaceManager>,
        config: &'a Config,
        skills: &'a SkillRegistry,
        http: &'a reqwest::Client,
    ) -> ToolContext<'a> {
        let lsp_manager = LspManager::new(workspace.clone());
        ToolContext {
            user_id: "fixture-user",
            session_id: "fixture-read-receipts",
            workspace_id: "fixture-user",
            agent_id: None,
            model_name: None,
            user_round: Some(1),
            model_round: Some(2),
            is_admin: true,
            storage,
            orchestrator: None,
            monitor: None,
            workspace,
            lsp_manager,
            config,
            skills,
            gateway: None,
            user_world: None,
            cron_wake_signal: None,
            user_tool_manager: None,
            user_tool_bindings: None,
            user_tool_store: None,
            request_config_overrides: None,
            allow_roots: None,
            read_roots: None,
            command_sessions: None,
            event_emitter: None,
            http,
        }
    }

    #[tokio::test]
    async fn repeated_read_of_the_same_window_skips_the_second_body() {
        let root = tempfile::tempdir().unwrap();
        let storage: Arc<dyn StorageBackend> = Arc::new(SqliteStorage::new(
            root.path()
                .join("state.sqlite3")
                .to_string_lossy()
                .into_owned(),
        ));
        storage.ensure_initialized().unwrap();
        let workspace = Arc::new(WorkspaceManager::new(
            root.path().join("workspace").to_string_lossy().as_ref(),
            storage.clone(),
            0,
            &HashMap::new(),
        ));
        let target = workspace
            .resolve_path("fixture-user", "notes.txt")
            .expect("workspace path");
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(&target, "alpha\nbeta\ngamma\n").unwrap();

        let mut config = Config::default();
        // 本地运行时直连文件系统，测试不走沙箱容器。
        config.server.mode = "cli".into();
        let skills = SkillRegistry::default();
        let http = reqwest::Client::new();
        let context = context_fixture(
            storage,
            workspace.clone(),
            &config,
            &skills,
            &http,
        );
        let args = json!({"path": "notes.txt", "start_line": 2, "end_line": 3});

        let first = read_files(&context, &args).await.unwrap();
        assert_eq!(first["ok"], json!(true), "{first}");
        assert_eq!(first["data"]["content"], json!("beta\ngamma"));
        assert!(first["data"].get("reused_files").is_none());
        // 第 2-3 行已经读到文件末尾：不能再报“还有剩余”并把模型送去读第 4 行。
        assert_eq!(first["data"]["has_more"], json!(false), "{first}");
        assert!(first["data"]["next_line"].is_null(), "{first}");

        let second = read_files(&context, &args).await.unwrap();
        assert_eq!(second["data"]["reused_files"], json!(1));
        assert_eq!(second["data"]["files"][0]["unchanged"], json!(true));
        assert_eq!(
            second["data"]["files"][0]["reused_from"]["model_round"],
            json!(2)
        );
        let notice = second["data"]["content"].as_str().expect("notice");
        assert!(notice.contains("lines 2-3"), "{notice}");
        assert!(!notice.contains("gamma"), "{notice}");

        let forced = read_files(
            &context,
            &json!({"path": "notes.txt", "start_line": 2, "end_line": 3, "fresh": true}),
        )
        .await
        .unwrap();
        assert_eq!(forced["data"]["content"], json!("beta\ngamma"));

        std::fs::write(&target, "alpha\nBETA\ngamma\n").unwrap();
        let changed = read_files(&context, &args).await.unwrap();
        assert_eq!(changed["data"]["content"], json!("BETA\ngamma"));

        read_receipts::invalidate_session("fixture-read-receipts");
        let after_compaction = read_files(&context, &args).await.unwrap();
        assert_eq!(after_compaction["data"]["content"], json!("BETA\ngamma"));
        assert!(after_compaction["data"].get("reused_files").is_none());
    }
}
