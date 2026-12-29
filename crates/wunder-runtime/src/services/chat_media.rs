use crate::config::{ChannelAsrConfig, Config};
use crate::core::blocking;
use crate::core::command_utils::{apply_platform_spawn_options, is_not_found_error};
use crate::schemas::AttachmentPayload;
use crate::services::chat_attachments::{
    is_supported_model_image_mime, parse_image_data_url, validate_image_attachment_bytes,
};
use crate::services::image_context::{
    inline_image_content_sha256, ImageContextPolicy, ImageRestoreReport, SentInlineImage,
};
use crate::services::multimodal_models::{self, AudioTranscriptionRequest};
use crate::storage::USER_PRIVATE_CONTAINER_ID;
use crate::workspace::WorkspaceManager;
use anyhow::{anyhow, Context, Result};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use image::codecs::gif::GifDecoder;
use image::{AnimationDecoder, DynamicImage, ImageFormat};
use reqwest::header::{HeaderMap, HeaderValue, AUTHORIZATION};
use reqwest::multipart::{Form, Part};
use reqwest::Client;
use serde::Serialize;
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use tokio::fs;
use tokio::process::Command;
use tracing::warn;
use uuid::Uuid;

/// 聊天媒体的落点：工作区里唯一的 `temp/` 目录下的 `chat_media/`。
///
/// `temp/` 是运行时中间产物的统一去处（浏览器截图同样是 `temp/browser/`），
/// 不再让 `chat_media/` 直接长在工作区根上。
const CHAT_MEDIA_SOURCE_DIR: &str = crate::services::workspace_temp::CHAT_MEDIA_SOURCE;
const CHAT_MEDIA_DERIVED_DIR: &str = crate::services::workspace_temp::CHAT_MEDIA_DERIVED;
const SENT_IMAGE_SNAPSHOT_MAX_FILES: usize = 1024;
const DEFAULT_VIDEO_FRAME_RATE: f64 = 1.0;
const MIN_VIDEO_FRAME_RATE: f64 = 0.1;
const MAX_VIDEO_FRAME_RATE: f64 = 12.0;
const MAX_VIDEO_FRAMES: usize = 120;
const DEFAULT_GIF_FRAME_STEP: usize = 0;
const MIN_GIF_FRAME_STEP: usize = 0;
const MAX_GIF_FRAME_STEP: usize = 120;
/// 一次 GIF 采样最多回多少帧。每帧都是一张入模图，16 帧已经足以看出
/// 动作是否成立；再多就会把上下文和请求体一起撑大。
const MAX_GIF_SAMPLED_FRAMES: usize = 16;
/// 一张联系表最多回多少格。视频和动图共用同一预算：格子再多就既看不清
/// 单帧，也失去“一眼看完整段”的意义。
const MAX_CONTACT_SHEET_FRAMES: usize = 16;
/// 一次按帧号最多取多少帧。每帧都是一张入模图，8 帧已足够定位动作与对比。
pub const MAX_GIF_INDEXED_FRAMES: usize = 8;
/// 联系表格子宽。格子高按帧的真实宽高比算出，避免 16:9 画面塞进 1.6:1
/// 格子后上下留边、甚至被观看端裁掉画面顶部。
const SHEET_CELL_WIDTH: u32 = 384;
const SHEET_CELL_MIN_HEIGHT: u32 = 144;
const SHEET_CELL_MAX_HEIGHT: u32 = 480;
const REINLINE_IMAGE_MAX_BYTES: u64 = 64 * 1024 * 1024;
const DEFAULT_ASR_BASE_URL: &str = "https://api.openai.com/v1";
const FFMPEG_BIN_ENV: &str = "WUNDER_FFMPEG_BIN";
const FFPROBE_BIN_ENV: &str = "WUNDER_FFPROBE_BIN";
const IMAGE_MAGICK_BIN_ENV: &str = "WUNDER_IMAGE_MAGICK_BIN";

#[derive(Debug, Clone)]
pub struct ChatMediaUpload {
    pub filename: String,
    pub content_type: Option<String>,
    pub bytes: Vec<u8>,
}

/// 入模视图的原图尺寸与实际像素。裁剪场景的缩放基准是裁剪区而非原图，
/// 因此缩放判断由读图工具结合实际 reference 尺寸计算。
#[derive(Debug, Clone, Copy, Serialize, serde::Deserialize)]
pub struct MediaViewDims {
    pub source_width: u32,
    pub source_height: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct SheetLayout {
    pub columns: usize,
    pub rows: usize,
    /// 每格的显示尺寸。同一张表里所有格子一致，格子高宽比按帧的真实
    /// 宽高比取中位数算出，16:9 素材不会落进 1.6:1 的格子。
    pub cell_width: u32,
    pub cell_height: u32,
    /// 联系表里每一格对应的源帧序号（0-based）。
    pub frame_indices: Vec<usize>,
    /// 每一格的源帧像素尺寸，与 `frame_indices` 一一对应。源帧尺寸不一致时
    /// 全表仍共用一个缩放系数，所以格子里的画面大小不同只反映源帧本身的大小。
    pub frame_sizes: Vec<[u32; 2]>,
    /// 采样帧的像素尺寸是否不一致；不一致时会写进 warnings。
    pub mixed_frame_sizes: bool,
}

/// 动图/视频抽帧的一次查询。集中成一个结构，避免每加一个取帧维度就
/// 往 `process_visual_media_path` 后面再塞一个位置参数。
#[derive(Debug, Clone, Copy, Default)]
pub struct VisualMediaQuery {
    pub frame_rate: Option<f64>,
    pub frame_step: Option<usize>,
    pub sheet: bool,
    /// 联系表/抽样从第几帧开始（动图按源帧号，视频按抽样序号）。
    pub frame_start: Option<usize>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChatMediaProcessResult {
    pub kind: String,
    pub name: String,
    pub source_public_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transcript: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requested_frame_rate: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub applied_frame_rate: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requested_frame_step: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub applied_frame_step: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_frame_count: Option<usize>,
    #[serde(default)]
    pub frame_count: usize,
    #[serde(default)]
    pub has_audio: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<MediaViewDims>,
    /// 联系表的排布信息（动图与视频共用）；仅 `sheet=true` 且成功合成时出现。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sheet: Option<SheetLayout>,
    #[serde(default)]
    pub attachments: Vec<AttachmentPayload>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum MediaKind {
    Image,
    Audio,
    Video,
}

#[derive(Debug, Default)]
struct MediaProbe {
    duration_ms: Option<u64>,
    has_audio: bool,
    has_video: bool,
    total_frames: Option<usize>,
}

pub async fn process_chat_media_upload(
    workspace: &WorkspaceManager,
    config: &Config,
    user_id: &str,
    upload: ChatMediaUpload,
    requested_frame_rate: Option<f64>,
    requested_frame_step: Option<usize>,
) -> Result<ChatMediaProcessResult> {
    let filename = normalize_filename(upload.filename.as_str(), "media");
    let workspace_id = workspace.scoped_user_id_by_container(user_id, USER_PRIVATE_CONTAINER_ID);
    workspace.ensure_user_root(&workspace_id)?;
    let source_path =
        persist_source_upload(workspace, &workspace_id, filename.as_str(), upload.bytes).await?;
    process_visual_media_path(
        workspace,
        config,
        &workspace_id,
        &source_path,
        upload.content_type.as_deref(),
        VisualMediaQuery {
            frame_rate: requested_frame_rate,
            frame_step: requested_frame_step,
            ..VisualMediaQuery::default()
        },
    )
    .await
}

pub async fn reprocess_chat_media_source(
    workspace: &WorkspaceManager,
    config: &Config,
    user_id: &str,
    source_public_path: &str,
    requested_frame_rate: Option<f64>,
    requested_frame_step: Option<usize>,
) -> Result<ChatMediaProcessResult> {
    let workspace_id = workspace.scoped_user_id_by_container(user_id, USER_PRIVATE_CONTAINER_ID);
    workspace.ensure_user_root(&workspace_id)?;
    let source_path =
        resolve_private_media_source_path(workspace, &workspace_id, source_public_path)?;
    process_visual_media_path(
        workspace,
        config,
        &workspace_id,
        &source_path,
        None,
        VisualMediaQuery {
            frame_rate: requested_frame_rate,
            frame_step: requested_frame_step,
            ..VisualMediaQuery::default()
        },
    )
    .await
}

pub async fn process_visual_media_path(
    workspace: &WorkspaceManager,
    config: &Config,
    workspace_id: &str,
    source_path: &Path,
    content_type_hint: Option<&str>,
    query: VisualMediaQuery,
) -> Result<ChatMediaProcessResult> {
    let filename = source_path
        .file_name()
        .and_then(|value| value.to_str())
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "media".to_string());
    let source_public_path = workspace.display_path(workspace_id, source_path);
    let media_kind = detect_media_kind(filename.as_str(), content_type_hint)
        .ok_or_else(|| anyhow!("unsupported media type, expected image/audio/video"))?;
    match media_kind {
        MediaKind::Image => process_image_source(workspace, workspace_id, source_path, query).await,
        MediaKind::Audio => {
            process_audio_source(
                config,
                source_path,
                filename.as_str(),
                source_public_path,
                query.sheet,
            )
            .await
        }
        MediaKind::Video => {
            process_video_source(
                workspace,
                config,
                workspace_id,
                source_path,
                filename.as_str(),
                source_public_path,
                query,
            )
            .await
        }
    }
}

async fn process_audio_source(
    config: &Config,
    source_path: &Path,
    filename: &str,
    source_public_path: String,
    sheet: bool,
) -> Result<ChatMediaProcessResult> {
    let probe = probe_media(source_path).await.unwrap_or_default();
    let content_type = detect_audio_content_type(filename);
    let (transcript, mut warnings) = transcribe_audio_file(
        &config.channels.media.asr,
        config,
        source_path,
        filename,
        content_type.as_str(),
    )
    .await;
    let content = transcript
        .clone()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| build_audio_placeholder(filename));
    if transcript.is_none() {
        warnings.push("Audio transcript unavailable, using placeholder text context.".to_string());
    }
    if sheet {
        warnings.push(
            "sheet only applies to animated GIF and video; audio returned as transcript."
                .to_string(),
        );
    }
    Ok(ChatMediaProcessResult {
        kind: "audio".to_string(),
        name: filename.to_string(),
        source_public_path: source_public_path.clone(),
        transcript: transcript.clone(),
        duration_ms: probe.duration_ms,
        requested_frame_rate: None,
        applied_frame_rate: None,
        requested_frame_step: None,
        applied_frame_step: None,
        total_frame_count: None,
        frame_count: 0,
        has_audio: true,
        view: None,
        sheet: None,
        attachments: vec![AttachmentPayload {
            name: Some(filename.to_string()),
            content: Some(content),
            content_type: Some(content_type),
            public_path: Some(source_public_path),
        }],
        warnings,
    })
}

/// 默认读图路径（无 crop/scale/stats）也按 codex 高细节口径压缩：超过上限
/// 时落一份派生图作为入模附件，原图仍在工作区供 crop/scale 取细节；未超限
/// 返回 None 沿用原图，不做任何重编码。
async fn cap_still_image_for_model(
    workspace: &WorkspaceManager,
    workspace_id: &str,
    filename: &str,
    _mime: &str,
    bytes: &[u8],
) -> Result<Option<AttachmentPayload>> {
    let Some((source_width, source_height)) = image_dimensions(bytes) else {
        return Ok(None);
    };
    let Some((width, height)) = model_view_size(source_width, source_height) else {
        return Ok(None);
    };
    let bytes = bytes.to_vec();
    // 入模视图不再跟随源格式：截屏多是 PNG，原样内联比 JPEG 大 5–10 倍。
    let prefer_jpeg = true;
    let encoded = blocking::run_cpu(
        "cap_model_view",
        move || -> Result<(Vec<u8>, &'static str, &'static str)> {
            let image = image::load_from_memory(&bytes)
                .map_err(|_| anyhow!(crate::i18n::prompt_t("tool.read_image.not_image")))?;
            let resized = image.resize_exact(width, height, image::imageops::FilterType::Lanczos3);
            encode_image_view_with_preference(&resized, prefer_jpeg, IMAGE_VIEW_MAX_ENCODED_BYTES)
        },
    )
    .await?;
    let (encoded, out_mime, extension) = encoded;
    let derived_root = persist_derived_root(workspace, workspace_id, filename).await?;
    let output_path = derived_root.join(format!("view.{extension}"));
    fs::write(&output_path, &encoded).await?;
    let stem = Path::new(filename)
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("image");
    Ok(Some(AttachmentPayload {
        name: Some(format!("{stem}_view.{extension}")),
        content: None,
        content_type: Some(out_mime.to_string()),
        public_path: Some(workspace.display_path(workspace_id, &output_path)),
    }))
}

async fn process_image_source(
    workspace: &WorkspaceManager,
    workspace_id: &str,
    source_path: &Path,
    query: VisualMediaQuery,
) -> Result<ChatMediaProcessResult> {
    let filename = source_path
        .file_name()
        .and_then(|value| value.to_str())
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "image".to_string());
    if is_windows_metafile_path(source_path) {
        let preview =
            render_metafile_preview_attachment(workspace, workspace_id, source_path).await?;
        let source_public_path = workspace.display_path(workspace_id, source_path);
        return Ok(ChatMediaProcessResult {
            kind: "image".to_string(),
            name: filename,
            source_public_path,
            transcript: None,
            duration_ms: None,
            requested_frame_rate: None,
            applied_frame_rate: None,
            requested_frame_step: None,
            applied_frame_step: None,
            total_frame_count: None,
            frame_count: 1,
            has_audio: false,
            view: None,
            sheet: None,
            attachments: vec![preview],
            warnings: Vec::new(),
        });
    }
    let bytes = fs::read(source_path).await?;
    let mime_type = detect_supported_image_content_type(source_path, bytes.as_slice())
        .ok_or_else(|| anyhow!("unsupported image type, expected png/jpeg/gif/webp/bmp/tiff"))?;
    if !validate_image_attachment_bytes(&mime_type, bytes.as_slice()) {
        return Err(anyhow!("image file is invalid or unreadable"));
    }
    if mime_type == "image/gif" {
        return process_gif_source(
            workspace,
            workspace_id,
            source_path,
            filename.as_str(),
            bytes.as_slice(),
            query,
        )
        .await;
    }
    let public_path = workspace.display_path(workspace_id, source_path);
    // 入模视图尺寸：给模型一条“这是缩略版”的提示（对齐 codex image_resize_notice）。
    let view = image_dimensions(&bytes).map(|(source_width, source_height)| {
        let (width, height) =
            model_view_size(source_width, source_height).unwrap_or((source_width, source_height));
        MediaViewDims {
            source_width,
            source_height,
            width,
            height,
        }
    });
    let attachment = match cap_still_image_for_model(
        workspace,
        workspace_id,
        filename.as_str(),
        &mime_type,
        bytes.as_slice(),
    )
    .await?
    {
        Some(attachment) => attachment,
        None => AttachmentPayload {
            name: Some(filename),
            content: None,
            content_type: Some(mime_type),
            public_path: Some(public_path.clone()),
        },
    };
    let mut warnings = Vec::new();
    if query.sheet {
        warnings.push(
            "sheet only applies to animated GIF and video; this still image was returned as-is."
                .to_string(),
        );
    }
    Ok(ChatMediaProcessResult {
        kind: "image".to_string(),
        name: attachment
            .name
            .clone()
            .unwrap_or_else(|| "image".to_string()),
        source_public_path: public_path,
        transcript: None,
        duration_ms: None,
        requested_frame_rate: None,
        applied_frame_rate: None,
        requested_frame_step: None,
        applied_frame_step: None,
        total_frame_count: None,
        frame_count: 1,
        has_audio: false,
        view,
        sheet: None,
        attachments: vec![attachment],
        warnings,
    })
}

pub async fn render_metafile_preview_png(source_path: &Path) -> Result<Vec<u8>> {
    if !is_windows_metafile_path(source_path) {
        return Err(anyhow!("unsupported metafile preview type"));
    }
    let temp_dir = std::env::temp_dir()
        .join("wunder_metafile_previews")
        .join(Uuid::new_v4().simple().to_string());
    fs::create_dir_all(&temp_dir).await?;
    let output_path = temp_dir.join("preview.png");
    let result = async {
        convert_metafile_to_png(source_path, &output_path).await?;
        let bytes = fs::read(&output_path).await?;
        if bytes.is_empty() {
            return Err(anyhow!(
                "metafile preview conversion produced an empty image"
            ));
        }
        Ok(bytes)
    }
    .await;
    if temp_dir.exists() {
        if let Err(err) = fs::remove_dir_all(&temp_dir).await {
            warn!(
                "metafile preview temp cleanup failed: {}, {}",
                temp_dir.display(),
                err
            );
        }
    }
    result
}

async fn render_metafile_preview_attachment(
    workspace: &WorkspaceManager,
    workspace_id: &str,
    source_path: &Path,
) -> Result<AttachmentPayload> {
    let preview_bytes = render_metafile_preview_png(source_path).await?;
    let source_name = source_path
        .file_stem()
        .and_then(|value| value.to_str())
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
        .unwrap_or("metafile");
    let derived_root = persist_derived_root(workspace, workspace_id, source_name).await?;
    let output_path = derived_root.join("preview.png");
    fs::write(&output_path, preview_bytes).await?;
    Ok(AttachmentPayload {
        name: Some(format!("{source_name}.png")),
        content: None,
        content_type: Some("image/png".to_string()),
        public_path: Some(workspace.display_path(workspace_id, &output_path)),
    })
}

async fn process_gif_source(
    workspace: &WorkspaceManager,
    workspace_id: &str,
    source_path: &Path,
    filename: &str,
    bytes: &[u8],
    query: VisualMediaQuery,
) -> Result<ChatMediaProcessResult> {
    let VisualMediaQuery {
        frame_rate: requested_frame_rate,
        frame_step: requested_frame_step,
        sheet,
        frame_start,
    } = query;
    let mut requested_step = normalize_requested_frame_step(requested_frame_step)?;
    let decoder = GifDecoder::new(Cursor::new(bytes)).context("failed to decode gif frames")?;
    let frames = decoder
        .into_frames()
        .collect_frames()
        .context("failed to collect gif frames")?;
    if frames.is_empty() {
        return Err(anyhow!("gif contains no readable frames"));
    }
    let total_frame_count = frames.len();
    let timeline = gif_timeline(&frames);
    let duration_ms = timeline
        .last()
        .map(|timing| timing.timestamp_ms + timing.delay_ms);
    let start = frame_start.unwrap_or(0);
    if start >= total_frame_count {
        return Err(anyhow!(crate::i18n::prompt_t_with_params(
            "tool.read_image.frame_out_of_range",
            &std::collections::HashMap::from([
                ("frame".to_string(), start.to_string()),
                ("total".to_string(), total_frame_count.to_string()),
                (
                    "range".to_string(),
                    format!("0-{}", total_frame_count.saturating_sub(1)),
                ),
            ]),
        )));
    }
    let mut warnings = Vec::new();
    if start > 0 {
        warnings.push(format!(
            "Sampling started at frame {start} (of {total_frame_count} frames, 0-based); earlier frames were skipped."
        ));
    }

    // 模型对动图最自然的表达是 `frame_rate: 8`（视频那套参数）。只认
    // `frame_step` 会把它悄悄降级成“首帧”，看起来像工具不支持动图。
    // 这里按 GIF 自身的帧间隔把 fps 换算成抽帧间隔，两种写法都能用。
    if requested_frame_step.is_none() {
        if let Some(rate) = requested_frame_rate {
            if !rate.is_finite() || rate <= 0.0 {
                return Err(anyhow!("frame_rate must be a positive number"));
            }
            // 源动图可能是 25fps，而 12fps 上限只对视频抽帧有意义；这里按上限
            // 收敛而不是报错，模型不必记住两套参数域。
            let applied_rate = rate.clamp(MIN_VIDEO_FRAME_RATE, MAX_VIDEO_FRAME_RATE);
            let gif_fps = gif_average_fps(&frames);
            requested_step = gif_step_for_frame_rate(gif_fps, applied_rate);
            warnings.push(format!(
                "frame_rate {applied_rate} fps was converted to frame_step {requested_step} for this gif (source ~{gif_fps:.1} fps)."
            ));
        }
    }

    // 联系表：把整段动画均匀抽成一张网格图，一眼看得到节奏、飘动和循环
    // 接缝；比返回 N 张全尺寸帧更省上下文，也免去模型自己写 PIL 拼图。
    if sheet && total_frame_count == 1 {
        warnings.push("sheet was ignored: this gif has a single frame.".to_string());
    }
    if sheet && total_frame_count > 1 {
        let step = if requested_step == 0 {
            (total_frame_count / 8).max(1)
        } else {
            requested_step
        };
        let mut sampled = Vec::new();
        for (index, frame) in frames.into_iter().enumerate() {
            if index < start || (index - start) % step != 0 {
                continue;
            }
            sampled.push((index, frame.into_buffer()));
            if sampled.len() >= MAX_CONTACT_SHEET_FRAMES {
                break;
            }
        }
        let (attachment, layout) =
            render_contact_sheet_attachment(workspace, workspace_id, filename, sampled).await?;
        warnings.push(format!(
            "Contact sheet samples every {step} frame(s) starting at frame {start}: {} cells, source {} frames. Grid is row-major and every cell is labelled with its 0-based frame index; read a single cell at full detail with frame=N.",
            layout.frame_indices.len(),
            total_frame_count
        ));
        if layout.mixed_frame_sizes {
            warnings.push(format!(
                "Source frames differ in size ({}); every cell was drawn at one shared scale, so a cell whose picture looks smaller or larger is a smaller or larger source frame, not a sheet zoom.",
                describe_frame_sizes(&layout.frame_sizes)
            ));
        }
        return Ok(ChatMediaProcessResult {
            kind: "gif".to_string(),
            name: filename.to_string(),
            source_public_path: workspace.display_path(workspace_id, source_path),
            transcript: None,
            duration_ms,
            requested_frame_rate,
            applied_frame_rate: None,
            requested_frame_step: Some(step),
            applied_frame_step: Some(step),
            total_frame_count: Some(total_frame_count),
            frame_count: layout.frame_indices.len(),
            has_audio: false,
            view: None,
            sheet: Some(layout),
            attachments: vec![attachment],
            warnings,
        });
    }

    // 抽样帧也是入模图，一帧一张。超过上限就把间隔调大，而不是把上下文
    // 一次性塞满几十张位图。
    if requested_step > 0 {
        let planned_frames = total_frame_count.div_ceil(requested_step);
        if planned_frames > MAX_GIF_SAMPLED_FRAMES {
            let widened = total_frame_count.div_ceil(MAX_GIF_SAMPLED_FRAMES);
            warnings.push(format!(
                "frame_step raised from {requested_step} to {widened} to keep at most {MAX_GIF_SAMPLED_FRAMES} gif frames."
            ));
            requested_step = widened.clamp(1, MAX_GIF_FRAME_STEP);
        }
    }

    let public_path = workspace.display_path(workspace_id, source_path);
    if requested_step == 0 {
        if total_frame_count > 1 {
            // 只回首帧时必须说明白，否则模型会以为“这就是整张动图”，
            // 转而自己去写抽帧脚本（本次会话就是这么绕远的）。
            let suggested = total_frame_count.div_ceil(8).max(1);
            warnings.push(format!(
                "This gif has {total_frame_count} frames but frame_step=0 returned frame 0 only. Use frame=N for one exact frame, sheet=true for a labelled contact sheet of the whole loop, or frame_step=N to sample every Nth frame (e.g. frame_step={suggested})."
            ));
        }
        let preview = render_gif_frame_attachment(
            workspace,
            workspace_id,
            filename,
            frames
                .into_iter()
                .next()
                .ok_or_else(|| anyhow!("gif contains no readable frames"))?
                .into_buffer(),
            0,
        )
        .await?;
        return Ok(ChatMediaProcessResult {
            kind: "gif".to_string(),
            name: filename.to_string(),
            source_public_path: public_path,
            transcript: None,
            duration_ms,
            requested_frame_rate,
            applied_frame_rate: None,
            requested_frame_step: Some(0),
            applied_frame_step: Some(0),
            total_frame_count: Some(total_frame_count),
            frame_count: 1,
            has_audio: false,
            view: None,
            sheet: None,
            attachments: vec![preview],
            warnings,
        });
    }

    let mut attachments = Vec::new();
    for (index, frame) in frames.into_iter().enumerate() {
        if index < start || (index - start) % requested_step != 0 {
            continue;
        }
        attachments.push(
            render_gif_frame_attachment(
                workspace,
                workspace_id,
                filename,
                frame.into_buffer(),
                index,
            )
            .await?,
        );
    }
    if attachments.is_empty() {
        return Err(anyhow!("gif frame extraction produced no images"));
    }
    Ok(ChatMediaProcessResult {
        kind: "gif".to_string(),
        name: filename.to_string(),
        source_public_path: public_path,
        transcript: None,
        duration_ms,
        requested_frame_rate,
        applied_frame_rate: None,
        requested_frame_step,
        applied_frame_step: Some(requested_step),
        total_frame_count: Some(total_frame_count),
        frame_count: attachments.len(),
        has_audio: false,
        view: None,
        sheet: None,
        attachments,
        warnings,
    })
}

