---
title: Corrupt mode
nav_title: Overview
summary: Use the floating bar, voice and desktop tools for fast computer tasks. Configure the brain planner and speech recognition models first, then enable the mode and start the bar.
updated_at: 2026-12-19
---

# Corrupt mode

Corrupt mode is the experimental quick desktop entry in wunder Desktop. A floating bar stays at the top of the screen: speak or type one instruction, and the model operates the computer through desktop control, desktop plan, GUI locator and click-loop tools. It uses a small standalone prompt and does not load main-chat skills, long-term memory, workspace rules or goals, and it turns reasoning off for single tasks to shorten response time. Text in **Extra prompt** is appended to the end of this standalone prompt and is blank by default.

The entry point currently lives in wunder Desktop. wunder Android and wunder Cloud share the same help manual, so all three forms can read this section; starting the bar, running tasks and stopping Corrupt mode happen in Desktop. Configuration is stored under `tools.automation` in `wunder.yaml` and shared by Desktop and CLI. The CLI can run the same local self-test with `wunder-cli dive-bench`.

## Where to open it

Open **Settings → Corrupt**. The **Corrupt mode (experimental)** card holds the master switch, global hotkey, status and **Start input bar** button. Below it are role routing, interaction and confirmation, extra prompt, the runtime log and a collapsed advanced section. **Wake word** sits at the top of interaction and confirmation, which also holds **Full-duplex voice (continuous listening)** and **Allow manual voice recognition (F3 shortcut)** (manual voice is off by default); **Extra prompt** has its own card. Wake word and extra prompt are blank by default.

<figure class="docs-preview-hero">
  <img src="/docs/images/guide-desktop-corrupt-settings.png" alt="Corrupt settings in Desktop: Enable Corrupt mode is on, brain planner is set to the sample model and speech recognition is set to the sample ASR model">
  <figcaption><strong>Corrupt settings</strong>: choose brain and speech first, then turn on <strong>Enable Corrupt mode</strong>. When the status reads ready, start the input bar.</figcaption>
</figure>

## Configure the brain planner model

The brain understands the instruction, plans steps and decides which desktop tool to call next. It must be an available language model, and it must declare vision support to read screenshots.

1. Open **Settings → Models** and click **Add model**.
2. Set **Model type** to **Language model**, fill in the configuration name, provider preset, model name, service URL and API key, then click **Save**.
3. Expand **Advanced settings** and make sure **Supports vision** is on. Save, then click **Default** if this model should be the default.
4. Return to **Settings → Corrupt** and choose the saved model under **brain · planner model** in **Role routing**, or keep **Inherit current thread model**. Changes save automatically.

<figure class="docs-preview-hero">
  <img src="/docs/images/guide-desktop-model-setup.png" alt="Desktop model settings: model type is language model, with provider preset, model name, service URL and API key fields">
  <figcaption><strong>Language model configuration</strong>: brain uses the enabled language model saved here. Turn on <strong>Supports vision</strong> under advanced settings when the model must read the screen.</figcaption>
</figure>

If sending an instruction reports that the default model does not declare vision support, switch to a vision-capable language model or enable **Supports vision** in model settings. When the brain model is deleted or becomes unavailable, the mode falls back to the current thread model.

## Configure the speech recognition model

Speech turns microphone recordings into text. It is separate from brain: changing the planner to a stronger language model does not configure speech recognition, and the reverse is also true.

<figure class="docs-preview-hero">
  <img src="/docs/images/guide-desktop-corrupt-asr-model.png" alt="Speech recognition model in Desktop model settings: model type is speech recognition, provider preset is whisper_cpp, model name is whisper-large-v3 and the service URL points to a local endpoint">
  <figcaption><strong>Speech recognition model</strong>: choose the <strong>Speech recognition</strong> model type and fill in the provider preset, model name and service URL. A saved model appears in the Corrupt speech list.</figcaption>
</figure>

