---
title: Desktop Usage
nav_title: Usage
summary: Desktop usage: models, chat and approval, screenshots, cloud account, backup, restore and online updates.
updated_at: 2026-12-16
---

# Desktop Usage

Desktop keeps configuration, files, tools and thread records on your computer. Configure a model first, then send messages; when something fails, check the matching settings page.

## First launch

<figure class="docs-preview-hero">
  <img src="/docs/images/guide-desktop-home.png" alt="wunder Desktop first launch: a banner above the composer says no model is configured, with a Set up model button">
  <figcaption><strong>First launch</strong>: with no model configured, a banner above the composer asks you to add one; Set up model opens Settings → Models and creates a config.</figcaption>
</figure>

1. Start wunder Desktop; it opens the Default workspace and a new session.
2. Click Set up model above the composer. Desktop opens Settings → Models and immediately creates a new model config.
3. You can also open Settings → Models later and click Add model above the config list.
4. After saving, return to chat, click + beside Default workspace to start a thread and send a message; a reply confirms the model is connected.

## Configure a model

<figure class="docs-preview-hero">
  <img src="/docs/images/guide-desktop-model-setup.png" alt="Desktop model settings: model type, provider preset, model name, base URL, API key and context length">
  <figcaption><strong>Model settings</strong>: Basic settings covers Config name, Model type, Provider preset, Model name, Base URL, API key and Context length; Save, Set as default and Delete are at the top right.</figcaption>
</figure>

1. Open Settings → Models. The Config list on the left shows existing configs; the one with a gold star is the current default model.
2. Edit Basic settings:
   - **Config name**: a display name in the UI.
   - **Model type**: Language model, Embedding model, Speech-to-text, Text-to-speech, Image generation or Video generation. Each type shows only the parameters it needs.
   - **Provider preset**: choose the provider class first; the list is filtered by model type. For OpenAI-compatible services choose `openai_compatible` and enter a Base URL; common providers (OpenAI, Anthropic, Google, OpenRouter, DeepSeek, Qwen, Ollama, etc.) have presets.
   - **Model name**: the upstream model ID required by the provider, not necessarily the display name in the UI.
   - **Base URL**: for example `https://example.com/v1`; follow the provider's documentation.
   - **API key**: stored only in local settings; when editing an existing config, leave it empty to keep the current value.
   - **Context length**: enter it manually or click Probe context to query the provider. Probing only fills the form; click Save to apply.
3. Click Save at the top right. Click Default to make it the default model.
4. Configs stay on this machine and changes apply to new tasks. Deleting a model removes the config; conversations using it fall back to the default model.

<figure class="docs-preview-hero">
  <img src="/docs/images/guide-desktop-model-provider.png" alt="Model provider preset dropdown: virtual_replay, openai_compatible, gufo, openai, anthropic, google, google_vertex, openrouter and more">
  <figcaption><strong>Provider presets</strong>: the list is filtered by model type. The built-in Virtual model (`virtual_replay`) replays demo logs and verifies the interface; it does not connect to a real model service.</figcaption>
</figure>

Advanced settings expand on demand and cover temperature, timeout, max output tokens, thinking token budget, max tool rounds, history compaction threshold, default reasoning effort, vision and audio support, stream usage, API mode (Chat Completions / Responses), tool call mode, and the default subagent model and max subagents. Speech, image and video models expose their own parameters.

## Switch models

<figure class="docs-preview-hero">
  <img src="/docs/images/guide-desktop-model-picker.png" alt="Desktop composer model menu: local models with a Default badge, the Virtual model, and model settings at the bottom">
  <figcaption><strong>Model menu</strong>: click the model name at the lower right of the composer; the Default badge marks the default model, and Model settings at the bottom opens the settings page.</figcaption>
</figure>

- Click the model name at the lower right of the chat page; the selected model applies to later requests in the current thread only, not to other threads or the default model.
- After signing in to a cloud account, cloud models also appear in the list. The engine manages them and removes them on sign-out.
- New threads use the default model from Settings → Models.

## Chat and permission approval

- Enter a goal in the composer and send it. While a reply is generated, thinking, tool calls and the final reply appear by user turn; tool cards expand on click. Enter sends by default and can be changed in Settings → General.
- Sending while a turn is running puts the message under Waiting to send; it goes out after the current turn ends. The send key becomes Stop while generating, and stopping does not undo operations already executed.
- When the model needs more information, an inquiry card appears; answer it before sending.
- Whether running commands, writing files or desktop control needs confirmation is decided under Settings → Agent → Permission approval:

