---
title: Desktop Interface
nav_title: Find controls
summary: Desktop interface: main window, workspaces and working directory, composer, settings and thread trajectory.
updated_at: 2026-12-15
---

# Desktop Interface

The local AI workbench and default entry point for individuals: it runs on your own computer, calls the engine natively in the same process, binds no port, makes no local HTTP/WebSocket hop, and needs no Server. The main window has only two pages, chat and Settings; everything else unfolds as panels and dialogs.

## Main window

<figure class="docs-preview-hero">
  <img src="/docs/images/guide-desktop-main.png" alt="wunder Desktop main window: workspaces and threads, working directory, greeting and composer">
  <figcaption><strong>Main window</strong>: the left sidebar holds the device and workspaces, thread list, working directory and Settings; the right side holds the greeting, timeline and composer.</figcaption>
</figure>

- **Left sidebar**: the top device row reads "Local · wunder Desktop"; after signing in to a cloud account you can switch devices here. The + on its right creates a workspace. A workspace lists its threads: click one to switch; right-click a thread for Rename, Trajectory view, Archive and Multi-select. Settings at the bottom opens the settings page.
- **Working directory**: the lower sidebar shows the current workspace's file tree with search and refresh; drop files onto it, or right-click to create a file or folder. A file's context menu has Open, Open File Location, Rename, Reference in chat and Delete.
- **Timeline**: an empty thread shows the greeting; after you send a message it shows thinking, tool calls and the final reply by user turn. Tool cards expand on click; failures are shown in red.
- **Composer**: a multi-line input at the bottom; the + menu offers Preset questions, Voice input, Screenshot and Open CLI; the model name at the lower right shows the model used by this thread and opens model switching or model settings. Sending while a turn is running adds the message to Waiting to send and sends it after the current turn; the send key turns into Stop while generating.
- **Tray**: minimizing to the system tray keeps the app running in the background; click the tray icon to restore, and use its context menu for Screenshot, Fullscreen screenshot or Exit.

## Workspaces and working directory

<figure class="docs-preview-hero">
  <img src="/docs/images/guide-desktop-workspace-dialog.png" alt="New workspace dialog: choose a source folder and enter a workspace name">
  <figcaption><strong>New workspace</strong>: click + beside the device row, choose a readable and writable local folder as the source folder; the name defaults to the folder name and can be edited before Create workspace.</figcaption>
</figure>

- Each workspace binds one local folder as its working directory. After creation the workspace appears in the left sidebar; the + beside it starts a new thread. Switching workspaces switches the file root too.
- Editing a workspace changes its name and source folder; deleting a workspace does not delete files on disk.
- The working directory supports search, refresh, file drops, and right-click creation of files and folders. Reference in chat inserts the file path into the composer; Open File Location reveals it in the system file manager.

<figure class="docs-preview-hero">
  <img src="/docs/images/guide-desktop-workspace-files.png" alt="Working directory file context menu: Open, Open File Location, Rename, Reference in chat and Delete">
  <figcaption><strong>Working directory</strong>: right-click a file to open it, show it in the file manager, rename it, reference it in chat or delete it. Deleting a local file cannot be undone, so check the target first.</figcaption>
</figure>

## Composer and panels

<figure class="docs-preview-hero">
  <img src="/docs/images/guide-desktop-composer-plus.png" alt="Desktop composer plus menu: Preset questions, Voice input, Screenshot and Open CLI">
  <figcaption><strong>Composer menu</strong>: the + menu contains Preset questions, Voice input, Screenshot (F1/F2) and Open CLI; preset questions only fill the draft and can be edited before sending.</figcaption>
</figure>

- **Switch model**: click the model name at the lower right of the composer; the chosen model applies to subsequent requests in the current thread. Model settings at the bottom opens the settings page.
- **Open CLI**: opens an interactive terminal panel with the current workspace as its working directory.
- **Other panels**: MCP, skills, companion avatar, subagent details, thread trajectory, patch diff cards, the screenshot overlay and remote command approvals open as panels or dialogs on demand rather than as main-window pages.

## Settings

The left side of Settings has a search box and 13 categories; the right side shows the active category. Typing in the search box filters categories.

| Category | Contents |
| --- | --- |
| General | Theme, send key, interface language, font size, software updates, manual and thread render stress |
| Runtime | Paths for Python, Git, rg, FFmpeg, Node, shell and Bash, plus supplement import |
| Account | Cloud sign-in, basic settings sync, remote access and usage |
| Models | Model configs, default model, context probing and advanced parameters |
| MCP | External MCP servers |
| Skills | Import, export and edit skills |
| Agent | Name, greeting, extra prompt, tools, preset questions and permission approval |
| Companion | Desktop companion avatar, size and hint bubbles |
| Scheduled tasks | Scheduled jobs and run records |
| Memories | Long-term memory entries |
| Channels | Channel accounts, bindings and logs |
| Archived threads | Review archived threads, restore or delete them permanently |
| Data & recovery | Local backup, restore and crash logs |

## Thread trajectory

<figure class="docs-preview-hero">
  <img src="/docs/images/guide-desktop-trajectory.png" alt="wunder Desktop thread trajectory: timeline lanes and filters on top, model and tool steps by turn in the middle, record details on the right">
  <figcaption><strong>Thread trajectory</strong>: switch between Duration, Usage, Turns and Calls at the top, search the full thread or export the log; the left lists model and tool steps by turn, and the right shows Overview and raw data for the selected record.</figcaption>
</figure>

- Open from a thread's context menu with Trajectory view. The top time band has Input, Model and Tools lanes; below it lists user messages, model output, tool calls and failures by turn.
- Selecting a record shows status, hierarchy, start time, duration, tokens and input/output under Overview, and raw fields under raw data.
- Export log saves the complete thread as `.jsonl`. Logs may contain conversation content and workspace paths; redact them before sharing.

## Fonts

The UI uses MiSans (a free commercial font from Xiaomi) for body text, with DejaVu Sans for symbols and monochrome Noto Emoji for emoji (colour emoji fonts do not render under the Desktop's software rendering, so emoji are black and white). MiSans and both fallbacks are embedded in the app, so target machines need no preinstalled Chinese fonts; where MiSans and a fallback overlap, MiSans provides the glyph. Chinese text therefore matches Android and does not change with the system language.
