use crate::api::user_context::resolve_user;
use crate::core::blocking;
use crate::i18n;
use crate::path_utils::strip_windows_verbatim_prefix;
use crate::services::chat_media::render_metafile_preview_png;
use crate::services::workspace::USAGE_STATS_RECENT_MAX;
use crate::services::workspace_download_token::{
    self, WorkspaceDownloadToken, TOKEN_KIND_ARCHIVE, TOKEN_KIND_FILE, TOKEN_TTL_S,
};
use crate::services::workspace_file_templates::build_workspace_file_template;
use crate::state::AppState;
use crate::workspace::WorkspaceEntry;
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Multipart, Query, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use bytes::Bytes;
use chrono::{DateTime, Local};
use futures::{Stream, StreamExt};
use serde::{Deserialize, Serialize};
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio_util::io::ReaderStream;
use uuid::Uuid;
use walkdir::WalkDir;
use zip::write::FileOptions;

const MAX_WORKSPACE_UPLOAD_BYTES: u64 = 4 * 1024 * 1024 * 1024;
/// Multipart framing overhead sits on top of the per-file limit.
const MAX_WORKSPACE_MULTIPART_BODY_BYTES: u64 = MAX_WORKSPACE_UPLOAD_BYTES + 1024 * 1024;
const MAX_PATH_DECODE_PASSES: usize = 3;
const WORKSPACE_PUBLIC_PREFIX: &str = "/workspaces/";
const DEFAULT_USAGE_RECENT_LIMIT: usize = 8;

fn workspace_multipart_body_limit() -> usize {
    usize::try_from(MAX_WORKSPACE_MULTIPART_BODY_BYTES).unwrap_or(usize::MAX)
}

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/wunder/workspace",
            get(workspace_list).delete(workspace_delete),
        )
        .route("/wunder/workspace/content", get(workspace_content))
        .route("/wunder/workspace/search", get(workspace_search))
        .route("/wunder/workspace/stats", get(workspace_stats))
        .route(
            "/wunder/workspace/upload",
            post(workspace_upload)
                .put(workspace_upload_stream)
                .layer(DefaultBodyLimit::max(workspace_multipart_body_limit())),
        )
        .route(
            "/wunder/workspace/download/ticket",
            post(workspace_download_ticket),
        )
        .route("/wunder/workspace/dir", post(workspace_dir))
        .route("/wunder/workspace/move", post(workspace_move))
        .route("/wunder/workspace/copy", post(workspace_copy))
        .route("/wunder/workspace/batch", post(workspace_batch))
        .route("/wunder/workspace/clear", post(workspace_clear))
        .route("/wunder/workspace/file", post(workspace_file_update))
        .route("/wunder/workspace/archive", get(workspace_archive))
        .route("/wunder/workspace/download", get(workspace_download))
        .layer(axum::middleware::map_response(no_store_workspace_response))
}

async fn no_store_workspace_response(mut response: Response) -> Response {
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, no-cache, max-age=0, must-revalidate"),
    );
    response
}

async fn workspace_list(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(params): Query<WorkspaceListQuery>,
) -> Result<Json<WorkspaceListResponse>, Response> {
    let resolved = resolve_user(&state, &headers, params.user_id.as_deref()).await?;
    let user_id = resolved.user.user_id;
    let agent_id = normalize_agent_id(params.agent_id.as_deref());
    let workspace_id = resolve_workspace_id(&state, &user_id, agent_id);
    let _root = state
        .workspace
        .ensure_user_root(&workspace_id)
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    if params.refresh_tree {
        state.workspace.refresh_workspace_tree(&workspace_id);
    }
    let normalized = normalize_relative_path(&params.path);
    let target_path = if normalized.is_empty() {
        "."
    } else {
        normalized.as_str()
    };
    let keyword = if params.keyword.trim().is_empty() {
        None
    } else {
        Some(params.keyword.trim())
    };
    let offset = params.offset.max(0) as u64;
    let limit = params.limit.max(0) as u64;
    let (entries, tree_version, current_path, parent, total) = state
        .workspace
        .list_workspace_entries_async(
            &workspace_id,
            target_path,
            keyword,
            offset,
            limit,
            params.sort_by.trim(),
            params.order.trim(),
        )
        .await
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    Ok(Json(WorkspaceListResponse {
        user_id,
        workspace_id,
        path: current_path,
        parent,
        entries,
        tree_version,
        total,
        offset,
        limit,
    }))
}

async fn workspace_stats(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(params): Query<WorkspaceStatsQuery>,
) -> Result<Json<WorkspaceStatsResponse>, Response> {
    let resolved = resolve_user(&state, &headers, params.user_id.as_deref()).await?;
    let user_id = resolved.user.user_id;
    let agent_id = normalize_agent_id(params.agent_id.as_deref());
    let workspace_id = resolve_workspace_id(&state, &user_id, agent_id);
    let _root = state
        .workspace
        .ensure_user_root(&workspace_id)
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    let normalized = normalize_relative_path(&params.path);
    let recent_limit = params
        .recent_limit
        .unwrap_or(DEFAULT_USAGE_RECENT_LIMIT)
        .min(USAGE_STATS_RECENT_MAX);
    let summary = state
        .workspace
        .workspace_usage_summary_async(&workspace_id, &normalized, recent_limit)
        .await
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    Ok(Json(WorkspaceStatsResponse {
        user_id,
        path: normalized,
        files: summary.files,
        dirs: summary.dirs,
        used_bytes: summary.used_bytes,
        truncated: summary.truncated,
        quota_bytes: None,
        recent: summary.recent,
    }))
}

async fn workspace_content(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(params): Query<WorkspaceContentQuery>,
) -> Result<Json<WorkspaceContentResponse>, Response> {
    let public_path = parse_workspace_public_path(&params.path);
    let requested_user_id = public_path
        .as_ref()
        .map(|path| path.workspace_id.as_str())
        .or(params.user_id.as_deref());
    let resolved = resolve_user(&state, &headers, requested_user_id).await?;
    let user_id = resolved.user.user_id;
    let agent_id = normalize_agent_id(params.agent_id.as_deref());
    let workspace_id = public_path
        .as_ref()
        .map(|path| path.workspace_id.clone())
        .unwrap_or_else(|| resolve_workspace_id(&state, &user_id, agent_id));
    let _root = state
        .workspace
        .ensure_user_root(&workspace_id)
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    let normalized = public_path
        .as_ref()
        .map(|path| path.relative_path.clone())
        .unwrap_or_else(|| normalize_relative_path(&params.path));
    if params.refresh_tree {
        state.workspace.refresh_workspace_tree(&workspace_id);
    }
    let tree_version = state.workspace.get_tree_version(&workspace_id);
    let target_path = if normalized.is_empty() {
        ".".to_string()
    } else {
        normalized.clone()
    };
    let (target, target_path) = match public_path.as_ref() {
        Some(public_path) => {
            let target = resolve_public_workspace_target(&state, &workspace_id, public_path);
            // Directory listings and the echoed `path` stay relative to the
            // root the workspace listing APIs resolve against, not to the
            // public physical root.
            let user_root = state.workspace.user_root(&workspace_id);
            let relative = target
                .strip_prefix(&user_root)
                .ok()
                .map(|rel| {
                    let text = rel.to_string_lossy().replace('\\', "/");
                    if text.is_empty() {
                        ".".to_string()
                    } else {
                        text
                    }
                })
                .unwrap_or_else(|| target_path.clone());
            (target, relative)
        }
        None => state
            .workspace
            .resolve_path(&workspace_id, &target_path)
            .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))
            .map(|target| (target, target_path))?,
    };
    if !target.exists() {
        let safe_offset = params.offset.max(0) as u64;
        let safe_limit = params.limit.max(0) as u64;
        if params.allow_missing {
            return Ok(Json(WorkspaceContentResponse {
                user_id,
                workspace_id,
                path: target_path,
                entry_type: "file".to_string(),
                size: 0,
                updated_time: String::new(),
                content: if params.include_content {
                    Some(String::new())
                } else {
                    None
                },
                format_value: "text".to_string(),
                truncated: false,
                entries: Vec::new(),
                tree_version,
                total: 0,
                offset: safe_offset,
                limit: safe_limit,
            }));
        }
        return Err(error_response(
            StatusCode::NOT_FOUND,
            i18n::t("workspace.error.path_not_found"),
        ));
    }
    let metadata = target
        .metadata()
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    let updated_time = format_modified_time(&metadata);
    let safe_depth = params.depth.max(1) as u64;
    let safe_offset = params.offset.max(0) as u64;
    let safe_limit = params.limit.max(0) as u64;

    if metadata.is_dir() {
        let keyword = if params.keyword.trim().is_empty() {
            None
        } else {
            Some(params.keyword.trim())
        };
        let (entries, _tree_version, current_path, _parent, total) = state
            .workspace
            .list_workspace_entries_async(
                &workspace_id,
                &target_path,
                keyword,
                safe_offset,
                safe_limit,
                params.sort_by.trim(),
                params.order.trim(),
            )
            .await
            .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
        let mut content_entries = entries
            .into_iter()
            .map(WorkspaceContentEntry::from)
            .collect::<Vec<_>>();
        if params.include_content && safe_depth > 1 {
            attach_children(
                &state,
                &workspace_id,
                &mut content_entries,
                safe_depth - 1,
                params.sort_by.trim(),
                params.order.trim(),
            )
            .await?;
        }
        let entries = if params.include_content {
            content_entries
        } else {
            Vec::new()
        };
        return Ok(Json(WorkspaceContentResponse {
            user_id,
            workspace_id,
            path: current_path,
            entry_type: "dir".to_string(),
            size: 0,
            updated_time,
            content: None,
            format_value: "dir".to_string(),
            truncated: false,
            entries,
            tree_version,
            total,
            offset: safe_offset,
            limit: safe_limit,
        }));
    }

    let mut content = None;
    let mut truncated = false;
    if params.include_content {
        let mut file = tokio::fs::File::open(&target)
            .await
            .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
        let mut buffer = Vec::new();
        let max_bytes = params.max_bytes.max(0) as usize;
        if max_bytes > 0 {
            let mut limited = file.take((max_bytes + 1) as u64);
            limited
                .read_to_end(&mut buffer)
                .await
                .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
            if buffer.len() > max_bytes {
                truncated = true;
                buffer.truncate(max_bytes);
            }
        } else {
            file.read_to_end(&mut buffer)
                .await
                .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
        }
        content = Some(String::from_utf8_lossy(&buffer).to_string());
    }
    Ok(Json(WorkspaceContentResponse {
        user_id,
        workspace_id,
        path: target_path,
        entry_type: "file".to_string(),
        size: metadata.len(),
        updated_time,
        content,
        format_value: "text".to_string(),
        truncated,
        entries: Vec::new(),
        tree_version,
        total: 0,
        offset: 0,
        limit: 0,
    }))
}