async fn process_video_source(
    workspace: &WorkspaceManager,
    config: &Config,
    workspace_id: &str,
    source_path: &Path,
    filename: &str,
    source_public_path: String,
    query: VisualMediaQuery,
) -> Result<ChatMediaProcessResult> {
    let VisualMediaQuery {
        frame_rate: requested_frame_rate,
        frame_step: requested_frame_step,
        sheet,
        frame_start,
    } = query;
    if frame_start.is_some() {
        return Err(anyhow!(
            "frame_start is only supported for animated GIFs; for video pass frame_rate to control sampling"
        ));
    }
    if requested_frame_step.is_some() {
        return Err(anyhow!("frame_step is only supported for gif uploads"));
    }
    let probe = probe_media(source_path).await?;
    if !probe.has_video {
        return Err(anyhow!("video track not found in uploaded file"));
    }

    let requested = normalize_requested_frame_rate(requested_frame_rate)?;
    // 联系表最终只回一张网格图，帧预算按格子数收敛：16 帧铺满整段时长，
    // 而不是先抽 120 帧再丢掉 104 张（解码和落盘都是白做的）。
    let frame_budget = if sheet {
        MAX_CONTACT_SHEET_FRAMES
    } else {
        MAX_VIDEO_FRAMES
    };
    let applied = if sheet {
        contact_sheet_frame_rate(requested, probe.duration_ms)
    } else {
        effective_frame_rate(requested, probe.duration_ms, frame_budget)
    };
    let derived_root = persist_derived_root(workspace, workspace_id, filename).await?;

    let frame_output_pattern = derived_root.join("frame_%04d.jpg");
    extract_video_frames(source_path, &frame_output_pattern, applied).await?;

    let mut frame_paths = list_frame_paths(&derived_root).await?;
    if frame_paths.is_empty() {
        return Err(anyhow!("video frame extraction produced no images"));
    }

    let mut warnings = Vec::new();
    if applied + f64::EPSILON < requested {
        // 联系表会把长视频压到很低的 fps（1 小时约 0.0044），三位小数会显示成 0.004。
        let fps_text = if sheet {
            ((applied * 10_000.0).round() / 10_000.0).to_string()
        } else {
            ((applied * 1_000.0).round() / 1_000.0).to_string()
        };
        warnings.push(format!(
            "Frame rate capped to {fps_text} fps to keep at most {frame_budget} frames."
        ));
    }

    frame_paths.sort();
    if frame_paths.len() > frame_budget {
        frame_paths.truncate(frame_budget);
        warnings.push(format!(
            "Frame list truncated to {} items after extraction.",
            frame_budget
        ));
    }
    let mut video_transcript: Option<String> = None;
    let mut attachments = Vec::with_capacity(frame_paths.len().saturating_add(1));
    let mut sheet_layout: Option<SheetLayout> = None;
    if sheet {
        let cells = frame_paths.len();
        let frames = load_contact_sheet_frames(frame_paths).await?;
        let (attachment, layout) =
            render_contact_sheet_attachment(workspace, workspace_id, filename, frames).await?;
        // 视频帧是“第 k 个采样点”，不是原视频帧号。把换算写成一行，
        // 模型就不必自己拿 fps 反推时间点。
        warnings.push(format!(
            "Contact sheet cells are 0-based row-major: cell k is about {:.2}s × k into the video. Sampled {cells} frame(s) at {:.4} fps; the jpgs stay under {} if a closer look is needed.",
            if applied > 0.0 { 1.0 / applied } else { 0.0 },
            applied,
            workspace.display_path(workspace_id, &derived_root),
        ));
        if layout.mixed_frame_sizes {
            warnings.push(format!(
                "Source frames differ in size ({}); every cell was drawn at one shared scale, so a cell whose picture looks smaller or larger is a smaller or larger source frame, not a sheet zoom.",
                describe_frame_sizes(&layout.frame_sizes)
            ));
        }
        attachments.push(attachment);
        sheet_layout = Some(layout);
    } else {
        for frame_path in frame_paths {
            let public_path = workspace.display_path(workspace_id, &frame_path);
            let name = frame_path
                .file_name()
                .and_then(|value| value.to_str())
                .map(ToString::to_string)
                .unwrap_or_else(|| "frame.jpg".to_string());
            attachments.push(AttachmentPayload {
                name: Some(name),
                content: None,
                content_type: Some("image/jpeg".to_string()),
                public_path: Some(public_path),
            });
        }
    }

    let mut has_audio = false;
    if probe.has_audio {
        let audio_path = derived_root.join("audio.wav");
        match extract_video_audio(source_path, &audio_path).await {
            Ok(()) => {
                let (transcript, audio_warnings) = transcribe_audio_file(
                    &config.channels.media.asr,
                    config,
                    &audio_path,
                    audio_path
                        .file_name()
                        .and_then(|value| value.to_str())
                        .unwrap_or("audio.wav"),
                    "audio/wav",
                )
                .await;
                warnings.extend(audio_warnings);
                let content = transcript
                    .clone()
                    .filter(|value| !value.trim().is_empty())
                    .unwrap_or_else(|| build_audio_placeholder(filename));
                if video_transcript.is_none() {
                    video_transcript = transcript.clone().filter(|value| !value.trim().is_empty());
                }
                if transcript.is_none() {
                    warnings.push(
                        "Video audio transcript unavailable, using placeholder text context."
                            .to_string(),
                    );
                }
                attachments.push(AttachmentPayload {
                    name: Some(
                        audio_path
                            .file_name()
                            .and_then(|value| value.to_str())
                            .unwrap_or("audio.wav")
                            .to_string(),
                    ),
                    content: Some(content),
                    content_type: Some("audio/wav".to_string()),
                    public_path: Some(workspace.display_path(workspace_id, &audio_path)),
                });
                has_audio = true;
            }
            Err(err) => {
                warn!(
                    "video audio extraction failed: source={}, error={err}",
                    source_path.display()
                );
                warnings.push(format!("Video audio extraction failed: {err}"));
            }
        }
    } else {
        warnings.push("Video has no audio track.".to_string());
    }

    // 联系表模式下模型看到的是格子里的帧，不是附件数（附件只有一张图）。
    let frame_count = match sheet_layout.as_ref() {
        Some(layout) => layout.frame_indices.len(),
        None => attachments
            .iter()
            .filter(|item| {
                item.content_type
                    .as_deref()
                    .unwrap_or("")
                    .to_ascii_lowercase()
                    .starts_with("image/")
            })
            .count(),
    };

    Ok(ChatMediaProcessResult {
        kind: "video".to_string(),
        name: filename.to_string(),
        source_public_path,
        transcript: video_transcript,
        duration_ms: probe.duration_ms,
        requested_frame_rate: Some(requested),
        applied_frame_rate: Some(applied),
        requested_frame_step: None,
        applied_frame_step: None,
        total_frame_count: probe.total_frames,
        frame_count,
        has_audio,
        view: None,
        sheet: sheet_layout,
        attachments,
        warnings,
    })
}

async fn persist_source_upload(
    workspace: &WorkspaceManager,
    workspace_id: &str,
    filename: &str,
    bytes: Vec<u8>,
) -> Result<PathBuf> {
    // Keep the upload's own stem (`photo`, `screenshot`, `voice`) and add the
    // directory's next serial. A UUID directory around every upload hid the
    // only readable part of the path; a numbered file stays directly
    // referenceable by the model and by the user.
    let directory = workspace.resolve_path(workspace_id, CHAT_MEDIA_SOURCE_DIR)?;
    let (stem, extension) = source_stem_and_extension(filename);
    let target_dir = directory;
    let path =
        crate::core::blocking::run_cpu("chat_media_source_persist", move || -> Result<PathBuf> {
            Ok(crate::services::workspace_temp::write_numbered_file(
                &target_dir,
                &stem,
                &extension,
                &bytes,
            )?)
        })
        .await?;
    Ok(path)
}

fn source_stem_and_extension(filename: &str) -> (String, String) {
    let path = Path::new(filename);
    let stem = path
        .file_stem()
        .and_then(|value| value.to_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("media");
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("");
    (stem.to_string(), extension.to_string())
}

async fn persist_derived_root(
    workspace: &WorkspaceManager,
    workspace_id: &str,
    filename: &str,
) -> Result<PathBuf> {
    let stem = Path::new(filename)
        .file_stem()
        .and_then(|value| value.to_str())
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
        .unwrap_or("media");
    let safe_stem = crate::attachment::sanitize_filename_stem(stem);
    let base = crate::services::workspace_temp::without_trailing_serial(&safe_stem);
    let base = if base.is_empty() { "media" } else { base };
    let prefix = format!("{base}_");
    let relative = CHAT_MEDIA_DERIVED_DIR;
    let parent = workspace.resolve_path(workspace_id, relative)?;
    // One directory per upload, but numbered (`screenshot_1/`, `photo_2/`)
    // instead of a UUID: the frames inside stay grouped and the path can still
    // be read out loud.
    let path =
        crate::core::blocking::run_cpu("chat_media_derived_dir", move || -> Result<PathBuf> {
            Ok(crate::services::workspace_temp::create_sequenced_dir(
                &parent, &prefix,
            )?)
        })
        .await?;
    Ok(path)
}

fn resolve_private_media_source_path(
    workspace: &WorkspaceManager,
    workspace_id: &str,
    public_path: &str,
) -> Result<PathBuf> {
    let normalized = public_path.trim();
    if normalized.is_empty() {
        return Err(anyhow!("source_public_path is required"));
    }
    let extracted_workspace = extract_workspace_id_from_public_path(normalized)
        .ok_or_else(|| anyhow!("invalid source_public_path"))?;
    if extracted_workspace != workspace_id {
        return Err(anyhow!(
            "source_public_path is outside the current user private workspace"
        ));
    }
    let resolved = workspace.resolve_path(workspace_id, normalized)?;
    if !resolved.is_file() {
        return Err(anyhow!("source_public_path is not a file"));
    }
    Ok(resolved)
}

async fn list_frame_paths(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut reader = fs::read_dir(dir).await?;
    let mut output = Vec::new();
    while let Some(entry) = reader.next_entry().await? {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|value| value.to_str()) else {
            continue;
        };
        if name.starts_with("frame_") && name.to_ascii_lowercase().ends_with(".jpg") {
            output.push(path);
        }
    }
    Ok(output)
}

async fn extract_video_frames(
    source_path: &Path,
    output_pattern: &Path,
    frame_rate: f64,
) -> Result<()> {
    let binary = ffmpeg_binary();
    let fps_value = format!("{frame_rate:.6}");
    let output = run_command(
        &binary,
        vec![
            "-hide_banner".to_string(),
            "-loglevel".to_string(),
            "error".to_string(),
            "-i".to_string(),
            source_path.to_string_lossy().to_string(),
            "-vf".to_string(),
            format!("fps={fps_value}"),
            "-q:v".to_string(),
            "3".to_string(),
            output_pattern.to_string_lossy().to_string(),
        ],
    )
    .await?;
    if output.status.success() {
        return Ok(());
    }
    Err(anyhow!(
        "ffmpeg frame extraction failed: {}",
        stderr_to_text(&output.stderr)
    ))
}

async fn extract_video_audio(source_path: &Path, output_path: &Path) -> Result<()> {
    let binary = ffmpeg_binary();
    let output = run_command(
        &binary,
        vec![
            "-hide_banner".to_string(),
            "-loglevel".to_string(),
            "error".to_string(),
            "-i".to_string(),
            source_path.to_string_lossy().to_string(),
            "-vn".to_string(),
            "-ac".to_string(),
            "1".to_string(),
            "-ar".to_string(),
            "16000".to_string(),
            "-y".to_string(),
            output_path.to_string_lossy().to_string(),
        ],
    )
    .await?;
    if output.status.success() {
        return Ok(());
    }
    Err(anyhow!(
        "ffmpeg audio extraction failed: {}",
        stderr_to_text(&output.stderr)
    ))
}

async fn probe_media(source_path: &Path) -> Result<MediaProbe> {
    let binary = resolve_binary(FFPROBE_BIN_ENV, "ffprobe");
    let output = run_command(
        &binary,
        vec![
            "-v".to_string(),
            "error".to_string(),
            "-show_entries".to_string(),
            "format=duration:stream=codec_type,nb_frames".to_string(),
            "-of".to_string(),
            "json".to_string(),
            source_path.to_string_lossy().to_string(),
        ],
    )
    .await?;
    if !output.status.success() {
        return Err(anyhow!(
            "ffprobe failed: {}",
            stderr_to_text(&output.stderr)
        ));
    }
    let payload: Value =
        serde_json::from_slice(&output.stdout).context("failed to parse ffprobe json output")?;
    let duration_ms = payload
        .get("format")
        .and_then(|value| value.get("duration"))
        .and_then(Value::as_str)
        .and_then(|value| value.parse::<f64>().ok())
        .filter(|value| value.is_finite() && *value > 0.0)
        .map(|value| (value * 1000.0).round() as u64);
    let mut probe = MediaProbe {
        duration_ms,
        has_audio: false,
        has_video: false,
        total_frames: None,
    };
    if let Some(streams) = payload.get("streams").and_then(Value::as_array) {
        for stream in streams {
            match stream
                .get("codec_type")
                .and_then(Value::as_str)
                .unwrap_or("")
            {
                "audio" => probe.has_audio = true,
                "video" => {
                    probe.has_video = true;
                    if probe.total_frames.is_none() {
                        probe.total_frames = stream
                            .get("nb_frames")
                            .and_then(Value::as_str)
                            .and_then(|value| value.parse::<usize>().ok())
                            .filter(|value| *value > 0);
                    }
                }
                _ => {}
            }
        }
    }
    Ok(probe)
}

async fn transcribe_audio_file(
    config: &ChannelAsrConfig,
    app_config: &Config,
    source_path: &Path,
    filename: &str,
    mime_type: &str,
) -> (Option<String>, Vec<String>) {
    if multimodal_models::resolve_asr_model(app_config, None).is_some() {
        match fs::read(source_path).await {
            Ok(bytes) => match multimodal_models::transcribe_audio(
                app_config,
                AudioTranscriptionRequest {
                    audio_bytes: bytes.into(),
                    filename: filename.to_string(),
                    content_type: mime_type.to_string(),
                    model_name: None,
                    language: None,
                    prompt: None,
                    response_format: None,
                    temperature: None,
                },
            )
            .await
            {
                Ok(result) => return (Some(result.text), Vec::new()),
                Err(err) => {
                    return (
                        None,
                        vec![format!("Audio transcription request failed: {err}")],
                    );
                }
            },
            Err(err) => {
                return (
                    None,
                    vec![format!("Audio transcription failed to read file: {}", err)],
                );
            }
        }
    }
    if !config.enabled {
        return (
            None,
            vec!["Audio transcription is disabled in channels.media.asr.".to_string()],
        );
    }
    let provider = config
        .provider
        .as_deref()
        .unwrap_or("openai")
        .trim()
        .to_ascii_lowercase();
    if provider != "openai" && provider != "openai_compatible" {
        return (
            None,
            vec![format!(
                "Audio transcription provider `{provider}` is not supported for chat uploads."
            )],
        );
    }
    let api_key = config.api_key.as_deref().unwrap_or("").trim();
    if api_key.is_empty() {
        return (
            None,
            vec!["Audio transcription API key is not configured.".to_string()],
        );
    }
    let bytes = match fs::read(source_path).await {
        Ok(bytes) => bytes,
        Err(err) => {
            return (
                None,
                vec![format!("Audio transcription failed to read file: {}", err)],
            );
        }
    };
    let max_bytes = if config.max_bytes == 0 {
        25 * 1024 * 1024
    } else {
        config.max_bytes
    };
    if bytes.len() > max_bytes {
        return (
            None,
            vec![format!(
                "Audio transcription skipped because file is larger than {} bytes.",
                max_bytes
            )],
        );
    }

    let client = Client::new();
    let base_url = config
        .base_url
        .as_deref()
        .unwrap_or(DEFAULT_ASR_BASE_URL)
        .trim()
        .trim_end_matches('/');
    let model = config.model.as_deref().unwrap_or("whisper-1").trim();
    let timeout = std::time::Duration::from_secs(config.timeout_s.max(10));

    let mut headers = HeaderMap::new();
    let auth_value = match format!("Bearer {api_key}").parse::<HeaderValue>() {
        Ok(value) => value,
        Err(err) => {
            return (
                None,
                vec![format!("Audio transcription auth header is invalid: {err}")],
            );
        }
    };
    headers.insert(AUTHORIZATION, auth_value);

    let part = match Part::bytes(bytes)
        .file_name(filename.to_string())
        .mime_str(mime_type)
    {
        Ok(part) => part,
        Err(err) => {
            return (
                None,
                vec![format!("Audio transcription mime type is invalid: {err}")],
            );
        }
    };
    let form = Form::new()
        .part("file", part)
        .text("model", model.to_string());

    match client
        .post(format!("{base_url}/audio/transcriptions"))
        .headers(headers)
        .timeout(timeout)
        .multipart(form)
        .send()
        .await
    {
        Ok(response) => {
            if !response.status().is_success() {
                let status = response.status();
                let body = response.text().await.unwrap_or_default();
                return (
                    None,
                    vec![format!(
                        "Audio transcription request failed with {status}: {}",
                        body.trim()
                    )],
                );
            }
            match response.json::<Value>().await {
                Ok(payload) => {
                    let text = payload
                        .get("text")
                        .and_then(Value::as_str)
                        .map(|value| value.trim().to_string())
                        .filter(|value| !value.is_empty());
                    if text.is_none() {
                        return (
                            None,
                            vec!["Audio transcription returned empty text.".to_string()],
                        );
                    }
                    (text, Vec::new())
                }
                Err(err) => (
                    None,
                    vec![format!("Audio transcription response parse failed: {err}")],
                ),
            }
        }
        Err(err) => (
            None,
            vec![format!("Audio transcription request failed: {err}")],
        ),
    }
}

fn detect_media_kind(filename: &str, content_type: Option<&str>) -> Option<MediaKind> {
    let lowered_mime = content_type.unwrap_or("").trim().to_ascii_lowercase();
    if lowered_mime.starts_with("image/") {
        return Some(MediaKind::Image);
    }
    if lowered_mime.starts_with("audio/") {
        return Some(MediaKind::Audio);
    }
    if lowered_mime.starts_with("video/") {
        return Some(MediaKind::Video);
    }
    let extension = Path::new(filename)
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if matches!(
        extension.as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "tif" | "tiff" | "wmf" | "emf"
    ) {
        return Some(MediaKind::Image);
    }
    if matches!(
        extension.as_str(),
        "mp3" | "wav" | "ogg" | "opus" | "aac" | "flac" | "m4a"
    ) {
        return Some(MediaKind::Audio);
    }
    if matches!(
        extension.as_str(),
        "mp4" | "mov" | "mkv" | "avi" | "webm" | "mpeg" | "mpg" | "m4v"
    ) {
        return Some(MediaKind::Video);
    }
    None
}

fn is_windows_metafile_path(path: &Path) -> bool {
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(extension.as_str(), "wmf" | "emf")
}

async fn convert_metafile_to_png(source_path: &Path, output_path: &Path) -> Result<()> {
    let configured = std::env::var(IMAGE_MAGICK_BIN_ENV)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    let mut programs = Vec::new();
    if let Some(program) = configured {
        programs.push(program);
    } else {
        programs.push("magick".to_string());
        if !cfg!(windows) {
            programs.push("convert".to_string());
        }
    }

    let mut failures = Vec::new();
    for program in programs {
        let output_target = format!("png:{}", output_path.to_string_lossy());
        let args = vec![source_path.to_string_lossy().to_string(), output_target];
        match run_command_with_missing_hint(
            &program,
            args,
            &format!(
                "required executable `{program}` not found; set {IMAGE_MAGICK_BIN_ENV} or install ImageMagick"
            ),
        )
        .await
        {
            Ok(output) if output.status.success() => return Ok(()),
            Ok(output) => failures.push(format!("{program}: {}", stderr_to_text(&output.stderr))),
            Err(err) => failures.push(format!("{program}: {err}")),
        }
    }

    Err(anyhow!(
        "metafile preview conversion failed; install ImageMagick or set {IMAGE_MAGICK_BIN_ENV}: {}",
        failures.join("; ")
    ))
}

