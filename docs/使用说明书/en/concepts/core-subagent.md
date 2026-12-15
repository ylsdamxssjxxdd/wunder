---
title: Subagents
summary: Spawning subagents, background reporting and auto-wake, the 11 control actions, how counts are shown in the UI, concurrency limits, and troubleshooting.
updated_at: 2026-12-15
---

# Subagents

A parent thread hands a self-contained subtask to a temporary executor; the child runs on its own and reports the result back to the parent. A subagent is not a new long-lived conversation: use [Thread Control](../tools/thread-control.md) to create, switch, or archive ordinary task threads.

Subagents fit work that needs several research, implementation, or verification steps and would flood the main thread's context. Single commands, file lookups, and decisions that need the user stay in the main thread. For example requests and the full action reference, see [Subagent Control](../tools/subagent-control.md).

## Configure the default model and concurrency

- To set the default subagent model, open **Settings → Models** on the Desktop or Android, edit a chat model, and turn on **Default subagent model** in the **Subagents** group. This is a single global seat: marking another model clears the previous mark.
- **Max subagents** in the same group caps how many subagents one thread may run at the same time. The range is **1–64**, default **4**.
- When no model is marked as the default subagent model, the global default chat model is used (falling back to the current model only if that is invalid). When `model` is passed explicitly, it must be a configured chat model, and the concurrency cap comes from that model's own settings. Non-chat models (embeddings, speech, image, video, and so on) have no such capability group.
- Tool availability follows the agent's tool configuration: wunder Desktop enables **Subagent Control** by default; on Android enable it under **Settings → Agent**; on the Cloud an administrator configures it in preset agents or agent tools. Tool changes apply only to new threads.

## Spawn from a conversation

1. Describe the goal, necessary context, constraints, and expected deliverable in the input box, for example: "Split this into three parallel pieces — check the input format, organize the sources, and validate the output fields — then merge everything into one report."
2. The model calls **Subagent Control** with `spawn`. By default `run_in_background=true`: the call returns accepted with the child `session_id` and `run_id` immediately, and the parent keeps working or ends its turn.
3. Several independent subtasks can be spawned in one message; each runs and reports independently. Use `session_name` to give a child a readable name (the default is the first line of the task).
4. A child cannot see the parent thread, so the task brief must stand on its own. When the child needs current-conversation background, pass `context_summary` (up to 16,384 characters) or `fork_turns` (the most recent 0–16 turns, default 0).
5. Use `run_in_background=false` only when this turn's next step needs the result synchronously. During `wait`, polling defaults to about every 1 second (adjustable from 0.2 to 5 seconds), and a timeout returns an unfinished status.

## Reporting and verification

- When a child finishes, its final reply is handed back to the parent as a report. A running child may also call `report` to send an interim report to its direct parent; only a temporary child agent can call `report`.
- When a background child finishes, the runtime automatically wakes the parent and injects the result as a hidden observation: if the parent is running it enters the next model round of the current turn; if idle it wakes a new round. It adds no user bubble, and the parent model summarizes the conclusion, evidence, and artifact paths for the user. A result already collected by `wait` suppresses duplicate wake-ups.
- "Accepted" means the task was dispatched, not finished. Do not poll in a loop or create a scheduled task to wait; end the turn and let the auto-wake arrive.
- For details, use `status` for a snapshot, `list` for children under a parent (default 50, up to 200), and `history` for one child's history. Very large history returns a result handle; read it in chunks or fetch history by child id.
- Use `send` to add guidance to a running child; `interrupt` to request cancellation (the session stays usable); `close` to close the session (optionally cascading to descendants); `resume` to make a closed child active again.

## Counts and statistics in the UI

<figure>
  <img src="/docs/images/guide-concept-subagent-stats.png" alt="Desktop subagent panel: the entry count sits beside the title, and each row shows status, latest report, duration, credits used, and context used">
  <figcaption><strong>Subagent panel</strong>: the count beside the title is the number of subagent entries loaded for the current thread, including completed tasks; the three numbers under each row are duration, credits used, and context used.</figcaption>
</figure>

