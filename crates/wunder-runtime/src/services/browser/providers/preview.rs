//! Workspace preview and upload path resolution shared by browser providers.
//!
//! The Playwright bridge and the Android WebView host both answer the internal
//! `wunder.preview` origin from the workspace directory instead of a real
//! HTTP server, and both hand upload files to the host file chooser. Resolving
//! paths here keeps every provider on one rule: a path may be relative to the
//! workspace or absolute inside it, and is always reduced to a path relative to
//! the workspace root. Containment is decided with path components and
//! canonicalization, never by comparing path strings.

use anyhow::{anyhow, Result};
use serde_json::Value;
use std::path::{Component, Path, PathBuf};
use url::Url;

pub(crate) const PREVIEW_HOST: &str = "wunder.preview";

#[derive(Clone, Copy)]
enum WorkspacePathRole {
    Preview,
    Upload,
}

impl WorkspacePathRole {
    fn subject(self) -> &'static str {
        match self {
            Self::Preview => "browser navigate path",
            Self::Upload => "browser file_upload file",
        }
    }

    fn empty(self) -> anyhow::Error {
        anyhow!("{} must not be empty", self.subject())
    }

    fn outside(self, raw: &str) -> anyhow::Error {
        anyhow!(
            "{} '{}' must stay inside the workspace",
            self.subject(),
            raw.trim()
        )
    }

    fn no_target(self, raw: &str) -> anyhow::Error {
        anyhow!(
            "{} '{}' must name a file or folder inside the workspace",
            self.subject(),
            raw.trim()
        )
    }

    fn root_unavailable(self, error: std::io::Error) -> anyhow::Error {
        anyhow!(
            "{} cannot resolve the workspace root: {error}",
            self.subject()
        )
    }
}

/// Resolve a `path`/`files` entry to a workspace-relative path.
///
/// Relative entries stay lexical (rejecting `..`), which keeps a preview URL
/// anchored at the spelling the caller used. Absolute entries are accepted when
/// they fall under the workspace root. An existing prefix of the result must
/// canonicalize inside the workspace, so a symlink cannot point out of it;
/// missing entries stay lexical so preview can answer 404 and upload can report
/// "does not exist".
fn resolve_workspace_relative(root: &Path, raw: &str, role: WorkspacePathRole) -> Result<PathBuf> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(role.empty());
    }
    // Keep Windows verbatim prefixes intact and preserve the original ban on
    // `..`, including on platforms that treat it literally in verbatim paths.
    if raw.split(['/', '\\']).any(|part| part == "..") {
        return Err(role.outside(raw));
    }
    let normalized = if cfg!(windows) {
        raw.replace('/', "\\")
    } else {
        raw.replace('\\', "/")
    };
    let input = Path::new(&normalized);
    let relative = if input.is_absolute() {
        let lexical_root = std::path::absolute(root).map_err(|e| role.root_unavailable(e))?;
        if let Ok(path) = input.strip_prefix(&lexical_root) {
            path
        } else {
            let canonical_root = root.canonicalize().map_err(|e| role.root_unavailable(e))?;
            input
                .strip_prefix(canonical_root)
                .map_err(|_| role.outside(raw))?
        }
    } else {
        input
    };
    // Only normal components can be appended. A drive-relative path or a
    // rooted Windows path without its drive must not replace the root.
    let mut path = PathBuf::new();
    for component in relative.components() {
        match component {
            Component::Normal(part) => path.push(part),
            Component::CurDir => {}
            _ => return Err(role.outside(raw)),
        }
    }
    if path.as_os_str().is_empty() {
        return Err(role.no_target(raw));
    }
    ensure_existing_prefix_inside(root, &path, raw, role)?;
    Ok(path)
}

