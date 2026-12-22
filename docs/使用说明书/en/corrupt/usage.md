---
title: Start, run and stop
nav_title: Start and stop
summary: Turn Corrupt mode on, show the input bar, run instructions, handle confirmations and interruptions, and exit cleanly.
updated_at: 2026-12-21
---

# Start, run and stop

Every action in Corrupt mode revolves around the floating input bar. Finish the [brain and speech setup](index.md), then follow this order to start, use and exit.

## Enable Corrupt mode

1. Open **Settings → Corrupt** and confirm that **brain · planner model** and **speech · speech recognition model** are selected under **Role routing**.
2. Set **Global hotkey** to the shortcut that shows the bar, for example `Ctrl+Shift+Space`. It must include a modifier key and saves when edited.
3. Turn on **Enable Corrupt mode**. This registers the global hotkey, shows the bar at the top center of the screen and enables the desktop plan and locator tools; the pointer becomes a crosshair and the locator overlay appears, and the status reads ready.
4. Click **Start input bar** to move the main window into the system tray and leave only the bar. The first minimize shows a tray hint with a **Do not show again** checkbox.

After enabling the mode, use the global hotkey to show or hide the bar. The tray **Corrupt** item exits Corrupt mode while it is on and opens the Corrupt settings page while it is off. If the hotkey is unavailable, the settings status shows why and **Start input bar** still works.

## Parts of the input bar

<figure class="docs-preview-hero">
  <img src="/docs/images/guide-desktop-corrupt-bar.png" alt="Corrupt floating input bar: drag handle and listening status on the left, instruction field, voice button, send and stop button, and exit button">
  <figcaption><strong>Input bar</strong>: drag the handle on the left to move it; while listening it shows a waveform that follows the volume. Type or dictate into the field; the right side holds the voice button, the send/stop button and the exit button.</figcaption>
</figure>

- **Drag handle**: hold the two-column three-dot handle to move the bar. It remembers where you put it instead of always snapping back to top center. While continuous listening is active it turns into a blue waveform.
- **Instruction field**: type or paste what to do, then press Enter or click Send. The field is single-line, and each message is one instruction.
- **Voice**: with full-duplex voice on, click to pause or resume continuous listening (the pulsing outline marks it active). With full-duplex voice off and **Allow manual voice recognition (F3 shortcut)** on, click to start one-shot recognition; click again or stop speaking to finish and transcribe. Pressing `F3` outside the bar triggers the same action and shows the bar first if it is hidden.
- **Send / Stop**: an orange send button while idle submits the field to the Corrupt thread. While a task runs, audio is captured or transcribed, it turns into a red stop button that stops the current task and returns to idle. With full-duplex on and a task running, you can still type and send a new instruction; sending cancels the current turn and switches immediately.
- **X**: exits Corrupt mode, turns off the master switch and unregisters the hotkey. See the exit flow below.
- **Hide and recall**: the global hotkey shows or hides the bar, and pressing `Esc` twice within 700 milliseconds while idle also hides it. Hiding only puts the bar away; the mode, hotkey and model settings stay active, and voice listening pauses while the bar is hidden and no task is running. Press the hotkey to bring it back.

## Send instructions and use voice

Typed instructions suit precise actions, for example “maximize the current window, move the pointer to the search field and type sample text, but do not press Enter yet.” The model reads the latest screenshot and clicks at real screenshot coordinates; multi-step actions on one screen are batched into a desktop plan.

Complete deterministic instructions for scrolling, quantified scrolling, explicit-coordinate pointer moves, paging, tab switching, page zoom, play/pause and relative volume changes use a local fast path with no screenshot or model call. Compound requests, controls that need locating, state-dependent operations and risky actions still use the model. `confirm_all` keeps per-action approval, while `dry_run` only plans. Models that stream tool calls can execute each complete action before the full reply arrives, without running the same call twice. When the user explicitly requests exactly one action, the turn finishes as soon as that input is applied; repeated waits stop when the screen stays unchanged.

Voice input needs a usable speech model:

