---
title: Companion System
summary: Companion package and sprite-sheet specs, how Desktop, Android, and Cloud present companions, enablement steps, state mapping, scale and position, permissions, and troubleshooting.
updated_at: 2026-12-15
---

# Companion System

A companion package is a ZIP holding a manifest and a sprite sheet; at runtime the row played depends on the session state. A companion is only a visual shell: it takes no part in execution and does not affect scheduling, so deleting one changes no functionality.

wunder Desktop, wunder Android, and wunder Cloud all use companion packages. Desktop (Windows) and Android show the selected companion as a **system-level floating companion**; the Cloud shows an in-page overlay, and the Admin maintains the global library.

## Enable and operate

### Desktop

1. Open **Settings → Companion** (you can also reach the companion library from an agent's avatar dialog).
2. Turn on **Companion avatar** and click a companion card or **Use** in the library. The default size is `0.5`; drag the **Size** slider between `0.1` and `1.6` in steps of `0.1`.
3. Keep **Message hints** on if you want speech bubbles.
4. To import a custom package, click **Import** and choose a `.zip`; to remove one, click the trash button on its card. Changes save immediately; **Refresh** rereads the local library.

The floating window exists only on Windows: left-click plays the waving animation once and shows a name bubble; dragging moves the pet and saves the position on release; the right-click menu has **Open session** and **Hide**. Hiding turns the master switch off, so re-enable it under **Settings → Companion**. Desktop on Linux has no equivalent floating window.

### Android

1. Open **Settings → Auxiliary → Companion**.
2. Grant access first: tap **Overlay permission → Grant** (turning on **Enable companion** also jumps to the system page automatically), then allow "display over other apps". On returning, the permission status refreshes to **Granted** automatically.
3. Turn on **Enable companion**. If no companion is selected, the first library entry is used automatically. Pick another under **Companion**, choose a size preset under **Size** (Mini 0.5 / Small 0.75 / Standard 1 / Large 1.25 / Extra large 1.6), and toggle **Bubble hints** as needed.
4. Interactions: tap the companion to open wunder and play the waving animation; drag to move it and save the position; long-press to hide. After hiding, reopen **Enable companion** on this page.

The Android companion is a `TYPE_APPLICATION_OVERLAY` window driven by a process-scoped thread: while the app is in the background the animation still follows the thread state; if the system reclaims the app process the overlay disappears and returns when the app is opened again. On first launch, the app releases its bundled companion packages into the local library, so they are immediately selectable in settings.

It bundles 10 sample companions, including toucan, orange-mushroom, mini-green-snail, rune-snail, dino-prince, little-snowman, cute-snake, and green-lizard; see the library list for the current set. The Cloud and the Admin ship none; an administrator uploads global companions.

### Cloud

1. Open **Settings → Companion**; these switches, visibility, size, and message hints live in the browser, so clearing browser data resets them.
2. Bind a dynamic companion to an agent under **Agent → Avatar**; whether a companion is shown is decided by that avatar binding. Global companions are read-only and maintained by an administrator in the Admin.
3. A private package is imported into the current browser's local library only and is never uploaded. The local library supports import, export, delete, and use. Global companions uploaded by an administrator are visible to all users.

The in-page companion follows chat state; its dragged position is stored in the browser and clamped to the viewport.

## Package and sprite-sheet specification

### Package structure

- The ZIP must contain `pet.json` at its root and the sprite sheet named by the manifest.
- `pet.json` fields:

```json
{
  "id": "my-companion",
  "displayName": "My companion",
  "description": "Optional description",
  "spritesheetPath": "spritesheet.png"
}
```

`displayName` also accepts the legacy alias `name`. `id` is normalized to lowercase letters, digits, `-`, and `_`; the display name is capped at 80 characters and the description at 240 characters; importing the same id again replaces the previous package. `spritesheetPath` must be a relative path inside the ZIP, with no absolute path or `..`.

- Size limits: the whole ZIP is at most 24 MB, and a single sprite sheet at most 18 MB. Import guards against path traversal inside the archive.
- Image types are recognized by extension; PNG, WebP, GIF, and JPEG are the common choices.

### Sprite sheet

- Every frame is a fixed **192 × 208** pixels; frames of the same state line up horizontally in one row, and **one state occupies one row**. Image width and height must be integer multiples of 192×208.
- Rows and states (0–8):

| Row | State | Suggested frames / cycle | Row | State | Suggested frames / cycle |
| --- | --- | --- | --- | --- | --- |
| 0 | idle | 6 / 1100 ms | 5 | failed | 8 / 1220 ms |
| 1 | running-right | 8 / 1060 ms | 6 | waiting | 6 / 1010 ms |
| 2 | running-left | 8 / 1060 ms | 7 | running | 6 / 820 ms |
| 3 | waving | 4 / 700 ms | 8 | review | 6 / 1030 ms |
| 4 | jumping | 5 / 840 ms | | | |

- Running rows play while dragging: right plays running-right and left plays running-left.
- Runtime state maps to animation: running → running (row 7); pending/waiting for input on Desktop and Android → review (row 8), while pending on the Cloud → waiting (row 6); freshly completed → jumping (row 4), then settles to waiting (row 6) after a click, drag acknowledgement, or state change; failed → failed (row 5, held about 6 seconds on Desktop and Android before idle); stopped → waiting (Desktop and Android) or idle (Cloud); everything else falls back to idle (row 0). Clicking plays waving (row 3) once.
- A package may declare fewer rows or frames; out-of-range rows or frames degrade within the available range and never crash.

## Scale, position, and hints

| Item | Rule |
| --- | --- |
| Desktop settings slider | `0.1–1.6`, step `0.1`, default `0.5`; the floating window clamps rendering to `0.1–1.8` |
| Android size presets | 0.5 / 0.75 / 1 / 1.25 / 1.6, default 0.5; the overlay clamps scale to `0.1–1.6` |
| Cloud settings slider | `0.5–1.6`, step `0.1` |
| Position | Drag results are saved; clamped to the screen or viewport work area with margins kept (Desktop margin 8 px) |

The Desktop stores the selected companion, the show switch, scale, message hints, and positions in a local `companion.overlay.json`; Android reuses the same companion store and stores settings and positions locally. The Cloud stores them in the browser, so clearing browser data resets position and preferences.

Bubble text strips images and Markdown punctuation, keeps link labels, and truncates to about 96 characters. On Desktop and Android, completion/failure hints bubble for about 3.2 seconds; clicking shows the name bubble for about 1.8 seconds.

## Permissions and storage

- The user side exposes only four read-only GET endpoints: global list, one companion's detail, its sprite sheet, and its exported package (`/wunder/companions/global*`).
- Global companion management sits on the administrator side (`/wunder/admin/companions*`): list, import, update/delete, sprite sheet, export package. The import request-body limit matches the ZIP limit, both 24 MB. The Admin is the only path for uploading global companions.
- The Desktop may add and delete companions in its local library directly; Android settings only select from the local library and offer no import/delete entry; Cloud private imports stay in the current browser and are not uploaded.
- Companion files live in a fixed companion directory (`config/data/companions/global` by default, overridable through `WUNDER_COMPANIONS_ROOT`); embedded forms such as the Desktop, Android, and CLI pin this directory to their own data directory.

## Verify and troubleshoot

- **Companion not visible**: check that the master switch is on and a companion is selected. On Android check that **Overlay permission** is **Granted** and that the system allows wunder to display over other apps; after granting, it appears within about 1 second without restarting. On Desktop confirm the system is Windows; Linux has no desktop floating window. On the Cloud confirm a dynamic companion is bound under **Agent → Avatar**.
- **Cannot find it after hiding**: on Desktop turn **Companion avatar** back on under **Settings → Companion**; on Android turn **Enable companion** back on under **Settings → Auxiliary → Companion**; on the Cloud enable **Show current companion** or the master switch.
- **Wrong animation or only one frame**: check that the sheet dimensions are integer multiples of 192×208 and each state is in its row; missing rows/frames degrade. Running, pending, done, and failed use different rows, and failure falls back after about 6 seconds.
- **Wrong size or position**: Desktop allows 0.1–1.6, Cloud 0.5–1.6, and Android offers fixed presets; out-of-screen positions are clamped back. Clearing browser data or switching browsers on the Cloud loses position and preferences.
- **Import fails**: check that `pet.json` is at the ZIP root, `spritesheetPath` points to a relative path without `..`, the ZIP is at most 24 MB and the sprite sheet at most 18 MB, and `id` and display name are non-empty.
- **No bubbles**: turn on **Message hints** / **Bubble hints**; bubbles appear only on completion or failure and strip Markdown and images, truncating to about 96 characters.
- **Android companion disappears in the background**: if the system reclaims the app process, the overlay disappears; reopening the app restores it. Simply going to the home screen while the process stays alive keeps it over other apps.

## Limits

- A companion is not another kind of agent; it is only a visual shell. On Desktop and Android the floating companion follows the globally selected companion and is decoupled from the agent list; on the Cloud it follows the **Agent → Avatar** binding.
- Companion animation does not affect task execution: the runtime state drives the animation, not the other way around.
- The system-level Desktop overlay is a Windows implementation; Linux has no equivalent floating window.
- The Android overlay requires system overlay permission and a live app process; if the process is reclaimed, reopen the app.
- Users cannot upload a companion to the server from the Cloud; global companions are uploaded only by an administrator through the Admin, and private imports stay in the local browser.
- Desktop and Android bundle sample companion packages; the Cloud and the Admin's global library ship none, so an empty list there is normal until an administrator uploads one.
