---
title: Image Reader
summary: Bring local images, screenshots, GIFs and videos into the current conversation; view frames, intervals or contact sheets, crop and scale, read numeric stats and compare versions, with troubleshooting.
updated_at: 2026-12-16
---

# Image Reader

Image Reader reads local images, screenshots, design drafts, GIFs and videos by path and brings the picture into the current conversation for the model to understand. It is not a networked image fetcher: the path must point inside the current workspace or an allowed local location. To modify an image (replace a background, remove objects, inpaint, upscale), use Image Generation under [Multimodal Generation](multimodal-generation.md). For a text transcript use speech-to-text; to judge tone, music or ambient sound use [Audio Reader](read-audio.md).

## Typical requests

- "Look at `screenshots/error.png` and quote the exact error text in the dialog."
- "The buttons in this UI screenshot look misaligned; help me spot the layout issue."
- "Turn `captures/demo.gif` into a contact sheet for an overview, then show frame 12 on its own."
- "Compare `renders/v1.png` and `renders/v2.png`, point out what changed, and give a numeric difference."
- "Check whether these frames contain large blank areas; report numbers only, no images."
- "Watch `captures/demo.mp4` at one frame per second and find the second where the scene changes."

## Pictures in the conversation

Static images are automatically scaled to a model-friendly size, with a long edge of at most 2048 pixels and about 2500 32-pixel patches. After heavy downscaling, small text and 1-pixel lines are unreliable; crop and scale for detail. Images stay in context so they do not need to be reread every turn; if context compaction drops the image, read the same path again. The numeric-only stats mode does not inline an image and suits bulk checks.

GIFs are never sent whole. Without frame parameters the result is a contact sheet labelled with 0-based frame numbers; a specific frame returns that frame as a full-resolution PNG; an interval extracts frames at that step; at most 8 frames can be requested at once. Videos become a sequence of image frames, with a transcript attached when there is an audio track; you can also use a per-second frame rate or one contact sheet for the whole clip.

A contact sheet samples the whole clip uniformly into at most 16 frames, at most 4 columns; videos are reduced to 16 frames first. Cells follow the true frame aspect ratio without stretching or cropping, and each cell shows its 0-based frame number at the lower left. When sampled frames differ in size, one scale factor applies to all of them so small frames are not blown up independently. `sheet.frame_indices` lists each cell's source frame number in row-major order, `sheet.frame_sizes` gives source frame sizes, and videos warn which cell corresponds roughly to which second. Use the starting frame parameter to page through long animations.

## Parameters at a glance

- `path`: local visual media path, workspace-relative or an allowed absolute path.
- Static detail: `crop` uses `x,y,w,h` (left, top, width, height); `crop_xyxy` uses `x1,y1,x2,y2` (bottom-right excluded). They are mutually exclusive. Crops that run past the image edge clamp to the boundary and report the actual region; only a start point completely outside the image fails.
- `scale`: display scale after cropping, such as 2 for double size or 0.5 for half, up to 16; output side is capped at 6000 pixels.
- `stats`: adds dimensions, mean luminance, estimated background color at the corners, non-background pixel ratio and edge pixel ratio; numbers remain as text even if the image is omitted from context. `stats_only` returns numbers without inlining the image.
- GIF frames: `frame` for one 0-based frame; `frames` for up to 8 frame numbers; `frame_step` for interval sampling (0 means first frame only, 2 means frames 1, 3, 5...); `sheet` for a contact sheet; `frame_start` for the sampling start of a sheet.
- Video frames: `frame_rate` sets frames per second and also works for GIFs; `sheet` works the same way.
- Comparison: `compare_with` names a second image and returns a side-by-side image by default (left is `path`, right is `compare_with`). With `compare_mode` set to `diff` it returns a triptych (left image, red difference heatmap, right image) plus SSIM, mean absolute difference and changed-pixel ratio; a differently sized right image is scaled to the left. `compare_with` cannot combine with crop, scale or stats. For a GIF comparison, use `compare_frame` for the comparison image and `frame` for the main image.
- `frames` cannot combine with sheet, crop, scale, stats or comparison; `frame` and `frames` are mutually exclusive.

## When something goes wrong

- **Cannot read or unsupported**: confirm the path is accessible, the file exists, and it is an image, GIF or video; a single file may be up to 128 MiB. Download web images into the workspace first.
- **Text or detail is unclear**: do not reread the whole image repeatedly; crop the problem area and scale it up. Tiny text after heavy downscaling is not reliable evidence.
- **An animation shows one sheet**: that is the default. Use a frame number for an exact frame, an array for several frames, or a contact sheet with `frame_start` to inspect rhythm.
- **Comparison fails**: check for mixed crop, scale or stats parameters and confirm the comparison path; for animated comparisons supply the comparison frame.
- **Stats look different from expectation**: stats are computed inside the crop region; use `stats_only` for precise numeric checks without spending vision budget.
- **Model has no vision**: when the active model explicitly rejects image input, Image Reader is filtered or refused. Switch to a vision model or process the content as text first.
