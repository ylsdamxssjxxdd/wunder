//! Bundled browser discovery and offline Playwright registry compatibility.

use std::path::{Path, PathBuf};

/// Browser executable shipped in a supplement.
///
/// Packs stage the browser inside the Playwright browser-registry layout
/// (`opt/browser/chromium-<revision>/chrome-<platform>/chrome`) so a plain
/// `playwright.chromium.launch()` resolves it; older packs keep the bare
/// `opt/browser/chrome-linux64/chrome` layout, which stays a fallback.
pub fn bundled_browser_bin(roots: &[PathBuf]) -> Option<PathBuf> {
    let layouts: &[&str] = if cfg!(windows) {
        &[
            "chrome-win/chrome.exe",
            "chrome-win64/chrome.exe",
            "chrome.exe",
        ]
    } else {
        &[
            "chrome-linux64/chrome",
            "chrome-linux-arm64/chrome",
            "chrome-linux/chrome",
            "chrome",
        ]
    };
    roots.iter().find_map(|root| {
        let browser_root = root.join("opt/browser");
        if let Some(path) = layouts
            .iter()
            .map(|layout| browser_root.join(layout))
            .find(|path| path.is_file())
        {
            return Some(path);
        }
        registry_browser_dirs(&browser_root)
            .into_iter()
            .find_map(|dir| {
                layouts
                    .iter()
                    .map(|layout| dir.join(layout))
                    .find(|path| path.is_file())
            })
    })
}

/// First installed system browser, used when the supplement ships none.
///
/// Windows 10/11 always has Edge and may have Chrome; macOS has no system
/// Chromium guaranteed but Chrome/Edge in `/Applications` are the realistic
/// targets. Linux local forms keep the bundled browser, so there is no
/// system fallback here.
pub fn system_browser_bin() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let program_files_x86 = std::env::var_os("ProgramFiles(x86)").map(PathBuf::from);
        let program_files = std::env::var_os("ProgramFiles").map(PathBuf::from);
        let local_appdata = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
        let mut candidates = Vec::new();
        for base in [&program_files_x86, &program_files].into_iter().flatten() {
            candidates.push(base.join("Microsoft/Edge/Application/msedge.exe"));
        }
        for base in [&program_files, &program_files_x86, &local_appdata]
            .into_iter()
            .flatten()
        {
            candidates.push(base.join("Google/Chrome/Application/chrome.exe"));
        }
        candidates.into_iter().find(|path| path.is_file())
    }
    #[cfg(target_os = "macos")]
    {
        let mut roots = vec![PathBuf::from("/Applications")];
        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
            roots.push(home.join("Applications"));
        }
        let mut candidates = Vec::new();
        for root in &roots {
            candidates.push(root.join("Microsoft Edge.app/Contents/MacOS/Microsoft Edge"));
            candidates.push(root.join("Google Chrome.app/Contents/MacOS/Google Chrome"));
            candidates.push(root.join("Chromium.app/Contents/MacOS/Chromium"));
        }
        candidates.into_iter().find(|path| path.is_file())
    }
    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        None
    }
}

/// Directory names a Playwright registry entry may use for the browser tree.
///
/// Chrome 109-era packs used the archive naming (`chrome-win`/`chrome-linux`);
/// Playwright 1.49+ resolves Chrome-for-Testing naming (`chrome-win64`,
/// `chrome-linux64`, `chrome-linux-arm64`) from its `browsers.json`. Both are
/// accepted so one runtime covers the Win7 pack and modern Windows packs.
const PLAYWRIGHT_PLATFORM_DIRS: &[&str] = if cfg!(windows) {
    &["chrome-win64", "chrome-win"]
} else {
    &["chrome-linux64", "chrome-linux-arm64", "chrome-linux"]
};

/// Executable Playwright expects inside a platform directory above.
const PLAYWRIGHT_BROWSER_EXE: &str = if cfg!(windows) {
    "chrome.exe"
} else {
    "chrome"
};

