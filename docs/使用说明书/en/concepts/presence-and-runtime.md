---
title: Tell task status from device availability
nav_title: Read task status
summary: An online device is reachable. To see whether a task is still running, check the original thread and its last action.
updated_at: 2026-12-15
---

# Tell task status from device availability

## Act on the state in the original thread

- **Running**: Check recent output and the last tool call. A long command can be quiet for a while. Switch threads to do something else.
- **Waiting for approval**: Review the action, folder, overwrites and any outgoing data. Grant one-time permission for a single action. If the scope is unclear, decline and ask for a list of proposed changes.
- **Waiting for input**: Find and submit the last question or choice card. Saying “continue” in another thread won't answer it.
- **Stopping**: Wait for the state to change. Check which actions, especially file writes, already completed before retrying.
- **Idle**: Nothing is running. Check the last message for success, failure or cancellation. A paused goal can also be idle.
- **Not loaded**: Live status is not available yet. Reopen the thread before concluding the task is lost.

## The list and the conversation disagree

Return to the same device and account, reopen the thread and check the latest activity. For remote work, check [device connectivity](../capabilities/interlink.md). Avoid repeated submissions. If the result is missing, [find the last successful step](boundary-handling.md).
