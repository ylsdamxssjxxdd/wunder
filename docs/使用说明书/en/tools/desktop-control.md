---
title: Desktop Control
summary: Enablement conditions for Desktop Control, coordinates and the 17 actions (including the wait observation), type_text focus/newline semantics, how screenshots are appended to the model, failure diagnosis, and rollback boundaries.
updated_at: 2026-12-03
---

`桌面控制` exists for targets whose only entry point is a graphical interface: if commands, files, or browser tools can solve it, do not go through desktop control, because it is slower, more error-prone, and it directly drives the user's real screen. It both **drives** and **observes**: it injects mouse/keyboard actions and then screenshots; to just see the desktop's current state, or to confirm whether the previous action took effect, use the `wait` action — it waits and then screenshots without injecting any input.

| Canonical name | Aliases |
| --- | --- |
| `桌面控制` | `desktop_control`, `desktop` |

## Prerequisites

All three must hold:

1. The installed build was compiled with desktop control (the Desktop and CLI distributions both are; a Server-only or Cloud build is not).
2. You are in a local form: Desktop and CLI both count, and the engine turns the switch on at startup for either.
3. The current model supports vision; otherwise desktop control and the image-reading tool are both filtered out.

Across the forms: Desktop and CLI are both local forms, so they expose the same tools with the same defaults; the Server and Cloud forms run on someone else's machine and have no screen here, so desktop control is never available. Backends exist only for Windows and Linux/X11 — a pure Wayland session cannot be captured.

## Arguments

One call needs an **action**; pointer actions also need a **position**:

- Position uses normalized coordinates: either an `[x1,y1,x2,y2]` tuple or a two-value center point. Coordinates are based on a default `1000×1000` normalized grid; at run time the center is taken and mapped linearly onto real screen pixels.
- There are 17 actions: `left_click`, `left_double_click`, `right_click`, `middle_click`; `left_hold` / `right_hold` / `middle_hold` and their matching `left_release` / `right_release` / `middle_release`; `scroll_down` / `scroll_up`; `press_key`, `type_text`, `wait`, `move_mouse`, `drag_drop`.
- Related arguments: a key uses `key`, typed text uses `text`, a wait uses `delay_ms`, drag duration uses `duration_ms` (about 400 ms when omitted), scroll steps use `scroll_steps`, and a drag destination uses `to_bbox`.
- `type_text` may omit `bbox`: it then types into the control that already has focus and does not click again, which fits the usual "click the field, then type" flow. With `bbox`, the pointer is placed there first. Newlines become Enter and tabs become Tab; CRLF counts as one Enter. Chinese, emoji and other non-ASCII characters do not depend on an input method: on X11 an idle keycode is borrowed and mapped to the character, then restored afterwards, with about 12 ms between keystrokes so clients do not reorder or drop them. If the target app has a CJK input method active, keystrokes enter its pre-edit first, so switch it to English.
- Every action accepts only its own fields; extra or cross-action fields are rejected. Coordinates are bounded to `0..10000`, and text and key lengths are bounded too.

## Waiting and observing

The `wait` action reads desktop windows and screen state. Give a wait duration (`delay_ms`, 0–30000 ms; anything larger is clamped to 30000); a screenshot follows when the wait completes. This wait is the observation semantics, not a UI animation.

## Automatic behavior

- **It takes a screenshot after every action.** A non-`wait` action first gets at least 240 ms to settle, then frames are compared every 80 ms and capture stops as soon as the screen is stable, after at most three probes. This lets window changes, menus, and input echoes appear without blocking indefinitely. `wait` uses only its explicit `delay_ms`.
- After a successful return, the orchestrator assembles the screenshots into a **user-role multimodal message** appended to the model: a text hint plus the screenshot from before the action (if any) and the current screenshot, so the tool result the model sees contains no image itself and the picture arrives through that appended message. Budget a task as "one action = one call + one look". A single screenshot entering context is capped at 8 MiB, and exceeding that fails.
- No action hint animation is shown. A screenshot is captured with the bounded stabilization policy above and returned as the observation receipt.
- The result fields `action_applied`, `screenshot_after_action`, and `observation_ready` indicate that the action was issued and the current screenshot is ready for verification. Check the screenshot first and retry the same action only when the state is confirmed unchanged.

## Errors

- Desktop control not compiled in: the call fails outright and says the capability is not enabled.
- Not a local form (Server, Cloud), or the switch was turned off: it returns "desktop control is disabled".
- Missing arguments: action is required; pointer actions must include a position, while `type_text` may omit it. A malformed position reports an illegal coordinate.
- Screenshot failure: capture times out after 5000 ms by default (100 ms minimum), and failure reports an error upward.

## Boundaries

- **Actions are real input injection with no rollback.** `left_hold` and `left_release` must be used in pairs, or the mouse state may be left dangling; `drag_drop` is press, smooth move, release.
- Coordinates change with resolution; normalized coordinates only guarantee consistency between one observation and the action that follows it, so observe again after switching screens or changing resolution.
- A screenshot is also copied into the user container at `temp/desktop_control/<session>/`; a persistence failure only logs a warning and does not affect the result.
- The screenshot directory keeps frames by count, holding only the most recent few (3 by default), so temporary files do not pile up without bound.
- Authorization follows least privilege: it needs an explicit user switch, it does not silently capture the screen in the background, and it does not expose system capabilities to a remote party.
