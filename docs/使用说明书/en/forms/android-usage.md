---
title: Android Usage
nav_title: Usage
summary: Android usage: model setup, chat and approvals, attachments, threads and workspaces, files and export, online updates, troubleshooting and recovery.
updated_at: 2026-12-16
---

# Android Usage

## Configure models

1. Open Settings → Models → Add model.
2. Fill in the config name, pick the model type and provider preset, then enter the model name, endpoint (such as `https://example.com/v1`) and API key.
3. For an accurate context size, enter it and tap Probe context; save after it succeeds.
4. Turn on Set as default model when needed. Model settings are stored on the phone and apply to new tasks.

<div class="docs-preview-grid">
  <figure>
    <img src="/docs/images/guide-android-models.png" alt="Android model config list: models, default badge and add button">
    <figcaption><strong>Models</strong>: each row shows type, name, endpoint and the default badge; tap a row to edit, or Add model at the top right.</figcaption>
  </figure>
  <figure>
    <img src="/docs/images/guide-android-model-editor.png" alt="Android model editor: basic settings, context probe and advanced settings">
    <figcaption><strong>Model editor</strong>: basic settings cover default, name, type, provider, model, endpoint, key and context length, with a context probe; advanced settings expand by type.</figcaption>
  </figure>
</div>

- Model types include Language model, Embedding model, Speech-to-text, Text-to-speech, Image generation and Video generation.
- Advanced settings cover temperature, timeout, max output, thinking, max rounds, history ratio, reasoning effort, simulation speed, API mode (Chat Completions / Responses), tool call mode, capabilities (vision, audio, stream usage), default subagent model, max subagents (1–64) and type-specific parameters.
- Tap the model name at the top of chat to switch the model for the active thread; tap the brain icon to view the context window, usage and compaction records.

## Chat, inquiries and approvals

- Type a goal in the composer and send. The timeline shows thinking, tool batches and the final reply. Reply rows show turns, duration, tokens and copy controls.
- When the model needs more input, an inquiry card appears; pick an option or type an answer, then send. The send key stays disabled until every question is answered.
- With permission approval set to Suggest or Auto edit, a confirmation card appears before running commands or writing files, offering Allow once or Deny. Android does not offer “allow for this session”.
- Settings → Agent edits the greeting, extra prompt, enabled tools, preset questions (up to 12) and the three permission modes: Suggest (confirm each step), Auto edit (confirm commands) and Full auto (default).

## Attachments and phone control

Tap + on the left of the composer to open the plus panel:

<div class="docs-preview-grid">
  <figure>
    <img src="/docs/images/guide-android-plus.png" alt="Android composer plus panel: preset questions, upload file, take photo, record video">
    <figcaption><strong>Plus panel</strong>: preset questions only fill the draft for editing; Upload file opens the system picker; photos and videos are saved into the workspace and attached to the composer.</figcaption>
  </figure>
</div>

- **Upload file**: pick files from the phone; they attach to the next message. The workspace file page can also upload into the current directory.
- **Take photo / Record video**: the result is saved into the workspace `temp/chat_media/source`, shown as a thumbnail on the composer and announced to the model with the next message.
- **Phone control**: after granting the accessibility service, the agent can use Phone control to read the UI, tap, swipe, type, press system keys, open apps / URLs / system settings, read the clipboard and take screenshots; Android screen captures via screen capture authorization; Android notifications reads and clears notifications with notification access. Tool availability follows the tool switches in Settings → Agent.
- Screen capture is authorized per session and can take repeated screenshots; stop it from the system notification.

## Threads, workspaces and files

After [signing in](../interlink/index.md), switch to [Cloud threads](../interlink/local-device.md) at the top of the drawer. To use files on the phone from a browser, follow [Cloud to local](../interlink/cloud-control.md).

- **New thread**: tap the pencil button at the top of chat, or + on the workspace row in the drawer. The new thread belongs to the active workspace.
- **Switch workspace**: tap the workspace row in the drawer to open the workspaces page. Switching opens that workspace's latest thread, or creates one if it has none; the working directory and later tasks use that workspace's folder. A new workspace can use an app-managed folder or an existing phone folder (choosing a phone folder needs All files access).
- **Archive and restore**: choose Archive in the thread menu, or long-press into multi-select and archive in batches. Archived threads appear under Settings → Archived sessions, where a thread can be restored or permanently deleted.
- **Working directory**: the lower drawer browses the current directory directly; the full file page has Clear, Upload file and Refresh in the top bar. Tap a file to open it in a system app, or ⋮ for Save to phone, Rename, Move, Open file location and Delete.

