---
title: Skill Call
summary: Have the agent load an installed skill and follow its workflow, read resource pages on demand, and handle missing or ambiguous skill names and truncated output.
updated_at: 2026-12-15
---

# Skill Call

A skill packages a working method: an instruction document plus scripts and resources read on demand. When the user names a skill or the request matches a skill's description, the agent calls the skill first and follows its workflow instead of improvising.

## Typical requests

- "Use the 公文写作 skill to turn this notice into the official document format and output a Word file."
- "Follow the 图纸设计 skill to draw this system structure as an architecture diagram."
- "Use the 文稿校对 skill to check `report.docx`, keep its formatting, and highlight the changes."
- "Read only the storyboard-table section of the 知识短片 skill for now; do not start production."

## After loading

One call returns the skill instructions and a resource list from the skill folder, so the agent knows which extra files it can read. Path placeholders in the instructions are resolved to the skill's real root directory; when a script is needed, the agent follows the entry order specified by the skill. Long instructions are paged and the agent continues with the returned cursor instead of reloading the whole skill.

Users do not build these arguments by hand. To confirm the skill loaded, expand "Work process": the first tool call should be Skill Call, and its summary should carry the skill name and resource list.

## Parameters at a glance

- `name`: exact name of an installed skill, required. When the user names a skill or the request matches its description, this must be the first tool call; no directory listing, file search or command before it.
- `action`: `load` by default, returning the skill body and resource index in one call; `read` reads one bounded page of a skill resource; `manifest` returns only metadata and one page of the resource index for very large skills.
- `path`: resource path inside the skill; defaults to the skill file `SKILL.md`.
- `section`: Markdown heading whose section should be read.
- `start_line`, `line_limit`: line-based read; whole-skill load defaults to 800 lines, single-resource read defaults to 160, maximum 800.
- `cursor`: continuation cursor from the previous content page; cannot be combined with a section, start line or full read.
- `bytes_limit`: UTF-8 byte budget per page; default 49152 for load, 16384 for read, maximum 65536.
- `manifest_cursor`: resource-index page cursor, only for `action=manifest`.

## When something goes wrong

- **Skill missing or ambiguous**: check the exact skill name, and confirm in agent settings that the skill is installed and enabled. Write the full name when several skills have similar names.
- **Body or resource unreadable**: check that the skill folder is complete and its instruction file is readable; reinstall if the folder was moved or damaged. This is an immediate error, not a background task.
- **Output truncated**: the result includes a truncation flag and continuation cursor. Continue with the same resource path and cursor. If the resource changed between reads, the old cursor becomes invalid and the read must restart.
- **Section not found**: the section name must match the heading text. Remove extra punctuation and retry, or switch to a line-based read.
- **Skill script failed**: loading instructions does not guarantee the script runs. Scripts run as subprocesses with a timeout and permission boundary. Check the script output, entry script existence, arguments and dependencies. Install, naming and ownership rules are on [Skills](skills.md).