pub fn detect_media_kind_from_path(path: &Path, sample: &[u8]) -> Option<String> {
    let content_type = detect_supported_image_content_type(path, sample)
        .or_else(|| detect_video_content_type(path))
        .or_else(|| detect_audio_content_type_from_path(path));
    let filename = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("");
    let kind = detect_media_kind(filename, content_type.as_deref())?;
    Some(
        match kind {
            MediaKind::Image => {
                if content_type.as_deref() == Some("image/gif") {
                    "gif"
                } else {
                    "image"
                }
            }
            MediaKind::Audio => "audio",
            MediaKind::Video => "video",
        }
        .to_string(),
    )
}

fn detect_video_content_type(path: &Path) -> Option<String> {
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match extension.as_str() {
        "mp4" | "m4v" => Some("video/mp4".to_string()),
        "mov" => Some("video/quicktime".to_string()),
        "mkv" => Some("video/x-matroska".to_string()),
        "avi" => Some("video/x-msvideo".to_string()),
        "webm" => Some("video/webm".to_string()),
        "mpeg" | "mpg" => Some("video/mpeg".to_string()),
        _ => None,
    }
}

fn detect_audio_content_type_from_path(path: &Path) -> Option<String> {
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match extension.as_str() {
        "mp3" => Some("audio/mpeg".to_string()),
        "wav" => Some("audio/wav".to_string()),
        "ogg" => Some("audio/ogg".to_string()),
        "opus" => Some("audio/opus".to_string()),
        "aac" => Some("audio/aac".to_string()),
        "flac" => Some("audio/flac".to_string()),
        "m4a" => Some("audio/mp4".to_string()),
        _ => None,
    }
}

fn detect_supported_image_content_type(path: &Path, bytes: &[u8]) -> Option<String> {
    let guessed = image::guess_format(bytes)
        .ok()
        .and_then(|format| match format {
            image::ImageFormat::Png => Some("image/png"),
            image::ImageFormat::Jpeg => Some("image/jpeg"),
            image::ImageFormat::Gif => Some("image/gif"),
            image::ImageFormat::WebP => Some("image/webp"),
            image::ImageFormat::Bmp => Some("image/bmp"),
            image::ImageFormat::Tiff => Some("image/tiff"),
            _ => None,
        });
    if guessed.is_some() {
        return guessed.map(|value| value.to_string());
    }
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match extension.as_str() {
        "png" => Some("image/png".to_string()),
        "jpg" | "jpeg" => Some("image/jpeg".to_string()),
        "gif" => Some("image/gif".to_string()),
        "webp" => Some("image/webp".to_string()),
        "bmp" => Some("image/bmp".to_string()),
        "tif" | "tiff" => Some("image/tiff".to_string()),
        "wmf" => Some("image/wmf".to_string()),
        "emf" => Some("image/emf".to_string()),
        _ => None,
    }
}

fn normalize_requested_frame_rate(value: Option<f64>) -> Result<f64> {
    let requested = value.unwrap_or(DEFAULT_VIDEO_FRAME_RATE);
    if !requested.is_finite() {
        return Err(anyhow!("frame_rate must be a finite number"));
    }
    if !(MIN_VIDEO_FRAME_RATE..=MAX_VIDEO_FRAME_RATE).contains(&requested) {
        return Err(anyhow!(
            "frame_rate must be between {MIN_VIDEO_FRAME_RATE} and {MAX_VIDEO_FRAME_RATE}"
        ));
    }
    Ok(requested)
}

fn normalize_requested_frame_step(value: Option<usize>) -> Result<usize> {
    let requested = value.unwrap_or(DEFAULT_GIF_FRAME_STEP);
    if !(MIN_GIF_FRAME_STEP..=MAX_GIF_FRAME_STEP).contains(&requested) {
        return Err(anyhow!(
            "frame_step must be between {MIN_GIF_FRAME_STEP} and {MAX_GIF_FRAME_STEP}"
        ));
    }
    Ok(requested)
}

/// 目标帧率折算成抽帧间隔：25fps 的动图按 8fps 看，就是每 3 帧取 1 帧。
/// 单独成函数是为了让“参数域收敛”可测，不依赖解码器。
fn gif_step_for_frame_rate(gif_fps: f64, requested_rate: f64) -> usize {
    if !gif_fps.is_finite()
        || gif_fps <= 0.0
        || !requested_rate.is_finite()
        || requested_rate <= 0.0
    {
        return 1;
    }
    let step = (gif_fps / requested_rate).round().max(1.0) as usize;
    step.clamp(1, MAX_GIF_FRAME_STEP)
}

/// GIF 自身帧间隔换算出的平均播放帧率。模型更习惯用 `frame_rate` 表达
/// “我要看几帧/秒”，这里把它折算成 `frame_step`；取不到延迟时按 10fps 估算。
fn gif_average_fps(frames: &[image::Frame]) -> f64 {
    let mut total_ms = 0.0_f64;
    let mut counted = 0_usize;
    for frame in frames {
        let (numer, denom) = frame.delay().numer_denom_ms();
        if denom == 0 {
            continue;
        }
        let delay_ms = f64::from(numer) / f64::from(denom);
        if delay_ms > 0.0 {
            total_ms += delay_ms;
            counted += 1;
        }
    }
    if counted == 0 || total_ms <= 0.0 {
        return 10.0;
    }
    let average_ms = total_ms / counted as f64;
    (1000.0 / average_ms).clamp(1.0, 50.0)
}

/// 逐帧时序：第几帧、这一帧停留多久、对应动画里的第几毫秒。
/// 只按帧号取帧而不给时间，模型就没法把「第 7 帧」和「0.28 秒」对上，
/// 也没法判断两帧之间是不是漏看了关键动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GifFrameTiming {
    pub delay_ms: u64,
    pub timestamp_ms: u64,
}

fn gif_delay_ms(frame: &image::Frame) -> u64 {
    let (numer, denom) = frame.delay().numer_denom_ms();
    if denom == 0 {
        return 0;
    }
    u64::from(numer) / u64::from(denom)
}

pub fn gif_timeline(frames: &[image::Frame]) -> Vec<GifFrameTiming> {
    let mut elapsed = 0_u64;
    frames
        .iter()
        .map(|frame| {
            let delay_ms = gif_delay_ms(frame);
            let timing = GifFrameTiming {
                delay_ms,
                timestamp_ms: elapsed,
            };
            elapsed = elapsed.saturating_add(delay_ms);
            timing
        })
        .collect()
}

/// 一帧按帧号取出的结果：像素已落盘，附件与时间和源帧号一起给模型。
#[derive(Debug, Clone)]
pub struct GifFrame {
    pub index: usize,
    pub timestamp_ms: u64,
    pub delay_ms: u64,
    pub attachment: AttachmentPayload,
    pub file_path: PathBuf,
}

#[derive(Debug, Clone)]
pub struct GifFrameSet {
    pub total_frames: usize,
    pub duration_ms: u64,
    pub timings: Vec<GifFrameTiming>,
    pub frames: Vec<GifFrame>,
}

/// 按帧号取帧的解码部分：与落盘/工作区无关，便于直接单测帧号与时间戳语义。
#[derive(Debug)]
struct DecodedGifFrames {
    total_frames: usize,
    timings: Vec<GifFrameTiming>,
    picked: Vec<(usize, image::RgbaImage)>,
}

fn decode_gif_frames(bytes: &[u8], requested: &[usize]) -> Result<DecodedGifFrames> {
    let decoder = GifDecoder::new(Cursor::new(bytes)).context("failed to decode gif frames")?;
    let frames = decoder
        .into_frames()
        .collect_frames()
        .context("failed to collect gif frames")?;
    if frames.is_empty() {
        return Err(anyhow!("gif contains no readable frames"));
    }
    let total_frames = frames.len();
    let timings = gif_timeline(&frames);
    let mut picked = Vec::with_capacity(requested.len());
    for index in requested {
        if *index >= total_frames {
            return Err(anyhow!(crate::i18n::prompt_t_with_params(
                "tool.read_image.frame_out_of_range",
                &std::collections::HashMap::from([
                    ("frame".to_string(), index.to_string()),
                    ("total".to_string(), total_frames.to_string()),
                    (
                        "range".to_string(),
                        format!("0-{}", total_frames.saturating_sub(1)),
                    ),
                ]),
            )));
        }
        picked.push((*index, frames[*index].buffer().clone()));
    }
    Ok(DecodedGifFrames {
        total_frames,
        timings,
        picked,
    })
}

/// 按帧号精确取动图帧（0-based，与联系表的 `frame_indices` 同一套编号）。
/// 抽帧是模型确认动作细节的唯一可靠手段：抽样和联系表都会漏帧，
/// 只有“我要第 N 帧”能避免模型反复读整张动图。
pub async fn extract_gif_frames(
    workspace: &WorkspaceManager,
    workspace_id: &str,
    source_path: &Path,
    indices: &[usize],
) -> Result<GifFrameSet> {
    if indices.is_empty() {
        return Err(anyhow!("no gif frame index was requested"));
    }
    let bytes = fs::read(source_path).await?;
    let requested: Vec<usize> = indices.to_vec();
    let decoded = blocking::run_cpu("chat_media.extract_gif_frames", move || {
        decode_gif_frames(&bytes, &requested)
    })
    .await?;
    let DecodedGifFrames {
        total_frames,
        timings,
        picked,
    } = decoded;
    let duration_ms = timings
        .last()
        .map(|timing| timing.timestamp_ms + timing.delay_ms)
        .unwrap_or(0);
    let filename = source_path
        .file_name()
        .and_then(|value| value.to_str())
        .map(str::to_string)
        .unwrap_or_else(|| "gif".to_string());
    let mut frames = Vec::with_capacity(picked.len());
    for (index, image) in picked {
        let (attachment, file_path) =
            save_gif_frame(workspace, workspace_id, &filename, image, index).await?;
        let timing = timings.get(index).copied().unwrap_or(GifFrameTiming {
            delay_ms: 0,
            timestamp_ms: 0,
        });
        frames.push(GifFrame {
            index,
            timestamp_ms: timing.timestamp_ms,
            delay_ms: timing.delay_ms,
            attachment,
            file_path,
        });
    }
    Ok(GifFrameSet {
        total_frames,
        duration_ms,
        timings,
        frames,
    })
}

async fn save_gif_frame(
    workspace: &WorkspaceManager,
    workspace_id: &str,
    source_name: &str,
    image: image::RgbaImage,
    index: usize,
) -> Result<(AttachmentPayload, PathBuf)> {
    let derived_root = persist_derived_root(workspace, workspace_id, source_name).await?;
    // 文件名用 0-based 源帧号，和 `frame=N`、`sheet.frame_indices` 同一套编号，
    // 模型不必在“文件名 8 / frame=7”之间做一次心算。
    let file_name = format!("frame_{:04}.png", index);
    let output_path = derived_root.join(&file_name);
    let output_path_for_write = output_path.clone();
    blocking::run_fs(
        "services.chat_media.save_gif_frame",
        move || -> Result<()> {
            DynamicImage::ImageRgba8(image)
                .save_with_format(&output_path_for_write, ImageFormat::Png)
                .map_err(|err| anyhow!("failed to save gif frame: {err}"))?;
            Ok(())
        },
    )
    .await
    .map_err(|err| anyhow!("gif frame save task failed: {err}"))?;
    let public_path = workspace.display_path(workspace_id, &output_path);
    let attachment = AttachmentPayload {
        name: Some(file_name),
        content: None,
        content_type: Some("image/png".to_string()),
        public_path: Some(public_path),
    };
    Ok((attachment, output_path))
}

async fn render_gif_frame_attachment(
    workspace: &WorkspaceManager,
    workspace_id: &str,
    source_name: &str,
    image: image::RgbaImage,
    index: usize,
) -> Result<AttachmentPayload> {
    save_gif_frame(workspace, workspace_id, source_name, image, index)
        .await
        .map(|(attachment, _)| attachment)
}

/// 纯布局/绘制：把帧缩略图排进网格，返回画布与每格源帧序号。
/// 抽出来是为了不依赖工作区就能单测排布与尺寸。
///
/// 格子高宽比按源帧宽高比的中位数算，而不是写死 320×200：16:9 素材装进
/// 1.6:1 的格子会上下留边，观看端再按格子裁一次就把画面顶部切掉了。
/// 每格左下角画 0-based 帧号，模型能把格子直接对回 `frame=N`。
fn compose_contact_sheet(
    frames: Vec<(usize, image::RgbaImage)>,
) -> Result<(image::RgbaImage, SheetLayout)> {
    if frames.is_empty() {
        return Err(anyhow!("contact sheet source produced no frames"));
    }
    const GAP: u32 = 4;
    let (cell_width, cell_height) = sheet_cell_size(&frames);
    // 全表统一缩放：以中位面积的那一帧为基准算一次系数，所有格子共用。
    // 逐帧各自缩放到撑满格子会让小尺寸帧被放得比别的帧大，看起来像“前几帧
    // 被放大了”——那是拼图的锅，不是素材的锅。
    let (reference_width, reference_height) = sheet_reference_size(&frames);
    let shared_scale = fit_scale(reference_width, reference_height, cell_width, cell_height);
    let columns = frames.len().min(4).max(1);
    let rows = frames.len().div_ceil(columns).max(1);
    let width = columns as u32 * cell_width + (columns as u32 + 1) * GAP;
    let height = rows as u32 * cell_height + (rows as u32 + 1) * GAP;
    let mut canvas = image::RgbaImage::from_pixel(width, height, image::Rgba([236, 236, 236, 255]));
    let mut frame_indices = Vec::with_capacity(frames.len());
    let mut frame_sizes = Vec::with_capacity(frames.len());
    let mut mixed_frame_sizes = false;
    for (slot, (index, frame)) in frames.into_iter().enumerate() {
        frame_indices.push(index);
        let (source_width, source_height) = frame.dimensions();
        frame_sizes.push([source_width, source_height]);
        if (source_width, source_height) != (reference_width, reference_height) {
            mixed_frame_sizes = true;
        }
        // 大帧按自己的适应系数再缩一次（保证放得进格子），但绝不超过全表
        // 共用的系数：任何一帧都不会被放大成比同表其它帧更大的画面。
        let scale = shared_scale.min(fit_scale(
            source_width,
            source_height,
            cell_width,
            cell_height,
        ));
        let thumb = fit_thumbnail_at_scale(&frame, cell_width, cell_height, scale);
        let column = (slot % columns) as u32;
        let row = (slot / columns) as u32;
        let cell_x = GAP + column * (cell_width + GAP);
        let cell_y = GAP + row * (cell_height + GAP);
        let x = cell_x + (cell_width - thumb.width()) / 2;
        let y = cell_y + (cell_height - thumb.height()) / 2;
        image::imageops::overlay(&mut canvas, &thumb, i64::from(x), i64::from(y));
        draw_frame_index_label(&mut canvas, cell_x, cell_y, cell_width, cell_height, index);
    }
    Ok((
        canvas,
        SheetLayout {
            columns,
            rows,
            cell_width,
            cell_height,
            frame_indices,
            frame_sizes,
            mixed_frame_sizes,
        },
    ))
}

/// 等比装进格子所需的缩放系数；不做任何拉伸，也不裁画面。
fn fit_scale(width: u32, height: u32, cell_width: u32, cell_height: u32) -> f64 {
    (f64::from(cell_width) / f64::from(width.max(1)))
        .min(f64::from(cell_height) / f64::from(height.max(1)))
}

/// 给模型看的帧尺寸摘要：同一尺寸只报一次并带上帧数，最多列 4 种，
/// 免得一行警告把 16 格的尺寸全铺出来。
fn describe_frame_sizes(sizes: &[[u32; 2]]) -> String {
    let mut counts: Vec<((u32, u32), usize)> = Vec::new();
    for [width, height] in sizes {
        let key = (*width, *height);
        match counts.iter_mut().find(|(size, _)| *size == key) {
            Some((_, count)) => *count += 1,
            None => counts.push((key, 1)),
        }
    }
    counts.sort_by(|left, right| right.1.cmp(&left.1));
    let total = counts.len();
    let mut parts: Vec<String> = counts
        .iter()
        .take(4)
        .map(|((width, height), count)| format!("{width}x{height} ×{count}"))
        .collect();
    if total > 4 {
        parts.push(format!("+{} more sizes", total - 4));
    }
    parts.join(", ")
}

/// 参考帧：按面积取中位数。中位数比最大帧稳，个别超大帧不会把整张表缩到
/// 看不清；个别异形帧也不会把系数带偏。
fn sheet_reference_size(frames: &[(usize, image::RgbaImage)]) -> (u32, u32) {
    let mut sized: Vec<(u64, u32, u32)> = frames
        .iter()
        .filter_map(|(_, frame)| {
            let (width, height) = frame.dimensions();
            (width > 0 && height > 0).then(|| (u64::from(width) * u64::from(height), width, height))
        })
        .collect();
    sized.sort_by_key(|(area, _, _)| *area);
    sized
        .get(sized.len() / 2)
        .map(|(_, width, height)| (*width, *height))
        .unwrap_or((SHEET_CELL_WIDTH, SHEET_CELL_MIN_HEIGHT))
}

/// 格子尺寸：宽度固定，高度跟随帧宽高比中位数。中位数比平均值稳，
/// 个别异形帧（补间、导出错帧）拉不歪整张表。
fn sheet_cell_size(frames: &[(usize, image::RgbaImage)]) -> (u32, u32) {
    let mut aspects: Vec<f64> = frames
        .iter()
        .filter_map(|(_, frame)| {
            let (width, height) = frame.dimensions();
            (width > 0 && height > 0).then(|| f64::from(width) / f64::from(height))
        })
        .collect();
    aspects.sort_by(|left, right| left.partial_cmp(right).unwrap_or(std::cmp::Ordering::Equal));
    let aspect = aspects
        .get(aspects.len() / 2)
        .copied()
        .filter(|value| value.is_finite() && *value > 0.0)
        .unwrap_or(16.0 / 9.0)
        .clamp(0.4, 4.0);
    let height = (f64::from(SHEET_CELL_WIDTH) / aspect).round() as u32;
    (
        SHEET_CELL_WIDTH,
        height.clamp(SHEET_CELL_MIN_HEIGHT, SHEET_CELL_MAX_HEIGHT),
    )
}

/// 5×7 点阵数字。联系表只需要标帧号，不引字体库。
const DIGIT_GLYPHS: [[u8; 7]; 10] = [
    [
        0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110,
    ],
    [
        0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
    ],
    [
        0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111,
    ],
    [
        0b11111, 0b00010, 0b00100, 0b00010, 0b00001, 0b10001, 0b01110,
    ],
    [
        0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010,
    ],
    [
        0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110,
    ],
    [
        0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110,
    ],
    [
        0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000,
    ],
    [
        0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110,
    ],
    [
        0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100,
    ],
];

/// 在格子左下角画帧号（深色底 + 白字），不遮住画面主体，也把“这格是第几帧”
/// 直接写进像素，模型读图时不必再靠行列自己数。
fn draw_frame_index_label(
    canvas: &mut image::RgbaImage,
    cell_x: u32,
    cell_y: u32,
    cell_width: u32,
    cell_height: u32,
    index: usize,
) {
    let scale = (cell_height / 120).clamp(2, 4);
    let glyph_width = 5 * scale;
    let glyph_height = 7 * scale;
    let digit_gap = scale;
    let digits: Vec<u8> = index
        .to_string()
        .bytes()
        .filter(|byte| byte.is_ascii_digit())
        .map(|byte| byte - b'0')
        .collect();
    if digits.is_empty() {
        return;
    }
    let text_width = digits.len() as u32 * glyph_width + (digits.len() as u32 - 1) * digit_gap;
    let padding = 2 * scale;
    let plate_width = (text_width + padding * 2).min(cell_width);
    let plate_height = (glyph_height + padding * 2).min(cell_height);
    let plate_x = cell_x + 3;
    let plate_y = cell_y + cell_height.saturating_sub(plate_height + 3);
    for y in plate_y..plate_y.saturating_add(plate_height) {
        for x in plate_x..plate_x.saturating_add(plate_width) {
            if x < canvas.width() && y < canvas.height() {
                canvas.put_pixel(x, y, image::Rgba([32, 32, 32, 255]));
            }
        }
    }
    for (position, digit) in digits.iter().enumerate() {
        let glyph = DIGIT_GLYPHS
            .get(*digit as usize)
            .copied()
            .unwrap_or([0_u8; 7]);
        let origin_x = plate_x + padding + position as u32 * (glyph_width + digit_gap);
        let origin_y = plate_y + padding;
        for (row, bits) in glyph.iter().enumerate() {
            for column in 0..5_u32 {
                if bits & (1 << (4 - column)) == 0 {
                    continue;
                }
                for dy in 0..scale {
                    for dx in 0..scale {
                        let x = origin_x + column * scale + dx;
                        let y = origin_y + row as u32 * scale + dy;
                        if x < canvas.width() && y < canvas.height() {
                            canvas.put_pixel(x, y, image::Rgba([255, 255, 255, 255]));
                        }
                    }
                }
            }
        }
    }
}

/// 等比缩放到单元格内。16:9 的视频帧若直接拉成 320×200 会横向压扁，
/// 节奏和比例都会看错，所以只缩不拉伸，四周留底色。
fn fit_thumbnail(frame: &image::RgbaImage, cell_width: u32, cell_height: u32) -> image::RgbaImage {
    let (width, height) = frame.dimensions();
    fit_thumbnail_at_scale(
        frame,
        cell_width,
        cell_height,
        fit_scale(width, height, cell_width, cell_height),
    )
}

/// 按给定系数缩放单帧（联系表用它统一整张表的比例）。
fn fit_thumbnail_at_scale(
    frame: &image::RgbaImage,
    cell_width: u32,
    cell_height: u32,
    scale: f64,
) -> image::RgbaImage {
    let (width, height) = frame.dimensions();
    if width == 0 || height == 0 {
        return image::RgbaImage::new(1, 1);
    }
    let target_width = ((f64::from(width) * scale).round() as u32).clamp(1, cell_width);
    let target_height = ((f64::from(height) * scale).round() as u32).clamp(1, cell_height);
    image::imageops::resize(
        frame,
        target_width,
        target_height,
        image::imageops::FilterType::Lanczos3,
    )
}

