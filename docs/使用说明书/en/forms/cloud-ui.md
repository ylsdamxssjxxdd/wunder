---
title: Cloud Interface
nav_title: Chat and settings
summary: Cloud interface: device, threads and working directory on the left, timeline and composer on the right, and 11 settings categories.
updated_at: 2026-12-15
---

# Cloud Interface

The Cloud is the browser workbench delivered with the Server. Once the Server is deployed, members open `http://<host>:18001/` and sign in. The page is a single-page app, while data, models and tool execution stay on the Server. Each account maps to one agent and one fixed Cloud workspace.

<figure class="docs-preview-hero">
  <img src="/docs/images/wunder-hive.png" alt="wunder Cloud interface: workspace and files on the left, timeline and composer on the right">
  <figcaption><strong>Cloud</strong>: device selector, threads and working directory on the left; timeline and composer on the right.</figcaption>
</figure>

## Left column

- **Device selector** (top left): defaults to Cloud. After you turn on Allow remote local access and Share workspace and threads in Settings → Account on Desktop or Android, the bound devices appear here and you can switch to their workspaces and threads. See [Device interlink](../capabilities/interlink.md).
- **Cloud workspace**: always expanded, with the thread count beside it; the `+` on the right is the only place to create a thread. Thread rows show a run-state icon; hover or right-click for Rename, Trajectory and Archive. The context menu also offers Select multiple, and right-clicking empty space starts multi-select for bulk archiving. Running or locked threads cannot be archived.
- **Working directory**: the Cloud has a single workspace and one file tree, placed under the thread tree. The toolbar holds Upload to current folder, Search file names, Clear working directory and Refresh. The tree supports drag-to-move and Ctrl / ⌘ or Shift multi-select. Right-click a file or folder to Preview, Download, create a folder or file, Rename, Quote in chat, view Properties or Delete; folders also offer Open and Download as zip.
- **Bottom**: the current user sits at bottom left and opens Settings; the bell on the right opens System messages.

<div class="docs-preview-grid">
  <figure>
    <img src="/docs/images/guide-cloud-thread-menu.png" alt="Cloud thread context menu: Rename, Trajectory, Archive, Select multiple">
    <figcaption><strong>Thread menu</strong>: Rename, Trajectory and Archive; Select multiple archives threads in bulk.</figcaption>
  </figure>
  <figure>
    <img src="/docs/images/guide-cloud-workspace.png" alt="Cloud working directory: file tree with upload, search, clear and refresh tools">
    <figcaption><strong>Working directory</strong>: upload, search, clear and refresh; right-click a file or folder for more actions.</figcaption>
  </figure>
</div>

## Timeline and replies

- A conversation starts with the agent's greeting. The eye button beside it opens the prompt preview, showing the agent's system prompt, memories and tool list.
- Above each reply, Work process shows the step count and folds thinking, file reads and writes, tool calls and interim output. The latest turn is expanded by default, and running, completed and stopped states appear on the fold header.
- Each reply ends with duration and token statistics plus a copy button; when available, it also offers Fork from here and Resume after an interruption. User messages show the time and user-turn number (U1, U2 and so on).
- The timeline loads in windows and continues fetching earlier messages as you scroll up. Long work processes load in pages.

## Composer

- **Input and send**: a multiline box. In Settings → General, Send key can be set to Enter, Ctrl + Enter or No shortcut hint (button only). The send button is available with text, attachments or an inquiry selection, and turns into Stop while a reply is running.
- **Slash commands**: type `/` for suggestions. `/new` (alias `/reset`) creates a thread, `/stop` (`/cancel`) stops the current session, `/goal` sets or views a goal, `/compact` triggers context compaction and `/help` (`/?`) shows command help.
- **Preset questions**: `+` opens the agent's preset questions; picking one fills the draft without sending it. With none configured, it shows "This agent has no preset questions yet".
- **Background tasks and subagents**: the terminal icon on the left of the composer shows running background commands, and the robot icon shows subagents. Click either to view output and details or terminate a background task.
- **Context and model**: the brain icon opens the context window card. The model name and caret open the model picker, which lists only models configured and granted to you by an administrator; tags show context length, source (System / Custom) and Default. Picking a model switches the current thread to it. With no models available, the picker asks you to contact an administrator.
- **Attachments**: drop files or folders straight onto the composer, or pick Quote in chat from the working directory. Sending stays disabled while attachments are being parsed or uploaded.

<div class="docs-preview-grid">
  <figure>
    <img src="/docs/images/guide-cloud-presets.png" alt="Cloud composer plus panel: list of preset questions">
    <figcaption><strong>Preset questions</strong>: pick one to fill the draft, edit it, then send.</figcaption>
  </figure>
  <figure>
    <img src="/docs/images/guide-cloud-model-picker.png" alt="Cloud model picker: model name, context length and default tag">
    <figcaption><strong>Model picker</strong>: only admin-approved models, with context length, source and default tags.</figcaption>
  </figure>
</div>

## Settings

Click the user at bottom left to open Settings. The categories on the left are searchable, and there are 11 of them:

| Category | Contents |
| --- | --- |
| General | Send key, language, theme mode (Forest, Mountain, Deep Sea, Orange Juice), font size (12–20) and the Help Docs entry. Administrators also see a Testing section. |
| Account | Avatar, username and password; statistics, remaining quota, daily grant and 14-day run / token / quota trends; Log out and the Behold Wunder 3D view. |
| MCP | Personal MCP servers: add, edit, delete, connect and refresh. Connected servers list their tools for you to enable; add a server field by field or paste JSON to import. |
| Skills | Custom and built-in skills; view and edit files in the skill folder, import a zip, export and refresh. |
| Agent | Agent name, greeting, extra prompt, tools (built-in / MCP / skills / knowledge base, searchable and selectable as a group) and preset questions. Fields locked by an administrator preset are read-only and marked "Set by administrator". |
| Companion | Animated avatar visibility, message hints, scale, position and library; a companion appears only after the agent is bound to an animated avatar. |
| Scheduled tasks | Pick a workspace, set the trigger message, send time and a one-off or repeating interval (at most 1 day), enable or disable, and view run history. |
| Memory | Search, tag-filter, edit and delete long-term memory entries. |
| Channels | Add, edit and delete channel accounts; bind by QR code, enable or disable and view channel logs. |
| My devices | Online state of interlinked devices, the device connection switch, Open remote workspace, Clear snapshot and Remove device. |
| Archived threads | Search, page through archived threads, restore or delete them permanently. |

<img src="/docs/images/guide-cloud-settings-general.png" alt="Cloud Settings, General page: 11 categories on the left and send key, language, theme mode and font size on the right">
*Figure 1: Settings → General. All 11 categories sit on the left; send key, language, theme mode and font size apply immediately, and Help Docs sits at the bottom.*

<img src="/docs/images/guide-cloud-settings-agent.png" alt="Cloud Settings, Agent page: name, greeting, extra prompt and tool selection">
*Figure 2: Settings → Agent. An administrator preset may lock the name, greeting and extra prompt; below, tools are grouped with checkboxes, followed by preset questions and Save.*

## Boundaries

- The browser interface has no interactive terminal; commands run inside the Server sandbox on the agent's behalf.
- The Cloud cannot see local files that were not uploaded. Use [Desktop](desktop-usage.md) to work with local files directly or to open an interactive terminal.
- Cloud and the Admin are separate interfaces; ordinary members never see the Admin. The Admin entry and panels are documented in [Admin Interface](admin-ui.md).
