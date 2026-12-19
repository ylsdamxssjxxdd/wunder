---
title: Start, run and stop
nav_title: Start and stop
summary: Turn Corrupt mode on, show the input bar, run instructions, handle confirmations and interruptions, and exit cleanly.
updated_at: 2026-12-19
---

# Start, run and stop

Every action in Corrupt mode revolves around the floating input bar. Finish the [brain and speech setup](index.md), then follow this order to start, use and exit.

## Enable Corrupt mode

1. Open **Settings → Corrupt** and confirm that **brain · planner model** and **speech · speech recognition model** are selected under **Role routing**.
2. Set **Global hotkey** to the shortcut that shows the bar, for example `Ctrl+Shift+Space`. It must include a modifier key and saves when edited.
3. Turn on **Enable Corrupt mode**. This registers the global hotkey, prepares the input bar and enables the desktop plan and locator tools; the status reads ready.
4. Click **Start input bar**. The main window goes to the system tray, the bar appears centered at the top of the screen, the pointer becomes a crosshair and the locator overlay appears. The first minimize shows a tray hint with a **Do not show again** checkbox.

You can also skip the settings button: after enabling the mode, use the global hotkey to show or hide the bar, or choose **Corrupt** from the tray context menu. If the hotkey is unavailable, the settings status shows why and **Start input bar** still works.

## Parts of the input bar

<figure class="docs-preview-hero">
  <img src="/docs/images/guide-desktop-corrupt-bar.png" alt="Corrupt floating input bar: drag dots on the left, instruction field, microphone, send, collapse arrow and exit button">
  <figcaption><strong>Input bar</strong>: drag the dots to move it; type or dictate into the field; the controls on the right are voice, send, stop, hide and exit.</figcaption>
</figure>

- **Drag dots**: hold the two-column three-dot handle to move the bar. It remembers where you put it instead of always snapping back to top center.
- **Instruction field**: type or paste what to do, then press Enter or click Send. The field is single-line, and each message is one instruction.
- **Microphone**: with full-duplex enabled, click to pause or resume continuous listening. With full-duplex off, click to start recording and click again to stop and transcribe.
- **Send**: submits the field to the Corrupt thread. When full-duplex is on and a task is running, a new instruction cancels the current turn and switches immediately.
- **Stop**: a red square appears while running, listening or transcribing. Click it to stop the current task and return to idle.
- **Down arrow**: hides the bar only. The mode, hotkey and model settings stay active; press the hotkey to bring the bar back.
- **X**: exits Corrupt mode, turns off the master switch and unregisters the hotkey. See the exit flow below.

## Send instructions and use voice

Typed instructions suit precise actions, for example “maximize the current window, move the pointer to the search field and type sample text, but do not press Enter yet.” The model reads the latest screenshot and clicks at real screenshot coordinates; multi-step actions on one screen are batched into a desktop plan.

Voice input needs a usable speech model:

- **Full-duplex voice (on by default)**: listens continuously while the bar is visible. Speaking during a running task or a spoken reply interrupts it and switches to the new instruction. Click the microphone to pause listening and release the recording device; click again to resume.
- **Half-duplex voice**: click the microphone to record and click again to stop and transcribe. With **Submit voice input automatically** on, non-empty transcripts are sent as instructions immediately; with it off, the text returns to the field for editing before sending.
- **Speak replies aloud**: when enabled, the default text-to-speech model from **Settings → Models** reads the final reply aloud. Without a TTS model, nothing is spoken.

## Confirmation, takeover and stopping a task

- **Risk confirmation**: the default `standard` mode shows a confirmation area for sending, deleting, paying, submitting and other risky actions, with **Allow once**, **Allow for session** and **Skip**. `confirm_all` asks for every desktop action; `dry_run` only plans and performs no mouse or keyboard action.
- **Stop the current task**: click the red stop button on the bar, or press `Esc` twice within 700 milliseconds. A single `Esc` clears the draft and records a key press without stopping the task.
- **Manual takeover**: with **Pause on manual input** on, real manual mouse or keyboard input stops running plans and click loops so they do not fight the user for the desktop.
- **Execution limits**: **Max model calls per instruction**, **Max steps per plan**, **Click loop max duration** and **Click loop max clicks** under advanced settings bound each instruction. Defaults are 40 calls, 12 steps, 30000 ms and 300 clicks. Reaching a limit stops further execution.
- **Results and logs**: the bar does not show long replies. Progress and results go to **Settings → Corrupt → Runtime log**. The log lists recent instructions, tool calls, model output, status and errors, keeps the latest 200 entries, and has a **Clear log** button.

<figure class="docs-preview-hero">
  <img src="/docs/images/guide-desktop-corrupt-log.png" alt="Runtime log and advanced settings at the bottom of Corrupt settings in Desktop, with an empty-log hint to start the bar and send an instruction">
  <figcaption><strong>Runtime log and advanced settings</strong>: check the log for sent instructions, tool calls and blocked confirmations; execution limits, locator, verification and self-test live under advanced settings.</figcaption>
</figure>

## Exit Corrupt mode

<figure class="docs-preview-hero">
  <img src="/docs/images/guide-desktop-corrupt-exit.png" alt="Corrupt settings after clicking the bar exit button: Enable Corrupt mode is off, status is not running and Start input bar is disabled">
  <figcaption><strong>After exit</strong>: the master switch is off, status returns to not running and the hotkey is unregistered. Role routing and other settings stay, so the next run only needs the switch on again.</figcaption>
</figure>

1. Click **X** at the far right of the bar, or show the bar again with the hotkey and click X.
2. Exiting immediately stops the running task and voice listening, closes the bar, unregisters the global hotkey, turns off **Enable Corrupt mode** and brings the main window back from the tray.
3. Settings show the switch off, status **Not running** and **Start input bar** disabled. Model choices, hotkey, interaction and execution limits are kept.
4. Next time, turn on the master switch and use the hotkey or **Start input bar**.

## Troubleshooting

- **Clicking the microphone says no speech recognition model is configured**: add a **Speech recognition** model in **Settings → Models**, then select it under speech in **Settings → Corrupt → Role routing** or make it the default ASR.
- **Sending reports the default model does not declare vision support**: the brain language model has no vision support. Switch to a vision-capable model or enable **Supports vision** in advanced model settings.
- **The global hotkey does nothing**: make sure it includes a modifier and is not taken by another app, or use **Start input bar** and the tray menu.
- **The input bar disappears**: press the global hotkey or choose **Corrupt** from the tray menu. If you clicked X, the master switch is off; turn it on again in **Settings → Corrupt**.
- **A task stops midway**: check whether manual mouse or keyboard input triggered the pause, whether an execution or step limit was reached, or inspect errors and confirmation entries in the runtime log.
