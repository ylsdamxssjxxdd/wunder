---
title: Goals
summary: A goal is attached to a session and started by the user; the agent continues automatically within a round budget. Covers the four phases, revision updates, in-process activation, and per-form entry points.
updated_at: 2026-12-15
---

# Goals

A goal pins one long-running task with a clear completion condition to the current session. When the session is idle, the driver submits another round automatically until the goal completes, pauses, is blocked, or exhausts its round budget. Send a normal message for tasks solvable in one round; tasks that need frequent decisions fit normal dialogue with the inquiry panel better.

## Starting and editing

Only users start goals; the model cannot create or replace one. Entry points include:

- Slash command: `/goal <description>`, plus `/goal clear`, `/goal edit <new description>`, `/goal pause`, and `/goal resume`;
- The goal banner above the composer in Desktop, which supports inline editing, pause, resume, and clear;
- The goal bar in the Cloud message area;
- The API `/wunder/chat/sessions/{id}/goal`;
- The CLI `/goal` command;
- Admin has no goal UI and offers no goal operations on the governance surface.

Clearing a goal does not undo work already done; messages, tool results, and file changes stay in place. Operational steps and error handling are on [Goal State](../tools/goal.md).

## Model-side actions

The model has one `goal` tool with six actions:

| Action | Purpose |
| --- | --- |
| `get` | Read the current goal, phase, revision, and remaining rounds |
| `edit` | Change the objective or round cap |
| `pause` | Pause automatic continuation |
| `resume` | Resume automatic continuation |
| `complete` | Mark the goal complete |
| `blocked` | Report a persistent blocker with a reason |

The model has no create action. A human-started round may use all six actions; an automatic continuation round may only read, complete, or report blocked. Editing, pausing, and resuming must happen in a human round.

## Phases and continuation conditions

A goal has four phases: `active`, `paused`, `blocked`, and `complete`.

Whether another round starts depends on three conditions at once: the phase is active, the goal is activated in the current process, and started rounds are below the budget. The budget is counted in model rounds, defaults to 256, and can be adjusted between 1 and 10,000 without going below the rounds already started. Goals have no token budget and no cooldown between rounds.

The objective and blocked reason are each capped at 4000 characters. Every change increments the revision, and an update must carry the goal ID and current revision; a mismatched revision is rejected so automatic continuation and human edits do not overwrite each other.

Reporting blocked requires the same concrete blocker to hold for at least 3 consecutive automatic continuation rounds. Difficulty, uncertainty, or remaining work do not count as blocked; the agent either keeps working or states a specific condition.

## Restart and activation

The activated flag is in-process state and is not persisted. After a process restart, session resume, or fork, the driver does not continue automatically even if the phase still shows active; one explicit resume action reactivates it.

When a goal stops moving, check whether the phase is active, whether remaining rounds are zero, and whether a restart lost the activation flag. Run resume after confirming the cause.

## Entry points and boundaries

| Entry | Location |
| --- | --- |
| API | `/wunder/chat/sessions/{id}/goal` |
| Slash command | `/goal [<description>\|clear\|edit <description>\|pause\|resume]` |
| Cloud | Goal bar in the message area |
| Desktop | Goal banner above the composer |
| CLI | `/goal` command |
| Admin | No goal UI |

- The model tool surface does not expose goal selection; the runtime injects and operates the goal per session.
- A goal has no token cap; it stops based only on the round budget, phase, and activation state.
- Edits use revision checks; after a conflict, read the latest goal and retry with the new revision.
- Automatic continuation rounds cannot edit, pause, or resume a goal; a user returns to the thread and sends a message for human intervention.
