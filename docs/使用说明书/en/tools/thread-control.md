---
title: Thread Control
summary: Have the agent list, inspect, create, switch, return to parent, rename, archive and restore task threads, and understand the surface differences between wunder Desktop and other deployments.
updated_at: 2026-12-15
---

# Thread Control

One agent can hold several independent task threads, with scheduling, locks and runtime state isolated per thread. This tool manages task threads themselves: list, inspect details, create, switch, return to parent, rename, archive and restore. Temporary subagents that are reclaimed after a task belong to [Subagent Control](subagent-control.md); for how threads and rounds relate, see [Sessions and Rounds](../concepts/sessions-and-rounds.md).

## Availability

wunder Desktop lists thread control as an internal system tool: it is neither in the default set nor in the desktop selection list. On desktop, create, switch, rename and archive threads directly in the thread list. On wunder Cloud, wunder Server and wunder CLI, an administrator decides whether to expose it to the agent. Tool changes apply to new threads.

## Typical requests

- "Rename the 'Invoice cleanup' thread to '2024 invoice archive'."
- "Open a new thread for the quarterly review and keep the current agent's tools."
- "Go back to the parent thread and continue the previous task."
- "List the current branch and its direct child threads."
- "Archive the old test thread so it can be restored later."
- "Show this thread's details, including its parent and children."

## Actions and confirmation

- `list`: lists threads by scope. Each entry gives id, title, status, last update time, parent, runtime status and relation to the current thread (ancestor, current or child). The default scope is the current branch — ancestor chain plus current thread and direct children; you can also list direct children, root threads or all threads. Status defaults to active; archived or all are also available. Returns 20 by default, up to 200.
- `info`: shows one thread with its parent and direct children; defaults to the current thread.
- `create`: creates a thread. The parent defaults to the current thread; parent, title and owning agent can be specified. Without a title it is "New session". New threads inherit the parent's agent and tool overrides. By default the interface switches to the new thread; switching can be turned off explicitly.
- `switch`: switches to a target thread; the result carries the switched session summary and refreshes the interface.
- `back`: switches to the current thread's parent; fails when the current thread has no parent.
- `update_title`: replaces the title; non-archived threads stay or return to active, while archived threads remain archived after renaming.
- `archive`: archives a thread; reversible. It does not switch away by default. When switching is requested, it picks the first other active thread under the same agent, which is not guaranteed to be the one you want.
- `restore`: makes an archived thread active again, optionally switching to it.

## Parameters

`action` is required; `session_id` selects the target (default current thread); `parent_session_id` is only for creation; `agent_id` scopes the agent; `title` is used for creation or rename; `label` is an alias for creation; `scope` is `branch`, `children`, `roots` or `all` (default `branch`); `status` is `active`, `archived` or `all` (default active); `limit` is 1–200; `switch` controls whether the interface moves to the target after the action.

The "runtime status" in a listing comes from live in-memory monitoring and is not the same as the persisted active/archived status: an archived thread is not running, while an active thread may be idle.

## When something goes wrong

- **Thread not found or user id missing**: confirm the target id came from a listing or the current session, and that the request carries a user identity. Renaming requires a non-empty title.
- **Permission denied**: info, switch, archive and restore all check agent ownership; an explicit agent id must match the target thread's agent.
- **The interface moved to another thread after archiving**: that is the first other active thread picked when auto-switch is on, not a random or chosen one. Switch back to the thread you need.
- **Wanting to delete a thread**: this tool does not delete threads; archiving is reversible. Use the thread management UI for permanent cleanup.
- **Tasks did not follow the switch**: switching only changes what is displayed and where new input goes; it does not move running tasks out of other threads. Scheduling and locks are isolated per thread.
