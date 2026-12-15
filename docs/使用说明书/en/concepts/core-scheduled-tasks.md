---
title: Scheduled Tasks
summary: The three schedule kinds, two delivery modes, execution guarantees, and configuration, verification, and troubleshooting steps for Desktop, Cloud, and Android.
updated_at: 2026-12-15
---

# Scheduled Tasks

A scheduled task starts a new execution turn in its bound thread at a specified time, after a delay, or on a recurring schedule. Definitions are persisted in storage and a background loop claims them when due, independent of which session or page you are viewing. Every run is recorded, so you can answer "did it run, did it succeed, and when is the next run?" Restarting the process or switching pages does not lose tasks.

It does not occupy the current thread's turn, which makes it suitable for periodic summaries, reminders, and timed checks. Do **not** use it to poll a background command or wait for a subagent — those wake the thread automatically when they finish. Use scheduled tasks when the user explicitly asks for a timed reminder or recurring execution. Natural-language phrasing and tool parameters are covered in [Scheduled Tasks tool](../tools/schedule-task.md).

## Where to configure

| Surface | Entry | Notes |
| --- | --- | --- |
| Desktop | Settings → Scheduled tasks | Calls the local scheduler in-process; creates one-off, fixed-interval, and cron jobs |
| Cloud | Settings → Scheduled tasks | Server-side scheduling; the GUI creates one-off and repeating-interval jobs, while cron can be created through the tool or API |
| Android | Settings → Auxiliary → Scheduled tasks | Local scheduling with all three kinds; while the app is in the background, the system JobScheduler wakes it periodically |
| Tool | Ask the agent to use `定时任务` (alias `schedule_task`) | Shares the API handler; can run on the bound thread or in an isolated thread |
| API | `/wunder/cron/*`, 12 endpoints | User-facing, isolated by user ownership |
| CLI | None | The local engine explicitly disables the scheduler at startup, and there is no related slash command |
| Admin | No user-level task page | Exists only as a template configuration under preset agents |

Configure scheduling on Desktop, Cloud, Android, or the Server side; the Admin does not manage individual users' tasks.

## Create a task (Desktop / Android)

1. Open the **Scheduled tasks** page listed above and click **+** (New task).
2. Choose a **workspace**: the task runs in that workspace, and selection is required.
3. Enter the **execution message**: what the agent receives when the task fires. Desktop and Android also let you set an optional **task name**; when left blank, the first 40 characters of the message are used. Android's create form defaults a one-off task to five minutes from now.
4. Pick the **trigger type**:
   - **One-off**: enter `YYYY-MM-DD HH:MM` in local time.
   - **Fixed interval**: enter a positive integer and choose seconds / minutes / hours / days; the total interval must be between 1 second and 1 day.
   - **Cron expression**: enter a 5–7 field expression and an optional named timezone (for example `Asia/Shanghai`); leaving the timezone blank uses the local timezone.
5. Turn **Enabled** and **Delete after run** on or off as needed. Delete after run removes the job after one successful run; a one-off job is always auto-disabled after it runs, deletion or not.
6. Click **Save**. The list refreshes immediately and shows the task, its schedule summary, and the next run time.

> Jobs created in the GUI always run on the bound thread (`main`). To run on an isolated thread and post the result turn back to the bound thread, have the agent create the job with the tool or call the API with `session` set to `isolated`.

## Create a task (Cloud)

1. Open **Settings → Scheduled tasks** and click **New task**.
2. Choose a **workspace**, enter the trigger message, and pick the send time.
3. Choose **One-off** or **Repeat**. For a repeating task, enter a positive integer "every N minutes / hours / days"; the converted interval must not exceed 1 day (the smallest unit is minutes).
4. Submit; the task is enabled immediately. Select a task in the left list to **Run now**, toggle it, or delete it. The right side shows the schedule, trigger message, next run, and run history. The task list loads in pages of 200.

