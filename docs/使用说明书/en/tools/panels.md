---
title: Plan Panel / Question Panel
summary: Use the plan panel to show progress on multi-step work and the question panel to settle required decisions in one turn, with their limits and confirmation behavior.
updated_at: 2026-12-15
---

# Plan Panel / Question Panel

These two tools only change how the interface presents information or how the current turn ends. They do not write files, run commands, or involve approval. One turns a multi-step task into a visible checklist; the other collects decisions that need the user's input.

## Plan panel

When a task has many steps and progress matters, ask the agent to list the plan first, for example "don't start yet — list the steps and update the list after each one." A plan capsule appears above the input box: the step in progress is marked as active, and completed steps get a check mark.

The plan is a full checklist and every update replaces the previous one. Only one step may be in progress at a time, and there can be at most 12 steps, each in pending, in progress, or completed state. When all work is done, the agent must send one final update marking every step completed; only then does the capsule tick and stop. If it stops at the second-to-last update, the interface keeps showing unfinished work.

Do not use a plan for work that finishes in one step. Plan content does not enter later model context, so the progress you see depends on the agent updating it on time. If the checklist and real progress disagree, ask the agent to refresh the current plan.

## Question panel

When several reasonable paths exist, ask the agent to check before choosing, for example "ask me before deciding anything uncertain; don't guess." The agent shows an options panel and ends the turn to wait for a choice. You can click an option, or skip the options and type a free-form answer.

One panel holds at most 4 questions, each with 1 to 4 options. A question may allow multiple selections, and one option can be marked recommended. Options have a short label plus an optional description; labels stay to a few words while rationale and impact go in the description. The agent should ask all needed questions in one panel rather than one per turn.

Opening the panel ends the current turn; follow-up work continues in the next turn after you answer. If the connection drops and the panel does not render, the turn has still ended — reconnect and send a message to continue. Questions beyond the limits are dropped, and a question with no options is not sent. If the panel looks incomplete, restate the missing point.

## Advanced parameters

- Plan panel: `plan` is the core field; each item has `step` and `status` (`pending`, `in_progress`, `completed`), with an optional `explanation`. Step text also accepts `title`, `content`, `text`, and the list key accepts `steps`, `todos`, `items`. Status accepts aliases such as `in-progress`, `done`, `complete` and normalizes them. Unknown fields, unknown statuses and two in-progress items fail immediately and name the offending position rather than being ignored.
- Question panel: the only top-level field is `questions`; each item has `question` and `options`, with optional `multiple`. Options may be strings or objects with `label`, `description`, `recommended`; a single string separated by `|` or commas is also accepted. Both `recommended` and the word "recommended" in a label mark the recommended option.

Invalid parameters return a readable field location and the allowed values. Fix that field and retry instead of trying a different shape. For the interface entry point on each surface, see the corresponding usage page.