1. Open **Settings → Models** and click **Add model**.
2. Set **Model type** to **Speech recognition**. The provider list is filtered to ASR presets such as `whisper_cpp`, `gufo` or `vllm_omni`; choose the one matching the service and fill in the model name, service URL and API key when needed.
3. Click **Save**. Click **Default** if **Auto (default ASR)** should pick this model.
4. Return to **Settings → Corrupt** and choose under **speech · speech recognition model** in **Role routing**:
   - **Auto (default ASR)**: use the default speech recognition model from **Settings → Models**.
   - **Specific model**: use only this ASR configuration in Corrupt mode.
   - **Disable voice**: turn off voice listening; keyboard instructions still work.

When no usable speech recognition model is configured, the input bar asks you to add one in **Settings → Models**. To read replies aloud, also add a speech synthesis model in **Settings → Models**, set it as default, and turn on **Speak replies aloud** under interaction and confirmation.

## Role routing and guardrails

**Role routing** splits Corrupt mode into jobs:

- **brain**: planner model, chooses steps and tool calls. It can inherit the current thread model or use a configured language model.
- **speech**: speech recognition model, transcribes recordings. It can use the default ASR automatically, use a specific ASR configuration, or disable voice.
- **decide**: local rules that choose the confirmation mode for desktop actions:
  - `standard · local rules, confirm risky steps`: the default. Ordinary clicks run directly; risky actions such as sending, deleting, paying or submitting ask first.
  - `confirm_all · confirm every step`: every desktop action asks first.
  - `dry_run · plan only, never act`: generates a plan without moving the pointer or clicking.
- **motor / verify**: optional GUI locator and verification endpoints under **Advanced settings**. When blank, brain supplies coordinates directly; when configured, desktop locate, click loops and text verification become available.

Execution limits, plan steps, click-loop duration and the local self-test live under **Advanced settings** at the bottom of the page. The self-test only captures frames, checks change frames and OS predicates, never moves the mouse or clicks, and writes its report to `dive-bench` in the user directory.

## Wake word and extra prompt

Both settings live under **Settings → Corrupt** and are stored with the rest of `tools.automation` in `wunder.yaml`. Both are blank by default.

**Wake word** is at the top of the **Interaction and confirmation** card and applies to continuous full-duplex listening:

- When blank, gating is off and recognized speech is processed as ordinary voice input.
- With one or more wake words set, only transcripts that start with a wake word continue. Speech without a wake word is logged as ignored and is not sent to the model.
- Separate multiple wake words with commas, Chinese enumeration commas, semicolons or line breaks. A Chinese wake word can be followed directly by a command; an English wake word is case-insensitive and must be followed by whitespace, punctuation or the end of the transcript, so `hey` does not match the start of `heyyou`.
- After a match, the wake word and the separator after it are stripped and the rest becomes the instruction. Saying only the wake word just logs that the wake word was detected and waits for a command. The remaining text passes through local classification first: background chatter and filler words are ignored, and the rest follows **Submit voice input automatically** and is either submitted or placed in the input field.

**Semantic check for voice during tasks** sits in **Interaction and confirmation** and is off by default. The **semantic · semantic check model** selector in role routing can pick a decision model configured under **Settings → Models** (the seventh model type, supporting Laya's `/v1/systemone` interface); leaving it blank follows the brain model. While a task runs, clear commands from local classification are queued in order, background chatter is ignored, and during a confirmation prompt everything except stop and cancel is ignored. Uncertain speech is sent to the selected model for an addressability check only when this option is on, and is queued only if accepted: a decision model answer of `command` is accepted while `ignore`, `uncertain`, or a failed call is ignored. While a task runs, stop and cancel phrases interrupt it immediately.

**Extra prompt** adds requirements the model should follow during desktop operation. Click **Save prompt** or move focus out of the field to save. The text is trimmed and appended as the last block of the Corrupt system prompt; a blank value adds nothing. A thread freezes its system prompt on the first request, so editing the extra prompt while idle makes the next instruction start a new Corrupt thread. A running task keeps the old thread and rotates after it finishes. The extra prompt applies only to Corrupt mode and does not affect main chat.