/// Reject a relative path whose nearest existing ancestor resolves outside the
/// workspace. The returned path itself stays lexical, so a symlink inside the
/// workspace keeps its own preview URL and relative assets keep working.
fn ensure_existing_prefix_inside(
    root: &Path,
    relative: &Path,
    raw: &str,
    role: WorkspacePathRole,
) -> Result<()> {
    let canonical_root = root
        .canonicalize()
        .map_err(|error| role.root_unavailable(error))?;
    let candidate = root.join(relative);
    let mut existing = candidate.as_path();
    loop {
        match existing.canonicalize() {
            Ok(canonical) => {
                return canonical
                    .strip_prefix(&canonical_root)
                    .map(drop)
                    .map_err(|_| role.outside(raw));
            }
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                return Err(anyhow!(
                    "{} cannot resolve '{}': {error}",
                    role.subject(),
                    raw
                ));
            }
            Err(_) => {
                // A dangling symlink has no canonical target, but it is still a
                // link and must not be treated as an ordinary missing file.
                if existing
                    .symlink_metadata()
                    .is_ok_and(|metadata| metadata.file_type().is_symlink())
                {
                    return Err(role.outside(raw));
                }
                existing = existing.parent().ok_or_else(|| role.outside(raw))?;
            }
        }
    }
}

/// Render a validated relative path with `/` separators, the form the preview
/// URL and both providers expect.
fn workspace_relative_text(root: &Path, raw: &str, role: WorkspacePathRole) -> Result<String> {
    let relative = resolve_workspace_relative(root, raw, role)?;
    let mut parts = Vec::new();
    for component in relative.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_string_lossy().into_owned()),
            _ => return Err(role.no_target(raw)),
        }
    }
    if parts.is_empty() {
        return Err(role.no_target(raw));
    }
    Ok(parts.join("/"))
}

/// Resolve one upload path inside the workspace. The file must exist and its
/// canonical location must stay under the workspace root, so a page cannot ask
/// the browser to read arbitrary files from the device or the server.
pub(crate) fn resolve_workspace_file(root: &Path, raw: &str) -> Result<PathBuf> {
    let relative = resolve_workspace_relative(root, raw, WorkspacePathRole::Upload)?;
    let root = root
        .canonicalize()
        .map_err(|error| WorkspacePathRole::Upload.root_unavailable(error))?;
    let target = root.join(&relative);
    let target = target.canonicalize().map_err(|error| {
        anyhow!(
            "browser file_upload file '{}' does not exist: {error}",
            raw.trim()
        )
    })?;
    if target.strip_prefix(&root).is_err() || !target.is_file() {
        return Err(anyhow!(
            "browser file_upload file '{}' must be a regular file inside the workspace",
            raw.trim()
        ));
    }
    Ok(target)
}

/// Resolve the `files` array from a `file_upload` action.
pub(crate) fn resolve_workspace_upload_files(root: &Path, args: &Value) -> Result<Vec<PathBuf>> {
    let files = args
        .get("files")
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!("browser action file_upload requires files"))?;
    if files.is_empty() {
        return Err(anyhow!("browser action file_upload requires files"));
    }
    if files.len() > 16 {
        return Err(anyhow!("browser file_upload accepts at most 16 files"));
    }
    files
        .iter()
        .map(|value| {
            value
                .as_str()
                .ok_or_else(|| anyhow!("browser file_upload files must be strings"))
                .and_then(|raw| resolve_workspace_file(root, raw))
        })
        .collect()
}

/// `url` 是否已经写明协议（`https://`、`about:` 等）。`localhost:3000` 不算：
/// 它多半是漏了协议，交给路径兜底并给出更明确的提示。
pub(crate) fn has_url_scheme(value: &str) -> bool {
    if let Some((scheme, _)) = value.split_once("://") {
        return !scheme.trim().is_empty();
    }
    match value.split_once(':') {
        Some((scheme, _)) => matches!(
            scheme.trim().to_ascii_lowercase().as_str(),
            "about" | "data" | "blob" | "file" | "mailto" | "javascript" | "chrome" | "view-source"
        ),
        None => false,
    }
}

