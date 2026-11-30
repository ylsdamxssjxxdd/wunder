---
title: Android Interface
nav_title: Interface
summary: Android interface: the single-column phone workbench, settings and permission management.
updated_at: 2026-11-21
---

# Android Interface

The Desktop's Android form: it lives on your phone, calls the same engine in-process, keeps data on the device, and needs neither a Server nor a computer.

## Interface

<div class="docs-preview-grid">
  <figure>
    <div class="docs-preview-pair">
      <img src="/docs/images/wunder-cocoon.png" alt="wunder Android interface: chat on the phone">
      <img src="/docs/images/wunder-cocoon-settings.png" alt="wunder Android interface: settings and permissions">
    </div>
    <figcaption><strong>Android</strong>: the Desktop's phone form — chat on the left, settings and permissions on the right.</figcaption>
  </figure>
</div>

- **Single column**: the session drawer and model entry at the top, the timeline in the middle, the composer and plus panel at the bottom, reusing the Desktop's interface components.
- **Type in place**: the composer card is the editor — tapping it raises the keyboard in place and the card grows with the draft (about six lines, then it scrolls inside) instead of opening a separate page.
- **Plus panel**: above the keyboard, with Preset questions / Upload file / Take photo — presets fill the draft with the active agent's template, upload opens the system picker, and a photo is saved into the workspace `temp/chat_media/source` and attached to the composer, so the next message tells the model about it.
- **Send key**: the composer has a single right-hand key — it lights up when there is a draft (or an attachment, or an answered inquiry) and turns into Stop while a reply streams with nothing to send. The phone no longer keeps a separate voice key; use the keyboard's own voice input when you need dictation.
- **Settings**: models, appearance, archive, local runtime, permissions, online update and help.
- **Permissions**: notification, microphone, overlay, accessibility service, battery optimization and app-install state in one place; tapping jumps to the matching system page and the list refreshes on return.
- Narrow screens unfold complex capabilities on demand, with the same interaction habits as the Desktop.
