//! Workspace façade: bind threads to real user folders.
//!
//! Workspaces are the desktop's only organizational unit. Every thread lives
//! in exactly one workspace and its tool execution root is the bound folder,
//! so all file work happens directly in the user's project directory. This
//! layer owns CRUD, path validation and the one-time local migration; storage
//! and execution semantics stay in the shared engine.

use super::{NativeDesktop, NativeInterlinkEntry, NativeInterlinkListing};
use anyhow::{anyhow, bail, Result};
use std::{
    cmp::Ordering,
    collections::{BinaryHeap, HashMap},
    io::Read,
    path::{Component, Path, PathBuf},
};
use wunder_server::interlink::client::shadow::Sections;
use wunder_server::storage::{WorkspaceRecord, USER_PRIVATE_CONTAINER_ID};

#[cfg(windows)]
use std::ffi::OsStr;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::process::Command;

pub const WORKSPACE_ROOT_MISSING: &str = "工作区文件夹不存在或不可访问";

struct LocalListingCandidate(NativeInterlinkEntry);
impl PartialEq for LocalListingCandidate {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}
impl Eq for LocalListingCandidate {}
impl PartialOrd for LocalListingCandidate {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for LocalListingCandidate {
    fn cmp(&self, other: &Self) -> Ordering {
        (other.0.kind == "dir")
            .cmp(&(self.0.kind == "dir"))
            .then_with(|| natural_name_cmp(&self.0.name, &other.0.name))
            .then_with(|| self.0.name.cmp(&other.0.name))
    }
}

/// Compare numeric runs without parsing into machine integers. This keeps
/// sample2 before sample10 and supports arbitrarily long numeric file names.
fn natural_name_cmp(left: &str, right: &str) -> Ordering {
    let mut left = left.chars().flat_map(char::to_lowercase).peekable();
    let mut right = right.chars().flat_map(char::to_lowercase).peekable();
    loop {
        match (left.peek().copied(), right.peek().copied()) {
            (Some(a), Some(b)) if a.is_ascii_digit() && b.is_ascii_digit() => {
                let mut a = String::new();
                let mut b = String::new();
                while left.peek().is_some_and(char::is_ascii_digit) {
                    a.push(left.next().unwrap());
                }
                while right.peek().is_some_and(char::is_ascii_digit) {
                    b.push(right.next().unwrap());
                }
                let a = a.trim_start_matches('0');
                let b = b.trim_start_matches('0');
                let order = a.len().cmp(&b.len()).then_with(|| a.cmp(b));
                if order != Ordering::Equal {
                    return order;
                }
            }
            (Some(a), Some(b)) => {
                left.next();
                right.next();
                if a != b {
                    return a.cmp(&b);
                }
            }
            (None, None) => return Ordering::Equal,
            (None, _) => return Ordering::Less,
            (_, None) => return Ordering::Greater,
        }
    }
}

/// Icon choices offered by the workspace dialog; stored values outside this
/// set fall back to the default icon at read time.
pub const WORKSPACE_ICONS: &[&str] = &[
    "folder", "monitor", "martini", "cake", "cookie", "pyramid", "alien", "camera", "gear",
    "coffee", "heart", "robot", "ghost", "bell", "flask",
];

/// Palette choices offered by the workspace dialog.
pub const WORKSPACE_COLORS: &[&str] = &[
    "red",
    "green",
    "blue",
    "brown",
    "crimson",
    "pink",
    "purple",
    "yellow",
    "orange",
    "teal",
    "bright-blue",
    "gray",
    "black",
    "light-purple",
    "light-green",
];

/// Icon + color for a workspace created without an explicit choice. Creating a
/// workspace stays a two-field decision (folder + name): the visual pair is
/// drawn at random from the very tables the edit dialog still offers.
pub fn random_workspace_visual() -> (String, String) {
    let seed = *uuid::Uuid::new_v4().as_bytes();
    let icon = WORKSPACE_ICONS[usize::from(seed[0]) % WORKSPACE_ICONS.len()];
    let color = WORKSPACE_COLORS[usize::from(seed[1]) % WORKSPACE_COLORS.len()];
    (icon.to_string(), color.to_string())
}

#[derive(Clone, Debug)]
pub struct NativeWorkspace {
    pub workspace_id: String,
    pub name: String,
    /// Absolute host folder; tool execution and file access are rooted here.
    pub root_path: String,
    pub icon: String,
    pub color: String,
    pub sort_index: i64,
    pub created_at: f64,
    pub updated_at: f64,
    /// Non-archived threads bound to this workspace.
    pub thread_count: i64,
}

#[derive(Clone, Debug)]
pub struct WorkspacePathReport {
    pub path: String,
    pub exists: bool,
    pub is_directory: bool,
    pub readable: bool,
    pub writable: bool,
    /// Workspace already bound to this exact folder.
    pub occupied_by: Option<String>,
    /// Workspace whose folder contains this path.
    pub nested_in: Option<String>,
    /// Workspace folder inside this path.
    pub contains: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct WorkspaceDeleteSummary {
    pub archived_threads: u64,
    pub deleted_threads: u64,
}

/// Input for create/update; `workspace_id` empty means create.
#[derive(Clone, Debug, Default)]
pub struct WorkspaceEdit {
    pub workspace_id: String,
    pub name: String,
    pub root_path: String,
    pub icon: String,
    pub color: String,
}

impl NativeDesktop {
    pub fn list_workspaces(&self) -> Result<Vec<NativeWorkspace>> {
        let storage = self.state().storage.as_ref();
        let records = storage.list_workspaces(self.user_id())?;
        let counts: HashMap<String, i64> = storage
            .count_chat_sessions_by_workspace(self.user_id())?
            .into_iter()
            .collect();
        Ok(records
            .into_iter()
            .map(|record| {
                let thread_count = counts
                    .get(&record.workspace_id)
                    .copied()
                    .unwrap_or_default();
                native_workspace(&record, thread_count)
            })
            .collect())
    }

    pub fn get_workspace(&self, workspace_id: &str) -> Result<NativeWorkspace> {
        let cleaned = workspace_id.trim();
        if cleaned.is_empty() {
            bail!("工作区不存在");
        }
        let record = self
            .state()
            .storage
            .get_workspace(self.user_id(), cleaned)?
            .ok_or_else(|| anyhow!("工作区不存在"))?;
        let thread_count = self
            .state()
            .storage
            .count_chat_sessions_by_workspace(self.user_id())?
            .into_iter()
            .find(|(id, _)| id == cleaned)
            .map(|(_, count)| count)
            .unwrap_or_default();
        Ok(native_workspace(&record, thread_count))
    }

    pub fn create_workspace(
        &self,
        name: &str,
        root_path: &str,
        icon: &str,
        color: &str,
    ) -> Result<NativeWorkspace> {
        let record = self.store_workspace(&WorkspaceEdit {
            name: name.to_string(),
            root_path: root_path.to_string(),
            icon: icon.to_string(),
            color: color.to_string(),
            ..WorkspaceEdit::default()
        })?;
        self.publish_workspace_change(&record);
        Ok(native_workspace(&record, 0))
    }

    pub fn update_workspace(&self, edit: &WorkspaceEdit) -> Result<NativeWorkspace> {
        let record = self.store_workspace(edit)?;
        self.publish_workspace_change(&record);
        let thread_count = self
            .state()
            .storage
            .count_chat_sessions_by_workspace(self.user_id())?
            .into_iter()
            .find(|(id, _)| id == &record.workspace_id)
            .map(|(_, count)| count)
            .unwrap_or_default();
        Ok(native_workspace(&record, thread_count))
    }

    /// Delete a workspace folder binding only. Threads are archived or their
    /// records removed per the caller's choice; disk contents are never
    /// touched.
    pub fn delete_workspace(
        &self,
        workspace_id: &str,
        delete_threads: bool,
    ) -> Result<WorkspaceDeleteSummary> {
        let cleaned = workspace_id.trim();
        if cleaned.is_empty() {
            bail!("工作区不存在");
        }
        let storage = self.state().storage.as_ref();
        let record = storage
            .get_workspace(self.user_id(), cleaned)?
            .ok_or_else(|| anyhow!("工作区不存在"))?;
        let mut summary = WorkspaceDeleteSummary::default();
        if delete_threads {
            summary.deleted_threads = self.discard_workspace_threads(cleaned)? as u64;
        } else {
            // 归档的线程保留 workspace_id，但工作区行马上就没了。先把名字和
            // 文件夹记下来：归档列表才说得清这些线程原来在哪，还原时也才知道
            // 该把它们放回哪个文件夹。
            storage.remember_workspace_binding(&record)?;
            summary.archived_threads = self.archive_workspace_threads(cleaned)? as u64;
        }
        storage.delete_workspace(self.user_id(), cleaned)?;
        self.state().workspace.unregister_workspace_root(cleaned);
        self.invalidate_workspace_projection();
        Ok(summary)
    }

    /// Keep the interlink tunnel in step with workspace CRUD: the real folder
    /// becomes reachable for remote commands right away, and the shadow's
    /// workspace section re-projects on the next merge window so the cloud
    /// workspace list stays current without waiting for the periodic full.
    fn publish_workspace_change(&self, record: &WorkspaceRecord) {
        self.state()
            .workspace
            .register_workspace_root(&record.workspace_id, &record.root_path);
        self.invalidate_workspace_projection();
    }

    fn invalidate_workspace_projection(&self) {
        if let Some(client) = wunder_server::interlink::client::shared() {
            client.invalidate_shadow(Sections::WORKSPACE);
        }
    }