/// 把抽出的帧拼成一张联系表：最多 4 列，格子按帧宽高比自适应并标注帧号。
/// 返回附件与每格对应的源帧序号，模型可以直接按行列读节奏和接缝。
async fn render_contact_sheet_attachment(
    workspace: &WorkspaceManager,
    workspace_id: &str,
    source_name: &str,
    frames: Vec<(usize, image::RgbaImage)>,
) -> Result<(AttachmentPayload, SheetLayout)> {
    let (canvas, layout) = compose_contact_sheet(frames)?;
    let derived_root = persist_derived_root(workspace, workspace_id, source_name).await?;
    let output_path = derived_root.join("contact_sheet.png");
    let output_path_for_write = output_path.clone();
    blocking::run_fs(
        "services.chat_media.save_contact_sheet",
        move || -> Result<()> {
            DynamicImage::ImageRgba8(canvas)
                .save_with_format(&output_path_for_write, ImageFormat::Png)
                .map_err(|err| anyhow!("failed to save contact sheet: {err}"))?;
            Ok(())
        },
    )
    .await
    .map_err(|err| anyhow!("contact sheet save task failed: {err}"))?;
    let attachment = AttachmentPayload {
        name: Some("contact_sheet.png".to_string()),
        content: None,
        content_type: Some("image/png".to_string()),
        public_path: Some(workspace.display_path(workspace_id, &output_path)),
    };
    Ok((attachment, layout))
}

/// 视频帧落在磁盘上是 jpg，联系表合成需要像素。只解码已采样出的那几帧，
/// 解码放在 CPU 池里，避免挡住运行时线程；每帧解完立刻缩到联系表够用的
/// 尺寸再留着，否则 16 张 4K RGBA 会临时占掉几百 MB。
async fn load_contact_sheet_frames(
    frame_paths: Vec<PathBuf>,
) -> Result<Vec<(usize, image::RgbaImage)>> {
    /// 单元格 320×200，源帧留到 640 长边已经足够（2 倍余量）。
    const SOURCE_MAX_SIDE: u32 = 640;
    blocking::run_cpu(
        "services.chat_media.load_contact_sheet_frames",
        move || -> Result<Vec<(usize, image::RgbaImage)>> {
            let mut frames = Vec::with_capacity(frame_paths.len());
            for (index, path) in frame_paths.iter().enumerate() {
                let image = image::open(path)
                    .map_err(|err| {
                        anyhow!("failed to decode video frame {}: {err}", path.display())
                    })?
                    .into_rgba8();
                let (width, height) = image.dimensions();
                let longest = width.max(height);
                let frame = if longest > SOURCE_MAX_SIDE {
                    let scale = f64::from(SOURCE_MAX_SIDE) / f64::from(longest);
                    let target_width = ((f64::from(width) * scale).round() as u32).max(1);
                    let target_height = ((f64::from(height) * scale).round() as u32).max(1);
                    image::imageops::resize(
                        &image,
                        target_width,
                        target_height,
                        image::imageops::FilterType::Triangle,
                    )
                } else {
                    image
                };
                frames.push((index, frame));
            }
            Ok(frames)
        },
    )
    .await
}

/// 联系表要覆盖整段时长，所以允许 fps 低于常规下限 0.1：1 小时素材用
/// 16 帧就是 1/225 fps，按常规下限收敛只会看到开头两分多钟。
fn contact_sheet_frame_rate(requested: f64, duration_ms: Option<u64>) -> f64 {
    let Some(duration_ms) = duration_ms.filter(|value| *value > 0) else {
        return requested;
    };
    let duration_s = duration_ms as f64 / 1000.0;
    let needed = MAX_CONTACT_SHEET_FRAMES as f64 / duration_s;
    requested.min(needed).max(0.000_001)
}

fn effective_frame_rate(requested: f64, duration_ms: Option<u64>, max_frames: usize) -> f64 {
    let Some(duration_ms) = duration_ms.filter(|value| *value > 0) else {
        return requested;
    };
    let duration_s = duration_ms as f64 / 1000.0;
    if duration_s <= 0.0 {
        return requested;
    }
    let max_rate = max_frames as f64 / duration_s;
    requested.min(max_rate.max(MIN_VIDEO_FRAME_RATE))
}

fn detect_audio_content_type(filename: &str) -> String {
    let extension = Path::new(filename)
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match extension.as_str() {
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "opus" => "audio/opus",
        "aac" => "audio/aac",
        "flac" => "audio/flac",
        "m4a" => "audio/mp4",
        "webm" => "audio/webm",
        _ => "audio/mpeg",
    }
    .to_string()
}

fn build_audio_placeholder(filename: &str) -> String {
    format!("[Audio attachment: {filename}]")
}

fn normalize_filename(raw: &str, fallback_stem: &str) -> String {
    let trimmed = raw.trim();
    let path = Path::new(trimmed);
    let stem = path
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .trim();
    let stem = if stem.is_empty() {
        fallback_stem.to_string()
    } else {
        let sanitized = crate::attachment::sanitize_filename_stem(stem);
        let sanitized = sanitized
            .split_whitespace()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("_");
        if sanitized.trim().is_empty() {
            fallback_stem.to_string()
        } else {
            sanitized
        }
    };
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty());
    match extension {
        Some(extension) => format!("{stem}.{extension}"),
        None => stem,
    }
}

fn extract_workspace_id_from_public_path(raw: &str) -> Option<String> {
    let normalized = raw.trim().replace('\\', "/");
    let marker_index = normalized.find("/workspaces/")?;
    let rest = &normalized[marker_index + "/workspaces/".len()..];
    let workspace_id = rest.split('/').next()?.trim();
    if workspace_id.is_empty() {
        None
    } else {
        Some(workspace_id.to_string())
    }
}

pub(crate) fn ffmpeg_binary() -> String {
    resolve_binary(FFMPEG_BIN_ENV, "ffmpeg")
}

fn resolve_binary(env_name: &str, fallback: &str) -> String {
    std::env::var(env_name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| fallback.to_string())
}

async fn run_command(program: &str, args: Vec<String>) -> Result<std::process::Output> {
    run_command_with_missing_hint(
        program,
        args,
        &format!(
            "required executable `{program}` not found; set {FFMPEG_BIN_ENV}/{FFPROBE_BIN_ENV} or install ffmpeg"
        ),
    )
    .await
}

async fn run_command_with_missing_hint(
    program: &str,
    args: Vec<String>,
    missing_hint: &str,
) -> Result<std::process::Output> {
    let mut command = Command::new(program);
    command.args(args);
    apply_platform_spawn_options(&mut command);
    match command.output().await {
        Ok(output) => Ok(output),
        Err(err) if is_not_found_error(&err) => Err(anyhow!(missing_hint.to_string())),
        Err(err) => Err(anyhow!("failed to start `{program}`: {err}")),
    }
}

fn stderr_to_text(stderr: &[u8]) -> String {
    String::from_utf8_lossy(stderr).trim().to_string()
}

pub async fn load_image_attachment_data_url(
    workspace: &WorkspaceManager,
    attachment: &AttachmentPayload,
) -> Option<String> {
    let raw_content = attachment.content.as_deref().unwrap_or("").trim();
    if let Some((mime_type, bytes)) =
        parse_image_data_url(raw_content, attachment.content_type.as_deref())
    {
        return Some(encode_model_ready_data_url(bytes, mime_type).await);
    }
    let public_path = attachment.public_path.as_deref()?.trim();
    if public_path.is_empty() {
        return None;
    }
    let resolved = match extract_workspace_id_from_public_path(public_path) {
        Some(workspace_id) => workspace.resolve_path(&workspace_id, public_path).ok()?,
        None => {
            // 本地形态（桌面/CLI）的 display_path 就是绝对文件路径，直接读；
            // 否则裁切/抽帧的派生附件会回退成原图，模型看到的不是同一帧。
            let path = Path::new(public_path);
            if !path.is_absolute() {
                return None;
            }
            path.to_path_buf()
        }
    };
    let bytes = fs::read(resolved).await.ok()?;
    let mime = attachment
        .content_type
        .as_deref()
        .map(str::trim)
        .filter(|value| value.starts_with("image/"))
        .unwrap_or("image/jpeg")
        .to_string();
    if !is_supported_model_image_mime(&mime) {
        return None;
    }
    if !validate_image_attachment_bytes(&mime, &bytes) {
        return None;
    }
    Some(encode_model_ready_data_url(bytes, mime).await)
}

/// Re-encode PNG/JPEG inputs to the model-view size before they enter the
/// request. Non-PNG formats (GIF animation, WebP/TIFF/BMP) keep their original
/// bytes so frame semantics are not silently changed.
pub(crate) async fn encode_model_ready_data_url(bytes: Vec<u8>, mime: String) -> String {
    model_ready_data_url_from_bytes(bytes, mime).await
}

/// 唯一一份「图片进入模型上下文」的编码：入模上限内（2048 长边 / 2500 个
/// 32px patch）直接复用源文件字节，只有超限才重采样编码。
///
/// 工具首次内联、跨轮恢复占位、附件加载都必须走这里。任何一条走了别的
/// 编码，同一张图就会在两轮里拿到不同字节，模型侧的提示词前缀从那张图
/// 开始失效——实测表现为“发一条新消息要等很久”。
pub(crate) async fn model_ready_data_url_from_bytes(bytes: Vec<u8>, mime: String) -> String {
    // 动图（GIF）与视频等非静态格式原样内联，避免重编码丢帧。
    if !matches!(
        mime.as_str(),
        "image/png" | "image/jpeg" | "image/webp" | "image/bmp" | "image/tiff"
    ) {
        return format!("data:{mime};base64,{}", STANDARD.encode(bytes));
    }
    let original = bytes.clone();
    let fallback_mime = mime.clone();
    let encoded = blocking::run_cpu("model_image_view", move || {
        let Some((width, height)) = image_dimensions(&bytes) else {
            return Ok((bytes, mime));
        };
        if view_fits_limits(
            width,
            height,
            MODEL_VIEW_MAX_DIMENSION,
            MODEL_VIEW_MAX_PATCHES,
        ) {
            return Ok((bytes, mime));
        }
        encode_model_ready_image_bytes(&bytes, &mime)
    })
    .await;
    let (bytes, mime) = match encoded {
        Ok(encoded) => encoded,
        Err(_) => (original, fallback_mime),
    };
    format!("data:{mime};base64,{}", STANDARD.encode(bytes))
}

/// 跨轮历史里的同一张图会被反复内联：每次都要读盘、解码、缩放并 base64。
/// 多轮读图会话因此每轮重新分配十几到几十 MB 的临时像素缓冲，堆高水位降不
/// 下来。这里按「路径 + 文件身份 + 编码策略版本」缓存最终 data URL，命中后
/// 只复制一次字符串，不再重新解码。
const IMAGE_VIEW_CACHE_BYTES: usize = 48 * 1024 * 1024;
/// 入模编码策略变化时递增，避免继续命中旧视图。
const IMAGE_VIEW_CACHE_VERSION: u32 = 2;

#[derive(Clone, PartialEq, Eq, Hash)]
struct ImageViewKey {
    path: String,
    len: u64,
    modified_nanos: u128,
    version: u32,
}

#[derive(Default)]
struct ImageViewCache {
    entries: HashMap<ImageViewKey, (Arc<str>, usize)>,
    order: VecDeque<ImageViewKey>,
    bytes: usize,
}

static IMAGE_VIEW_CACHE: OnceLock<Mutex<ImageViewCache>> = OnceLock::new();

impl ImageViewCache {
    fn touch(&mut self, key: &ImageViewKey) {
        if let Some(position) = self.order.iter().position(|existing| existing == key) {
            self.order.remove(position);
        }
        self.order.push_back(key.clone());
    }

    fn store(&mut self, key: ImageViewKey, data_url: Arc<str>) {
        let size = data_url.len();
        if size > IMAGE_VIEW_CACHE_BYTES {
            return;
        }
        if let Some((_, previous)) = self.entries.remove(&key) {
            self.bytes = self.bytes.saturating_sub(previous);
            if let Some(position) = self.order.iter().position(|existing| *existing == key) {
                self.order.remove(position);
            }
        }
        self.bytes = self.bytes.saturating_add(size);
        self.entries.insert(key.clone(), (data_url, size));
        self.order.push_back(key);
        while self.bytes > IMAGE_VIEW_CACHE_BYTES {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some((_, freed)) = self.entries.remove(&oldest) {
                self.bytes = self.bytes.saturating_sub(freed);
            }
        }
    }
}

fn image_view_cache_key(path: &Path, metadata: &std::fs::Metadata) -> ImageViewKey {
    let modified_nanos = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |elapsed| elapsed.as_nanos());
    ImageViewKey {
        path: path.to_string_lossy().into_owned(),
        len: metadata.len(),
        modified_nanos,
        version: IMAGE_VIEW_CACHE_VERSION,
    }
}

/// 内容摘要键：同一份像素无论来自哪个路径、mtime 如何变化都命中同一条目。
fn image_view_content_cache_key(bytes: &[u8]) -> ImageViewKey {
    use sha2::Digest;
    let digest = sha2::Sha256::digest(bytes);
    ImageViewKey {
        path: format!("sha256:{}", hex::encode(&digest[..16])),
        len: bytes.len() as u64,
        modified_nanos: 0,
        version: IMAGE_VIEW_CACHE_VERSION,
    }
}

fn image_view_cache_get(key: &ImageViewKey) -> Option<String> {
    let cache = IMAGE_VIEW_CACHE.get_or_init(|| Mutex::new(ImageViewCache::default()));
    let mut cache = cache.lock().ok()?;
    let (data_url, _) = cache.entries.get(key)?.clone();
    cache.touch(key);
    Some(data_url.to_string())
}

fn image_view_cache_insert(key: ImageViewKey, data_url: &str) {
    let cache = IMAGE_VIEW_CACHE.get_or_init(|| Mutex::new(ImageViewCache::default()));
    if let Ok(mut cache) = cache.lock() {
        cache.store(key, Arc::from(data_url));
    }
}

/// Re-inline a previously persisted image from its local path. Used when a
/// resumed turn's history still carries the "analyze this image" instruction
/// but its pixels were dropped by persistence.
pub async fn load_image_data_url_for_path(path: &str) -> Option<String> {
    let path = Path::new(path.trim());
    let metadata = fs::metadata(path).await.ok()?;
    if !metadata.is_file() {
        return None;
    }
    // Re-inlining is a convenience for continuation; never pull a huge file
    // into the request just because history mentioned it.
    if metadata.len() > REINLINE_IMAGE_MAX_BYTES {
        return None;
    }
    // 同一份内容只编码一次：键用内容摘要而不是 mtime，文件被重新渲染成同样
    // 字节时也能命中，避免每轮为新用户消息重复解码。
    let cache_key = image_view_cache_key(path, &metadata);
    if let Some(data_url) = image_view_cache_get(&cache_key) {
        return Some(data_url);
    }
    let bytes = fs::read(path).await.ok()?;
    let content_key = image_view_content_cache_key(&bytes);
    if let Some(data_url) = image_view_cache_get(&content_key) {
        image_view_cache_insert(cache_key, &data_url);
        return Some(data_url);
    }
    let mime = detect_supported_image_content_type(path, &bytes)?;
    if !is_supported_model_image_mime(&mime) || !validate_image_attachment_bytes(&mime, &bytes) {
        return None;
    }
    let data_url = model_ready_data_url_from_bytes(bytes, mime).await;
    image_view_cache_insert(cache_key, &data_url);
    image_view_cache_insert(content_key, &data_url);
    Some(data_url)
}

pub(crate) async fn persist_sent_inline_image_snapshots(
    workspace: &WorkspaceManager,
    workspace_id: &str,
    messages: &[Value],
    images: &mut [SentInlineImage],
) {
    for image in images {
        let Some(part) = messages
            .get(image.message_index)
            .and_then(|message| message.get("content"))
            .and_then(Value::as_array)
            .and_then(|parts| parts.get(image.part_index))
        else {
            continue;
        };
        let url = match part.get("image_url") {
            Some(Value::String(url)) => url.as_str(),
            Some(Value::Object(map)) => map.get("url").and_then(Value::as_str).unwrap_or(""),
            _ => continue,
        };
        let mime = url
            .strip_prefix("data:")
            .and_then(|tail| tail.split([';', ',']).next())
            .unwrap_or("");
        let extension = match mime.to_ascii_lowercase().as_str() {
            "image/jpeg" => "jpg",
            "image/png" => "png",
            "image/gif" => "gif",
            "image/webp" => "webp",
            "image/bmp" => "bmp",
            "image/tiff" => "tiff",
            _ => "bin",
        };
        let relative = format!(
            "{CHAT_MEDIA_DERIVED_DIR}/sent/{}.{extension}",
            image.content_sha256
        );
        let Ok(path) = workspace.resolve_path(workspace_id, &relative) else {
            continue;
        };
        let snapshot_path = path.to_string_lossy().to_string();
        if fs::metadata(&path).await.is_ok() {
            image.snapshot_path = Some(snapshot_path);
            continue;
        }
        let Some((_, bytes)) = parse_image_data_url(url, None) else {
            continue;
        };
        let Some(parent) = path.parent() else {
            continue;
        };
        if fs::create_dir_all(parent).await.is_err()
            || crate::core::atomic_write::atomic_write_bytes(&path, &bytes).is_err()
        {
            continue;
        }
        image.snapshot_path = Some(snapshot_path);
    }
    prune_sent_inline_image_snapshots(workspace, workspace_id).await;
}

async fn prune_sent_inline_image_snapshots(workspace: &WorkspaceManager, workspace_id: &str) {
    let relative = format!("{CHAT_MEDIA_DERIVED_DIR}/sent");
    let Ok(directory) = workspace.resolve_path(workspace_id, &relative) else {
        return;
    };
    let Ok(mut reader) = fs::read_dir(&directory).await else {
        return;
    };
    let mut entries = Vec::new();
    while let Ok(Some(entry)) = reader.next_entry().await {
        let Ok(metadata) = entry.metadata().await else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        let modified = metadata
            .modified()
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        entries.push((entry.path(), modified));
    }
    let excess = entries.len().saturating_sub(SENT_IMAGE_SNAPSHOT_MAX_FILES);
    if excess == 0 {
        return;
    }
    entries.sort_by_key(|(_, modified)| *modified);
    for (path, _) in entries.into_iter().take(excess) {
        let _ = fs::remove_file(path).await;
    }
}

