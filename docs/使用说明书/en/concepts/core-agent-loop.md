---
title: Agent Loop
summary: Model-round counting, round and tool-call budgets, circuit breakers and timeout guards, thread prompt freezing, and how to approve, cancel, or intervene.
updated_at: 2026-12-15
---

# Agent Loop

The engine calls the model repeatedly to advance a task. Each model call may carry a batch of tool calls, and the loop ends when it produces a deliverable result or hits a guard. Once the user states the goal, the loop advances the intermediate steps.

## Main loop

Each model round checks whether it should yield, whether the round cap is reached, and compresses context if needed; it then calls the model and receives text or a batch of tool calls. If there are tool calls, they run and their results return to history as observations before the next round. When the model returns no tool calls or a guard fires, the round completes and the loop exits.

Round counting follows [Sessions and Rounds](sessions-and-rounds.md):

- One model round is one model call.
- One model round can contain several tool calls; tool calls do not count as separate rounds.
- Each model round maps to one visible output item in the UI; a tool batch appears as its own timeline entries.

## Guards

- **Model-round cap**: non-administrator accounts default to 1000 rounds and stop when exhausted.
- **Per-round tool budget**: up to 10,000 tool calls in one round; memory recall allows 2,000, and database-style queries allow 2,000, raised to 10,000 when truly needed. Calls beyond the budget are rejected.
- **Repeated-failure circuit breaker**: the loop stops when the same failure fingerprint repeats — 5 times for non-retryable errors, 2 for argument or protocol errors, and 4 for "succeeded without progress". On stop, the failure reason is reported to the user.
- **Context-overflow recovery**: up to 8 attempts, each running a repair compression before retrying.
- **Empty-output guard**: retries once with reasoning effort disabled; if still empty, the round fails.
- **Timeouts**: 120 seconds each for model and tool by default, plus an idle watchdog; a timeout counts as a failure toward the circuit breaker.
- **Session lock**: one thread runs serially, with a 120-second lock timeout and 5-second heartbeat; a crashed holder is released by timeout.
- **Active-session cap**: 300 for non-administrators; beyond that requests queue or receive a try-later response.
- **Tool concurrency**: at most 4; read-only tools run in parallel and exclusive tools run serially.

Approval and risk tiers sit outside the loop: calls that write files or execute commands pause for a decision. Within one session, an approval is cached by tool category for 600 seconds, so similar operations do not prompt repeatedly.

## Terminal states

Every round ends in one result that the UI uses to determine state:

- **Completed**: a deliverable reply is produced.
- **Rejected**: the request is not accepted, for example because the thread is busy, quota is insufficient, or the request is invalid.
- **Cancelled**: the user stopped it.
- **Failed**: execution failed, for example through a tool guard, a no-progress guard, or a model error.

A thread waiting for human input or approval is still active and not in a terminal state.

## Threads and prompts

One agent can hold several independent task threads at once; scheduling, locking, and live state are isolated per thread, so threads do not block each other.

Once a thread's system prompt is fixed it stays frozen, and long-term memory is injected only at creation. Thread behavior stays stable, and provider-side prompt caches can be reused. Applying new agent settings, prompts, or memory takes effect in a new thread.

A subagent is a temporary work unit created by the main agent. It runs its own loop, returns results to the parent thread, and is reclaimed when done. Parent and subagent do not share context; subagents are the only collaboration form.

## Human intervention

- Approving or rejecting a pending approval lets the thread continue immediately.
- When the inquiry panel asks a question, the thread waits for human input; sending a new instruction starts a new user round with fresh context.
- Tool entries or an "executing tool" indicator mean the loop is progressing; resending the same sentence does not speed it up and only queues another user round.
- When there has been no output for a long time while the thread still shows running, stop it and restate the goal.
- Start a new thread when changing topics, when context has grown long, or when a clean prompt base is needed.

When a thread stops moving, check in order whether it is waiting for approval or input, whether it is queued, and whether it hit the round or active-session cap. A still UI does not mean the loop has stopped.
