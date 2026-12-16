---
title: Failed messages, missing files and stalled tasks
nav_title: Troubleshooting
summary: Start at the last step that worked. After a disconnect, check the original thread before repeating an action.
updated_at: 2026-12-16
---

# Failed messages, missing files and stalled tasks

## The first message fails

- **On your device**: Check which model the thread uses. Compare the endpoint, model ID and key with the provider's instructions. The ID may differ from the display name. Save and try a short text message. See [Desktop settings](desktop-usage.md) or [Android instructions](android-usage.md).
- **In a browser**: Open the address your team supplied and check that you can still sign in. If no models are available, access is denied or your quota is exhausted, ask an administrator to check [access and quota](../concepts/quota-and-token-usage.md). Never paste a private key in chat.
- **Text works but media fails**: Try a small image or short recording. Text support doesn't imply [vision](../tools/read-image.md) or [audio input](../tools/read-audio.md). If you just need a transcript, check whether [Speech to Text](../tools/multimodal-generation.md) is configured.

## A message is queued or a task seems stuck

1. Return to the thread where you sent the message. For a pending approval, review the operation and files involved. For a question, submit your selection. A queued message won't resolve either prompt.
2. If the task is running, check the latest tool output. Long commands and subtasks may still be active. Switching threads or closing a page doesn't confirm cancellation.
3. After reconnecting, check the end of the original thread and the destination file. Don't resubmit a job that already wrote a file or sent a message. To cancel, stop the task in its thread and inspect any changes. Stopping doesn't undo completed actions.

See [Running, waiting and idle states](../concepts/presence-and-runtime.md).

## Chat works but the agent can't read a file

1. Check the device, account, agent and working directory. Files with the same name can exist in different folders. In Cloud, [verify the upload](cloud-usage.md). On Android, choose the file again and check which item you granted access to.
2. Ask the agent to “List just the file names in the current directory”. If the file isn't there, switch to the correct [workspace](../concepts/workspaces.md) or copy only that file into it.
3. If the file is listed but unreadable, try a small plain text copy. If that works, check the original for encryption, damage or a format requiring conversion. For permission errors, narrow the request instead of granting access to an entire drive.

## The reply says the file was saved but it's missing

- Ask “Don't regenerate the file. Report its relative path and size, then read back the first two lines.” A text reply or code sample alone doesn't confirm a write.
- Refresh the folder in the workspace **used for the task** and search subfolders by name. Download cloud files to your device. On Android, app storage may differ from Downloads.
- Compare contents and modification times before replacing anything. If you need to repeat a job, save it under a new name. See [Reading and writing files](../tools/workspace-files.md).

## An existing chat ignores a change to preferences

Compare the same message in a new thread. The initial instructions and memories already supplied to an existing thread aren't rewritten on each change. To adjust just this task, add the instruction in the current thread. See [Memory](../concepts/memory.md) and [Prompts and skills](../concepts/prompt-and-skills.md).

## Asking for help

Include the app version, operating system, time of failure, last successful step and exact error. Reproduce with a non-sensitive sample. Crop screenshots and hide accounts, keys, QR codes, addresses and document contents. Back up your data before clearing storage or uninstalling.