/// 加载持久化历史时，把被省略的图像按路径提示从磁盘重新内联。像素写库时
/// 被省略以控制体积，但磁盘原图与 `[image_path:]` 提示仍在；对齐 codex 在构建
/// prompt 时解析图像引用的做法，让最近的图像跨轮常驻，模型不必反复重读同一帧。
/// 占位与路径提示都是纯文本 part，按出现顺序把每个占位配给它前面最近的路径。
///
/// 有上一轮投影时，只恢复其中实际内联的位置，并校验内容摘要；其它占位保持
/// 不变，保证跨轮前缀逐字稳定。None 是旧会话的兼容路径，才按“最新优先”恢复。
/// 两种路径都不超过当前策略的图片数与字节数。
pub async fn restore_omitted_inline_images(
    messages: &mut [Value],
    policy: &ImageContextPolicy,
    previous: Option<&[SentInlineImage]>,
) -> ImageRestoreReport {
    use crate::services::chat_payload_sanitizer::{
        image_source_path_in_text, is_omitted_image_placeholder_text, omitted_image_path_in_text,
    };

    struct Candidate {
        message_index: usize,
        part_index: usize,
        path: Option<String>,
    }

    // The marker is storage metadata. Leave it on partially restored rows only.
    fn clear_restored_flags(messages: &mut [Value], report: &ImageRestoreReport) {
        if report.restored == 0 {
            return;
        }
        for message in messages {
            if message.get("inline_image_omitted").and_then(Value::as_bool) != Some(true) {
                continue;
            }
            if let Some(parts) = message.get("content").and_then(Value::as_array) {
                if parts.iter().any(|p| {
                    p["text"]
                        .as_str()
                        .is_some_and(is_omitted_image_placeholder_text)
                }) {
                    continue;
                }
                if let Some(obj) = message.as_object_mut() {
                    obj.remove("inline_image_omitted");
                }
            }
        }
    }
    let mut candidates: Vec<Candidate> = Vec::new();
    let mut report = ImageRestoreReport::default();
    for (message_index, message) in messages.iter().enumerate() {
        let Some(parts) = message.get("content").and_then(Value::as_array) else {
            continue;
        };
        let mut last_path: Option<String> = None;
        for (part_index, part) in parts.iter().enumerate() {
            let Some(text) = part.get("text").and_then(Value::as_str) else {
                continue;
            };
            if let Some(path) = image_source_path_in_text(text) {
                last_path = Some(path);
            }
            if is_omitted_image_placeholder_text(text) {
                report.placeholders = report.placeholders.saturating_add(1);
                // 预算淘汰留下的占位自带 `[image_omitted_path:]`；它只用于
                // 后续轮次重新内联，模型看到的就是这一行占位文本。
                let path = omitted_image_path_in_text(text).or_else(|| last_path.clone());
                candidates.push(Candidate {
                    message_index,
                    part_index,
                    path,
                });
            }
        }
    }

    let (mut inline_count, mut inline_bytes) =
        crate::services::image_context::inline_image_stats(messages);

    if let Some(previous) = previous {
        // 上一轮投影就是已发送前缀的图片视图；逐字恢复其中的每个位置，
        // 不再套用“每路径保留最新版本”或“最新优先”的重新选择，否则同一
        // 路径的旧版本会在下一轮被改成占位符，前缀从那里断开。
        let mut used = vec![false; candidates.len()];
        let mut exact: HashMap<(usize, usize, &str), usize> = HashMap::new();
        for (index, candidate) in candidates.iter().enumerate() {
            exact
                .entry((
                    candidate.message_index,
                    candidate.part_index,
                    candidate.path.as_deref().unwrap_or(""),
                ))
                .or_insert(index);
        }
        let mut matched: Vec<(usize, usize, usize, &SentInlineImage)> = Vec::new();
        let mut unmatched_previous: Vec<&SentInlineImage> = Vec::new();
        for image in previous {
            let key = (image.message_index, image.part_index, image.path.as_str());
            if let Some(&candidate_index) = exact.get(&key) {
                if !used[candidate_index] {
                    used[candidate_index] = true;
                    matched.push((
                        image.message_index,
                        image.part_index,
                        candidate_index,
                        image,
                    ));
                    continue;
                }
            }
            unmatched_previous.push(image);
        }
        // 历史重建可能插入/重排工具结果，导致消息下标整体位移。退回到同源
        // 路径且唯一的位置匹配，仍只恢复上一轮投影中的位置，绝不复活旧占位。
        // A path is not a version identifier. Never guess which same-path
        // frame a moved slot represents when there is more than one choice.
        let mut unique = HashMap::new();
        for (idx, slot) in candidates.iter().enumerate().filter(|(i, _)| !used[*i]) {
            if let Some(path) = slot.path.as_deref() {
                unique
                    .entry(path)
                    .and_modify(|v| *v = None)
                    .or_insert(Some(idx));
            }
        }
        let mut counts = HashMap::new();
        for img in &unmatched_previous {
            *counts.entry(img.path.as_str()).or_insert(0usize) += 1;
        }
        for image in unmatched_previous {
            if image.path.is_empty() || counts.get(image.path.as_str()) != Some(&1) {
                continue;
            }
            let Some(Some(&candidate_index)) = unique.get(image.path.as_str()).map(Option::as_ref)
            else {
                continue;
            };
            used[candidate_index] = true;
            matched.push((
                image.message_index,
                image.part_index,
                candidate_index,
                image,
            ));
        }
        matched.sort_by_key(|(message_index, part_index, _, _)| (*message_index, *part_index));

        for (_, _, candidate_index, previous_image) in matched {
            let candidate = &candidates[candidate_index];
            if inline_count >= policy.max_images {
                report.skipped_by_budget = report.skipped_by_budget.saturating_add(1);
                continue;
            }
            let original_path = if previous_image.path.is_empty() {
                ""
            } else {
                previous_image.path.as_str()
            };
            let snapshot_path = previous_image.snapshot_path.as_deref();
            let mut load_paths: Vec<&str> = Vec::new();
            if let Some(path) = snapshot_path.filter(|path| !path.is_empty()) {
                load_paths.push(path);
            }
            if !original_path.is_empty() && snapshot_path != Some(original_path) {
                load_paths.push(original_path);
            }
            let mut data_url = None;
            let mut loaded_any = false;
            let mut content_changed = false;
            for load_path in load_paths {
                let Some(loaded) = load_image_data_url_for_path(load_path).await else {
                    continue;
                };
                loaded_any = true;
                if inline_image_content_sha256(&loaded) != previous_image.content_sha256 {
                    content_changed = true;
                    continue;
                }
                data_url = Some(loaded);
                break;
            }
            let Some(data_url) = data_url else {
                if content_changed {
                    report.skipped_content_changed =
                        report.skipped_content_changed.saturating_add(1);
                } else if !loaded_any {
                    report.skipped_missing = report.skipped_missing.saturating_add(1);
                }
                continue;
            };
            let data_url_len = data_url.len();
            if inline_bytes.saturating_add(data_url_len) > policy.max_total_bytes {
                report.skipped_by_budget = report.skipped_by_budget.saturating_add(1);
                continue;
            }
            let replaced = messages
                .get_mut(candidate.message_index)
                .and_then(|message| message.get_mut("content"))
                .and_then(Value::as_array_mut)
                .and_then(|parts| parts.get_mut(candidate.part_index))
                .map(|part| {
                    *part = serde_json::json!({
                        "type": "image_url",
                        "image_url": { "url": data_url }
                    });
                })
                .is_some();
            if replaced {
                inline_count = inline_count.saturating_add(1);
                inline_bytes = inline_bytes.saturating_add(data_url_len);
                report.restored = report.restored.saturating_add(1);
                report.restored_bytes = report.restored_bytes.saturating_add(data_url_len);
            }
        }
        clear_restored_flags(messages, &report);
        return report;
    }

    // 旧会话兼容路径：没有上一轮投影时，才按“最新优先”恢复带路径的占位。
    let mut per_path: HashMap<String, usize> = HashMap::new();
    let keep_versions = policy.max_versions_per_path.max(1);
    for candidate in candidates.into_iter().rev() {
        let Some(path) = candidate.path else {
            report.skipped_missing = report.skipped_missing.saturating_add(1);
            continue;
        };
        let seen = per_path.entry(path.clone()).or_insert(0);
        if *seen >= keep_versions {
            report.skipped_by_path_limit = report.skipped_by_path_limit.saturating_add(1);
            continue;
        }
        if inline_count >= policy.max_images {
            report.skipped_by_budget = report.skipped_by_budget.saturating_add(1);
            continue;
        }
        let Some(data_url) = load_image_data_url_for_path(&path).await else {
            report.skipped_missing = report.skipped_missing.saturating_add(1);
            continue;
        };
        let data_url_len = data_url.len();
        if inline_bytes.saturating_add(data_url_len) > policy.max_total_bytes {
            report.skipped_by_budget = report.skipped_by_budget.saturating_add(1);
            continue;
        }
        let replaced = messages
            .get_mut(candidate.message_index)
            .and_then(|message| message.get_mut("content"))
            .and_then(Value::as_array_mut)
            .and_then(|parts| parts.get_mut(candidate.part_index))
            .map(|part| {
                *part = serde_json::json!({
                    "type": "image_url",
                    "image_url": { "url": data_url }
                });
            })
            .is_some();
        if replaced {
            *seen += 1;
            inline_count = inline_count.saturating_add(1);
            inline_bytes = inline_bytes.saturating_add(data_url_len);
            report.restored = report.restored.saturating_add(1);
            report.restored_bytes = report.restored_bytes.saturating_add(data_url_len);
        }
    }
    clear_restored_flags(messages, &report);
    report
}

/// 显式 crop/scale 的细节视图上限，对齐 codex `ORIGINAL_DETAIL`（6000 长边 /
/// 10000 个 32px patch）：细节请求不套默认视图的重采样，只做兜底。
const IMAGE_VIEW_MAX_DIMENSION: u32 = 6000;
const IMAGE_VIEW_MAX_PATCHES: u32 = 10_000;
/// 单张入模视图的字节保护（codex 无此限制，因为它走附件上传而非内联）。
const IMAGE_VIEW_MAX_ENCODED_BYTES: usize = 1024 * 1024;
/// 显式 crop/scale 的细节视图允许更大，避免把用户主动要看的细节压糊。
const IMAGE_VIEW_DETAIL_MAX_ENCODED_BYTES: usize = 4 * 1024 * 1024;
const IMAGE_VIEW_MAX_SCALE: f64 = 16.0;
const IMAGE_VIEW_EDGE_SAMPLE_WIDTH: u32 = 480;
const IMAGE_VIEW_EDGE_THRESHOLD: u8 = 6;
const IMAGE_VIEW_BACKGROUND_TOLERANCE: u8 = 24;
const IMAGE_VIEW_CORNER_PATCH: u32 = 8;
/// codex 高细节口径（`PromptImageMode::HIGH_DETAIL`）：最长边 ≤2048 且
/// ≤2500 个 32px patch。1080p 截图（60×34=2040 patch）与常见照片都落在上限
/// 内，不重采样；4K 及更大的图才缩放，单图约 2.3–2.5k patch。
const MODEL_VIEW_MAX_DIMENSION: u32 = 2048;
const MODEL_VIEW_MAX_PATCHES: u32 = 2500;
const MODEL_VIEW_PATCH_SIZE: u32 = 32;

/// codex `prompt_image_dimensions_fit`：边长与 patch 数都要在上限内。
fn view_fits_limits(width: u32, height: u32, max_dimension: u32, max_patches: u32) -> bool {
    let patches_wide = width.div_ceil(MODEL_VIEW_PATCH_SIZE);
    let patches_high = height.div_ceil(MODEL_VIEW_PATCH_SIZE);
    width <= max_dimension
        && height <= max_dimension
        && u64::from(patches_wide) * u64::from(patches_high) <= u64::from(max_patches)
}

/// 与 codex `prompt_image_output_dimensions_for_limits` 同算法：先按最长边
/// 缩到上限，再按 patch 预算按面积缩，并按 patch 网格向下取整对齐。上限内
/// 返回 None（沿用原图，不做任何重采样）。
fn view_size_with_limits(
    width: u32,
    height: u32,
    max_dimension: u32,
    max_patches: u32,
) -> Option<(u32, u32)> {
    let width = width.max(1);
    let height = height.max(1);
    if view_fits_limits(width, height, max_dimension, max_patches) {
        return None;
    }
    let dimension_scale = (f64::from(max_dimension) / f64::from(width.max(height))).min(1.0);
    let width = ((f64::from(width) * dimension_scale).round() as u32).max(1);
    let height = ((f64::from(height) * dimension_scale).round() as u32).max(1);
    if view_fits_limits(width, height, max_dimension, max_patches) {
        return Some((width, height));
    }
    let patch_size = f64::from(MODEL_VIEW_PATCH_SIZE);
    let width_f64 = f64::from(width);
    let height_f64 = f64::from(height);
    let mut scale =
        (patch_size * patch_size * f64::from(max_patches) / width_f64 / height_f64).sqrt();
    let patches_wide = width_f64 * scale / patch_size;
    let patches_high = height_f64 * scale / patch_size;
    scale *= (patches_wide.floor() / patches_wide).min(patches_high.floor() / patches_high);
    let scaled_width = ((width_f64 * scale).floor() as u32).max(1);
    let scaled_height = ((height_f64 * scale).floor() as u32).max(1);
    (scaled_width < width || scaled_height < height).then_some((scaled_width, scaled_height))
}

pub(crate) fn model_view_size(width: u32, height: u32) -> Option<(u32, u32)> {
    view_size_with_limits(
        width,
        height,
        MODEL_VIEW_MAX_DIMENSION,
        MODEL_VIEW_MAX_PATCHES,
    )
}

fn image_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()
}

/// 读图工具的裁切区域，单位是源图像素。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageCrop {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl ImageCrop {
    fn parse_values(raw: &str, error_key: &str) -> Result<[u32; 4]> {
        let invalid = || anyhow!(crate::i18n::t(error_key));
        let parts: Vec<&str> = raw.split(',').map(str::trim).collect();
        if parts.len() != 4 {
            return Err(invalid());
        }
        let mut values = [0_u32; 4];
        for (slot, part) in values.iter_mut().zip(parts) {
            *slot = part.parse::<u32>().map_err(|_| invalid())?;
        }
        Ok(values)
    }

    pub fn parse(raw: &str) -> Result<Self> {
        let values = Self::parse_values(raw, "tool.read_image.invalid_crop")?;
        let crop = Self {
            x: values[0],
            y: values[1],
            width: values[2],
            height: values[3],
        };
        if crop.width == 0 || crop.height == 0 {
            return Err(anyhow!(crate::i18n::prompt_t(
                "tool.read_image.invalid_crop"
            )));
        }
        Ok(crop)
    }

    pub fn parse_xyxy(raw: &str) -> Result<Self> {
        let invalid = || anyhow!(crate::i18n::prompt_t("tool.read_image.invalid_crop_xyxy"));
        let values = Self::parse_values(raw, "tool.read_image.invalid_crop_xyxy")?;
        let width = values[2].checked_sub(values[0]).ok_or_else(invalid)?;
        let height = values[3].checked_sub(values[1]).ok_or_else(invalid)?;
        if width == 0 || height == 0 {
            return Err(invalid());
        }
        Ok(Self {
            x: values[0],
            y: values[1],
            width,
            height,
        })
    }

    /// 把裁切区裁到图片边界内。越界是常见的坐标误差（模型把宽高当成了
    /// 右下角、或按缩略图尺寸估算），不该整次读图失败：能裁就裁到边界，
    /// 并在结果里说明实际裁到了哪里。起点就落在图外时返回 None。
    pub fn clamp_to(self, width: u32, height: u32) -> Option<(Self, bool)> {
        if width == 0 || height == 0 || self.x >= width || self.y >= height {
            return None;
        }
        let x2 = self.x.saturating_add(self.width).min(width);
        let y2 = self.y.saturating_add(self.height).min(height);
        let clamped = Self {
            x: self.x,
            y: self.y,
            width: x2.saturating_sub(self.x),
            height: y2.saturating_sub(self.y),
        };
        (clamped.width > 0 && clamped.height > 0).then_some((clamped, clamped != self))
    }
}

/// 区域数值检查：替代「裁切→存图→肉眼看」的纯数值证据，随结果文本持久留存。
#[derive(Debug, Clone, Serialize, serde::Deserialize)]
pub struct ImageViewStats {
    pub width: u32,
    pub height: u32,
    pub mean_luma: f64,
    pub background_rgb: [u8; 3],
    pub non_background_ratio: f64,
    pub edge_ratio: f64,
}

pub struct ImageView {
    pub attachment: Option<AttachmentPayload>,
    pub stats: Option<ImageViewStats>,
    pub source_width: u32,
    pub source_height: u32,
    pub view_width: u32,
    pub view_height: u32,
    /// 实际生效的裁切区（越界时已收敛到图片边界）。
    pub crop: Option<ImageCrop>,
    /// 调用方请求的裁切区，仅在发生收敛时与 `crop` 不同。
    pub crop_requested: Option<ImageCrop>,
    pub crop_clamped: bool,
}

struct RenderedImageView {
    encoded: Option<(Vec<u8>, &'static str, &'static str)>,
    stats: Option<ImageViewStats>,
    source_width: u32,
    source_height: u32,
    view_width: u32,
    view_height: u32,
    view_changed: bool,
    crop: Option<ImageCrop>,
    crop_requested: Option<ImageCrop>,
    crop_clamped: bool,
}

/// 读图工具的裁切/缩放/统计：派生图落盘为工作区附件，统计在缩放前的裁切
/// 区域上计算（缩放不改变亮度与占比语义）。stats_only 不解码输出像素。
pub async fn derive_image_view(
    workspace: &WorkspaceManager,
    workspace_id: &str,
    source_path: &Path,
    crop: Option<ImageCrop>,
    scale: Option<f64>,
    want_stats: bool,
    stats_only: bool,
) -> Result<ImageView> {
    if let Some(scale) = scale {
        if !scale.is_finite() || scale <= 0.0 || scale > IMAGE_VIEW_MAX_SCALE {
            return Err(anyhow!(crate::i18n::prompt_t(
                "tool.read_image.invalid_scale"
            )));
        }
    }
    let bytes = fs::read(source_path).await?;
    let filename = source_path
        .file_name()
        .and_then(|value| value.to_str())
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "image".to_string());
    let source_mime = detect_supported_image_content_type(source_path, &bytes);
    let rendered = blocking::run_cpu("read_image_view", move || {
        render_image_view(&bytes, crop, scale, want_stats, stats_only)
    })
    .await?;
    let attachment = if stats_only {
        None
    } else if rendered.view_changed {
        let (encoded, mime, extension) = rendered
            .encoded
            .ok_or_else(|| anyhow!("image view encoding missing"))?;
        let derived_root = persist_derived_root(workspace, workspace_id, &filename).await?;
        let output_path = derived_root.join(format!("view.{extension}"));
        fs::write(&output_path, &encoded).await?;
        let stem = Path::new(&filename)
            .file_stem()
            .and_then(|value| value.to_str())
            .unwrap_or("image");
        Some(AttachmentPayload {
            name: Some(format!("{stem}_view.{extension}")),
            content: None,
            content_type: Some(mime.to_string()),
            public_path: Some(workspace.display_path(workspace_id, &output_path)),
        })
    } else {
        let mime = source_mime
            .ok_or_else(|| anyhow!(crate::i18n::prompt_t("tool.read_image.not_image")))?;
        Some(AttachmentPayload {
            name: Some(filename),
            content: None,
            content_type: Some(mime),
            public_path: Some(workspace.display_path(workspace_id, source_path)),
        })
    };
    Ok(ImageView {
        attachment,
        stats: rendered.stats,
        source_width: rendered.source_width,
        source_height: rendered.source_height,
        view_width: rendered.view_width,
        view_height: rendered.view_height,
        crop: rendered.crop,
        crop_requested: rendered.crop_requested,
        crop_clamped: rendered.crop_clamped,
    })
}

/// 并排对比视图：左 = 主图，右 = 对照图。两半各自等比缩进 1000x1000 的画框，
/// 画布最宽 2008、最高 1000，天然落在 codex 高细节上限（2048 / 2500 patch）内，
/// 所以模型拿到的仍是原始细节级别的对比，而不是两张缩略图。
pub struct ImagePairView {
    pub attachment: AttachmentPayload,
    pub left: MediaViewDims,
    pub right: MediaViewDims,
    pub width: u32,
    pub height: u32,
}

/// 并排对比的画框：半幅 1000px，中间 8px 白色分隔。
const IMAGE_PAIR_PANE: u32 = 1000;
const IMAGE_PAIR_GAP: u32 = 8;

pub async fn derive_image_pair_view(
    workspace: &WorkspaceManager,
    workspace_id: &str,
    left_path: &Path,
    right_path: &Path,
) -> Result<ImagePairView> {
    let left_bytes = fs::read(left_path).await?;
    let right_bytes = fs::read(right_path).await?;
    let rendered = blocking::run_cpu("read_image_pair_view", move || {
        render_image_pair(&left_bytes, &right_bytes)
    })
    .await?;
    let left_stem = image_file_stem(left_path);
    let right_stem = image_file_stem(right_path);
    let filename = format!("{}__vs__{}", left_stem, right_stem);
    let derived_root = persist_derived_root(workspace, workspace_id, &filename).await?;
    let output_path = derived_root.join("pair.jpg");
    fs::write(&output_path, &rendered.bytes).await?;
    Ok(ImagePairView {
        attachment: AttachmentPayload {
            name: Some(format!("{}_pair.jpg", filename)),
            content: None,
            content_type: Some("image/jpeg".to_string()),
            public_path: Some(workspace.display_path(workspace_id, &output_path)),
        },
        left: rendered.left,
        right: rendered.right,
        width: rendered.width,
        height: rendered.height,
    })
}

fn image_file_stem(path: &Path) -> String {
    path.file_stem()
        .and_then(|value| value.to_str())
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "image".to_string())
}

struct RenderedImagePair {
    bytes: Vec<u8>,
    left: MediaViewDims,
    right: MediaViewDims,
    width: u32,
    height: u32,
}

fn fit_into_pane(image: &DynamicImage, pane: u32) -> DynamicImage {
    let (width, height) = (image.width().max(1), image.height().max(1));
    if width <= pane && height <= pane {
        return image.clone();
    }
    let scale = (f64::from(pane) / f64::from(width.max(height))).min(1.0);
    let target_width = ((f64::from(width) * scale).round() as u32).max(1);
    let target_height = ((f64::from(height) * scale).round() as u32).max(1);
    image.resize_exact(
        target_width,
        target_height,
        image::imageops::FilterType::Lanczos3,
    )
}

fn render_image_pair(left_bytes: &[u8], right_bytes: &[u8]) -> Result<RenderedImagePair> {
    let left_image = image::load_from_memory(left_bytes)
        .map_err(|_| anyhow!(crate::i18n::prompt_t("tool.read_image.not_image")))?;
    let right_image = image::load_from_memory(right_bytes)
        .map_err(|_| anyhow!(crate::i18n::prompt_t("tool.read_image.not_image")))?;
    let left_source = (left_image.width(), left_image.height());
    let right_source = (right_image.width(), right_image.height());
    let left_fit = rgb_on_white(&fit_into_pane(&left_image, IMAGE_PAIR_PANE));
    let right_fit = rgb_on_white(&fit_into_pane(&right_image, IMAGE_PAIR_PANE));
    let height = left_fit.height().max(right_fit.height()).max(1);
    let width = left_fit.width() + IMAGE_PAIR_GAP + right_fit.width();
    let mut canvas = image::RgbImage::from_pixel(width, height, image::Rgb([255, 255, 255]));
    image::imageops::overlay(&mut canvas, &left_fit, 0, 0);
    image::imageops::overlay(
        &mut canvas,
        &right_fit,
        i64::from(left_fit.width() + IMAGE_PAIR_GAP),
        0,
    );
    let canvas = DynamicImage::ImageRgb8(canvas);
    let (bytes, _, _) =
        encode_image_view_with_preference(&canvas, true, IMAGE_VIEW_MAX_ENCODED_BYTES)?;
    Ok(RenderedImagePair {
        bytes,
        left: MediaViewDims {
            source_width: left_source.0,
            source_height: left_source.1,
            width: left_fit.width(),
            height: left_fit.height(),
        },
        right: MediaViewDims {
            source_width: right_source.0,
            source_height: right_source.1,
            width: right_fit.width(),
            height: right_fit.height(),
        },
        width,
        height,
    })
}

/// 两张图的差异度量。数值留成文本，图片被上下文省略后模型仍能引用结论。
#[derive(Debug, Clone, Serialize)]
pub struct ImageDiffMetrics {
    pub left_width: u32,
    pub left_height: u32,
    pub right_width: u32,
    pub right_height: u32,
    pub compared_width: u32,
    pub compared_height: u32,
    /// 两张图尺寸不同时，右图被缩放到左图尺寸后再比较。
    pub right_resized: bool,
    /// 结构相似度（0–1，1 表示完全一致）。8×8 窗口、均匀权重的近似实现。
    pub ssim: f64,
    /// 逐像素平均绝对差（0–255，三个通道取平均）。
    pub mean_abs_diff: f64,
    /// 单通道绝对差的最大值。
    pub max_abs_diff: u32,
    /// 超过 `change_threshold` 的像素占比（0–1）。
    pub changed_ratio: f64,
    pub change_threshold: u32,
}

pub struct ImageDiffView {
    pub attachment: AttachmentPayload,
    pub metrics: ImageDiffMetrics,
}

/// 差异阈值：低于它的差值多是重编码噪点与抗锯齿，不该算“改过”。
const IMAGE_DIFF_THRESHOLD: u32 = 16;
/// 三联图每一联的最宽边。三联合计 ≤ 1936，落在模型高细节上限内。
const IMAGE_DIFF_PANE: u32 = 640;
const IMAGE_DIFF_GAP: u32 = 8;

/// 帧间/版本间对比：左图 | 差异热力图 | 右图，一次同时给出“哪里变了”
/// 和“变了多少”，比来回肉眼比对十几轮可靠得多。
pub async fn derive_image_diff_view(
    workspace: &WorkspaceManager,
    workspace_id: &str,
    left_path: &Path,
    right_path: &Path,
) -> Result<ImageDiffView> {
    let left_bytes = fs::read(left_path).await?;
    let right_bytes = fs::read(right_path).await?;
    let rendered = blocking::run_cpu("read_image_diff_view", move || {
        render_image_diff(&left_bytes, &right_bytes)
    })
    .await?;
    let filename = format!(
        "{}__diff__{}",
        image_file_stem(left_path),
        image_file_stem(right_path)
    );
    let derived_root = persist_derived_root(workspace, workspace_id, &filename).await?;
    let output_path = derived_root.join("diff.jpg");
    fs::write(&output_path, &rendered.bytes).await?;
    Ok(ImageDiffView {
        attachment: AttachmentPayload {
            name: Some(format!("{filename}_diff.jpg")),
            content: None,
            content_type: Some("image/jpeg".to_string()),
            public_path: Some(workspace.display_path(workspace_id, &output_path)),
        },
        metrics: rendered.metrics,
    })
}