async fn workspace_search(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(params): Query<WorkspaceSearchQuery>,
) -> Result<Json<WorkspaceSearchResponse>, Response> {
    let resolved = resolve_user(&state, &headers, params.user_id.as_deref()).await?;
    let user_id = resolved.user.user_id;
    let agent_id = normalize_agent_id(params.agent_id.as_deref());
    let workspace_id = resolve_workspace_id(&state, &user_id, agent_id);
    state
        .workspace
        .ensure_user_root(&workspace_id)
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    let offset = params.offset.max(0) as u64;
    let limit = params.limit.max(0) as u64;
    let (entries, total) = state
        .workspace
        .search_workspace_entries_async(
            &workspace_id,
            &params.keyword,
            offset,
            limit,
            params.include_files,
            params.include_dirs,
        )
        .await
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    Ok(Json(WorkspaceSearchResponse {
        user_id,
        keyword: params.keyword,
        entries,
        total,
        offset,
        limit,
    }))
}
async fn workspace_upload(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> Result<Json<WorkspaceActionResponse>, Response> {
    if let Some(length) = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok())
    {
        if length > MAX_WORKSPACE_MULTIPART_BODY_BYTES {
            return Err(error_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                i18n::t("workspace.error.upload_too_large"),
            ));
        }
    }

    let mut raw_user_id = String::new();
    let mut raw_agent_id = String::new();
    let mut base_path = String::new();
    let mut relative_paths = Vec::new();
    let mut pending_files = Vec::new();
    let mut temp_dir = None;

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?
    {
        let name = field.name().unwrap_or("").to_string();
        match name.as_str() {
            "user_id" => {
                let value = field
                    .text()
                    .await
                    .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
                if !value.trim().is_empty() {
                    raw_user_id = value.trim().to_string();
                }
            }
            "agent_id" => {
                let value = field
                    .text()
                    .await
                    .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
                if !value.trim().is_empty() {
                    raw_agent_id = value.trim().to_string();
                }
            }
            "path" => {
                base_path = field
                    .text()
                    .await
                    .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
            }
            "relative_paths" => {
                let value = field
                    .text()
                    .await
                    .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
                // 空值也占一个位置：否则后面文件的下标会前移，路径与文件错配。
                relative_paths.push(value.trim().to_string());
            }
            "files" => {
                let filename = field.file_name().unwrap_or("upload").to_string();
                if temp_dir.is_none() {
                    temp_dir =
                        Some(create_temp_upload_dir().map_err(|err| {
                            error_response(StatusCode::BAD_REQUEST, err.to_string())
                        })?);
                }
                let Some(temp_dir_ref) = temp_dir.as_ref() else {
                    return Err(error_response(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        i18n::t("error.internal"),
                    ));
                };
                let temp_path = temp_dir_ref.join(format!("upload_{}", Uuid::new_v4().simple()));
                if let Err(response) =
                    save_multipart_file(field, &temp_path, MAX_WORKSPACE_UPLOAD_BYTES).await
                {
                    let _ = tokio::fs::remove_file(&temp_path).await;
                    cleanup_temp_files(&pending_files, temp_dir.as_ref());
                    return Err(response);
                }
                pending_files.push(PendingUpload {
                    temp_path,
                    filename,
                });
            }
            _ => {}
        }
    }

    let resolved = resolve_user(
        &state,
        &headers,
        if raw_user_id.trim().is_empty() {
            None
        } else {
            Some(raw_user_id.as_str())
        },
    )
    .await?;
    let user_id = resolved.user.user_id;
    let agent_id = normalize_agent_id(Some(raw_agent_id.as_str()));
    let workspace_id = resolve_workspace_id(&state, &user_id, agent_id);
    let root = state
        .workspace
        .ensure_user_root(&workspace_id)
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    let normalized_base = normalize_relative_path(&base_path);
    let target_path = if normalized_base.is_empty() {
        ".".to_string()
    } else {
        normalized_base.clone()
    };
    let target_dir = match state.workspace.resolve_path(&workspace_id, &target_path) {
        Ok(path) => path,
        Err(err) => {
            cleanup_temp_files(&pending_files, temp_dir.as_ref());
            return Err(error_response(StatusCode::BAD_REQUEST, err.to_string()));
        }
    };
    if target_dir.exists() && !target_dir.is_dir() {
        cleanup_temp_files(&pending_files, temp_dir.as_ref());
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            i18n::t("workspace.error.target_not_dir"),
        ));
    }
    tokio::fs::create_dir_all(&target_dir)
        .await
        .map_err(|err| {
            cleanup_temp_files(&pending_files, temp_dir.as_ref());
            error_response(StatusCode::BAD_REQUEST, err.to_string())
        })?;

    let mut uploaded = Vec::new();
    for (index, file) in pending_files.iter().enumerate() {
        let raw_path = relative_paths
            .get(index)
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
            .map(|value| value.to_string())
            .unwrap_or_else(|| file.filename.clone());
        let normalized = raw_path.replace('\\', "/").trim().to_string();
        let normalized = normalized.trim_start_matches('/').to_string();
        if normalized.is_empty() {
            continue;
        }
        let joined = if normalized_base.is_empty() {
            normalized.clone()
        } else {
            Path::new(&normalized_base)
                .join(&normalized)
                .to_string_lossy()
                .replace('\\', "/")
        };
        let dest = match state.workspace.resolve_path(&workspace_id, &joined) {
            Ok(path) => path,
            Err(err) => {
                cleanup_temp_files(&pending_files, temp_dir.as_ref());
                return Err(error_response(StatusCode::BAD_REQUEST, err.to_string()));
            }
        };
        if let Some(parent) = dest.parent() {
            tokio::fs::create_dir_all(parent).await.map_err(|err| {
                cleanup_temp_files(&pending_files, temp_dir.as_ref());
                error_response(StatusCode::BAD_REQUEST, err.to_string())
            })?;
        }
        if dest.exists() && dest.is_dir() {
            cleanup_temp_files(&pending_files, temp_dir.as_ref());
            return Err(error_response(
                StatusCode::BAD_REQUEST,
                i18n::t("workspace.error.target_not_file"),
            ));
        }
        if dest.exists() {
            let _ = tokio::fs::remove_file(&dest).await;
        }
        if tokio::fs::rename(&file.temp_path, &dest).await.is_err() {
            tokio::fs::copy(&file.temp_path, &dest)
                .await
                .map_err(|err| {
                    cleanup_temp_files(&pending_files, temp_dir.as_ref());
                    error_response(StatusCode::BAD_REQUEST, err.to_string())
                })?;
            let _ = tokio::fs::remove_file(&file.temp_path).await;
        }
        if let Ok(relative) = dest.strip_prefix(&root) {
            uploaded.push(relative.to_string_lossy().replace('\\', "/"));
        } else {
            uploaded.push(joined);
        }
    }

    state.workspace.refresh_workspace_tree(&workspace_id);
    let tree_version = state.workspace.get_tree_version(&workspace_id);
    cleanup_temp_files(&pending_files, temp_dir.as_ref());
    Ok(Json(WorkspaceActionResponse {
        ok: true,
        message: i18n::t("message.upload_success"),
        tree_version,
        files: uploaded,
    }))
}

#[derive(Debug, Deserialize)]
struct WorkspaceUploadStreamQuery {
    #[serde(default)]
    user_id: Option<String>,
    #[serde(default)]
    agent_id: Option<String>,
    #[serde(default)]
    path: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    relative_path: String,
}