    /// Persist sidebar ordering; ids not present keep their previous index.
    pub fn reorder_workspaces(&self, ids: &[String]) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let storage = self.state().storage.as_ref();
        let mut known: HashMap<String, WorkspaceRecord> = storage
            .list_workspaces(self.user_id())?
            .into_iter()
            .map(|record| (record.workspace_id.clone(), record))
            .collect();
        for (index, id) in ids.iter().enumerate() {
            let Some(mut record) = known.remove(id.trim()) else {
                continue;
            };
            record.sort_index = index as i64;
            record.updated_at = now_ts();
            storage.upsert_workspace(&record)?;
        }
        Ok(())
    }

    /// Validate a candidate folder before create/update. Read/write probes
    /// use temporary names inside the directory and clean up after themselves.
    pub fn validate_workspace_path(&self, raw_path: &str) -> Result<WorkspacePathReport> {
        self.validate_workspace_edit_path(raw_path, "")
    }

    /// Validate an edited binding without treating its own folder as occupied.
    /// Other workspace bindings keep the same overlap and permission checks.
    pub fn validate_workspace_edit_path(
        &self,
        raw_path: &str,
        workspace_id: &str,
    ) -> Result<WorkspacePathReport> {
        let path = raw_path.trim();
        let mut report = WorkspacePathReport {
            path: path.to_string(),
            exists: false,
            is_directory: false,
            readable: false,
            writable: false,
            occupied_by: None,
            nested_in: None,
            contains: None,
        };
        if path.is_empty() {
            return Ok(report);
        }
        let Ok(root) = normalize_root(path) else {
            return Ok(report);
        };
        report.exists = true;
        report.is_directory = root.is_dir();
        if !report.is_directory {
            return Ok(report);
        }
        report.readable = std::fs::read_dir(&root).is_ok();
        report.writable = probe_writable(&root);
        for record in self.state().storage.list_workspaces(self.user_id())? {
            if record.workspace_id == workspace_id {
                continue;
            }
            let other = workspace_canonical(Path::new(&record.root_path));
            if paths_equal(&other, &root) {
                report.occupied_by = Some(record.name);
            } else if workspace_contains(&root, &other) {
                report.contains = Some(record.name);
            } else if workspace_contains(&other, &root) {
                report.nested_in = Some(record.name);
            }
        }
        Ok(report)
    }

    /// Resolve and canonicalize a workspace folder for create/update.
    fn resolve_new_root(&self, raw_path: &str, exclude_id: &str) -> Result<PathBuf> {
        let path = raw_path.trim();
        if path.is_empty() {
            bail!("请选择工作区文件夹");
        }
        let root = normalize_root(path).map_err(|_| anyhow!(WORKSPACE_ROOT_MISSING))?;
        if !root.is_dir() {
            bail!(WORKSPACE_ROOT_MISSING);
        }
        if !probe_writable(&root) {
            bail!("文件夹没有写入权限");
        }
        for record in self.state().storage.list_workspaces(self.user_id())? {
            if record.workspace_id == exclude_id {
                continue;
            }
            let other = workspace_canonical(Path::new(&record.root_path));
            if paths_equal(&other, &root) {
                bail!("该文件夹已被工作区「{}」使用", record.name);
            }
            if workspace_contains(&root, &other) || workspace_contains(&other, &root) {
                bail!("工作区文件夹不能嵌套其他工作区文件夹");
            }
        }
        Ok(root)
    }

    fn store_workspace(&self, edit: &WorkspaceEdit) -> Result<WorkspaceRecord> {
        let name = edit.name.trim();
        if name.is_empty() || name.chars().count() > 60 {
            bail!("工作区名称无效");
        }
        if name.chars().any(char::is_control) {
            bail!("工作区名称无效");
        }
        let storage = self.state().storage.as_ref();
        let creating = edit.workspace_id.trim().is_empty();
        let now = now_ts();
        let record = if creating {
            let root = self.resolve_new_root(&edit.root_path, "")?;
            // An empty choice means "assign one": create never asks the user to
            // pick a glyph or a swatch, editing still can.
            let (auto_icon, auto_color) = random_workspace_visual();
            if storage
                .find_workspace_by_root(self.user_id(), &root.to_string_lossy())?
                .is_some()
            {
                bail!("该文件夹已被其他工作区使用");
            }
            WorkspaceRecord {
                workspace_id: format!("ws_{}", uuid::Uuid::new_v4().simple()),
                user_id: self.user_id().to_string(),
                name: name.to_string(),
                root_path: root.to_string_lossy().into_owned(),
                icon: if edit.icon.trim().is_empty() {
                    auto_icon
                } else {
                    normalize_choice(&edit.icon, "folder", WORKSPACE_ICONS)
                },
                color: if edit.color.trim().is_empty() {
                    auto_color
                } else {
                    normalize_choice(&edit.color, "blue", WORKSPACE_COLORS)
                },
                sort_index: storage.next_workspace_sort_index(self.user_id())?,
                created_at: now,
                updated_at: now,
            }
        } else {
            let workspace_id = edit.workspace_id.trim();
            let mut record = storage
                .get_workspace(self.user_id(), workspace_id)?
                .ok_or_else(|| anyhow!("工作区不存在"))?;
            let root = self.resolve_new_root(&edit.root_path, workspace_id)?;
            record.name = name.to_string();
            record.root_path = root.to_string_lossy().into_owned();
            record.icon = normalize_choice(&edit.icon, &record.icon, WORKSPACE_ICONS);
            record.color = normalize_choice(&edit.color, &record.color, WORKSPACE_COLORS);
            record.updated_at = now;
            record
        };
        storage.upsert_workspace(&record)?;
        Ok(record)
    }

    fn archive_workspace_threads(&self, workspace_id: &str) -> Result<usize> {
        let storage = self.state().storage.as_ref();
        let mut archived = 0;
        const PAGE: i64 = 200;
        loop {
            // Each write removes a row from the active query. Always drain
            // its first page; advancing an offset would skip remaining rows.
            let (records, _) = storage.list_chat_sessions_by_workspace(
                self.user_id(),
                workspace_id,
                Some("active"),
                0,
                PAGE,
            )?;
            let page = records.len();
            for mut record in records {
                record.status = "archived".into();
                record.updated_at = now_ts();
                storage.upsert_chat_session(&record)?;
                archived += 1;
            }
            if page < PAGE as usize {
                break;
            }
        }
        Ok(archived)
    }

    /// Re-establish the workspace an archived thread was bound to.
    ///
    /// A deleted workspace keeps no row, so the only way back is its recorded
    /// snapshot (name + folder) or a folder the user picks while restoring.
    /// Returns the workspace the thread should be bound to plus whether that
    /// workspace row had to be created; `None` means neither candidate is
    /// usable and the caller has to fall back.
    pub(crate) fn recover_workspace_binding(
        &self,
        workspace_id: &str,
        chosen_root: Option<&str>,
    ) -> Result<Option<(WorkspaceRecord, bool)>> {
        let storage = self.state().storage.as_ref();
        let id = workspace_id.trim();
        if !id.is_empty() {
            if let Some(record) = storage.get_workspace(self.user_id(), id)? {
                return Ok(Some((record, false)));
            }
        }
        let snapshot = if id.is_empty() {
            None
        } else {
            storage
                .removed_workspace_bindings(self.user_id())?
                .into_iter()
                .find(|row| row.workspace_id == id)
        };
        // The recorded folder is the user's own binding, so it wins over a
        // folder picked later; a moved folder only exists in the picker.
        let mut candidates: Vec<&str> = Vec::new();
        if let Some(row) = snapshot.as_ref() {
            let recorded = row.root_path.trim();
            if !recorded.is_empty() {
                candidates.push(recorded);
            }
        }
        if let Some(chosen) = chosen_root.map(str::trim).filter(|root| !root.is_empty()) {
            if !candidates.contains(&chosen) {
                candidates.push(chosen);
            }
        }
        for candidate in candidates {
            let Ok(root) = normalize_root(candidate) else {
                continue;
            };
            if !root.is_dir() {
                continue;
            }
            // The same folder may already belong to another workspace (the user
            // re-added it by hand). Reuse that row instead of duplicating the
            // directory under a second id.
            let existing = storage
                .list_workspaces(self.user_id())?
                .into_iter()
                .find(|row| paths_equal(Path::new(&row.root_path), &root));
            if let Some(record) = existing {
                return Ok(Some((record, false)));
            }
            let now = now_ts();
            let workspace_id = if id.is_empty() {
                format!("ws_{}", uuid::Uuid::new_v4().simple())
            } else {
                id.to_string()
            };
            let name = snapshot
                .as_ref()
                .map(|row| row.name.trim().to_string())
                .filter(|name| !name.is_empty())
                .or_else(|| {
                    root.file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                })
                .unwrap_or_else(|| "工作区".to_string());
            let (auto_icon, auto_color) = random_workspace_visual();
            let record = WorkspaceRecord {
                workspace_id,
                user_id: self.user_id().to_string(),
                name,
                root_path: root.to_string_lossy().into_owned(),
                icon: snapshot
                    .as_ref()
                    .map(|row| normalize_choice(&row.icon, &auto_icon, WORKSPACE_ICONS))
                    .unwrap_or(auto_icon),
                color: snapshot
                    .as_ref()
                    .map(|row| normalize_choice(&row.color, &auto_color, WORKSPACE_COLORS))
                    .unwrap_or(auto_color),
                sort_index: storage.next_workspace_sort_index(self.user_id())?,
                created_at: now,
                updated_at: now,
            };
            storage.upsert_workspace(&record)?;
            self.state()
                .workspace
                .register_workspace_root(&record.workspace_id, &record.root_path);
            self.invalidate_workspace_projection();
            return Ok(Some((record, true)));
        }
        Ok(None)
    }

