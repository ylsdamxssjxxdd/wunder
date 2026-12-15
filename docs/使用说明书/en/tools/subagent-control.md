---
title: Subagent Control
summary: Split work across temporary subagents in parallel: spawn and name them, auto-wake on completion, send follow-ups, wait, stop, clean up, concurrency limits, and troubleshooting.
updated_at: 2026-12-15
---

# Subagent Control

A subagent is a temporary work unit spawned by the main agent inside the current task tree. It takes a clear task, returns its result, and is then reclaimed. It is a collaboration mechanism, not a new long-lived conversation; use [Thread Control](thread-control.md) to create, switch or archive task threads.

## Typical requests

- "Split this into three parallel parts: verify the input format, organize sources, and check output fields, then merge everything into one report."
- "Spawn a subagent to check the response format of these APIs while I keep editing the document."
- "Tell the running subagent to ignore chapter three and handle only the first two."
- "Show the progress and results of both subtasks."
- "Stop the second subtask; it went the wrong way. Let the first continue."
- "Close and clean up the format-check subagent, but keep its history."

## Dispatch and return

Background dispatch is the default: one call returns accepted immediately with the child thread id and run id, and completion automatically wakes the parent thread with the result. The parent can do other work or end its turn; no polling, sleeping or scheduled task is needed. Only when the next step immediately depends on the result should the parent wait synchronously: it blocks until the child finishes and reports progress about every 5 seconds.

Several independent tasks can be spawned in a row in the same message; each runs and reports independently. A child cannot see the parent's context, so the task brief must stand alone: goal, necessary background, constraints and expected deliverable. To share recent context, copy the last 0–16 user turns (default 0) or attach a summary of up to 16384 bytes; with neither, the child reads no history. Name children by task, such as "format check", rather than leaving the default "New session".

"Accepted" only means dispatched, not done. When a result arrives the parent is woken with a message. If the automatic delivery shows only a preview or the history was compressed into a result handle, use the child id to read the full history.

## Actions and parameters

| Action | Purpose |
| --- | --- |
| `spawn` | Spawn a subagent; requires the `task` brief |
| `list` | List children under a parent; default 50, up to 200 |
| `history` | Read a child thread's message history |
| `status` | Read the target's current snapshot without waiting |
| `wait` | Wait until a completion condition or timeout |
| `send` | Add a follow-up instruction to a child |
| `interrupt` | Request cancellation of a run without changing session state |
| `close` | Close a child session, optionally cascading to descendants |
| `resume` | Make a closed session active again; with a message it acts like a follow-up |
| `report` | Child reports to its direct parent; child-only |

Spawn options include `session_name` (display name; `label` is still accepted), `agent_id`, `model` (overrides the default subagent model, checked against the user's ownership), `run_timeout_seconds` (run limit only, not the parent's synchronous wait), `run_in_background` (default true; false blocks this turn), `fork_turns`, `context_summary`, and `cleanup` (`keep` by default, or `delete` to clear runtime state and close the thread while keeping history viewable). Without a target, the current session is the parent; an explicit run id, session id or parent id selects another target.

## Concurrency and wait boundaries

- A parent thread runs up to 4 concurrent subagents by default, configurable under subagent settings from 1 to 64. Queued, running and waiting children all count; a spawn over the cap is rejected without leaving an empty session. When `model` is explicit, the cap follows that model's own configuration. Non-chat models (embedding, speech-to-text, TTS, image, video) have no such setting.
- Nesting is capped at 32 levels inside one root tree; one target selection holds at most 200 ids. Single-target actions such as history or send require exactly one target: exact id first, then a unique similar name under the same parent, then a sole child; otherwise they fail and return the accurate id.
- A wait can end on completion, timeout, or a new message in the parent. When a child is running its current turn and its mailbox is open, a message enters that turn; otherwise it starts a new turn. Sending a message to itself fails. A child report injects into the parent's next model round when the parent is running, or wakes a new turn when idle; submitting the same report twice does not duplicate it.
- `interrupt` only requests cancellation and leaves the session usable; `close` marks the session closed and cancels its run, optionally cascading to descendants; `resume` reactivates it. Children stopped by tool-failure protection, no-progress protection or the model round cap report a failure with the reason.

## When something goes wrong

- **Spawn rejected**: check how many subagents are running under the same parent; wait for earlier ones or close them, raise the concurrency limit, or select a default subagent model. A rejected spawn leaves no empty session, so retry after fixing.
- **Child reports failure**: the terminal state includes the reason — usually run timeout, tool-failure protection, no progress or exhausted rounds. Narrow the task, add background, and spawn again; do not resend the same instruction to a failed child.
- **No automatic return**: use `list` or `status` to check state first. Do not treat the missing wake-up as failure and poll. Oversized history returns a result handle you can page through, or read it by child id with history.
- **Target not found or ambiguous**: use the accurate id returned by spawn or list rather than a fuzzy name. The root thread cannot be a child target, and cross-root operations are rejected. Selecting too many targets is rejected; split the selection.
- **Cannot message itself**: a child can only report to its direct parent, never send to itself.
- **Surface differences**: wunder Desktop enables this tool by default; other surfaces require an administrator to select it in the agent's tools. Tool changes apply to new threads, not existing ones.