<figure class="docs-preview-hero">
  <img src="/docs/images/guide-desktop-approval-mode.png" alt="Desktop Settings Agent page bottom: preset questions and permission approval, showing Suggest, Auto edit and Full auto">
  <figcaption><strong>Permission approval</strong>: choose Suggest (confirm each step), Auto edit (confirm commands) or Full auto at the bottom of Settings → Agent; preset questions sit above.</figcaption>
</figure>

- **Suggest (confirm each step)**: asks before running commands, writing files and desktop control.
- **Auto edit (confirm commands)**: allows file edits automatically; commands still need confirmation.
- **Full auto**: the agent executes without step-by-step prompts.

<figure class="docs-preview-hero">
  <img src="/docs/images/guide-desktop-approval.png" alt="Desktop approval card above the composer: Approval required, Modify file, writing a temp file, with Deny, Allow once and Allow for session">
  <figcaption><strong>Approval card</strong>: above the composer, showing the type and target of the pending action, with Deny, Allow once and Allow for session.</figcaption>
</figure>

When the card appears, check the action type, target file or command before choosing: Deny skips this step; Allow once allows only this call; Allow for session stops asking for the same kind of action in the current conversation.

## Files, voice and screenshots

- **Files**: drop files into the Working directory panel in the left sidebar, or drop them onto the composer to insert reference paths at the caret; you can also right-click a file in the working directory and choose Reference in chat. The agent reads and writes files in the workspace directly, so no upload is needed.
- **Voice input**: choose + → Voice input to start recording; the transcript goes into the composer for editing before sending. Configure a default speech-to-text model under Settings → Models first.
- **Preset questions**: + → Preset questions fills the composer with a saved question instead of sending it.

### Screenshots

<figure class="docs-preview-hero">
  <img src="/docs/images/guide-desktop-screenshot.png" alt="Desktop region screenshot selector: the screen is dimmed with a top hint asking to drag a region and cancel with right-click or Esc">
  <figcaption><strong>Region capture</strong>: + → Screenshot and `F1` both hide the workbench before selection, while `F2` keeps it; the top hint says drag to select, right-click or Esc to cancel.</figcaption>
</figure>

- `F1` hides the workbench first, then opens the region selector, capturing what is behind the window.
- `F2` keeps the workbench visible and opens the region selector directly.
- Both shortcuts work only while the workbench window has focus, so they never take `F1` / `F2` from other apps. On Linux Wayland the shortcut may be unavailable; use + → Screenshot or the tray menu instead.
- Selection controls: drag to select; after releasing, drag inside the selection to move it or drag any of the eight handles at the corners and edges to resize it; arrow keys move 1 pixel and `Shift` + arrow keys move 10 pixels; `Enter` confirms, `Esc` or right-click cancels.
- Press `Space` to snap to the window or control under the pointer; on Windows, UI Automation then refines it to buttons, tabs, list items and other controls. If no control is found, the window rectangle is kept and manual adjustment still works.
- A confirmed capture is added to the composer and copied to the system clipboard. The tray context menu also offers Screenshot and Fullscreen screenshot.

## Cloud account and sync

<figure class="docs-preview-hero">
  <img src="/docs/images/guide-desktop-account.png" alt="Desktop Settings Account page: cloud sign-in form, Sync basic settings, Allow remote local access, Share workspace and threads, and Usage">
  <figcaption><strong>Account settings</strong>: enter the server address, username and password from your organization to sign in; toggle basic settings sync, remote local access and workspace sharing, and check 14-day usage below.</figcaption>
</figure>

- **Sign in**: enter the server address from your organization (for example `https://cloud.example.com`) and your cloud username and password; the password is never stored. After signing in you can use cloud models and shared quota; local models and files do not depend on signing in.
- **Sync basic settings**: syncs theme, avatar and send-key preferences while signed in.
- **Allow remote local access**: shares only device status by itself. To [use Cloud from Desktop](../interlink/local-device.md), just sign in and leave this off.
- **Share workspace and threads**: turn this on as well to [operate this device from Cloud](../interlink/cloud-control.md). Authorized remote operations do not prompt individually on this device.
- **Usage**: shows runtime, tokens and quota for the last 14 days; quota is managed by the cloud server.