/// Raw-body workspace upload (cloud frontend): streams the request body
/// straight into a hidden temp file beside the destination and renames it
/// atomically, so a large file never passes through multipart parsing, a
/// browser Blob, or a second temp-filesystem copy.
async fn workspace_upload_stream(
    State(state): State<Arc<AppState>>,
    Query(params): Query<WorkspaceUploadStreamQuery>,
    request: Request,
) -> Result<Json<WorkspaceActionResponse>, Response> {
    let headers = request.headers().clone();
    let resolved = resolve_user(&state, &headers, params.user_id.as_deref()).await?;
    let user_id = resolved.user.user_id;
    let agent_id = normalize_agent_id(params.agent_id.as_deref());
    let workspace_id = resolve_workspace_id(&state, &user_id, agent_id);
    let declared = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok());
    if declared.is_some_and(|length| length > MAX_WORKSPACE_UPLOAD_BYTES) {
        return Err(error_response(
            StatusCode::PAYLOAD_TOO_LARGE,
            i18n::t("workspace.error.upload_too_large"),
        ));
    }
    let root = state
        .workspace
        .ensure_user_root(&workspace_id)
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    let normalized_base = normalize_relative_path(&params.path);
    let target_path = if normalized_base.is_empty() {
        ".".to_string()
    } else {
        normalized_base.clone()
    };
    let target_dir = state
        .workspace
        .resolve_path(&workspace_id, &target_path)
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    if target_dir.exists() && !target_dir.is_dir() {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            i18n::t("workspace.error.target_not_dir"),
        ));
    }
    tokio::fs::create_dir_all(&target_dir)
        .await
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    let name = params.name.trim();
    if name.is_empty() {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            i18n::t("workspace.error.file_path_required"),
        ));
    }
    let raw_path = if params.relative_path.trim().is_empty() {
        name
    } else {
        params.relative_path.trim()
    };
    let normalized = raw_path.trim().replace('\\', "/");
    let normalized = normalized.trim_start_matches('/');
    if normalized.is_empty() {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            i18n::t("workspace.error.file_path_required"),
        ));
    }
    let joined = if normalized_base.is_empty() {
        normalized.to_string()
    } else {
        format!("{normalized_base}/{normalized}")
    };
    let dest = state
        .workspace
        .resolve_path(&workspace_id, &joined)
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    if dest.exists() && dest.is_dir() {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            i18n::t("workspace.error.target_not_file"),
        ));
    }
    let parent = dest.parent().map(Path::to_path_buf).ok_or_else(|| {
        error_response(
            StatusCode::BAD_REQUEST,
            i18n::t("workspace.error.path_required"),
        )
    })?;
    tokio::fs::create_dir_all(&parent)
        .await
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    let temp_path = parent.join(format!(".wunder-upload-{}.part", Uuid::new_v4().simple()));
    if let Err(response) = stream_upload_body(
        request.into_body(),
        &temp_path,
        declared,
        MAX_WORKSPACE_UPLOAD_BYTES,
    )
    .await
    {
        let _ = tokio::fs::remove_file(&temp_path).await;
        return Err(response);
    }
    if dest.exists() {
        let _ = tokio::fs::remove_file(&dest).await;
    }
    if tokio::fs::rename(&temp_path, &dest).await.is_err() {
        if let Err(err) = tokio::fs::copy(&temp_path, &dest).await {
            let _ = tokio::fs::remove_file(&temp_path).await;
            return Err(error_response(StatusCode::BAD_REQUEST, err.to_string()));
        }
        let _ = tokio::fs::remove_file(&temp_path).await;
    }
    let uploaded = dest
        .strip_prefix(&root)
        .map(|relative| relative.to_string_lossy().replace('\\', "/"))
        .unwrap_or(joined);
    state.workspace.refresh_workspace_tree(&workspace_id);
    let tree_version = state.workspace.get_tree_version(&workspace_id);
    Ok(Json(WorkspaceActionResponse {
        ok: true,
        message: i18n::t("message.upload_success"),
        tree_version,
        files: vec![uploaded],
    }))
}

async fn stream_upload_body(
    body: Body,
    target: &Path,
    declared: Option<u64>,
    max_bytes: u64,
) -> Result<u64, Response> {
    let mut file = tokio::fs::File::create(target)
        .await
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    let mut stream = body.into_data_stream();
    let mut written = 0u64;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|err| {
            error_response(
                StatusCode::BAD_REQUEST,
                format!("{}: {err}", i18n::t("workspace.error.upload_interrupted")),
            )
        })?;
        written = written.saturating_add(chunk.len() as u64);
        if written > max_bytes {
            return Err(error_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                i18n::t("workspace.error.upload_too_large"),
            ));
        }
        file.write_all(&chunk)
            .await
            .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    }
    file.flush()
        .await
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    drop(file);
    if let Some(declared) = declared {
        if written != declared {
            return Err(error_response(
                StatusCode::BAD_REQUEST,
                i18n::t("workspace.error.upload_interrupted"),
            ));
        }
    }
    Ok(written)
}

async fn workspace_dir(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(request): Json<WorkspaceDirRequest>,
) -> Result<Json<WorkspaceActionResponse>, Response> {
    let normalized = normalize_relative_path(&request.path);
    if normalized.is_empty() {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            i18n::t("workspace.error.dir_path_required"),
        ));
    }
    let resolved = resolve_user(&state, &headers, request.user_id.as_deref()).await?;
    let user_id = resolved.user.user_id;
    let agent_id = normalize_agent_id(request.agent_id.as_deref());
    let workspace_id = resolve_workspace_id(&state, &user_id, agent_id);
    state
        .workspace
        .ensure_user_root(&workspace_id)
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    let target_dir = state
        .workspace
        .resolve_path(&workspace_id, &normalized)
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    if target_dir.exists() && !target_dir.is_dir() {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            i18n::t("workspace.error.target_exists_not_dir"),
        ));
    }
    tokio::fs::create_dir_all(&target_dir)
        .await
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    state.workspace.refresh_workspace_tree(&workspace_id);
    let tree_version = state.workspace.get_tree_version(&workspace_id);
    Ok(Json(WorkspaceActionResponse {
        ok: true,
        message: i18n::t("workspace.message.dir_created"),
        tree_version,
        files: vec![normalized],
    }))
}

async fn workspace_move(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(request): Json<WorkspaceMoveRequest>,
) -> Result<Json<WorkspaceActionResponse>, Response> {
    let source = normalize_relative_path(&request.source);
    let destination = normalize_relative_path(&request.destination);
    if source.is_empty() {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            i18n::t("workspace.error.source_path_required"),
        ));
    }
    if destination.is_empty() {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            i18n::t("workspace.error.destination_path_required"),
        ));
    }
    let resolved = resolve_user(&state, &headers, request.user_id.as_deref()).await?;
    let user_id = resolved.user.user_id;
    let agent_id = normalize_agent_id(request.agent_id.as_deref());
    let workspace_id = resolve_workspace_id(&state, &user_id, agent_id);
    state
        .workspace
        .ensure_user_root(&workspace_id)
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    if source == destination {
        let tree_version = state.workspace.get_tree_version(&workspace_id);
        return Ok(Json(WorkspaceActionResponse {
            ok: true,
            message: i18n::t("workspace.message.path_unchanged"),
            tree_version,
            files: vec![destination],
        }));
    }
    let source_path = state
        .workspace
        .resolve_path(&workspace_id, &source)
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    let destination_path = state
        .workspace
        .resolve_path(&workspace_id, &destination)
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    if !source_path.exists() {
        return Err(error_response(
            StatusCode::NOT_FOUND,
            i18n::t("workspace.error.source_not_found"),
        ));
    }
    if destination_path.exists() {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            i18n::t("workspace.error.destination_exists"),
        ));
    }
    if let Some(parent) = destination_path.parent() {
        if !parent.exists() || !parent.is_dir() {
            return Err(error_response(
                StatusCode::BAD_REQUEST,
                i18n::t("workspace.error.destination_parent_missing"),
            ));
        }
    }
    if source_path.is_dir() && destination_path.strip_prefix(&source_path).is_ok() {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            i18n::t("workspace.error.move_to_self_or_child"),
        ));
    }
    tokio::fs::rename(&source_path, &destination_path)
        .await
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    state.workspace.refresh_workspace_tree(&workspace_id);
    let tree_version = state.workspace.get_tree_version(&workspace_id);
    Ok(Json(WorkspaceActionResponse {
        ok: true,
        message: i18n::t("workspace.message.moved"),
        tree_version,
        files: vec![destination],
    }))
}
async fn workspace_copy(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(request): Json<WorkspaceCopyRequest>,
) -> Result<Json<WorkspaceActionResponse>, Response> {
    let source = normalize_relative_path(&request.source);
    let destination = normalize_relative_path(&request.destination);
    if source.is_empty() {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            i18n::t("workspace.error.source_path_required"),
        ));
    }
    if destination.is_empty() {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            i18n::t("workspace.error.destination_path_required"),
        ));
    }
    if source == destination {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            i18n::t("workspace.error.source_destination_same"),
        ));
    }
    let resolved = resolve_user(&state, &headers, request.user_id.as_deref()).await?;
    let user_id = resolved.user.user_id;
    let agent_id = normalize_agent_id(request.agent_id.as_deref());
    let workspace_id = resolve_workspace_id(&state, &user_id, agent_id);
    state
        .workspace
        .ensure_user_root(&workspace_id)
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    let source_path = state
        .workspace
        .resolve_path(&workspace_id, &source)
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    let destination_path = state
        .workspace
        .resolve_path(&workspace_id, &destination)
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    if !source_path.exists() {
        return Err(error_response(
            StatusCode::NOT_FOUND,
            i18n::t("workspace.error.source_not_found"),
        ));
    }
    if destination_path.exists() {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            i18n::t("workspace.error.destination_exists"),
        ));
    }
    if let Some(parent) = destination_path.parent() {
        if !parent.exists() || !parent.is_dir() {
            return Err(error_response(
                StatusCode::BAD_REQUEST,
                i18n::t("workspace.error.destination_parent_missing"),
            ));
        }
    }
    if source_path.is_dir() && destination_path.strip_prefix(&source_path).is_ok() {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            i18n::t("workspace.error.copy_to_self_or_child"),
        ));
    }
    if source_path.is_dir() {
        let source_path = source_path.clone();
        let destination_path = destination_path.clone();
        blocking::run_fs("api.workspace.copy_dir", move || {
            Ok(copy_dir_all(&source_path, &destination_path)?)
        })
        .await
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    } else {
        tokio::fs::copy(&source_path, &destination_path)
            .await
            .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    }
    state.workspace.refresh_workspace_tree(&workspace_id);
    let tree_version = state.workspace.get_tree_version(&workspace_id);
    Ok(Json(WorkspaceActionResponse {
        ok: true,
        message: i18n::t("workspace.message.copied"),
        tree_version,
        files: vec![destination],
    }))
}

