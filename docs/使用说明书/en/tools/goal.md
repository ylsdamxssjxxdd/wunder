---
title: Goal Mode
summary: Keep a long task attached to a session and continue automatically: how users start, inspect, edit, pause, resume, complete or report blocked goals, revision checks, round budget, and the resume requirement after restart.
updated_at: 2026-12-15
---

# Goal Mode

A goal attaches a long task with a clear completion condition to the current session. Whenever the session is idle, the driver submits another continuation round until the goal completes, is paused, is blocked or runs out of its round budget. A one-turn request needs no goal; work that needs frequent user decisions fits normal chat with the question panel better.

## Starting a goal

Only the user starts goals; the model cannot create or replace one. Entry points include:

- The `/goal <description>` slash command on wunder CLI, wunder Cloud and wunder Desktop; also `/goal clear`, `/goal edit <new description>`, `/goal pause` and `/goal resume`.
- The goal banner above the input box on wunder Desktop, with inline edit, pause, resume and clear.
- The goal bar in the message area on wunder Cloud.

wunder Admin has no goal UI and offers no goal operations in the governance surface. Clearing a goal does not undo completed work: persisted messages, tool results and file changes remain.

## Typical requests

- `/goal Organize the 12 research files under docs/reports into one comparison table, export it as Excel, and write a summary of at most three pages.`
- "Change the goal to cover only the first six files and run at most 20 more rounds."
- "Pause the goal; I will continue after fixing the source files."
- "Show the goal's current state, how many rounds it has used and how many remain."
- "Read the goal's phase, activation state and blocked reason to identify where it stopped."

## Model-side actions

The model has one `goal` tool with exactly six actions and no creation action:

| Action | Purpose | Required fields |
| --- | --- | --- |
| `get` | Read the current goal, phase, revision and remaining rounds | `action` |
| `edit` | Change the goal description or round cap | `action`, `goal_id`, `revision`, `objective` |
| `pause` | Pause automatic continuation | `action`, `goal_id`, `revision` |
| `resume` | Resume automatic continuation | Same as above |
| `complete` | Mark as completed | Same as above |
| `blocked` | Report a persistent blocker | Same as above, plus `blocked_reason` |

The objective is capped at 4000 characters; the round cap can be adjusted between 1 and 10000, defaults to 256, and cannot be set below rounds already started; the blocked reason is capped at 4000 characters. Every change increments the revision. All mutating actions must carry the goal id and current revision returned by `get`; a mismatch is rejected so automatic continuation and human edits do not overwrite each other.

Authority depends on who started the turn: a direct human turn may use all six actions; a continuation round of this goal may only use `get`, `complete` and `blocked`. Editing, pausing and resuming require a human turn; a continuation round can only wrap up or report a blocker.

## Phases, rounds and confirmation

A goal has four phases: active, paused, blocked and completed. Starting the next round requires three things together: active phase, an in-process active flag, and rounds started below the budget. The budget counts model rounds, not tokens; the system does not track tokens spent. There is no cooldown between rounds; an idle session is evaluated immediately.

"Blocked" does not mean the task is difficult, uncertain or still has work left. The model must report a concrete blocker that persists across rounds, and the same blocker must hold for at least 3 consecutive continuation rounds before the goal may be marked blocked; otherwise it is rejected.

The active flag lives in process memory and is not persisted. After a process restart, session restore or fork, the driver does not continue automatically even if the phase still shows active; one explicit resume is required. When a goal is not moving, check the phase, remaining rounds and whether it has been reactivated.

Each call returns a goal snapshot with id, phase, revision, objective, rounds started, round cap and remaining rounds; the goal bar or banner updates in sync. Use `get` for the authoritative state instead of reusing a revision from a previous round.

## When something goes wrong

- **Revision conflict**: another action already changed the goal. Call `get` for the latest id and revision, then retry with the new values rather than the old ones.
- **Model tries to create a goal and is rejected**: goals can only be started by the user; create one via `/goal`, the goal bar or the goal banner.
- **Edit or pause rejected in a continuation round**: authority is insufficient. Wait for the user to post in the thread, then let the agent edit, pause or resume.
- **Blocked report rejected**: not enough rounds or the reason is not concrete. Keep working and recording the same blocker until it spans at least 3 continuation rounds.
- **Goal stops moving**: check in order whether the phase is active, remaining rounds are zero, and whether a restart lost the active flag; send a resume after a restart.
- **Wanting different goal content**: edit the description in a human turn, or stop the current goal and create a new one. Clearing a goal does not roll back completed file changes.