    /// Whether restoring a thread bound to `workspace_id` must ask the reader
    /// for a folder: the binding is gone and its recorded folder is unusable
    /// (never recorded, moved away or deleted).
    pub(crate) fn archived_workspace_needs_folder(&self, workspace_id: &str) -> bool {
        let id = workspace_id.trim();
        if id.is_empty() {
            return true;
        }
        let Ok(bindings) = self
            .state()
            .storage
            .removed_workspace_bindings(self.user_id())
        else {
            return true;
        };
        let Some(row) = bindings.into_iter().find(|row| row.workspace_id == id) else {
            return true;
        };
        let recorded = row.root_path.trim();
        if recorded.is_empty() {
            return true;
        }
        !normalize_root(recorded).is_ok_and(|root| root.is_dir())
    }

    fn discard_workspace_threads(&self, workspace_id: &str) -> Result<usize> {
        let storage = self.state().storage.as_ref();
        let mut deleted = 0;
        const PAGE: i64 = 200;
        loop {
            let (records, _) = storage.list_chat_sessions_by_workspace(
                self.user_id(),
                workspace_id,
                None,
                0,
                PAGE,
            )?;
            let page = records.len();
            for record in records {
                storage.delete_chat_session(self.user_id(), &record.session_id)?;
                deleted += 1;
            }
            if page < PAGE as usize {
                break;
            }
        }
        Ok(deleted)
    }

    /// Open one workspace file with the OS default application. Paths are
    /// relative to the workspace root and cannot escape it. Persisted chat
    /// attachments resolve to the controlled private workspace instead.
    pub fn open_workspace_resource(&self, root_path: &str, relative: &str) -> Result<()> {
        open_in_os(&self.workspace_open_target(root_path, relative)?)
    }

    /// Open one reference the transcript shows as a card (a Markdown picture,
    /// a document card, or a process row's file chip) with the OS default
    /// application.
    ///
    /// A click must act on the file the reader sees, so the source resolves in
    /// the same order the transcript's picture loader uses — persisted chat
    /// attachments remap to the private store, a single-root local install may
    /// reference any local card file by absolute path, and everything else
    /// stays inside the workspace. The absolute-path shortcut is limited to the
    /// extensions the renderer can turn into a card, so a click can never
    /// launch an arbitrary executable the message merely names.
    pub fn open_chat_resource(&self, root_path: &str, source: &str) -> Result<()> {
        open_in_os(&self.chat_resource_target(root_path, source)?)
    }

    /// Open one card whose pixels travel inline (`data:` URL) with the OS
    /// default application.
    ///
    /// The composer echoes a screenshot or a pasted picture into the bubble
    /// with its own data URL, and a parked or failed send never reaches the
    /// durable turn that would swap the stored path in. Handing that string to
    /// the workspace resolvers fails, and the previous external-link fallback
    /// copied it — so a click pasted megabytes of base64 instead of showing the
    /// picture. The inline bytes are materialised once and then opened.
    pub fn open_inline_resource(&self, source: &str) -> Result<()> {
        open_in_os(&self.inline_resource_target(source)?)
    }

    /// Materialise one `data:` reference as a temp file and return its path.
    /// Public so the contract tests can assert the bytes and the extension
    /// without launching a system application.
    pub fn inline_resource_target(&self, source: &str) -> Result<PathBuf> {
        let (mime, bytes) = decode_inline_resource(source)?;
        let directory = std::env::temp_dir().join(INLINE_RESOURCE_DIR);
        std::fs::create_dir_all(&directory)?;
        let path = directory.join(inline_resource_name(&mime, &bytes));
        if !path.exists() {
            std::fs::write(&path, &bytes)?;
        }
        Ok(path)
    }

    /// Resolve one transcript reference to the workspace document a platform
    /// provider can serve: `(workspace id, workspace-relative path)`.
    ///
    /// The Android shell cannot hand a bare host path to another app — its
    /// viewer receives a content URI minted from a registered workspace id and
    /// a relative path. The click therefore resolves exactly like
    /// [`Self::open_chat_resource`] and then maps the host file back onto the
    /// workspace that contains it, so a card and the menu entry beside it open
    /// the same file. References outside every workspace (for example a chat
    /// attachment in the private container) have no provider route and keep the
    /// explicit error instead of opening something else.
    pub fn chat_resource_document(
        &self,
        root_path: &str,
        source: &str,
    ) -> Result<(String, String)> {
        let target = self.chat_resource_target(root_path, source)?;
        match self.workspace_document_for(&target) {
            Some(route) => Ok(route),
            None => bail!("文件不在工作区内"),
        }
    }

    /// Provider route for one host file the transcript already resolved:
    /// `(workspace id, workspace-relative path)`, or `None` when the file lives
    /// outside every workspace.
    ///
    /// Platforms that can serve any readable local file (one-shot content
    /// grants) ask this first so a workspace card keeps using the workspace
    /// provider; everything else falls back to the local-file route.
    pub fn workspace_document_for(&self, target: &Path) -> Option<(String, String)> {
        let workspaces = self.list_workspaces().ok()?;
        workspaces.into_iter().find_map(|workspace| {
            workspace_relative_target(&workspace.root_path, target)
                .map(|relative| (workspace.workspace_id, relative))
        })
    }

    /// Show one workspace entry where it lives on disk. Windows selects the
    /// entry inside its parent folder; Linux and macOS open the parent folder
    /// because there is no portable "select this item" request. Same path
    /// resolution and containment rules as `open_workspace_resource`.
    pub fn reveal_workspace_resource(&self, root_path: &str, relative: &str) -> Result<()> {
        reveal_in_os(&self.workspace_open_target(root_path, relative)?)
    }

    /// Resolve a menu entry to its host file, rejecting anything outside the
    /// bound root and entries that no longer exist on disk.
    fn workspace_open_target(&self, root_path: &str, relative: &str) -> Result<PathBuf> {
        let target = if let Some(target) = self.chat_attachment_target(relative)? {
            target
        } else {
            // Same root form as every other workspace entry point: a raw
            // `PathBuf::from` here kept the caller's spelling and made the
            // containment check reject perfectly valid nested files.
            let root = normalize_root(root_path)?;
            if !root.is_dir() {
                bail!(WORKSPACE_ROOT_MISSING);
            }
            workspace_resource_target(&root, relative)?
        };
        if !target.exists() {
            bail!("文件不存在");
        }
        Ok(target)
    }

    /// Resolve one transcript reference to its host file. Same order as
    /// [`Self::resolve_image_target`], because a click has to reach whatever
    /// the row rendered; the workspace containment check stays in force for
    /// relative sources and for every extension that is not a transcript card.
    /// Public so the contract tests and smoke checks can assert the resolution
    /// without launching a system application.
    pub fn chat_resource_target(&self, root_path: &str, source: &str) -> Result<PathBuf> {
        if let Some(target) = self.chat_attachment_target(source)? {
            return require_existing(target);
        }
        if is_transcript_card(source) {
            if let Some(target) = self.local_absolute_target(source)? {
                return require_existing(target);
            }
        }
        if root_path.trim().is_empty() {
            bail!("当前会话没有可用的本地工作区");
        }
        let root = normalize_root(root_path)?;
        if !root.is_dir() {
            bail!(WORKSPACE_ROOT_MISSING);
        }
        require_existing(workspace_resource_target(&root, source)?)
    }

    /// Resolve one workspace-relative path to its absolute host file for the
    /// drag-out gesture. The path must exist inside the workspace root.
    pub fn workspace_local_resolve(&self, root_path: &str, relative: &str) -> Result<PathBuf> {
        let root = normalize_root(root_path)?;
        if !root.is_dir() {
            bail!(WORKSPACE_ROOT_MISSING);
        }
        let target = workspace_resource_target(&root, relative)?;
        if !target.is_file() {
            bail!("只有文件支持拖出");
        }
        Ok(target)
    }

    /// Create one directory inside the workspace. The name is a single path
    /// segment; the parent may be nested ("notes/archive").
    pub fn workspace_local_mkdir(&self, root_path: &str, relative: &str) -> Result<()> {
        let target = self.workspace_new_target(root_path, relative)?;
        std::fs::create_dir_all(&target).map_err(|error| anyhow!("创建目录失败：{error}"))?;
        Ok(())
    }

    /// Create one empty file inside the workspace. An existing entry is never
    /// overwritten — the cloud write semantics do not apply to disk content.
    pub fn workspace_local_write(&self, root_path: &str, relative: &str) -> Result<()> {
        let target = self.workspace_new_target(root_path, relative)?;
        if target.exists() {
            bail!("同名文件或目录已存在");
        }
        std::fs::write(&target, b"").map_err(|error| anyhow!("创建文件失败：{error}"))?;
        Ok(())
    }

    /// Copy one dropped OS file into the workspace root (drag-in upload for a
    /// local folder). The stored name is the file's own; an existing entry is
    /// replaced, matching the cloud write semantics.
    pub fn workspace_local_upload(&self, root_path: &str, source: &Path) -> Result<String> {
        self.workspace_local_upload_to(root_path, "", source)
    }