async fn workspace_batch(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(request): Json<WorkspaceBatchRequest>,
) -> Result<Json<WorkspaceBatchResponse>, Response> {
    if request.paths.is_empty() {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            i18n::t("workspace.error.batch_paths_missing"),
        ));
    }
    let resolved = resolve_user(&state, &headers, request.user_id.as_deref()).await?;
    let user_id = resolved.user.user_id;
    let agent_id = normalize_agent_id(request.agent_id.as_deref());
    let workspace_id = resolve_workspace_id(&state, &user_id, agent_id);
    let root = state
        .workspace
        .ensure_user_root(&workspace_id)
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    let action = request.action.trim().to_string();
    let mut destination_path = None;
    if action == "move" || action == "copy" {
        let destination_root =
            normalize_relative_path(request.destination.as_deref().unwrap_or(""));
        let resolved = state
            .workspace
            .resolve_path(
                &workspace_id,
                if destination_root.is_empty() {
                    "."
                } else {
                    &destination_root
                },
            )
            .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
        if !resolved.exists() || !resolved.is_dir() {
            return Err(error_response(
                StatusCode::BAD_REQUEST,
                i18n::t("workspace.error.destination_dir_missing"),
            ));
        }
        destination_path = Some(resolved);
    }

    let mut succeeded = Vec::new();
    let mut failed = Vec::new();

    for raw_path in &request.paths {
        let normalized = normalize_relative_path(raw_path);
        if normalized.is_empty() {
            failed.push(WorkspaceBatchFailure {
                path: raw_path.clone(),
                message: i18n::t("workspace.error.path_required"),
            });
            continue;
        }
        let source_path = match state.workspace.resolve_path(&workspace_id, &normalized) {
            Ok(path) => path,
            Err(err) => {
                failed.push(WorkspaceBatchFailure {
                    path: normalized.clone(),
                    message: err.to_string(),
                });
                continue;
            }
        };
        if !source_path.exists() {
            failed.push(WorkspaceBatchFailure {
                path: normalized.clone(),
                message: i18n::t("workspace.error.path_not_found"),
            });
            continue;
        }

        if action == "delete" {
            let result = if source_path.is_dir() {
                tokio::fs::remove_dir_all(&source_path).await
            } else {
                tokio::fs::remove_file(&source_path).await
            };
            if let Err(err) = result {
                failed.push(WorkspaceBatchFailure {
                    path: normalized.clone(),
                    message: err.to_string(),
                });
            } else {
                succeeded.push(normalized.clone());
            }
            continue;
        }

        if action != "move" && action != "copy" {
            failed.push(WorkspaceBatchFailure {
                path: normalized.clone(),
                message: i18n::t("workspace.error.batch_action_unsupported"),
            });
            continue;
        }

        let destination_base = match destination_path.as_ref() {
            Some(path) => path,
            None => {
                failed.push(WorkspaceBatchFailure {
                    path: normalized.clone(),
                    message: i18n::t("workspace.error.destination_unready"),
                });
                continue;
            }
        };
        let entry_name = source_path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("item");
        let target_path = destination_base.join(entry_name);
        if target_path.exists() {
            failed.push(WorkspaceBatchFailure {
                path: normalized.clone(),
                message: i18n::t("workspace.error.destination_exists"),
            });
            continue;
        }
        if source_path.is_dir() && target_path.strip_prefix(&source_path).is_ok() {
            failed.push(WorkspaceBatchFailure {
                path: normalized.clone(),
                message: i18n::t("workspace.error.move_to_self_or_child"),
            });
            continue;
        }
        let result = if action == "move" {
            tokio::fs::rename(&source_path, &target_path).await
        } else if source_path.is_dir() {
            let source_path = source_path.clone();
            let target_path = target_path.clone();
            blocking::run_fs("api.workspace.batch_copy_dir", move || {
                Ok(copy_dir_all(&source_path, &target_path)?)
            })
            .await
            .map_err(|err| io::Error::other(err.to_string()))
        } else {
            tokio::fs::copy(&source_path, &target_path)
                .await
                .map(|_| ())
        };
        if let Err(err) = result {
            failed.push(WorkspaceBatchFailure {
                path: normalized.clone(),
                message: err.to_string(),
            });
            continue;
        }
        if let Ok(relative) = target_path.strip_prefix(&root) {
            succeeded.push(relative.to_string_lossy().replace('\\', "/"));
        } else {
            succeeded.push(target_path.to_string_lossy().replace('\\', "/"));
        }
    }

    state.workspace.refresh_workspace_tree(&workspace_id);
    let tree_version = state.workspace.get_tree_version(&workspace_id);
    let ok = failed.is_empty();
    let message = if ok {
        i18n::t("workspace.message.batch_success")
    } else {
        i18n::t("workspace.message.batch_partial")
    };
    Ok(Json(WorkspaceBatchResponse {
        ok,
        message,
        tree_version,
        succeeded,
        failed,
    }))
}
async fn workspace_file_update(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(request): Json<WorkspaceFileUpdateRequest>,
) -> Result<Json<WorkspaceActionResponse>, Response> {
    let normalized = normalize_relative_path(&request.path);
    if normalized.is_empty() {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            i18n::t("workspace.error.file_path_required"),
        ));
    }
    let resolved = resolve_user(&state, &headers, request.user_id.as_deref()).await?;
    let user_id = resolved.user.user_id;
    let agent_id = normalize_agent_id(request.agent_id.as_deref());
    let workspace_id = resolve_workspace_id(&state, &user_id, agent_id);
    state
        .workspace
        .ensure_user_root(&workspace_id)
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    let target = state
        .workspace
        .resolve_path(&workspace_id, &normalized)
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    if target.exists() {
        if !target.is_file() {
            return Err(error_response(
                StatusCode::BAD_REQUEST,
                i18n::t("workspace.error.target_not_file"),
            ));
        }
    } else if !request.create_if_missing {
        return Err(error_response(
            StatusCode::NOT_FOUND,
            i18n::t("error.file_not_found"),
        ));
    } else if let Some(parent) = target.parent() {
        if !parent.exists() || !parent.is_dir() {
            return Err(error_response(
                StatusCode::BAD_REQUEST,
                i18n::t("workspace.error.destination_parent_missing"),
            ));
        }
    }
    if let Some(template_bytes) = build_workspace_file_template(&normalized, &request.content) {
        tokio::fs::write(&target, template_bytes)
            .await
            .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    } else {
        tokio::fs::write(&target, request.content.as_bytes())
            .await
            .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    }
    state.workspace.refresh_workspace_tree(&workspace_id);
    let tree_version = state.workspace.get_tree_version(&workspace_id);
    Ok(Json(WorkspaceActionResponse {
        ok: true,
        message: i18n::t("workspace.message.file_saved"),
        tree_version,
        files: vec![normalized],
    }))
}

async fn workspace_archive(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(params): Query<WorkspaceArchiveQuery>,
) -> Result<Response, Response> {
    let (workspace_id, normalized, public_path) = if let Some(download_token) = params
        .download_token
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        let token = workspace_download_token::verify_token(download_token, TOKEN_KIND_ARCHIVE)
            .map_err(|err| {
                error_response(StatusCode::UNAUTHORIZED, format!("invalid token: {err}"))
            })?;
        let public = token.public_path.then(|| WorkspacePublicPath {
            workspace_id: token.workspace_id.clone(),
            relative_path: token.relative_path.clone(),
        });
        (token.workspace_id, token.relative_path, public)
    } else {
        let resolved = resolve_user(&state, &headers, params.user_id.as_deref()).await?;
        let user_id = resolved.user.user_id;
        let agent_id = normalize_agent_id(params.agent_id.as_deref());
        (
            resolve_workspace_id(&state, &user_id, agent_id),
            normalize_relative_path(&params.path.unwrap_or_default()),
            None,
        )
    };
    let root = state
        .workspace
        .ensure_user_root(&workspace_id)
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    if !root.exists() || !root.is_dir() {
        return Err(error_response(
            StatusCode::NOT_FOUND,
            i18n::t("workspace.error.workspace_not_found"),
        ));
    }
    let (target, base_root, filename_prefix) = if let Some(public_path) = public_path.as_ref() {
        let target = resolve_public_workspace_target(&state, &workspace_id, public_path);
        if !target.exists() {
            return Err(error_response(
                StatusCode::NOT_FOUND,
                i18n::t("workspace.error.path_not_found"),
            ));
        }
        let base_root = target
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| root.clone());
        let filename_prefix = target
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("workspace")
            .to_string();
        (target, base_root, filename_prefix)
    } else if normalized.is_empty() {
        (
            root.clone(),
            root.clone(),
            format!("workspace_{workspace_id}"),
        )
    } else {
        let target = state
            .workspace
            .resolve_path(&workspace_id, &normalized)
            .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
        if !target.exists() {
            return Err(error_response(
                StatusCode::NOT_FOUND,
                i18n::t("workspace.error.path_not_found"),
            ));
        }
        let base_root = target
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| root.clone());
        let filename_prefix = target
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("workspace")
            .to_string();
        (target, base_root, filename_prefix)
    };

    let archive_path = create_temp_archive_file()
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    let archive_path_clone = archive_path.clone();
    let target_clone = target.clone();
    let base_clone = base_root.clone();
    blocking::run_fs("api.workspace.archive", move || {
        Ok(build_archive(
            &archive_path_clone,
            &target_clone,
            &base_clone,
        )?)
    })
    .await
    .map_err(|err| {
        let _ = std::fs::remove_file(&archive_path);
        error_response(StatusCode::BAD_REQUEST, err.to_string())
    })?;

    let filename = if filename_prefix.to_lowercase().ends_with(".zip") {
        filename_prefix
    } else {
        format!("{filename_prefix}.zip")
    };
    let file = tokio::fs::File::open(&archive_path)
        .await
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    let length = file.metadata().await.map(|meta| meta.len()).unwrap_or(0);
    let stream = TempFileStream::new(archive_path.clone(), ReaderStream::new(file));
    let mut response = stream_response(stream, &filename, "application/zip");
    let response_headers = response.headers_mut();
    response_headers.insert(header::CONTENT_LENGTH, HeaderValue::from(length));
    response_headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("none"));
    Ok(response)
}

