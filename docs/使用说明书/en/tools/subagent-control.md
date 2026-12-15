---
title: Subagent Control
summary: The 11 actions and dispatch parameters of `subagent_control`, context inheritance rules, single versus batch dispatch, wait and report semantics, and target resolution with its per-call caps.
updated_at: 2026-11-29
---

The tool is `subagent_control`. A subagent is a unit of work the main agent creates temporarily: it dispatches one task thread and reclaims it once the task ends. This is currently the only form of collaboration. All of these actions hang off the current thread; creating, switching, and archiving threads themselves is a separate matter, handled by [Thread Control](/docs/en/tools/thread-control/).

## Actions

Each call specifies one action. Actions use closed, action-specific field branches; cross-action fields are rejected (for example, `list` cannot receive `message`, and `spawn` cannot receive `wait_seconds`).

- `list`: list the child threads under a parent thread.
- `history`: read the message history of a child thread.
- `send`: append a round of instructions to a child thread.
- `report`: a child thread reports back to its parent (only a subagent can do this).
- `spawn`: dispatch one subagent.
- `batch_spawn`: dispatch a batch at once, with a strategy and handling for the remaining branches.
- `status`: read a target's current snapshot without waiting.
- `wait`: wait until the completion condition is met or a timeout occurs.
- `interrupt`: cancel a run.
- `close`: close a session, optionally cascading.
- `resume`: restore it to active; with a message it is the same as one append instruction.

When no target is given, the current session is treated as the parent thread by default; you can also point at a target using a dispatched run id, session id, or batch id.

When dispatching, you can also specify:

- `session_name`: the child thread's name. It is persisted as the child session title and shown in the subagent list, timeline and detail header, so name the work (for example "Input format check") rather than the role. When omitted, the first line of `task` is used; `label` is still accepted as the historical alias.
- `agent_id`, `model`: override the subagent or the model it uses; both are checked against the current user's agent ownership.
- `run_timeout_seconds`: the time limit of a single run; it no longer doubles as the parent's synchronous wait duration.
- `run_in_background`: `true` by default — the call returns `accepted` immediately and completion auto-wakes the parent thread; set it to `false` only when this turn's next step needs the result, which blocks the turn until the child finishes.
- `fork_turns`: copy the most recent rounds of user context, 0–16, 0 by default.
- `context_summary`: attach a background summary.
- `cleanup`: how to wrap up, `keep` (the default) or `delete` (runtime state is cleaned up and the child is closed; its history remains inspectable).

## Context inheritance

The copied context and background summary are reference data and never change the subagent's system prompt: the parent thread's most recent rounds are prepended to the task text as quoted background, copying at most 256 history entries and 64 KiB in total, with anything beyond marked as truncated. A `fork_turns` above 16, or a summary above 16384 bytes, fails immediately; when `fork_turns` is 0 and no summary is written, no history is read. A subagent inherits its parent session's tool set by default, and its tool system prompt stays frozen once it is first determined; long-term memory and background injection happen only once, at initialization.

## Single and batch dispatch

- One: asynchronous by default — it returns `accepted` (with `session_id`/`run_id`) at once and auto-wakes the parent with the result when the child finishes; the parent can keep working or end the turn and must not poll, `sleep`, or create scheduled jobs to wait. Set `run_in_background=false` only when this turn's next step needs the result; that path sends progress every 5 seconds, and the child's own `run_timeout_seconds` settles it as `timeout` when it expires.
- A batch: context is prepared for every task first, and if any single preparation fails the whole batch is not dispatched (no half batch is left behind). It then dispatches one by one, reclaiming any that fails to start and marking it failed. The completion condition follows the strategy: run all in parallel / review then merge → wait for all; first success → finished at the first success. Once it finishes early, the remaining branches are kept by default, or interrupted by default under the first-success strategy.

## Waiting, reporting, and interrupting

A wait subscribes to the completion signal first, and when there is no signal it polls at a fixed interval that settles around one second (between 0.2 and 5 seconds). A wait can end for three reasons: the completion condition is met, it times out, or the parent thread receives a message.

When a child thread is running its current turn and its mailbox is open, a message sent to it goes straight into that turn; otherwise it starts a new one, and sending a message to itself raises an error. When a child reports back while the parent is running a turn, the report is injected into the next model round of that turn as a hidden observation instead of creating a user bubble; an idle parent is woken with a new turn. Background dispatch completions use the same path and carry a "report to the user, do not poll again" hint in the wake payload. Submitting the same message again does not enqueue it a second time.

An interrupt only requests cancellation of the run and does not change session state; a close sets the session state to closed and cancels the run along with it, and can also cascade to its descendants; a resume sets the state back to active.

Independent runs dispatched in the same round each report their result. Batch dispatch reports once its completion condition is met. Runs stopped by tool failure, lack of progress, or the round limit report a failure with its cause. Under first-success dispatch, other branches can still succeed.

## Subagent models and concurrency caps

Desktop puts it under Settings → Models → Advanced → Subagents, Admin in the LLM section of the model form, and Android in the model editor; every conversational model exposes two capabilities:

- Set as default subagent: off by default. Checking it makes that model the single default subagent model (checking another one clears the previous mark); when nothing is checked, subagents use the global default chat model.
- Max subagents: how many subagents may run at once under one parent thread, 4 by default, editable from 1 to 64. Queued, running, and waiting child threads all occupy a slot, and a dispatch beyond the cap is rejected outright without leaving an empty session behind.

Passing `model` explicitly at dispatch time overrides the default subagent, and the cap then comes from that model's own configuration. Non-conversational models (embedding, speech recognition, speech synthesis, image, video) do not offer this group.

## Target resolution and caps

- A single call can select at most 200 targets; beyond that it reports that there are too many targets.
- Single-target actions such as reading history or sending a message require exactly one child thread: it first looks up by exact id, then looks for a unique close name under the same parent thread, then falls back to picking the only child thread when there is just one; if it is still not unique it errors and asks you to use the exact id returned by a dispatch or a list.
- A target must share the same root as the caller, and the root thread cannot be a dispatch target; nesting depth is capped at 32 levels.
- A batch holds at most 64 tasks; beyond that the whole batch is rejected rather than truncated.
- Each child thread's outbound messages and receipt cache are bounded, and a full one is treated as a rejection; a list holds at most 200 entries, 50 by default.
- History results that exceed the observation budget return a `result_handle` that `read_file` can read in pages. If a completion notice or a status result shows a preview, use `history` with the returned `session_id` to read the original text.
- In Desktop this tool is on by default as an extra; the other forms require an administrator to select it.