    /// Copy a dropped file into the selected workspace-relative directory.
    /// Resolving both the parent and existing destination prevents symlinks
    /// from redirecting a local copy outside the workspace, and copying a file
    /// onto itself is a no-op rather than a destructive truncation.
    pub fn workspace_local_upload_to(
        &self,
        root_path: &str,
        directory: &str,
        source: &Path,
    ) -> Result<String> {
        let root = normalize_root(root_path)?;
        if !root.is_dir() {
            bail!(WORKSPACE_ROOT_MISSING);
        }
        let meta = std::fs::metadata(source).map_err(|error| anyhow!("读取失败：{error}"))?;
        if meta.is_dir() {
            bail!("目录不支持直接上传");
        }
        let name = source
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .ok_or_else(|| anyhow!("无效的文件名"))?;
        validate_entry_name(&name)?;
        let parent = if directory.is_empty() {
            root.clone()
        } else {
            workspace_resource_target(&root, directory)?
        };
        if !parent.is_dir() {
            bail!("目标目录不存在");
        }
        let target = parent.join(&name);
        if target.exists() {
            if !workspace_contains(&root, &target) {
                bail!("路径超出当前工作区");
            }
            // Copying a file onto itself must not truncate it; compare the
            // same identity the workspace uses elsewhere (casing, links).
            if paths_equal(&target, source) {
                return Ok(if directory.is_empty() {
                    name
                } else {
                    format!("{directory}/{name}")
                });
            }
        }
        std::fs::copy(source, &target).map_err(|error| anyhow!("复制失败：{error}"))?;
        Ok(if directory.is_empty() {
            name
        } else {
            format!("{directory}/{name}")
        })
    }

    /// Rename one workspace entry within its own parent directory.
    pub fn workspace_local_rename(
        &self,
        root_path: &str,
        relative: &str,
        new_name: &str,
    ) -> Result<()> {
        validate_entry_name(new_name)?;
        let root = normalize_root(root_path)?;
        if !root.is_dir() {
            bail!(WORKSPACE_ROOT_MISSING);
        }
        let source = workspace_resource_target(&root, relative)?;
        let parent = source
            .parent()
            .ok_or_else(|| anyhow!("路径超出当前工作区"))?;
        let target = parent.join(new_name.trim());
        if paths_equal(&target, &source) {
            return Ok(());
        }
        if target.exists() {
            bail!("同名文件或目录已存在");
        }
        std::fs::rename(&source, &target).map_err(|error| anyhow!("重命名失败：{error}"))?;
        Ok(())
    }

    /// Move one workspace entry (file or directory) into a target directory of
    /// the same workspace, keeping its name. `target_dir` empty = the root.
    /// Same-parent moves degrade to the rename above; a directory is refused
    /// into itself or its own subtree.
    pub fn workspace_local_move(
        &self,
        root_path: &str,
        relative: &str,
        target_dir: &str,
    ) -> Result<()> {
        let root = normalize_root(root_path)?;
        if !root.is_dir() {
            bail!(WORKSPACE_ROOT_MISSING);
        }
        let source = workspace_resource_target(&root, relative)?;
        if paths_equal(&source, &root) {
            bail!("不能移动工作区根目录");
        }
        if !source.exists() {
            bail!("源文件或目录不存在");
        }
        let name = source
            .file_name()
            .map(|name| name.to_os_string())
            .ok_or_else(|| anyhow!("路径超出当前工作区"))?;
        let destination_dir = if target_dir.is_empty() {
            root.clone()
        } else {
            let dir = workspace_resource_target(&root, target_dir)?;
            if !dir.is_dir() {
                bail!("目标目录不存在");
            }
            if paths_equal(&dir, &source) || dir.starts_with(&source) {
                bail!("不能把目录移动到它自己或它的子目录里");
            }
            dir
        };
        let target = destination_dir.join(&name);
        if paths_equal(&target, &source) {
            return Ok(());
        }
        if target.exists() {
            bail!("目标位置已有同名文件或目录");
        }
        std::fs::rename(&source, &target).map_err(|error| anyhow!("移动失败：{error}"))?;
        Ok(())
    }

    /// Delete one workspace entry; directories go with their whole subtree.
    /// The workspace root itself is never deletable.
    pub fn workspace_local_delete(&self, root_path: &str, relative: &str) -> Result<()> {
        let root = normalize_root(root_path)?;
        if !root.is_dir() {
            bail!(WORKSPACE_ROOT_MISSING);
        }
        let target = workspace_resource_target(&root, relative)?;
        if paths_equal(&target, &root) {
            bail!("不能删除工作区根目录");
        }
        if target.is_dir() {
            std::fs::remove_dir_all(&target).map_err(|error| anyhow!("删除失败：{error}"))?;
        } else {
            std::fs::remove_file(&target).map_err(|error| anyhow!("删除失败：{error}"))?;
        }
        Ok(())
    }

    /// Remove every child of one workspace folder; the folder itself stays.
    /// Nested directories go with their contents, like `workspace_local_delete`.
    /// Returns how many top-level entries were removed.
    pub fn workspace_local_clear(&self, root_path: &str, path: &str) -> Result<usize> {
        let root = normalize_root(root_path)?;
        if !root.is_dir() {
            bail!(WORKSPACE_ROOT_MISSING);
        }
        let dir = if path.is_empty() {
            root.clone()
        } else {
            workspace_resource_target(&root, path)?
        };
        if !dir.is_dir() {
            bail!("目录不存在");
        }
        let mut removed = 0usize;
        for item in std::fs::read_dir(&dir)? {
            let Ok(item) = item else { continue };
            let target = item.path();
            if target.is_dir() {
                std::fs::remove_dir_all(&target).map_err(|error| anyhow!("删除失败：{error}"))?;
            } else {
                std::fs::remove_file(&target).map_err(|error| anyhow!("删除失败：{error}"))?;
            }
            removed += 1;
        }
        Ok(removed)
    }

    /// Validate a new-entry relative path and resolve it under `root`. Unlike
    /// `workspace_resource_target` the entry does not exist yet, so the
    /// boundary check is purely lexical.
    fn workspace_new_target(&self, root_path: &str, relative: &str) -> Result<PathBuf> {
        let root = normalize_root(root_path)?;
        if !root.is_dir() {
            bail!(WORKSPACE_ROOT_MISSING);
        }
        workspace_new_entry_target(&root, relative)
    }

    /// List one local workspace folder for the working-directory region. Paths
    /// are relative to the workspace root and cannot escape it; the result uses
    /// the same shape as the cloud listing so the panel projects either source
    /// identically. Mutations run through the `workspace_local_*` façade.
    pub fn workspace_local_listing(
        &self,
        root_path: &str,
        path: &str,
        offset: u64,
    ) -> Result<NativeInterlinkListing> {
        const LOCAL_PAGE: usize = 200;
        const BROWSE_CAP: usize = 2000;
        if offset >= BROWSE_CAP as u64 {
            bail!("已达到目录浏览上限");
        }
        let root = normalize_root(root_path)?;
        if !root.is_dir() {
            bail!(WORKSPACE_ROOT_MISSING);
        }
        // The root page is the workspace folder itself; children resolve under
        // it through the same boundary check the open path uses.
        let dir = if path.is_empty() {
            root.clone()
        } else {
            workspace_resource_target(&root, path)?
        };
        if !dir.is_dir() {
            bail!("目录不存在");
        }
        // Keep only the requested prefix while scanning. Large host folders
        // must not allocate a complete directory listing just to show 200 rows.
        let keep = (offset as usize + LOCAL_PAGE).min(BROWSE_CAP);
        let mut entries: BinaryHeap<LocalListingCandidate> = BinaryHeap::with_capacity(keep);
        let mut total = 0u64;
        for item in std::fs::read_dir(&dir)? {
            let Ok(item) = item else { continue };
            let name = item.file_name().to_string_lossy().to_string();
            if name.is_empty() {
                continue;
            }
            let Ok(kind) = item.file_type() else { continue };
            let is_dir = kind.is_dir();
            total += 1;
            let candidate = LocalListingCandidate(NativeInterlinkEntry {
                name: name.clone(),
                path: if path.is_empty() {
                    name
                } else {
                    format!("{path}/{name}")
                },
                kind: if is_dir { "dir".into() } else { "file".into() },
                size: 0,
                updated_time: String::new(),
            });
            if entries.len() < keep {
                entries.push(candidate);
            } else if entries.peek().is_some_and(|last| candidate < *last) {
                entries.pop();
                entries.push(candidate);
            }
        }
        let page = entries
            .into_sorted_vec()
            .into_iter()
            .map(|candidate| candidate.0)
            .skip(offset as usize)
            .take(LOCAL_PAGE)
            .map(|mut entry| {
                // 目录不显示大小：少一次 stat（Windows 上每页就是两百次
                // 重新解析路径 + 打开句柄，杀软在场时最贵的那一部分）。
                if entry.kind != "dir" {
                    entry.size = std::fs::metadata(dir.join(&entry.name))
                        .map(|metadata| metadata.len())
                        .unwrap_or(0);
                }
                entry
            })
            .collect();
        Ok(NativeInterlinkListing {
            status: "succeeded".into(),
            path: path.to_string(),
            entries: page,
            total,
            error: None,
            command_id: None,
        })
    }

