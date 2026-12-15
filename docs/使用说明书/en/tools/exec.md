---
title: Run Commands
summary: Run commands and scripts in the workspace, inspect output, continue long-running commands in the background, write stdin or interrupt, and use the right shell on each platform.
updated_at: 2026-12-15
---

# Run Commands

Builds, tests, dependency installs, temporary scripts and existing command-line tools all run through this tool. For small file changes use Text Edit inside [Workspace Files](workspace-files.md); to inspect code, read it with Workspace Files instead of starting a command.

## Typical requests

- "Run the unit tests and list the key failure messages with the failing test names."
- "Install dependencies and start the dev server without blocking this conversation."
- "Write a Python script to count rows in every CSV under `data/`, save it, run it, and give me the totals."
- "Check whether port 8080 is in use and which process holds it."
- "If that build is still running, wait for it to finish and tell me the exit code."

## Running and confirmation

A call waits for a while first — 10 seconds by default, adjustable from 50 ms to 30 seconds. A command that finishes earlier returns its complete result immediately, including exit code, stdout and stderr. If it is still running when the window ends, the result carries a command session id and the output so far, and the command keeps running in the background. The wait window only controls when control returns; it never kills the process.

A non-zero exit code is normal result data, not a tool failure, and collected output is still returned. Very large output keeps a bounded preview and says it was truncated; when needed, the full result is saved as a paged result handle you can continue reading.

Sensitive output follows the current approval level. Stopping the current thread terminates running commands in that thread and its child threads, but does not undo files already written. If an identical command is already running in the same thread, calling it again reuses that session instead of starting a second copy — important for programs with single-instance locks.

## Long-running and interactive use

No explicit background declaration is needed: when the wait window expires, the command naturally becomes a background session. You can also ask for background execution explicitly; it returns a session id immediately and notifies when finished, so you can continue other work or end the turn.

Continue the same command with the session id returned by Run Commands:

- Read new output only, waiting up to a window; returns early when new output arrives.
- Write input to stdin, including a newline when answering a line prompt. A session started non-interactively has no writable stdin and says so explicitly; put the input into the command itself (for example via a `printf` pipe) and run it again.
- Send an interrupt character to terminate the command; works even without writable stdin, and keeps output produced so far.
- Pass the sequence you already saw to retrieve only newer output, useful for a truncated or partially shown middle section.
- Wait until the process exits, suitable for multi-minute builds and renders; one call can wait up to 5 minutes, so one or two calls usually finish the job. Or wait for new output to monitor progress.

Without a session id, the tool lists this thread's command tasks with id, status, elapsed time and output tail, showing whether a command is still running without touching any session or guessing from the system process list. An already-exited session is not an error; it still returns the last output and exit code. Do not rerun a command just to read its result.

## Parameters at a glance

- `content` (required): the command text. `workdir` (optional) accepts workspace-relative paths only.
- `yield_time_ms`: initial wait, default 10000, range 50–30000.
- `description`: short action title shown in the interface, written as a concise active phrase.
- `run_in_background`: return a session id immediately for genuinely long work; keep short commands in the foreground.
- Command session: `command_session_id`, `chars` (write input, or interrupt/close input), `yield_time_ms`, `after_seq`, `wait_for` (`exit` / `output`). Defaults are 1 second for a plain poll, 30 seconds for waiting on output, 60 seconds for waiting on exit, all capped at 5 minutes; 0 reads immediately.

## Shell by platform

- **wunder Desktop on Windows** prefers the bundled PowerShell 7, falls back to the system Windows PowerShell (2.0 on Win7, 5.1 on Win10/11), and only then to `cmd.exe`. The bundled PowerShell is found even before supplement initialization finishes. Settings can explicitly select `cmd` or another PowerShell executable.
- **wunder Desktop on Linux / macOS** uses bash with pipe-failure propagation enabled, so a failed stage in a pipeline is not hidden by the last command succeeding.
- **wunder Android** uses the system POSIX shell with a slimmed-down tool set. Invoke scripts as `sh script.sh` or `python script.py` and do not rely on bash arrays or uninstalled tools.

The tool description states which shell is active and the agent writes syntax accordingly. To use another interpreter explicitly, call it inside the command, for example `pwsh -NoProfile -Command` under `cmd`.

## Long scripts and heredocs

Do not put long scripts into a command via a heredoc, especially long one-off scripts: if the content is truncated, the shell receives half a script. An unclosed heredoc is rejected and nothing runs. Write multi-line scripts into the workspace with [Workspace Files](workspace-files.md), then execute the file.

## When something goes wrong

- **Command not allowed or needs approval**: review the approval scope; rejecting prevents execution. If permissions are insufficient, ask an administrator to adjust policy instead of trying to bypass it.
- **Workdir missing or not a directory**: check the relative path against the current workspace and list the directory first.
- **Command not found or syntax incompatible**: check the shell named in the result and rewrite for that shell, or call the needed program explicitly.
- **No exit after a long wait**: list the thread's command tasks to check status, then choose to read new output, write input or interrupt. Do not resubmit the same command just to wait.
- **Exit code 141 or "broken pipe" on stderr**: a downstream `head`, `cut` or `grep -q` closed the pipe early; this is not a failure of the command itself. Remove the truncating stage when full output is needed.
- **Output truncated**: follow the prompt to page through the saved result handle, or narrow the output (print only the last 200 lines, or filter errors first).
- **Timeout**: timing out does not terminate a running process. Continue waiting or interrupt through the command session; collected output is kept.
