---
title: Multimodal Generation
summary: Generate speech, images or videos, or transcribe a recording. Find the required models and where output files are saved.
updated_at: 2026-12-16
---

# Multimodal Generation

Describe what you want to generate in chat, or specify the recording to transcribe. For tone, music or background sounds, use [Audio Reader](read-audio.md).

| Tool | Use | Prerequisite |
| --- | --- | --- |
| Speech Generation `generate_speech` | Narration, announcements, accessibility playback; can clone a voice from reference audio | A configured text-to-speech (TTS) model |
| Speech to Text `transcribe_speech` | Meeting recordings and voice messages into text, optionally with timestamps or subtitle formats | A configured speech-recognition (ASR) model |
| Image Generation `generate_image` | Text-to-image, or edit, inpaint or restore an existing image | A configured image-generation model |
| Video Generation `generate_video` | Generate a short video from a prompt | A configured video-generation model |

Configure a model of the matching type in model settings, then enable the tool in agent settings. Save and start a new thread to apply the change.

## Typical requests

- "Read this announcement aloud as speech, save it to `deliverables/notice.mp3`, and speak a little faster."
- "Clone the voice from `voice/ref.wav` and read the opening line below; the reference text is 'Welcome to this episode'."
- "Transcribe `meeting.m4a`, mixed Chinese and English, and output the content as timestamped SRT subtitles."
- "Generate a 1024x1024 cover, dark blue tech style, no text, saved to `deliverables/cover.png`."
- "Replace the background of `photos/team.png` with a night city while keeping the people unchanged; change only the background."
- "Inpaint the area indicated by this mask; white regions should become grass." (supply the original image and `mask_path`)
- "Generate a 5-second 832x480 video of waves on a beach, with frame interpolation enabled."

## Artifacts and confirmation

The three generation tools write into the current workspace. An explicit output path writes to that relative path, adding an extension from the response type when missing. Without a path, output goes under `temp/generated_media/` named with a `speech`, `image` or `video` prefix and a UTC timestamp. The default is scratch space; pass a path explicitly when the artifact must stay as a deliverable.

Image Generation refuses to overwrite an existing path by default and only overwrites when `overwrite` is explicitly enabled. Paths pointing to directories, escaping the workspace, or matching an input image are rejected. When an output format is specified it must agree with the path suffix. An empty `seed` is randomized and returned in the receipt; pass it back next time to reproduce the same image.

Speech to Text returns the transcript and the raw response without saving a file. To keep subtitles, give a filename in chat and ask to save them.

## Parameters at a glance

- **Speech Generation**: `text` is required and cannot be blank after trimming; optional `path`, `model_name`, `voice`, `instructions`, `response_format`, `speed`. For voice cloning, supply a workspace reference audio path `reference_path` or a direct URL/path `ref_audio`, together with `ref_text`. `ref_text` without reference audio errors, and an empty reference audio errors immediately. Leave the voice parameters empty to keep the model's fixed voice across segments. Extra model-specific parameters go in `model_specific_params` as a JSON object.
- **Speech to Text**: provide either `path` (workspace audio path) or `source_public_path`; the file must exist and be a regular file. Optional `model_name`, `language`, `prompt`, `response_format` (json, text, verbose_json, srt, vtt and similar), `temperature`, `filename`, `content_type`.
- **Image Generation**: `prompt` is required; optional `path`, `model_name`, `size` such as 1024x1024, `output_format` (png/jpeg/webp), `negative_prompt`, `num_inference_steps`, `guidance_scale`, `seed`, `overwrite`. For edits, put input images in the `input_paths` array (first is primary) and describe only the change in `prompt`. Inpainting uses `mask_path` where white means regenerate and must match the primary image size; extra references use `reference_path` together with `input_paths`. The legacy `input_path` still works but cannot be combined with `input_paths`. Size must have both sides divisible by 16, short side at least 32, and long side within the model limit (1024x1024 by default, raised in model configuration); oversized requests are scaled down with a warning. Do not pass `size` for upscaling or detail restoration; keep the original dimensions.
- **Video Generation**: `prompt` is required; optional `path`, `model_name`, `size`, `seconds`, `fps`, `num_frames`, `negative_prompt`, `num_inference_steps`, `guidance_scale`, `guidance_scale_2`, `boundary_ratio`, `flow_shift`, `seed`, `enable_frame_interpolation`. Video generation runs synchronously and takes longer than images.

## When something goes wrong

- **Tool unavailable**: confirm a model of the matching type is configured and the current agent selected the tool; on wunder Server an administrator must also enable it under built-in tools.
- **Empty text or prompt**: fill in the content and retry. Long text is not truncated by the platform; the upstream provider returns a length error, so split it yourself.
- **Reference audio and text mismatch**: confirm the reference audio exists, is non-empty and accessible; reference text without audio, or audio without the required settings, errors.
- **Image size rejected**: adjust to the suggested size with both sides multiples of 16; the result reports the actual size and its source.
- **Image generation failure without throwing**: the failure result includes the model, mode, size, input image and failure summary; fix the parameters accordingly. Retryable failures such as a busy provider or timeout may work with a smaller scope; invalid parameters or an unconfigured model need configuration changes. Do not loop on the same request.
- **Mask or reference image error**: the mask must match the primary image size and is only valid with input images; a standalone `reference_path` or mixing it with `input_path` errors.
- **Artifact missing**: check the workspace used during execution; without a path, look under `temp/generated_media/` by type and timestamp. Give an explicit path for deliverables.
- **Slow or expensive generation**: call once per task and adjust parameters after a failure. Use [Image Reader](read-image.md) to inspect images, [Audio Reader](read-audio.md) for sound, and Speech to Text when only text is needed.