    /// Filename search over one local workspace folder for the working-
    /// directory region: a bounded depth-first walk matching the keyword as a
    /// case-insensitive substring of entry names. The result reuses the cloud
    /// listing shape, so the panel projects both sources identically.
    pub fn workspace_local_search(
        &self,
        root_path: &str,
        keyword: &str,
    ) -> Result<NativeInterlinkListing> {
        const SEARCH_RESULTS: usize = 200;
        const SEARCH_VISITED: usize = 20_000;
        const SEARCH_DEPTH: usize = 12;
        let keyword = keyword.trim();
        anyhow::ensure!(!keyword.is_empty(), "关键词为空");
        let root = normalize_root(root_path)?;
        if !root.is_dir() {
            bail!(WORKSPACE_ROOT_MISSING);
        }
        let needle: String = keyword.chars().flat_map(char::to_lowercase).collect();
        let mut matches: Vec<NativeInterlinkEntry> = Vec::new();
        let mut visited = 0usize;
        let mut stack: Vec<(PathBuf, String, usize)> = vec![(root, String::new(), 0)];
        'walk: while let Some((dir, prefix, depth)) = stack.pop() {
            let Ok(items) = std::fs::read_dir(&dir) else {
                continue;
            };
            for item in items.flatten() {
                visited += 1;
                if visited >= SEARCH_VISITED || matches.len() >= SEARCH_RESULTS {
                    break 'walk;
                }
                let name = item.file_name().to_string_lossy().to_string();
                if name.is_empty() || name.starts_with('.') {
                    continue;
                }
                let Ok(kind) = item.file_type() else { continue };
                let is_dir = kind.is_dir();
                let hay: String = name.chars().flat_map(char::to_lowercase).collect();
                let path = if prefix.is_empty() {
                    name.clone()
                } else {
                    format!("{prefix}/{name}")
                };
                if hay.contains(&needle) {
                    let size = if is_dir {
                        0
                    } else {
                        item.metadata().map(|meta| meta.len()).unwrap_or(0)
                    };
                    matches.push(NativeInterlinkEntry {
                        name: name.clone(),
                        path: path.clone(),
                        kind: if is_dir { "dir".into() } else { "file".into() },
                        size,
                        updated_time: String::new(),
                    });
                }
                if is_dir && depth + 1 < SEARCH_DEPTH {
                    stack.push((item.path(), path, depth + 1));
                }
            }
        }
        matches.sort_by(|a, b| {
            (b.kind == "dir")
                .cmp(&(a.kind == "dir"))
                .then_with(|| natural_name_cmp(&a.name, &b.name))
                .then_with(|| a.name.cmp(&b.name))
        });
        Ok(NativeInterlinkListing {
            status: "succeeded".into(),
            path: String::new(),
            total: matches.len() as u64,
            entries: matches,
            error: None,
            command_id: None,
        })
    }

    /// Copy one workspace entry — or, for the root, every child entry — out of
    /// the workspace into a user-picked destination folder. This is the local
    /// working directory's download: a plain host copy, no archive detour.
    /// Existing entries in the destination are replaced, matching the upload
    /// semantics. Returns the number of top-level entries copied.
    pub fn workspace_local_export(
        &self,
        root_path: &str,
        relative: &str,
        destination: &str,
    ) -> Result<u64> {
        let root = normalize_root(root_path)?;
        if !root.is_dir() {
            bail!(WORKSPACE_ROOT_MISSING);
        }
        let destination = PathBuf::from(destination);
        if !destination.is_dir() {
            bail!("目标文件夹不存在");
        }
        if relative.is_empty() {
            let mut copied = 0u64;
            for item in std::fs::read_dir(&root)? {
                let item = item?;
                if item.file_name().to_string_lossy().starts_with('.') {
                    continue;
                }
                copy_entry_out(&item.path(), &destination.join(item.file_name()))?;
                copied += 1;
            }
            return Ok(copied);
        }
        let source = workspace_resource_target(&root, relative)?;
        if !source.exists() {
            bail!("文件不存在");
        }
        let name = source
            .file_name()
            .ok_or_else(|| anyhow!("无效的路径"))?
            .to_owned();
        copy_entry_out(&source, &destination.join(name))?;
        Ok(1)
    }

    /// Resolve one Markdown image reference to the file it reads.
    ///
    /// Chat attachments are persisted in the private user workspace, while
    /// their message-facing path uses the public `/workspaces/<scope>/…`
    /// namespace (or, in the local single-root form, an absolute path inside
    /// the private workspace). The active thread can belong to a user-selected
    /// workspace, so resolving that path against `root` would point at the
    /// wrong folder and leave the image stuck at "暂未加载". Only the exact
    /// private public root / private absolute root and `chat_attachments/`
    /// prefix are remapped; all other sources keep the regular workspace
    /// containment check.
    fn resolve_image_target(&self, root_path: &str, relative: &str) -> Result<PathBuf> {
        let root = PathBuf::from(root_path);
        // A drive letter that cannot exist on this host would make a real
        // absolute path look workspace-relative; drop it before resolving.
        let relative = drop_foreign_drive(relative);
        if let Some(target) = self.chat_attachment_target(relative)? {
            return Ok(target);
        }
        if let Some(target) = self.local_absolute_target(relative)? {
            return Ok(target);
        }
        if !root.is_dir() {
            bail!(WORKSPACE_ROOT_MISSING);
        }
        workspace_resource_target(&root, relative)
    }

    /// Version of one Markdown image: `(byte length, modified nanos)`.
    ///
    /// The renderer caches decoded pixels by source path; a file replaced in
    /// place keeps the same path, so the cache has to be validated against the
    /// file version before reuse. Only metadata is read here — no image bytes.
    pub fn workspace_image_stamp(&self, root_path: &str, relative: &str) -> Result<(u64, u128)> {
        let target = self.resolve_image_target(root_path, relative)?;
        let metadata = target.metadata()?;
        if !metadata.is_file() {
            bail!("请选择工作目录中的图片文件");
        }
        let modified = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0);
        Ok((metadata.len(), modified))
    }

    /// Read one image for Markdown rendering. Order of resolution:
    ///
    /// 1. `chat_attachments/` — the private attachment store, whichever
    ///    workspace root the chat page hands in.
    /// 2. Local single-root form only (桌面版、命令行、安卓版): an absolute
    ///    path anywhere the process can read. The local machine has a single
    ///    user, the agent's file tools already read those files, and the bytes
    ///    only ever reach this screen — so a transcript may show any local
    ///    picture. Extension and size limits below still apply, and no network
    ///    fetch happens for `http(s)` sources.
    /// 3. Otherwise the workspace containment check stays in force: message
    ///    content must not become a local-file reader in the cloud form, where
    ///    one workspace can belong to a different tenant.
    pub fn workspace_image_bytes(&self, root_path: &str, relative: &str) -> Result<Vec<u8>> {
        const MAX_IMAGE_BYTES: u64 = 16 * 1024 * 1024;
        let target = self.resolve_image_target(root_path, relative)?;
        let metadata = target.metadata()?;
        if !metadata.is_file() {
            bail!("请选择工作目录中的图片文件");
        }
        if metadata.len() == 0 || metadata.len() > MAX_IMAGE_BYTES {
            bail!("图片大小超出 16 MiB 展示上限");
        }
        let extension = target
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        // These are the formats decoded by the desktop image feature. Keeping
        // this list explicit avoids a UI promise that the native renderer
        // cannot fulfil on the older desktop targets.
        if !matches!(extension.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp") {
            bail!("此图片格式暂不支持");
        }
        let mut bytes = Vec::new();
        std::fs::File::open(target)?
            .take(MAX_IMAGE_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_IMAGE_BYTES {
            bail!("图片大小超出展示上限");
        }
        Ok(bytes)
    }

    /// 本地单根形态放行本机绝对路径（图片与转录区卡片共用同一条规则）；
    /// 其它形态返回 `None`，交回工作区边界检查。
    fn local_absolute_target(&self, source: &str) -> Result<Option<PathBuf>> {
        if !self.state().workspace.is_single_root() {
            return Ok(None);
        }
        local_absolute_path(source)
    }

    /// Resolve a persisted chat attachment from its public workspace path to
    /// the controlled private user workspace.  Returning `None` means that
    /// the source is an ordinary workspace-relative image and should be
    /// resolved against the caller-provided workspace root.
    fn chat_attachment_target(&self, source: &str) -> Result<Option<PathBuf>> {
        let private_scope = self
            .state()
            .workspace
            .scoped_user_id_by_container(self.user_id(), USER_PRIVATE_CONTAINER_ID);
        let public_root = self.state().workspace.public_root(&private_scope);
        let private_root = self.state().workspace.workspace_root(&private_scope);
        if let Some(relative) = chat_attachment_relative(source, &public_root) {
            if !private_root.is_dir() {
                bail!(WORKSPACE_ROOT_MISSING);
            }
            return Ok(Some(workspace_resource_target(&private_root, &relative)?));
        }
        // 本地单根形态下新附件的消息路径是私有工作区内的绝对路径（见
        // WorkspaceManager::display_path 的单根分支）。同样只放行
        // chat_attachments/ 前缀，避免消息内容变成任意文件读取器。
        let decoded = percent_decode_path(source)?.replace('\\', "/");
        let candidate = PathBuf::from(decoded);
        if !candidate.is_absolute() {
            return Ok(None);
        }
        let Ok(canonical) = candidate.canonicalize() else {
            return Ok(None);
        };
        let root_canonical = private_root.canonicalize().unwrap_or(private_root);
        let Ok(relative) = canonical.strip_prefix(&root_canonical) else {
            return Ok(None);
        };
        if !relative
            .to_string_lossy()
            .replace('\\', "/")
            .starts_with("chat_attachments/")
        {
            return Ok(None);
        }
        Ok(Some(canonical))
    }
}

fn native_workspace(record: &WorkspaceRecord, thread_count: i64) -> NativeWorkspace {
    NativeWorkspace {
        workspace_id: record.workspace_id.clone(),
        name: record.name.clone(),
        root_path: record.root_path.clone(),
        icon: record.icon.clone(),
        color: record.color.clone(),
        sort_index: record.sort_index,
        created_at: record.created_at,
        updated_at: record.updated_at,
        thread_count,
    }
}