#[derive(Debug, Deserialize)]
struct WorkspaceDownloadTicketRequest {
    #[serde(default)]
    user_id: Option<String>,
    #[serde(default)]
    agent_id: Option<String>,
    #[serde(default)]
    path: String,
    #[serde(default)]
    archive: bool,
}

#[derive(Debug, Serialize)]
struct WorkspaceDownloadTicketResponse {
    token: String,
    expires_in: u64,
    filename: String,
}

fn resolve_ticket_target(
    state: &AppState,
    workspace_id: &str,
    relative_path: &str,
    public_path: bool,
) -> Result<PathBuf, Response> {
    state
        .workspace
        .ensure_user_root(workspace_id)
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    if public_path {
        let public = WorkspacePublicPath {
            workspace_id: workspace_id.to_string(),
            relative_path: relative_path.to_string(),
        };
        Ok(resolve_public_workspace_target(
            state,
            workspace_id,
            &public,
        ))
    } else {
        state
            .workspace
            .resolve_path(workspace_id, relative_path)
            .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))
    }
}

fn archive_filename(workspace_id: &str, relative_path: &str, target: &Path) -> String {
    let prefix = if relative_path.is_empty() {
        format!("workspace_{workspace_id}")
    } else {
        target
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("workspace")
            .to_string()
    };
    if prefix.to_lowercase().ends_with(".zip") {
        prefix
    } else {
        format!("{prefix}.zip")
    }
}

/// Exchange authenticated credentials for a short-lived, path-scoped download
/// ticket so the browser download manager can stream the file without the
/// page holding its bytes in memory.
async fn workspace_download_ticket(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(request): Json<WorkspaceDownloadTicketRequest>,
) -> Result<Json<WorkspaceDownloadTicketResponse>, Response> {
    let resolved = resolve_user(&state, &headers, request.user_id.as_deref()).await?;
    let public_path = parse_workspace_public_path(&request.path);
    let workspace_id = public_path
        .as_ref()
        .map(|path| path.workspace_id.clone())
        .unwrap_or_else(|| {
            resolve_workspace_id(
                &state,
                &resolved.user.user_id,
                normalize_agent_id(request.agent_id.as_deref()),
            )
        });
    let relative_path = public_path
        .as_ref()
        .map(|path| path.relative_path.clone())
        .unwrap_or_else(|| normalize_relative_path(&request.path));
    if !request.archive && relative_path.is_empty() {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            i18n::t("workspace.error.path_required"),
        ));
    }
    let target =
        resolve_ticket_target(&state, &workspace_id, &relative_path, public_path.is_some())?;
    let (kind, filename) = if request.archive {
        if !target.exists() {
            return Err(error_response(
                StatusCode::NOT_FOUND,
                i18n::t("workspace.error.path_not_found"),
            ));
        }
        (
            TOKEN_KIND_ARCHIVE,
            archive_filename(&workspace_id, &relative_path, &target),
        )
    } else {
        if !target.exists() || !target.is_file() {
            return Err(error_response(
                StatusCode::NOT_FOUND,
                i18n::t("error.file_not_found"),
            ));
        }
        (
            TOKEN_KIND_FILE,
            target
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("download")
                .to_string(),
        )
    };
    let token = WorkspaceDownloadToken {
        kind: kind.to_string(),
        user_id: resolved.user.user_id,
        workspace_id,
        relative_path,
        public_path: public_path.is_some(),
        exp: workspace_download_token::now_s().saturating_add(TOKEN_TTL_S),
    };
    let signed = workspace_download_token::sign_token(&token)
        .map_err(|err| error_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?;
    Ok(Json(WorkspaceDownloadTicketResponse {
        token: signed,
        expires_in: TOKEN_TTL_S,
        filename,
    }))
}

fn parse_single_range(header: &str, total: u64) -> Option<Result<(u64, u64), ()>> {
    if total == 0 {
        return None;
    }
    let spec = header.trim().strip_prefix("bytes=")?.trim();
    if spec.is_empty() || spec.contains(',') {
        return None;
    }
    let (start_text, end_text) = spec.split_once('-')?;
    if start_text.trim().is_empty() {
        let suffix = end_text.trim().parse::<u64>().ok()?;
        if suffix == 0 {
            return Some(Err(()));
        }
        let start = total.saturating_sub(suffix);
        return Some(Ok((start, total - 1)));
    }
    let start = start_text.trim().parse::<u64>().ok()?;
    let end = if end_text.trim().is_empty() {
        total - 1
    } else {
        end_text.trim().parse::<u64>().ok()?
    };
    if start >= total || start > end {
        return Some(Err(()));
    }
    Some(Ok((start, end.min(total - 1))))
}

async fn workspace_download(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(params): Query<WorkspaceDownloadQuery>,
) -> Result<Response, Response> {
    let target = if let Some(download_token) = params
        .download_token
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        let token = workspace_download_token::verify_token(download_token, TOKEN_KIND_FILE)
            .map_err(|err| {
                error_response(StatusCode::UNAUTHORIZED, format!("invalid token: {err}"))
            })?;
        let target = resolve_ticket_target(
            &state,
            &token.workspace_id,
            &token.relative_path,
            token.public_path,
        )?;
        if !target.exists() || !target.is_file() {
            return Err(error_response(
                StatusCode::NOT_FOUND,
                i18n::t("error.file_not_found"),
            ));
        }
        target
    } else {
        let public_path = parse_workspace_public_path(&params.path);
        let requested_user_id = public_path
            .as_ref()
            .map(|path| path.workspace_id.as_str())
            .or(params.user_id.as_deref());
        let resolved = resolve_user(&state, &headers, requested_user_id).await?;
        let user_id = resolved.user.user_id;
        let agent_id = normalize_agent_id(params.agent_id.as_deref());
        let workspace_id = public_path
            .as_ref()
            .map(|path| path.workspace_id.clone())
            .unwrap_or_else(|| resolve_workspace_id(&state, &user_id, agent_id));
        let normalized = public_path
            .as_ref()
            .map(|path| path.relative_path.clone())
            .unwrap_or_else(|| normalize_relative_path(&params.path));
        if normalized.is_empty() {
            return Err(error_response(
                StatusCode::BAD_REQUEST,
                i18n::t("workspace.error.path_required"),
            ));
        }
        state
            .workspace
            .ensure_user_root(&workspace_id)
            .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
        // A public path already includes the cloud user's `workspace` segment;
        // `resolve_public_workspace_target` maps it through the public root so the
        // `workspace` level is not duplicated on the physical path.
        let target = match public_path.as_ref() {
            Some(public_path) => {
                resolve_public_workspace_target(&state, &workspace_id, public_path)
            }
            None => state
                .workspace
                .resolve_path(&workspace_id, &normalized)
                .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?,
        };
        if !target.exists() || !target.is_file() {
            return Err(error_response(
                StatusCode::NOT_FOUND,
                i18n::t("error.file_not_found"),
            ));
        }
        target
    };
    let filename = target
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("download");
    if params
        .preview
        .as_deref()
        .is_some_and(|value| value.eq_ignore_ascii_case("png"))
    {
        let preview = render_metafile_preview_png(&target)
            .await
            .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
        let preview_name = Path::new(filename)
            .file_stem()
            .and_then(|name| name.to_str())
            .filter(|name| !name.trim().is_empty())
            .map(|name| format!("{name}.png"))
            .unwrap_or_else(|| "preview.png".to_string());
        return Ok(bytes_response(preview, &preview_name, "image/png"));
    }
    let total = tokio::fs::metadata(&target)
        .await
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?
        .len();
    let mut file = tokio::fs::File::open(&target)
        .await
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    let content_type = workspace_download_content_type(filename);
    if let Some(range_header) = headers
        .get(header::RANGE)
        .and_then(|value| value.to_str().ok())
    {
        match parse_single_range(range_header, total) {
            Some(Ok((start, end))) => {
                file.seek(std::io::SeekFrom::Start(start))
                    .await
                    .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
                let length = end - start + 1;
                let stream = ReaderStream::new(file.take(length));
                let mut response = stream_response(stream, filename, content_type);
                *response.status_mut() = StatusCode::PARTIAL_CONTENT;
                let response_headers = response.headers_mut();
                response_headers.insert(header::CONTENT_LENGTH, HeaderValue::from(length));
                response_headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
                if let Ok(value) = HeaderValue::from_str(&format!("bytes {start}-{end}/{total}")) {
                    response_headers.insert(header::CONTENT_RANGE, value);
                }
                return Ok(response);
            }
            Some(Err(())) => {
                let mut response = error_response(
                    StatusCode::RANGE_NOT_SATISFIABLE,
                    i18n::t("workspace.error.path_not_found"),
                );
                if let Ok(value) = HeaderValue::from_str(&format!("bytes */{total}")) {
                    response.headers_mut().insert(header::CONTENT_RANGE, value);
                }
                return Ok(response);
            }
            None => {}
        }
    }
    let stream = ReaderStream::new(file);
    let mut response = stream_response(stream, filename, content_type);
    let response_headers = response.headers_mut();
    response_headers.insert(header::CONTENT_LENGTH, HeaderValue::from(total));
    response_headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    Ok(response)
}