/// Root directory Playwright's browser registry should resolve against.
///
/// Playwright resolves a browser as
/// `<root>/chromium-<revision>/chrome-<platform>/<executable>` where `<root>` is
/// `PLAYWRIGHT_BROWSERS_PATH` and defaults to the per-user cache
/// (`~/.cache/ms-playwright`, `%LOCALAPPDATA%\ms-playwright`). Nothing else is
/// consulted, so a supplement has to hand the driver a registry root:
///
/// 1. the Playwright install shipped next to the interpreter
///    (`opt/python/ms-playwright`, written by `playwright install`), then
/// 2. a pack that already stages the registry layout under `opt/browser`, then
/// 3. a pack staged before that layout (flat `opt/browser/chrome-linux64`):
///    the bundled tree is linked into a registry view, never copied, downloaded
///    or resolved from the user's cache.
///
/// A registry only counts when it carries the revision the bundled driver
/// names in its `browsers.json`: a leftover entry from another Playwright
/// version must not shadow the browser this pack ships.
///
/// Returns `None` when the supplement ships no browser, which leaves the
/// caller's behaviour unchanged (Playwright uses its own default root).
pub fn playwright_browsers_root(roots: &[PathBuf]) -> Option<PathBuf> {
    roots.iter().find_map(|root| {
        let revision = playwright_chromium_revision(root);
        for candidate in [
            root.join("opt/python/ms-playwright"),
            root.join("opt/browser"),
        ] {
            if registry_resolves_browser(&candidate, revision.as_deref()) {
                return Some(candidate);
            }
        }
        linked_browser_registry(root, revision.as_deref())
    })
}

fn has_registry_browser(root: &Path) -> bool {
    !registry_browser_dirs(root).is_empty()
}

/// Whether `root` already resolves the bundled driver's chromium revision.
/// Without a readable driver revision there is nothing to compare against, so
/// any registry entry keeps the previous behaviour.
fn registry_resolves_browser(root: &Path, revision: Option<&str>) -> bool {
    match revision {
        Some(revision) => {
            let entry = root.join(format!("chromium-{revision}"));
            PLAYWRIGHT_PLATFORM_DIRS
                .iter()
                .any(|dir| entry.join(dir).join(PLAYWRIGHT_BROWSER_EXE).is_file())
        }
        None => has_registry_browser(root),
    }
}

/// Complete a flat pack into a Playwright registry view.
///
/// The flat tree stays the single copy of the browser: the registry entry is a
/// directory link, so no download, no duplicate ~300 MB and no write to the
/// user's global browser cache. The view lives next to the interpreter because
/// that is where every existing supplement probe already looks; a read-only
/// install falls back to the runtime temp root.
fn linked_browser_registry(root: &Path, revision: Option<&str>) -> Option<PathBuf> {
    let revision = revision?;
    let bundled = bundled_browser_dir(root)?;
    let entry = format!("chromium-{revision}");
    // Link every platform name the two driver generations resolve: Chrome 109
    // asks for `chrome-win`/`chrome-linux`, modern Chromium for
    // `chrome-win64`/`chrome-linux64`. Preflight the whole set first so a
    // conflict cannot leave a partial view that a later boot would trust.
    let mut links: Vec<(PathBuf, PathBuf)> = Vec::new();
    let target = bundled.canonicalize().ok()?;
    for view in [
        root.join("opt/python/ms-playwright"),
        root.join("temp/playwright-browsers"),
    ] {
        links.clear();
        let mut blocked = false;
        for platform_dir in PLAYWRIGHT_PLATFORM_DIRS {
            let link = view.join(&entry).join(platform_dir);
            if link.exists() || link.symlink_metadata().is_ok() {
                if link.canonicalize().ok().as_ref() == Some(&target) {
                    continue;
                }
                blocked = true;
                break;
            }
            links.push((target.clone(), link));
        }
        if blocked {
            continue;
        }
        if links
            .iter()
            .all(|(target, link)| link_browser_dir(target, link).is_ok())
        {
            return Some(view);
        }
    }
    None
}

