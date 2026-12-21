---
title: Desktop Control
summary: Operate the real screen on local wunder Desktop and wunder CLI: mouse, keyboard, scrolling, dragging and screenshot observation, normalized coordinates, settling, result checks and common failures.
updated_at: 2026-12-21
---

# Desktop Control

Use Desktop Control for graphical programs that have no command-line, file or web interface. When [Workspace Files](workspace-files.md), [Run Commands](exec.md) or [Browser](browser.md) can do the job, prefer them: Desktop Control is slower, more sensitive to windows and resolution, and acts on the user's real screen. It both acts and observes: it injects mouse and keyboard actions and then captures a screenshot, or just waits and captures to confirm the current desktop state.

## When it is available

- Only on local surfaces, wunder Desktop and wunder CLI. wunder Server and wunder Cloud run on other machines with no access to this screen. wunder Android uses phone control instead.
- Windows and Linux/X11 only; a pure Wayland session cannot capture frames.
- The active model must support vision. When the model explicitly declares no image support, Desktop Control is filtered out.
- Select Desktop Control in agent settings. wunder Desktop and wunder CLI turn on the local default switch at startup.

## Typical requests

- "Open Notepad, type in the text below and save it as `notes.txt` on the desktop." (with actual desktop access)
- "Look at the current screen and tell me which window is in front."
- "Open the top-right menu, choose Settings, then take a screenshot for confirmation."
- "Wait two seconds and capture the screen again to see whether the last action took effect."
- "Drag across the canvas to rotate the view, then show me the result."

## Actions and coordinates

One call performs one action. Pointer actions take a position in the pixel coordinates of the most recent screenshot: `normalized_width` and `normalized_height` in the previous result are that screenshot's exact pixel size (a 1920x1080 desktop stays 1920x1080; only larger screens are scaled down, and smaller screens are never enlarged), so use the coordinates you see without any conversion. A position may be a box `[x1,y1,x2,y2]` or a center point `[cx,cy]`. Out-of-range coordinates are rejected rather than clamped.

The 17 actions are left click, left double click, right click, middle click, left/right/middle hold, left/right/middle release, scroll up, scroll down, key press, type text, wait, move mouse and drag.

- `wait` and `press_key` need no coordinates. `wait` takes `delay_ms` from 0 to 30000 (larger values are clamped to 30000) and captures after waiting.
- `type_text` may omit coordinates: without them it types into the currently focused control without clicking again; with coordinates it first moves the pointer there and clicks. Newlines in `text` are sent as Enter, tabs as Tab, and CRLF counts as one Enter. Non-ASCII text such as Chinese and emoji does not depend on an input method, but if the target app is in a Chinese IME composition state, keystrokes enter pre-edit first and you must switch it to English first.
- `press_key` takes `key`, such as `ctrl+c`, `enter` or `f5`.
- Scrolling uses `scroll_steps` (at least 1) and may omit coordinates to scroll at the current pointer; dragging uses a target box `to_bbox` and optional movement duration `duration_ms`.
- Each action accepts only its own fields; extra or cross-action fields are rejected.

## After-action confirmation

Except for `wait`, an action first waits about 320 ms, then compares frames until the picture settles (up to about 2 seconds), and returns the post-action screenshot. A copy is kept in a temporary directory under the user's container, retaining only the most recent frames (3 by default) so files do not accumulate. The model sees the latest frame through an appended image message; the tool result itself carries text and status. Each action adds one image-viewing cost, so plan tasks at one call plus one image per action.

`action_applied` means the action was sent; `observation_stable` says whether the frame had settled; `observation_settled_ms` is the settling time; `normalized_width` and `normalized_height` define this round's coordinate space. Unstable frames also report a change ratio. A capture failure does not turn an applied action into a failure: the result says it was applied but has no screenshot. Do not blindly repeat the click; use `wait` and look at the screen first.

Actions are real input injection with no rollback. Hold and release must be used in pairs or pointer state may remain stuck; drag is press, smooth move, release. After changing monitors, resolution or display scaling, observe again and read the new normalized dimensions.

## When something goes wrong

- **Capability not enabled or unsupported**: confirm wunder Desktop or wunder CLI on Windows or Linux/X11, a vision-capable model, and Desktop Control selected for the agent. wunder Server, wunder Cloud and wunder Android do not provide it.
- **Reports disabled**: select Desktop Control in agent tool settings; changes apply to new threads.
- **Coordinates rejected or malformed**: read the normalized dimensions from the latest result and express the center or box in that space; do not reuse coordinates from an earlier screen.
- **Click or typing has no effect**: inspect the post-action screenshot for focus, overlapping dialogs and target position; click an input first and then type, or give `type_text` coordinates. Switch the target app out of Chinese IME pre-edit first.
- **Capture fails or waits too long**: check for a locked screen, a different user session, or X11 access under Wayland. Capture timeout defaults to 5 seconds; retry later or reduce consecutive actions.
- **Picture never settles**: animations, video, progress bars or blinking cursors keep changing. After bounded probes the tool returns the newest frame marked unstable; judge from the screenshot and avoid repeating the same action.