<div class="docs-preview-grid">
  <figure>
    <img src="/docs/images/guide-android-workspace.png" alt="Android working directory page: folder and file list with clear, upload and refresh at top right">
    <figcaption><strong>Working directory</strong>: tap a folder to enter, or a file to open it in a system app; Clear, Upload file and Refresh sit at the top right.</figcaption>
  </figure>
  <figure>
    <img src="/docs/images/guide-android-file-actions.png" alt="Android file action sheet: save to phone, rename, move, open location, delete">
    <figcaption><strong>File actions</strong>: Save to phone writes a copy to Downloads; Move offers the root, parent or a subfolder; Delete cannot be undone.</figcaption>
  </figure>
</div>

Clear deletes every file and folder in the current directory with no undo. Save anything you need with Save to phone first.

## Export and backup

| Item | How | Where it goes |
| --- | --- | --- |
| Workspace file | File menu ⋮ → Save to phone | Phone Downloads |
| Full thread log | Thread menu → Thread trajectory → download icon Export thread log | A `.jsonl` in phone Downloads |
| Skill | Settings → Skills → Export | A zip in phone Downloads |
| Config and local databases | Settings → Data & recovery → Back up now | App cache directory, latest 5 archives, excludes workspace files |

The trajectory page filters All / Chat / Tools / System and shows per-round duration, tokens, tool calls and failures. Long threads render the recent window; an exported log contains the full thread.

<div class="docs-preview-grid">
  <figure>
    <img src="/docs/images/guide-android-trajectory.png" alt="Android thread trajectory page: timeline, filters and export button">
    <figcaption><strong>Thread trajectory</strong>: inspect rounds, tool calls and failures; the download icon at top right exports the `.jsonl` thread log.</figcaption>
  </figure>
  <figure>
    <img src="/docs/images/guide-android-restore.png" alt="Android data & recovery restore section: backup list, path field and restore button">
    <figcaption><strong>Restore from backup</strong>: pick a listed backup or enter another backup path; confirming restores config and databases on the next launch.</figcaption>
  </figure>
</div>

To restore: open Settings → Data & recovery, pick a backup or enter a path, tap Restore selected backup, confirm, then fully quit and reopen the app. Do not send messages during a restore. A restore overwrites local config and databases (including WAL) and does not include workspace files.

## Online update

1. Open Settings → Help & about → Online update.
2. Pick the update source: Cloud uses the signed-in Server (sign in under Settings → Account first), GitHub fetches public releases.
3. Tap Check for updates; when a new version exists, download the package and watch the progress, then tap Install update.
4. The first update needs the Install apps permission. Complete installation in the system installer, then open wunder again.

Packages are checked for size, sha256, package name and signature. Updating replaces the app and keeps chats, workspaces and settings.

## Troubleshooting and recovery

- **Model call fails or no reply**: check endpoint, API key, model name and default model under Settings → Models, tap Probe context to verify, and confirm the phone has network access. Model changes apply to new tasks; switch the model at the top of an old thread and retry.
- **Command reports python, git or a tool missing**: open Settings → Runtime, install Ubuntu, tap Retry if it failed, and confirm “Run commands in Ubuntu” is on; before installation commands use Android's `sh` / `toybox`. Installation needs enough free space.
- **Background task stops or completes silently**: grant Notifications under Settings → Permissions and set Battery optimization to unrestricted; do not dismiss the foreground service notification.
- **Phone control, screenshots or notification reading unavailable**: tap the matching item in Settings → Permissions to open the system page; screen capture is authorized per session and can be stopped from the notification; denying one does not affect others.
- **File deleted or directory cleared**: deleting files and clearing the working directory cannot be undone. Restore from a copy in Downloads or the cloud and upload it again; config backups do not include workspace files.
- **Thread archived or deleted by mistake**: restore archived threads under Settings → Archived sessions; a permanently deleted thread cannot be recovered, but a backup taken before deletion can restore the local database.
- **Data unchanged after restore**: a restore is applied on the next process start. Fully quit the app (not just background it) and reopen; do not send messages during the restore.
- **App crash**: reopen the app and check Settings → Data & recovery → View latest crash log, which keeps the latest 10 entries. If crashes repeat, back up local data before reinstalling. Clearing app data or uninstalling removes local sessions, config and workspaces.
- **Update check fails**: check the network and source; Cloud needs a signed-in cloud account, so switch to GitHub when signed out. Retry a failed or interrupted download, and grant Install apps if installation is blocked.