struct RenderedImageDiff {
    bytes: Vec<u8>,
    metrics: ImageDiffMetrics,
}

fn render_image_diff(left_bytes: &[u8], right_bytes: &[u8]) -> Result<RenderedImageDiff> {
    let left = image::load_from_memory(left_bytes)
        .map_err(|_| anyhow!(crate::i18n::prompt_t("tool.read_image.not_image")))?;
    let right = image::load_from_memory(right_bytes)
        .map_err(|_| anyhow!(crate::i18n::prompt_t("tool.read_image.not_image")))?;
    let (left_width, left_height) = (left.width().max(1), left.height().max(1));
    let (right_width, right_height) = (right.width().max(1), right.height().max(1));
    let right_resized = (left_width, left_height) != (right_width, right_height);
    let right_compared = if right_resized {
        image::DynamicImage::ImageRgb8(rgb_on_white(&right)).resize_exact(
            left_width,
            left_height,
            image::imageops::FilterType::Triangle,
        )
    } else {
        right.clone()
    };
    let left_rgb = rgb_on_white(&left);
    let right_rgb = rgb_on_white(&right_compared);

    let pixel_count = u64::from(left_width) * u64::from(left_height);
    let mut mean_abs = 0.0_f64;
    let mut max_abs = 0_u32;
    let mut changed = 0_u64;
    let mut heatmap = image::RgbaImage::new(left_width, left_height);
    for (index, (left_pixel, right_pixel)) in left_rgb.pixels().zip(right_rgb.pixels()).enumerate()
    {
        let mut channel_peak = 0_u32;
        let mut channel_sum = 0_u32;
        for channel in 0..3 {
            let difference =
                u32::from(left_pixel[channel]).abs_diff(u32::from(right_pixel[channel]));
            channel_sum += difference;
            channel_peak = channel_peak.max(difference);
        }
        mean_abs += f64::from(channel_sum) / 3.0;
        max_abs = max_abs.max(channel_peak);
        if channel_peak > IMAGE_DIFF_THRESHOLD {
            changed += 1;
        }
        // 暗底保留原图结构，差异越大越红：改在哪里、改了多少一眼可见。
        let luma = (0.299 * f64::from(left_pixel[0])
            + 0.587 * f64::from(left_pixel[1])
            + 0.114 * f64::from(left_pixel[2]))
            * 0.50
            + 40.0;
        let red = (luma + f64::from(channel_peak) * 4.0).min(255.0) as u8;
        let x = (index as u32) % left_width;
        let y = (index as u32) / left_width;
        heatmap.put_pixel(x, y, image::Rgba([red, luma as u8, luma as u8, 255]));
    }
    let metrics = ImageDiffMetrics {
        left_width,
        left_height,
        right_width,
        right_height,
        compared_width: left_width,
        compared_height: left_height,
        right_resized,
        ssim: (ssim_score(&left, &right_compared) * 10_000.0).round() / 10_000.0,
        mean_abs_diff: ((mean_abs / pixel_count.max(1) as f64) * 100.0).round() / 100.0,
        max_abs_diff: max_abs,
        changed_ratio: ((changed as f64 / pixel_count.max(1) as f64) * 10_000.0).round() / 10_000.0,
        change_threshold: IMAGE_DIFF_THRESHOLD,
    };

    let left_panel = rgb_on_white(&fit_into_pane(&left, IMAGE_DIFF_PANE));
    let right_panel = rgb_on_white(&fit_into_pane(&right, IMAGE_DIFF_PANE));
    let heat_panel = rgb_on_white(&fit_into_pane(
        &DynamicImage::ImageRgba8(heatmap),
        IMAGE_DIFF_PANE,
    ));
    let height = left_panel
        .height()
        .max(right_panel.height())
        .max(heat_panel.height())
        .max(1);
    let width = left_panel.width()
        + IMAGE_DIFF_GAP
        + heat_panel.width()
        + IMAGE_DIFF_GAP
        + right_panel.width();
    let mut canvas = image::RgbImage::from_pixel(width, height, image::Rgb([255, 255, 255]));
    image::imageops::overlay(&mut canvas, &left_panel, 0, 0);
    image::imageops::overlay(
        &mut canvas,
        &heat_panel,
        i64::from(left_panel.width() + IMAGE_DIFF_GAP),
        0,
    );
    image::imageops::overlay(
        &mut canvas,
        &right_panel,
        i64::from(left_panel.width() + IMAGE_DIFF_GAP + heat_panel.width() + IMAGE_DIFF_GAP),
        0,
    );
    let (bytes, _, _) = encode_image_view_with_preference(
        &DynamicImage::ImageRgb8(canvas),
        true,
        IMAGE_VIEW_MAX_ENCODED_BYTES,
    )?;
    Ok(RenderedImageDiff { bytes, metrics })
}

/// 灰度 SSIM 的近似实现：8×8 均匀窗口，窗口间不重叠。
/// 只用于“这版比上版好了多少”的相对判断，不追求与论文实现逐位一致。
fn ssim_score(left: &DynamicImage, right: &DynamicImage) -> f64 {
    const WINDOW: u32 = 8;
    let left_gray = left.to_luma8();
    let right_gray = right.to_luma8();
    let (width, height) = (
        left_gray.width().min(right_gray.width()),
        left_gray.height().min(right_gray.height()),
    );
    if width == 0 || height == 0 {
        return 1.0;
    }
    let c1 = (0.01_f64 * 255.0).powi(2);
    let c2 = (0.03_f64 * 255.0).powi(2);
    let mut total = 0.0_f64;
    let mut windows = 0_u32;
    let mut y = 0;
    while y < height {
        let mut x = 0;
        while x < width {
            let w = (width - x).min(WINDOW);
            let h = (height - y).min(WINDOW);
            let count = f64::from(w * h);
            let mut sum_left = 0.0_f64;
            let mut sum_right = 0.0_f64;
            for dy in 0..h {
                for dx in 0..w {
                    sum_left += f64::from(left_gray.get_pixel(x + dx, y + dy)[0]);
                    sum_right += f64::from(right_gray.get_pixel(x + dx, y + dy)[0]);
                }
            }
            let mean_left = sum_left / count;
            let mean_right = sum_right / count;
            let mut var_left = 0.0_f64;
            let mut var_right = 0.0_f64;
            let mut covariance = 0.0_f64;
            for dy in 0..h {
                for dx in 0..w {
                    let a = f64::from(left_gray.get_pixel(x + dx, y + dy)[0]) - mean_left;
                    let b = f64::from(right_gray.get_pixel(x + dx, y + dy)[0]) - mean_right;
                    var_left += a * a;
                    var_right += b * b;
                    covariance += a * b;
                }
            }
            var_left /= count;
            var_right /= count;
            covariance /= count;
            let numerator = (2.0 * mean_left * mean_right + c1) * (2.0 * covariance + c2);
            let denominator = (mean_left * mean_left + mean_right * mean_right + c1)
                * (var_left + var_right + c2);
            if denominator != 0.0 {
                total += numerator / denominator;
                windows += 1;
            }
            x += WINDOW;
        }
        y += WINDOW;
    }
    if windows == 0 {
        1.0
    } else {
        total / f64::from(windows)
    }
}

fn render_image_view(
    bytes: &[u8],
    crop: Option<ImageCrop>,
    scale: Option<f64>,
    want_stats: bool,
    stats_only: bool,
) -> Result<RenderedImageView> {
    let image = image::load_from_memory(bytes)
        .map_err(|_| anyhow!(crate::i18n::prompt_t("tool.read_image.not_image")))?;
    let (source_width, source_height) = (image.width(), image.height());
    let mut applied_crop = None;
    let mut crop_clamped = false;
    let cropped = match crop {
        Some(requested) => {
            let Some((effective, clamped)) = requested.clamp_to(source_width, source_height) else {
                // 起点就在图外：这不是“边界误差”，是真的指错了地方，必须
                // 报错并把合法范围一起给出来，模型才能立刻改对。
                return Err(anyhow!(crate::i18n::t_with_params(
                    "tool.read_image.crop_out_of_bounds",
                    &std::collections::HashMap::from([
                        ("width".to_string(), source_width.to_string()),
                        ("height".to_string(), source_height.to_string()),
                        ("x".to_string(), requested.x.to_string()),
                        ("y".to_string(), requested.y.to_string()),
                        ("crop_width".to_string(), requested.width.to_string()),
                        ("crop_height".to_string(), requested.height.to_string()),
                        (
                            "x2".to_string(),
                            requested.x.saturating_add(requested.width).to_string(),
                        ),
                        (
                            "y2".to_string(),
                            requested.y.saturating_add(requested.height).to_string(),
                        ),
                    ]),
                )));
            };
            applied_crop = Some(effective);
            crop_clamped = clamped;
            image.crop_imm(effective.x, effective.y, effective.width, effective.height)
        }
        None => image,
    };
    let stats = want_stats.then(|| compute_image_view_stats(&cropped));
    let prefer_jpeg = matches!(image::guess_format(bytes), Ok(ImageFormat::Jpeg));
    let effective_scale = scale.unwrap_or(1.0);
    let explicit_detail = crop.is_some() || (effective_scale - 1.0).abs() > f64::EPSILON;
    let mut resized = false;
    let scaled = if (effective_scale - 1.0).abs() > f64::EPSILON {
        let width = (f64::from(cropped.width()) * effective_scale)
            .round()
            .max(1.0) as u32;
        let height = (f64::from(cropped.height()) * effective_scale)
            .round()
            .max(1.0) as u32;
        if width > IMAGE_VIEW_MAX_DIMENSION || height > IMAGE_VIEW_MAX_DIMENSION {
            let max_scale = (f64::from(IMAGE_VIEW_MAX_DIMENSION) / f64::from(cropped.width()))
                .min(f64::from(IMAGE_VIEW_MAX_DIMENSION) / f64::from(cropped.height()));
            return Err(anyhow!(crate::i18n::t_with_params(
                "tool.read_image.scale_too_large",
                &std::collections::HashMap::from([(
                    "max_scale".to_string(),
                    format!("{max_scale:.2}"),
                )]),
            )));
        }
        resized = true;
        cropped.resize_exact(width, height, image::imageops::FilterType::Lanczos3)
    } else if crop.is_some() {
        // 裁切是细节请求：对齐 codex `ORIGINAL_DETAIL`（6000 长边 / 10000 patch）。
        match view_size_with_limits(
            cropped.width(),
            cropped.height(),
            IMAGE_VIEW_MAX_DIMENSION,
            IMAGE_VIEW_MAX_PATCHES,
        ) {
            Some((width, height)) => {
                resized = true;
                cropped.resize_exact(width, height, image::imageops::FilterType::Lanczos3)
            }
            None => cropped,
        }
    } else {
        // 默认视图（如仅 stats）：按 codex 高细节上限压缩，控制常驻成本。
        match model_view_size(cropped.width(), cropped.height()) {
            Some((width, height)) => {
                resized = true;
                cropped.resize_exact(width, height, image::imageops::FilterType::Lanczos3)
            }
            None => cropped,
        }
    };
    let view_changed = explicit_detail || resized;
    let encoded = if stats_only || !view_changed {
        None
    } else {
        Some(encode_image_view_with_preference(
            &scaled,
            prefer_jpeg,
            IMAGE_VIEW_DETAIL_MAX_ENCODED_BYTES,
        )?)
    };
    Ok(RenderedImageView {
        encoded,
        stats,
        source_width,
        source_height,
        view_width: scaled.width(),
        view_height: scaled.height(),
        view_changed,
        crop: applied_crop,
        crop_requested: crop,
        crop_clamped,
    })
}

/// 入模视图的统一漏斗：先按 codex 高细节口径（2048 长边 / 2500 patch）决定
/// 是否需要重采样，再不透明画面统一编码成 JPEG（质量 85，对齐 codex）。
///
/// 与 codex 的唯一有意差异：codex 在上限内直接复用源文件字节（PNG 截图原样
/// 1–2 MB），并把图上传成附件引用；我们只能内联 base64，因此即使不缩放也重
/// 编码一次——分辨率不变，请求体小 5–10 倍。GIF/WebP/BMP/TIFF 保留原字节，
/// 避免动画与多帧语义被静默改变。
pub fn encode_model_ready_image_bytes(bytes: &[u8], mime_hint: &str) -> Result<(Vec<u8>, String)> {
    encode_model_ready_image_bytes_with_hint(bytes, mime_hint, None)
}

/// 与 `encode_model_ready_image_bytes` 相同，但可以传入已经解码好的像素与
/// 尺寸，避免调用方为了判断“要不要重编码”先解码一遍、这里再解码一遍。
pub fn encode_model_ready_image_bytes_with_hint(
    bytes: &[u8],
    mime_hint: &str,
    decoded: Option<(image::DynamicImage, u32, u32)>,
) -> Result<(Vec<u8>, String)> {
    let normalized = mime_hint.trim().to_ascii_lowercase();
    let mime = if normalized.starts_with("image/") {
        normalized
    } else {
        "image/png".to_string()
    };
    // 只有动图保留原字节（重编码会丢帧）；其余静态格式统一走尺寸与编码漏斗。
    if !matches!(
        mime.as_str(),
        "image/png" | "image/jpeg" | "image/webp" | "image/bmp" | "image/tiff"
    ) {
        return Ok((bytes.to_vec(), mime));
    }
    let (image, width, height) = match decoded {
        Some((image, width, height)) => (image, width, height),
        None => {
            let Some((width, height)) = image_dimensions(bytes) else {
                return Ok((bytes.to_vec(), mime));
            };
            let image = image::load_from_memory(bytes)
                .map_err(|_| anyhow!(crate::i18n::prompt_t("tool.read_image.not_image")))?;
            (image, width, height)
        }
    };
    let view = match model_view_size(width, height) {
        Some((target_width, target_height)) => image.resize_exact(
            target_width,
            target_height,
            image::imageops::FilterType::Lanczos3,
        ),
        None => image,
    };
    let prefer_jpeg = true;
    let (encoded, out_mime, _) =
        encode_image_view_with_preference(&view, prefer_jpeg, IMAGE_VIEW_MAX_ENCODED_BYTES)?;
    Ok((encoded, out_mime.to_string()))
}

/// 直接吃内存里的 RGBA 截屏并产出模型可用的 JPEG，避免“先编码 PNG 落盘、
/// 再读盘解码重编码”的双重开销。截图本身不透明，按统一入模尺寸与质量编码。
pub fn encode_model_ready_rgba(
    rgba: Vec<u8>,
    width: u32,
    height: u32,
) -> Result<(Vec<u8>, &'static str)> {
    let image = image::RgbaImage::from_raw(width, height, rgba)
        .ok_or_else(|| anyhow!("Invalid RGBA screenshot dimensions"))?;
    let mut image =
        image::DynamicImage::ImageRgb8(image::DynamicImage::ImageRgba8(image).to_rgb8());
    if let Some((target_width, target_height)) = model_view_size(width, height) {
        image = image.resize_exact(
            target_width,
            target_height,
            image::imageops::FilterType::Lanczos3,
        );
    }
    let (encoded, mime, _) =
        encode_image_view_with_preference(&image, true, IMAGE_VIEW_MAX_ENCODED_BYTES)?;
    Ok((encoded, mime))
}

/// 照片类输入保留 JPEG（体积远小于同尺寸 PNG），其余走 PNG/JPEG 兜底。
fn encode_image_view_with_preference(
    image: &DynamicImage,
    prefer_jpeg: bool,
    max_bytes: usize,
) -> Result<(Vec<u8>, &'static str, &'static str)> {
    // 截屏与 UI 截图基本是不透明画面，JPEG 比 PNG 小一个数量级；带透明通道
    // 的图仍先试 PNG，JPEG 兜底则统一合成到白底。
    if prefer_jpeg && !image.color().has_alpha() {
        if let Some(jpeg) = encode_jpeg_within_budget(image, max_bytes)? {
            return Ok((jpeg, "image/jpeg", "jpg"));
        }
    }
    if let Some(png) = encode_png_within_budget(image, max_bytes)? {
        return Ok((png, "image/png", "png"));
    }
    if let Some(jpeg) = encode_jpeg_within_budget(image, max_bytes)? {
        return Ok((jpeg, "image/jpeg", "jpg"));
    }
    // 质量压到底仍超预算：等比缩小再试，最终还超才报错。
    let mut current = image.clone();
    for _ in 0..3 {
        let width = (current.width() * 3 / 4).max(1);
        let height = (current.height() * 3 / 4).max(1);
        current = current.resize_exact(width, height, image::imageops::FilterType::Lanczos3);
        if let Some(jpeg) = encode_jpeg_within_budget(&current, max_bytes)? {
            return Ok((jpeg, "image/jpeg", "jpg"));
        }
    }
    Err(anyhow!(crate::i18n::prompt_t(
        "tool.read_image.view_too_large"
    )))
}

fn rgb_on_white(image: &DynamicImage) -> image::RgbImage {
    if !image.color().has_alpha() {
        return image.to_rgb8();
    }
    let rgba = image.to_rgba8();
    let mut rgb = image::RgbImage::new(rgba.width(), rgba.height());
    for (source, target) in rgba.pixels().zip(rgb.pixels_mut()) {
        let alpha = u32::from(source[3]);
        for channel in 0..3 {
            let foreground = u32::from(source[channel]);
            target[channel] = ((foreground * alpha + 255 * (255 - alpha) + 127) / 255) as u8;
        }
    }
    rgb
}

fn encode_jpeg_within_budget(image: &DynamicImage, max_bytes: usize) -> Result<Option<Vec<u8>>> {
    use image::ImageEncoder;
    let rgb = rgb_on_white(image);
    // 起始质量对齐 codex（JPEG q85）；超字节保护才逐档降，最后才缩图。
    for quality in [85_u8, 78, 68] {
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, quality)
            .write_image(
                rgb.as_raw(),
                rgb.width(),
                rgb.height(),
                image::ExtendedColorType::Rgb8,
            )
            .map_err(|err| anyhow!("encode image view failed: {err}"))?;
        if jpeg.len() <= max_bytes {
            return Ok(Some(jpeg));
        }
    }
    Ok(None)
}

fn encode_png_within_budget(image: &DynamicImage, max_bytes: usize) -> Result<Option<Vec<u8>>> {
    let mut png = Vec::new();
    image
        .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
        .map_err(|err| anyhow!("encode image view failed: {err}"))?;
    Ok((png.len() <= max_bytes).then_some(png))
}

fn compute_image_view_stats(image: &DynamicImage) -> ImageViewStats {
    let rgb = rgb_on_white(image);
    let (width, height) = rgb.dimensions();
    let pixels = rgb.as_raw();
    let count = u64::from(width) * u64::from(height);
    let mut luma_sum = 0_u64;
    for px in pixels.chunks_exact(3) {
        luma_sum += (u64::from(px[0]) * 77 + u64::from(px[1]) * 150 + u64::from(px[2]) * 29) >> 8;
    }
    let mean_luma = luma_sum as f64 / count.max(1) as f64;

    // 背景估计：四角色块的逐通道中位数，单角有内容时不至于被带偏。
    let patch = IMAGE_VIEW_CORNER_PATCH.min(width).min(height).max(1);
    let mut background = [0_u8; 3];
    for (channel, slot) in background.iter_mut().enumerate() {
        let mut samples: Vec<u8> = Vec::with_capacity((patch * patch * 4) as usize);
        for (x0, y0) in [
            (0, 0),
            (width - patch, 0),
            (0, height - patch),
            (width - patch, height - patch),
        ] {
            for y in y0..y0 + patch {
                for x in x0..x0 + patch {
                    samples.push(pixels[((y * width + x) * 3) as usize + channel]);
                }
            }
        }
        samples.sort_unstable();
        *slot = samples[samples.len() / 2];
    }
    let mut non_background = 0_u64;
    for px in pixels.chunks_exact(3) {
        let diff = px[0]
            .abs_diff(background[0])
            .max(px[1].abs_diff(background[1]))
            .max(px[2].abs_diff(background[2]));
        if diff > IMAGE_VIEW_BACKGROUND_TOLERANCE {
            non_background += 1;
        }
    }

    // 边缘占比在降采样亮度图上算，颗粒噪声被平均掉，与技能的安全区像素
    // 检查同口径；渐变背景靠它而不是颜色差判断。
    let luma = image::imageops::grayscale(&rgb);
    let sample_width = width.min(IMAGE_VIEW_EDGE_SAMPLE_WIDTH).max(1);
    let sample_height =
        ((u64::from(height) * u64::from(sample_width)) / u64::from(width).max(1)).max(1) as u32;
    let small = image::imageops::resize(
        &luma,
        sample_width,
        sample_height,
        image::imageops::FilterType::Triangle,
    );
    let raw = small.as_raw();
    let mut edge_hits = 0_u64;
    let mut edge_total = 0_u64;
    for y in 0..sample_height {
        for x in 0..sample_width {
            let index = (y * sample_width + x) as usize;
            if x + 1 < sample_width {
                edge_total += 1;
                if raw[index].abs_diff(raw[index + 1]) > IMAGE_VIEW_EDGE_THRESHOLD {
                    edge_hits += 1;
                }
            }
            if y + 1 < sample_height {
                edge_total += 1;
                if raw[index].abs_diff(raw[index + sample_width as usize])
                    > IMAGE_VIEW_EDGE_THRESHOLD
                {
                    edge_hits += 1;
                }
            }
        }
    }
    let round = |value: f64, places: f64| (value * places).round() / places;
    ImageViewStats {
        width,
        height,
        mean_luma: round(mean_luma, 10.0),
        background_rgb: background,
        non_background_ratio: round(non_background as f64 / count.max(1) as f64, 10_000.0),
        edge_ratio: round(edge_hits as f64 / edge_total.max(1) as f64, 10_000.0),
    }
}

#[cfg(all(test, feature = "desktop-control", any(windows, target_os = "linux")))]
mod live_cache_tests;
#[cfg(test)]
mod tests {
    use super::{
        compose_contact_sheet, contact_sheet_frame_rate, describe_frame_sizes,
        detect_media_kind_from_path, effective_frame_rate, extract_video_frames,
        extract_workspace_id_from_public_path, fit_thumbnail, gif_step_for_frame_rate,
        list_frame_paths, load_contact_sheet_frames, load_image_data_url_for_path,
        normalize_filename, normalize_requested_frame_rate, normalize_requested_frame_step,
        probe_media, ImageViewCache, ImageViewKey, DEFAULT_VIDEO_FRAME_RATE,
        IMAGE_VIEW_CACHE_BYTES, IMAGE_VIEW_CACHE_VERSION, MAX_CONTACT_SHEET_FRAMES,
        MAX_GIF_FRAME_STEP, MAX_VIDEO_FRAMES,
    };
    use std::path::Path;
    use std::sync::Arc;

