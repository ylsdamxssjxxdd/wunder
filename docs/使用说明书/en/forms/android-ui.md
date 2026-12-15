---
title: Android Interface
nav_title: Drawer and files
summary: Android interface: session drawer, chat page, plus panel, settings and workspaces.
updated_at: 2026-12-15
---

# Android Interface

Use wunder on your phone without connecting to a computer. Send a message in the current thread, or open the top-left menu to switch workspaces, find files and open settings.

## Main screen

<div class="docs-preview-grid">
  <figure>
    <img src="/docs/images/guide-android-drawer.png" alt="Android session drawer: device, workspace, thread list, working directory and settings">
    <figcaption><strong>Session drawer</strong>: opened from the top-left menu; the top switches device, followed by workspace and new thread, the thread list, the working directory and settings at the bottom.</figcaption>
  </figure>
  <figure>
    <img src="/docs/images/guide-android-inquiry.png" alt="Android chat page: top model entry, message timeline, inquiry card and composer">
    <figcaption><strong>Chat page</strong>: the top shows the current model and a brain icon for context; the timeline shows messages and tool runs; answer an inquiry card before sending the turn.</figcaption>
  </figure>
</div>

- **Top bar**: the left button opens the session drawer. In the middle are the model name and a brain icon: tap the brain for the context window, tap the model name to switch models; background tasks and subagents also appear in that panel and can be stopped there. The right pencil button starts a new thread.
- **Timeline**: shows thinking, tool batches and the final reply; long-press for text selection and copy, tap tool and message cards to expand.
- **Composer**: tap to edit in place; the keyboard opens directly and the card grows with the draft (about six lines, then scrolls inside). It has one right-hand key: it lights up with a draft, attachment or answered inquiry, and becomes Stop while a reply streams with nothing to send. There is no separate voice key; use the keyboard's voice input.
- **Plus panel**: opens above the keyboard with Preset questions, Upload file, Take photo and Record video. Photos and videos are saved into the workspace `temp/chat_media/source`, attached to the composer and announced with the next message.
- **Thread actions**: tap ⋮ on a thread or long-press it for Rename, Thread trajectory, Multi-select and Archive; in multi-select tap Archive at the top. Archived threads can be restored or permanently deleted from settings.
- **Working directory**: the lower drawer lists files in the current directory. Tap the Working directory row for the full file page with Clear, Upload file and Refresh in the top bar; tap a file to open it in a system app, or ⋮ for file actions.

## Settings

Settings groups entries into three sections:

- **System**: General (theme, font size and UI language), Account (cloud sign-in, sync and remote access, usage), Runtime (Ubuntu runtime), Permissions.
- **Intelligence & tools**: Models (chat, embedding, speech, image and video configs), Agent (prompts, tool switches, preset questions, permission approval), MCP (external MCP servers), Skills (import, export and edit skills).
- **Auxiliary**: Scheduled tasks, Memory fragments, Channels, Companion, Data & recovery (local backup, restore and crash logs), Archived sessions, Help & about (manual, version and online update).

<div class="docs-preview-grid">
  <figure>
    <img src="/docs/images/guide-android-general.png" alt="Android general preferences: theme, font size and interface language">
    <figcaption><strong>General</strong>: four themes, chat font size A-/A+ and interface language (zh-CN / en-US), saved immediately.</figcaption>
  </figure>
  <figure>
    <img src="/docs/images/guide-android-workspaces.png" alt="Android workspaces page: workspace list and create entry">
    <figcaption><strong>Workspaces</strong>: switching opens the workspace's latest thread or creates one when empty; the top-right + creates a workspace, and ⋮ edits or deletes one.</figcaption>
  </figure>
</div>

## Interaction

- **Single column**: one column at a time; wide tables and large views unfold on demand.
- **Back**: the system back key and gesture close overlays, panels and pages layer by layer in drawing order.
- **Long press and menus**: long-press a thread for its action panel; files and list items use the right-hand ⋮.
- **Permissions and runtime**: open Permissions and Runtime from Settings; states and actions are described in [Android Runtime](android-runtime.md).
- The Desktop's interactive terminal, tray, global hotkeys and desktop control are not available on the phone.
