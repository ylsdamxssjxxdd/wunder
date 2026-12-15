---
title: Scheduled Tasks
summary: Have the agent run work at a given time, after a delay or on a recurring schedule: natural-language times, one-shot jobs that delete themselves, main-thread and isolated execution, task management, and scheduler-disabled handling.
updated_at: 2026-12-15
---

# Scheduled Tasks

Use scheduled tasks when something repeats on a fixed rhythm or should run once at a chosen time: a daily summary, a weekly report, or a build check a few minutes from now. Use it only for reminders, recurring work or timed actions the user explicitly asks for; do not use it to poll background commands or subagents, which notify automatically when finished.

## Typical requests

- "Remind me every day at 9:00 to summarize yesterday's error log, and send the result back to this thread."
- "Check whether the build succeeded in three minutes."
- "Generate last week's report in an isolated thread every Monday at 10:30 and return the result."
- "Move the daily 9:00 task to 9:30."
- "Pause that inspection task and turn it back on in a few days."
- "Run the weekly report task once right now."
- "List scheduled tasks and show whether the scheduler is on."

## Task execution and confirmation

Creating a task returns its job id, bound thread, schedule rule and next run time. Later update, query, enable, disable, delete and run-now actions all use this id; do not pass one on creation. A task binds to the thread where it was created; switching pages, opening threads or making another thread active does not change the binding. If the bound thread is archived or deleted, or its agent no longer matches, the task fails clearly instead of picking another thread.

There are two execution modes. Main-thread mode runs in the bound thread and, when triggered, interrupts the current turn like a user interjection so the timed task can run, while preserving user messages that were already queued. Isolated mode opens a clean child thread under the bound thread, marks it as a scheduled run, archives it after the run, and posts the result back to the bound thread as a separate completed round instead of feeding it to the model as a new user instruction. Scheduled runs keep the user's and agent's approval mode, model, tool capability and workspace configuration; an agent that requires approval does not become fully automatic just because a timer fired.

The same recurring task has at most one execution at a time. Even if it is set to every second while each run takes much longer, executions do not pile up concurrently. Missed intervals are skipped or collapsed and the next run is scheduled from the current time, keeping the latest rhythm instead of replaying every missed tick.

One-shot jobs use "in 3 minutes", "after 2h" or an absolute time with a timezone, are stored as an at-time schedule and delete themselves by default after success. Recurring jobs accept "every 5 minutes", "daily at 09:00", "每周一 10:30", English or Chinese natural language, and cron expressions. Structured time rules can specify a timezone. The minimum interval is 1 second. When both natural text and a structured schedule are given, the structured rule wins.

## Actions and parameters

Actions: `add`, `update`, `remove`, `enable`, `disable`, `get`, `list`, `run`, `status`.

- `job_id`: omit when creating; use the id from the creation result afterward.
- `name`: display name.
- `schedule_text`: natural language or cron text, in Chinese or English, including one-shot delays and absolute times.
- `schedule`: structured rule with `kind` (`at` / `every` / `cron`): `at` takes ISO 8601, `every` takes milliseconds (minimum 1000, optional first-run anchor), `cron` takes an expression and optional `tz` such as `Asia/Shanghai`.
- `message`: content sent to the agent when the job fires.
- `session`: `main` (runs in the bound thread) or `isolated` (runs in a child thread and posts the result back).
- `enabled`: whether the job starts enabled.
- Advanced fields such as delete-after-success and dedupe keys can be set; defaults suit everyday use.

## When something goes wrong

- **Invalid parameters or time rule**: check that the time text is complete and cron fields are all present; keep only one of the two rule forms. The minimum interval is 1 second and shorter ones are rejected.
- **Created but never fired**: check the job's bound thread, enabled state, last result and last error in the list. Confirm the bound thread is not archived or deleted and its agent matches. The scheduler status is included in query results.
- **Server says the scheduler is off**: create, update, enable and manual run return an explicit error, while list still reads and shows scheduler status. Ask an administrator to enable scheduling and reload the configuration or restart the service.
- **Immediate run is accepted with no result yet**: `run` triggers asynchronously; queued only means accepted. End the current reply and let the job run in its bound or isolated thread; check status and last result in the list rather than polling in the same turn.
- **Execution blocked on approval**: scheduled runs never skip approval. Handle the pending approval in the bound thread or approval prompt, or adjust the agent's approval level.
- **Times are shifted by hours**: the cron expression uses the wrong timezone; set `tz` explicitly. Natural-language local times use the system timezone, so cross-timezone jobs should use an absolute time or explicit timezone.
- **Result missing**: main-thread results live in the bound thread; isolated results post back to the bound thread, with the raw run in the corresponding thread log. Check whether you switched workspace or thread.
