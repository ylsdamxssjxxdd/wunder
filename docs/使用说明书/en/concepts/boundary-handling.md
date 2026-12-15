---
title: Recover after an interrupted task
nav_title: Recover and retry
summary: Check the last action before deciding what to retry. A dropped connection, a cancellation and a failed tool call need different checks.
updated_at: 2026-12-15
---

# Recover after an interrupted task

## Connection lost or task stopped

1. Reopen the original thread and check the last tool result and [task status](presence-and-runtime.md). Remote work may still be running.
2. Inspect the saved copy, check the recipient's inbox or look up the submitted record. A missing confirmation does not mean the action failed.
3. Retry only missing work. For example: “Check the output folder. The first two files are saved. Only create the missing third file. Do not overwrite anything.”

## A tool failed

- **File not found**: Check the folder, extension and device. [List the files](../tools/workspace-files.md) before reading one.
- **Permission denied**: Check for declined approvals or a file outside the authorized folder. Move a copy into the permitted folder rather than granting access to an entire drive.
- **Partial output**: Check whether the command has finished. Save long results to a file and read them in sections. Don't rerun a command that changes data just to see the last few lines.

## A conversation is too long or a requirement was missed

[Context compression](core-context-compression.md) can replace earlier messages with a summary. Restate exact requirements and identify the files and sections to reread. If the limit persists, start a new thread with a short handover of decisions, pending steps and input and output paths instead of pasting the entire log.