/// Directory holding the bundled browser executable, in either the flat pack
/// layout or an older registry entry whose platform folder keeps the archive
/// naming (`chromium-1091/chrome-linux64`).
fn bundled_browser_dir(root: &Path) -> Option<PathBuf> {
    let roots = [root.to_path_buf()];
    let dir = bundled_browser_bin(&roots)?.parent()?.to_path_buf();
    let name = dir.file_name()?.to_string_lossy();
    name.starts_with("chrome-").then_some(dir)
}

/// Chromium revision the bundled Playwright driver resolves. The driver ships
/// `browsers.json` next to its package, so the revision tracks the pinned
/// Playwright version instead of being hard-coded here.
fn playwright_chromium_revision(root: &Path) -> Option<String> {
    for path in playwright_browsers_json_paths(root) {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(document) = serde_json::from_str::<serde_json::Value>(&text) else {
            continue;
        };
        let revision = document
            .get("browsers")
            .and_then(|browsers| browsers.as_array())
            .and_then(|browsers| {
                browsers.iter().find(|entry| {
                    entry.get("name").and_then(|name| name.as_str()) == Some("chromium")
                })
            })
            .and_then(|chromium| chromium.get("revision"))
            .and_then(|revision| match revision {
                serde_json::Value::String(text) => Some(text.clone()),
                serde_json::Value::Number(number) => Some(number.to_string()),
                _ => None,
            })
            .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()));
        if revision.is_some() {
            return revision;
        }
    }
    None
}

fn playwright_browsers_json_paths(root: &Path) -> Vec<PathBuf> {
    const FIXED: &[&str] = &[
        "opt/python/Lib/site-packages/playwright/driver/package/browsers.json",
        "opt/python/lib/site-packages/playwright/driver/package/browsers.json",
    ];
    let mut paths: Vec<PathBuf> = FIXED.iter().map(|path| root.join(path)).collect();
    // Linux (and the Win7 pack, which also uses the posix tree) keeps the
    // interpreter in `lib/python3.X`; one directory level is enough.
    if let Ok(entries) = std::fs::read_dir(root.join("opt/python/lib")) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if !name.to_string_lossy().starts_with("python") {
                continue;
            }
            paths.push(
                entry
                    .path()
                    .join("site-packages/playwright/driver/package/browsers.json"),
            );
        }
    }
    paths
}

/// Never replace a file or directory in an existing registry. A conflict
/// falls through to the alternate view; simultaneous creators may share it.
fn link_browser_dir(target: &Path, link: &Path) -> std::io::Result<()> {
    if let Some(parent) = link.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let target = target.canonicalize()?;
    match symlink_directory(&target, link) {
        Err(e)
            if e.kind() == std::io::ErrorKind::AlreadyExists
                && link.canonicalize().ok().as_ref() == Some(&target) =>
        {
            Ok(())
        }
        result => result,
    }
}

#[cfg(unix)]
fn symlink_directory(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

/// Windows pack builders stage the registry layout themselves; the link path
/// only covers a legacy flat pack and needs the same privilege a symbolic link
/// always does, so a failure simply leaves the bridge's explicit executable
/// path in charge.
#[cfg(windows)]
fn symlink_directory(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::windows::fs::symlink_dir(target, link)
}

fn registry_browser_dirs(browser_root: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(browser_root) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("chromium-"))
        .map(|entry| entry.path())
        .collect();
    dirs.sort();
    dirs
}

/// Registry root to publish for Playwright, or `None` when nothing should be
/// exported.
///
/// An explicit, nonempty caller value always wins (including paths inside
/// the supplement). Do not even create a compatibility link in that case.
pub(super) fn bundled_playwright_browsers_path(
    configured: Option<std::ffi::OsString>,
    roots: &[PathBuf],
) -> Option<PathBuf> {
    if configured.is_some_and(|value| !value.is_empty()) {
        return None;
    }
    playwright_browsers_root(roots)
}