fn normalize_choice(input: &str, fallback: &str, allowed: &[&str]) -> String {
    let value = input.trim();
    if allowed.contains(&value) {
        value.to_string()
    } else {
        fallback.to_string()
    }
}

fn now_ts() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

/// Canonicalize a candidate workspace folder; on Windows canonical paths carry
/// a verbatim prefix that is stripped for stable storage and display.
fn normalize_root(raw: &str) -> Result<PathBuf> {
    if raw.trim().is_empty() {
        bail!("路径为空");
    }
    let path = wunder_server::local_bootstrap::normalize_local_workspace_path(Path::new(raw));
    if !path.exists() {
        bail!(WORKSPACE_ROOT_MISSING);
    }
    Ok(path)
}

fn paths_equal(a: &Path, b: &Path) -> bool {
    wunder_server::local_bootstrap::local_workspace_identity_key(a)
        == wunder_server::local_bootstrap::local_workspace_identity_key(b)
}

fn probe_writable(root: &Path) -> bool {
    let probe = root.join(format!(".wunder-probe-{}", std::process::id()));
    match std::fs::write(&probe, b"") {
        Ok(()) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// Canonical form used for the paths this module returns: symlinks and 8.3
/// short names are resolved and the Windows `\\?\` verbatim prefix is
/// stripped, matching what a workspace root goes through in `normalize_root`.
/// Keeping one form on both sides is what a raw `canonicalize()` broke: it
/// returned `\\?\C:\work\file` against a root of `C:\work`, so every nested
/// entry looked like it escaped the workspace.
fn workspace_canonical(path: &Path) -> PathBuf {
    wunder_server::local_bootstrap::normalize_local_workspace_path(path)
}

/// Single containment decision for workspace entries. `is_within_root` already
/// resolves symlinks, tolerates a not-yet-existing leaf through its nearest
/// existing ancestor and folds Windows casing and verbatim prefixes, so callers
/// must not reimplement the comparison with `starts_with`.
fn workspace_contains(root: &Path, target: &Path) -> bool {
    wunder_server::path_utils::is_within_root(root, target)
}

/// Workspace-relative spelling of one host file, or `None` when it lives
/// outside `root_path`. Both sides go through the same canonical form the
/// containment check uses, so a hit here is a path the provider can serve.
fn workspace_relative_target(root_path: &str, target: &Path) -> Option<String> {
    let root = normalize_root(root_path).ok()?;
    let root = workspace_canonical(&root);
    let target = workspace_canonical(target);
    if !workspace_contains(&root, &target) {
        return None;
    }
    let relative = target.strip_prefix(&root).ok()?;
    let relative = relative.to_string_lossy().replace('\\', "/");
    if relative.is_empty() {
        None
    } else {
        Some(relative)
    }
}

#[cfg(windows)]
#[link(name = "shell32")]
unsafe extern "system" {
    fn ShellExecuteW(
        window: isize,
        operation: *const u16,
        file: *const u16,
        parameters: *const u16,
        directory: *const u16,
        show: i32,
    ) -> isize;
}

/// One ShellExecuteW request. `parameters` reaches the target process on the
/// raw command line, so the caller owns its quoting.
#[cfg(windows)]
fn shell_execute(operation: &str, file: &OsStr, parameters: Option<&OsStr>) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    let encode = |text: &OsStr| text.encode_wide().chain(Some(0)).collect::<Vec<u16>>();
    let operation = encode(OsStr::new(operation));
    let file = encode(file);
    let parameters = parameters.map(encode);
    let result = unsafe {
        ShellExecuteW(
            0,
            operation.as_ptr(),
            file.as_ptr(),
            parameters
                .as_deref()
                .map_or(std::ptr::null(), <[u16]>::as_ptr),
            std::ptr::null(),
            1,
        )
    };
    if result <= 32 {
        bail!("系统程序无法打开该项（错误码 {result}）");
    }
    Ok(())
}

/// The `/select` argument Explorer accepts. The path has to carry its own
/// quotes: `Command` would wrap the whole `/select,…` blob instead, and
/// Explorer then reads the blob as a path and falls back to a default folder.
/// NTFS forbids `"` inside names, so this quoting cannot be escaped out of.
#[cfg(windows)]
fn explorer_select_argument(target: &Path) -> String {
    format!("/select,\"{}\"", target.display())
}

/// The folder to open when a platform cannot select an item inside it.
#[cfg(target_os = "linux")]
fn parent_folder(target: &Path) -> &Path {
    target
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(target)
}

/// Hand a resolved host path to the OS default application.
#[cfg(target_os = "android")]
fn open_in_os(target: &Path) -> Result<()> {
    bail!("安卓版不支持由宿主打开工作区文件：{}", target.display())
}

/// Hand a resolved host path to the OS default application.
#[cfg(not(target_os = "android"))]
fn open_in_os(target: &Path) -> Result<()> {
    #[cfg(windows)]
    shell_execute("open", target.as_os_str(), None)?;
    #[cfg(target_os = "linux")]
    Command::new("xdg-open").arg(target).spawn()?;
    #[cfg(target_os = "macos")]
    Command::new("open").arg(target).spawn()?;
    Ok(())
}

/// Show a resolved host path where it lives: Windows highlights the item in
/// its parent folder, macOS asks `open` to reveal it, Linux can only open the
/// parent folder.
#[cfg(target_os = "android")]
fn reveal_in_os(target: &Path) -> Result<()> {
    bail!("安卓版不支持由宿主定位工作区文件：{}", target.display())
}

/// Show a resolved host path where it lives: Windows highlights the item in
/// its parent folder, macOS asks `open` to reveal it, Linux can only open the
/// parent folder.
#[cfg(not(target_os = "android"))]
fn reveal_in_os(target: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        let explorer = std::env::var_os("WINDIR")
            .map(|windir| Path::new(&windir).join("Explorer.exe"))
            .unwrap_or_else(|| PathBuf::from("Explorer.exe"));
        let select = explorer_select_argument(target);
        shell_execute("open", explorer.as_os_str(), Some(OsStr::new(&select)))?;
    }
    #[cfg(target_os = "linux")]
    Command::new("xdg-open")
        .arg(parent_folder(target))
        .spawn()?;
    #[cfg(target_os = "macos")]
    Command::new("open").arg("-R").arg(target).spawn()?;
    Ok(())
}

/// Resolve a workspace-relative resource path (Markdown image source) to a
/// canonical file inside `root`. Rejects parent traversal, absolute paths
/// outside the root and remote URLs.
fn workspace_resource_target(root: &Path, source: &str) -> Result<PathBuf> {
    let root = workspace_canonical(root);
    let source = source.strip_prefix("\\\\?\\").unwrap_or(source);
    if source.starts_with("\\\\") || source.starts_with("//") {
        bail!("不支持远程图片路径");
    }
    let source = source.split(['?', '#']).next().unwrap_or_default();
    let path = if source.starts_with("file:") {
        let url = url::Url::parse(source)?;
        if url.host_str().is_some_and(|host| host != "localhost") {
            bail!("不支持远程图片路径");
        }
        let target = url
            .to_file_path()
            .map_err(|_| anyhow!("无效本地图片路径"))?;
        // Both sides go through the same canonical form: the URL target is
        // plain while the root may arrive verbatim or plain, and a verbatim
        // target never prefix-matches a plain root.
        let target = workspace_canonical(&target);
        if !workspace_contains(&root, &target) {
            bail!("路径超出当前工作区");
        }
        return Ok(target);
    } else {
        // Decode URL-escaped relative filenames before enforcing the boundary.
        let decoded = percent_decode_path(source)?.replace('\\', "/");
        PathBuf::from(normalize_public_workspace_source(&decoded, &root))
    };
    if path
        .components()
        .any(|part| matches!(part, Component::ParentDir))
    {
        bail!("路径超出当前工作区");
    }
    if path.to_string_lossy().trim().is_empty() {
        bail!("无效的工作区路径");
    }
    // Resolve the entry (it must exist), then hand back the plain canonical
    // form so downstream callers never see a `\\?\` prefix. The containment
    // test tolerates either spelling, but resolving first is what keeps a
    // bogus or escaping source from being reported as "inside".
    let target = workspace_canonical(&root.join(&path).canonicalize()?);
    if !workspace_contains(&root, &target) {
        bail!("路径超出当前工作区");
    }
    Ok(target)
}

/// Return the workspace-relative attachment path when `source` is one of the
/// public paths emitted for the current user's private workspace.  Matching is
/// deliberately exact: a message cannot use this shortcut to read another
/// scope or an arbitrary local path.
fn chat_attachment_relative(source: &str, public_root: &Path) -> Option<String> {
    let source = source.strip_prefix("\\\\?\\").unwrap_or(source);
    let source = source.split(['?', '#']).next().unwrap_or_default();
    if source.starts_with("file:") || source.starts_with("\\\\") || source.starts_with("//") {
        return None;
    }
    let decoded = percent_decode_path(source).ok()?.replace('\\', "/");
    let source = decoded.trim_start_matches('/');
    let public_root = public_root
        .to_string_lossy()
        .replace('\\', "/")
        .trim_matches('/')
        .to_string();
    let remainder = source.strip_prefix(&public_root)?;
    let remainder = remainder.strip_prefix('/')?;
    if !remainder.starts_with("chat_attachments/") {
        return None;
    }
    Some(remainder.to_string())
}

