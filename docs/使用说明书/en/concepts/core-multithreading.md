---
title: Multithreading
summary: How one user holds several task threads at once, with per-thread queueing, session locks, tool parallelism, and concurrency limits, plus the queueing difference between Desktop and Cloud.
updated_at: 2026-12-15
---

# Multithreading

A single user can hold several task threads at the same time. Scheduling, locking, and live status are isolated per thread, so threads do not block one another.

## Concurrency controls

- **Queueing**: On Desktop, messages sent while a round is running wait above the composer and are sent automatically when the current round finishes. Cloud queues requests per session by default and runs them in order.
- **Session lock**: A thread runs one round at a time. The lock times out after 120 seconds and is renewed by a 5-second heartbeat; if the holder exits abnormally, the timeout releases it.
- **Tool parallelism**: Read-only tools may run in parallel, up to 4 at a time. Write and execution tools take an exclusive lock and run serially.
- **Hard limits**: Round cap, active-session cap, daily quota, and repeated-failure circuit breaking jointly bound concurrency and resource use.

## Defaults

| Item | Value |
| --- | --- |
| Session lock timeout | 120 seconds (5-second heartbeat renewal) |
| Tool parallelism | At most 4 |
| Model-round cap | 1000 rounds by default for non-admin users |
| Active-session cap | 300 for non-admin users |

Queueing, idempotency, and round counting are covered in [Sessions and Rounds](sessions-and-rounds.md); loop guards are in [Agent Loop](core-agent-loop.md).

## Boundaries

- When Cloud disables its session queue, a message sent during a running round returns "user busy" immediately and does not enter the queue bar; the server warns about this at startup. This is a configuration trade-off, not a failure. Desktop is not affected by that switch.
- Blocking quotas and bounded queues are hard limits: once full they return busy immediately instead of waiting.
- Session locks are per thread, so different threads never compete for the same lock; tools inside one thread may still serialize when an exclusive lock is required.