    fn cache_key(path: &str) -> ImageViewKey {
        ImageViewKey {
            path: path.to_string(),
            len: 1,
            modified_nanos: 0,
            version: IMAGE_VIEW_CACHE_VERSION,
        }
    }

    #[test]
    fn contact_sheet_layout_is_row_major_and_bounded_to_four_columns() {
        let frames = (0..8)
            .map(|index| {
                (
                    index * 3,
                    image::RgbaImage::from_pixel(
                        32,
                        20,
                        image::Rgba([(index * 10) as u8, 0, 0, 255]),
                    ),
                )
            })
            .collect();
        let (canvas, layout) = compose_contact_sheet(frames).expect("sheet");
        assert_eq!(layout.columns, 4);
        assert_eq!(layout.rows, 2);
        assert_eq!(layout.frame_indices, vec![0, 3, 6, 9, 12, 15, 18, 21]);
        // 帧是 32×20（8:5），格子高按宽高比算成 240；4 列 + 5 个 4px 间隔、2 行 + 3 个间隔。
        assert_eq!((layout.cell_width, layout.cell_height), (384, 240));
        assert_eq!(canvas.dimensions(), (1556, 492));
    }

    /// 视频帧通常是 16:9，直接拉成 320×200 会横向压扁；格子内只等比缩放。
    #[test]
    fn video_contact_sheet_keeps_aspect_ratio_inside_fixed_cells() {
        let frames = (0..16)
            .map(|index| {
                (
                    index,
                    image::RgbaImage::from_pixel(1920, 1080, image::Rgba([20, 40, 60, 255])),
                )
            })
            .collect();
        let (canvas, layout) = compose_contact_sheet(frames).expect("sheet");
        assert_eq!((layout.columns, layout.rows), (4, 4));
        assert_eq!(layout.frame_indices.len(), 16);
        // 16:9 素材的格子仍是 16:9（384×216），画面不需要上下留边、也不会被裁。
        assert_eq!((layout.cell_width, layout.cell_height), (384, 216));
        assert_eq!(canvas.dimensions(), (1556, 884));

        let thumb = fit_thumbnail(
            &image::RgbaImage::from_pixel(1920, 1080, image::Rgba([0, 0, 0, 255])),
            384,
            216,
        );
        assert_eq!(thumb.dimensions(), (384, 216));
        let tall = fit_thumbnail(
            &image::RgbaImage::from_pixel(600, 1200, image::Rgba([0, 0, 0, 255])),
            384,
            216,
        );
        assert_eq!(tall.dimensions(), (108, 216));
    }

    /// 源帧尺寸不一致时，全表必须共用一个缩放系数：小尺寸帧不能被单独放大到
    /// 撑满格子，否则模型会看到“前几帧被放大、后几帧正常”的假象。
    #[test]
    fn contact_sheet_scales_mixed_size_frames_uniformly() {
        let big = image::Rgba([200, 30, 30, 255]);
        let small = image::Rgba([30, 30, 200, 255]);
        let frames = vec![
            (0, image::RgbaImage::from_pixel(400, 200, big)),
            (1, image::RgbaImage::from_pixel(200, 100, small)),
            (2, image::RgbaImage::from_pixel(400, 200, big)),
        ];
        let (canvas, layout) = compose_contact_sheet(frames).expect("sheet");
        assert_eq!((layout.cell_width, layout.cell_height), (384, 192));
        assert!(layout.mixed_frame_sizes);
        assert_eq!(layout.frame_sizes, vec![[400, 200], [200, 100], [400, 200]]);

        let small_pixels = canvas
            .pixels()
            .filter(|pixel| pixel.0[2] > 150 && pixel.0[0] < 120)
            .count();
        // 共用 384/400 的系数后，小帧应显示成 192×96（约 1.8 万像素）；
        // 逐帧撑满格子会变成 384×192（约 7.4 万像素）。
        assert!(
            (15_000..30_000).contains(&small_pixels),
            "small frame was magnified: {small_pixels} blue pixels"
        );
    }

    /// 来源尺寸一致时不报 mixed，也不改原有布局。
    #[test]
    fn contact_sheet_reports_uniform_frames_as_uniform() {
        let frames = (0..4)
            .map(|index| {
                (
                    index,
                    image::RgbaImage::from_pixel(400, 200, image::Rgba([20, 40, 60, 255])),
                )
            })
            .collect();
        let (_, layout) = compose_contact_sheet(frames).expect("sheet");
        assert!(!layout.mixed_frame_sizes);
        assert_eq!(layout.frame_sizes, vec![[400, 200]; 4]);
    }

    #[test]
    fn frame_size_summary_merges_repeated_sizes() {
        let summary = describe_frame_sizes(&[[400, 200], [200, 100], [400, 200]]);
        assert!(summary.contains("400x200 ×2"), "{summary}");
        assert!(summary.contains("200x100 ×1"), "{summary}");
    }

    /// 每格都打上 0-based 帧号：格子左下角必须出现白色数字像素。
    #[test]
    fn contact_sheet_stamps_frame_indices_on_every_cell() {
        let frames = vec![(
            7_usize,
            image::RgbaImage::from_pixel(64, 36, image::Rgba([0, 0, 0, 255])),
        )];
        let (canvas, layout) = compose_contact_sheet(frames).expect("sheet");
        assert_eq!(layout.frame_indices, vec![7]);
        let cell_bottom = 4 + layout.cell_height;
        let mut white = 0;
        for y in cell_bottom.saturating_sub(24)..cell_bottom {
            for x in 4..72 {
                let pixel = canvas.get_pixel(x, y);
                if pixel.0[0] > 200 && pixel.0[1] > 200 && pixel.0[2] > 200 {
                    white += 1;
                }
            }
        }
        assert!(white > 20, "frame index label missing: {white}");
    }

