---
title: Workspace Files
summary: Find files, search content, read ranges, edit precisely, batch replace, undo or redo, and rewrite whole files in the local workspace, with confirmation details and common error handling.
updated_at: 2026-12-15
---

# Workspace Files

You do not need to memorize tool names to work with files. State the folder, filename, text to find or location to change, and the agent chooses list, search, read, edit or write. File operations stay inside the current workspace (plus any external directories an administrator allows). wunder Cloud writes to its cloud workspace; wunder Android writes inside the app's private directory.

## Typical requests

- "Show the files and folders in the current directory without entering `node_modules`."
- "Search `src` for every call to `loadConfig` and include two lines of context."
- "Read only lines 40 to 80 of `docs/plan.md` instead of the whole file."
- "Change port 8080 to 9090 in `config/app.toml`, and show me the diff before writing."
- "Rename every `old_name` to `new_name` in `src/utils.py`."
- "Insert a comment after line 20, using the surrounding code for context."
- "Undo the last change to `demo.py`; it is wrong."
- "Create `deliverables/notes.md` and put the conclusions we just reached into it."

For small code changes the agent reads the relevant range and uses precise replacement. Use whole-file write for creating or replacing a file, and [Run Commands](exec.md) when the change needs regex or complex conditions. PDF, Word, Excel, images and other binary or rich-text formats should not be edited as plain text; convert them or use the appropriate processor.

## Confirming the change

- An edit receipt reports the file, what matched, how many replacements were made, changed line numbers, and a bounded diff. A diff or "unchanged" result is more reliable than a sentence saying it was updated.
- Asking to preview before writing, or running with `dry_run`, returns validation and a diff preview without writing, creating directories or marking the workspace version.
- Writing identical content returns "unchanged" and does not write again.
- Before overwriting an existing file, a snapshot is kept under the workspace's `temp/.history/`. Undo and redo use this history. Repeated undo walks back one state at a time; writing after an undo discards the redo branch.
- After a change, ask the agent to read the target range back or run a validation command to confirm the contents on disk.

## Ways to edit text

Precise replacement is the default: provide the original text and the new text. The original must match exactly once in the file; replacing every match requires explicitly asking for "replace all". Copy the original from the file without line numbers added by a viewer.

A failed match does not guess. Matching relaxes step by step from exact, trailing whitespace, block indentation, inline whitespace, to all whitespace ignored, but only whitespace differences are tolerated. Different numbers, identifiers, quotes or case still fail and return the three most similar snippets with line ranges and a line-by-line difference. LF and CRLF differences are normalized to the target file's newline style.

Batch multiple changes in one call: provide a file path and a list of replacement steps applied in order, written to disk once. By default any miss cancels the whole batch and reports each missed step; you can also ask to keep the successful matches and report the misses. A batch holds at most 64 steps.

Line-range replacement suits whole-block rewrites. Give a start line, end line and new content; lines are 1-based and both ends are included. If the file changed since it was read and line numbers drifted, attach the first line of the range as an anchor. A matching anchor shifts the range as a whole and reports the actual range and shift; a missing or ambiguous anchor is rejected. Do not combine ranges with literal replacement.

Other forms:

- Insert after an existing line; line numbers start at 1, 0 means the beginning of the file. The file's newline style is preserved and no extra blank line is added.
- Create only when the target does not exist; an existing target fails, so use edit or whole-file overwrite.
- View numbered text with optional range; an end line of -1 reads to the end. Directories can be listed up to two levels deep.
- Undo or redo takes only the file path and moves one step through write history. Reaching the oldest version is reported explicitly, so a bad edit does not need manual reconstruction.
- A multi-file patch can add, delete, move files and include several hunks. Paths live inside the patch and no separate file path is needed. Do not mix a patch with subcommands or replacement fields. Preview first when matching is uncertain.

## Parameters at a glance

- List: `path`, `max_depth` (default 1 level), `top_level_only`, `folders_first`, `limit` (up to 500), `cursor`, `exclude`, `include_ignored`. By default it skips `.gitignore` entries and dependency or build directories such as `node_modules`, `target` and `.cargo`.
- File match: a glob `pattern`, optional `path`, `exclude`, `include_ignored`, and `offset`. Matches sort newest-modified first; each page holds at most 32 paths.
- Search content: `query` (or `pattern`), `path`, `glob`, `include`, `exclude`, `query_mode` (`literal` / `regex`), `case_sensitive`, `context_before`, `context_after`, `context_matches`, `max_matches` (1–2000), `offset`, `timeout_ms` (up to 120 seconds), `mode` (`content` / `paths`), `files_only`, `search_binary`. A single matching line over 400 characters is truncated and marked; truncated results say whether the match limit, file limit or timeout was hit.
- Read file: `path`, `start_line`, `end_line`, `offset`, `limit`, `mode` (`slice` / `indentation` / `outline`), `pattern`, `query_mode`, `case_sensitive`, `context`, `output_budget_bytes`, `fresh`. It returns at most 500 lines and 16 KiB by default, and tells you when to continue. Outline mode lists Markdown headings and common code declarations first; indentation mode reads the block around a line; pattern mode locates a regex with surrounding lines in one call. You can also page through a saved large tool result by byte offset and literal search.
- Text edit: `file_path`, `old_string`, `new_string`, `replace_all`; batch with `edits` (each has `old_string`, `new_string`, optional `replace_all`) and `on_miss` (`stop` / `continue`); ranges with `start_line`, `end_line`, `anchor`; subcommands with `command` (`view` / `create` / `str_replace` / `insert` / `undo_edit` / `redo`), `file_text`, `insert_line`, `view_range`; multi-file patches with `input`; every write form accepts `dry_run`.
- Write file: `path`, `content`, `dry_run`. `content` is required; an explicit empty string clears the file.

## When something goes wrong

- **File or folder not found**: check that the relative path is based on the current workspace; the same filename may live in another subfolder. Ask the agent to list the directory first.
- **Path rejected**: paths outside the workspace, `..` segments and symlinks leaving the workspace are blocked. An administrator must widen the allowed roots when external access is genuinely needed; do not try to route around it.
- **Replacement did not match**: correct the original text using the most similar snippets returned. If still uncertain, switch to a line-range replacement and confirm the actual range. Repeating identical arguments will not fix a mismatch.
- **Multiple matches**: the result gives the count and up to 8 line numbers. Add surrounding context to make the match unique, or explicitly ask for replace all.
- **Batch partially failed**: by default nothing is written; fix the reported misses. When keeping successful matches, check which steps were not applied.
- **Empty file, directory or encoding problems**: editing accepts readable UTF-8 text files. A directory target, corrupt file or missing permission fails immediately; check the file type and permissions.
- **Undo reports the oldest version**: local write history has no earlier state. Ask the agent to fix the current content or restore from a backup.
