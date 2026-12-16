//! Interlink façade for the native window: tunnel status, the remote approval
//! prompt queue, cloud-workspace browsing and pulling one cloud file into the
//! local workspace (互通方案 I9 / §13.4 验收 14). Everything maps onto the
//! engine's own pieces — the shared `interlink::client` for the tunnel side and
//! the `CloudService` user plane for cloud targets — so this layer only
//! projects typed views and does the one local write.

use super::NativeDesktop;
use anyhow::{anyhow, bail, Result};
use serde::Serialize;
use serde_json::Value;
use std::{
    path::{Component, Path, PathBuf},
    time::Duration,
};
use wunder_server::cloud::service::validate_cloud_transfer_path as validate_cloud_rel;
use wunder_server::interlink::client::{self as interlink_client, Decision, TunnelState};

/// Poll cadence while waiting for one cloud command to finish.
const CLOUD_POLL_INTERVAL: Duration = Duration::from_millis(300);
/// Bounded wait for one cloud command (the cloud executor is in-process fast).
const CLOUD_POLL_TIMEOUT: Duration = Duration::from_secs(15);
/// Statuses of a command that can still move.
const OPEN_STATUSES: [&str; 4] = ["issued", "queued", "acked", "running"];
/// Inline ceiling of one cloud write command (`workspace.write`), which only
/// carries text creation/upload; file transfers stream over the workspace HTTP
/// routes instead.
const CLOUD_INLINE_LIMIT: u64 = 256 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NativeInterlinkStatus {
    pub state: String,
    pub device_id: Option<String>,
    pub channel_id: Option<String>,
    pub pending_approvals: usize,
    pub inflight_commands: usize,
    pub watched_threads: usize,
    /// Frames the tunnel had to drop because a bounded queue was full.
    pub dropped_frames: u64,
    pub last_error: Option<String>,
    pub next_retry_at: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NativeInterlinkApproval {
    pub approval_id: String,
    pub command_id: String,
    pub kind: String,
    pub level: String,
    pub risk: String,
    pub from_node: String,
    pub prompt: String,
    pub expires_at: f64,
}

impl NativeInterlinkApproval {
    pub fn action_label(&self, zh: bool) -> &str {
        let (chinese, english) = match self.kind.as_str() {
            "thread.create" => ("在本机新建线程", "Create a thread on this device"),
            "thread.message" => ("向本机线程发送消息", "Send a message to a local thread"),
            "thread.cancel" => ("停止本机线程", "Stop a local thread"),
            "thread.answer" => ("回复本机线程中的提问", "Answer a local thread prompt"),
            "workspace.write" => ("写入本机文件", "Write a local file"),
            "workspace.mkdir" => ("在本机新建文件夹", "Create a local folder"),
            "workspace.move" => ("移动或重命名本机文件", "Move or rename a local item"),
            "workspace.copy" => ("复制本机文件", "Copy a local item"),
            "workspace.delete" => ("删除本机文件或文件夹", "Delete a local file or folder"),
            _ => return &self.kind,
        };
        if zh {
            chinese
        } else {
            english
        }
    }

    pub fn description(&self, zh: bool) -> &str {
        if self.kind != "thread.create" {
            return &self.prompt;
        }
        if zh {
            "允许远端在本机工作区新建一个空线程？后续发送消息需要另行批准。"
        } else {
            "Allow a new empty thread in the local workspace? Sending a message requires separate approval."
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NativeInterlinkNode {
    pub node_id: String,
    pub node_type: String,
    pub label: String,
    pub status: String,
    pub connected: bool,
    pub shadow_revision: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NativeInterlinkEntry {
    pub name: String,
    pub path: String,
    pub kind: String,
    pub size: u64,
    pub updated_time: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NativeInterlinkListing {
    /// `succeeded` / `pending` (awaits an approval ticket) / `failed`.
    pub status: String,
    pub path: String,
    pub entries: Vec<NativeInterlinkEntry>,
    pub total: u64,
    pub error: Option<String>,
    /// Set when `status == "pending"`: decide it with `interlink_cloud_decide`.
    pub command_id: Option<String>,
}

/// Outcome of one cloud → local transfer: where the bytes landed and how many.
/// Explicit download/archive/open calls return the absolute saved path so the
/// panel can show and reveal it; the workspace pull keeps its relative path.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NativeInterlinkPull {
    pub local_path: String,
    pub bytes: u64,
}

/// Outcome of one cloud write operation (L2: mkdir/move/delete/write). The
/// cloud hard-approves this level, so a run can park on an approval ticket
/// that the desktop decides itself.
#[derive(Debug, Clone, PartialEq)]
pub enum CloudOpOutcome {
    /// Terminal success; the payload is the affected cloud path.
    Done(String),
    /// The cloud parked the command: decide it with `interlink_cloud_confirm`.
    NeedsApproval { command_id: String },
    /// Terminal failure; the payload is the readable reason.
    Failed(String),
}

fn clean(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_string()
}

impl NativeDesktop {
    /// Tunnel sub-state for the sidebar/status badge.
    pub fn interlink_status(&self) -> NativeInterlinkStatus {
        let status = interlink_client::status();
        NativeInterlinkStatus {
            state: match status.state {
                TunnelState::Connecting => "connecting".to_string(),
                TunnelState::Connected => "connected".to_string(),
                TunnelState::Reconnecting => "reconnecting".to_string(),
                TunnelState::Disabled => "disabled".to_string(),
            },
            device_id: status.device_id,
            channel_id: status.channel_id,
            pending_approvals: status.pending_approvals,
            inflight_commands: status.inflight_commands,
            watched_threads: status.watched_threads,
            dropped_frames: status.dropped_frames,
            last_error: status.last_error,
            next_retry_at: status.next_retry_at,
        }
    }

    /// Prompts waiting for a local decision (docs §7.3); drained by the UI
    /// poller and answered through `interlink_decide_approval`.
    pub fn interlink_pending_approvals(&self) -> Vec<NativeInterlinkApproval> {
        interlink_client::pending_approvals()
            .into_iter()
            .map(|pending| NativeInterlinkApproval {
                approval_id: pending.approval_id,
                command_id: pending.command_id,
                kind: pending.kind,
                level: pending.level,
                risk: pending.risk,
                from_node: pending.from_node,
                prompt: pending.prompt,
                expires_at: pending.expires_at,
            })
            .collect()
    }

    /// Answer one local prompt. `remember` extends the L1 scope memory only.
    pub fn interlink_decide_approval(
        &self,
        approval_id: &str,
        approve: bool,
        remember: bool,
    ) -> bool {
        let decision = if approve {
            Decision::Approve
        } else {
            Decision::Deny
        };
        interlink_client::decide_approval(approval_id, decision, remember)
    }

    /// Device fleet as the account sees it, cloud node included.
    pub fn interlink_devices(&self) -> Result<Vec<NativeInterlinkNode>> {
        let data = self
            .runtime
            .block_on(self.state().cloud.interlink_nodes())?;
        let nodes = data
            .get("nodes")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Ok(nodes
            .iter()
            .map(|node| NativeInterlinkNode {
                node_id: clean(node.get("node_id")),
                node_type: clean(node.get("node_type")),
                label: clean(node.get("label")),
                status: clean(node.get("status")),
                connected: node
                    .get("connected")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                shadow_revision: node
                    .get("shadow_revision")
                    .and_then(Value::as_i64)
                    .unwrap_or(0),
            })
            .filter(|node| !node.node_id.is_empty())
            .collect())
    }

    /// Browse the cloud workspace of the logged-in account: issue one
    /// `workspace.list` to the cloud node and wait for its terminal state.
    /// `offset` pages one directory (the sidebar file tree loads more in
    /// place instead of refetching from zero).
    pub fn interlink_cloud_listing(
        &self,
        path: &str,
        offset: u64,
    ) -> Result<NativeInterlinkListing> {
        let path = path.trim();
        let path = if path.is_empty() { "." } else { path };
        let cloud = self.state().cloud.clone();
        let issue = self.runtime.block_on(cloud.interlink_issue_command(
            "cloud",
            "workspace.list",
            serde_json::json!({ "path": path, "offset": offset, "limit": 200 }),
        ))?;
        let command_id = clean(issue.get("command_id"));
        if command_id.is_empty() {
            return Err(anyhow!("cloud command issue returned no id"));
        }
        let approval_state = clean(issue.get("approval_state"));
        if approval_state == "pending" {
            return Ok(NativeInterlinkListing {
                status: "pending".to_string(),
                path: path.to_string(),
                entries: Vec::new(),
                total: 0,
                error: None,
                command_id: Some(command_id),
            });
        }
        let deadline = std::time::Instant::now() + CLOUD_POLL_TIMEOUT;
        match self.wait_cloud_command(&cloud, &command_id, deadline) {
            Ok(record) => Ok(listing_from_record(&record, path, &command_id)),
            Err(error) => Ok(NativeInterlinkListing {
                status: "failed".to_string(),
                path: path.to_string(),
                entries: Vec::new(),
                total: 0,
                error: Some(error.to_string()),
                command_id: Some(command_id),
            }),
        }
    }

    /// Pull one cloud workspace file into the local workspace through the
    /// authenticated streaming workspace route. The body streams straight to
    /// disk with no inline size cap, and an existing local file is never
    /// overwritten. Runs on the caller's background thread.
    pub fn interlink_cloud_pull(
        &self,
        cloud_path: &str,
        local_path: &str,
    ) -> Result<NativeInterlinkPull> {
        let cloud_path = validate_cloud_rel(cloud_path, false)?;
        let local_rel = match local_path.trim() {
            "" => validate_local_rel(&file_tail(&cloud_path))?,
            given => validate_local_rel(given)?,
        };
        let state = self.state();
        let root = state.workspace.ensure_user_root(self.user_id())?;
        let target =
            resolve_local_target(state.workspace.as_ref(), self.user_id(), &root, &local_rel)?;
        if target.exists() {
            bail!("本地工作区已有同名文件：{local_rel}");
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let bytes = self.runtime.block_on(
            state
                .cloud
                .cloud_workspace_download_to_file(&cloud_path, &target),
        )?;
        Ok(NativeInterlinkPull {
            local_path: local_rel,
            bytes,
        })
    }

    /// Open one cloud file with the OS default application. The file is
    /// streamed into an app-owned temporary cache (refreshed on every open)
    /// instead of overwriting a same-named file in the local workspace.
    pub fn interlink_cloud_open(&self, cloud_path: &str) -> Result<NativeInterlinkPull> {
        let (local, bytes) = self.pull_cloud_cache(cloud_path)?;
        let dir = local
            .parent()
            .ok_or_else(|| anyhow!("云端文件缓存路径无效"))?
            .to_string_lossy()
            .into_owned();
        let name = local
            .file_name()
            .map(|value| value.to_string_lossy().into_owned())
            .ok_or_else(|| anyhow!("云端文件缓存名称无效"))?;
        self.open_workspace_resource(&dir, &name)?;
        Ok(NativeInterlinkPull {
            local_path: local.to_string_lossy().into_owned(),
            bytes,
        })
    }

    /// Stream one cloud file into the app-owned cache directory. The path is
    /// keyed by the cloud path (two folders may hold the same file name) and
    /// lives under the runtime temp root, so refreshing the cache can never
    /// clobber a user file in a workspace.
    fn pull_cloud_cache(&self, cloud_path: &str) -> Result<(PathBuf, u64)> {
        let cloud_path = validate_cloud_rel(cloud_path, false)?;
        let cache_root = cloud_cache_root().join(&self.instance_id);
        let target = cloud_cache_target_under(&cache_root, &cloud_path)?;
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if target.exists() {
            let metadata = std::fs::metadata(&target)?;
            if !metadata.is_file() {
                bail!("本地缓存路径已被占用：{}", target.display());
            }
            std::fs::remove_file(&target)?;
        }
        let state = self.state();
        let bytes = self.runtime.block_on(
            state
                .cloud
                .cloud_workspace_download_to_file(&cloud_path, &target),
        )?;
        Ok((target, bytes))
    }

    /// Filename search over the cloud workspace: one `workspace.search` on the
    /// cloud target, projected with the same entry shape as a listing so the
    /// panel renders search results through the row projection.
    pub fn interlink_cloud_search(&self, keyword: &str) -> Result<NativeInterlinkListing> {
        let keyword = keyword.trim();
        anyhow::ensure!(!keyword.is_empty(), "关键词为空");
        let cloud = self.state().cloud.clone();
        let issue = self.runtime.block_on(cloud.interlink_issue_command(
            "cloud",
            "workspace.search",
            serde_json::json!({ "keyword": keyword, "offset": 0, "limit": 200 }),
        ))?;
        let command_id = clean(issue.get("command_id"));
        if command_id.is_empty() {
            return Err(anyhow!("cloud command issue returned no id"));
        }
        let deadline = std::time::Instant::now() + CLOUD_POLL_TIMEOUT;
        match self.wait_cloud_command(&cloud, &command_id, deadline) {
            Ok(record) => Ok(listing_from_record(&record, "", &command_id)),
            Err(error) => Ok(NativeInterlinkListing {
                status: "failed".to_string(),
                path: String::new(),
                entries: Vec::new(),
                total: 0,
                error: Some(error.to_string()),
                command_id: Some(command_id),
            }),
        }
    }

    /// Decide a cloud-target approval ticket as the account owner.
    pub fn interlink_cloud_decide(&self, command_id: &str, approve: bool) -> Result<()> {
        let cloud = self.state().cloud.clone();
        self.runtime
            .block_on(cloud.interlink_decide(command_id.trim(), approve))?;
        Ok(())
    }

    /// Create one directory in the cloud workspace (`workspace.mkdir`, L2).
    pub fn interlink_cloud_mkdir(&self, path: &str) -> Result<CloudOpOutcome> {
        self.run_cloud_op(
            "workspace.mkdir",
            serde_json::json!({ "path": cloud_path(path) }),
        )
    }

    /// Rename (move within the same parent) one cloud entry
    /// (`workspace.move`, L2). `name` is the bare new name.
    pub fn interlink_cloud_rename(&self, source: &str, name: &str) -> Result<CloudOpOutcome> {
        let source = cloud_path(source);
        let name = name.trim().trim_matches('/').to_string();
        anyhow::ensure!(!name.is_empty(), "名称不能为空");
        anyhow::ensure!(
            !name.contains('/') && !name.contains('\\'),
            "名称不能包含路径分隔符"
        );
        anyhow::ensure!(!name.contains(".."), "名称不能包含路径穿越");
        let destination = match source.rsplit_once('/') {
            Some((parent, _)) => format!("{parent}/{name}"),
            None => name,
        };
        self.run_cloud_move(&source, &destination)
    }

    /// Move one cloud entry (file or directory) into a target directory
    /// (`workspace.move`, L2), keeping its name. `target_dir` empty = the
    /// workspace root. A directory is refused into itself or its own subtree;
    /// a file landing in the directory it already lives in is a no-op.
    pub fn interlink_cloud_move(
        &self,
        source: &str,
        is_dir: bool,
        target_dir: &str,
    ) -> Result<CloudOpOutcome> {
        let source = cloud_path(source);
        let name = source
            .rsplit_once('/')
            .map(|(_, tail)| tail)
            .unwrap_or(&source);
        anyhow::ensure!(!name.is_empty() && name != ".", "路径无效");
        let target_dir = cloud_path(target_dir);
        if is_dir {
            anyhow::ensure!(
                target_dir != source && !source.starts_with(&format!("{target_dir}/")),
                "不能把目录移动到它自己或它的子目录里"
            );
        }
        let destination = if target_dir == "." {
            name.to_string()
        } else {
            format!("{target_dir}/{name}")
        };
        if destination == source {
            // 已经在目标目录里：按云端口径返回成功，调用方无需再刷新。
            return Ok(CloudOpOutcome::Done(source));
        }
        self.run_cloud_move(&source, &destination)
    }

    /// One `workspace.move` cloud command with a validated destination path.
    fn run_cloud_move(&self, source: &str, destination: &str) -> Result<CloudOpOutcome> {
        anyhow::ensure!(!destination.contains(".."), "名称不能包含路径穿越");
        self.run_cloud_op(
            "workspace.move",
            serde_json::json!({ "source": source, "destination": destination }),
        )
    }

    /// Delete one cloud entry (file or directory, recursive)
    /// (`workspace.delete`, L2).
    pub fn interlink_cloud_delete(&self, path: &str) -> Result<CloudOpOutcome> {
        self.run_cloud_op(
            "workspace.delete",
            serde_json::json!({ "path": cloud_path(path) }),
        )
    }

    /// Write one text file into the cloud workspace (`workspace.write`, L2):
    /// uploads from the sidebar and new-file creation share this path. The
    /// interlink write carries text content only, bounded by the inline cap.
    pub fn interlink_cloud_write(&self, path: &str, content: &str) -> Result<CloudOpOutcome> {
        anyhow::ensure!(
            content.len() as u64 <= CLOUD_INLINE_LIMIT,
            "云端单次写入上限 {} KiB，该内容超出上限",
            CLOUD_INLINE_LIMIT / 1024
        );
        self.run_cloud_op(
            "workspace.write",
            serde_json::json!({ "path": cloud_path(path), "content": content }),
        )
    }

    /// Approve one parked cloud command and wait for its terminal state.
    pub fn interlink_cloud_confirm(&self, command_id: &str) -> Result<CloudOpOutcome> {
        let command_id = command_id.trim();
        anyhow::ensure!(!command_id.is_empty(), "缺少待确认的云端命令");
        let cloud = self.state().cloud.clone();
        self.runtime
            .block_on(cloud.interlink_decide(command_id, true))?;
        let deadline = std::time::Instant::now() + CLOUD_POLL_TIMEOUT;
        Ok(cloud_op_outcome(
            &self.wait_cloud_command(&cloud, command_id, deadline)?,
        ))
    }

    /// Stage one cloud file for a drag-out: stream it into the app-owned cache
    /// (refreshing the cached copy) and return the absolute local path the OS
    /// drag carries. Blocks until the stream finishes.
    pub fn interlink_cloud_stage(&self, cloud_path: &str) -> Result<PathBuf> {
        let (local, _) = self.pull_cloud_cache(cloud_path)?;
        Ok(local)
    }

    /// Download one cloud file to a user-picked local folder. The landing name
    /// never overwrites an existing entry (a ` (n)` suffix is added instead),
    /// and returns the absolute saved path so the panel can show and reveal it.
    pub fn interlink_cloud_download(
        &self,
        cloud_path: &str,
        destination_dir: &str,
    ) -> Result<NativeInterlinkPull> {
        let cloud_path = validate_cloud_rel(cloud_path, false)?;
        let dir = validate_download_dir(destination_dir)?;
        let name = validate_local_rel(&file_tail(&cloud_path))?;
        let target = unique_download_path(&dir, &name);
        let state = self.state();
        let bytes = self.runtime.block_on(
            state
                .cloud
                .cloud_workspace_download_to_file(&cloud_path, &target),
        )?;
        Ok(NativeInterlinkPull {
            local_path: target.to_string_lossy().into_owned(),
            bytes,
        })
    }

    /// Archive one cloud directory (or the whole root when `cloud_path` is
    /// empty) into a user-picked local folder through the streaming archive
    /// route. The zip name never overwrites an existing entry; the downloaded
    /// archive is not opened automatically.
    pub fn interlink_cloud_archive_to(
        &self,
        cloud_path: &str,
        name: &str,
        destination_dir: &str,
    ) -> Result<NativeInterlinkPull> {
        let cloud_path = validate_cloud_rel(cloud_path, true)?;
        let dir = validate_download_dir(destination_dir)?;
        let file_name = validate_local_rel(&archive_file_name(name))?;
        let target = unique_download_path(&dir, &file_name);
        let state = self.state();
        let bytes = self.runtime.block_on(
            state
                .cloud
                .cloud_workspace_archive_to_file(&cloud_path, &target),
        )?;
        Ok(NativeInterlinkPull {
            local_path: target.to_string_lossy().into_owned(),
            bytes,
        })
    }

    /// Archive one cloud directory into the local workspace root with a
    /// non-colliding zip name. The panel uses [`Self::interlink_cloud_archive_to`]
    /// so the user can pick and see the destination; this entry keeps the
    /// existing workspace-root behavior for other callers without opening the
    /// downloaded archive.
    pub fn interlink_cloud_archive(
        &self,
        cloud_path: &str,
        name: &str,
    ) -> Result<NativeInterlinkPull> {
        let cloud_path = validate_cloud_rel(cloud_path, true)?;
        let state = self.state();
        let root = state.workspace.ensure_user_root(self.user_id())?;
        let file_name = validate_local_rel(&archive_file_name(name))?;
        let unique_name = unique_file_name(&root, &file_name);
        let target = resolve_local_target(
            state.workspace.as_ref(),
            self.user_id(),
            &root,
            &unique_name,
        )?;
        let bytes = self.runtime.block_on(
            state
                .cloud
                .cloud_workspace_archive_to_file(&cloud_path, &target),
        )?;
        Ok(NativeInterlinkPull {
            local_path: unique_name,
            bytes,
        })
    }

    /// Clear every entry under the cloud workspace root, mirroring the web's
    /// 清空 action (`POST /wunder/workspace/clear`).
    pub fn interlink_cloud_clear(&self) -> Result<()> {
        let cloud = self.state().cloud.clone();
        self.runtime.block_on(cloud.cloud_workspace_clear())?;
        Ok(())
    }

    /// Issue one cloud write command and fold the ledger answer into the
    /// shared outcome: parked approvals surface instead of being swallowed,
    /// because the desktop is the approver for its own requests.
    fn run_cloud_op(&self, kind: &str, args: Value) -> Result<CloudOpOutcome> {
        let cloud = self.state().cloud.clone();
        let issue = self
            .runtime
            .block_on(cloud.interlink_issue_command("cloud", kind, args))?;
        let command_id = clean(issue.get("command_id"));
        if command_id.is_empty() {
            return Err(anyhow!("cloud command issue returned no id"));
        }
        if clean(issue.get("approval_state")) == "pending" {
            return Ok(CloudOpOutcome::NeedsApproval { command_id });
        }
        let deadline = std::time::Instant::now() + CLOUD_POLL_TIMEOUT;
        Ok(cloud_op_outcome(&self.wait_cloud_command(
            &cloud,
            &command_id,
            deadline,
        )?))
    }

    /// Poll one cloud command to its terminal state, bounded by `deadline`.
    fn wait_cloud_command(
        &self,
        cloud: &wunder_server::cloud::CloudService,
        command_id: &str,
        deadline: std::time::Instant,
    ) -> Result<Value> {
        loop {
            let record = self.runtime.block_on(cloud.interlink_command(command_id))?;
            let status = clean(record.get("status"));
            if !OPEN_STATUSES.contains(&status.as_str()) {
                return Ok(record);
            }
            if std::time::Instant::now() >= deadline {
                return Err(anyhow!("云端命令超时（{status}），请稍后重试"));
            }
            std::thread::sleep(CLOUD_POLL_INTERVAL);
        }
    }
}

/// The cloud executor's payload can sit at `data.result` or, because the hub
/// wraps it once more, at `data.result.result`; both shapes are accepted.
fn payload_with<'a>(record: &'a Value, key: &str) -> &'a Value {
    const NO_PAYLOAD: Value = Value::Null;
    let outer = record.get("result");
    [
        outer,
        outer.and_then(|value| value.get("result")),
        Some(record),
    ]
    .into_iter()
    .flatten()
    .find(|candidate| candidate.get(key).is_some())
    .unwrap_or(&NO_PAYLOAD)
}

/// Decide the local save target through the engine's workspace resolution and
/// re-check the boundary: `resolve_path` passes absolute input through, so a
/// second containment test is the thing that keeps the write inside the root.
fn resolve_local_target(
    workspace: &wunder_server::workspace::WorkspaceManager,
    user_id: &str,
    root: &Path,
    rel: &str,
) -> Result<PathBuf> {
    let target = workspace.resolve_path(user_id, rel)?;
    if target.is_dir() {
        bail!("本地目标已是文件夹：{rel}");
    }
    if !wunder_server::path_utils::is_within_root(root, &target) {
        bail!("保存路径超出本地工作区：{rel}");
    }
    Ok(target)
}

/// Keep the save target inside the workspace: no absolute or drive-prefixed
/// path, no parent traversal, no reserved characters, at most 8 segments.
fn validate_local_rel(raw: &str) -> Result<String> {
    let raw = raw.trim().replace('\\', "/");
    let raw = raw.trim_matches('/');
    if raw.is_empty() {
        bail!("本地保存路径为空");
    }
    let path = Path::new(raw);
    let mut parts = Vec::new();
    for part in path.components() {
        match part {
            Component::Normal(segment) => {
                let text = segment.to_string_lossy().to_string();
                if text.contains("..") || text.chars().any(|ch| "<>:\"|?*\u{0}".contains(ch)) {
                    bail!("本地保存路径含非法字符：{raw}");
                }
                parts.push(text);
            }
            Component::CurDir => {}
            _ => bail!("本地保存路径必须在工作区内：{raw}"),
        }
    }
    if parts.len() > 8 {
        bail!("本地保存路径层级过深：{raw}");
    }
    Ok(parts.join("/"))
}

/// Default local target for a cloud path: the file name only, so the pull
/// never mirrors the remote tree outside the workspace root.
fn file_tail(cloud_path: &str) -> String {
    cloud_path
        .replace('\\', "/")
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .trim()
        .to_string()
}

/// Local zip name for one archive request: the entry's own name, or
/// `workspace` for the root, always with a single `.zip` suffix.
fn archive_file_name(name: &str) -> String {
    let base = name.trim().replace('\\', "/");
    let base = base.trim_matches('/').trim();
    let base = if base.is_empty() { "workspace" } else { base };
    if base.ends_with(".zip") {
        base.to_string()
    } else {
        format!("{base}.zip")
    }
}

/// Normalize one cloud workspace path: trimmed, separators unified, leading
/// and trailing slashes dropped, the root collapses to `.` (the executor's
/// root marker).
fn cloud_path(raw: &str) -> String {
    let trimmed = raw.trim().replace('\\', "/");
    let trimmed = trimmed.trim_matches('/');
    if trimmed.is_empty() {
        ".".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Ledger record → one cloud write outcome. Parked approvals never reach
/// here: `run_cloud_op` surfaces them as [`CloudOpOutcome::NeedsApproval`]
/// before any wait, and `interlink_cloud_confirm` waits only after deciding.
fn cloud_op_outcome(record: &Value) -> CloudOpOutcome {
    if clean(record.get("status")) == "succeeded" {
        let result = payload_with(record, "path");
        let path = clean(result.get("path"));
        let path = if path.is_empty() {
            path
        } else {
            cloud_path(&path)
        };
        CloudOpOutcome::Done(path)
    } else {
        let code = clean(record.get("error_code"));
        let summary = clean(record.get("error_summary"));
        if code.is_empty() && summary.is_empty() {
            CloudOpOutcome::Failed("云端操作失败".to_string())
        } else {
            CloudOpOutcome::Failed(format!("{code} {summary}").trim().to_string())
        }
    }
}

/// A download destination must be an existing folder the user picked.
fn validate_download_dir(raw: &str) -> Result<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("未选择保存位置");
    }
    let dir = PathBuf::from(trimmed);
    if !dir.is_dir() {
        bail!("保存位置不存在或不是文件夹：{trimmed}");
    }
    Ok(dir)
}

/// Pick a non-colliding name in `dir`: the original name, then `name (1)`,
/// `name (2)`, ... while keeping the extension for the OS association. Never
/// returns a path that already exists.
fn unique_file_name(dir: &Path, name: &str) -> String {
    if !dir.join(name).exists() {
        return name.to_string();
    }
    let path = Path::new(name);
    let stem = path
        .file_stem()
        .and_then(|value| value.to_str())
        .filter(|value| !value.is_empty())
        .unwrap_or(name);
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .filter(|value| !value.is_empty());
    for index in 1u32.. {
        let candidate = match extension {
            Some(extension) => format!("{stem} ({index}).{extension}"),
            None => format!("{stem} ({index})"),
        };
        if !dir.join(&candidate).exists() {
            return candidate;
        }
    }
    unreachable!("unbounded suffix search always finds a free name")
}

fn unique_download_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(unique_file_name(dir, name))
}

/// App-owned cache root for cloud opens and drag-outs. Keeping it under the
/// runtime temp root separates refreshed cache copies from the user's local
/// workspace files.
fn cloud_cache_root() -> PathBuf {
    match std::env::var_os("WUNDER_TEMP_DIR_ROOT") {
        Some(root) if !root.is_empty() => PathBuf::from(root).join("cloud-workspace-cache"),
        _ => std::env::temp_dir().join("wunder-cloud-workspace-cache"),
    }
}

/// Stable 64-bit FNV-1a key so two cloud folders holding the same file name do
/// not share one cache file.
fn cloud_cache_key(cloud_path: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in cloud_path.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn cloud_cache_target_under(root: &Path, cloud_path: &str) -> Result<PathBuf> {
    let tail = validate_local_rel(&file_tail(cloud_path))?;
    Ok(root.join(cloud_cache_key(cloud_path)).join(tail))
}

/// Ledger record → listing rows. Free function so tests pin the projection
/// without a started `DesktopRuntime`.
fn listing_from_record(record: &Value, path: &str, command_id: &str) -> NativeInterlinkListing {
    let status = clean(record.get("status"));
    if status != "succeeded" {
        return NativeInterlinkListing {
            status: "failed".to_string(),
            path: path.to_string(),
            entries: Vec::new(),
            total: 0,
            error: Some(format!(
                "{} {}",
                clean(record.get("error_code")),
                clean(record.get("error_summary"))
            )),
            command_id: Some(command_id.to_string()),
        };
    }
    let result = payload_with(record, "entries");
    let entries = result
        .get("entries")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(|row| {
                    let name = clean(row.get("name"));
                    if name.is_empty() {
                        return None;
                    }
                    Some(NativeInterlinkEntry {
                        name: name.clone(),
                        path: clean(row.get("path")),
                        kind: clean(row.get("type")),
                        size: row.get("size").and_then(Value::as_u64).unwrap_or(0),
                        updated_time: clean(row.get("updated_time")),
                    })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    NativeInterlinkListing {
        status: "succeeded".to_string(),
        path: result
            .get("path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(path)
            .to_string(),
        total: result.get("total").and_then(Value::as_u64).unwrap_or(0),
        entries,
        error: None,
        command_id: Some(command_id.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn listing_rows_project_from_the_ledger_record() {
        let record = json!({
            "status": "succeeded",
            "result": {
                "path": "docs",
                "total": 2,
                "entries": [
                    {"name": "a.md", "path": "docs/a.md", "type": "file", "size": 12,
                     "updated_time": "2026-10-10 09:00:00"},
                    {"name": "", "type": "file"}
                ]
            }
        });
        let listing = listing_from_record(&record, "docs", "cmd-1");
        assert_eq!(listing.status, "succeeded");
        assert_eq!(listing.path, "docs");
        assert_eq!(listing.total, 2);
        assert_eq!(listing.entries.len(), 1);
        assert_eq!(listing.entries[0].name, "a.md");
        assert_eq!(listing.entries[0].kind, "file");
        assert_eq!(listing.entries[0].size, 12);
    }

    #[test]
    fn failed_records_carry_the_error_pair() {
        let record = json!({
            "status": "failed",
            "error_code": "PATH_NOT_FOUND",
            "error_summary": "no such directory"
        });
        let listing = listing_from_record(&record, "x", "cmd-2");
        assert_eq!(listing.status, "failed");
        assert!(listing
            .error
            .as_deref()
            .unwrap_or("")
            .contains("PATH_NOT_FOUND"));
        assert!(listing.entries.is_empty());
    }

    #[test]
    fn empty_result_payload_stays_an_empty_listing() {
        let listing = listing_from_record(&json!({"status": "succeeded"}), "docs", "cmd-3");
        assert_eq!(listing.status, "succeeded");
        assert!(listing.entries.is_empty());
        assert_eq!(listing.path, "docs");
        assert_eq!(listing.total, 0);
    }

    /// The hub wraps the executor payload once more, so the rows live at
    /// `data.result.result`; the listing must read them there too.
    #[test]
    fn listing_reads_the_nested_hub_shape() {
        let record = json!({
            "status": "succeeded",
            "result": {
                "status": "succeeded",
                "result": {"path": "notes", "total": 1, "entries": [
                    {"name": "a.md", "path": "notes/a.md", "type": "file", "size": 8}
                ]}
            }
        });
        let listing = listing_from_record(&record, "notes", "cmd-4");
        assert_eq!(listing.entries.len(), 1);
        assert_eq!(listing.total, 1);
    }

    #[test]
    fn local_target_rejects_escape_absolute_and_reserved_shapes() {
        for raw in [
            "",
            "/",
            "..",
            "../outside",
            "notes/../../outside",
            "C:/somewhere/else",
            "notes/<bad>.md",
            "notes/a:b.md",
            "a/b/c/d/e/f/g/h/i",
        ] {
            assert!(validate_local_rel(raw).is_err(), "{raw} must be rejected");
        }
        assert_eq!(validate_local_rel(" notes/a.md ").unwrap(), "notes/a.md");
        assert_eq!(validate_local_rel("a.md").unwrap(), "a.md");
        assert_eq!(validate_local_rel("./a.md").unwrap(), "a.md");
        assert_eq!(validate_local_rel("/a.md").unwrap(), "a.md");
        assert_eq!(validate_local_rel("a\\b.md").unwrap(), "a/b.md");
    }

    #[test]
    fn the_engine_boundary_check_is_what_rejects_a_escaped_target() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().canonicalize().expect("canonical root");
        let inside = root.join("notes").join("a.md");
        assert!(wunder_server::path_utils::is_within_root(&root, &inside));
        let escaped = root.join("..").join("outside.md");
        assert!(!wunder_server::path_utils::is_within_root(&root, &escaped));
        assert!(!wunder_server::path_utils::is_within_root(
            &root,
            &root.parent().expect("parent").join("outside.md")
        ));
    }

    #[test]
    fn default_local_name_is_the_cloud_file_tail() {
        assert_eq!(file_tail("notes/a.md"), "a.md");
        assert_eq!(file_tail("/notes/a.md"), "a.md");
        assert_eq!(file_tail(r"notes\sub\a.md"), "a.md");
        assert_eq!(file_tail("a.md"), "a.md");
        assert_eq!(file_tail("notes/"), "");
    }

    #[test]
    fn cloud_transfer_paths_reject_traversal_and_absolute_shapes() {
        for raw in [
            "",
            "..",
            "../secret",
            "notes/../../secret",
            r"notes\..\secret",
        ] {
            assert!(validate_cloud_rel(raw, false).is_err(), "{raw} rejected");
        }
        assert!(validate_cloud_rel("notes/报告.txt", false).is_ok());
        assert_eq!(
            validate_cloud_rel("/notes/a.md/", false).unwrap(),
            "notes/a.md"
        );
        assert_eq!(
            validate_cloud_rel("notes\\a.md", false).unwrap(),
            "notes/a.md"
        );
        assert_eq!(validate_cloud_rel("", true).unwrap(), "");
        assert_eq!(validate_cloud_rel(".", true).unwrap(), "");
        assert!(validate_cloud_rel("../root", true).is_err());
    }

    #[test]
    fn download_names_never_overwrite_existing_entries() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert_eq!(unique_file_name(dir.path(), "report.txt"), "report.txt");
        std::fs::write(dir.path().join("report.txt"), b"one").expect("seed file");
        assert_eq!(unique_file_name(dir.path(), "report.txt"), "report (1).txt");
        std::fs::write(dir.path().join("report (1).txt"), b"two").expect("seed file");
        assert_eq!(unique_file_name(dir.path(), "report.txt"), "report (2).txt");
        assert_eq!(
            unique_download_path(dir.path(), "report.txt"),
            dir.path().join("report (2).txt")
        );
        assert_eq!(unique_file_name(dir.path(), "README"), "README");
        std::fs::write(dir.path().join("README"), b"x").expect("seed file");
        assert_eq!(unique_file_name(dir.path(), "README"), "README (1)");
        assert_eq!(archive_file_name("notes"), "notes.zip");
        assert_eq!(archive_file_name("already.zip"), "already.zip");
        assert_eq!(archive_file_name(""), "workspace.zip");
    }

    #[test]
    fn cache_targets_isolate_same_names_and_stay_under_their_root() {
        let root = Path::new("/tmp/wunder-cloud-cache-test");
        let left = cloud_cache_target_under(root, "left/report.txt").expect("left target");
        let right = cloud_cache_target_under(root, "right/report.txt").expect("right target");
        assert_ne!(left, right);
        assert_eq!(
            left.file_name().and_then(|name| name.to_str()),
            Some("report.txt")
        );
        assert_eq!(
            right.file_name().and_then(|name| name.to_str()),
            Some("report.txt")
        );
        assert!(left.starts_with(root));
        assert!(right.starts_with(root));
    }

    #[test]
    fn download_destination_must_be_an_existing_directory() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert_eq!(
            validate_download_dir(&dir.path().to_string_lossy()).expect("dir"),
            dir.path()
        );
        let file = dir.path().join("file.txt");
        std::fs::write(&file, b"x").expect("seed file");
        assert!(validate_download_dir(&file.to_string_lossy()).is_err());
        assert!(validate_download_dir("").is_err());
        assert!(validate_download_dir(&dir.path().join("missing").to_string_lossy()).is_err());
    }

    #[test]
    fn cloud_paths_normalize_to_the_executor_root_marker() {
        assert_eq!(cloud_path(""), ".");
        assert_eq!(cloud_path("  "), ".");
        assert_eq!(cloud_path("/notes/"), "notes");
        assert_eq!(cloud_path(r"\notes\sub\"), "notes/sub");
        assert_eq!(cloud_path("notes/a.md"), "notes/a.md");
    }

    #[test]
    fn cloud_op_outcome_folds_the_ledger_answer() {
        let done = cloud_op_outcome(&json!({
            "status": "succeeded",
            "result": {"path": "/notes/plan.md"}
        }));
        assert_eq!(done, CloudOpOutcome::Done("notes/plan.md".to_string()));
        let failed = cloud_op_outcome(&json!({
            "status": "failed",
            "error_code": "PATH_NOT_FOUND",
            "error_summary": "no such entry"
        }));
        assert_eq!(
            failed,
            CloudOpOutcome::Failed("PATH_NOT_FOUND no such entry".to_string())
        );
        let silent = cloud_op_outcome(&json!({"status": "failed"}));
        assert_eq!(silent, CloudOpOutcome::Failed("云端操作失败".to_string()));
    }

    #[test]
    fn rename_targets_the_same_parent() {
        let destination = |source: &str, name: &str| match source.rsplit_once('/') {
            Some((parent, _)) => format!("{parent}/{name}"),
            None => name.to_string(),
        };
        assert_eq!(destination("notes/a.md", "b.md"), "notes/b.md");
        assert_eq!(destination("a.md", "b.md"), "b.md");
    }
}