fn percent_decode_path(source: &str) -> Result<String> {
    let mut bytes = Vec::with_capacity(source.len());
    let raw = source.as_bytes();
    let mut index = 0;
    while index < raw.len() {
        if raw[index] == b'%' && index + 2 < raw.len() {
            if let (Some(a), Some(b)) = (
                (raw[index + 1] as char).to_digit(16),
                (raw[index + 2] as char).to_digit(16),
            ) {
                bytes.push((a * 16 + b) as u8);
                index += 3;
                continue;
            }
        }
        bytes.push(raw[index]);
        index += 1;
    }
    Ok(String::from_utf8(bytes)?)
}

/// One host file a transcript reference may resolve to, or a plain "文件不存在".
/// The attachment store and the absolute-path shortcut reach the filesystem
/// without the workspace's own canonicalize, so existence is checked here once
/// for every branch.
fn require_existing(target: PathBuf) -> Result<PathBuf> {
    if !target.exists() {
        bail!("文件不存在");
    }
    Ok(target)
}

/// Temp folder for inline attachments a click materialises. Named after the
/// feature rather than the process so repeated clicks on the same bubble reuse
/// one file instead of littering the temp root.
const INLINE_RESOURCE_DIR: &str = "wunder-attachments";
/// A pasted picture is capped at 8 MiB by the composer; the decode buffer is
/// sized generously but never unbounded.
const MAX_INLINE_RESOURCE_BYTES: usize = 64 * 1024 * 1024;

/// Split one `data:` URL into its media type and decoded bytes. Only the
/// base64 form is produced by the composer, so anything else is reported
/// instead of being guessed at.
fn decode_inline_resource(source: &str) -> Result<(String, Vec<u8>)> {
    use base64::Engine;
    let Some(rest) = source.trim().strip_prefix("data:") else {
        bail!("不是内联附件");
    };
    if rest.len() > MAX_INLINE_RESOURCE_BYTES {
        bail!("内联附件过大，无法打开");
    }
    let (meta, payload) = rest
        .split_once(',')
        .ok_or_else(|| anyhow!("内联附件缺少数据"))?;
    let mut parts = meta.split(';');
    let mime = parts.next().unwrap_or_default().trim().to_ascii_lowercase();
    let encoded = meta
        .split(';')
        .any(|part| part.trim().eq_ignore_ascii_case("base64"));
    if !encoded {
        bail!("内联附件不是 base64 编码，无法打开");
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(payload.trim())
        .map_err(|_| anyhow!("内联附件数据损坏，无法打开"))?;
    if bytes.is_empty() {
        bail!("内联附件没有数据");
    }
    Ok((mime, bytes))
}

/// File name for one materialised inline attachment: the content hash keeps
/// repeated clicks on one bubble on the same file, and the extension comes
/// from the media type so the OS viewer opens the right program.
fn inline_resource_name(mime: &str, bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = Sha256::digest(bytes);
    let mut name = String::with_capacity(24);
    for byte in &digest[..8] {
        name.push(HEX[(byte >> 4) as usize] as char);
        name.push(HEX[(byte & 0x0f) as usize] as char);
    }
    name.push('.');
    name.push_str(inline_resource_extension(mime));
    name
}

/// Extension for one inline media type. Unknown types stay a generic `.bin`:
/// guessing would either hide the file from its viewer or, worse, name it
/// something executable.
fn inline_resource_extension(mime: &str) -> &'static str {
    let base = mime.split(';').next().unwrap_or_default().trim();
    match base {
        "image/png" => "png",
        "image/jpeg" | "image/jpg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/bmp" => "bmp",
        "image/svg+xml" => "svg",
        "application/pdf" => "pdf",
        "text/plain" => "txt",
        "application/json" => "json",
        _ => "bin",
    }
}

/// Extensions the transcript turns into a picture or a document card. The list
/// mirrors the renderer's own classifier: only these sources may use the local
/// absolute-path shortcut when they are opened, so a click can never launch a
/// program the message merely names.
fn is_transcript_card(source: &str) -> bool {
    const CARD_EXTENSIONS: &[&str] = &[
        "png", "jpg", "jpeg", "gif", "webp", "pdf", "doc", "docx", "xls", "xlsx", "csv", "ppt",
        "pptx", "odt", "ods", "txt", "md", "markdown", "rtf", "json", "yaml", "yml", "xml",
        "drawio",
    ];
    let path = source
        .split(['?', '#'])
        .next()
        .unwrap_or_default()
        .trim()
        .trim_end_matches('/');
    // Remote targets never become cards, so they never earn the shortcut
    // either; `file:` stays a local source like it is for the renderer.
    if path.is_empty()
        || path.starts_with('#')
        || path.starts_with("//")
        || (path.contains("://") && !path.starts_with("file://"))
    {
        return false;
    }
    let extension = path
        .rsplit('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    CARD_EXTENSIONS.contains(&extension.as_str())
}

/// Drop a drive prefix that cannot address a file on this host.
///
/// The prompt that teaches the forward-slash rule shows a Windows path, and
/// some models copy the drive onto a POSIX host: `F:/home/me/shot.png` for a
/// file that really lives at `/home/me/shot.png`. Off Windows a drive is not
/// an absolute path, so the whole string would be treated as a
/// workspace-relative entry, joined under the workspace root and rejected —
/// the transcript then shows "图片加载失败" while the file is right there.
/// Thread prompts are frozen once written, so old threads keep producing the
/// shape; dropping the impossible prefix here is what heals them.
fn drop_foreign_drive(source: &str) -> &str {
    if cfg!(windows) {
        return source;
    }
    let bytes = source.as_bytes();
    let drive_absolute = bytes.len() > 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'/' | b'\\');
    if drive_absolute {
        &source[2..]
    } else {
        source
    }
}

/// One local absolute path, or `None` when the source is relative, a remote
/// URL, or does not exist. Kept free of state so the boundary rule stays
/// unit-testable: 相对路径永远按工作区解释，只有本机绝对路径走这条放行。
fn local_absolute_path(source: &str) -> Result<Option<PathBuf>> {
    let decoded = percent_decode_path(source)?.replace('\\', "/");
    if decoded.starts_with("//") {
        return Ok(None);
    }
    let candidate = if decoded.starts_with("file:") {
        let Ok(url) = url::Url::parse(&decoded) else {
            return Ok(None);
        };
        if url
            .host_str()
            .is_some_and(|host| !host.is_empty() && host != "localhost")
        {
            return Ok(None);
        }
        let Ok(path) = url.to_file_path() else {
            return Ok(None);
        };
        path
    } else if decoded.contains("://") {
        return Ok(None);
    } else {
        PathBuf::from(&decoded)
    };
    if !candidate.is_absolute() {
        return Ok(None);
    }
    let Ok(canonical) = candidate.canonicalize() else {
        return Ok(None);
    };
    Ok(Some(workspace_canonical(&canonical)))
}

/// Convert the logical paths emitted by cloud agents back to the local
/// workspace-relative form before applying the normal containment check.
/// Accepted forms:
/// - `/workspaces/<relative>` — local single-root form (CLI/desktop), where
///   the segment after `workspaces/` is already part of the relative path;
/// - `/workspaces/<scope>/file` and the cloud form
///   `/workspaces/<user>/workspace/file`.
/// The single-root interpretation wins whenever the whole remainder resolves
/// to an existing entry inside `root`; otherwise the first segment is treated
/// as a scope and stripped.
fn normalize_public_workspace_source(source: &str, root: &Path) -> String {
    let normalized = source.trim_start_matches('/');
    let Some(rest) = normalized.strip_prefix("workspaces/") else {
        return source.to_string();
    };
    if !rest.trim().is_empty() && root.join(rest).exists() {
        return rest.to_string();
    }
    let mut parts = rest.splitn(2, '/');
    let _scope = parts.next().unwrap_or_default();
    let remainder = parts.next().unwrap_or_default();
    if let Some(relative) = remainder.strip_prefix("workspace/") {
        relative.to_string()
    } else {
        remainder.to_string()
    }
}

/// Validate one path segment the user typed for a new or renamed entry.
/// Recursive copy used by the local export: files are replaced, directories
/// are merged with the same rule. The walk is bounded so a cyclic or very
/// deep tree cannot pin the worker thread.
fn copy_entry_out(source: &Path, target: &Path) -> Result<()> {
    const EXPORT_DEPTH: usize = 16;
    const EXPORT_BUDGET: usize = 20_000;
    fn run(source: &Path, target: &Path, depth: usize, budget: &mut usize) -> Result<()> {
        if *budget == 0 {
            bail!("导出内容超出上限");
        }
        *budget -= 1;
        if source.is_dir() {
            anyhow::ensure!(depth < EXPORT_DEPTH, "目录嵌套过深，无法导出");
            std::fs::create_dir_all(target).map_err(|error| anyhow!("创建目录失败：{error}"))?;
            for item in std::fs::read_dir(source)? {
                let item = item?;
                let name = item.file_name();
                if name.to_string_lossy().starts_with('.') {
                    continue;
                }
                run(&item.path(), &target.join(name), depth + 1, budget)?;
            }
            return Ok(());
        }
        std::fs::copy(source, target)
            .map(|_| ())
            .map_err(|error| anyhow!("复制失败：{error}"))
    }
    let mut budget = EXPORT_BUDGET;
    run(source, target, 0, &mut budget)
}

fn validate_entry_name(name: &str) -> Result<()> {
    let cleaned = name.trim();
    if cleaned.is_empty() {
        bail!("名称不能为空");
    }
    if cleaned.chars().count() > 120 {
        bail!("名称过长");
    }
    if cleaned == "." || cleaned == ".." {
        bail!("无效的名称");
    }
    if cleaned.chars().any(|c| {
        matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control()
    }) {
        bail!("名称不能包含分隔符或特殊字符");
    }
    if cfg!(windows) && (cleaned.ends_with('.') || cleaned.ends_with(' ')) {
        bail!("名称不能以点或空格结尾");
    }
    Ok(())
}