    /// SSIM：完全相同的图必须是 1，明显改动必须显著下降。
    #[test]
    fn ssim_separates_identical_and_changed_images() {
        let base = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            64,
            64,
            image::Rgb([90, 90, 90]),
        ));
        assert!((super::ssim_score(&base, &base) - 1.0).abs() < 1e-9);
        let mut changed = image::RgbImage::from_pixel(64, 64, image::Rgb([90, 90, 90]));
        for y in 0..32 {
            for x in 0..32 {
                changed.put_pixel(x, y, image::Rgb([220, 220, 220]));
            }
        }
        let score = super::ssim_score(&base, &image::DynamicImage::ImageRgb8(changed));
        // 1/4 的画面整块变色，8×8 均匀窗口下 SSIM 约 0.92：只要求明显下降。
        assert!(
            score < 0.95,
            "changed image should score lower, got {score}"
        );
    }

    /// 差异图：整块改色必须体现在 SSIM、改动占比与最大差值上。
    #[test]
    fn image_diff_reports_metrics_and_panels() {
        let left = png_bytes(&fixture_image());
        let mut changed = fixture_image().to_rgb8();
        for y in 0..10 {
            for x in 0..10 {
                changed.put_pixel(x, y, image::Rgb([255, 0, 0]));
            }
        }
        let right = png_bytes(&image::DynamicImage::ImageRgb8(changed));
        let rendered = super::render_image_diff(&left, &right).expect("diff");
        assert!(
            rendered.metrics.ssim < 1.0,
            "ssim {}",
            rendered.metrics.ssim
        );
        assert!(rendered.metrics.changed_ratio > 0.0);
        assert!(rendered.metrics.max_abs_diff > super::IMAGE_DIFF_THRESHOLD);
        assert!(!rendered.metrics.right_resized);
        assert!(!rendered.bytes.is_empty());
    }

    fn gif_bytes(frames: &[(u32, [u8; 3])]) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut out);
            encoder
                .set_repeat(image::codecs::gif::Repeat::Infinite)
                .expect("repeat");
            for (delay_ms, color) in frames {
                let image = image::RgbaImage::from_pixel(
                    8,
                    8,
                    image::Rgba([color[0], color[1], color[2], 255]),
                );
                encoder
                    .encode_frame(image::Frame::from_parts(
                        image,
                        0,
                        0,
                        image::Delay::from_numer_denom_ms(*delay_ms, 1),
                    ))
                    .expect("encode frame");
            }
        }
        out
    }

    /// 按帧号取帧必须精确：帧号、时间戳与像素都来自同一帧，越界要报出合法范围。
    #[test]
    fn decode_gif_frames_returns_exact_indices_and_timing() {
        let bytes = gif_bytes(&[(40, [255, 0, 0]), (100, [0, 255, 0]), (60, [0, 0, 255])]);
        let decoded = super::decode_gif_frames(&bytes, &[2, 0]).expect("decode");
        assert_eq!(decoded.total_frames, 3);
        assert_eq!(
            decoded
                .picked
                .iter()
                .map(|(index, _)| *index)
                .collect::<Vec<_>>(),
            vec![2, 0]
        );
        assert!(decoded
            .picked
            .iter()
            .all(|(_, frame)| frame.dimensions() == (8, 8)));
        assert_eq!(decoded.timings[1].timestamp_ms, 40);
        assert_eq!(decoded.timings[2].timestamp_ms, 140);
        assert_eq!(decoded.picked[0].1.get_pixel(0, 0)[2], 255);
        let err = super::decode_gif_frames(&bytes, &[3]).expect_err("out of range");
        assert!(err.to_string().contains("out of range"), "{err}");
    }

    /// 帧时序：逐帧延迟累加成时间戳，模型才能把帧号对上秒数。
    #[test]
    fn gif_timeline_accumulates_frame_delays() {
        let frame = |delay_ms: u32| {
            image::Frame::from_parts(
                image::RgbaImage::new(1, 1),
                0,
                0,
                image::Delay::from_numer_denom_ms(delay_ms, 1),
            )
        };
        let timeline = super::gif_timeline(&[frame(40), frame(100), frame(60)]);
        assert_eq!(timeline[0].timestamp_ms, 0);
        assert_eq!(timeline[1].timestamp_ms, 40);
        assert_eq!(timeline[2].timestamp_ms, 140);
        assert_eq!(timeline[2].delay_ms, 60);
    }

    /// 真实 ffmpeg 端到端：4 秒 320×240 素材解出 4 格联系表，
    /// 4:3 画面配 4:3 格子，画面铺满格子、不横向压扁。
    /// 没装 ffmpeg 的环境直接跳过，不把环境缺失算成失败。
    #[tokio::test]
    async fn video_contact_sheet_pipeline_reads_real_frames() {
        let Ok(probe_out) = std::process::Command::new("ffmpeg")
            .arg("-version")
            .output()
        else {
            return;
        };
        if !probe_out.status.success() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let source = dir.path().join("clip.mp4");
        let status = std::process::Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc=size=320x240:rate=10:duration=4",
                "-pix_fmt",
                "yuv420p",
                "-y",
            ])
            .arg(&source)
            .status();
        let Ok(status) = status else { return };
        if !status.success() {
            return;
        }

        let probe = probe_media(&source).await.expect("probe video");
        assert!(probe.has_video, "fixture should carry a video track");
        let applied = effective_frame_rate(1.0, probe.duration_ms, MAX_CONTACT_SHEET_FRAMES);
        let derived = dir.path().join("derived");
        tokio::fs::create_dir_all(&derived).await.expect("mkdir");
        extract_video_frames(&source, &derived.join("frame_%04d.jpg"), applied)
            .await
            .expect("extract frames");
        let mut paths = list_frame_paths(&derived).await.expect("list frames");
        paths.sort();
        assert!(
            !paths.is_empty() && paths.len() <= MAX_CONTACT_SHEET_FRAMES,
            "unexpected frame count {}",
            paths.len()
        );

        let frames = load_contact_sheet_frames(paths).await.expect("load frames");
        let (canvas, layout) = compose_contact_sheet(frames).expect("sheet");
        assert_eq!(layout.frame_indices.len(), layout.columns * layout.rows);
        // 4:3 帧配 4:3 格子，画面铺满格子；(1,1) 落在格子外的留白上，必须是画布底色。
        assert_eq!(canvas.get_pixel(1, 1).0[0], 236);
    }

    /// 长视频也要覆盖整段：1 小时素材按 16 格就是 16/3600 fps，
    /// 不能被 0.1 fps 的常规下限卡住（否则只看到开头两分多钟）。
    #[test]
    fn contact_sheet_rate_covers_long_videos() {
        let rate = contact_sheet_frame_rate(1.0, Some(3_600_000));
        assert!((rate - 16.0 / 3600.0).abs() < 1e-12, "got {rate}");
        assert_eq!((rate * 3600.0).round() as usize, 16);
    }

    /// sheet=true 时视频帧预算收敛到表格格子数，60s 视频应只抽 16 帧。
    #[test]
    fn video_contact_sheet_budget_targets_sixteen_frames() {
        let rate = effective_frame_rate(1.0, Some(60_000), MAX_CONTACT_SHEET_FRAMES);
        assert!((rate - 16.0 / 60.0).abs() < 1e-9, "got {rate}");
        let planned = (rate * 60.0).round() as usize;
        assert_eq!(planned, 16);
        // 非联系表路径仍是 120 帧预算。
        let full = effective_frame_rate(1.0, Some(60_000), MAX_VIDEO_FRAMES);
        assert!((full - 1.0).abs() < 1e-9, "got {full}");
    }

    #[test]
    fn image_view_cache_replaces_same_key_and_skips_oversized_entries() {
        let mut cache = ImageViewCache::default();
        cache.store(cache_key("a.png"), Arc::from("data:image/png;base64,AAAA"));
        cache.store(cache_key("a.png"), Arc::from("data:image/png;base64,BBBB"));
        assert_eq!(cache.entries.len(), 1);
        assert_eq!(cache.bytes, "data:image/png;base64,BBBB".len());

        let huge = "x".repeat(IMAGE_VIEW_CACHE_BYTES + 1);
        cache.store(cache_key("huge.png"), Arc::from(huge.as_str()));
        assert_eq!(cache.entries.len(), 1, "超预算条目不得进缓存");
    }

    #[test]
    fn reinline_image_reads_a_real_png_from_disk() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("frame.png");
        let image = image::RgbaImage::from_pixel(2, 2, image::Rgba([255, 0, 0, 255]));
        image.save(&path).expect("write png");

        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        let url = runtime
            .block_on(load_image_data_url_for_path(path.to_str().expect("path")))
            .expect("data url");
        assert!(url.starts_with("data:image/png;base64,"));
    }

    #[test]
    fn reinline_image_rejects_non_images() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("frame.bin");
        std::fs::write(&path, b"not an image").expect("write file");

        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        assert!(runtime
            .block_on(load_image_data_url_for_path(path.to_str().expect("path")))
            .is_none());
    }

    fn png_bytes(image: &image::DynamicImage) -> Vec<u8> {
        let mut bytes = Vec::new();
        image
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .expect("encode png");
        bytes
    }

    /// 100x80 黑底，(50,50) 处一块 10x10 白色矩形。
    fn fixture_image() -> image::DynamicImage {
        let mut image = image::RgbImage::from_pixel(100, 80, image::Rgb([0, 0, 0]));
        for y in 50..60 {
            for x in 50..60 {
                image.put_pixel(x, y, image::Rgb([255, 255, 255]));
            }
        }
        image::DynamicImage::ImageRgb8(image)
    }

    #[test]
    fn image_crop_parse_validates_shape() {
        let crop = super::ImageCrop::parse("10, 20,30,40").expect("parse crop");
        assert_eq!((crop.x, crop.y, crop.width, crop.height), (10, 20, 30, 40));
        for bad in ["1,2,3", "1,2,0,4", "a,b,c,d", "-1,2,3,4", "1,2,3,4,5"] {
            assert!(super::ImageCrop::parse(bad).is_err(), "accepted {bad}");
        }

        let corners = super::ImageCrop::parse_xyxy("10,20,40,60").expect("parse corners");
        assert_eq!(
            (corners.x, corners.y, corners.width, corners.height),
            (10, 20, 30, 40)
        );
        for bad in ["10,20,10,60", "40,20,10,60", "10,60,40,20", "1,2,3"] {
            assert!(super::ImageCrop::parse_xyxy(bad).is_err(), "accepted {bad}");
        }
    }

    #[test]
    fn attachment_data_url_reads_local_absolute_paths() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("view.png");
        let image = image::RgbaImage::from_pixel(2, 2, image::Rgba([0, 255, 0, 255]));
        image.save(&path).expect("write png");
        let attachment = crate::schemas::AttachmentPayload {
            name: Some("view.png".to_string()),
            content: None,
            content_type: Some("image/png".to_string()),
            public_path: Some(path.to_string_lossy().to_string()),
        };
        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        let workspace = crate::workspace::WorkspaceManager::new(
            dir.path().to_string_lossy().as_ref(),
            std::sync::Arc::new(crate::storage::SqliteStorage::new(
                dir.path().join("state.db").to_string_lossy().to_string(),
            )),
            0,
            &std::collections::HashMap::new(),
        );
        let url = runtime
            .block_on(super::load_image_attachment_data_url(
                &workspace,
                &attachment,
            ))
            .expect("data url from absolute path");
        assert!(url.starts_with("data:image/png;base64,"));
    }

    #[test]
    fn render_image_view_crops_and_computes_region_stats() {
        let bytes = png_bytes(&fixture_image());
        let crop = super::ImageCrop {
            x: 40,
            y: 40,
            width: 20,
            height: 20,
        };
        let view =
            super::render_image_view(&bytes, Some(crop), None, true, false).expect("render view");
        assert_eq!((view.source_width, view.source_height), (100, 80));
        assert_eq!((view.view_width, view.view_height), (20, 20));
        let stats = view.stats.expect("stats");
        assert_eq!((stats.width, stats.height), (20, 20));
        assert_eq!(stats.background_rgb, [0, 0, 0]);
        // 白色矩形 100/400 像素：占比 25%，平均亮度 255*0.25。
        assert!((stats.non_background_ratio - 0.25).abs() < 0.001);
        assert!((stats.mean_luma - 63.8).abs() < 0.2);
        assert!(stats.edge_ratio > 0.0);
        let (encoded, mime, extension) = view.encoded.expect("encoded view");
        assert_eq!(mime, "image/png");
        assert_eq!(extension, "png");
        let decoded = image::load_from_memory(&encoded).expect("decode view");
        assert_eq!((decoded.width(), decoded.height()), (20, 20));
    }

    #[test]
    fn transparent_pixels_composite_on_white_for_jpeg_and_stats() {
        let mut rgba = image::RgbaImage::new(2, 2);
        rgba.put_pixel(0, 0, image::Rgba([200, 40, 20, 0]));
        rgba.put_pixel(1, 0, image::Rgba([200, 40, 20, 255]));
        rgba.put_pixel(0, 1, image::Rgba([200, 40, 20, 128]));
        rgba.put_pixel(1, 1, image::Rgba([0, 0, 0, 255]));
        let rgb = super::rgb_on_white(&image::DynamicImage::ImageRgba8(rgba));
        assert_eq!(rgb.get_pixel(0, 0).0, [255, 255, 255]);
        assert_eq!(rgb.get_pixel(1, 0).0, [200, 40, 20]);
        assert_eq!(rgb.get_pixel(0, 1).0, [227, 147, 137]);
        assert_eq!(rgb.get_pixel(1, 1).0, [0, 0, 0]);

        let transparent = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            2,
            2,
            image::Rgba([200, 40, 20, 0]),
        ));
        let stats = super::compute_image_view_stats(&transparent);
        assert_eq!(stats.background_rgb, [255, 255, 255]);
        assert_eq!(stats.mean_luma, 255.0);
        assert_eq!(stats.non_background_ratio, 0.0);
        let jpeg = super::encode_jpeg_within_budget(&transparent, 64 * 1024)
            .expect("encode jpeg")
            .expect("jpeg within budget");
        let decoded = image::load_from_memory(&jpeg)
            .expect("decode jpeg")
            .to_rgb8();
        assert!(decoded
            .pixels()
            .all(|pixel| pixel.0.iter().all(|channel| *channel >= 245)));
    }

    #[test]
    fn render_image_view_stats_only_skips_encoding() {
        let bytes = png_bytes(&fixture_image());
        let view = super::render_image_view(&bytes, None, None, true, true).expect("render view");
        assert!(view.encoded.is_none());
        assert!(view.stats.is_some());
        assert!(!view.view_changed);
    }

    #[test]
    fn render_image_view_plain_read_reuses_original() {
        let bytes = png_bytes(&fixture_image());
        let view = super::render_image_view(&bytes, None, None, false, false).expect("render view");
        assert!(view.encoded.is_none());
        assert!(!view.view_changed);
        assert!(view.stats.is_none());
    }

    #[test]
    fn render_image_view_scale_zooms_after_crop() {
        let bytes = png_bytes(&fixture_image());
        let crop = super::ImageCrop {
            x: 50,
            y: 50,
            width: 10,
            height: 10,
        };
        let view = super::render_image_view(&bytes, Some(crop), Some(2.0), false, false)
            .expect("render view");
        assert_eq!((view.view_width, view.view_height), (20, 20));
        assert!(view.view_changed);
        assert!(view.encoded.is_some());
    }

    #[test]
    fn render_image_view_clamps_crop_at_the_image_edge() {
        let bytes = png_bytes(&fixture_image());
        let crop = super::ImageCrop {
            x: 90,
            y: 70,
            width: 20,
            height: 20,
        };
        let view = super::render_image_view(&bytes, Some(crop), None, false, false)
            .expect("越界部分应收敛到图片边界");
        assert_eq!(
            view.crop,
            Some(super::ImageCrop {
                x: 90,
                y: 70,
                width: 10,
                height: 10,
            })
        );
        assert!(view.crop_clamped);
        assert_eq!(view.crop_requested, Some(crop));
    }

    #[test]
    fn render_image_view_rejects_crop_starting_outside_the_image() {
        let bytes = png_bytes(&fixture_image());
        let crop = super::ImageCrop {
            x: 120,
            y: 10,
            width: 20,
            height: 20,
        };
        assert!(super::render_image_view(&bytes, Some(crop), None, false, false).is_err());
    }

    #[test]
    fn render_image_view_rejects_oversized_scale() {
        let image = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            400,
            300,
            image::Rgb([0, 0, 0]),
        ));
        let bytes = png_bytes(&image);
        assert!(super::render_image_view(&bytes, None, Some(16.0), false, false).is_err());
    }

    #[test]
    fn model_view_size_matches_codex_high_detail_limits() {
        // 1080p 截屏（60×34=2040 patch）落在 codex 高细节上限内，原样入模。
        assert!(super::model_view_size(1920, 1080).is_none());
        // 4K 按最长边缩到 2048，patch 数同时落回 2500 以内。
        assert_eq!(super::model_view_size(3840, 2160), Some((2048, 1152)));
        // 小于上限的图不放大。
        assert!(super::model_view_size(800, 600).is_none());
        // 方形大图按 2500 个 32px patch 的面积上限压，并对齐 patch 网格。
        assert_eq!(super::model_view_size(3000, 3000), Some((1600, 1600)));
        let (width, height) = super::model_view_size(3000, 3000).expect("resize");
        assert!(width.div_ceil(32) * height.div_ceil(32) <= 2500);
    }

    #[test]
    fn model_ready_image_bytes_caps_large_screenshots_to_jpeg_budget() {
        let large = png_bytes(&image::DynamicImage::ImageRgb8(
            image::RgbImage::from_pixel(2600, 1300, image::Rgb([30, 30, 30])),
        ));
        let (capped, mime) =
            super::encode_model_ready_image_bytes(&large, "image/png").expect("cap screenshot");
        // 截屏 PNG 原样内联是请求体膨胀的根源：入模统一转 JPEG 并压到预算内。
        assert_eq!(mime, "image/jpeg");
        assert!(capped.len() <= super::IMAGE_VIEW_MAX_ENCODED_BYTES);
        let decoded = image::load_from_memory(&capped).expect("decode capped");
        assert!(decoded.width() <= 2048 && decoded.height() <= 2048);

        // 小图同样重编码为 JPEG：分辨率不变，但请求体比源 PNG 小一个量级。
        let small = png_bytes(&fixture_image());
        let (reencoded, mime) =
            super::encode_model_ready_image_bytes(&small, "image/png").expect("reencode small");
        assert_eq!(mime, "image/jpeg");
        let decoded = image::load_from_memory(&reencoded).expect("decode small");
        assert_eq!(
            (decoded.width(), decoded.height()),
            (fixture_image().width(), fixture_image().height())
        );
    }

    #[test]
    fn default_view_keeps_1080p_resolution_and_only_reencodes() {
        // 模拟 1080p 截屏：白底 + 文字纹理。纯色块会被 PNG 压得极好，
        // 无法代表真实截屏，所以用确定性伪随机纹理 + 深色块混合。
        let mut rgba = image::RgbImage::from_pixel(1920, 1080, image::Rgb([250, 250, 250]));
        let mut seed = 0x2545_f491_4f6c_dd1d_u64;
        for y in 0..1080 {
            for x in 0..1920 {
                if y % 18 < 11 && x % 7 != 0 {
                    seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                    let v = 20 + (seed >> 33) as u8 % 96;
                    rgba.put_pixel(x, y, image::Rgb([v, v, v]));
                }
            }
        }
        let png = png_bytes(&image::DynamicImage::ImageRgb8(rgba));
        assert!(
            png.len() > 512 * 1024,
            "fixture should be a real screenshot"
        );
        let (encoded, mime) =
            super::encode_model_ready_image_bytes(&png, "image/png").expect("encode view");
        assert_eq!(mime, "image/jpeg");
        assert!(
            encoded.len() <= super::IMAGE_VIEW_MAX_ENCODED_BYTES,
            "1080p 入模视图应落在 1MB 预算内，实际 {} KB",
            encoded.len() / 1024
        );
        assert!(
            encoded.len() < png.len(),
            "JPEG 重编码应小于源 PNG（{} vs {}）",
            encoded.len(),
            png.len()
        );
        let decoded = image::load_from_memory(&encoded).expect("decode");
        // 分辨率对齐 codex：1080p 不缩放，清晰度与源图一致。
        assert_eq!((decoded.width(), decoded.height()), (1920, 1080));
    }

    #[test]
    fn image_pair_view_keeps_both_sides_within_model_limits() {
        let left = png_bytes(&image::DynamicImage::ImageRgb8(
            image::RgbImage::from_pixel(1920, 1080, image::Rgb([200, 10, 10])),
        ));
        let right = png_bytes(&image::DynamicImage::ImageRgb8(
            image::RgbImage::from_pixel(1080, 1920, image::Rgb([10, 10, 200])),
        ));
        let pair = super::render_image_pair(&left, &right).expect("pair");
        // 左 1000x563、右 563x1000，加 8px 分隔。
        assert_eq!(pair.width, 1000 + super::IMAGE_PAIR_GAP + 563);
        assert_eq!(pair.height, 1000);
        // 画布天然落在 codex 高细节上限内，两半都是原始细节级别。
        assert!(pair.width <= super::MODEL_VIEW_MAX_DIMENSION);
        assert!(super::model_view_size(pair.width, pair.height).is_none());
        assert_eq!(
            (pair.left.source_width, pair.left.source_height),
            (1920, 1080)
        );
        assert_eq!(
            (pair.right.source_width, pair.right.source_height),
            (1080, 1920)
        );
        let decoded = image::load_from_memory(&pair.bytes).expect("decode pair");
        assert_eq!(
            (decoded.width(), decoded.height()),
            (pair.width, pair.height)
        );
    }

    #[test]
    fn render_image_view_default_stats_view_is_capped_but_stats_keep_original_region() {
        let image = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            2600,
            2600,
            image::Rgb([10, 10, 10]),
        ));
        let bytes = png_bytes(&image);
        let view = super::render_image_view(&bytes, None, None, true, false).expect("render");
        assert!(view.view_width <= 2048 && view.view_height <= 2048);
        assert!(view.view_changed);
        let stats = view.stats.expect("stats");
        // 统计在缩放前的原始区域上计算，坐标语义不随入模压缩改变。
        assert_eq!((stats.width, stats.height), (2600, 2600));
    }

    #[tokio::test]
    async fn cap_still_image_for_model_resizes_large_and_skips_small() {
        let dir = tempfile::tempdir().expect("tempdir");
        let workspace = crate::workspace::WorkspaceManager::new(
            dir.path().to_string_lossy().as_ref(),
            std::sync::Arc::new(crate::storage::SqliteStorage::new(
                dir.path().join("state.db").to_string_lossy().to_string(),
            )),
            0,
            &std::collections::HashMap::new(),
        );
        let large = png_bytes(&image::DynamicImage::ImageRgb8(
            image::RgbImage::from_pixel(2600, 2600, image::Rgb([0, 0, 0])),
        ));
        let attachment =
            super::cap_still_image_for_model(&workspace, "user", "big.png", "image/png", &large)
                .await
                .expect("cap large")
                .expect("large image is capped");
        let public_path = attachment.public_path.as_deref().unwrap();
        // 派生产物是运行时中间文件，统一落在工作区的 temp/ 下。
        assert!(
            public_path
                .replace('\\', "/")
                .contains("temp/chat_media/derived/"),
            "derived view should land under workspace temp/, got {public_path}"
        );
        let path = workspace
            .resolve_path("user", public_path)
            .expect("resolve derived");
        let decoded = image::open(&path).expect("open derived");
        assert!(decoded.width() <= 2048 && decoded.height() <= 2048);

        let small = png_bytes(&fixture_image());
        assert!(super::cap_still_image_for_model(
            &workspace,
            "user",
            "small.png",
            "image/png",
            &small
        )
        .await
        .expect("cap small")
        .is_none());
    }

    #[tokio::test]
    async fn restore_omitted_images_reinlines_from_path_hints() {
        let dir = tempfile::tempdir().expect("tempdir");
        let frame_a = dir.path().join("a.png");
        let frame_b = dir.path().join("b.png");
        image::RgbaImage::from_pixel(2, 2, image::Rgba([255, 0, 0, 255]))
            .save(&frame_a)
            .expect("write a");
        image::RgbImage::from_pixel(2600, 1300, image::Rgb([0, 0, 255]))
            .save(&frame_b)
            .expect("write b");
        let placeholder = "[inline image omitted from persisted context]";
        let mut messages = vec![
            serde_json::json!({
                "role": "user",
                "content": [
                    {"type": "text", "text": "prompt"},
                    {"type": "text", "text": format!("[image_path:{}]", frame_a.display())},
                    {"type": "text", "text": placeholder},
                    {"type": "text", "text": format!("[image_path:{}]", frame_b.display())},
                    {"type": "text", "text": placeholder}
                ]
            }),
            // 文件已删除：占位保留，不阻断加载。
            serde_json::json!({
                "role": "user",
                "content": [
                    {"type": "text", "text": format!("[image_path:{}]", dir.path().join("gone.png").display())},
                    {"type": "text", "text": placeholder}
                ]
            }),
        ];

        let policy = crate::services::image_context::ImageContextPolicy {
            max_images: 24,
            max_total_bytes: 24 * 1024 * 1024,
            max_versions_per_path: 2,
            max_request_bytes: 32 * 1024 * 1024,
            max_current_turn_images: 24,
        };
        super::restore_omitted_inline_images(&mut messages, &policy, None).await;

        let parts = messages[0]["content"].as_array().expect("parts");
        assert_eq!(parts[2]["type"], "image_url");
        assert!(parts[2]["image_url"]["url"]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,"));
        assert_eq!(parts[4]["type"], "image_url");
        // 两张图各自配对自己的路径，恢复出的字节不同。
        assert_ne!(parts[2]["image_url"]["url"], parts[4]["image_url"]["url"]);
        // 大图恢复时按入模上限压缩，跨轮常驻成本与首轮一致。
        use base64::Engine as _;
        let url = parts[4]["image_url"]["url"].as_str().expect("url");
        let encoded = url.split_once(',').expect("data url payload").1;
        let restored_bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .expect("decode restored");
        let restored = image::load_from_memory(&restored_bytes).expect("restored image");
        assert!(restored.width() <= 2048 && restored.height() <= 2048);
        assert!(restored.width().div_ceil(32) * restored.height().div_ceil(32) <= 2500);
        let missing = messages[1]["content"].as_array().expect("parts");
        assert_eq!(missing[1]["text"], placeholder);
    }

    #[tokio::test]
    async fn restore_omitted_images_keeps_newest_version_per_path() {
        let dir = tempfile::tempdir().expect("tempdir");
        let frame = dir.path().join("frame.png");
        image::RgbaImage::from_pixel(2, 2, image::Rgba([0, 255, 0, 255]))
            .save(&frame)
            .expect("write frame");
        let placeholder = "[inline image omitted from persisted context]";
        let hint = format!("[image_path:{}]", frame.display());
        let mut messages = vec![
            serde_json::json!({
                "role": "user",
                "content": [
                    {"type": "text", "text": hint.clone()},
                    {"type": "text", "text": placeholder},
                ]
            }),
            serde_json::json!({
                "role": "user",
                "content": [
                    {"type": "text", "text": hint.clone()},
                    {"type": "text", "text": placeholder},
                ]
            }),
        ];
        let policy = crate::services::image_context::ImageContextPolicy {
            max_images: 24,
            max_total_bytes: 24 * 1024 * 1024,
            max_versions_per_path: 1,
            max_request_bytes: 32 * 1024 * 1024,
            max_current_turn_images: 24,
        };

        let report = super::restore_omitted_inline_images(&mut messages, &policy, None).await;

        assert_eq!(report.placeholders, 2);
        assert_eq!(report.restored, 1);
        assert_eq!(report.skipped_by_path_limit, 1);
        assert_eq!(messages[0]["content"][1]["type"], "text");
        assert_eq!(messages[1]["content"][1]["type"], "image_url");
    }

    #[tokio::test]
    async fn restore_omitted_images_respects_budget() {
        let dir = tempfile::tempdir().expect("tempdir");
        let first = dir.path().join("first.png");
        let second = dir.path().join("second.png");
        image::RgbaImage::from_pixel(2, 2, image::Rgba([255, 0, 0, 255]))
            .save(&first)
            .expect("write first");
        image::RgbaImage::from_pixel(2, 2, image::Rgba([0, 0, 255, 255]))
            .save(&second)
            .expect("write second");
        let placeholder = "[inline image omitted from persisted context]";
        let mut messages = vec![
            serde_json::json!({
                "role": "user",
                "content": [
                    {"type": "text", "text": format!("[image_path:{}]", first.display())},
                    {"type": "text", "text": placeholder},
                ]
            }),
            serde_json::json!({
                "role": "user",
                "content": [
                    {"type": "text", "text": format!("[image_path:{}]", second.display())},
                    {"type": "text", "text": placeholder},
                ]
            }),
        ];
        let policy = crate::services::image_context::ImageContextPolicy {
            max_images: 1,
            max_total_bytes: 24 * 1024 * 1024,
            max_versions_per_path: 2,
            max_request_bytes: 32 * 1024 * 1024,
            max_current_turn_images: 24,
        };

        let report = super::restore_omitted_inline_images(&mut messages, &policy, None).await;

        assert_eq!(report.restored, 1);
        assert_eq!(report.skipped_by_budget, 1);
        // Newest first: the second message wins the only slot.
        assert_eq!(messages[0]["content"][1]["type"], "text");
        assert_eq!(messages[1]["content"][1]["type"], "image_url");
    }

    #[tokio::test]
    async fn restore_omitted_images_replays_snapshot_after_source_delete() {
        let dir = tempfile::tempdir().expect("tempdir");
        let first = dir.path().join("first.png");
        let second = dir.path().join("second.png");
        image::RgbaImage::from_pixel(2, 2, image::Rgba([255, 0, 0, 255]))
            .save(&first)
            .expect("write first");
        image::RgbaImage::from_pixel(2, 2, image::Rgba([0, 0, 255, 255]))
            .save(&second)
            .expect("write second");
        let placeholder = "[inline image omitted from persisted context]";
        let mut messages = vec![
            serde_json::json!({
                "role": "user",
                "content": [
                    {"type": "text", "text": format!("[image_path:{}]", first.display())},
                    {"type": "text", "text": placeholder},
                ]
            }),
            serde_json::json!({
                "role": "user",
                "content": [
                    {"type": "text", "text": format!("[image_path:{}]", second.display())},
                    {"type": "text", "text": placeholder},
                ]
            }),
        ];
        let policy = crate::services::image_context::ImageContextPolicy {
            max_images: 1,
            max_total_bytes: 24 * 1024 * 1024,
            max_versions_per_path: 2,
            max_request_bytes: 32 * 1024 * 1024,
            max_current_turn_images: 24,
        };

        let mut previous_messages = messages.clone();
        previous_messages[0]["content"][1] = serde_json::json!({
            "type": "image_url",
            "image_url": {
                "url": load_image_data_url_for_path(first.to_str().expect("path"))
                    .await
                    .expect("first image")
            }
        });
        let mut previous =
            crate::services::image_context::sent_inline_image_projection(&previous_messages);
        let workspace = crate::workspace::WorkspaceManager::new(
            dir.path().to_string_lossy().as_ref(),
            std::sync::Arc::new(crate::storage::SqliteStorage::new(
                dir.path().join("state.db").to_string_lossy().to_string(),
            )),
            0,
            &std::collections::HashMap::new(),
        );
        super::persist_sent_inline_image_snapshots(
            &workspace,
            "user",
            &previous_messages,
            &mut previous,
        )
        .await;
        let snapshot = previous[0].snapshot_path.as_deref().expect("snapshot");
        let snapshot_path = workspace
            .resolve_path("user", snapshot)
            .expect("snapshot path");
        assert!(snapshot_path.exists(), "missing snapshot: {snapshot}");
        std::fs::remove_file(&first).expect("delete source");

        super::restore_omitted_inline_images(&mut messages, &policy, Some(&previous)).await;

        assert_eq!(messages, previous_messages);
    }

    #[tokio::test]
    async fn restore_omitted_images_replays_all_previous_versions_same_path() {
        let dir = tempfile::tempdir().expect("tempdir");
        let frame = dir.path().join("frame.png");
        image::RgbaImage::from_pixel(2, 2, image::Rgba([255, 0, 0, 255]))
            .save(&frame)
            .expect("write red");
        let red_url = super::load_image_data_url_for_path(frame.to_str().expect("path"))
            .await
            .expect("red image");
        image::RgbaImage::from_pixel(2, 2, image::Rgba([0, 0, 255, 255]))
            .save(&frame)
            .expect("write blue");
        let blue_url = super::load_image_data_url_for_path(frame.to_str().expect("path"))
            .await
            .expect("blue image");
        let hint = format!("[image_path:{}]", frame.display());
        let previous_messages = vec![
            serde_json::json!({
                "role": "user",
                "content": [
                    {"type": "text", "text": hint},
                    {"type": "image_url", "image_url": {"url": red_url}},
                ]
            }),
            serde_json::json!({
                "role": "user",
                "content": [
                    {"type": "text", "text": hint},
                    {"type": "image_url", "image_url": {"url": blue_url}},
                ]
            }),
        ];
        let mut previous =
            crate::services::image_context::sent_inline_image_projection(&previous_messages);
        assert_eq!(previous.len(), 2);
        let workspace = crate::workspace::WorkspaceManager::new(
            dir.path().to_string_lossy().as_ref(),
            std::sync::Arc::new(crate::storage::SqliteStorage::new(
                dir.path().join("state.db").to_string_lossy().to_string(),
            )),
            0,
            &std::collections::HashMap::new(),
        );
        super::persist_sent_inline_image_snapshots(
            &workspace,
            "user",
            &previous_messages,
            &mut previous,
        )
        .await;
        std::fs::remove_file(&frame).expect("delete source");
        let mut messages: Vec<serde_json::Value> = previous_messages
            .iter()
            .cloned()
            .map(crate::services::chat_payload_sanitizer::sanitize_persisted_model_context_message)
            .collect();
        assert_eq!(messages[0]["content"][1]["type"], "text");
        assert_eq!(messages[1]["content"][1]["type"], "text");
        let policy = crate::services::image_context::ImageContextPolicy {
            max_images: 24,
            max_total_bytes: 24 * 1024 * 1024,
            max_versions_per_path: 1,
            max_request_bytes: 32 * 1024 * 1024,
            max_current_turn_images: 0,
        };

        let report =
            super::restore_omitted_inline_images(&mut messages, &policy, Some(&previous)).await;

        assert_eq!(report.restored, 2);
        assert_eq!(report.skipped_by_path_limit, 0);
        assert_eq!(messages, previous_messages);
    }

    #[tokio::test]
    async fn restore_omitted_images_follows_previous_projection_after_index_shift() {
        let dir = tempfile::tempdir().expect("tempdir");
        let frame = dir.path().join("shifted.png");
        image::RgbaImage::from_pixel(2, 2, image::Rgba([0, 255, 0, 255]))
            .save(&frame)
            .expect("write frame");
        let hint = format!("[image_path:{}]", frame.display());
        let previous_messages = vec![
            serde_json::json!({"role": "system", "content": "system"}),
            serde_json::json!({
                "role": "user",
                "content": [
                    {"type": "text", "text": hint},
                    {"type": "image_url", "image_url": {
                        "url": super::load_image_data_url_for_path(frame.to_str().expect("path"))
                            .await
                            .expect("image")
                    }},
                ]
            }),
        ];
        let previous =
            crate::services::image_context::sent_inline_image_projection(&previous_messages);
        assert_eq!(previous.len(), 1);
        let mut shifted: Vec<serde_json::Value> = previous_messages
            .iter()
            .cloned()
            .map(crate::services::chat_payload_sanitizer::sanitize_persisted_model_context_message)
            .collect();
        shifted.insert(0, serde_json::json!({"role": "user", "content": "rebuilt"}));
        assert_eq!(shifted[2]["content"][1]["type"], "text");
        let policy = crate::services::image_context::ImageContextPolicy {
            max_images: 24,
            max_total_bytes: 24 * 1024 * 1024,
            max_versions_per_path: 1,
            max_request_bytes: 32 * 1024 * 1024,
            max_current_turn_images: 0,
        };

        let report =
            super::restore_omitted_inline_images(&mut shifted, &policy, Some(&previous)).await;

        assert_eq!(report.restored, 1);
        assert_eq!(shifted[2]["content"][1]["type"], "image_url");
        assert_eq!(
            shifted[2]["content"][1]["image_url"]["url"],
            previous_messages[1]["content"][1]["image_url"]["url"]
        );
    }

    #[test]
    fn normalize_filename_preserves_extension() {
        assert_eq!(
            normalize_filename(" demo clip.MP4 ", "media"),
            "demo_clip.mp4"
        );
    }

    #[test]
    fn extract_workspace_id_supports_full_public_path() {
        assert_eq!(
            extract_workspace_id_from_public_path("/workspaces/alice__c__1/media/a.wav"),
            Some("alice__c__1".to_string())
        );
    }

    #[test]
    fn detect_media_kind_accepts_windows_metafiles() {
        assert_eq!(
            detect_media_kind_from_path(Path::new("preview.wmf"), &[]),
            Some("image".to_string())
        );
        assert_eq!(
            detect_media_kind_from_path(Path::new("preview.emf"), &[]),
            Some("image".to_string())
        );
    }

    #[test]
    fn normalize_requested_frame_rate_uses_default() {
        let rate = normalize_requested_frame_rate(None).expect("default rate");
        assert!((rate - DEFAULT_VIDEO_FRAME_RATE).abs() < f64::EPSILON);
    }

    #[test]
    fn effective_frame_rate_caps_long_video() {
        let capped = effective_frame_rate(1.0, Some(5 * 60 * 1000), MAX_VIDEO_FRAMES);
        assert!(capped < 1.0);
        assert!(capped > 0.0);
    }

    #[test]
    fn normalize_requested_frame_step_uses_first_frame_by_default() {
        let step = normalize_requested_frame_step(None).expect("default frame step");
        assert_eq!(step, 0);
    }

    #[test]
    fn normalize_requested_frame_step_accepts_interval_sampling() {
        let step = normalize_requested_frame_step(Some(2)).expect("interval frame step");
        assert_eq!(step, 2);
    }

    #[test]
    fn gif_frame_rate_maps_to_frame_step() {
        assert_eq!(gif_step_for_frame_rate(25.0, 8.0), 3);
        assert_eq!(gif_step_for_frame_rate(10.0, 10.0), 1);
        assert_eq!(gif_step_for_frame_rate(50.0, 0.5), 100);
        assert_eq!(gif_step_for_frame_rate(25.0, 12.0), 2);
    }

    #[test]
    fn gif_frame_rate_never_returns_zero_step() {
        assert_eq!(gif_step_for_frame_rate(0.0, 8.0), 1);
        assert_eq!(gif_step_for_frame_rate(25.0, 0.0), 1);
        assert_eq!(gif_step_for_frame_rate(f64::NAN, 8.0), 1);
    }

    #[test]
    fn normalize_requested_frame_step_rejects_large_values() {
        let err = normalize_requested_frame_step(Some(MAX_GIF_FRAME_STEP + 1))
            .expect_err("frame step beyond max should fail");
        assert!(err.to_string().contains("frame_step must be between"));
    }
}