The Cloud GUI creates only one-off and fixed-interval jobs. Use the conversation tool or the `/wunder/cron/*` API for cron expressions or isolated execution.

## Create through conversation

Tell the agent what to do and when, for example:

- "Every day at 9am, summarize yesterday's error logs and post the result back to this thread."
- "Check whether the build succeeded in 3 minutes."
- "Every Monday at 10:30, generate last week's report in an isolated thread and bring the result back."

The agent calls the `定时任务` tool and receives a task ID, bound thread, schedule, and next run time. Do not pass a task ID when creating; use the returned ID for later updates, lookups, enable/disable, deletion, and immediate runs. Natural language accepts "every 5 minutes", "daily at 9am", "weekdays at 6pm", "in 30 minutes", and cron expressions; when both natural language and a structured schedule are given, the structured schedule wins. If the input cannot be parsed, the error lists accepted formats.

## Manage and verify

### What the task page does

- **List and switch**: each row shows the name, schedule summary, next run, and an enable switch. Turning the switch off stops triggers while keeping configuration and history.
- **Expand details**: shows the bound workspace, last status, trigger message, and last error. Tap a row on Android; select a task on Desktop to use the right-hand detail pane.
- **Edit**: change name, message, schedule, workspace, enabled state, or delete-after-run.
- **Run now**: triggers asynchronously. A `queued` response only means accepted, not finished; do not poll it in a loop inside a turn. Check run history after it settles.
- **Run history**: the most recent records (up to 200 on Desktop and Android, 100 on Cloud), showing status (success / running / failed / skipped), trigger (schedule / manual), creation time, duration, and the summary and error (Android truncates each of summary and error to 160 characters).
- **Delete**: removes the task and its existing run records, with a confirmation.

### Confirm that a task actually ran

1. Check that the **next run** on the task row advances. A one-off task should show as disabled after it runs (or disappear if delete-after-run is on).
2. Open **Run history** and confirm a new record with status success or failed; failed records carry the error reason.
3. Check the bound thread for the result:
   - In **main** mode, the result appears in the bound thread like a turn started by an interjection.
   - In **isolated** mode, a child thread labeled "定时任务执行" is created and archived after the run; its result is posted back to the bound thread as a completed turn, not fed back as a new user instruction. The original process stays in the child thread log.
4. If the bound thread has been archived or deleted, or its agent no longer matches, the task fails explicitly and records the reason rather than substituting another thread.

### Android background behavior

Android hands due tasks to the system JobScheduler: on app launch, device boot, or package update it registers a persisted periodic job about every **15 minutes**. When it fires, a headless `:background` process starts the engine, claims and runs due jobs for at most **300 seconds**, then exits. Unfinished jobs keep their lease for a later wake, and the separate process leaves the UI engine's state untouched.

So on Android:

- JobScheduler is not an exact alarm; Doze, battery optimization, and vendor background policies can delay it. For timelier runs, allow background activity under **Settings → Permission management → Battery optimization**.
- If the user force-stops the app in system settings, JobScheduler will not wake it; reopening the app re-registers the job.
- A background wake opens no UI; the result is written to the bound thread (Android GUI-created tasks are bound to the main thread). Reopen the app and check the thread and run history. See [Android interface](../forms/android-ui.md).

## Schedule specification

`kind` is one of `at`, `every`, or `cron`.

| Kind | Semantics | Input | Bounds |
| --- | --- | --- | --- |
| `at` | One-off point in time | RFC3339 timestamp; GUI input uses local time | Must be in the future, at most 365 days ahead; auto-disabled after running (disabled with a reason on failure) |
| `every` | Fixed interval | `every_s` (GUI) or `every_ms` (API/tool), with an optional anchor time | 1,000 ms ≤ interval ≤ 86,400,000 ms (24 hours) |
| `cron` | Recurring expression | 5–7 field expression plus an optional timezone | Fields accept only digits and `* / - , ?`; the timezone is parsed as a named timezone, defaulting to the local timezone |