/// Resolve a workspace-relative path for an entry that does not exist yet:
/// the boundary check stays lexical (no canonicalize) and parent traversal,
/// prefixes and absolute forms are rejected outright.
fn workspace_new_entry_target(root: &Path, relative: &str) -> Result<PathBuf> {
    let path = PathBuf::from(relative.trim().replace('\\', "/"));
    if path
        .components()
        .any(|part| !matches!(part, Component::Normal(_)))
    {
        bail!("路径超出当前工作区");
    }
    if path.as_os_str().is_empty() {
        bail!("无效的工作区路径");
    }
    let target = root.join(&path);
    if !target.starts_with(root) {
        bail!("路径超出当前工作区");
    }
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn explorer_select_argument_keeps_the_path_inside_its_own_quotes() {
        // Spaces are the failure case: a blob quoted as a whole reads as a
        // path and Explorer opens a default folder instead of the target.
        let target = Path::new(r"C:\Users\demo\workspace\notes dir\report.txt");
        assert_eq!(
            explorer_select_argument(target),
            r#"/select,"C:\Users\demo\workspace\notes dir\report.txt""#
        );
    }

    #[test]
    fn image_paths_are_confined_for_relative_absolute_file_and_url_forms() {
        let directory = tempfile::tempdir().unwrap();
        // Use the same form the workspace really stores (verbatim prefix
        // stripped). A raw `canonicalize()` root hid the Windows mismatch
        // between `\\?\C:\...` and `C:\...`, so the test passed while every
        // nested entry was rejected at runtime.
        let root = wunder_server::local_bootstrap::normalize_local_workspace_path(directory.path());
        let file = root.join("sample image.png");
        std::fs::write(&file, b"fixture").unwrap();
        let file_url = url::Url::from_file_path(&file).unwrap();
        for source in [
            "./sample%20image.png",
            "sample image.png",
            file.to_str().unwrap(),
            file_url.as_str(),
        ] {
            assert_eq!(
                super::workspace_resource_target(&root, source).unwrap(),
                wunder_server::local_bootstrap::normalize_local_workspace_path(&file)
            );
        }
        for source in [
            "../outside.png",
            "%2e%2e/outside.png",
            "https://example.invalid/image.png",
        ] {
            assert!(super::workspace_resource_target(&root, source).is_err());
        }
        let outside = tempfile::NamedTempFile::new().unwrap();
        assert!(super::workspace_resource_target(&root, outside.path().to_str().unwrap()).is_err());
    }

    #[test]
    fn local_absolute_images_are_the_only_extra_scope() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("shot.png");
        std::fs::write(&file, b"png").unwrap();
        let canonical = file.canonicalize().unwrap();
        assert_eq!(
            super::local_absolute_path(file.to_str().unwrap()).unwrap(),
            Some(canonical.clone())
        );
        let url = url::Url::from_file_path(&file).unwrap();
        assert_eq!(
            super::local_absolute_path(url.as_str()).unwrap(),
            Some(canonical)
        );
        for rejected in [
            "temp/shot.png",
            "./shot.png",
            "https://example.invalid/shot.png",
            "//fileserver/shot.png",
            "/definitely/missing/shot.png",
        ] {
            assert_eq!(
                super::local_absolute_path(rejected).unwrap(),
                None,
                "{rejected}"
            );
        }
    }

    /// A drive letter copied from a Windows prompt must not hide the real
    /// absolute path behind it.
    #[cfg(not(windows))]
    #[test]
    fn foreign_drive_prefixes_are_dropped_before_resolution() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("shot.png");
        std::fs::write(&file, b"png").unwrap();
        let plain = file.to_str().unwrap();
        let canonical = file.canonicalize().unwrap();
        let windows = plain.replace('/', "\\");
        // Either separator spelling of the remainder must reach the same file.
        for (prefixed, rest) in [
            (format!("F:{plain}"), plain),
            (format!("C:{windows}"), &windows),
        ] {
            assert_eq!(super::drop_foreign_drive(&prefixed), rest);
            assert_eq!(
                super::local_absolute_path(super::drop_foreign_drive(&prefixed)).unwrap(),
                Some(canonical.clone()),
                "{prefixed}"
            );
        }
        assert_eq!(super::drop_foreign_drive(plain), plain);
        // A workspace-relative entry has no drive to confuse.
        assert_eq!(
            super::drop_foreign_drive("notes/shot.png"),
            "notes/shot.png"
        );
    }

    #[test]
    fn nested_entries_resolve_under_the_stored_plain_root() {
        // Regression: a freshly seeded default workspace stores a plain root
        // (`C:\...`, verbatim prefix stripped). Resolving an existing nested
        // entry used to canonicalize only the target, compare `\\?\C:\...`
        // against `C:\...` and reject it as "路径超出当前工作区".
        let directory = tempfile::tempdir().unwrap();
        let root = wunder_server::local_bootstrap::normalize_local_workspace_path(directory.path());
        let nested = root.join("notes");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(nested.join("todo.md"), b"ok").unwrap();

        let dir_target = super::workspace_resource_target(&root, "notes").unwrap();
        assert!(dir_target.is_dir());
        let file_target = super::workspace_resource_target(&root, "notes/todo.md").unwrap();
        assert!(file_target.is_file());
        // A verbatim spelling still counts as inside the same workspace.
        let verbatim = nested.join("todo.md").canonicalize().unwrap();
        assert!(super::workspace_contains(&root, &verbatim));
        // Escaping entries stay rejected in both spellings.
        assert!(super::workspace_resource_target(&root, "../escape.md").is_err());
        let outside = tempfile::NamedTempFile::new().unwrap();
        assert!(!super::workspace_contains(
            &root,
            &outside.path().canonicalize().unwrap()
        ));
    }

    #[test]
    fn transcript_cards_are_the_only_absolute_open_sources() {
        // Card extensions resolve outside the workspace on a local install.
        for accepted in ["/tmp/shots/a.PNG", "notes/report.docx", "./plan.md?x=1"] {
            assert!(super::is_transcript_card(accepted), "{accepted}");
        }
        // Everything the renderer keeps as plain text or a bare link stays
        // inside the workspace, so a click cannot launch a program.
        for rejected in [
            "/tmp/run.sh",
            "src/main.rs",
            "notes/",
            "https://example.invalid/a.pdf",
            "README",
        ] {
            assert!(!super::is_transcript_card(rejected), "{rejected}");
        }
    }

    #[test]
    fn random_visual_stays_inside_the_offered_tables() {
        for _ in 0..64 {
            let (icon, color) = random_workspace_visual();
            assert!(WORKSPACE_ICONS.contains(&icon.as_str()));
            assert!(WORKSPACE_COLORS.contains(&color.as_str()));
        }
    }

    #[test]
    fn normalize_choice_keeps_allowed_values_and_falls_back() {
        assert_eq!(
            normalize_choice("code", "folder", &["folder", "code"]),
            "code"
        );
        assert_eq!(
            normalize_choice("nope", "folder", &["folder", "code"]),
            "folder"
        );
        assert_eq!(normalize_choice("  ", "blue", &["blue"]), "blue");
    }

    #[test]
    fn entry_names_reject_separators_and_traversal() {
        assert!(validate_entry_name(" 新目录 ").is_ok());
        for bad in [
            "", "  ", ".", "..", "a/b", "a\\b", "a:b", "a*b", "a?b", "a<b",
        ] {
            assert!(validate_entry_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn public_workspace_markdown_paths_become_workspace_relative() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        assert_eq!(
            normalize_public_workspace_source("/workspaces/demo/workspace/爱心.png", root),
            "爱心.png"
        );
        assert_eq!(
            normalize_public_workspace_source("/workspaces/demo__c__1/reports/result.pdf", root),
            "reports/result.pdf"
        );
    }

    #[test]
    fn single_root_public_paths_keep_the_whole_relative_path() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        std::fs::create_dir_all(root.join("temp")).unwrap();
        std::fs::write(root.join("temp/shot.png"), b"png").unwrap();
        // 本地单根形态：temp 是真实目录而不是用户 scope，必须整段保留。
        assert_eq!(
            normalize_public_workspace_source("/workspaces/temp/shot.png", root),
            "temp/shot.png"
        );
        // 整段不存在时仍回退到云端 scope 解释。
        assert_eq!(
            normalize_public_workspace_source("/workspaces/temp/missing.png", root),
            "missing.png"
        );
    }

    #[test]
    fn chat_attachment_paths_match_only_the_current_private_public_root() {
        let root = Path::new("/workspaces/current-user");
        assert_eq!(
            chat_attachment_relative(
                "/workspaces/current-user/chat_attachments/session/image%20one.png",
                root,
            ),
            Some("chat_attachments/session/image one.png".into())
        );
        for source in [
            "/workspaces/another-user/chat_attachments/session/image.png",
            "/workspaces/current-user/workspace/image.png",
            "file:///tmp/chat_attachments/image.png",
            "https://example.invalid/chat_attachments/image.png",
        ] {
            assert!(chat_attachment_relative(source, root).is_none(), "{source}");
        }
    }

    #[test]
    fn new_entry_targets_stay_inside_the_root() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        assert_eq!(
            workspace_new_entry_target(&root, "notes/todo.md").unwrap(),
            root.join("notes/todo.md")
        );
        for bad in ["", "  ", "../x.md", "a/../../x.md", "/abs/x.md"] {
            assert!(workspace_new_entry_target(&root, bad).is_err(), "{bad}");
        }
    }
}