- **Full-duplex voice (on by default)**: listens continuously while the bar is visible or a task is running, and the drag handle shows a blue waveform. Speaking during a running task or a spoken reply only stops the spoken reply so the microphone can hear the voice; the current task keeps running. While a task runs, only explicit stop or cancel phrases such as “stop”, “cancel”, “停止” or “取消” interrupt it; during a confirmation prompt all other speech is ignored. Other speech passes local classification first: clear commands are queued in arrival order (up to 8 entries, oldest dropped on overflow) and merged with line breaks into one instruction after the current turn ends; background chatter is ignored; uncertain speech is checked by the decision model picked in role routing (or the brain model when left blank) only when **Semantic check for voice during tasks** is on, and queued only if accepted. When queued speech exists, no spoken reply is played for the finished turn; clicking Stop clears the queue and drops any unfinished semantic check. Turning full-duplex voice off stops automatic microphone capture; with **Allow manual voice recognition (F3 shortcut)** on you can still click the voice button or press `F3` for one-shot recognition, otherwise keyboard input is used.
- **Manual voice recognition (F3 shortcut)**: off by default. When on, it applies while full-duplex voice is off: click the voice button on the bar or press `F3` to start a single recording; click/press `F3` again or pause speaking for about 1.2 seconds to stop and transcribe. The transcript follows **Submit voice input automatically**. Pressing `F3` while the bar is hidden shows the bar first. With full-duplex voice on, the voice button and `F3` pause or resume continuous listening. The switch registers a system-wide `F3` shortcut; turn it off if another app needs `F3`.
- **Semantic check for voice during tasks**: off by default. When on, uncertain speech during a running task gets one check by the selected model (the semantic check model in role routing, or the current brain model when blank) and is queued only if the model decides it addresses the assistant. When a decision model is configured (model type **Decision model**, provider `laya`, endpoint such as `http://127.0.0.1:8000`), it uses Laya's `/v1/systemone` interface and picks among `command`, `ignore` and `uncertain`.
- **Submit voice input automatically**: when on, every transcript that passes the wake word gate and is not background chatter or filler words is sent automatically; when off, valid transcripts return to the field for editing and manual sending.
- **Early execution for idempotent actions**: a 250 ms speculative transcript can execute a whitelisted action such as zoom reset before the utterance is final. At 600 ms, the committed transcript is deduplicated by utterance ID and action fingerprint. Clicks, typing, scrolling and risky actions still wait for the final transcript; more speech, Stop or a correction invalidates the speculative result.
- **Wake word**: when set under **Interaction and confirmation**, only speech starting with a wake word is processed. See **Wake word and extra prompt** in the [Corrupt mode overview](index.md).
- **Speak replies aloud**: when enabled, the default text-to-speech model from **Settings → Models** reads the final reply aloud. Without a TTS model, nothing is spoken.

## Confirmation, takeover and stopping a task

- **Risk confirmation**: the default `standard` mode shows a confirmation area for sending, deleting, paying, submitting and other risky actions, with **Allow once**, **Allow for session** and **Skip**. `confirm_all` asks for every desktop action; `dry_run` only plans and performs no mouse or keyboard action.
- **Stop the current task**: click the red stop button on the bar, or press `Esc` twice within 700 milliseconds. A double `Esc` stops the current task while one is running and hides the bar while idle. A single `Esc` clears the draft and records a key press without stopping the task.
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
2. Exiting immediately stops the running task and voice listening, closes the bar, unregisters the global hotkey and the manual voice `F3` shortcut, turns off **Enable Corrupt mode** and brings the main window back from the tray.
3. Settings show the switch off, status **Not running** and **Start input bar** disabled. Model choices, hotkey, wake word, extra prompt, interaction and execution limits are kept.
4. Next time, turn on the master switch and use the hotkey or **Start input bar**.

## Troubleshooting

- **The input bar says no speech recognition model is configured**: add a **Speech recognition** model in **Settings → Models**, then select it under speech in **Settings → Corrupt → Role routing** or make it the default ASR. Setting speech to **Disable voice** turns microphone listening off.
- **Sending reports the default model does not declare vision support**: the brain language model has no vision support. Switch to a vision-capable model or enable **Supports vision** in advanced model settings.
- **The global hotkey does nothing**: make sure it includes a modifier and is not taken by another app, or use **Start input bar**. If `F3` does nothing with full-duplex voice off, check that **Allow manual voice recognition (F3 shortcut)** is on and that another app is not using `F3`.
- **Speaking does nothing after setting a wake word**: make sure the speech starts with the wake word and separate multiple wake words with commas, enumeration commas or semicolons. Speech without a wake word or classified as background chatter is only written to the runtime log and is not submitted.
- **An edited extra prompt has no effect yet**: a running task keeps its old thread. When it finishes, the next idle instruction starts a new Corrupt thread with the new extra prompt.
- **Speech does nothing during a task**: while a task runs, only stop or cancel phrases interrupt it; clear commands wait in the queue until the current action finishes; uncertain speech is checked by the model only when **Semantic check for voice during tasks** is on; other speech is logged and ignored.
- **The input bar disappears**: press the global hotkey. Pressing `Esc` twice while idle also hides the bar and pauses voice listening when no task is running. If you clicked X, the master switch is off; turn it on again in **Settings → Corrupt**.
- **A task stops midway**: check whether manual mouse or keyboard input triggered the pause, whether an execution or step limit was reached, or inspect errors and confirmation entries in the runtime log.