- Task names are at most **128** characters; trigger messages at most **16,384** characters.
- For one-off jobs, `delete_after_run` defaults to `true` when created through the tool, API, or Cloud (the job deletes itself after success). On Desktop and Android create forms, the **Delete after run** switch defaults to off and must be turned on manually. Even when not deleted, a one-off job is auto-disabled after it runs.
- A recurring job runs at most one instance at a time. If one run takes longer than the interval, missed intervals are skipped or collapsed and the next run is pushed forward from now; missed firings are not replayed.
- A job binds to the thread where it was created; switching pages, opening other threads, or working in another thread does not change the binding.

`session` has two values:

| Value | Behavior |
| --- | --- |
| `main` (default) | Interrupts the bound thread and runs there like a user interjection; queued user messages are not removed |
| `isolated` | Creates a child thread for each run (labeled "定时任务执行" and archived after running), then posts the completed result turn back to the bound thread |

## Execution guarantees

In multi-instance deployments a **lease** prevents duplicate execution: when a task is claimed, the runner's identity, a run token, and a lease expiry are written, and the lease is renewed by heartbeat while the run lasts; if the process crashes, the lease expires and another instance can claim the task. Each record also carries a dedupe key and a consecutive-failure count, and writes down why it was disabled.

Default scheduling parameters:

| Parameter | Default |
| --- | --- |
| Max concurrent runs | 1 |
| Poll interval | 1000 ms |
| Max idle sleep | 5000 ms |
| Idle retry | 2000 ms |
| Max busy wait | 120 seconds |
| Lease lifetime / heartbeat | 300 seconds / 60 seconds |
| Consecutive-failure auto-disable threshold | 5 |

After a failure, backoff steps up with the consecutive-failure count: **30 seconds → 60 seconds → 5 minutes → 15 minutes → 1 hour**, then stays at the last step. On reaching the failure limit the task is auto-disabled with a written reason; re-enabling resets the failure count.

With the master switch off (`cron.enabled=false`), writes are rejected: add and update are accepted only when the job is explicitly saved as disabled (`enabled=false`), while enable and run return a clear error. Status, list, single detail, run records, delete, and disable remain available for review and cleanup.

## Troubleshooting

- **Did not run at the scheduled time**: check that the task is enabled, its next run, last status, and last error; verify the bound thread is not archived or deleted and the agent still matches; finally check the scheduler master switch.
- **Android runs noticeably late or not at all**: JobScheduler may defer under Doze, power saving, or vendor policies; exempt the app from battery optimization. If the app was force-stopped, reopen it to re-register the job. One background wake runs for at most 300 seconds, so long work may span multiple wakes.
- **Run now only returns accepted**: this is an asynchronous trigger; `queued` only means accepted. End your reply and inspect run history on the task page rather than polling in the same turn.
- **Save fails**: check that a workspace is selected, the fixed interval is between 1 second and 1 day, the cron expression is non-empty with 5–7 fields, and a one-off time is in the future. Android shows the concrete error in the form, and Desktop reports it in the status message.
- **Task auto-disabled after repeated failures**: run history has the failure reason; fix the workspace, model, or approval issue and re-enable to reset the count.
- **Run is stuck on approval**: scheduled runs inherit the owning user's and agent's approval mode and do not become fully automatic just because they were scheduled. Handle the pending approval in the bound thread or change the approval mode.
- **Time is off by hours**: give cron an explicit timezone. Natural language and GUI input parse in local time; for cross-timezone jobs, specify a timezone or an RFC3339 absolute timestamp.
- **Result not found**: a main-mode result is in the bound thread; an isolated-mode result turn returns to the bound thread and the original process is in the child thread. Make sure you are in the right workspace and thread.
- **No scheduled tasks in the CLI**: by design; the local engine disables the scheduler. Use Desktop, Android, or Cloud instead.