async fn workspace_clear(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(params): Json<WorkspaceClearRequest>,
) -> Result<Json<WorkspaceActionResponse>, Response> {
    let resolved = resolve_user(&state, &headers, params.user_id.as_deref()).await?;
    let agent_id = normalize_agent_id(params.agent_id.as_deref());
    let workspace_id = resolve_workspace_id(&state, &resolved.user.user_id, agent_id);
    let root = state
        .workspace
        .ensure_user_root(&workspace_id)
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    let result: io::Result<()> = async {
        let mut entries = tokio::fs::read_dir(&root).await?;
        while let Some(entry) = entries.next_entry().await? {
            if entry.file_type().await?.is_dir() {
                tokio::fs::remove_dir_all(entry.path()).await?;
            } else {
                tokio::fs::remove_file(entry.path()).await?;
            }
        }
        Ok(())
    }
    .await;
    // Invalidate the tree even when only part of the contents could be removed.
    state.workspace.refresh_workspace_tree(&workspace_id);
    result.map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    Ok(Json(WorkspaceActionResponse {
        ok: true,
        message: i18n::t("message.deleted"),
        tree_version: state.workspace.get_tree_version(&workspace_id),
        files: Vec::new(),
    }))
}

async fn workspace_delete(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(params): Query<WorkspaceDeleteQuery>,
) -> Result<Json<WorkspaceActionResponse>, Response> {
    let resolved = resolve_user(&state, &headers, params.user_id.as_deref()).await?;
    let user_id = resolved.user.user_id;
    let agent_id = normalize_agent_id(params.agent_id.as_deref());
    let workspace_id = resolve_workspace_id(&state, &user_id, agent_id);
    let normalized = normalize_relative_path(&params.path);
    if normalized.is_empty() {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            i18n::t("workspace.error.delete_root_forbidden"),
        ));
    }
    state
        .workspace
        .ensure_user_root(&workspace_id)
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    let target = state
        .workspace
        .resolve_path(&workspace_id, &normalized)
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    if !target.exists() {
        return Err(error_response(
            StatusCode::NOT_FOUND,
            i18n::t("workspace.error.path_not_found"),
        ));
    }
    if target.is_dir() {
        tokio::fs::remove_dir_all(&target)
            .await
            .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    } else {
        tokio::fs::remove_file(&target)
            .await
            .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    }
    state.workspace.refresh_workspace_tree(&workspace_id);
    let tree_version = state.workspace.get_tree_version(&workspace_id);
    Ok(Json(WorkspaceActionResponse {
        ok: true,
        message: i18n::t("message.deleted"),
        tree_version,
        files: Vec::new(),
    }))
}
fn attach_children<'a>(
    state: &'a Arc<AppState>,
    workspace_id: &'a str,
    entries: &'a mut [WorkspaceContentEntry],
    remaining_depth: u64,
    sort_by: &'a str,
    order: &'a str,
) -> Pin<Box<dyn Future<Output = Result<(), Response>> + Send + 'a>> {
    Box::pin(async move {
        if remaining_depth == 0 {
            return Ok(());
        }
        for entry in entries {
            if entry.entry_type != "dir" {
                continue;
            }
            let (children, _tree_version, _current, _parent, _total) = state
                .workspace
                .list_workspace_entries_async(workspace_id, &entry.path, None, 0, 0, sort_by, order)
                .await
                .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
            let mut converted = children
                .into_iter()
                .map(WorkspaceContentEntry::from)
                .collect::<Vec<_>>();
            if remaining_depth > 1 {
                attach_children(
                    state,
                    workspace_id,
                    &mut converted,
                    remaining_depth - 1,
                    sort_by,
                    order,
                )
                .await?;
            }
            entry.children = converted;
        }
        Ok(())
    })
}

fn normalize_relative_path(value: &str) -> String {
    let trimmed = strip_windows_verbatim_prefix(value).replace('\\', "/");
    let trimmed = trimmed.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == "/" {
        return String::new();
    }
    let trimmed = if let Some(stripped) = trimmed.strip_prefix('/') {
        if stripped.len() >= 3
            && stripped.as_bytes()[1] == b':'
            && stripped.as_bytes()[2] == b'/'
            && stripped.as_bytes()[0].is_ascii_alphabetic()
        {
            stripped
        } else {
            trimmed.trim_start_matches('/')
        }
    } else {
        trimmed
    };
    trimmed.to_string()
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct WorkspacePublicPath {
    workspace_id: String,
    relative_path: String,
}

fn parse_workspace_public_path(value: &str) -> Option<WorkspacePublicPath> {
    let decoded = percent_decode_path(value);
    let normalized = strip_windows_verbatim_prefix(&decoded)
        .replace('\\', "/")
        .trim()
        .to_string();
    let normalized = normalized.strip_prefix("./").unwrap_or(&normalized);
    let rest = normalized
        .strip_prefix(WORKSPACE_PUBLIC_PREFIX)
        .or_else(|| normalized.strip_prefix("workspaces/"))?;
    let mut parts = rest.split('/');
    let workspace_id = parts.next()?.trim();
    if workspace_id.is_empty()
        || !workspace_id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
    {
        return None;
    }
    let relative_path =
        normalize_public_workspace_relative_path(&parts.collect::<Vec<_>>().join("/"))?;
    Some(WorkspacePublicPath {
        workspace_id: workspace_id.to_string(),
        relative_path,
    })
}

fn normalize_public_workspace_relative_path(value: &str) -> Option<String> {
    let mut segments = Vec::new();
    for segment in value.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment == ".." {
            return None;
        }
        segments.push(segment);
    }
    if segments.is_empty() {
        return None;
    }
    Some(segments.join("/"))
}

/// A public path already includes the cloud user's `workspace` segment:
/// `/workspaces/<user>/workspace/file`. Resolve it through the public-root
/// mapping instead of treating `workspace/file` as relative to the current
/// workspace, which would produce `workspace/workspace/file`.
///
/// References written by the model may omit that segment (`/workspaces/<user>/temp/x.png`)
/// or still carry a scoped suffix the flat cloud layout no longer uses
/// (`/workspaces/<user>__c__1/temp/x.png`). Both used to 404 and surface as
/// 「该文件已被移除」, so when the strict mapping misses an existing file we retry
/// with the same relative path against the user's agent workspace. Strict
/// mapping still wins, so files kept beside the workspace root keep resolving.
fn resolve_public_workspace_target(
    state: &AppState,
    workspace_id: &str,
    public_path: &WorkspacePublicPath,
) -> PathBuf {
    let public_target = PathBuf::from(WORKSPACE_PUBLIC_PREFIX.trim_end_matches('/'))
        .join(&public_path.workspace_id)
        .join(&public_path.relative_path);
    let mapped = state
        .workspace
        .map_public_path(workspace_id, &public_target)
        .unwrap_or(public_target);
    if mapped.exists() || state.workspace.is_single_root() {
        return mapped;
    }
    if !state.workspace.flatten_agent_scope_enabled() {
        return mapped;
    }
    let plain_scope = plain_public_workspace_scope(&public_path.workspace_id)
        .unwrap_or(&public_path.workspace_id);
    match state
        .workspace
        .resolve_path(plain_scope, &public_path.relative_path)
    {
        Ok(candidate) if candidate.exists() => candidate,
        _ => mapped,
    }
}

/// Scoped suffixes that no longer map to a separate directory in the flat
/// cloud layout; the workspace owner is the part before the marker.
fn plain_public_workspace_scope(workspace_id: &str) -> Option<&str> {
    for marker in ["__c__", "__a__", "__agent__", "__aw__"] {
        if let Some((plain, _)) = workspace_id.split_once(marker) {
            if !plain.is_empty() {
                return Some(plain);
            }
        }
    }
    None
}

fn percent_decode_path(value: &str) -> String {
    let mut output = value.to_string();
    for _ in 0..MAX_PATH_DECODE_PASSES {
        if !output.as_bytes().windows(3).any(|window| {
            window[0] == b'%' && window[1].is_ascii_hexdigit() && window[2].is_ascii_hexdigit()
        }) {
            break;
        }
        let decoded = percent_decode_once(&output);
        if decoded == output {
            break;
        }
        output = decoded;
    }
    output
}

fn percent_decode_once(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let Ok(hex_text) = std::str::from_utf8(&bytes[index + 1..index + 3]) {
                if let Ok(raw) = u8::from_str_radix(hex_text, 16) {
                    output.push(raw);
                    index += 3;
                    continue;
                }
            }
        }
        output.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&output).to_string()
}

fn normalize_agent_id(value: Option<&str>) -> Option<&str> {
    value
        .map(|raw| raw.trim())
        .filter(|trimmed| !trimmed.is_empty())
}

/// Cloud form: one directory per user. Container/agent sandbox scoping is gone,
/// so the id only depends on the caller's user scope (`agent_id` is kept as an
/// input because the call sites still carry it, and it stays meaningful for the
/// local CLI/desktop forms, which do not flatten agent scope).
fn resolve_workspace_id(state: &AppState, user_id: &str, agent_id: Option<&str>) -> String {
    state.workspace.scoped_user_id(user_id, agent_id)
}

fn format_modified_time(metadata: &std::fs::Metadata) -> String {
    metadata
        .modified()
        .ok()
        .map(|time| DateTime::<Local>::from(time).to_rfc3339())
        .unwrap_or_default()
}