## Backup and restore

<figure class="docs-preview-hero">
  <img src="/docs/images/guide-desktop-data.png" alt="Desktop Settings Data and recovery page: local backup, restore list and crash logs">
  <figcaption><strong>Data & recovery</strong>: Back up now creates a zip of config and local databases (including WAL); restore from the list or any file; view the latest crash log below.</figcaption>
</figure>

- **Back up now**: packages `<root>/config` and the top-level local databases under `<root>/data` (including WAL and SHM) into `<root>/backups/wunder-backup-<timestamp>.zip`, keeping the latest 5 backups. Workspace files are not included.
- **Restore**: select a backup from the list, or click Choose file… to pick a zip elsewhere, then click Restore selected and confirm. Restoring overwrites local configuration and databases and takes effect only after you fully quit and reopen the app; do not send messages during a restore. Workspace files are unaffected.
- **Crash log**: View latest crash log opens the newest crash report; up to 10 crash logs are kept. Include the relevant entries when reporting a problem, and mask accounts, keys and file contents.
- Backup and restore cover local data only; back up workspace files separately with your file manager.

## Online updates

<figure class="docs-preview-hero">
  <img src="/docs/images/guide-desktop-update.png" alt="Desktop Settings General page: software update source and Check for updates, with Open help and thread render stress below">
  <figcaption><strong>Software updates</strong>: pick a source under Settings → General and check for updates to update the Desktop app, CLI and supplement together; Open help and thread render stress sit below.</figcaption>
</figure>

1. Open Settings → General and choose an Update source: `GitHub` (default, public releases, works without signing in) or Cloud account (sign in under Settings → Account first).
2. Click Check for updates. When a new version is available, the version and release notes appear; click Update to download and apply the Desktop app, CLI and supplement in order. The Desktop app needs a restart after its update and the button changes to Restart to update or restarts automatically.
3. Downloads are checked for size and sha256; failures show a reason and can be retried. CLI and supplement updates take effect without restarting the app, and the supplement refreshes the tool environment immediately.
4. Open help opens the manual in a separate local window. Thread render stress generates synthetic threads to check long-list rendering and is not needed for daily use.

## Workspaces and threads

- **New workspace**: click + beside the device row in the left sidebar, choose a local folder and enter a name. The working directory then points at that folder.
- **New thread**: click + beside the workspace name in the sidebar. The new thread appears under that workspace.
- **Archive a thread**: choose Archive from a thread's context menu. Settings → Archived threads lets you review, restore or permanently delete archived threads; permanent deletion cannot be recovered locally.
- **View trajectory**: choose Trajectory view from a thread's context menu to inspect per-turn duration, tokens, tool calls and failures, or export a `.jsonl` log. See [Desktop Interface](desktop-ui.md) for the interface.

## Troubleshooting and recovery

- **Model errors or no reply**: confirm a default model exists under Settings → Models, check the Base URL, model ID and API key, and use Probe context to verify. Changes apply to new tasks; switch models from the composer in an old thread and retry. See [Troubleshooting](troubleshooting.md) for more.
- **Command cannot find python, git or ffmpeg**: open Settings → Runtime and check that paths are empty (auto-detect) or point at executables under `<root>/opt`; if components are missing, click Import supplement… and import a zip/tar.gz supplement. See [Desktop Runtime](desktop-runtime.md).
- **Approval prompts keep appearing**: check Settings → Agent → Permission approval; Suggest (confirm each step) and Auto edit (confirm commands) ask for the corresponding actions.
- **Screenshot shortcuts do nothing**: `F1` / `F2` work only while the workbench window has focus; on Wayland use + → Screenshot or the tray menu.
- **A file was deleted by mistake**: deleting local files in the working directory cannot be undone; look in the file manager, trash or a cloud copy first. Backups from Data & recovery do not include workspace files.
- **Nothing changed after restoring a backup**: restore takes effect on the next process start; fully quit the app and reopen it. Closing the window to the tray does not quit.
- **The app crashed**: reopen it and go to Settings → Data & recovery → View latest crash log for the latest report. If it keeps crashing, back up first and then consider reinstalling. Uninstalling keeps configuration, session data and workspaces.
