---
title: Audio Reader
summary: Listen to a recording or a video soundtrack and locate pauses, background sounds or changes in music by time.
updated_at: 2026-12-16
---

# Audio Reader

Audio Reader (`read_audio`) sends the sound of a selected clip to the current chat model. Use it for tone, rhythm or ambient sounds. For a transcript or subtitles, use [Speech to Text](multimodal-generation.md). For video frames, use [Image Reader](read-image.md).

## Listen to a recording

1. In model settings, enable **Audio** for a language model that accepts native audio input. Connections using the Anthropic Messages protocol don’t support this tool.
2. Audio Reader is off by default. Enable it in the agent’s tool settings, save and start a new thread. On Cloud, an administrator must also enable it under **Built-in tools**.
3. Put a recording in the current [workspace](../concepts/workspaces.md). Substitute its filename in this message and send it:

> Listen to the first 15 seconds of recording.m4a. List the background sounds and the time each one starts. Mark anything you can’t hear clearly.

The tool reports the actual start and end times. The model hears only that clip. With a remote model, the clip goes to the model provider with the next request. Chat history keeps only the path and time range. Specify the clip again to replay it.

## Select or compare clips

- **Video soundtrack**: “Listen only to seconds 12.5 through 23 of clip.mp4 and mark where the music fades out.” The tool uses FFmpeg to read the first audio track, not the picture.
- **Compare two clips**: “Compare seconds 0–10 and 30–40 of recording.m4a. Describe changes in speech rate and pauses.” Each round allows two clips. Send another message for a third.
- **Keep listening**: Each clip lasts at most 60 seconds. If more audio remains, `next_start` gives the next starting point. Say “Continue listening from where you stopped.”

## Files and time ranges

`path` must point to an accessible local audio or video file, not a URL. Both `start` and `end` are measured in seconds from the beginning of the file and accept decimals. The default start is 0. Without an end time, the tool reads up to 60 seconds. Each clip must be 0.025 to 60 seconds long.

If the tool can’t read the sound, check that the file is in the current workspace, plays correctly and has an audio track. Try a short clip starting at 0 to rule out a start time beyond the end of the file.