fn create_temp_upload_dir() -> Result<PathBuf, io::Error> {
    let mut root = std::env::temp_dir();
    root.push("wunder_uploads");
    root.push(Uuid::new_v4().simple().to_string());
    std::fs::create_dir_all(&root)?;
    Ok(root)
}

fn create_temp_archive_file() -> Result<PathBuf, io::Error> {
    let mut root = std::env::temp_dir();
    root.push("wunder_workspace");
    std::fs::create_dir_all(&root)?;
    let filename = format!("wunder_workspace_{}.zip", Uuid::new_v4().simple());
    Ok(root.join(filename))
}

async fn save_multipart_file(
    mut field: axum::extract::multipart::Field<'_>,
    target: &Path,
    max_bytes: u64,
) -> Result<(), Response> {
    if let Some(parent) = target.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    }
    let mut file = tokio::fs::File::create(target)
        .await
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    let mut written = 0u64;
    while let Some(chunk) = field
        .chunk()
        .await
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?
    {
        written = written.saturating_add(chunk.len() as u64);
        if written > max_bytes {
            return Err(error_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                i18n::t("workspace.error.upload_too_large"),
            ));
        }
        file.write_all(&chunk)
            .await
            .map_err(|err| error_response(StatusCode::BAD_REQUEST, err.to_string()))?;
    }
    Ok(())
}

fn cleanup_temp_files(pending: &[PendingUpload], dir: Option<&PathBuf>) {
    for file in pending {
        let _ = std::fs::remove_file(&file.temp_path);
    }
    if let Some(dir) = dir {
        let _ = std::fs::remove_dir_all(dir);
    }
}

fn build_archive(archive_path: &Path, target: &Path, base_root: &Path) -> Result<(), io::Error> {
    let file = std::fs::File::create(archive_path)?;
    let mut zip = zip::ZipWriter::new(file);
    let options = FileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    write_archive_entries(&mut zip, target, base_root, options)?;
    zip.finish()
        .map(|_| ())
        .map_err(|err| io::Error::other(err.to_string()))
}

fn write_archive_entries(
    zip: &mut zip::ZipWriter<std::fs::File>,
    target: &Path,
    base_root: &Path,
    options: FileOptions,
) -> Result<(), io::Error> {
    if target.is_file() {
        let rel = relative_zip_path(target, base_root);
        zip.start_file(rel, options)?;
        let mut file = std::fs::File::open(target)?;
        std::io::copy(&mut file, zip)?;
        return Ok(());
    }
    let mut file_count = 0;
    for entry in WalkDir::new(target).into_iter().filter_map(Result::ok) {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let rel = relative_zip_path(path, base_root);
        zip.start_file(rel, options)?;
        let mut file = std::fs::File::open(path)?;
        std::io::copy(&mut file, zip)?;
        file_count += 1;
    }
    if file_count == 0 {
        let mut dir_rel = relative_zip_path(target, base_root);
        if !dir_rel.ends_with('/') {
            dir_rel.push('/');
        }
        if !dir_rel.is_empty() && dir_rel != "./" {
            zip.add_directory(dir_rel, options)?;
        }
    }
    Ok(())
}

fn relative_zip_path(path: &Path, base_root: &Path) -> String {
    path.strip_prefix(base_root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn copy_dir_all(src: &Path, dst: &Path) -> Result<(), io::Error> {
    if !dst.exists() {
        std::fs::create_dir_all(dst)?;
    }
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let new_path = dst.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir_all(&entry.path(), &new_path)?;
        } else {
            std::fs::copy(entry.path(), new_path)?;
        }
    }
    Ok(())
}

fn workspace_download_content_type(filename: &str) -> &'static str {
    let extension = Path::new(filename)
        .extension()
        .and_then(|value| value.to_str())
        .map(|value| value.trim().to_ascii_lowercase());
    match extension.as_deref() {
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("bmp") => "image/bmp",
        Some("svg") => "image/svg+xml",
        Some("pdf") => "application/pdf",
        // 音视频必须给出真实类型：媒体元素和部分浏览器（Firefox/Safari）直接按
        // blob 的类型决定能否解码，octet-stream 会被判成不支持的源。
        Some("mp3") => "audio/mpeg",
        Some("wav") => "audio/wav",
        Some("flac") => "audio/flac",
        Some("aac") => "audio/aac",
        Some("m4a") => "audio/mp4",
        Some("ogg") | Some("oga") | Some("opus") => "audio/ogg",
        Some("weba") => "audio/webm",
        Some("mp4") | Some("m4v") => "video/mp4",
        Some("webm") => "video/webm",
        Some("mov") => "video/quicktime",
        Some("mkv") => "video/x-matroska",
        Some("avi") => "video/x-msvideo",
        Some("txt") => "text/plain; charset=utf-8",
        Some("md") | Some("markdown") => "text/markdown; charset=utf-8",
        Some("json") => "application/json",
        Some("html") | Some("htm") => "text/html; charset=utf-8",
        Some("csv") => "text/csv; charset=utf-8",
        Some("glb") => "model/gltf-binary",
        Some("gltf") => "model/gltf+json",
        _ => "application/octet-stream",
    }
}

fn stream_response<S>(stream: S, filename: &str, content_type: &'static str) -> Response
where
    S: Stream<Item = Result<Bytes, io::Error>> + Send + 'static,
{
    let disposition = build_content_disposition(filename);
    let mut response = Response::new(Body::from_stream(stream));
    *response.status_mut() = StatusCode::OK;
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    if let Ok(value) = HeaderValue::from_str(&disposition) {
        headers.insert(header::CONTENT_DISPOSITION, value);
    }
    response
}

fn bytes_response(bytes: Vec<u8>, filename: &str, content_type: &'static str) -> Response {
    let disposition = build_content_disposition(filename);
    let mut response = Response::new(Body::from(bytes));
    *response.status_mut() = StatusCode::OK;
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    if let Ok(value) = HeaderValue::from_str(&disposition) {
        headers.insert(header::CONTENT_DISPOSITION, value);
    }
    response
}

fn build_content_disposition(filename: &str) -> String {
    let ascii_name = sanitize_filename(filename);
    if ascii_name == filename {
        return format!("attachment; filename=\"{ascii_name}\"");
    }
    let encoded = percent_encode(filename);
    format!("attachment; filename=\"{ascii_name}\"; filename*=UTF-8''{encoded}")
}

fn sanitize_filename(value: &str) -> String {
    let mut output = String::new();
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == '.' {
            output.push(ch);
        } else {
            output.push('_');
        }
    }
    if output.trim().is_empty() {
        "download".to_string()
    } else {
        output
    }
}

fn percent_encode(value: &str) -> String {
    let mut output = String::new();
    for byte in value.as_bytes() {
        let ch = *byte as char;
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == '.' || ch == '~' {
            output.push(ch);
        } else {
            output.push_str(&format!("%{byte:02X}"));
        }
    }
    output
}

fn error_response(status: StatusCode, message: String) -> Response {
    crate::api::errors::error_response(status, message)
}
#[derive(Debug, Deserialize)]
struct WorkspaceListQuery {
    #[serde(default)]
    user_id: Option<String>,
    #[serde(default)]
    agent_id: Option<String>,
    #[serde(default)]
    path: String,
    #[serde(default)]
    refresh_tree: bool,
    #[serde(default)]
    keyword: String,
    #[serde(default)]
    offset: i64,
    #[serde(default)]
    limit: i64,
    #[serde(default = "default_sort_by")]
    sort_by: String,
    #[serde(default = "default_order")]
    order: String,
}

