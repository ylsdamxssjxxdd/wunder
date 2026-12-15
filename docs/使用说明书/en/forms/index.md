---
title: Get started with wunder
nav_title: Start here
summary: Pick your device, send a message, then try reading a file. Test the model connection and file access separately.
updated_at: 2026-12-15
---

# Get started with wunder

For files on your own computer, choose **wunder Desktop**, the local AI workbench. You don't need to run a server. If your team gave you a web address and an account, open **wunder Cloud** in your browser.

## Pick your starting point

- **Computer**: [Install Desktop](desktop-deploy.md) → [Find your way around](desktop-ui.md) → [Connect a model and chat](desktop-usage.md).
- **Android phone**: [Install the APK](android-deploy.md) → [Find chat and settings](android-ui.md) → [Send a message and choose a file](android-usage.md).
- **Browser**: [Explore Cloud](cloud-ui.md) → [Sign in and work with files](cloud-usage.md). Files on your computer aren't in your cloud workspace until you upload them.
- **Terminal**: [Install the CLI](cli-deploy.md) → [Interactive and command examples](cli-usage.md).
- **Administrator**: [Deploy the server](cloud-deploy.md) → [Find the admin console](admin-ui.md) → [Manage users and agents](admin-usage.md).

## Try two messages

1. Choose an agent and send “Reply with just: Received”. A text reply confirms that the model can respond in this chat. If you get no reply, [check the connection and account](troubleshooting.md) before changing file permissions.
2. Put two different lines of non-sensitive text in `sample.txt` in the current workspace. In Cloud, upload it and wait for it to appear in the file list. Send “Read sample.txt and quote the second line exactly. Do not change the file.”
3. Compare the reply with your file. If you get instructions instead of a quote, or the line doesn't match, inspect the tool result and check the [workspace and directory](../concepts/workspaces.md).

**Use a copy of your own material first.** Request changes in a new file, then open it to check the result. Review the destination and scope before deleting, overwriting or sending anything externally. A remote model may receive excerpts even if the file itself stays on your device.

## Next steps

- [Organize files, read a web page or work with images and audio](../tools/index.md)
- [Continue a task or start a separate thread](../concepts/sessions-and-rounds.md)
- [Save a preference for future chats](../concepts/memory.md)
- [Schedule a reminder or recurring task](../concepts/core-scheduled-tasks.md)
- [Find missing files, unavailable tools and stalled tasks](troubleshooting.md)