/// Resolve a `navigate` call to a workspace-relative preview path.
///
/// Accepts the documented `path` argument, a workspace path mistakenly passed
/// as `url` (opened when the file exists), and an explicit
/// `http(s)://wunder.preview/<path>` URL. `path` accepts relative and
/// workspace-absolute spellings.
pub(crate) fn preview_path_for_navigate(root: &Path, args: &Value) -> Result<Option<String>> {
    if let Some(relative) = arg_string(args, "path") {
        return workspace_relative_text(root, &relative, WorkspacePathRole::Preview).map(Some);
    }
    let Some(url) = arg_string(args, "url") else {
        return Ok(None);
    };
    if let Some(relative) = preview_path_from_preview_url(root, &url)? {
        return Ok(Some(relative));
    }
    // A file:/// URL pointing into the workspace is previewed through the
    // workspace origin so relative resources still load. Anything outside the
    // workspace is left untouched for normalize_url / Chromium to open directly
    // (local forms allow file://; server deployments can still deny it).
    if let Ok(parsed) = Url::parse(&url) {
        if parsed.scheme().eq_ignore_ascii_case("file") {
            if let Ok(file_path) = parsed.to_file_path() {
                let text = file_path.to_string_lossy();
                if let Ok(relative) =
                    workspace_relative_text(root, &text, WorkspacePathRole::Preview)
                {
                    return Ok(Some(relative));
                }
            }
            return Ok(None);
        }
    }
    if !has_url_scheme(&url) {
        return preview_path_from_schemeless_url(root, &url).map(Some);
    }
    Ok(None)
}

fn arg_string(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToString::to_string)
}

fn preview_path_from_preview_url(root: &Path, raw: &str) -> Result<Option<String>> {
    let Ok(parsed) = Url::parse(raw) else {
        return Ok(None);
    };
    if parsed.host_str() != Some(PREVIEW_HOST) || !matches!(parsed.scheme(), "http" | "https") {
        return Ok(None);
    }
    let relative = percent_decode(parsed.path().trim_start_matches('/'));
    if relative.trim().is_empty() {
        return Err(anyhow!(
            "browser navigate preview URL needs a workspace-relative file path"
        ));
    }
    workspace_relative_text(root, &relative, WorkspacePathRole::Preview).map(Some)
}