#[derive(Debug, Deserialize)]
struct WorkspaceStatsQuery {
    #[serde(default)]
    user_id: Option<String>,
    #[serde(default)]
    agent_id: Option<String>,
    #[serde(default)]
    path: String,
    #[serde(default)]
    recent_limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
struct WorkspaceContentQuery {
    #[serde(default)]
    user_id: Option<String>,
    #[serde(default)]
    agent_id: Option<String>,
    #[serde(default)]
    path: String,
    #[serde(default)]
    refresh_tree: bool,
    #[serde(default = "default_true")]
    include_content: bool,
    #[serde(default)]
    allow_missing: bool,
    #[serde(default = "default_max_bytes")]
    max_bytes: i64,
    #[serde(default = "default_depth")]
    depth: i64,
    #[serde(default)]
    keyword: String,
    #[serde(default)]
    offset: i64,
    #[serde(default)]
    limit: i64,
    #[serde(default = "default_sort_by")]
    sort_by: String,
    #[serde(default = "default_order")]
    order: String,
}

#[derive(Debug, Deserialize)]
struct WorkspaceSearchQuery {
    #[serde(default)]
    user_id: Option<String>,
    #[serde(default)]
    agent_id: Option<String>,
    keyword: String,
    #[serde(default)]
    offset: i64,
    #[serde(default = "default_search_limit")]
    limit: i64,
    #[serde(default = "default_true")]
    include_files: bool,
    #[serde(default = "default_true")]
    include_dirs: bool,
}

#[derive(Debug, Deserialize)]
struct WorkspaceDownloadQuery {
    #[serde(default)]
    user_id: Option<String>,
    #[serde(default)]
    agent_id: Option<String>,
    #[serde(default)]
    path: String,
    #[serde(default)]
    preview: Option<String>,
    #[serde(default)]
    download_token: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WorkspaceArchiveQuery {
    #[serde(default)]
    user_id: Option<String>,
    #[serde(default)]
    agent_id: Option<String>,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    download_token: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WorkspaceClearRequest {
    user_id: Option<String>,
    agent_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WorkspaceDeleteQuery {
    #[serde(default)]
    user_id: Option<String>,
    #[serde(default)]
    agent_id: Option<String>,
    path: String,
}

#[derive(Debug, Deserialize)]
struct WorkspaceDirRequest {
    #[serde(default)]
    user_id: Option<String>,
    #[serde(default)]
    agent_id: Option<String>,
    path: String,
}

#[derive(Debug, Deserialize)]
struct WorkspaceMoveRequest {
    #[serde(default)]
    user_id: Option<String>,
    #[serde(default)]
    agent_id: Option<String>,
    source: String,
    destination: String,
}

#[derive(Debug, Deserialize)]
struct WorkspaceCopyRequest {
    #[serde(default)]
    user_id: Option<String>,
    #[serde(default)]
    agent_id: Option<String>,
    source: String,
    destination: String,
}

#[derive(Debug, Deserialize)]
struct WorkspaceBatchRequest {
    #[serde(default)]
    user_id: Option<String>,
    #[serde(default)]
    agent_id: Option<String>,
    action: String,
    #[serde(default)]
    paths: Vec<String>,
    #[serde(default)]
    destination: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WorkspaceFileUpdateRequest {
    #[serde(default)]
    user_id: Option<String>,
    #[serde(default)]
    agent_id: Option<String>,
    path: String,
    #[serde(default)]
    content: String,
    #[serde(default)]
    create_if_missing: bool,
}

#[derive(Debug, Serialize)]
struct WorkspaceListResponse {
    user_id: String,
    workspace_id: String,
    path: String,
    parent: Option<String>,
    entries: Vec<WorkspaceEntry>,
    tree_version: u64,
    total: u64,
    offset: u64,
    limit: u64,
}

#[derive(Debug, Serialize)]
struct WorkspaceActionResponse {
    ok: bool,
    message: String,
    tree_version: u64,
    #[serde(default)]
    files: Vec<String>,
}

#[derive(Debug, Serialize)]
struct WorkspaceContentResponse {
    user_id: String,
    workspace_id: String,
    path: String,
    #[serde(rename = "type")]
    entry_type: String,
    size: u64,
    updated_time: String,
    content: Option<String>,
    #[serde(rename = "format")]
    format_value: String,
    truncated: bool,
    #[serde(default)]
    entries: Vec<WorkspaceContentEntry>,
    #[serde(default)]
    tree_version: u64,
    total: u64,
    offset: u64,
    limit: u64,
}

#[derive(Debug, Serialize)]
struct WorkspaceStatsResponse {
    user_id: String,
    path: String,
    files: u64,
    dirs: u64,
    used_bytes: u64,
    /// True when the bounded walk stopped early; counters are then lower bounds.
    truncated: bool,
    /// Disk quota is not configured in the prototype; kept in the contract so the
    /// UI can render a quota bar once a limit exists.
    quota_bytes: Option<u64>,
    #[serde(default)]
    recent: Vec<WorkspaceEntry>,
}

#[derive(Debug, Serialize)]
struct WorkspaceSearchResponse {
    user_id: String,
    keyword: String,
    entries: Vec<WorkspaceEntry>,
    total: u64,
    offset: u64,
    limit: u64,
}

#[derive(Debug, Serialize)]
struct WorkspaceBatchResponse {
    ok: bool,
    message: String,
    tree_version: u64,
    #[serde(default)]
    succeeded: Vec<String>,
    #[serde(default)]
    failed: Vec<WorkspaceBatchFailure>,
}

#[derive(Debug, Serialize)]
struct WorkspaceBatchFailure {
    path: String,
    message: String,
}

#[derive(Debug, Clone, Serialize)]
struct WorkspaceContentEntry {
    name: String,
    path: String,
    #[serde(rename = "type")]
    entry_type: String,
    size: u64,
    updated_time: String,
    #[serde(default)]
    children: Vec<WorkspaceContentEntry>,
}

impl From<WorkspaceEntry> for WorkspaceContentEntry {
    fn from(entry: WorkspaceEntry) -> Self {
        Self {
            name: entry.name,
            path: entry.path,
            entry_type: entry.entry_type,
            size: entry.size,
            updated_time: entry.updated_time,
            children: Vec::new(),
        }
    }
}

struct PendingUpload {
    temp_path: PathBuf,
    filename: String,
}

struct TempFileStream {
    path: PathBuf,
    inner: Option<ReaderStream<tokio::fs::File>>,
}

impl TempFileStream {
    fn new(path: PathBuf, inner: ReaderStream<tokio::fs::File>) -> Self {
        Self {
            path,
            inner: Some(inner),
        }
    }
}

impl Stream for TempFileStream {
    type Item = Result<Bytes, io::Error>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        match this.inner.as_mut() {
            Some(inner) => Pin::new(inner).poll_next(cx),
            None => Poll::Ready(None),
        }
    }
}

impl Drop for TempFileStream {
    fn drop(&mut self) {
        self.inner.take();
        let _ = std::fs::remove_file(&self.path);
    }
}

fn default_true() -> bool {
    true
}

fn default_sort_by() -> String {
    "name".to_string()
}

fn default_order() -> String {
    "asc".to_string()
}

fn default_max_bytes() -> i64 {
    512 * 1024
}

fn default_depth() -> i64 {
    1
}

fn default_search_limit() -> i64 {
    100
}

#[cfg(test)]
mod tests {
    use super::{
        normalize_relative_path, parse_single_range, parse_workspace_public_path,
        workspace_download_content_type, WorkspacePublicPath,
    };

    #[test]
    fn normalize_relative_path_strips_windows_verbatim_prefix() {
        assert_eq!(
            normalize_relative_path(r"\\?\C:\Users\demo\workspace\src\pages"),
            "C:/Users/demo/workspace/src/pages"
        );
        assert_eq!(
            normalize_relative_path("//?/C:/Users/demo/workspace/src/pages"),
            "C:/Users/demo/workspace/src/pages"
        );
    }

    #[test]
    fn parse_workspace_public_path_accepts_slashless_workspace_prefix() {
        assert_eq!(
            parse_workspace_public_path("workspaces/admin__c__1/love_heart.png"),
            Some(WorkspacePublicPath {
                workspace_id: "admin__c__1".to_string(),
                relative_path: "love_heart.png".to_string(),
            })
        );
        assert_eq!(
            parse_workspace_public_path("/workspaces/admin__c__1/generated_media/heart.png"),
            Some(WorkspacePublicPath {
                workspace_id: "admin__c__1".to_string(),
                relative_path: "generated_media/heart.png".to_string(),
            })
        );
    }

    #[test]
    fn parse_workspace_public_path_decodes_and_rejects_traversal() {
        assert_eq!(
            parse_workspace_public_path("/workspaces/admin__c__1/generated%20media/%E7%88%B1.png"),
            Some(WorkspacePublicPath {
                workspace_id: "admin__c__1".to_string(),
                relative_path: "generated media/爱.png".to_string(),
            })
        );
        assert_eq!(
            parse_workspace_public_path("/workspaces/admin__c__1/../secret.png"),
            None
        );
        assert_eq!(
            parse_workspace_public_path("/workspaces/admin__c__1/%2e%2e/secret.png"),
            None
        );
    }

    #[test]
    fn parse_single_range_handles_bounds_and_suffixes() {
        assert_eq!(parse_single_range("bytes=0-99", 1000), Some(Ok((0, 99))));
        assert_eq!(parse_single_range("bytes=100-", 1000), Some(Ok((100, 999))));
        assert_eq!(parse_single_range("bytes=-10", 1000), Some(Ok((990, 999))));
        assert_eq!(parse_single_range("bytes=0-9999", 1000), Some(Ok((0, 999))));
        assert_eq!(parse_single_range("bytes=1000-", 1000), Some(Err(())));
        assert_eq!(parse_single_range("bytes=5-1", 1000), Some(Err(())));
        assert_eq!(parse_single_range("bytes=0-1,5-6", 1000), None);
        assert_eq!(parse_single_range("bytes=0-", 0), None);
    }

    #[test]
    fn workspace_download_content_type_detects_common_images() {
        assert_eq!(workspace_download_content_type("heart.png"), "image/png");
        assert_eq!(workspace_download_content_type("photo.JPG"), "image/jpeg");
        assert_eq!(
            workspace_download_content_type("scene.glb"),
            "model/gltf-binary"
        );
        assert_eq!(
            workspace_download_content_type("scene.GLTF"),
            "model/gltf+json"
        );
        assert_eq!(
            workspace_download_content_type("unknown.bin"),
            "application/octet-stream"
        );
    }

    #[test]
    fn workspace_download_content_type_handles_audio_and_video() {
        // 音频/视频的下载端点必须给出真实类型，否则 blob 会被标成
        // application/octet-stream，Firefox/Safari 直接拒绝播放。
        assert_eq!(workspace_download_content_type("voice.mp3"), "audio/mpeg");
        assert_eq!(workspace_download_content_type("VOICE.MP3"), "audio/mpeg");
        assert_eq!(workspace_download_content_type("clip.wav"), "audio/wav");
        assert_eq!(workspace_download_content_type("loop.flac"), "audio/flac");
        assert_eq!(workspace_download_content_type("note.aac"), "audio/aac");
        assert_eq!(workspace_download_content_type("memo.m4a"), "audio/mp4");
        assert_eq!(workspace_download_content_type("talk.ogg"), "audio/ogg");
        assert_eq!(workspace_download_content_type("talk.opus"), "audio/ogg");
        assert_eq!(workspace_download_content_type("movie.mp4"), "video/mp4");
        assert_eq!(workspace_download_content_type("movie.webm"), "video/webm");
        assert_eq!(
            workspace_download_content_type("movie.mov"),
            "video/quicktime"
        );
        assert_eq!(
            workspace_download_content_type("movie.mkv"),
            "video/x-matroska"
        );
        assert_eq!(
            workspace_download_content_type("movie.avi"),
            "video/x-msvideo"
        );
    }
}