- **What the count means**: the number in the panel is the subagent entry count from the thread log (completed entries included), not the number currently running, not model rounds, and not credits. On wunder Desktop's wide composer, the robot button shows the **running count** while any subagent is running and the **total entry count** once all settle; values above 9 show `9+`. The Cloud robot entry likewise shows the running count while active and the total otherwise. On narrow Desktop windows and Android, the total is shown directly beside the **Subagents** title in the model sheet.
- **Panel details**: the Desktop wide hover panel lists child threads in creation order (newest first) and loads more as you scroll. The Cloud panel header shows loaded entries (with `+` when more remain) and separately shows "N running". Desktop narrow and Android cap the list at 2 rows and close it with "N more not shown" while the count stays the true total. Running tasks sort first, and the stop key appears only for terminable running tasks.
- **Stat row**: duration, credits used, and context used. A running duration grows live from its start time; a finished one prefers its own run record duration. Context shows a percentage when the window size is known, otherwise the token count; missing data shows `--`.
- **Opening details**: on Desktop and Cloud, click an entry for the child detail view. Android currently shows summaries in the sheet only; have the model call `history` for the full content.
- **History retention**: finished entries stay in the parent thread for review. `cleanup=keep` is the default; `cleanup=delete` cleans the runtime state and closes the child while history remains viewable. `close` only closes the session and does not delete history.

## Control actions

The `子智能体控制` (Subagent Control) executor accepts 11 actions. The tool schema advertised to models lists 10 of them; `batch_spawn` is still accepted for compatibility but is no longer advertised — for batches, issue several `spawn` calls in one message.

| Action | Purpose |
| --- | --- |
| `spawn` | Spawn one subagent; `task` is required |
| `batch_spawn` | Spawn multiple tasks at once, up to 64 (compatibility kept) |
| `wait` | Wait for a completion condition or timeout; `wait_mode` is `all` / `any` / `first_success` |
| `status` | Read a target's current snapshot without waiting |
| `list` | List child threads under a parent |
| `history` | Read a child's message history, optionally with `include_tools` |
| `send` | Add instructions or guidance to a child |
| `report` | Report from a child to its direct parent |
| `interrupt` | Request cancellation of a running task |
| `close` | Close a child session, optionally cascading to descendants |
| `resume` | Make a session active again; with a message it also sends instructions |

Parent–child round references are encoded as `user_round` + `model_round`; a child executor's rounds hang under that pair of parent round references. The child session's user message is hidden and it starts with an auto-wake.

## Limits

- Concurrency is counted per parent thread: `queued`, `running`, and `waiting` children all occupy a slot. Spawns above the cap are rejected without leaving an empty session. A task tree may nest at most 32 levels, and one action may select at most 200 targets.
- Actions targeting children must stay within the current task tree; the root thread is never a valid child target. Single-target actions look up by exact id first, then fall back to a unique similar name under the same parent; if still ambiguous they error with the exact ids.
- The only collaborative form is the **subagent**. Swarm orchestration (swarm tools, hives, orchestration mode, team runs, swarm packs) has been removed from the engine and protocol layer; it is not waiting to be implemented, nor hidden behind a switch. Swarm leftovers remain in TUI prompts, front-end i18n labels, and compatibility shims, and the empty directories have been deleted; those leftovers do not mean the capability exists.

## Troubleshooting

- **Spawn rejected**: first check whether the parent already has active children at the limit; wait for earlier ones to finish or close, or raise **Max subagents** on the model. An explicit `model` must be a configured chat model; omit it to use the default subagent model or global default. Also check the 32-level nesting limit and 200-target batch limit.
- **Only "accepted", no result yet**: this is normal for background dispatch. Check the entry status in the UI or call `status` / `list`; do not poll or re-spawn the same task. If the parent session is closed, archived, or auto-wake is cancelled, the result is not delivered — keep the parent active first.
- **The count looks wrong**: the heading includes completed entries; the composer entry shows running count while active, not the total; Android and narrow Desktop show only the first 2 rows plus "N more not shown". The concurrency cap is a slot limit, not the panel count.
- **A child failed**: the failure reason appears with the terminal state on the card and in status. Common causes are a run timeout, the tool-failure guard, no progress, or exhausted rounds. Narrow the task and add background before spawning again; do not repeatedly send the same instructions to a failed child.
- **Target missing or names collide**: use the exact `session_id` / `run_id` returned by spawn or list rather than a fuzzy name; child-only actions cannot target the root thread, and cross-root operations are rejected.
- **Cannot message itself**: a child can only `report` to its direct parent, never send to itself; `report` also requires the parent session to remain active.
- **Tool unavailable**: enable **Subagent Control** under **Settings → Agent** or in the admin tool configuration, then start a **new thread**. Existing threads have frozen system prompts and tool lists and do not change immediately.