/// 把误填进 `url` 的工作区路径改判成预览路径；文件不存在时直接把
/// url/path 的分工告诉调用方，而不是让驱动抛出 “relative URL without a base”。
fn preview_path_from_schemeless_url(root: &Path, url: &str) -> Result<String> {
    if let Ok(relative) = workspace_relative_text(root, url, WorkspacePathRole::Preview) {
        if root.join(&relative).is_file() {
            return Ok(relative);
        }
    }
    Err(anyhow!(
        "browser navigate needs an absolute URL such as https://example.com; to open a workspace page pass path='<workspace path>' instead of url (got: {url})"
    ))
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let (Some(high), Some(low)) =
                (hex_value(bytes[index + 1]), hex_value(bytes[index + 2]))
            {
                out.push(high * 16 + low);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn workspace() -> tempfile::TempDir {
        tempfile::tempdir().expect("tempdir")
    }

    fn write_file(root: &Path, relative: &str, contents: &str) -> PathBuf {
        let path = root.join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("parent dir");
        }
        std::fs::write(&path, contents).expect("workspace file");
        path
    }

    #[test]
    fn preview_accepts_relative_and_workspace_absolute_paths() {
        let root = workspace();
        write_file(root.path(), "pages/index.html", "ok");
        write_file(root.path(), "示例/页面.html", "ok");
        let absolute = root.path().join("pages/index.html");
        let absolute_unicode = root.path().join("示例/页面.html");

        for raw in [
            "pages/index.html",
            "pages\\index.html",
            absolute.to_str().expect("absolute path"),
        ] {
            assert_eq!(
                preview_path_for_navigate(root.path(), &json!({ "path": raw }))
                    .expect("preview path")
                    .as_deref(),
                Some("pages/index.html"),
                "{raw}"
            );
        }
        assert_eq!(
            preview_path_for_navigate(
                root.path(),
                &json!({ "path": absolute_unicode.to_str().expect("absolute path") })
            )
            .expect("absolute unicode preview path")
            .as_deref(),
            Some("示例/页面.html")
        );
        // The same workspace path passed as `url` is still corrected.
        assert_eq!(
            preview_path_for_navigate(
                root.path(),
                &json!({ "url": absolute.to_str().expect("absolute path") })
            )
            .expect("absolute path in url")
            .as_deref(),
            Some("pages/index.html")
        );
    }

    #[test]
    fn missing_preview_files_stay_lexical_and_inside_the_workspace() {
        let root = workspace();
        assert_eq!(
            preview_path_for_navigate(root.path(), &json!({ "path": "pages/missing.html" }))
                .expect("missing preview path")
                .as_deref(),
            Some("pages/missing.html")
        );
        let absolute = root.path().join("pages/missing.html");
        assert_eq!(
            preview_path_for_navigate(
                root.path(),
                &json!({ "path": absolute.to_str().expect("absolute path") })
            )
            .expect("missing absolute preview path")
            .as_deref(),
            Some("pages/missing.html")
        );
    }

    #[test]
    fn preview_rejects_paths_outside_the_workspace() {
        let parent = workspace();
        let root = parent.path().join("ws");
        std::fs::create_dir_all(&root).expect("workspace");
        let outside = write_file(parent.path(), "secret.txt", "secret");
        let sibling = write_file(parent.path(), "ws-other/note.txt", "note");

        for raw in [
            outside.to_str().expect("absolute outside"),
            sibling.to_str().expect("sibling prefix"),
            "../secret.txt",
            "a/../../secret.txt",
            "pages/../pages/index.html",
        ] {
            let error = preview_path_for_navigate(&root, &json!({ "path": raw }))
                .expect_err("outside path must be rejected");
            let message = error.to_string();
            assert!(message.contains("browser navigate path"), "{message}");
            assert!(!message.contains("browser file_upload"), "{message}");
        }
        for raw in [".", "/etc/passwd"] {
            assert!(
                preview_path_for_navigate(&root, &json!({ "path": raw })).is_err(),
                "{raw:?} must not become a preview"
            );
        }
        // Empty entries are rejected by the action contract before the
        // resolver runs; the resolver still keeps its errors action-specific.
        let empty = resolve_workspace_relative(&root, "  ", WorkspacePathRole::Preview)
            .expect_err("empty preview path must be rejected");
        assert!(
            empty.to_string().contains("browser navigate path"),
            "{empty}"
        );
        let empty = resolve_workspace_relative(&root, "  ", WorkspacePathRole::Upload)
            .expect_err("empty upload path must be rejected");
        assert!(empty.to_string().contains("browser file_upload"), "{empty}");
    }

    #[test]
    fn upload_accepts_relative_and_workspace_absolute_files() {
        let root = workspace();
        let relative = write_file(root.path(), "notes/a.txt", "a");
        let unicode = write_file(root.path(), "示例/附件.txt", "b");
        let expected_relative = relative.canonicalize().expect("canonical file");
        let expected_unicode = unicode.canonicalize().expect("canonical file");

        let files = resolve_workspace_upload_files(
            root.path(),
            &json!({ "files": ["notes/a.txt", relative.to_str().expect("absolute")] }),
        )
        .expect("relative and absolute upload file");
        assert_eq!(files, vec![expected_relative.clone(), expected_relative]);

        let files = resolve_workspace_upload_files(
            root.path(),
            &json!({ "files": [unicode.to_str().expect("absolute")] }),
        )
        .expect("absolute unicode upload file");
        assert_eq!(files, vec![expected_unicode]);
    }

    #[test]
    fn upload_errors_name_upload_and_stay_inside_the_workspace() {
        let parent = workspace();
        let root = parent.path().join("ws");
        std::fs::create_dir_all(&root).expect("workspace");
        let outside = write_file(parent.path(), "secret.txt", "secret");
        let sibling = write_file(parent.path(), "ws-other/note.txt", "note");

        for raw in [
            outside.to_str().expect("absolute outside"),
            sibling.to_str().expect("sibling prefix"),
            "../secret.txt",
        ] {
            let error = resolve_workspace_upload_files(&root, &json!({ "files": [raw] }))
                .expect_err("outside file must be rejected");
            let message = error.to_string();
            assert!(message.contains("browser file_upload"), "{message}");
            assert!(!message.contains("browser navigate"), "{message}");
        }

        let missing = root.join("notes/missing.txt");
        let error = resolve_workspace_upload_files(
            &root,
            &json!({ "files": [missing.to_str().expect("absolute missing")] }),
        )
        .expect_err("missing upload file must be rejected");
        let message = error.to_string();
        assert!(message.contains("browser file_upload file"), "{message}");
        assert!(message.contains("does not exist"), "{message}");
        assert!(!message.contains("browser navigate"), "{message}");
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_cannot_escape_the_workspace() {
        let parent = workspace();
        let root = parent.path().join("ws");
        std::fs::create_dir_all(&root).expect("workspace");
        let outside = write_file(parent.path(), "secret.txt", "secret");
        std::os::unix::fs::symlink(&outside, root.join("link.txt")).expect("symlink");

        let error = resolve_workspace_upload_files(&root, &json!({ "files": ["link.txt"] }))
            .expect_err("symlink upload must be rejected");
        assert!(error.to_string().contains("browser file_upload"), "{error}");

        let error = preview_path_for_navigate(&root, &json!({ "path": "link.txt" }))
            .expect_err("symlink preview must be rejected");
        assert!(
            error.to_string().contains("browser navigate path"),
            "{error}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn workspace_symlinks_keep_their_preview_spelling() {
        let root = workspace();
        let real = write_file(root.path(), "real/index.html", "ok");
        std::os::unix::fs::symlink(root.path().join("real"), root.path().join("alias"))
            .expect("symlink");

        // The preview URL must stay at `alias/...`: canonicalizing it to
        // `real/...` would change the base for relative assets.
        for raw in [
            "alias/index.html".to_string(),
            root.path()
                .join("alias/index.html")
                .to_string_lossy()
                .into_owned(),
        ] {
            assert_eq!(
                preview_path_for_navigate(root.path(), &json!({ "path": raw }))
                    .expect("symlink preview")
                    .as_deref(),
                Some("alias/index.html"),
                "{raw}"
            );
        }
        let files =
            resolve_workspace_upload_files(root.path(), &json!({ "files": ["alias/index.html"] }))
                .expect("symlink upload");
        assert_eq!(files, vec![real.canonicalize().expect("canonical file")]);
    }

    #[test]
    fn preview_urls_become_workspace_paths() {
        let root = workspace();
        let args = json!({"url": "https://wunder.preview/pages/a%20b.html?x=1"});
        assert_eq!(
            preview_path_for_navigate(root.path(), &args)
                .expect("preview url")
                .as_deref(),
            Some("pages/a b.html")
        );
        // URL parsing normalizes plain dot segments away, but an encoded
        // separator can still smuggle `..` into the decoded path.
        let escaped = json!({"url": "https://wunder.preview/..%2Fsecret.txt"});
        assert!(preview_path_for_navigate(root.path(), &escaped).is_err());
    }

    #[test]
    fn schemeless_existing_file_is_opened_as_a_preview() {
        let root = workspace();
        write_file(root.path(), "pages/index.html", "ok");
        let args = json!({"url": "pages/index.html"});
        assert_eq!(
            preview_path_for_navigate(root.path(), &args)
                .expect("schemeless path")
                .as_deref(),
            Some("pages/index.html")
        );
    }

    #[test]
    fn missing_schemeless_url_reports_the_path_split() {
        let root = workspace();
        let args = json!({"url": "pages/missing.html"});
        let error = preview_path_for_navigate(root.path(), &args)
            .expect_err("missing file must not become a URL");
        assert!(error.to_string().contains("path="), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn file_url_inside_workspace_is_previewed_and_outside_is_left_alone() {
        let root = workspace();
        let file = write_file(root.path(), "pages/probe.html", "<h1>ok</h1>");
        let url = Url::from_file_path(&file).expect("file url").to_string();
        assert_eq!(
            preview_path_for_navigate(root.path(), &json!({"url": url}))
                .expect("preview path")
                .as_deref(),
            Some("pages/probe.html")
        );
        let other = workspace();
        let outside = write_file(other.path(), "outside.html", "no");
        let outside_url = Url::from_file_path(&outside).expect("file url").to_string();
        assert_eq!(
            preview_path_for_navigate(root.path(), &json!({"url": outside_url}))
                .expect("outside file:// passes through"),
            None
        );
    }
}
